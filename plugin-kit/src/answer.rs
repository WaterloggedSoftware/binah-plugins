//! What a plugin writes.

use serde::{Serialize, Serializer};
use serde_json::json;
use std::io::Write;

pub type Result<T> = std::result::Result<T, Error>;

/// Why there is no answer. The user reads it, so it should tell them what to
/// check.
#[derive(Debug, Clone, PartialEq)]
pub struct Error(Why);

#[derive(Debug, Clone, PartialEq)]
enum Why {
    Wrong { text: String, login: bool },
    Cannot,
}

impl Error {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        Error(Why::Wrong { text, login: false })
    }

    /// Has the user asked to log in again.
    pub fn login(text: impl Into<String>) -> Self {
        let text = text.into();
        Error(Why::Wrong { text, login: true })
    }

    /// Turns down a question for results, before any of them were given.
    pub fn cannot() -> Self {
        Error(Why::Cannot)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match &self.0 {
            Why::Wrong { text, .. } => text,
            Why::Cannot => "The plugin cannot work this out.",
        })
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::new(e.to_string())
    }
}

/// One value of a row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cell<'a> {
    Blank,
    /// Also a date, `2026-01-15`, and a moment, `2026-01-15 17:45:00`.
    Text(&'a str),
    Integer(i64),
    Number(f64),
    YesNo(bool),
}

impl Serialize for Cell<'_> {
    fn serialize<S: Serializer>(&self, to: S) -> std::result::Result<S::Ok, S::Error> {
        match *self {
            Cell::Blank => to.serialize_none(),
            Cell::Text(text) => to.serialize_str(text),
            Cell::Integer(n) => to.serialize_i64(n),
            Cell::Number(n) => to.serialize_f64(n),
            Cell::YesNo(yes) => to.serialize_bool(yes),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Form {
    Nothing,
    Lines,
    Arrow,
}

/// Where the rows go.
pub struct Answer<'a> {
    to: &'a mut dyn Write,
    form: Form,
}

/// Nobody is listening any more, or the like.
pub(crate) fn lost(e: std::io::Error) -> String {
    format!("The answer could not be written: {e}")
}

impl<'a> Answer<'a> {
    pub(crate) fn new(to: &'a mut dyn Write) -> Self {
        let form = Form::Nothing;
        Answer { to, form }
    }

    /// Write a row, with as many values as columns were asked for.
    pub fn row(&mut self, cells: &[Cell]) -> Result<()> {
        // It would be written as a blank.
        if cells
            .iter()
            .any(|c| matches!(c, Cell::Number(n) if !n.is_finite()))
        {
            return Err(Error::new(
                "There is a number in it that is infinite or not a number.",
            ));
        }
        self.begin()?;
        if self.form != Form::Lines {
            return Err(Error::new("The plugin wrote rows after Arrow."));
        }
        self.say(cells)
    }

    /// Write the rows as an Arrow IPC stream instead, which is quicker. The columns
    /// are found by their names.
    pub fn arrow(&mut self) -> Result<&mut dyn Write> {
        if self.form != Form::Nothing {
            return Err(Error::new("The plugin wrote Arrow after rows."));
        }
        self.say(&json!({ "rows": "arrow" }))?;
        self.form = Form::Arrow;
        Ok(&mut *self.to)
    }

    /// A table without rows needs this line too.
    pub(crate) fn begin(&mut self) -> Result<()> {
        if self.form == Form::Nothing {
            self.say(&json!({ "rows": "lines" }))?;
            self.form = Form::Lines;
        }
        Ok(())
    }

    pub(crate) fn say(&mut self, what: &(impl Serialize + ?Sized)) -> Result<()> {
        serde_json::to_writer(&mut *self.to, what).map_err(std::io::Error::from)?;
        Ok(self.to.write_all(b"\n")?)
    }

    /// Fails if it can no longer be said here that it failed.
    pub(crate) fn end(mut self, done: Result<()>) -> std::result::Result<(), String> {
        let Err(why) = done else {
            return Ok(());
        };
        // Among the bytes of Arrow a message would be lost.
        if self.form == Form::Arrow {
            return Err(why.to_string());
        }
        let said = match &why.0 {
            Why::Cannot if self.form == Form::Nothing => json!({ "cannot": true }),
            Why::Wrong { text, login: true } => json!({ "error": text, "login": true }),
            _ => json!({ "error": why.to_string() }),
        };
        self.say(&said).map_err(|e| e.to_string())
    }
}
