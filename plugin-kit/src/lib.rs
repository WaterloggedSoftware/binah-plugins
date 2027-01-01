//! For writing plugins in Rust. A plugin is a program that is asked in JSON.
//!
//! Say what the plugin can do with [`Plugin`], and give it to [`run`]:
//!
//! ```no_run
//! use plugin_kit::{Answer, Cell, Column, Plugin, Result, Rows, Settings, Table, Tables, Type};
//!
//! struct Greetings;
//!
//! impl Plugin for Greetings {
//!     fn tables(&self, _: &Settings) -> Result<Tables> {
//!         let columns = vec![Column::new("n", Type::Integer), Column::new("text", Type::Text)];
//!         Ok(vec![Table::new("greetings", columns)].into())
//!     }
//!
//!     fn rows(&self, _: &Rows, answer: &mut Answer) -> Result<()> {
//!         answer.row(&[Cell::Integer(1), Cell::Text("Hello")])
//!     }
//! }
//!
//! fn main() {
//!     plugin_kit::run(Greetings)
//! }
//! ```

mod answer;
mod question;

pub use answer::{Answer, Cell, Error, Result};
pub use question::{
    Can, Column, Filter, Join, JoinKind, Key, Period, Results, Rows, Settings, Table, Tables, Test,
    Total, Type, Wanted,
};
/// Workbooks are made of this.
pub use serde_json;

use question::Question;
use serde_json::{Value, json};
use std::io::{BufRead, BufWriter, Write};
use std::path::Path;

/// What the plugin can do. Whatever is left out is answered with an error.
pub trait Plugin {
    /// Which tables there are.
    fn tables(&self, settings: &Settings) -> Result<Tables> {
        let _ = settings;
        Err(Error::new("This plugin only reads workbooks."))
    }

    /// All rows of a table, with the values in the order of the columns asked for.
    fn rows(&self, asked: &Rows, answer: &mut Answer) -> Result<()> {
        let _ = (asked, answer);
        Err(Error::new("This plugin only reads workbooks."))
    }

    /// Part of a table, or totals of it. Only asked for what [`Tables::can`] says.
    /// [`Error::cannot`] turns down one question, which is then worked out from
    /// the table.
    fn results(&self, asked: &Results, answer: &mut Answer) -> Result<()> {
        let _ = (asked, answer);
        Err(Error::cannot())
    }

    /// A file, as a workbook in the form that the application reads.
    fn workbook(&self, path: &Path) -> Result<Value> {
        let _ = path;
        Err(Error::new("This plugin only reads tables."))
    }
}

/// Answer the question that this program was started for, and end it.
pub fn run(plugin: impl Plugin) -> ! {
    let mut question = String::new();
    let read = std::io::stdin().lock().read_line(&mut question);
    let done = match read {
        Ok(_) => reply(&plugin, &question, std::io::stdout().lock()),
        Err(e) => Err(format!("The question could not be read: {e}")),
    };
    std::process::exit(match done {
        Ok(()) => 0,
        Err(why) => {
            eprintln!("{why}");
            1
        }
    })
}

/// Answer one question, a line of JSON, as [`run`] does. For tests.
///
/// Fails if what was written cannot be told from a whole answer without saying
/// so. The program has to end with a code other than 0 then.
pub fn reply(
    plugin: &impl Plugin,
    question: &str,
    to: impl Write,
) -> std::result::Result<(), String> {
    let mut to = BufWriter::with_capacity(64 * 1024, to);
    let mut answer = Answer::new(&mut to);
    let done = ask(plugin, question, &mut answer);
    answer.end(done)?;
    to.flush().map_err(answer::lost)
}

fn ask(plugin: &impl Plugin, question: &str, answer: &mut Answer) -> Result<()> {
    let odd = |e| Error::new(format!("The plugin does not understand the question: {e}"));
    let question: Value = serde_json::from_str(question).map_err(odd)?;
    let results = question["ask"] == "results";
    let question: Question = match serde_json::from_value(question) {
        Ok(question) => question,
        // Of a later version than this. It can be asked for less.
        Err(_) if results => return Err(Error::cannot()),
        Err(e) => return Err(odd(e)),
    };
    match question {
        Question::Tables { settings } => answer.say(&plugin.tables(&settings)?),
        Question::Rows(asked) => {
            plugin.rows(&asked, answer)?;
            answer.begin()
        }
        Question::Results(asked) => {
            plugin.results(&asked, answer)?;
            answer.begin()
        }
        Question::Workbook { path } => {
            let workbook = plugin.workbook(&path)?;
            answer.say(&json!({ "workbook": workbook }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Example;

    impl Plugin for Example {
        fn tables(&self, settings: &Settings) -> Result<Tables> {
            settings.needed("path")?;
            let columns = vec![
                Column::new("id", Type::Integer).native("INT4"),
                Column::new("at", Type::DateTime),
            ];
            let mut tables = Tables::from(vec![Table::new("t", columns).namespace("n")]);
            tables.can = vec![Can::Total(Total::Sum), Can::By(Period::MonthOfYear)];
            tables.can.push(Can::Keep);
            Ok(tables)
        }

        fn rows(&self, asked: &Rows, answer: &mut Answer) -> Result<()> {
            match &*asked.table {
                "none" => Ok(()),
                "bad" => answer.row(&[Cell::Number(f64::NAN)]),
                "bytes" => {
                    answer.arrow()?.write_all(b"ARROW")?;
                    Ok(())
                }
                "bytes cut" => {
                    answer.arrow()?.write_all(b"ARR")?;
                    Err(Error::new("The disk is gone."))
                }
                "late no" => {
                    answer.row(&[Cell::Blank])?;
                    Err(Error::cannot())
                }
                _ => {
                    answer.row(&[
                        Cell::Integer(1),
                        Cell::Number(2.0),
                        Cell::Text("a \"b\"\né"),
                        Cell::YesNo(true),
                        Cell::Blank,
                    ])?;
                    Err(Error::login("Log in again."))
                }
            }
        }

        fn results(&self, asked: &Results, answer: &mut Answer) -> Result<()> {
            assert!(asked.grouped);
            assert_eq!(asked.columns[0].by, Some(Period::Month));
            assert_eq!(asked.columns[1].total, Some(Total::Sum));
            let tests: Vec<&Test> = asked.filters.iter().map(|f| &f.test).collect();
            let expected = [
                &Test::Keep(vec![json!("a")]),
                &Test::Range {
                    min: Some(10.0),
                    max: None,
                },
                &Test::Dates {
                    from: None,
                    before: Some("2026-01-01".into()),
                },
            ];
            assert_eq!(tests, expected);
            assert!(asked.filters[0].blanks && !asked.filters[1].blanks);
            answer.row(&[Cell::Text("2026-01-01"), Cell::Integer(3)])
        }
    }

    fn said(question: Value) -> (String, bool) {
        let mut out = Vec::new();
        let done = reply(&Example, &question.to_string(), &mut out);
        (String::from_utf8(out).unwrap(), done.is_ok())
    }

    fn rows(table: &str) -> (String, bool) {
        said(json!({"ask": "rows", "protocol": 1, "settings": {}, "table": table, "columns": []}))
    }

    #[test]
    fn answers_are_written_as_the_application_reads_them() {
        let (tables, _) = said(json!({"ask": "tables", "protocol": 1, "settings": {"path": "x"}}));
        assert_eq!(
            serde_json::from_str::<Value>(&tables).unwrap(),
            json!({
                "tables": [{"name": "t", "namespace": "n", "columns": [
                    {"name": "id", "type": "integer", "native": "INT4"},
                    {"name": "at", "type": "date_time"}]}],
                "can": ["sum", "month_of_year", "keep"],
            })
        );
        let (none, ok) = rows("none");
        assert_eq!((&*none, ok), ("{\"rows\":\"lines\"}\n", true));
        let (arrow, ok) = rows("bytes");
        assert_eq!((&*arrow, ok), ("{\"rows\":\"arrow\"}\nARROW", true));
    }

    #[test]
    fn joins_say_which_table_a_column_is_in() {
        let asked: Results = serde_json::from_value(json!({"settings": {}, "table": "a",
            "joins": [
                {"table": "b", "kind": "inner", "on": [[{"column": "x", "type": "text"},
                    {"column": "y", "type": "text", "native": "CHAR"}]]},
                {"table": "c", "namespace": "n", "kind": "full", "to": 1, "on": []}],
            "columns": [{"name": "m", "column": "sold", "type": "date", "of": 2}],
            "grouped": true,
            "filters": [{"column": "r", "type": "text", "of": 1, "drop": [], "blanks": false}]}))
        .unwrap();
        let [b, c] = &asked.joins[..] else { panic!() };
        assert_eq!(
            (b.kind, b.to, c.kind, c.to),
            (JoinKind::Inner, 0, JoinKind::Full, 1)
        );
        assert_eq!(b.on[0].1.native.as_deref(), Some("CHAR"));
        assert_eq!((asked.columns[0].of, asked.filters[0].of), (2, 1));
    }

    #[test]
    fn a_failure_never_looks_like_a_short_table() {
        let (some, ok) = rows("some");
        let lines: Vec<&str> = some.lines().collect();
        assert_eq!(lines[1], r#"[1,2.0,"a \"b\"\né",true,null]"#);
        assert_eq!(lines[2], r#"{"error":"Log in again.","login":true}"#);
        // It has been said, so the code does not have to.
        assert!(ok && lines.len() == 3);
        // Among bytes, and as no answer to it, only the code can.
        assert!(!rows("bytes cut").1);
        let (late, ok) = rows("late no");
        assert!(ok && late.contains("error"), "{late}");
        let (bad, ok) = rows("bad");
        assert!(ok && bad.contains("error"), "{bad}");
        let (missing, _) = said(json!({"ask": "tables", "settings": {}}));
        assert!(missing.contains("'path'"), "{missing}");
        let (workbook, _) = said(json!({"ask": "workbook", "path": "x"}));
        assert!(workbook.contains("only reads tables"));
        let (odd, _) = said(json!({"ask": "a song"}));
        assert!(odd.contains("does not understand"), "{odd}");
    }

    #[test]
    fn results_are_asked_for_in_words_that_are_known() {
        let mut question = json!({"ask": "results", "protocol": 1, "settings": {}, "table": "t",
            "columns": [
                {"name": "m", "column": "sold", "type": "date", "by": "month"},
                {"name": "s", "column": "amount", "type": "number", "total": "sum"}],
            "grouped": true,
            "filters": [
                {"column": "region", "type": "text", "keep": ["a"], "blanks": true},
                {"column": "amount", "type": "number", "min": 10, "blanks": false},
                {"column": "sold", "type": "date", "before": "2026-01-01", "blanks": false}]});
        let (some, ok) = said(question.clone());
        assert_eq!(some, "{\"rows\":\"lines\"}\n[\"2026-01-01\",3]\n");
        assert!(ok);
        for (part, odd) in [("columns", "total"), ("filters", "keep")] {
            let before = question.clone();
            let part = question[part][0].as_object_mut().unwrap();
            part.remove(odd);
            part.insert("total".into(), "a word of the future".into());
            if odd == "keep" {
                part.remove("total");
            }
            assert_eq!(said(question).0, "{\"cannot\":true}\n");
            question = before;
        }
    }
}
