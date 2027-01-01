//! A plugin that reads Snowflake. The rules are in `plugin-kit`.
//!
//! Questions become SQL, see [`sql`], which goes to Snowflake's own web interface,
//! see [`api`].

mod api;
mod login;
mod sql;

use api::Server;
use plugin_kit::{
    Answer, Can, Cell, Column, Error, Period, Plugin, Result, Results, Rows, Settings, Table,
    Tables, Total, Type,
};
use sql::Kind;

struct Snowflake;

fn main() {
    plugin_kit::run(Snowflake)
}

impl Plugin for Snowflake {
    fn tables(&self, settings: &Settings) -> Result<Tables> {
        let server = Server::new(settings)?;
        let query = sql::columns(settings)?;
        let mut tables: Vec<Table> = Vec::new();
        server.each(&query, |row| {
            let text = |i: usize| row.get(i).and_then(|v| v.as_deref());
            let (Some(schema), Some(name), Some(column)) = (text(0), text(1), text(2)) else {
                return Ok(());
            };
            let native = match (text(3).unwrap_or_default(), text(4), text(5)) {
                ("NUMBER", Some(digits), Some(places)) => format!("NUMBER({digits},{places})"),
                (other, ..) => other.to_string(),
            };
            let Some(kind) = Kind::of(&native) else {
                return Ok(());
            };
            let same = |t: &&mut Table| t.name == name && t.namespace.as_deref() == Some(schema);
            let column = Column::new(column, kind.ty()).native(native);
            match tables.last_mut().filter(same) {
                Some(table) => table.columns.push(column),
                None => tables.push(Table::new(name, vec![column]).namespace(schema)),
            }
            Ok(())
        })?;
        if tables.is_empty() {
            let of = match settings.get("schema") {
                Some(schema) => format!("the schema '{}'", sql::stored(schema)),
                None => "this database".into(),
            };
            return Err(Error::new(format!(
                "There are no tables in {of} that you can use. Check its name, and that your role \
                 may use it. A name with small letters in it has to be between double quotes."
            )));
        }
        Ok(Tables { tables, can: can() })
    }

    fn rows(&self, asked: &Rows, answer: &mut Answer) -> Result<()> {
        let (query, out) = sql::rows(asked)?;
        send(&asked.settings, &query, &out, answer)
    }

    fn results(&self, asked: &Results, answer: &mut Answer) -> Result<()> {
        let (query, out) = sql::results(asked)?;
        send(&asked.settings, &query, &out, answer)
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

fn send(settings: &Settings, query: &str, out: &[Type], answer: &mut Answer) -> Result<()> {
    Server::new(settings)?.each(query, |row| {
        if row.len() != out.len() {
            return Err(Error::new(
                "Snowflake sent other columns than were asked for.",
            ));
        }
        let cells = row.iter().zip(out).map(|(value, ty)| match value {
            Some(text) => cell(text, *ty),
            None => Ok(Cell::Blank),
        });
        answer.row(&cells.collect::<Result<Vec<_>>>()?)
    })
}

/// A value, from how Snowflake writes it.
fn cell(text: &str, ty: Type) -> Result<Cell<'_>> {
    Ok(match ty {
        Type::Integer => {
            // One without places can still be written with them.
            let whole = match text.split_once('.') {
                Some((whole, places)) if places.bytes().all(|b| b == b'0') => whole,
                _ => text,
            };
            Cell::Integer(whole.parse().map_err(|_| {
                Error::new(format!(
                    "There is a number that is too large to be shown exactly: {text}. In a view, \
                     turn its column into text, or into FLOAT if the last digits do not matter."
                ))
            })?)
        }
        Type::Number => match text.parse::<f64>() {
            // There is no such thing as less than nothing: -0 is 0.
            Ok(n) if n.is_finite() => Cell::Number(n + 0.0),
            Ok(_) => Cell::Blank,
            Err(_) => {
                let what = format!("Snowflake sent '{text}', which is not a number.");
                return Err(Error::new(what));
            }
        },
        Type::YesNo => Cell::YesNo(matches!(text, "true" | "TRUE" | "1")),
        Type::Text | Type::Date | Type::DateTime => Cell::Text(text),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_read_as_they_are_written() {
        let read = |text, ty| cell(text, ty).unwrap();
        assert_eq!(read("-12", Type::Integer), Cell::Integer(-12));
        assert_eq!(read("7.000", Type::Integer), Cell::Integer(7));
        assert_eq!(read("1234.500", Type::Number), Cell::Number(1234.5));
        assert_eq!(read("1.5e+300", Type::Number), Cell::Number(1.5e300));
        for none in ["NaN", "inf", "-inf"] {
            assert_eq!(read(none, Type::Number), Cell::Blank);
        }
        let Cell::Number(none) = read("-0", Type::Number) else {
            panic!()
        };
        assert!(none.is_sign_positive());
        assert_eq!(read("true", Type::YesNo), Cell::YesNo(true));
        assert_eq!(read("false", Type::YesNo), Cell::YesNo(false));
        // Blanks or something close would be wrong without a word.
        assert!(cell("99999999999999999999", Type::Integer).is_err());
        assert!(cell("1.5", Type::Integer).is_err());
    }
}
