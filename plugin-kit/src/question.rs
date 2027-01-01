//! What a plugin is asked, and what it says about its tables.

use crate::{Error, Result};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub(crate) enum Question {
    Tables { settings: Settings },
    Rows(Rows),
    Results(Results),
    Workbook { path: PathBuf },
}

/// What the user filled in, by the `key` of each setting in `plugin.json`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(transparent)]
pub struct Settings(BTreeMap<String, String>);

impl Settings {
    /// What was filled in, unless that is nothing.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .get(key)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    }

    /// The same, with an error if it is nothing.
    pub fn needed(&self, key: &str) -> Result<&str> {
        let missing = || Error::new(format!("The setting '{key}' is not filled in."));
        self.get(key).ok_or_else(missing)
    }
}

/// What a column holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Type {
    Text,
    Integer,
    Number,
    YesNo,
    Date,
    DateTime,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Column {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: Type,
    /// The source's own word for the type. It comes back with each question about
    /// the column, so a plugin need not look it up again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<String>,
}

impl Column {
    pub fn new(name: impl Into<String>, ty: Type) -> Self {
        let name = name.into();
        let native = None;
        Column { name, ty, native }
    }

    pub fn native(mut self, word: impl Into<String>) -> Self {
        self.native = Some(word.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Table {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    pub columns: Vec<Column>,
}

impl Table {
    pub fn new(name: impl Into<String>, columns: Vec<Column>) -> Self {
        Table {
            name: name.into(),
            namespace: None,
            columns,
        }
    }

    pub fn namespace(mut self, name: impl Into<String>) -> Self {
        self.namespace = Some(name.into());
        self
    }
}

/// All tables, and what else can be asked about them.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Tables {
    pub tables: Vec<Table>,
    /// Leave out whatever does not work exactly as it is described here: a wrong
    /// total cannot be told from a right one.
    pub can: Vec<Can>,
}

impl From<Vec<Table>> for Tables {
    fn from(tables: Vec<Table>) -> Self {
        let can = Vec::new();
        Tables { tables, can }
    }
}

/// Something that can be asked of [`Plugin::results`](crate::Plugin::results).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Can {
    Total(Total),
    By(Period),
    Keep,
    Drop,
    Range,
    Dates,
    Contains,
    /// Join tables, keeping the unmatched rows of one side at most.
    Join,
    /// Join them and keep those of both.
    FullJoin,
}

impl Serialize for Can {
    fn serialize<S: Serializer>(&self, to: S) -> std::result::Result<S::Ok, S::Error> {
        let word = match self {
            Can::Total(total) => return total.serialize(to),
            Can::By(period) => return period.serialize(to),
            Can::Keep => "keep",
            Can::Drop => "drop",
            Can::Range => "range",
            Can::Dates => "dates",
            Can::Contains => "contains",
            Can::Join => "join",
            Can::FullJoin => "full_join",
        };
        to.serialize_str(word)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Total {
    Sum,
    Average,
    Min,
    Max,
    Count,
    Distinct,
}

impl Total {
    pub const ALL: [Total; 6] = [
        Total::Sum,
        Total::Average,
        Total::Min,
        Total::Max,
        Total::Count,
        Total::Distinct,
    ];
}

/// Part of a date to group by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Period {
    Year,
    Quarter,
    Month,
    Week,
    Day,
    Hour,
    Minute,
    QuarterOfYear,
    MonthOfYear,
    WeekOfYear,
    DayOfMonth,
    DayOfWeek,
    HourOfDay,
}

/// Which rows are wanted: all of a table.
#[derive(Debug, Clone, Deserialize)]
pub struct Rows {
    pub settings: Settings,
    pub table: String,
    #[serde(default)]
    pub namespace: Option<String>,
    pub columns: Vec<String>,
    /// The same ones, as the plugin described them. Empty if the application is
    /// older than 0.4.18.
    #[serde(default)]
    pub types: Vec<Column>,
}

/// Which part of a table, or which totals of it, are wanted.
#[derive(Debug, Clone, Deserialize)]
pub struct Results {
    pub settings: Settings,
    pub table: String,
    #[serde(default)]
    pub namespace: Option<String>,
    /// Further tables, joined in this order.
    #[serde(default)]
    pub joins: Vec<Join>,
    pub columns: Vec<Wanted>,
    /// One row for each combination of the columns that have no total.
    pub grouped: bool,
    /// A row has to satisfy all of them.
    pub filters: Vec<Filter>,
}

/// Another table, joined to those before it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Join {
    pub table: String,
    #[serde(default)]
    pub namespace: Option<String>,
    pub kind: JoinKind,
    /// Which table the first of each pair is in: 0 for the question's own, 1
    /// for that of the first join, and so on.
    #[serde(default)]
    pub to: usize,
    /// All of these have to be equal, and a blank equals nothing. The second is
    /// in this table.
    pub on: Vec<(Key, Key)>,
}

/// Whose rows are kept that match nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JoinKind {
    Inner,
    /// Those of the tables before it.
    Left,
    /// Those of this table.
    Right,
    Full,
}

/// A column to join by.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Key {
    pub column: String,
    #[serde(rename = "type")]
    pub ty: Type,
    #[serde(default)]
    pub native: Option<String>,
}

/// One value of each row of results.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Wanted {
    pub name: String,
    pub column: String,
    /// Which table the column is in, counted as for [`Join::to`].
    #[serde(default)]
    pub of: usize,
    /// Of the column in the table.
    #[serde(rename = "type")]
    pub ty: Type,
    #[serde(default)]
    pub native: Option<String>,
    #[serde(default)]
    pub total: Option<Total>,
    #[serde(default)]
    pub by: Option<Period>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(try_from = "Said")]
pub struct Filter {
    pub column: String,
    /// Which table the column is in, counted as for [`Join::to`].
    pub of: usize,
    /// Of the column in the table.
    pub ty: Type,
    pub native: Option<String>,
    /// Whether blanks satisfy it, whatever the test says.
    pub blanks: bool,
    pub test: Test,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Test {
    Keep(Vec<Value>),
    Drop(Vec<Value>),
    /// Both ends are part of it.
    Range {
        min: Option<f64>,
        max: Option<f64>,
    },
    /// The day `before` is not part of it.
    Dates {
        from: Option<String>,
        before: Option<String>,
    },
    /// Whatever its capitals.
    Contains(String),
}

/// A filter as it is written: which test it is shows in what it has.
#[derive(Deserialize)]
struct Said {
    column: String,
    #[serde(default)]
    of: usize,
    #[serde(rename = "type")]
    ty: Type,
    native: Option<String>,
    blanks: bool,
    keep: Option<Vec<Value>>,
    drop: Option<Vec<Value>>,
    min: Option<f64>,
    max: Option<f64>,
    from: Option<String>,
    before: Option<String>,
    contains: Option<String>,
}

impl TryFrom<Said> for Filter {
    type Error = &'static str;

    fn try_from(said: Said) -> std::result::Result<Self, Self::Error> {
        let Said { min, max, .. } = said;
        let test = match (said.keep, said.drop, said.contains) {
            (Some(values), ..) => Test::Keep(values),
            (_, Some(values), _) => Test::Drop(values),
            (.., Some(text)) => Test::Contains(text),
            _ if min.is_some() || max.is_some() => Test::Range { min, max },
            _ if said.from.is_some() || said.before.is_some() => Test::Dates {
                from: said.from,
                before: said.before,
            },
            // To let every row through would be a wrong answer.
            _ => return Err("a filter of an unknown kind"),
        };
        Ok(Filter {
            column: said.column,
            of: said.of,
            ty: said.ty,
            native: said.native,
            blanks: said.blanks,
            test,
        })
    }
}
