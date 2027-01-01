//! Questions as SQL.
//!
//! What Redshift does differently from what is meant here, all of it without a
//! word:
//!
//! - Spaces at the end of a text do not count when it is compared. So texts are
//!   compared with a [`MARK`] after them.
//! - A database or a column can be set to take no notice of capitals.
//! - The average of whole numbers is a whole number, and that of decimals has
//!   no more places than they have.
//! - `TEXT`, and `VARCHAR` without a length, can mean 256 bytes.
//! - Whether a backslash in a text means itself is not said anywhere.
//!
//! Only what PostgreSQL has too is used otherwise, so that it can be tested.

use plugin_kit::serde_json::Value;
use plugin_kit::{
    Error, Filter, JoinKind, Period, Result, Results, Rows, Test, Total, Type, Wanted,
};

/// Comes before every character that there is in a text, so that the order
/// stays the same.
pub const MARK: char = '\u{1}';

/// The longest there can be.
const TEXT: &str = "VARCHAR(65535)";
const FIRST_DAY: &str = "0001-01-01";
const LAST_DAY: &str = "9999-12-31";
const LAST_MOMENT: &str = "9999-12-31 23:59:59.999999";

/// What a column is there, as far as it matters for how to read it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Text,
    /// Filled up with spaces, which mean nothing.
    Padded,
    /// Lists and objects.
    Super,
    /// Anything that is shown as text, such as a time of day.
    Other,
    Integer,
    Decimal,
    Float,
    YesNo,
    Date,
    Moment,
    /// With a time zone.
    Instant,
}

impl Kind {
    /// From Redshift's word for it, which is another for the tables of Spectrum.
    /// `None` for what cannot be shown.
    pub fn of(native: &str) -> Option<Kind> {
        let native = native.to_lowercase();
        let end = native.find(['(', '<']).unwrap_or(native.len());
        Some(match native[..end].trim() {
            "timestamp" if native.ends_with("with time zone") => Kind::Instant,
            "timestamp with time zone" | "timestamptz" => Kind::Instant,
            "timestamp without time zone" | "timestamp" => Kind::Moment,
            "date" => Kind::Date,
            "tinyint" | "smallint" | "integer" | "int" | "bigint" | "int2" | "int4" | "int8" => {
                Kind::Integer
            }
            "numeric" | "decimal" => Kind::Decimal,
            "real" | "float" | "float4" | "float8" | "double" | "double precision" => Kind::Float,
            "boolean" | "bool" => Kind::YesNo,
            "character varying" | "varchar" | "nvarchar" | "text" | "string" => Kind::Text,
            "character" | "char" | "nchar" | "bpchar" => Kind::Padded,
            "super" => Kind::Super,
            "geometry" | "geography" | "hllsketch" | "varbyte" | "binary varying" | "varbinary"
            | "binary" | "struct" | "array" | "map" | "" => return None,
            _ => Kind::Other,
        })
    }

    pub fn ty(self) -> Type {
        match self {
            Kind::Text | Kind::Padded | Kind::Super | Kind::Other => Type::Text,
            Kind::Integer => Type::Integer,
            Kind::Decimal | Kind::Float => Type::Number,
            Kind::YesNo => Type::YesNo,
            Kind::Date => Type::Date,
            Kind::Moment | Kind::Instant => Type::DateTime,
        }
    }
}

/// How a value that comes back is to be read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Out {
    Plain(Type),
    /// A text with a [`MARK`] after it.
    Marked,
}

/// A name of a table or column.
fn name(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

/// A text that means the same whether or not a backslash does.
pub fn text(value: &str) -> Result<String> {
    // It would end there.
    if value.contains('\0') {
        return Err(Error::cannot());
    }
    let parts = value
        .split('\\')
        .map(|part| format!("'{}'", part.replace('\'', "''")));
    let all = parts.collect::<Vec<_>>().join(" || CHR(92) || ");
    Ok(match value.contains('\\') {
        true => format!("({all})"),
        false => all,
    })
}

fn number(n: f64) -> String {
    format!("CAST('{n:e}' AS DOUBLE PRECISION)")
}

fn day(day: &str) -> Result<String> {
    Ok(format!("CAST({} AS DATE)", text(day)?))
}

fn moment(moment: &str) -> Result<String> {
    Ok(format!("CAST({} AS TIMESTAMP)", text(moment)?))
}

/// A column of one of the tables.
struct Field {
    /// As it is, which is what Redshift skips parts of a table by.
    raw: String,
    kind: Kind,
    /// Whether it is Redshift.
    own: bool,
}

impl Field {
    fn new(of: usize, column: &str, ty: Type, native: Option<&str>, own: bool) -> Result<Field> {
        let kind = native.and_then(Kind::of).ok_or_else(Error::cannot)?;
        // Never so, unless it was changed since.
        if kind.ty() != ty {
            return Err(Error::cannot());
        }
        let raw = format!("t{of}.{}", name(column));
        Ok(Field { raw, kind, own })
    }

    /// As one of the types there are here. What there is no value for, such as a
    /// year before the first, becomes a blank.
    fn value(&self) -> String {
        let raw = &self.raw;
        match self.kind {
            Kind::Text | Kind::Integer | Kind::YesNo => raw.clone(),
            Kind::Padded | Kind::Other => format!("CAST({raw} AS {TEXT})"),
            Kind::Super => format!("JSON_SERIALIZE({raw})"),
            // Two that differ in a place that is not kept are one here.
            Kind::Decimal => format!("CAST({raw} AS DOUBLE PRECISION)"),
            Kind::Float => {
                let value = format!("CAST({raw} AS DOUBLE PRECISION)");
                let (least, most) = (number(f64::MIN), number(f64::MAX));
                // Written so that it holds wherever one puts what is not a number.
                format!("CASE WHEN {value} BETWEEN {least} AND {most} THEN {value} END")
            }
            Kind::Date => format!(
                "CASE WHEN {raw} BETWEEN CAST('{FIRST_DAY}' AS DATE) \
                 AND CAST('{LAST_DAY}' AS DATE) THEN {raw} END"
            ),
            Kind::Moment | Kind::Instant => {
                let value = self.moment();
                format!(
                    "CASE WHEN {value} BETWEEN CAST('{FIRST_DAY}' AS TIMESTAMP) \
                     AND CAST('{LAST_MOMENT}' AS TIMESTAMP) THEN {value} END"
                )
            }
        }
    }

    /// As the server shows it, in the time zone that it is set to.
    fn moment(&self) -> String {
        match self.kind {
            Kind::Instant => format!("CAST({} AS TIMESTAMP)", self.raw),
            _ => self.raw.clone(),
        }
    }

    /// Something that is the same only for values that are.
    fn exact(&self) -> String {
        let value = self.value();
        match (self.kind.ty(), self.own) {
            (Type::Text, true) => format!("(COLLATE({value}, 'case_sensitive') || CHR(1))"),
            (Type::Text, false) => format!("({value} || CHR(1))"),
            _ => value,
        }
    }

    fn out(&self) -> Out {
        match self.kind.ty() {
            Type::Text => Out::Marked,
            ty => Out::Plain(ty),
        }
    }

    /// A value to compare it with.
    fn literal(&self, value: &Value) -> Result<String> {
        let odd = Error::cannot;
        match self.kind.ty() {
            Type::Text => text(value.as_str().ok_or_else(odd)?),
            Type::Integer => {
                let n = value.as_i64().ok_or_else(odd)?;
                Ok(format!("CAST('{n}' AS BIGINT)"))
            }
            Type::Number => Ok(number(value.as_f64().ok_or_else(odd)?)),
            Type::YesNo => Ok(match value.as_bool().ok_or_else(odd)? {
                true => "TRUE".into(),
                false => "FALSE".into(),
            }),
            Type::Date => day(value.as_str().ok_or_else(odd)?),
            Type::DateTime => moment(value.as_str().ok_or_else(odd)?),
        }
    }

    /// That it is one of some values.
    fn among(&self, values: &[Value]) -> Result<String> {
        if values.is_empty() {
            return Ok("1 = 0".into());
        }
        let values = values.iter().map(|v| self.literal(v));
        let values = values.collect::<Result<Vec<_>>>()?;
        let plain = format!("{} IN ({})", self.value(), values.join(", "));
        if self.kind.ty() != Type::Text {
            return Ok(plain);
        }
        let marked: Vec<String> = values.iter().map(|v| format!("{v} || CHR(1)")).collect();
        let exact = format!("{} IN ({})", self.exact(), marked.join(", "));
        // The first lets some too many through, but by the column as it is.
        Ok(match self.kind {
            Kind::Text => format!("{plain} AND {exact}"),
            _ => exact,
        })
    }

    fn test(&self, test: &Test) -> Result<String> {
        let value = self.value();
        let ty = self.kind.ty();
        Ok(match test {
            Test::Keep(values) => self.among(values)?,
            Test::Drop(values) if values.is_empty() => format!("{value} IS NOT NULL"),
            Test::Drop(values) => {
                format!("{value} IS NOT NULL AND NOT ({})", self.among(values)?)
            }
            Test::Contains(part) if part.is_empty() => format!("{value} IS NOT NULL"),
            Test::Contains(part) => {
                format!("STRPOS(LOWER({value}), LOWER({})) > 0", text(part)?)
            }
            Test::Range { min, max } if ty == Type::Integer => {
                let (min, max) = (min.unwrap_or(f64::MIN), max.unwrap_or(f64::MAX));
                let (min, max) = (min.ceil(), max.floor());
                // Of numbers this large there is none.
                if min >= i64::MAX as f64 || max < i64::MIN as f64 || min > max {
                    return Ok("1 = 0".into());
                }
                let whole = |n: f64| format!("CAST('{}' AS BIGINT)", n as i64);
                format!("{value} BETWEEN {} AND {}", whole(min), whole(max))
            }
            Test::Range { min, max } if ty == Type::Number => {
                let (min, max) = (min.unwrap_or(f64::MIN), max.unwrap_or(f64::MAX));
                format!("{value} BETWEEN {} AND {}", number(min), number(max))
            }
            Test::Dates { from, before } if matches!(ty, Type::Date | Type::DateTime) => {
                let from = from.as_deref().unwrap_or(FIRST_DAY);
                let (raw, before) = (&self.raw, before.as_deref());
                let (value, first, end) = match (ty, before) {
                    (Type::Date, Some(before)) => (raw, day(from)?, day(before)?),
                    (Type::Date, None) => (raw, day(from)?, day(LAST_DAY)?),
                    (_, Some(before)) => (&self.moment(), moment(from)?, moment(before)?),
                    (_, None) => (&self.moment(), moment(from)?, moment(LAST_MOMENT)?),
                };
                let is = if before.is_some() { "<" } else { "<=" };
                let mut test = format!("{value} >= {first} AND {value} {is} {end}");
                // By the column as it is too, with a day to spare on each side for
                // whatever the time zone is.
                if self.kind == Kind::Instant {
                    let near = |day: String| format!("CAST({day} AS TIMESTAMPTZ)");
                    if from != FIRST_DAY {
                        let first = near(format!("{} - 1", day(from)?));
                        test += &format!(" AND {raw} >= {first}");
                    }
                    if let Some(before) = before {
                        let end = near(format!("{} + 1", day(before)?));
                        test += &format!(" AND {raw} < {end}");
                    }
                }
                test
            }
            Test::Range { .. } | Test::Dates { .. } => return Err(Error::cannot()),
        })
    }

    fn period(&self, by: Period) -> Result<String> {
        let value = self.value();
        if !matches!(self.kind.ty(), Type::Date | Type::DateTime) {
            return Err(Error::cannot());
        }
        let time = self.kind.ty() == Type::DateTime;
        let start = |unit: &str| format!("CAST(DATE_TRUNC('{unit}', {value}) AS DATE)");
        let part = |part: &str| format!("CAST(EXTRACT({part} FROM {value}) AS INTEGER)");
        // Redshift counts from 0 for Sunday.
        let since_monday = format!("(({} + 6) % 7)", part("dow"));
        let monday = format!("(CAST({value} AS DATE) - {since_monday})");
        Ok(match by {
            Period::Year => start("year"),
            Period::Quarter => start("quarter"),
            Period::Month => start("month"),
            Period::Week => monday,
            Period::Day => format!("CAST({value} AS DATE)"),
            Period::Hour if time => format!("DATE_TRUNC('hour', {value})"),
            Period::Minute if time => format!("DATE_TRUNC('minute', {value})"),
            Period::QuarterOfYear => part("quarter"),
            Period::MonthOfYear => part("month"),
            // That of its Thursday, which is always in the year that the week
            // belongs to.
            Period::WeekOfYear => {
                format!("((CAST(EXTRACT(doy FROM {monday} + 3) AS INTEGER) - 1) / 7 + 1)")
            }
            Period::DayOfMonth => part("day"),
            Period::DayOfWeek => format!("({since_monday} + 1)"),
            Period::HourOfDay if time => part("hour"),
            Period::Hour | Period::Minute | Period::HourOfDay => return Err(Error::cannot()),
        })
    }

    fn total(&self, total: Total) -> Result<(String, Out)> {
        let ty = self.kind.ty();
        let amount = matches!(ty, Type::Integer | Type::Number);
        let whole = Out::Plain(Type::Integer);
        // Decimals are added up as such, without a rounding error.
        let added = match self.kind {
            Kind::Decimal => self.raw.clone(),
            _ => self.value(),
        };
        Ok(match total {
            Total::Count => (format!("COUNT({})", self.value()), whole),
            Total::Distinct => (format!("COUNT(DISTINCT {})", self.exact()), whole),
            Total::Min if ty != Type::YesNo => (format!("MIN({})", self.exact()), self.out()),
            Total::Max if ty != Type::YesNo => (format!("MAX({})", self.exact()), self.out()),
            Total::Sum if amount => (format!("SUM({added})"), self.out()),
            Total::Average if amount => {
                let all = format!("AVG(CAST({} AS DOUBLE PRECISION))", self.value());
                (all, Out::Plain(Type::Number))
            }
            _ => return Err(Error::cannot()),
        })
    }
}

fn table(namespace: Option<&str>, table: &str) -> String {
    match namespace {
        Some(schema) => format!("{}.{}", name(schema), name(table)),
        None => name(table),
    }
}

/// All rows of a table, and how each value is to be read.
pub fn rows(asked: &Rows, own: bool) -> Result<(String, Vec<Out>)> {
    let old = "This needs a newer version of the application. Please update it.";
    if asked.types.len() != asked.columns.len() {
        return Err(Error::new(old));
    }
    let mut picked = Vec::new();
    let mut out = Vec::new();
    for column in &asked.types {
        let changed = "The columns of this table have changed. Refresh the connection.";
        let field = Field::new(0, &column.name, column.ty, column.native.as_deref(), own);
        picked.push(field.map_err(|_| Error::new(changed))?.value());
        out.push(Out::Plain(column.ty));
    }
    let table = table(asked.namespace.as_deref(), &asked.table);
    Ok((
        format!("SELECT {} FROM {table} AS t0", picked.join(", ")),
        out,
    ))
}

/// Part of a table or of several, or totals of them.
pub fn results(asked: &Results, own: bool) -> Result<(String, Vec<Out>)> {
    let mut picked = Vec::new();
    let mut out = Vec::new();
    let mut groups = Vec::new();
    for (i, wanted) in asked.columns.iter().enumerate() {
        let Wanted { of, ty, .. } = *wanted;
        let field = Field::new(of, &wanted.column, ty, wanted.native.as_deref(), own)?;
        let (value, read) = match (wanted.total, wanted.by) {
            (Some(total), _) => field.total(total)?,
            (None, Some(by)) => {
                let read = match by {
                    Period::Year | Period::Quarter | Period::Month | Period::Week | Period::Day => {
                        Type::Date
                    }
                    Period::Hour | Period::Minute => Type::DateTime,
                    _ => Type::Integer,
                };
                (field.period(by)?, Out::Plain(read))
            }
            (None, None) if asked.grouped => (field.exact(), field.out()),
            (None, None) => (field.value(), Out::Plain(ty)),
        };
        picked.push(value);
        out.push(read);
        if wanted.total.is_none() {
            groups.push((i + 1).to_string());
        }
    }
    if picked.is_empty() {
        return Err(Error::cannot());
    }

    let mut sql = format!(
        "SELECT {} FROM {} AS t0",
        picked.join(", "),
        table(asked.namespace.as_deref(), &asked.table)
    );
    for (i, join) in asked.joins.iter().enumerate() {
        let kind = match join.kind {
            JoinKind::Inner => "INNER",
            JoinKind::Left => "LEFT",
            JoinKind::Right => "RIGHT",
            JoinKind::Full => "FULL",
        };
        let mut on = Vec::new();
        for (there, here) in &join.on {
            let a = Field::new(
                join.to,
                &there.column,
                there.ty,
                there.native.as_deref(),
                own,
            )?;
            let b = Field::new(i + 1, &here.column, here.ty, here.native.as_deref(), own)?;
            // By the columns as they are too, which is how Redshift spreads tables.
            if a.kind == Kind::Text && b.kind == Kind::Text {
                on.push(format!("{} = {}", a.raw, b.raw));
            }
            on.push(format!("{} = {}", a.exact(), b.exact()));
        }
        if on.is_empty() {
            return Err(Error::cannot());
        }
        let table = table(join.namespace.as_deref(), &join.table);
        let at = i + 1;
        sql += &format!(" {kind} JOIN {table} AS t{at} ON {}", on.join(" AND "));
    }

    let mut tests = Vec::new();
    for filter in &asked.filters {
        let Filter { of, ty, blanks, .. } = *filter;
        let field = Field::new(of, &filter.column, ty, filter.native.as_deref(), own)?;
        let test = field.test(&filter.test)?;
        tests.push(match blanks {
            true => format!("(({test}) OR {} IS NULL)", field.value()),
            false => format!("({test})"),
        });
    }
    if !tests.is_empty() {
        sql += &format!(" WHERE {}", tests.join(" AND "));
    }
    if asked.grouped && !groups.is_empty() {
        sql += &format!(" GROUP BY {}", groups.join(", "));
    }
    Ok((sql, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_kit::serde_json::{from_value, json};

    fn field(kind: &str, ty: Type) -> Field {
        Field::new(0, "c", ty, Some(kind), true).unwrap()
    }

    #[test]
    fn types_are_known_by_every_name_they_have() {
        for (native, kind) in [
            ("character varying", Kind::Text),
            ("varchar(20)", Kind::Text),
            ("character(3)", Kind::Padded),
            ("NUMERIC(10,2)", Kind::Decimal),
            ("timestamp without time zone", Kind::Moment),
            ("timestamp with time zone", Kind::Instant),
            ("timestamp(6) with time zone", Kind::Instant),
            ("time without time zone", Kind::Other),
            ("double precision", Kind::Float),
            ("super", Kind::Super),
        ] {
            assert_eq!(Kind::of(native), Some(kind), "{native}");
        }
        for none in ["geometry", "struct<a:int>", "binary varying(64)", ""] {
            assert_eq!(Kind::of(none), None, "{none}");
        }
    }

    #[test]
    fn a_text_cannot_end_early() {
        assert_eq!(text("it's").unwrap(), "'it''s'");
        // Where a backslash is special, this one would have let the rest out.
        assert_eq!(
            text("\\' OR 1=1 --").unwrap(),
            "('' || CHR(92) || ''' OR 1=1 --')"
        );
        assert!(text("a\0b").is_err());
        assert_eq!(name("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn texts_are_compared_exactly() {
        let c = field("character varying", Type::Text);
        let exact = "(COLLATE(t0.\"c\", 'case_sensitive') || CHR(1))";
        assert_eq!(
            c.total(Total::Distinct).unwrap().0,
            format!("COUNT(DISTINCT {exact})")
        );
        assert_eq!(
            c.test(&Test::Keep(vec![json!("a")])).unwrap(),
            format!("t0.\"c\" IN ('a') AND {exact} IN ('a' || CHR(1))")
        );
    }

    #[test]
    fn averages_are_not_whole_and_lengths_are_given() {
        for kind in ["integer", "bigint"] {
            let (sql, out) = field(kind, Type::Integer).total(Total::Average).unwrap();
            assert_eq!(sql, "AVG(CAST(t0.\"c\" AS DOUBLE PRECISION))");
            assert_eq!(out, Out::Plain(Type::Number));
        }
        assert!(
            field("time", Type::Text)
                .value()
                .ends_with("AS VARCHAR(65535))")
        );
    }

    #[test]
    fn ends_of_a_range_are_whole_for_whole_numbers() {
        let range = |min, max| {
            let c = field("smallint", Type::Integer);
            c.test(&Test::Range { min, max }).unwrap()
        };
        let between =
            "t0.\"c\" BETWEEN CAST('3' AS BIGINT) AND CAST('9223372036854775807' AS BIGINT)";
        assert_eq!(range(Some(2.5), None), between);
        assert_eq!(range(Some(1e30), None), "1 = 0");
        assert_eq!(range(Some(2.1), Some(2.9)), "1 = 0");
    }

    #[test]
    fn what_is_not_known_is_turned_down() {
        let ask = |native: Value| {
            let asked: Results = from_value(json!({"settings": {}, "table": "t",
                "columns": [{"name": "c", "column": "c", "type": "integer", "native": native}],
                "grouped": false, "filters": []}))
            .unwrap();
            results(&asked, true)
        };
        assert!(ask(json!("bigint")).is_ok());
        for other in [json!(null), json!("geometry"), json!("date")] {
            assert_eq!(ask(other).unwrap_err(), Error::cannot());
        }
    }
}
