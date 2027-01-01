//! Reads formulas of the original and writes them as SQL or as those of the
//! application.

use crate::data::{Book, Fid, Query, W};
use crate::re;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::rc::Rc;

/// What went wrong goes to the user.
pub type Res<T> = Result<T, String>;

pub fn cannot<T>(why: impl Into<String>) -> Res<T> {
    Err(why.into())
}

pub type N = Rc<Node>;

#[derive(Debug, PartialEq)]
pub enum Node {
    Int(i64),
    Num(f64),
    Str(String),
    Bool(bool),
    Null,
    Date(String),
    /// A setting: its title, type and value.
    Param(String, &'static str, N),
    Field(Fid),
    Bin(&'static str, N, N),
    Not(N),
    Neg(N),
    If(Vec<(N, N)>, N),
    Call(String, Vec<N>),
    Fixed(Vec<N>, N),
    /// Whether something is among the first by a total: of, by, how many, and
    /// whether the lowest.
    Top(N, N, i64, bool),
}
use Node::*;

pub fn n(node: Node) -> N {
    Rc::new(node)
}

pub fn bin(op: &'static str, a: N, b: N) -> N {
    n(Bin(op, a, b))
}

pub fn call(name: &str, args: Vec<N>) -> N {
    n(Call(name.into(), args))
}

impl Node {
    pub fn json(&self) -> Option<Value> {
        Some(match self {
            Int(v) => json!(v),
            Num(v) => json!(v),
            Str(v) | Date(v) => json!(v),
            Bool(v) => json!(v),
            _ => return None,
        })
    }

    fn is_plain(&self) -> bool {
        matches!(self, Int(_) | Num(_) | Str(_) | Bool(_) | Null | Date(_))
    }

    pub fn number(&self) -> Option<f64> {
        match self {
            Int(v) => Some(*v as f64),
            Num(v) => Some(*v),
            _ => None,
        }
    }

    fn word(&self) -> String {
        match self {
            Str(v) => v.to_lowercase(),
            _ => String::new(),
        }
    }
}

/// Marks a total that may leave out the filters, which is known later.
pub const UNFILTERED: &str = "\u{e002}";

fn is_across(name: &str) -> bool {
    re!(r"^(WINDOW_\w+|RUNNING_\w+|RANK\w*|SIZE|INDEX|FIRST|LAST|LOOKUP|TOTAL|PREVIOUS_VALUE)$").is_match(name)
}

fn is_total(name: &str) -> bool {
    matches!(
        name,
        "SUM" | "AVG" | "COUNT" | "COUNTD" | "MEDIAN" | "PERCENTILE" | "STDEV" | "VAR" | "ATTR" | "MIN" | "MAX"
    )
}

// -- reading -----------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Ref,
    Str,
    Date,
    Num,
    Name,
    Op,
    End,
}

/// What it is made of. Words are in capitals, as the language has them, and
/// beside that as they were written.
fn tokens(text: &str) -> Res<(Vec<(Kind, String)>, Vec<String>)> {
    let token: &Regex = re!(
        r#"(?xs)^(?:\s+|//[^\n]*|/\*.*?\*/
        |(?P<ref>\[(?:[^\]]|\]\])*\](?:\.\[(?:[^\]]|\]\])*\])?)
        |(?P<str>"(?:[^"]|"")*"|'(?:[^']|'')*')
        |(?P<date>\#[^\#]*\#)
        |(?P<num>[0-9]+\.?[0-9]*(?:[eE][+-]?[0-9]+)?|\.[0-9]+)
        |(?P<name>[A-Za-z_]\w*)
        |(?P<op><>|!=|==|<=|>=|[-+*/%^=<>(),{}:]))"#
    );
    let kinds = [
        ("ref", Kind::Ref),
        ("str", Kind::Str),
        ("date", Kind::Date),
        ("num", Kind::Num),
        ("name", Kind::Name),
        ("op", Kind::Op),
    ];
    let (mut out, mut raw) = (Vec::new(), Vec::new());
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let Some(m) = token.captures(rest) else {
            return cannot(format!("'{first}' means nothing here"));
        };
        for (name, kind) in kinds {
            if let Some(v) = m.name(name) {
                let v = v.as_str();
                raw.push(v.to_string());
                let v = if kind == Kind::Name { v.to_uppercase() } else { v.to_string() };
                out.push((kind, v));
            }
        }
        rest = &rest[m[0].len()..];
    }
    out.push((Kind::End, String::new()));
    raw.push(String::new());
    Ok((out, raw))
}

const OPS: [(&str, &str, u8); 16] = [
    ("OR", "OR", 1),
    ("AND", "AND", 2),
    ("=", "=", 4),
    ("==", "=", 4),
    ("<>", "<>", 4),
    ("!=", "<>", 4),
    ("<", "<", 4),
    (">", ">", 4),
    ("<=", "<=", 4),
    (">=", ">=", 4),
    ("+", "+", 5),
    ("-", "-", 5),
    ("*", "*", 6),
    ("/", "/", 6),
    ("%", "%", 6),
    ("^", "^", 8),
];

/// Finds what a formula refers to.
pub trait Names {
    fn resolve(&mut self, name: &str) -> Res<N>;
    /// What a total that goes by the fields of its sheet is for each of. `None`
    /// where there is no sheet to go by.
    fn level(&mut self, how: &str, dims: Vec<N>) -> Option<Res<Vec<N>>> {
        let _ = (how, dims);
        None
    }
    fn has_levels(&self) -> bool {
        false
    }
}

/// For what refers to nothing.
pub struct Nothing;

impl Names for Nothing {
    fn resolve(&mut self, _: &str) -> Res<N> {
        cannot("it uses a field")
    }
}

pub fn read(text: &str, names: &mut dyn Names) -> Res<N> {
    let (t, raw) = tokens(text)?;
    let mut p = Parser {
        t,
        raw,
        i: 0,
        deep: 0,
        names,
    };
    let e = p.expr(0)?;
    match &p.t[p.i] {
        (Kind::End, _) => Ok(e),
        (_, v) => cannot(format!("'{v}' is out of place")),
    }
}

struct Parser<'a> {
    t: Vec<(Kind, String)>,
    raw: Vec<String>,
    i: usize,
    deep: usize,
    names: &'a mut dyn Names,
}

impl Parser<'_> {
    fn peek(&self, v: &str) -> bool {
        let (kind, now) = &self.t[self.i];
        matches!(kind, Kind::Op | Kind::Name) && now == v
    }

    fn take(&mut self, v: &str) -> bool {
        let there = self.peek(v);
        self.i += usize::from(there);
        there
    }

    fn need(&mut self, v: &str) -> Res<()> {
        match self.take(v) {
            true => Ok(()),
            false => cannot(format!("there is no {v} where one is needed")),
        }
    }

    fn expr(&mut self, least: u8) -> Res<N> {
        self.deep += 1;
        if self.deep > 1000 {
            return cannot("it is nested too deeply");
        }
        let mut a = if self.take("NOT") {
            n(Not(self.expr(3)?))
        } else if self.take("-") {
            n(Neg(self.expr(7)?))
        } else if self.take("+") {
            self.expr(7)?
        } else {
            self.atom()?
        };
        loop {
            let (kind, now) = &self.t[self.i];
            let op = OPS.iter().find(|(o, ..)| o == now);
            let op = op.filter(|_| matches!(kind, Kind::Op | Kind::Name));
            let Some(&(_, op, level)) = op.filter(|(.., l)| *l >= least.max(1)) else {
                break;
            };
            self.i += 1;
            a = bin(op, a, self.expr(level + 1)?);
        }
        self.deep -= 1;
        Ok(a)
    }

    fn args(&mut self) -> Res<Vec<N>> {
        let mut out = Vec::new();
        while !self.take(")") {
            out.push(self.expr(0)?);
            if !self.take(",") {
                self.need(")")?;
                break;
            }
        }
        Ok(out)
    }

    fn dims(&mut self) -> Res<Vec<N>> {
        let mut dims = vec![self.expr(0)?];
        while self.take(",") {
            dims.push(self.expr(0)?);
        }
        self.need(":")?;
        Ok(dims)
    }

    fn atom(&mut self) -> Res<N> {
        let (kind, v) = self.t[self.i].clone();
        self.i += 1;
        match kind {
            Kind::Num => {
                let whole = (!v.contains(['.', 'e', 'E'])).then(|| v.parse().ok()).flatten();
                return Ok(n(match whole {
                    Some(whole) => Int(whole),
                    None => Num(v.parse().map_err(|_| format!("{v} is not a number"))?),
                }));
            }
            Kind::Str => {
                let mark = &v[..1];
                let inner = v[1..v.len() - 1].replace(&mark.repeat(2), mark);
                return Ok(n(Str(inner)));
            }
            Kind::Date => return date_of(&v),
            Kind::Ref => return self.names.resolve(&v),
            _ => {}
        }
        match v.as_str() {
            "(" => {
                let e = self.expr(0)?;
                self.need(")")?;
                return Ok(e);
            }
            "{" => {
                let how = ["FIXED", "INCLUDE", "EXCLUDE"].into_iter().find(|h| self.take(h));
                let how = how.unwrap_or("FIXED");
                if how != "FIXED" && !self.names.has_levels() {
                    return cannot(format!("it totals with {how}"));
                }
                let (at, deep) = (self.i, self.deep);
                let mut dims = Vec::new();
                if !self.take(":") {
                    match self.dims() {
                        Ok(found) => dims = found,
                        Err(_) => (self.i, self.deep) = (at, deep),
                    }
                }
                let e = self.expr(0)?;
                self.need("}")?;
                if how != "FIXED" {
                    dims = self.names.level(how, dims).unwrap_or_else(|| cannot(format!("it totals with {how}")))?;
                }
                return Ok(n(Fixed(dims, e)));
            }
            "TRUE" | "FALSE" => return Ok(n(Bool(v == "TRUE"))),
            "NULL" => return Ok(n(Null)),
            "IF" => {
                let mut cases = Vec::new();
                loop {
                    let c = self.expr(0)?;
                    self.need("THEN")?;
                    cases.push((c, self.expr(0)?));
                    if !self.take("ELSEIF") {
                        break;
                    }
                }
                return self.otherwise(cases);
            }
            "CASE" => {
                let of = self.expr(0)?;
                let mut cases = Vec::new();
                while self.take("WHEN") {
                    let w = self.expr(0)?;
                    self.need("THEN")?;
                    cases.push((bin("=", of.clone(), w), self.expr(0)?));
                }
                return self.otherwise(cases);
            }
            _ => {}
        }
        if kind == Kind::Name && self.take("(") {
            let a = self.args()?;
            if v == "IIF" {
                let [test, then, rest @ ..] = &a[..] else {
                    return cannot("its IIF has too little in it");
                };
                let rest = rest.first().cloned().unwrap_or_else(|| n(Null));
                return Ok(n(If(vec![(test.clone(), then.clone())], rest)));
            }
            if let ("MIN" | "MAX", [x, y]) = (v.as_str(), &a[..]) {
                let op = if v == "MIN" { "<=" } else { ">=" };
                let test = bin(op, x.clone(), y.clone());
                return Ok(n(If(vec![(test, x.clone())], y.clone())));
            }
            if let ("MAKEDATE", [year, month, day]) = (v.as_str(), &a[..])
                && let (Int(year), Int(month), Int(day)) = (&**year, &**month, &**day)
                && let Ok(day) = date_of(&format!("{year:04}-{month:02}-{day:02}"))
            {
                return Ok(day);
            }
            return Ok(n(Call(v, a)));
        }
        // Brackets are only needed around names with a space in them.
        if kind == Kind::Name
            && let Ok(found) = self.names.resolve(&format!("[{}]", self.raw[self.i - 1]))
        {
            return Ok(found);
        }
        cannot(match v.is_empty() {
            true => "it stops halfway".to_string(),
            false => format!("'{v}' is out of place"),
        })
    }

    fn otherwise(&mut self, cases: Vec<(N, N)>) -> Res<N> {
        let other = if self.take("ELSE") { self.expr(0)? } else { n(Null) };
        self.need("END")?;
        Ok(n(If(cases, other)))
    }
}

pub fn date_of(text: &str) -> Res<N> {
    Ok(n(Date(day_of(text)?)))
}

pub fn day_of(text: &str) -> Res<String> {
    match re!(r"^#?([0-9]{4}-[0-9]{2}-[0-9]{2})(?: 00:00:00)?#?$").captures(text) {
        Some(m) => Ok(m[1].to_string()),
        None => cannot(format!("{text} is not a day")),
    }
}

// -- what is in one ----------------------------------------------------------

pub fn children(n: &Node) -> Vec<&N> {
    match n {
        Bin(_, a, b) | Top(a, b, ..) => vec![a, b],
        Not(a) | Neg(a) => vec![a],
        If(cases, other) => cases.iter().flat_map(|(c, v)| [c, v]).chain([other]).collect(),
        Call(_, args) => args.iter().collect(),
        Fixed(dims, e) => dims.iter().chain([e]).collect(),
        _ => Vec::new(),
    }
}

impl Book {
    fn made_of(&self, f: Fid, test: impl Fn(&Node) -> bool) -> bool {
        self.fields[f].ast.as_ref().is_some_and(|ast| test(ast))
    }

    /// Whether it is about many rows, as seen from outside.
    pub fn aggregated(&self, n: &Node) -> bool {
        match n {
            Fixed(..) | Top(..) => false,
            Field(f) => self.made_of(*f, |a| self.aggregated(a)),
            Call(name, _) if is_across(name) || is_total(name) => true,
            _ => children(n).into_iter().any(|c| self.aggregated(c)),
        }
    }

    /// Whether a field is a total by itself.
    pub fn totals(&self, f: Fid) -> bool {
        self.made_of(f, |a| self.aggregated(a))
    }

    /// Whether a total of its own is worked out in it.
    pub fn frozen_total(&self, n: &Node) -> bool {
        match n {
            Field(f) => self.made_of(*f, |a| self.frozen_total(a)),
            Fixed(..) | Top(..) => true,
            _ => children(n).into_iter().any(|c| self.frozen_total(c)),
        }
    }

    /// Whether it looks at other marks of the chart.
    pub fn across(&self, n: &Node) -> bool {
        match n {
            Field(f) => self.made_of(*f, |a| self.across(a)),
            Call(name, _) if is_across(name) => true,
            _ => children(n).into_iter().any(|c| self.across(c)),
        }
    }

    pub fn field_across(&self, f: Fid) -> bool {
        self.made_of(f, |a| self.across(a))
    }

    /// The columns it comes down to.
    pub fn columns(&self, n: &Node) -> Vec<Fid> {
        match n {
            Field(f) => match &self.fields[*f].ast {
                Some(ast) => self.columns(ast),
                None => vec![*f],
            },
            _ => children(n).into_iter().flat_map(|c| self.columns(c)).collect(),
        }
    }

    fn has_columns(&self, n: &Node) -> bool {
        match n {
            Field(f) => self.fields[*f].ast.as_ref().is_none_or(|a| self.has_columns(a)),
            _ => children(n).into_iter().any(|c| self.has_columns(c)),
        }
    }

    /// Whether it is the same for every row, though a setting may change it.
    pub fn fieldless(&self, n: &Node) -> bool {
        !self.has_columns(n) && !self.across(n)
    }

    /// The settings it depends on.
    pub fn held(&self, n: &Node) -> BTreeSet<String> {
        match n {
            Param(title, ..) => [title.clone()].into(),
            Field(f) => self.fields[*f].ast.as_ref().map(|a| self.held(a)).unwrap_or_default(),
            _ => children(n).into_iter().flat_map(|c| self.held(c)).collect(),
        }
    }

    pub fn constant(&self, n: &Node) -> bool {
        self.fieldless(n) && self.held(n).is_empty()
    }

    /// With every setting as it was.
    pub fn frozen(&self, of: &N) -> N {
        if self.held(of).is_empty() {
            return of.clone();
        }
        let f = |x: &N| self.frozen(x);
        match &**of {
            Param(.., value) => value.clone(),
            Field(field) => match &self.fields[*field].ast {
                Some(ast) => f(ast),
                None => of.clone(),
            },
            Bin(op, a, b) => bin(op, f(a), f(b)),
            Not(a) => n(Not(f(a))),
            Neg(a) => n(Neg(f(a))),
            If(cases, other) => n(If(cases.iter().map(|(c, v)| (f(c), f(v))).collect(), f(other))),
            Call(name, args) => n(Call(name.clone(), args.iter().map(f).collect())),
            Top(a, b, count, lowest) => n(Top(f(a), f(b), *count, *lowest)),
            Fixed(dims, e) => n(Fixed(dims.iter().map(f).collect(), f(e))),
            _ => of.clone(),
        }
    }

    pub fn typ(&self, n: &Node) -> Option<&'static str> {
        Some(match n {
            Int(_) => "integer",
            Num(_) => "number",
            Str(_) => "text",
            Bool(_) => "yes_no",
            Date(_) => "date",
            Null => return None,
            Field(f) => self.fields[*f].ty,
            Param(_, ty, _) => ty,
            Not(_) | Top(..) => "yes_no",
            Neg(a) => return self.typ(a),
            Fixed(_, e) => return self.typ(e),
            Bin("+" | "-" | "*" | "%", a, b) => {
                let (a, b) = (self.typ(a), self.typ(b));
                let one = |t| a == Some(t) || b == Some(t);
                if one("text") {
                    "text"
                } else if let Some(t) = ["date_time", "date"].into_iter().find(|t| one(t) && a != b) {
                    t
                } else if one("number") {
                    "number"
                } else {
                    "integer"
                }
            }
            Bin("/" | "^", ..) => "number",
            Bin(..) => "yes_no",
            If(cases, other) => {
                let all = cases.iter().map(|(_, v)| v).chain([other]);
                let all: Vec<_> = all.filter_map(|v| self.typ(v)).collect();
                match all.contains(&"number") {
                    true => "number",
                    false => return all.first().copied(),
                }
            }
            Call(name, a) => return self.typ_of_call(name, a),
        })
    }

    fn typ_of_call(&self, name: &str, a: &[N]) -> Option<&'static str> {
        let of = |i: usize| a.get(i).and_then(|x| self.typ(x));
        Some(match name {
            "ABS" | "ROUND" | "SQRT" | "POWER" | "LOG" | "LN" | "EXP" | "FLOAT" | "AVG" | "MEDIAN" | "PERCENTILE"
            | "STDEV" | "VAR" | "SQUARE" => "number",
            "FLOOR" | "CEILING" | "INT" | "LEN" | "FIND" | "ASCII" | "DATEPART" | "YEAR" | "QUARTER" | "MONTH"
            | "WEEK" | "DAY" | "COUNT" | "COUNTD" | "DATEDIFF" | "SIGN" => "integer",
            "STR" | "LEFT" | "RIGHT" | "MID" | "UPPER" | "LOWER" | "TRIM" | "LTRIM" | "RTRIM" | "PROPER" | "SPLIT"
            | "REPLACE" | "CHAR" | "REGEXP_EXTRACT" | "REGEXP_REPLACE" | "DATENAME" | "SPACE" => "text",
            "CONTAINS" | "STARTSWITH" | "ENDSWITH" | "ISNULL" | "REGEXP_MATCH" => "yes_no",
            "DATE" | "TODAY" | "MAKEDATE" => "date",
            "DATEADD" => return a.last().and_then(|x| self.typ(x)),
            "DATETRUNC" => return of(1),
            _ if is_across(name) => {
                if name.starts_with("RANK") || matches!(name, "SIZE" | "INDEX" | "FIRST" | "LAST") {
                    "integer"
                } else if name.ends_with("AVG") || a.is_empty() {
                    "number"
                } else {
                    return of(0);
                }
            }
            "SUM" | "MIN" | "MAX" | "ATTR" | "IFNULL" | "ZN" => return of(0),
            _ => return None,
        })
    }
}

// -- as SQL ------------------------------------------------------------------

pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

pub fn sql_type(ty: &str) -> &'static str {
    match ty {
        "integer" => "BIGINT",
        "number" => "DOUBLE PRECISION",
        "yes_no" => "BOOLEAN",
        "date" => "DATE",
        "date_time" => "TIMESTAMP",
        _ => "TEXT",
    }
}

/// A number as it can be read again without losing any of it.
pub fn shown(v: f64) -> String {
    let text = format!("{v:?}");
    // Some that read them want a sign there.
    match text.split_once('e') {
        Some((a, b)) if !b.starts_with('-') => format!("{a}e+{b:0>2}"),
        Some((a, b)) => format!("{a}e-{:0>2}", &b[1..]),
        None => text,
    }
}

fn number(n: &Node) -> Option<String> {
    match n {
        Int(v) => Some(v.to_string()),
        Num(v) => Some(shown(*v)),
        _ => None,
    }
}

fn missing<T>(name: &str) -> Res<T> {
    cannot(format!("its {name} has too little in it"))
}

/// How many groups a pattern has that catch something.
fn groups(pattern: &str) -> usize {
    let mut found = 0;
    let mut chars = pattern.chars().peekable();
    let mut listed = false;
    while let Some(c) = chars.next() {
        match c {
            '\\' => drop(chars.next()),
            '[' => listed = true,
            ']' => listed = false,
            '(' if !listed => {
                if chars.peek() == Some(&'?') {
                    let rest: String = chars.clone().take(3).collect();
                    found += usize::from(rest.starts_with("?P<"));
                } else {
                    found += 1;
                }
            }
            _ => {}
        }
    }
    found
}

/// `q` says where fields are, and works out totals of their own.
pub fn sql(b: &mut Book, q: &mut Query, of: &N) -> Res<String> {
    macro_rules! s {
        ($x:expr) => {
            sql(b, q, $x)?
        };
    }
    let (f, a) = match &**of {
        Int(v) => return Ok(v.to_string()),
        Num(v) => return Ok(format!("CAST({} AS DOUBLE PRECISION)", shown(*v))),
        Str(v) => return Ok(quote(v)),
        Bool(v) => return Ok(if *v { "TRUE" } else { "FALSE" }.into()),
        Null => return Ok("NULL".into()),
        Param(.., value) => return sql(b, q, value),
        Date(v) => return Ok(format!("DATE '{v}'")),
        Field(f) => {
            return match b.fields[*f].ast.clone() {
                Some(ast) => Ok(format!("({})", s!(&ast))),
                None => q.column(b, *f),
            };
        }
        Not(x) => return Ok(format!("(NOT {})", s!(x))),
        Neg(x) => return Ok(format!("(-{})", s!(x))),
        Bin(op, x, y) => {
            let (l, r) = (s!(x), s!(y));
            let (tx, ty) = (b.typ(x), b.typ(y));
            return match *op {
                "+" if b.typ(of) == Some("text") => Ok(format!("({l} || {r})")),
                "/" => Ok(format!("(CAST({l} AS DOUBLE PRECISION) / NULLIF({r}, 0))")),
                "^" => Ok(format!("POWER({l}, {r})")),
                "+" | "-" if [tx, ty].contains(&Some("date")) && tx != ty => cannot("it adds a number to a date"),
                op => Ok(format!("({l} {op} {r})")),
            };
        }
        If(cases, other) => {
            let mut out = "CASE ".to_string();
            for (i, (c, v)) in cases.iter().enumerate() {
                let space = if i > 0 { " " } else { "" };
                out += &format!("{space}WHEN {} THEN {}", s!(c), s!(v));
            }
            return Ok(format!("{out} ELSE {} END", s!(other)));
        }
        Fixed(dims, e) => return q.fixed(b, of, dims, e),
        Top(..) => return cannot("it is about the largest or smallest of something"),
        Call(f, a) => (f.as_str(), a),
    };
    if is_across(f) {
        return cannot(format!("{f} looks at other marks of the chart"));
    }
    let simple = match f {
        "ABS" | "SQRT" | "POWER" | "LN" | "EXP" | "UPPER" | "LOWER" | "TRIM" | "LTRIM" | "RTRIM" | "LEFT" | "RIGHT"
        | "REPLACE" | "ASCII" | "SUM" | "AVG" | "MIN" | "MAX" | "COUNT" | "FLOOR" | "ROUND" => Some(f),
        "LEN" => Some("LENGTH"),
        "PROPER" => Some("INITCAP"),
        "CHAR" => Some("CHR"),
        "CEILING" => Some("CEIL"),
        "IFNULL" => Some("COALESCE"),
        "STDEV" => Some("STDDEV_SAMP"),
        "VAR" => Some("VAR_SAMP"),
        "MID" => Some("SUBSTRING"),
        _ => None,
    };
    if let Some(name) = simple {
        let mut args = Vec::new();
        for x in a {
            args.push(s!(x));
        }
        let x = format!("{name}({})", args.join(", "));
        return Ok(match f {
            "FLOOR" | "CEILING" => format!("CAST({x} AS BIGINT)"),
            _ => x,
        });
    }
    let nothing = || cannot(format!("there is nothing like {f}"));
    let Some(first) = a.first() else {
        return nothing();
    };
    let part = first.word();
    Ok(match (f, &a[1..]) {
        ("ATTR", _) => format!("MIN({})", s!(first)),
        ("COUNTD", _) => format!("COUNT(DISTINCT {})", s!(first)),
        ("MEDIAN", _) => format!("PERCENTILE_CONT(0.5) WITHIN GROUP (ORDER BY {})", s!(first)),
        ("PERCENTILE", [at, ..]) => {
            let at = s!(at);
            format!("PERCENTILE_CONT({at}) WITHIN GROUP (ORDER BY {})", s!(first))
        }
        ("INT" | "FLOAT", _) => {
            let (x, ty) = (s!(first), b.typ(first));
            let x = match ty {
                // What is no number is missing, and not a mistake.
                Some("text") => {
                    let plain = quote(r"^\s*[-+]?([0-9]+\.?[0-9]*|\.[0-9]+)([eE][-+]?[0-9]+)?\s*$");
                    format!("CASE WHEN {x} ~ {plain} THEN CAST(TRIM({x}) AS DOUBLE PRECISION) END")
                }
                Some("yes_no") => format!("CASE WHEN {x} THEN 1 WHEN NOT {x} THEN 0 END"),
                _ => x,
            };
            match f {
                "INT" => format!("CAST(TRUNC({x}) AS BIGINT)"),
                _ => format!("CAST({x} AS DOUBLE PRECISION)"),
            }
        }
        ("STR", _) => format!("CAST({} AS TEXT)", s!(first)),
        ("ZN", _) => format!("COALESCE({}, 0)", s!(first)),
        ("ISNULL", _) => format!("({} IS NULL)", s!(first)),
        ("CONTAINS", [x, ..]) => format!("(POSITION({} IN {}) > 0)", s!(x), s!(first)),
        ("STARTSWITH", [x, ..]) => format!("(POSITION({} IN {}) = 1)", s!(x), s!(first)),
        ("FIND", [x]) => format!("POSITION({} IN {})", s!(x), s!(first)),
        ("SPLIT", [x, at]) if at.number().is_some_and(|v| v > 0.0) => {
            format!("SPLIT_PART({}, {}, {})", s!(first), s!(x), s!(at))
        }
        ("REGEXP_EXTRACT", [x, ..]) if matches!(&**x, Str(_)) => {
            let Str(p) = &**x else { return nothing() };
            let v = s!(first);
            if groups(p) != 1 {
                return cannot("its REGEXP_EXTRACT has no single group");
            }
            let whole = quote(&format!("^.*?{p}.*$"));
            format!("CASE WHEN {v} ~ {} THEN REGEXP_REPLACE({v}, {whole}, '\\1') END", quote(p))
        }
        ("DATE", _) => format!("CAST({} AS DATE)", s!(first)),
        ("YEAR" | "QUARTER" | "MONTH" | "DAY" | "WEEK", _) => {
            format!("CAST(EXTRACT({f} FROM {}) AS BIGINT)", s!(first))
        }
        ("DATEPART", [x, ..])
            if matches!(&*part, "year" | "quarter" | "month" | "day" | "hour" | "minute") =>
        {
            format!("CAST(EXTRACT({} FROM {}) AS BIGINT)", part.to_uppercase(), s!(x))
        }
        ("DATETRUNC", [x, ..]) if matches!(&*part, "year" | "quarter" | "month" | "day" | "hour") => {
            let ty = sql_type(b.typ(x).unwrap_or("date"));
            format!("CAST(DATE_TRUNC('{part}', {}) AS {ty})", s!(x))
        }
        ("DATEADD", [by, x, ..])
            if matches!(&*part, "year" | "quarter" | "month" | "week" | "day") && b.constant(by) =>
        {
            let by = b.value(by)?;
            let (each, unit) = match &*part {
                "year" => (12, "month"),
                "quarter" => (3, "month"),
                "month" => (1, "month"),
                "week" => (7, "day"),
                _ => (1, "day"),
            };
            let many = match &*by {
                Int(v) => number(&Int(v * each)),
                Num(v) => number(&Num(v * each as f64)),
                _ => None,
            };
            let Some(many) = many else {
                return cannot("it adds nothing to a date");
            };
            let ty = sql_type(b.typ(x).unwrap_or("date"));
            format!("CAST({} + INTERVAL '{many} {unit}' AS {ty})", s!(x))
        }
        ("DATEDIFF", [x, y, ..]) if part == "day" => {
            format!("(CAST({} AS DATE) - CAST({} AS DATE))", s!(y), s!(x))
        }
        // How many times a new one began, and not how many would fit between.
        ("DATEDIFF", [x, y, ..]) if matches!(&*part, "year" | "quarter" | "month") => {
            let count = |v: String| match &*part {
                "year" => format!("EXTRACT(YEAR FROM {v})"),
                "quarter" => format!("(EXTRACT(YEAR FROM {v}) * 4 + EXTRACT(QUARTER FROM {v}))"),
                _ => format!("(EXTRACT(YEAR FROM {v}) * 12 + EXTRACT(MONTH FROM {v}))"),
            };
            format!("CAST({} - {} AS BIGINT)", count(s!(y)), count(s!(x)))
        }
        ("DATEDIFF", [x, y, ..]) if matches!(&*part, "hour" | "minute" | "second") => {
            let long = match &*part {
                "hour" => 3600,
                "minute" => 60,
                _ => 1,
            };
            let count = |v: String| format!("FLOOR(EXTRACT(EPOCH FROM CAST({v} AS TIMESTAMP)) / {long})");
            format!("CAST({} - {} AS BIGINT)", count(s!(y)), count(s!(x)))
        }
        ("SPACE", _) => format!("REPEAT(' ', CAST(GREATEST({}, 0) AS INTEGER))", s!(first)),
        ("MAKEDATE", [month, day]) => format!("MAKE_DATE({}, {}, {})", s!(first), s!(month), s!(day)),
        ("PERCENTILE" | "CONTAINS" | "STARTSWITH", []) => return missing(f),
        _ => return nothing(),
    })
}

// -- as those of the application ---------------------------------------------

/// Without the branches that can never be taken, now that settings are fixed.
pub fn settled(b: &mut Book, of: &N) -> Res<N> {
    Ok(match &**of {
        Bin(op @ ("AND" | "OR"), x, y) => {
            let (x, y) = (settled(b, x)?, settled(b, y)?);
            for (one, other) in [(&x, &y), (&y, &x)] {
                if let Some(t) = truth(b, one)? {
                    return Ok(if t == (*op == "AND") { other.clone() } else { n(Bool(t)) });
                }
            }
            bin(op, x, y)
        }
        Not(x) => match truth(b, x)? {
            Some(t) => n(Bool(!t)),
            None => of.clone(),
        },
        If(all, other) => {
            let (mut cases, mut other) = (Vec::new(), other.clone());
            for (c, v) in all {
                let c = settled(b, c)?;
                match truth(b, &c)? {
                    None => cases.push((c, v.clone())),
                    Some(true) => {
                        other = v.clone();
                        break;
                    }
                    Some(false) => {}
                }
            }
            match cases.is_empty() {
                true => settled(b, &other)?,
                false => n(If(cases, other)),
            }
        }
        _ => of.clone(),
    })
}

/// True or false if it always is, and None if that depends.
fn truth(b: &mut Book, of: &N) -> Res<Option<bool>> {
    let of = match &**of {
        Field(f) => b.fields[*f].ast.clone().unwrap_or_else(|| of.clone()),
        _ => of.clone(),
    };
    if b.constant(&of)
        && b.typ(&of) == Some("yes_no")
        && let Bool(v) = &*b.value(&of)?
    {
        return Ok(Some(*v));
    }
    Ok(None)
}

pub fn text_of(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

/// `w` names fields, and makes a column of what there is no formula for.
pub fn own(b: &mut Book, w: W, of: &N) -> Res<String> {
    let mut of = of.clone();
    if !of.is_plain() && b.constant(&of) {
        of = b.value(&of)?;
    }
    if matches!(&*of, If(..) | Bin(..) | Not(_)) {
        of = settled(b, &of)?;
    }
    Ok(match &*of {
        Int(v) if *v < 0 => format!("({v})"),
        Num(v) if *v < 0.0 => format!("({})", shown(*v)),
        Int(v) => v.to_string(),
        Num(v) => shown(*v),
        Str(v) => text_of(v),
        Bool(v) => v.to_string(),
        Null => "empty".into(),
        Date(v) => format!("date(\"{v}\")"),
        Field(f) => b.name(w, *f)?,
        Param(title, ..) => format!("[Parameters.{}]", title.replace(']', "]]")),
        _ => match own_inner(b, w, &of) {
            Err(why) if b.sources[w.s].live => return Err(why),
            Err(_) => b.column_for(w, &of)?,
            Ok(text) => text,
        },
    })
}

/// What looks at the other marks of the chart.
fn marks(b: &mut Book, w: W, f: &str, a: &[N]) -> Res<String> {
    let one = match f {
        "WINDOW_MIN" => Some("lowest_shown"),
        "WINDOW_MAX" => Some("highest_shown"),
        "WINDOW_SUM" => Some("total_shown"),
        "RUNNING_SUM" => Some("running_total"),
        _ => None,
    };
    Ok(match (f, a) {
        (_, [x]) if one.is_some() => format!("{}({})", one.unwrap_or_default(), own(b, w, x)?),
        ("SIZE", _) => "marks_shown()".into(),
        ("RANK" | "RANK_UNIQUE", [x]) => format!("rank({})", own(b, w, x)?),
        ("RANK" | "RANK_UNIQUE", [x, way, ..]) if matches!(&**way, Str(_)) => {
            let sign = if way.word() == "asc" { "-" } else { "" };
            format!("rank({sign}{})", own(b, w, x)?)
        }
        ("LOOKUP", [x, at]) => match &**at {
            Neg(at) if number(at).is_some() => {
                format!("earlier({}, {})", own(b, w, x)?, number(at).unwrap_or_default())
            }
            _ => return cannot("there is nothing like LOOKUP"),
        },
        _ => return cannot(format!("there is nothing like {f}")),
    })
}

pub fn own_inner(b: &mut Book, w: W, of: &N) -> Res<String> {
    macro_rules! o {
        ($x:expr) => {
            own(b, w, $x)?
        };
    }
    let (f, a) = match &**of {
        Not(x) => return Ok(format!("(not {})", o!(x))),
        Neg(x) => return Ok(format!("(-{})", o!(x))),
        Bin("%", ..) => return cannot("there is no %"),
        Bin("^", x, y) => return Ok(format!("power({}, {})", o!(x), o!(y))),
        Bin(op, x, y) => return Ok(format!("({} {} {})", o!(x), op.to_lowercase(), o!(y))),
        If(cases, other) => {
            if cases.len() > 30 {
                return cannot("it has too many cases");
            }
            let mut out = Vec::new();
            for (c, v) in cases {
                out.push(format!("if {} then {}", o!(c), o!(v)));
            }
            return Ok(format!("({} else {})", out.join(" else "), o!(other)));
        }
        Fixed(dims, e) => {
            if !b.aggregated(e) {
                return cannot("it is for each of something, but no total");
            }
            let no_field = "it is for each of something that is no field";
            if dims.iter().any(|d| b.aggregated(d) || b.fieldless(d)) {
                return cannot(no_field);
            }
            let mut by = Vec::new();
            for d in dims {
                by.push(o!(d));
            }
            if by.iter().any(|d| d.starts_with('(')) {
                return cannot(no_field);
            }
            let by = if by.is_empty() { "all".into() } else { format!("each {}", by.join(", ")) };
            // Whether it leaves out the filters is known once all sheets are.
            return Ok(format!("({} for {by}{UNFILTERED})", o!(e)));
        }
        Top(x, by, count, lowest) => {
            let each = o!(x);
            if each.starts_with('(') || !b.aggregated(by) {
                return cannot("it ranks something that is no field");
            }
            let how = if *lowest { "in_bottom" } else { "in_top" };
            return Ok(format!("({how}({}, {count}) for each {each}{UNFILTERED})", o!(by)));
        }
        Call(f, a) => (f.as_str(), a),
        _ => return cannot("it could not be worked out"),
    };
    if is_across(f) {
        return marks(b, w, f, a);
    }
    if let ("MIN" | "MAX" | "ATTR", [x, ..]) = (f, &a[..])
        && matches!(b.typ(x), None | Some("text" | "yes_no"))
        && b.fieldless(x)
    {
        return own(b, w, x);
    }
    if let ("STR", [x, ..]) = (f, &a[..])
        && let Call(inner, of) = &**x
        && inner == "ROUND"
        && of.get(1).and_then(|at| at.number()).is_some_and(|at| at > 0.0)
    {
        // There a rounded number has decimals even if they are zero.
        let x = format!("text({})", o!(x));
        return Ok(format!("if contains({x}, \".\") then {x} else {x} + \".0\""));
    }
    let same = match f {
        "SUM" => "sum",
        "AVG" => "average",
        "MIN" | "ATTR" => "min",
        "MAX" => "max",
        "COUNT" => "count",
        "COUNTD" => "count_distinct",
        "ABS" => "abs",
        "ROUND" => "round",
        "FLOOR" => "floor",
        "CEILING" => "ceiling",
        "SQRT" => "sqrt",
        "POWER" => "power",
        "LN" => "ln",
        "UPPER" => "upper",
        "LOWER" => "lower",
        "TRIM" => "trim",
        "LEN" => "length",
        "LEFT" => "left",
        "RIGHT" => "right",
        "REPLACE" => "replace",
        "CONTAINS" => "contains",
        "STARTSWITH" => "starts_with",
        "YEAR" => "year",
        "QUARTER" => "quarter",
        "MONTH" => "month",
        "DAY" => "day",
        "ISNULL" => "is_empty",
        "IFNULL" => "if_empty",
        "STR" => "text",
        "LOG" if a.len() == 1 => "log",
        _ => "",
    };
    if !same.is_empty() {
        let mut args = Vec::new();
        for x in a {
            args.push(o!(x));
        }
        return Ok(format!("{same}({})", args.join(", ")));
    }
    let part = a.first().map(|x| x.word()).unwrap_or_default();
    Ok(match (f, &a[..]) {
        ("ZN", [x, ..]) => format!("if_empty({}, 0)", o!(x)),
        ("INT", [x, ..]) if b.typ(x) == Some("integer") => o!(x),
        // Of rows it is rather a column, which is easier to read.
        ("INT", [x, ..]) if b.typ(x) == Some("number") && b.aggregated(x) => {
            let x = o!(x);
            format!("(if {x} < 0 then ceiling({x}) else floor({x}))")
        }
        // For others as well, if they can change with a setting.
        ("INT", [x, ..]) if !b.held(x).is_empty() && matches!(b.typ(x), Some("text" | "number")) => {
            let number = b.typ(x) == Some("number");
            let x = o!(x);
            if number { format!("whole({x})") } else { format!("whole(number({x}))") }
        }
        ("SPACE", [x]) => format!("left(\"{}\", {})", " ".repeat(100), o!(x)),
        ("DATEPART", [_, x, ..])
            if matches!(&*part, "year" | "quarter" | "month" | "day" | "hour" | "minute") =>
        {
            format!("{part}({})", o!(x))
        }
        ("DATETRUNC", [_, x]) if matches!(&*part, "year" | "quarter" | "month" | "day" | "hour") => {
            format!("start_of({}, \"{part}\")", o!(x))
        }
        ("DATEADD", [_, by, x, ..])
            if matches!(&*part, "year" | "quarter" | "month" | "week" | "day") && b.typ(by) == Some("integer") =>
        {
            format!("move_date({}, {}, \"{part}\")", o!(x), o!(by))
        }
        // From the front only, as there is no counting from the back.
        ("SPLIT", [x, by, at]) if at.number().is_some_and(|v| v > 0.0) => {
            format!("piece({}, {}, {})", o!(x), o!(by), o!(at))
        }
        ("DATEDIFF", [_, x, y]) if part == "day" => format!("days_between({}, {})", o!(x), o!(y)),
        ("DATEDIFF", [_, x, y]) if matches!(&*part, "year" | "quarter" | "month") => {
            let (x, y) = (o!(x), o!(y));
            let years = format!("(year({y}) - year({x}))");
            match &*part {
                "year" => years,
                "quarter" => format!("({years} * 4 + quarter({y}) - quarter({x}))"),
                _ => format!("({years} * 12 + month({y}) - month({x}))"),
            }
        }
        _ => return cannot(format!("there is nothing like {f}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_patterns_are_as_others_read_them() {
        let all = [(1.0, "1.0"), (0.1, "0.1"), (1e16, "1e+16"), (1.5e-7, "1.5e-07"), (-2.5, "-2.5")];
        for (v, text) in all {
            assert_eq!(shown(v), text);
        }
        assert_eq!(groups(r"(a)|\((?:b)[(]"), 1);
        assert_eq!(groups(r"(?P<x>a)(b)"), 2);
    }

    #[test]
    fn formulas_are_read_in_the_right_order() {
        let read = |t: &str| read(t, &mut Nothing);
        assert_eq!(read("1+2*3").unwrap(), bin("+", n(Int(1)), bin("*", n(Int(2)), n(Int(3)))));
        assert_eq!(read("NOT 1=2 AND true").unwrap(), {
            bin("AND", n(Not(bin("=", n(Int(1)), n(Int(2))))), n(Bool(true)))
        });
        assert_eq!(read("'it''s' // so").unwrap(), n(Str("it's".into())));
        assert!(matches!(&*read("{ sum(1) }").unwrap(), Fixed(d, _) if d.is_empty()));
        assert_eq!(read("1 +").unwrap_err(), "it stops halfway");
        assert_eq!(read("#2026-01-15#").unwrap(), n(Date("2026-01-15".into())));
        assert_eq!(read("makedate(2022, 04, 18)").unwrap(), n(Date("2022-04-18".into())));
    }

    #[test]
    fn names_can_go_without_brackets_and_keep_their_capitals() {
        struct One;
        impl Names for One {
            fn resolve(&mut self, name: &str) -> Res<N> {
                if name == "[__MyToday]" { Ok(n(Field(7))) } else { cannot("there is no field") }
            }
        }
        let found = read("__MyToday >= 1 and NOT true", &mut One).unwrap();
        assert_eq!(found, bin("AND", bin(">=", n(Field(7)), n(Int(1))), n(Not(n(Bool(true))))));
        assert_eq!(read("__MyDay", &mut One).unwrap_err(), "'__MYDAY' is out of place");
    }

    #[test]
    fn one_that_goes_too_deep_is_refused() {
        // With the room that the program gives itself.
        let work = std::thread::Builder::new().stack_size(crate::STACK);
        let far = work.spawn(|| read(&"(".repeat(5000), &mut Nothing).unwrap_err());
        assert!(far.unwrap().join().unwrap().contains("deeply"));
        let work = std::thread::Builder::new().stack_size(crate::STACK);
        let near = format!("{}1{}", "(".repeat(150), ")".repeat(150));
        assert!(work.spawn(move || read(&near, &mut Nothing).is_ok()).unwrap().join().unwrap());
    }
}
