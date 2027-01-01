//! A plugin that reads Amazon Redshift. The rules are in `plugin-kit`.
//!
//! Redshift speaks the language of an early PostgreSQL, and differs in what
//! gives wrong answers rather than errors: see [`sql`]. Results come through
//! the simple form of a query, as text. Redshift has no `COPY … TO STDOUT`, and
//! a cursor would collect all of a result before giving any of it.

mod sql;
mod tls;

use futures_util::TryStreamExt;
use plugin_kit::{
    Answer, Can, Cell, Column, Error, Period, Plugin, Result, Results, Rows, Settings, Table,
    Tables, Total, Type,
};
use sql::{Kind, Out};
use std::pin::pin;
use std::time::Duration;
use tokio_postgres::config::SslMode;
use tokio_postgres::error::SqlState;
use tokio_postgres::{Client, Config, SimpleQueryMessage, SimpleQueryRow};

/// A serverless one that was idle takes a while to begin.
const TO_CONNECT: Duration = Duration::from_secs(60);

struct Redshift;

fn main() {
    plugin_kit::run(Redshift)
}

impl Plugin for Redshift {
    fn tables(&self, settings: &Settings) -> Result<Tables> {
        ask(settings, async |server| {
            // The one place that also has views that are not bound to their
            // tables, and the tables of Spectrum.
            let mut query = "SELECT table_schema, table_name, column_name, data_type \
                 FROM svv_columns WHERE table_schema <> 'information_schema' \
                 AND LEFT(table_schema, 3) <> 'pg_'"
                .to_string();
            if let Some(schema) = settings.get("schema") {
                query += &format!(" AND table_schema = {}", sql::text(schema)?);
            }
            query += " ORDER BY table_schema, table_name, ordinal_position";
            let mut tables: Vec<Table> = Vec::new();
            server
                .each(&query, |row| {
                    let [schema, name, column, native] = [0, 1, 2, 3].map(|i| row.get(i));
                    let (Some(schema), Some(name), Some(column)) = (schema, name, column) else {
                        return Ok(());
                    };
                    let native = native.unwrap_or_default();
                    // Redshift's own, behind a materialized view.
                    if name.starts_with("mv_tbl__") {
                        return Ok(());
                    }
                    let Some(kind) = Kind::of(native) else {
                        return Ok(());
                    };
                    let same =
                        |t: &&mut Table| t.name == name && t.namespace.as_deref() == Some(schema);
                    let column = Column::new(column, kind.ty()).native(native);
                    match tables.last_mut().filter(same) {
                        Some(table) => table.columns.push(column),
                        None => tables.push(Table::new(name, vec![column]).namespace(schema)),
                    }
                    Ok(())
                })
                .await?;
            if tables.is_empty() {
                return Err(Error::new(match settings.get("schema") {
                    Some(schema) => format!(
                        "There are no tables in the schema '{schema}' that you can use. Check its \
                         name, or leave it empty to see all of them."
                    ),
                    None => "There are no tables in this database that you can use. Check its \
                             name, or ask whoever runs it for access."
                        .into(),
                }));
            }
            let can = can();
            Ok(Tables { tables, can })
        })
    }

    fn rows(&self, asked: &Rows, answer: &mut Answer) -> Result<()> {
        ask(&asked.settings, async |server| {
            let (query, out) = sql::rows(asked, server.own)?;
            server.send(&query, &out, answer).await
        })
    }

    fn results(&self, asked: &Results, answer: &mut Answer) -> Result<()> {
        ask(&asked.settings, async |server| {
            let (query, out) = sql::results(asked, server.own)?;
            server.send(&query, &out, answer).await
        })
    }
}

fn can() -> Vec<Can> {
    let mut can: Vec<Can> = Total::ALL.into_iter().map(Can::Total).collect();
    can.extend(
        [
            Period::Year,
            Period::Quarter,
            Period::Month,
            Period::Week,
            Period::Day,
            Period::Hour,
            Period::Minute,
            Period::QuarterOfYear,
            Period::MonthOfYear,
            Period::WeekOfYear,
            Period::DayOfMonth,
            Period::DayOfWeek,
            Period::HourOfDay,
        ]
        .map(Can::By),
    );
    can.extend([Can::Keep, Can::Drop, Can::Range, Can::Dates, Can::Contains]);
    can.extend([Can::Join, Can::FullJoin]);
    can
}

struct Server {
    client: Client,
    /// Whether it is Redshift, and not the PostgreSQL that this is tested with,
    /// which lacks some of its functions.
    own: bool,
}

/// Connect, and do something there.
fn ask<T>(settings: &Settings, work: impl AsyncFnOnce(&Server) -> Result<T>) -> Result<T> {
    let wrong = |e: std::io::Error| Error::new(format!("The plugin could not start: {e}"));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(wrong)?;
    runtime.block_on(async {
        let server = Server::open(settings).await?;
        work(&server).await
    })
}

impl Server {
    async fn open(settings: &Settings) -> Result<Server> {
        let host = settings.needed("host")?.trim();
        // People copy all of it from the console.
        if host.contains(['/', ':']) {
            return Err(Error::new(format!(
                "'{host}' is more than the name of a server. Leave out 'jdbc:redshift://' at its \
                 beginning, and the port and database at its end, which have fields of their own."
            )));
        }
        let port = settings.get("port").unwrap_or("5439");
        let bad = |_| Error::new(format!("'{port}' is not a port. It usually is 5439."));
        let port: u16 = port.trim().parse().map_err(bad)?;
        let mut to = Config::new();
        to.host(host)
            .port(port)
            .dbname(settings.needed("database")?)
            .user(settings.needed("user")?)
            .ssl_mode(SslMode::Require);
        if let Some(password) = settings.get("password") {
            to.password(password);
        }
        let checked = settings.get("identity") != Some("unchecked");
        let opened = tokio::time::timeout(TO_CONNECT, to.connect(tls::connector(checked)?)).await;
        let (client, connection) = match opened {
            Ok(opened) => opened.map_err(|e| unreached(&e, host))?,
            Err(_) => {
                return Err(Error::new(format!("{host} does not answer. {REACH}")));
            }
        };
        // What goes wrong with it is told to whoever waits for an answer.
        tokio::spawn(connection);
        let mut server = Server { client, own: false };
        let mut own = false;
        // How dates and numbers are written, whatever it is set to. The time zone
        // is left as it is, so that everyone sees the same times.
        server
            .each(
                "SET datestyle TO 'ISO'; SET extra_float_digits TO 2; SELECT version()",
                |row| {
                    own = row.get(0).is_some_and(|v| v.contains("Redshift"));
                    Ok(())
                },
            )
            .await?;
        server.own = own;
        Ok(server)
    }

    /// Run a query, with something to do for each row as it arrives.
    async fn each(
        &self,
        query: &str,
        mut work: impl FnMut(&SimpleQueryRow) -> Result<()>,
    ) -> Result<()> {
        let rows = self.client.simple_query_raw(query).await;
        let mut rows = pin!(rows.map_err(|e| failed(&e))?);
        while let Some(said) = rows.try_next().await.map_err(|e| failed(&e))? {
            if let SimpleQueryMessage::Row(row) = said {
                work(&row)?;
            }
        }
        Ok(())
    }

    async fn send(&self, query: &str, out: &[Out], answer: &mut Answer<'_>) -> Result<()> {
        self.each(query, |row| {
            let cells = out.iter().enumerate().map(|(i, out)| {
                let given = row.try_get(i).map_err(|e| failed(&e))?;
                given.map_or(Ok(Cell::Blank), |text| cell(text, *out))
            });
            answer.row(&cells.collect::<Result<Vec<_>>>()?)
        })
        .await
    }
}

/// A value, from how Redshift writes it.
fn cell(text: &str, out: Out) -> Result<Cell<'_>> {
    let odd = || Error::new(format!("Redshift sent '{text}', which is not a number."));
    Ok(match out {
        Out::Marked => Cell::Text(text.strip_suffix(sql::MARK).unwrap_or(text)),
        Out::Plain(Type::Integer) => Cell::Integer(text.parse().map_err(|_| odd())?),
        Out::Plain(Type::Number) => match text.parse::<f64>().map_err(|_| odd())? {
            // There is no such thing as less than nothing: -0 is 0.
            n if n.is_finite() => Cell::Number(n + 0.0),
            _ => Cell::Blank,
        },
        Out::Plain(Type::YesNo) => Cell::YesNo(text == "t"),
        Out::Plain(Type::Text | Type::Date | Type::DateTime) => Cell::Text(text),
    })
}

const REACH: &str = "Check the server and port. In AWS, the cluster or workgroup has to be \
                     publicly accessible or reached through a VPN or tunnel, and its security \
                     group has to let this computer in.";

/// What the server says about a query.
fn failed(e: &tokio_postgres::Error) -> Error {
    let text = said(e);
    // Columns that take no notice of capitals do not go together with others.
    // The rows can still be had as they are.
    if e.as_db_error().is_some() && text.contains("different collations") {
        return Error::cannot();
    }
    if e.code() == Some(&SqlState::INSUFFICIENT_PRIVILEGE) {
        return Error::new(format!("{text}. Ask whoever runs the database for access."));
    }
    Error::new(text)
}

fn said(e: &tokio_postgres::Error) -> String {
    match e.as_db_error() {
        Some(db) => {
            let more = [db.detail(), db.hint()].into_iter().flatten();
            let all = std::iter::once(db.message()).chain(more);
            let all = all.map(|s| s.trim().trim_end_matches('.'));
            all.collect::<Vec<_>>().join(". ")
        }
        None => match std::error::Error::source(e) {
            Some(cause) => format!("{e}: {cause}"),
            None => e.to_string(),
        },
    }
}

/// An error on connecting, as something a user can act on.
fn unreached(e: &tokio_postgres::Error, host: &str) -> Error {
    let text = said(e);
    let lower = text.to_lowercase();
    let refused = [
        SqlState::INVALID_PASSWORD,
        SqlState::INVALID_AUTHORIZATION_SPECIFICATION,
    ];
    if e.code().is_some_and(|c| refused.contains(c)) || lower.contains("password missing") {
        return Error::login(format!("{text}. Check the username and password."));
    }
    if e.as_db_error().is_some() {
        return Error::new(text);
    }
    Error::new(if lower.contains("certificate") {
        format!(
            "{host} could not prove that it is who it says it is: {text}. Check the name of the \
             server. If you connect through a tunnel, choose not to check its identity."
        )
    } else if lower.contains("authentication") {
        format!(
            "{host} wants to be logged in to in a way that this plugin does not know: {text}. Use \
             a database user with a password."
        )
    } else {
        format!("{host} could not be reached: {text}. {REACH}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_read_as_they_are_written() {
        let read = |text, out| cell(text, out).unwrap();
        let of = Out::Plain;
        assert_eq!(read("a \u{1}", Out::Marked), Cell::Text("a "));
        assert_eq!(read("-12", of(Type::Integer)), Cell::Integer(-12));
        assert_eq!(read("1234.500", of(Type::Number)), Cell::Number(1234.5));
        let Cell::Number(none) = read("-0", of(Type::Number)) else {
            panic!()
        };
        assert!(none.is_sign_positive());
        assert_eq!(read("NaN", of(Type::Number)), Cell::Blank);
        assert_eq!(read("t", of(Type::YesNo)), Cell::YesNo(true));
        assert!(cell("1e30", of(Type::Integer)).is_err());
    }

    #[test]
    fn what_is_pasted_as_the_server_is_explained() {
        let ask = |question: &str| {
            let mut out = Vec::new();
            plugin_kit::reply(&Redshift, question, &mut out).unwrap();
            String::from_utf8(out).unwrap()
        };
        let said = ask(
            r#"{"ask": "tables", "settings": {"host": "jdbc:redshift://a.b:5439/dev",
                "database": "dev", "user": "me"}}"#,
        );
        assert!(said.contains("more than the name"), "{said}");
    }
}
