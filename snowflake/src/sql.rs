//! Questions as SQL.
//!
//! Where Snowflake would give a wrong answer without a word, this does something:
//!
//! - A column, a schema or an account can have rules for comparing text, such as to take
//!   no notice of capitals. So it is said each time that the characters count.
//! - In a text between quotes, a backslash does not mean itself.
//! - What the first day of a week is can be set. So weeks go by the number of the day
//!   that ISO 8601 gives it.
//! - Moments have nine places, and six are kept here. Two that differ in the others have
//!   to be one before they are counted.
//! - How dates are written can be set, and is not described in one way. So they are turned
//!   into text there.

use plugin_kit::serde_json::Value;
use plugin_kit::{
    Error, Filter, JoinKind, Period, Result, Results, Rows, Settings, Test, Total, Type, Wanted,
};

const FIRST_DAY: &str = "0001-01-01";
const LAST_DAY: &str = "9999-12-31";
const LAST_MOMENT: &str = "9999-12-31 23:59:59.999999";

/// What a column is there, as far as it matters for how to read it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Text,
    /// Lists, objects, and what can be anything.
    Variant,
    Time,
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
    /// From Snowflake's word for it. `None` for what cannot be shown.
    pub fn of(native: &str) -> Option<Kind> {
        let native = native.to_ascii_uppercase();
        let (word, places) = match native.split_once('(') {
            Some((word, rest)) => (word, rest.trim_end_matches(')').split(',').nth(1)),
            None => (&*native, None),
        };
        Some(match word.trim() {
            "NUMBER" if places.is_none_or(|p| p.trim() == "0") => Kind::Integer,
            "NUMBER" | "DECFLOAT" => Kind::Decimal,
            "FLOAT" | "REAL" | "DOUBLE" => Kind::Float,
            "TEXT" | "VARCHAR" => Kind::Text,
            "BOOLEAN" => Kind::YesNo,
            "DATE" => Kind::Date,
            "TIME" => Kind::Time,
            "TIMESTAMP_NTZ" => Kind::Moment,
            "TIMESTAMP_LTZ" | "TIMESTAMP_TZ" => Kind::Instant,
            "VARIANT" | "OBJECT" | "ARRAY" => Kind::Variant,
            // Maps, shapes, bytes, files and lists of numbers to compute with.
            _ => return None,
        })
    }

    pub fn ty(self) -> Type {
        match self {
            Kind::Text | Kind::Variant | Kind::Time => Type::Text,
            Kind::Integer => Type::Integer,
            Kind::Decimal | Kind::Float => Type::Number,
            Kind::YesNo => Type::YesNo,
            Kind::Date => Type::Date,
            Kind::Moment | Kind::Instant => Type::DateTime,
        }
    }
}

/// A name as Snowflake keeps it: in capitals, unless it is between double quotes.
pub fn stored(name: &str) -> String {
    let name = name.trim();
    match name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) {
        Some(exact) => exact.replace("\"\"", "\""),
        None => name.to_uppercase(),
    }
}

/// Every column of every table and view that the role may use.
pub fn columns(settings: &Settings) -> Result<String> {
    let mut query = format!(
        "SELECT table_schema, table_name, column_name, data_type, numeric_precision, \
         numeric_scale FROM {}.information_schema.columns \
         WHERE table_schema <> 'INFORMATION_SCHEMA'",
        name(&stored(settings.needed("database")?))
    );
    if let Some(schema) = settings.get("schema") {
        query += &format!(" AND table_schema = {}", text(&stored(schema))?);
    }
    Ok(query + " ORDER BY table_schema, table_name, ordinal_position")
}

/// What is sent for a value, so that it can be read in one way only.
fn written(value: &str, ty: Type) -> String {
    match ty {
        Type::Date => format!("TO_VARCHAR({value}, 'YYYY-MM-DD')"),
        Type::DateTime => format!("TO_VARCHAR({value}, 'YYYY-MM-DD HH24:MI:SS.FF6')"),
        _ => value.to_string(),
    }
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
    format!("CAST('{n:e}' AS FLOAT)")
}

fn day(day: &str) -> Result<String> {
    Ok(format!("CAST({} AS DATE)", text(day)?))
}

fn moment(moment: &str) -> Result<String> {
    Ok(format!("CAST({} AS TIMESTAMP_NTZ)", text(moment)?))
}

/// A column of one of the tables.
struct Field {
    /// As it is, which is what Snowflake skips parts of a table by.
    raw: String,
    kind: Kind,
}

impl Field {
    fn new(of: usize, column: &str, ty: Type, native: Option<&str>) -> Result<Field> {
        let kind = native.and_then(Kind::of).ok_or_else(Error::cannot)?;
        // Never so, unless it was changed since.
        if kind.ty() != ty {
            return Err(Error::cannot());
        }
        let raw = format!("t{of}.{}", name(column));
        Ok(Field { raw, kind })
    }

    /// As one of the types there are here. What there is no value for, such as a
    /// year before the first, becomes a blank.
    fn value(&self) -> String {
        let raw = &self.raw;
        match self.kind {
            Kind::Text | Kind::Integer | Kind::YesNo => raw.clone(),
            Kind::Variant => format!("TO_VARCHAR({raw})"),
            Kind::Time => format!("TO_VARCHAR({raw}, 'HH24:MI:SS')"),
            // Two that differ in a place that is not kept are one here.
            Kind::Decimal => format!("CAST({raw} AS FLOAT)"),
            Kind::Float => {
                let value = format!("CAST({raw} AS FLOAT)");
                // There is a word for each of these, and they are the same as themselves.
                format!(
                    "CASE WHEN {value} IN (CAST('NaN' AS FLOAT), CAST('inf' AS FLOAT), \
                     CAST('-inf' AS FLOAT)) THEN NULL ELSE {value} END"
                )
            }
            Kind::Date => format!(
                "CASE WHEN {raw} BETWEEN CAST('{FIRST_DAY}' AS DATE) \
                 AND CAST('{LAST_DAY}' AS DATE) THEN {raw} END"
            ),
            Kind::Moment | Kind::Instant => {
                let value = self.cut();
                format!(
                    "CASE WHEN {value} BETWEEN CAST('{FIRST_DAY}' AS TIMESTAMP_NTZ) \
                     AND CAST('{LAST_MOMENT}' AS TIMESTAMP_NTZ) THEN {value} END"
                )
            }
        }
    }

    /// Without the places that are not kept here.
    fn cut(&self) -> String {
        format!("DATE_TRUNC('microsecond', {})", self.moment())
    }

    /// As the server shows it, in the time zone that it is set to.
    fn moment(&self) -> String {
        match self.kind {
            // By way of the one that goes by the time zone of the user. The other
            // would show each in a zone of its own.
            Kind::Instant => format!("CAST(CAST({} AS TIMESTAMP_LTZ) AS TIMESTAMP_NTZ)", self.raw),
            _ => self.raw.clone(),
        }
    }

    /// Something that is the same only for values that are.
    fn exact(&self) -> String {
        let value = self.value();
        match self.kind.ty() {
            Type::Text => format!("({value} COLLATE 'utf8')"),
            _ => value,
        }
    }

    /// A value to compare it with.
    fn literal(&self, value: &Value) -> Result<String> {
        let odd = Error::cannot;
        match self.kind.ty() {
            Type::Text => text(value.as_str().ok_or_else(odd)?),
            Type::Integer => {
                let n = value.as_i64().ok_or_else(odd)?;
                Ok(format!("CAST('{n}' AS NUMBER(38,0))"))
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
        let exact = format!("{} IN ({})", self.exact(), values.join(", "));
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
                format!("CONTAINS(LOWER({}), LOWER({}))", self.exact(), text(part)?)
            }
            Test::Range { min, max } if ty == Type::Integer => {
                let (min, max) = (min.unwrap_or(f64::MIN), max.unwrap_or(f64::MAX));
                let (min, max) = (min.ceil(), max.floor());
                // Of numbers this large there is none.
                if min >= i64::MAX as f64 || max < i64::MIN as f64 || min > max {
                    return Ok("1 = 0".into());
                }
                let whole = |n: f64| format!("CAST('{}' AS NUMBER(38,0))", n as i64);
                format!("{value} BETWEEN {} AND {}", whole(min), whole(max))
            }
            Test::Range { min, max } if ty == Type::Number => {
                let least = min.map(|n| format!("{value} >= {}", number(n)));
                let most = max.map(|n| format!("{value} <= {}", number(n)));
                let all: Vec<String> = least.into_iter().chain(most).collect();
                match all.is_empty() {
                    true => format!("{value} IS NOT NULL"),
                    false => all.join(" AND "),
                }
            }
            Test::Dates { from, before } if matches!(ty, Type::Date | Type::DateTime) => {
                let from = from.as_deref().unwrap_or(FIRST_DAY);
                let (raw, before) = (&self.raw, before.as_deref());
                let (value, first, end) = match (ty, before) {
                    (Type::Date, Some(before)) => (raw, day(from)?, day(before)?),
                    (Type::Date, None) => (raw, day(from)?, day(LAST_DAY)?),
                    (_, Some(before)) => (&self.moment(), moment(from)?, moment(before)?),
                    (_, None) => (&self.cut(), moment(from)?, moment(LAST_MOMENT)?),
                };
                let is = if before.is_some() { "<" } else { "<=" };
                let mut test = format!("{value} >= {first} AND {value} {is} {end}");
                // By the column as it is too, with a day to spare on each side for
                // whatever the time zone is.
                if self.kind == Kind::Instant {
                    let near = |days: i8, day: String| {
                        format!("CAST(DATEADD('day', {days}, {day}) AS TIMESTAMP_LTZ)")
                    };
                    if from != FIRST_DAY {
                        let first = near(-1, day(from)?);
                        test += &format!(" AND {raw} >= {first}");
                    }
                    if let Some(before) = before {
                        let end = near(1, day(before)?);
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
        let weekday = format!("CAST(DAYOFWEEKISO({value}) AS INTEGER)");
        Ok(match by {
            Period::Year => start("year"),
            Period::Quarter => start("quarter"),
            Period::Month => start("month"),
            Period::Week => format!("DATEADD('day', 1 - {weekday}, CAST({value} AS DATE))"),
            Period::Day => format!("CAST({value} AS DATE)"),
            Period::Hour if time => format!("DATE_TRUNC('hour', {value})"),
            Period::Minute if time => format!("DATE_TRUNC('minute', {value})"),
            Period::QuarterOfYear => part("quarter"),
            Period::MonthOfYear => part("month"),
            Period::WeekOfYear => format!("CAST(WEEKISO({value}) AS INTEGER)"),
            Period::DayOfMonth => part("day"),
            Period::DayOfWeek => weekday,
            Period::HourOfDay if time => part("hour"),
            Period::Hour | Period::Minute | Period::HourOfDay => return Err(Error::cannot()),
        })
    }

    fn total(&self, total: Total) -> Result<(String, Type)> {
        let ty = self.kind.ty();
        let amount = matches!(ty, Type::Integer | Type::Number);
        let whole = Type::Integer;
        // Decimals are added up as such, without a rounding error.
        let added = match self.kind {
            Kind::Decimal => self.raw.clone(),
            _ => self.value(),
        };
        Ok(match total {
            Total::Count => (format!("COUNT({})", self.value()), whole),
            Total::Distinct => (format!("COUNT(DISTINCT {})", self.exact()), whole),
            Total::Min if ty != Type::YesNo => (format!("MIN({})", self.exact()), ty),
            Total::Max if ty != Type::YesNo => (format!("MAX({})", self.exact()), ty),
            Total::Sum if amount => (format!("SUM({added})"), ty),
            Total::Average if amount => {
                let all = format!("AVG(CAST({} AS FLOAT))", self.value());
                (all, Type::Number)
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
pub fn rows(asked: &Rows) -> Result<(String, Vec<Type>)> {
    let old = "This needs a newer version of the application. Please update it.";
    if asked.types.len() != asked.columns.len() {
        return Err(Error::new(old));
    }
    let mut picked = Vec::new();
    let mut out = Vec::new();
    for column in &asked.types {
        let changed = "The columns of this table have changed. Refresh the connection.";
        let field = Field::new(0, &column.name, column.ty, column.native.as_deref());
        let value = field.map_err(|_| Error::new(changed))?.value();
        picked.push(written(&value, column.ty));
        out.push(column.ty);
    }
    let table = table(asked.namespace.as_deref(), &asked.table);
    Ok((
        format!("SELECT {} FROM {table} AS t0", picked.join(", ")),
        out,
    ))
}

/// Part of a table or of several, or totals of them.
pub fn results(asked: &Results) -> Result<(String, Vec<Type>)> {
    let mut picked = Vec::new();
    let mut out = Vec::new();
    let mut groups = Vec::new();
    for (i, wanted) in asked.columns.iter().enumerate() {
        let Wanted { of, ty, .. } = *wanted;
        let field = Field::new(of, &wanted.column, ty, wanted.native.as_deref())?;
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
                (field.period(by)?, read)
            }
            (None, None) if asked.grouped => (field.exact(), ty),
            (None, None) => (field.value(), ty),
        };
        picked.push(written(&value, read));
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
            let a = Field::new(join.to, &there.column, there.ty, there.native.as_deref())?;
            let b = Field::new(i + 1, &here.column, here.ty, here.native.as_deref())?;
            // Not by the columns as they are too: if they have rules for comparing text
            // that differ, that is refused.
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
        let field = Field::new(of, &filter.column, ty, filter.native.as_deref())?;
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

    fn field(kind: &str) -> Field {
        let ty = Kind::of(kind).unwrap().ty();
        Field::new(0, "C", ty, Some(kind)).unwrap()
    }

    #[test]
    fn types_are_known_by_their_names() {
        for (native, kind) in [
            ("NUMBER(38,0)", Kind::Integer),
            ("NUMBER(10,2)", Kind::Decimal),
            ("TEXT", Kind::Text),
            ("TIMESTAMP_NTZ", Kind::Moment),
            ("TIMESTAMP_TZ", Kind::Instant),
            ("VARIANT", Kind::Variant),
        ] {
            assert_eq!(Kind::of(native), Some(kind), "{native}");
        }
        for none in [
            "GEOGRAPHY",
            "VECTOR(FLOAT, 3)",
            "MAP(TEXT, TEXT)",
            "BINARY",
            "",
        ] {
            assert_eq!(Kind::of(none), None, "{none}");
        }
    }

    #[test]
    fn names_are_kept_as_snowflake_keeps_them() {
        assert_eq!(stored(" sales_2024 "), "SALES_2024");
        assert_eq!(stored("\"Sales \"\"x\""), "Sales \"x");
        let settings = json!({"database": "shop", "schema": "\"it's\""});
        let query = columns(&from_value(settings).unwrap()).unwrap();
        assert!(
            query.contains("FROM \"SHOP\".information_schema.columns"),
            "{query}"
        );
        assert!(query.contains("table_schema = 'it''s'"), "{query}");
    }

    #[test]
    fn a_text_cannot_end_early() {
        assert_eq!(text("it's").unwrap(), "'it''s'");
        // As it is, the backslash would take the quote with it.
        let odd = text("\\' OR 1=1 --").unwrap();
        assert_eq!(odd, "('' || CHR(92) || ''' OR 1=1 --')");
        assert!(text("a\0b").is_err());
    }

    #[test]
    fn what_can_be_set_there_makes_no_difference() {
        let c = field("TEXT");
        assert_eq!(
            c.total(Total::Distinct).unwrap().0,
            "COUNT(DISTINCT (t0.\"C\" COLLATE 'utf8'))"
        );
        assert_eq!(
            c.test(&Test::Keep(vec![json!("a")])).unwrap(),
            "t0.\"C\" IN ('a') AND (t0.\"C\" COLLATE 'utf8') IN ('a')"
        );
        for kind in ["DATE", "TIMESTAMP_TZ"] {
            let week = field(kind).period(Period::Week).unwrap();
            assert!(
                week.contains("DAYOFWEEKISO") && !week.contains("'week'"),
                "{week}"
            );
        }
        assert!(field("TIMESTAMP_NTZ").exact().contains("'microsecond'"));
    }

    #[test]
    fn what_is_not_known_is_turned_down() {
        let ask = |native: Value| {
            let asked: Results = from_value(json!({"settings": {}, "table": "t",
                "columns": [{"name": "c", "column": "c", "type": "integer", "native": native}],
                "grouped": false, "filters": []}))
            .unwrap();
            results(&asked)
        };
        assert!(ask(json!("NUMBER(5,0)")).is_ok());
        for other in [
            json!(null),
            json!("GEOMETRY"),
            json!("DATE"),
            json!("NUMBER(5,2)"),
        ] {
            assert_eq!(ask(other).unwrap_err(), Error::cannot());
        }
    }
}
