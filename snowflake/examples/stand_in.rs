//! Stands in for Snowflake, for trying the plugin without an account.
//!
//! It speaks as Snowflake's SQL API is described, and has a PostgreSQL work out the
//! answers, which is given what Snowflake has on top by `tests/as-snowflake.sql`. So it
//! shows that the questions mean what they should and that the answers are read as they
//! are described. It cannot show that Snowflake does as it is described.
//!
//! ```text
//! cargo run --example stand_in -- <port> "host=127.0.0.1 port=… user=… password=…"
//! ```
//!
//! It is difficult on purpose: it sends rows in small pieces, some of them packed, is
//! sometimes busy, and sometimes needs longer.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use plugin_kit::serde_json::{Value, from_slice, from_str, json};
use postgres::{Client, NoTls, SimpleQueryMessage, types::Type};
use ring::signature::{KeyPair, RSA_PKCS1_2048_8192_SHA256, RsaKeyPair, UnparsedPublicKey};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const TOKEN: &str = "test-only-token";

/// How many rows are sent at once.
fn piece() -> usize {
    let given = std::env::var("PIECE").ok().and_then(|n| n.parse().ok());
    given.unwrap_or(7)
}

type Rows = Vec<Vec<Option<String>>>;

#[derive(Default)]
struct Here {
    asked: AtomicUsize,
    /// What was worked out, by the handle and by the number of the request.
    done: Mutex<HashMap<String, Arc<Rows>>>,
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (port, at) = (args.next().unwrap(), args.next().unwrap());
    let listener = TcpListener::bind(format!("127.0.0.1:{port}")).unwrap();
    let here = Arc::new(Here::default());
    println!("ready");
    for stream in listener.incoming().flatten() {
        let (here, at) = (here.clone(), at.clone());
        std::thread::spawn(move || {
            let _ = serve(stream, &here, &at);
        });
    }
}

fn serve(stream: TcpStream, here: &Here, at: &str) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    loop {
        let mut first = String::new();
        if reader.read_line(&mut first)? == 0 {
            return Ok(());
        }
        let mut heads = HashMap::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line)?;
            match line.trim_end().split_once(": ") {
                Some((k, v)) => heads.insert(k.to_lowercase(), v.to_string()),
                None => break,
            };
        }
        let long = heads
            .get("content-length")
            .map_or(0, |n| n.parse().unwrap());
        let mut body = vec![0; long];
        reader.read_exact(&mut body)?;
        let path = first.split(' ').nth(1).unwrap_or_default();
        let (status, said, packed) = answer(path, &heads, &body, here, at);
        let mut said = said.to_string().into_bytes();
        let mut more = "";
        if packed {
            let mut pack = flate2::write::GzEncoder::new(Vec::new(), Default::default());
            pack.write_all(&said)?;
            said = pack.finish()?;
            more = "Content-Encoding: gzip\r\n";
        }
        let mut out = &stream;
        write!(
            out,
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{more}Content-Length: {}\r\n\r\n",
            said.len()
        )?;
        out.write_all(&said)?;
    }
}

type Answer = (u16, Value, bool);

fn answer(
    path: &str,
    heads: &HashMap<String, String>,
    body: &[u8],
    here: &Here,
    at: &str,
) -> Answer {
    let head = |k: &str| heads.get(k).map_or("", |v| v.as_str());
    let bearer = head("authorization")
        .strip_prefix("Bearer ")
        .unwrap_or_default();
    let known = match head("x-snowflake-authorization-token-type") {
        "PROGRAMMATIC_ACCESS_TOKEN" => bearer == TOKEN,
        "KEYPAIR_JWT" => signed(bearer),
        _ => false,
    };
    if !known {
        let said = json!({"code": "390144", "message": "JWT token is invalid."});
        return (401, said, false);
    }
    assert_eq!(head("accept"), "application/json");
    assert!(head("user-agent").starts_with("plugin-snowflake/"));
    let (path, asked) = path.split_once('?').unwrap_or((path, ""));
    let asked: HashMap<&str, &str> = asked.split('&').filter_map(|p| p.split_once('=')).collect();

    if let Some(handle) = path.strip_prefix("/api/v2/statements/") {
        let rows = here.done.lock().unwrap().get(handle).cloned();
        let Some(rows) = rows else {
            return (404, json!({"message": "no such statement"}), false);
        };
        return match asked.get("partition") {
            // Only rows, packed, and nothing about them.
            Some(n) => {
                let n: usize = n.parse().unwrap();
                let some: Vec<_> = rows.chunks(piece()).nth(n).unwrap().to_vec();
                (200, json!({ "data": some }), true)
            }
            None => (200, whole(handle, &rows), false),
        };
    }

    assert_eq!(path, "/api/v2/statements");
    assert_eq!(head("content-type"), "application/json");
    let count = here.asked.fetch_add(1, Ordering::Relaxed);
    if count % 23 == 5 {
        return (429, json!({"message": "Too many requests"}), false);
    }
    let handle = asked["requestId"].to_string();
    let body: Value = from_slice(body).unwrap();
    assert_eq!(body["warehouse"], "SMALL");
    let sql = body["statement"].as_str().unwrap();
    let rows = match run(sql, at) {
        Ok(rows) => Arc::new(rows),
        Err(why) => {
            let said = json!({"code": "001003", "message": why, "statementHandle": handle});
            return (422, said, false);
        }
    };
    here.done
        .lock()
        .unwrap()
        .insert(handle.clone(), rows.clone());
    match count % 5 {
        2 => {
            let said = json!({"code": "333334", "message": "Asynchronous execution in progress.",
                "statementHandle": handle});
            (202, said, false)
        }
        _ => (200, whole(&handle, &rows), false),
    }
}

fn whole(handle: &str, rows: &Rows) -> Value {
    let pieces: Vec<Value> = match rows.is_empty() {
        true => vec![json!({"rowCount": 0})],
        false => rows
            .chunks(piece())
            .map(|c| json!({"rowCount": c.len()}))
            .collect(),
    };
    let first: Vec<_> = rows.iter().take(piece()).collect();
    json!({"code": "090001", "statementHandle": handle, "data": first,
        "resultSetMetaData": {"numRows": rows.len(), "format": "jsonv2", "partitionInfo": pieces}})
}

/// Whether it is signed with the key of the tests, for the user ANN.
fn signed(token: &str) -> bool {
    let text: String = include_str!("../tests/key.p8")
        .lines()
        .filter(|l| !l.starts_with('-'))
        .collect();
    let key = RsaKeyPair::from_pkcs8(&STANDARD.decode(text).unwrap()).unwrap();
    let Some((text, signature)) = token.rsplit_once('.') else {
        return false;
    };
    let body = URL_SAFE_NO_PAD
        .decode(text.split_once('.').unwrap().1)
        .unwrap();
    let body: Value = from_str(&String::from_utf8(body).unwrap()).unwrap();
    let public = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, key.public_key().as_ref());
    body["sub"] == "HERE.ANN"
        && public
            .verify(text.as_bytes(), &URL_SAFE_NO_PAD.decode(signature).unwrap())
            .is_ok()
}

/// What is written otherwise there, and cannot be made there either.
fn run(sql: &str, at: &str) -> Result<Rows, String> {
    let sql = sql
        .replace("COLLATE 'utf8'", "COLLATE pg_c_utf8")
        .replace("NUMBER(38,0)", "NUMERIC(38,0)")
        .replace(
            "\"postgres\".information_schema.columns",
            "public.as_snowflake",
        );
    let why = |e: postgres::Error| match e.as_db_error() {
        Some(e) => format!("SQL compilation error: {} in {sql}", e.message()),
        None => e.to_string(),
    };
    let mut client = Client::connect(at, NoTls).map_err(why)?;
    let types: Vec<Type> = {
        let asked = client.prepare(&sql).map_err(why)?;
        asked.columns().iter().map(|c| c.type_().clone()).collect()
    };
    let mut rows = Vec::new();
    for message in client.simple_query(&sql).map_err(why)? {
        if let SimpleQueryMessage::Row(row) = message {
            let cells = types.iter().enumerate().map(|(i, ty)| {
                let text = row.get(i)?;
                Some(match (ty, text) {
                    (&Type::BOOL, "t") => "true".to_string(),
                    (&Type::BOOL, _) => "false".to_string(),
                    (&Type::DATE | &Type::TIMESTAMP | &Type::TIMESTAMPTZ, _) => {
                        panic!("a date that is not written out: {sql}")
                    }
                    _ => text.to_string(),
                })
            });
            rows.push(cells.collect());
        }
    }
    Ok(rows)
}
