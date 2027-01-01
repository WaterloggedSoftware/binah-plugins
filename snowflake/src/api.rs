//! Snowflake's SQL API: a question goes out as JSON, and its rows come back as JSON,
//! in pieces if there are many. See
//! <https://docs.snowflake.com/en/developer-guide/sql-api/reference>.

use crate::login::{self, Login, Place};
use plugin_kit::serde_json::{self, Value, json};
use plugin_kit::{Error, Result, Settings};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use std::io::Read;
use std::time::{Duration, Instant};
use ureq::http::Response;
use ureq::{Agent, Body};

/// The application gives up on a plugin that is silent for two minutes. So that the
/// warehouse does not go on for nobody, Snowflake is told to stop before that.
const MOST_SECONDS: u64 = 105;
const TO_CONNECT: Duration = Duration::from_secs(20);
/// Snowflake answers after 45 seconds even if it has nothing to say yet.
const TO_ANSWER: Duration = Duration::from_secs(60);
const TO_READ: Duration = Duration::from_secs(10 * 60);
const TRIES: u32 = 4;

/// A row: each value as text, or nothing.
pub type Row = Vec<Option<String>>;

pub struct Server {
    place: Place,
    login: Login,
    agent: Agent,
    /// What every question is sent with.
    about: Value,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Said {
    code: Value,
    message: Option<String>,
    statement_handle: Option<String>,
    result_set_meta_data: Option<About>,
    data: Vec<Row>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct About {
    num_rows: Option<u64>,
    partition_info: Vec<Value>,
}

impl Said {
    fn code(&self) -> String {
        match &self.code {
            Value::String(code) => code.clone(),
            Value::Number(code) => code.to_string(),
            _ => String::new(),
        }
    }
}

impl Server {
    pub fn new(settings: &Settings) -> Result<Server> {
        let place = login::place(settings.needed("account")?)?;
        let login = login::login(settings, &place)?;
        let agent = Agent::config_builder()
            .http_status_as_error(false)
            // The login is for nobody else.
            .max_redirects(0)
            .timeout_connect(Some(TO_CONNECT))
            .timeout_recv_response(Some(TO_ANSWER))
            .timeout_recv_body(Some(TO_READ))
            .user_agent(concat!("plugin-snowflake/", env!("CARGO_PKG_VERSION")))
            .build()
            .new_agent();
        let mut about = json!({
            "timeout": MOST_SECONDS,
            "database": crate::sql::stored(settings.needed("database")?),
        });
        for key in ["warehouse", "role"] {
            if let Some(name) = settings.get(key) {
                about[key] = crate::sql::stored(name).into();
            }
        }
        Ok(Server {
            place,
            login,
            agent,
            about,
        })
    }

    /// Run a query, with something to do for each of its rows.
    pub fn each(&self, query: &str, mut work: impl FnMut(&Row) -> Result<()>) -> Result<()> {
        let mut question = self.about.clone();
        question["statement"] = query.into();
        let id = unique()?;
        let started = Instant::now();
        // With the same number each time, so that it never runs twice.
        let (mut status, mut said) = self.ask(|again| {
            let again = if again { "&retry=true" } else { "" };
            self.sent(
                self.agent
                    .post(format!(
                        "{}/api/v2/statements?requestId={id}{again}",
                        self.place.address
                    ))
                    .header("Content-Type", "application/json"),
            )
            .send(question.to_string())
        })?;
        let mut pause = Duration::from_millis(100);
        while status == 202 {
            let handle = handle(&said)?;
            if started.elapsed().as_secs() > MOST_SECONDS + 5 {
                self.stop(&handle);
                return Err(too_long());
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_secs(2));
            (status, said) = self.piece(&handle, None)?;
        }

        let about = said.result_set_meta_data.take().unwrap_or_default();
        let mut count = 0;
        let mut all = |rows: Vec<Row>| {
            count += rows.len() as u64;
            rows.iter().try_for_each(&mut work)
        };
        let pieces = about.partition_info.len();
        let handle = match pieces {
            0 | 1 => String::new(),
            _ => handle(&said)?,
        };
        all(said.data)?;
        for piece in 1..pieces {
            all(self.piece(&handle, Some(piece))?.1.data)?;
        }
        // Some of them would look like all of them.
        match about.num_rows {
            Some(n) if n != count => Err(Error::new(format!(
                "Snowflake said that there are {n} rows and sent {count}. Try again."
            ))),
            _ => Ok(()),
        }
    }

    /// What there is of a question that was asked, or one piece of its rows.
    fn piece(&self, handle: &str, piece: Option<usize>) -> Result<(u16, Said)> {
        let piece = piece.map_or(String::new(), |n| format!("?partition={n}"));
        let at = format!("{}/api/v2/statements/{handle}{piece}", self.place.address);
        self.ask(|_| self.sent(self.agent.get(&at)).call())
    }

    /// Have it stop. If that fails it will stop by itself.
    fn stop(&self, handle: &str) {
        let at = format!("{}/api/v2/statements/{handle}/cancel", self.place.address);
        let _ = self.sent(self.agent.post(&at)).send_empty();
    }

    fn sent<B>(&self, to: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        to.header("Authorization", format!("Bearer {}", self.login.token))
            .header("X-Snowflake-Authorization-Token-Type", self.login.kind)
            .header("Accept", "application/json")
    }

    /// Ask until there is an answer, which is anything but that it is busy.
    fn ask(
        &self,
        send: impl Fn(bool) -> std::result::Result<Response<Body>, ureq::Error>,
    ) -> Result<(u16, Said)> {
        let mut pause = Duration::from_millis(500);
        for tried in 1.. {
            let answer = match send(tried > 1) {
                Ok(answer) => answer,
                // It may have arrived, and only the answer been lost.
                Err(ureq::Error::Io(_)) if tried > 1 && tried < TRIES => {
                    std::thread::sleep(pause);
                    continue;
                }
                Err(e) => return Err(self.unreached(&e)),
            };
            let status = answer.status().as_u16();
            let busy = status == 429 || (500..600).contains(&status);
            if busy && tried < TRIES {
                std::thread::sleep(pause);
                pause *= 2;
                continue;
            }
            return self.read(status, answer);
        }
        unreachable!("the last try returns")
    }

    fn read(&self, status: u16, answer: Response<Body>) -> Result<(u16, Said)> {
        let mut bytes = Vec::new();
        // A piece can be larger than what is usual for a web page.
        let mut body = answer
            .into_body()
            .into_with_config()
            .limit(u64::MAX)
            .reader();
        body.read_to_end(&mut bytes)
            .map_err(|e| Error::new(format!("The connection to Snowflake was lost: {e}.")))?;
        let said = serde_json::from_slice::<Said>(&bytes);
        if matches!(status, 200 | 202) {
            let said = said.map_err(|e| {
                Error::new(format!("Snowflake's answer could not be understood: {e}."))
            })?;
            // Part of the rows, with the status of all of them.
            if said.code() == "391908" {
                return Err(Error::new(
                    "The result is too large for Snowflake to send. Use a filter, or show totals \
                     instead of rows.",
                ));
            }
            return Ok((status, said));
        }
        Err(self.refused(status, &said.unwrap_or_default()))
    }

    /// Why it said no, as something the user can act on.
    fn refused(&self, status: u16, said: &Said) -> Error {
        let why = said.message.as_deref().unwrap_or_default();
        let why = why.trim().trim_end_matches('.').replace('\n', " ");
        let lower = why.to_lowercase();
        if status == 408 {
            return too_long();
        }
        if status == 401 || said.code().starts_with("3901") || said.code().starts_with("3903") {
            let check = match self.login.kind {
                "KEYPAIR_JWT" => {
                    "Check the username and the account, and that the public half of this key is \
                     set for that user."
                }
                _ => {
                    "Check that the access token was copied whole and has not expired. Snowflake \
                     also wants a network policy for the user of a token."
                }
            };
            let why = if why.is_empty() {
                "Snowflake refused the login"
            } else {
                &why
            };
            return Error::login(format!("{why}. {check}"));
        }
        if lower.contains("no active warehouse") {
            return Error::new(format!("{why}. Fill in the warehouse in the connection."));
        }
        if lower.contains("returned too much data") {
            return Error::new(
                "This database has too many tables to list at once. Fill in the schema in the \
                 connection.",
            );
        }
        match status {
            _ if !why.is_empty() => Error::new(format!("{why}.")),
            404 => Error::new(format!(
                "There is no Snowflake account at {}. Check its name.",
                self.place.address
            )),
            403 => Error::new(
                "Snowflake does not let this computer in. Check the network policy of the account.",
            ),
            429 | 500.. => Error::new("Snowflake is busy. Try again in a while."),
            _ => Error::new(format!("Snowflake answered with the error {status}.")),
        }
    }

    fn unreached(&self, e: &ureq::Error) -> Error {
        // Snowflake answers for every name, with a certificate that is not for all.
        let why = match e.to_string() {
            why if why.contains("certificate") => {
                "its certificate is not for this name, as when there is no such account".into()
            }
            why => why,
        };
        Error::new(format!(
            "{} could not be reached: {why}. Check the account, and the connection to the \
             internet.",
            self.place.address
        ))
    }
}

fn too_long() -> Error {
    Error::new(
        "Snowflake did not finish within two minutes and was stopped. Use a filter, fewer \
         fields or a larger warehouse.",
    )
}

/// The name it has given to a question. It goes into an address, so it has to be one.
fn handle(said: &Said) -> Result<String> {
    let given = said.statement_handle.as_deref().unwrap_or_default();
    let fine = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
    match !given.is_empty() && given.bytes().all(fine) {
        true => Ok(given.to_string()),
        false => Err(Error::new("Snowflake's answer is incomplete. Try again.")),
    }
}

/// A UUID by chance.
fn unique() -> Result<String> {
    let mut b = [0u8; 16];
    let failed = |_| Error::new("This computer has no random numbers to give.");
    SystemRandom::new().fill(&mut b).map_err(failed)?;
    b[6] = b[6] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let hex: String = b.iter().map(|b| format!("{b:02x}")).collect();
    let parts = [
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..],
    ];
    Ok(parts.join("-"))
}
