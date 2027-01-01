//! Sheets, as the application describes them.

use crate::data::{Affects, Book, Fid, Sid, literal, members, simple};
use crate::formula::{self as F, Names, Node::*, Res, cannot, n};
use crate::looks::{self, Fields};
use crate::missed::{self, listed};
use crate::words::{self, Lines};
use crate::xml::{E, Elem, float};
use crate::{re, rings};
use chrono::{Datelike, Duration, NaiveDate};
use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

fn total_of(how: &str) -> Option<&'static str> {
    Some(match how {
        "sum" => "sum",
        "avg" => "average",
        "min" => "min",
        "max" => "max",
        "cnt" => "count",
        "ctd" => "distinct",
        _ => return None,
    })
}

fn level_of(how: &str) -> Option<&'static str> {
    Some(match how {
        "tyr" => "year",
        "tqr" => "quarter",
        "tmn" => "month",
        "twk" => "week",
        "tdy" => "day",
        "thr" => "hour",
        "tmi" => "minute",
        "yr" => "year",
        "qr" => "quarter_of_year",
        "mn" => "month_of_year",
        "wk" => "week_of_year",
        "dy" => "day_of_month",
        "wd" => "day_of_week",
        "hr" => "hour_of_day",
        _ => return None,
    })
}

fn chart_of(mark: &str) -> Option<&'static str> {
    Some(match mark {
        "Bar" => "bar",
        "Line" => "line",
        "Area" => "area",
        "Circle" | "Shape" => "scatter",
        "Square" => "heatmap",
        "Pie" => "pie",
        "Text" => "table",
        _ => return None,
    })
}

fn work_of(what: &str) -> Option<&'static str> {
    Some(match what {
        "cum" => "running_total",
        "diff" => "difference",
        "pcdf" => "percent_difference",
        "pcto" => "percent_of_total",
        "rank" => "rank",
        _ => return None,
    })
}

/// What can lie over something else, or have others over it.
fn can_lie_over(chart: &str) -> bool {
    matches!(chart, "bar" | "line" | "area" | "scatter")
}

/// The color marks have there if nothing is said.
const USUAL: &str = "#4e79a7";
/// How much of the height of a line a symbol of size 1 there takes up, in percent.
const SHAPES: f64 = 17.0;
/// How much of its place a bar of size 1 there takes up, in percent.
const THICK: f64 = 72.0;

pub type P = usize;
pub type Same = (Fid, Option<&'static str>, Option<&'static str>, Option<&'static str>);
pub type O = Map<String, Value>;

#[derive(Clone, Default)]
pub struct Pill {
    pub field: Fid,
    pub total: Option<&'static str>,
    pub by: Option<&'static str>,
    pub green: bool,
    pub sort: Option<&'static str>,
    pub sort_by: Option<Value>,
    pub show: Option<&'static str>,
    pub number: Option<Value>,
    pub work: Option<&'static str>,
    pub day: Option<&'static str>,
    /// Only there as the one value a mark has, which splits nothing.
    whole: bool,
    pub hidden: bool,
    pub log: bool,
    pub colored: bool,
    /// A formula for which marks have its picture.
    pictures_for: Option<String>,
    /// How it is drawn over the number before it.
    over: Option<Value>,
    /// How its marks look among those of other numbers.
    style: Option<Value>,
    /// The field that what is worked out from its totals goes along.
    along: Option<Fid>,
    /// How its column of a table looks.
    column: O,
}

/// A kind of mark with what is on it.
#[derive(Clone)]
pub struct Pane {
    pub e: E,
    pub mark: String,
    pub axis: Option<&'static str>,
    pub on: Vec<(String, P)>,
}

impl Pane {
    pub fn has(&self, tag: &str) -> bool {
        self.on.iter().any(|(t, _)| t == tag)
    }

    pub fn first(&self, tag: &str) -> Option<P> {
        self.on.iter().find(|(t, _)| t == tag).map(|(_, p)| *p)
    }
}

/// The share of their room that its bars take up.
fn thickness(pane: &Pane) -> Option<i64> {
    let sizes = pane.e.all("style/style-rule[@element='mark']/format").into_iter();
    let size = sizes.filter(|f| f.is("attr", "size")).filter_map(|f| f.num("value")).next_back();
    size.map(|size| round(size * THICK).clamp(5, 100))
}

enum Mark {
    One(P),
    Many(Vec<P>),
}

pub struct Sheets {
    pub b: Book,
    pub pills: Vec<Pill>,
    pub out: Vec<O>,
    pub names: HashSet<String>,
    pub empty: Vec<String>,
    /// Sheets whose colours are of groups that were looked for.
    clustered: HashSet<String>,
    /// How many places each column of a table took up, and whether it is a
    /// picture.
    pub shares: HashMap<String, Vec<(usize, bool)>>,
    /// The colour of the number that others lie over.
    first: Option<String>,
    /// Fields that only carry what a click sets a setting to.
    carried: HashSet<String>,
    goes: HashMap<(String, String), &'static str>,
    pub fields: Fields,
    /// Those that are made to fit where they are.
    whole: HashSet<&'static str>,
}

pub struct Ref {
    /// All of it.
    pub text: String,
    pub source: String,
    pub inner: String,
}

/// What a text refers to.
pub fn refs(text: &str) -> Vec<Ref> {
    let all = re!(r"\[((?:[^\]]|\]\])*)\]\.\[((?:[^\]]|\]\])*)\]").captures_iter(text);
    let made = |m: regex::Captures| Ref { text: m[0].into(), source: m[1].into(), inner: m[2].into() };
    all.map(made).collect()
}

pub fn first_ref(text: &str) -> Option<Ref> {
    refs(text).into_iter().next()
}

/// The name of a field without what is done with it.
pub fn stem(inner: &str) -> String {
    format!("[{}]", re!(r"^\w+:|:\w\w(:\d+)?$").replace_all(inner, ""))
}

fn setting(xml: E, name: &str) -> Vec<&'static str> {
    let all = xml.iter("param").into_iter().filter(|p| p.is("name", name));
    all.filter_map(|p| p.get("value")).collect()
}

/// A list in what is said about a sheet, whether it is there or not.
pub fn list<'a>(o: &'a O, key: &str) -> &'a [Value] {
    o.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

/// The field and table of one.
pub fn pair(p: &Value) -> (String, String) {
    let get = |k: &str| p[k].as_str().unwrap_or_default().to_string();
    (get("field"), get("table"))
}

pub fn pushed(o: &mut O, key: &str, value: Value) {
    let list = o.entry(key).or_insert_with(|| json!([]));
    if let Some(list) = list.as_array_mut() {
        list.push(value);
    }
}

fn round(v: f64) -> i64 {
    v.round_ties_even() as i64
}

/// Names that a formula of a filter can have.
struct Direct<'a>(&'a Book, Sid);

impl Names for Direct<'_> {
    fn resolve(&mut self, name: &str) -> Res<F::N> {
        let found = self.0.sources[self.1].fields.get(name);
        found.map(|f| n(Field(*f))).ok_or_else(|| "no field".into())
    }
}

impl Sheets {
    pub fn new(b: Book) -> Sheets {
        let xml = b.xml;
        let carried = setting(xml, "source-field").into_iter().filter_map(first_ref).map(|r| r.inner);
        let mut goes = HashMap::new();
        for w in xml.all("worksheets/worksheet") {
            for i in w.iter("column-instance") {
                for c in i.all("table-calc").into_iter().filter(|c| c.is("ordering-type", "Field")) {
                    let name = i.get("name").unwrap_or_default();
                    let name = name.strip_prefix('[').and_then(|n| n.strip_suffix(']')).unwrap_or(name);
                    let key = (w.get("name").unwrap_or_default().to_string(), name.to_string());
                    goes.insert(key, c.get("ordering-field").unwrap_or_default());
                }
            }
        }
        let views = xml.iter("viewpoint").into_iter();
        let whole = views.filter(|v| v.all("zoom").iter().any(|z| z.is("type", "entire-view")));
        Sheets {
            pills: Vec::new(),
            out: Vec::new(),
            names: HashSet::new(),
            empty: Vec::new(),
            clustered: HashSet::new(),
            shares: HashMap::new(),
            first: None,
            carried: carried.collect(),
            goes,
            fields: Fields::new(&b),
            whole: whole.filter_map(|v| v.get("name")).collect(),
            b,
        }
    }

    pub fn all(&mut self) -> Res<()> {
        for w in self.b.xml.all("worksheets/worksheet") {
            self.sheet(w)?;
        }
        Ok(())
    }

    // -- pills -------------------------------------------------------------

    pub fn pill(&mut self, pill: Pill) -> P {
        self.pills.push(pill);
        self.pills.len() - 1
    }

    pub fn plain_pill(&mut self, field: Fid) -> P {
        self.pill(Pill { field, ..Default::default() })
    }

    /// Whether it is a number that a chart measures.
    pub fn adds(&self, p: P) -> bool {
        self.pills[p].total.is_some() || self.b.totals(self.pills[p].field)
    }

    pub fn same(&self, p: P) -> Same {
        let p = &self.pills[p];
        (p.field, p.total, p.by, p.work)
    }

    pub fn of(&self, p: P) -> &crate::data::Field {
        &self.b.fields[self.pills[p].field]
    }

    pub fn title(&self, p: P) -> String {
        self.of(p).title.clone()
    }

    /// The names of a field and its table.
    pub fn at(&self, f: Fid) -> (String, String) {
        let table = self.b.fields[f].table.map(|t| self.b.tables[t].title.clone());
        (self.b.fields[f].title.clone(), table.unwrap_or_default())
    }

    fn pair(&self, p: P) -> (String, String) {
        self.at(self.pills[p].field)
    }

    pub fn here(&self, f: Fid) -> Value {
        let (field, table) = self.at(f);
        json!({"field": field, "table": table})
    }

    pub fn out(&self, p: P) -> Value {
        let mut o = self.here(self.pills[p].field);
        let adds = self.adds(p);
        let (field, p) = (self.of(p), &self.pills[p]);
        if !self.b.totals(p.field) {
            o["total"] = json!(p.total.unwrap_or("none"));
            if let Some(by) = p.by {
                o["by"] = json!(by);
            }
        }
        if (field.dated() || field.numeric()) && !adds {
            o["continuous"] = json!(p.green);
        }
        let along = p.along.filter(|_| p.work.is_some()).map(|f| self.here(f));
        let more = [
            ("sort", p.sort.map(|v| json!(v))),
            ("sort_by", p.sort_by.clone()),
            ("show", p.show.map(|v| json!(v))),
            ("number", p.number.clone()),
            ("date_style", p.day.map(|v| json!(v))),
            ("work", p.work.map(|v| json!(v))),
            ("along", along),
            ("log", p.log.then_some(json!(true))),
            ("over", p.over.clone()),
            ("style", p.style.clone()),
            ("colored", p.colored.then_some(json!(true))),
            ("pictures_for", p.pictures_for.as_ref().map(|f| json!({"formula": f}))),
            ("column", (!p.column.is_empty()).then(|| Value::Object(p.column.clone()))),
        ];
        for (key, value) in more {
            if let Some(value) = value {
                o[key] = value;
            }
        }
        o
    }

    fn outs(&self, all: &[P]) -> Value {
        all.iter().map(|p| self.out(*p)).collect()
    }

    /// The formula for a field, as the application writes it.
    pub fn said(&self, p: P) -> String {
        let (field, table) = self.pair(p);
        let field = words::name(&format!("{table}.{field}"));
        match self.pills[p].total {
            None => format!("{{{field}}}"),
            Some("distinct") => format!("{{count_distinct({field})}}"),
            Some(total) => format!("{{{total}({field})}}"),
        }
    }

    /// The same without what marks it in a text.
    fn asked(&self, p: P) -> String {
        let said = self.said(p);
        said[1..said.len() - 1].into()
    }

    /// The pill something refers to. None for what is only there for its effect,
    /// and notes what cannot be brought over.
    pub fn find(&mut self, text: &str, name: &str) -> Option<P> {
        let r = first_ref(text)?;
        let s = *self.b.named.get(&r.source)?;
        let inner = r.inner.replace("]]", "]");
        if inner.contains("AdhocCluster:") {
            self.clustered.insert(name.into());
        }
        let (mut how, mut green, mut work) = ("none".to_string(), false, None);
        let f = match self.b.sources[s].fields.get(&format!("[{inner}]")) {
            Some(f) => *f,
            None => {
                let (before, total, f, kind) = self.b.sources[s].taken_apart(&inner)?;
                let before: Vec<_> = before.into_iter().filter(|b| b != "fVal").collect();
                if let [one] = &before[..] {
                    work = work_of(one);
                }
                if !before.is_empty() && work.is_none() {
                    let title = &self.b.fields[f].title;
                    self.b.note(Affects::Numbers, format!(
                        "On '{name}', what '{title}' is worked out from the marks around it. The plain value is there."
                    ));
                }
                (how, green) = (total, kind == "qk");
                f
            }
        };
        let f = self.b.plain(f);
        let field = &self.b.fields[f];
        if field.ast.as_ref().is_some_and(|ast| self.b.fieldless(ast)) {
            return None;
        }
        if !field.settled() {
            let why = field.why.as_deref().unwrap_or("None");
            self.b.note(Affects::Numbers, format!("On '{name}', '{}': {why}.", field.title));
            return None;
        }
        let dated = field.dated();
        let exact = matches!(&*how, "none" | "attr");
        let pill = Pill {
            field: f,
            total: total_of(&how).filter(|_| !self.b.totals(f)),
            by: if dated && exact { Some("exact") } else { level_of(&how).filter(|_| dated) },
            green,
            whole: how == "attr",
            ..Default::default()
        };
        let p = self.pill(pill);
        self.pills[p].work = work.filter(|_| self.adds(p));
        if self.pills[p].work.is_some() {
            let goes = self.goes.get(&(name.to_string(), r.inner)).copied();
            let of = goes.and_then(|g| self.find(g, name));
            self.pills[p].along = of.map(|of| self.pills[of].field);
        }
        Some(p)
    }

    /// Whether it is an axis that is the same everywhere.
    fn hollow(&self, text: &str) -> bool {
        let found = first_ref(text).and_then(|r| {
            let s = *self.b.named.get(&r.source)?;
            let f = *self.b.sources[s].fields.get(&stem(&r.inner))?;
            let f = &self.b.fields[f];
            Some(f.why.is_none() && self.b.fieldless(f.ast.as_ref()?))
        });
        found.unwrap_or(false)
    }

    pub fn on_shelf(&mut self, text: &str, name: &str) -> Vec<P> {
        let mut out: Vec<P> = Vec::new();
        for r in refs(text) {
            let mut p = self.find(&r.text, name);
            if let (Some(_), Some(level)) = (p, self.members_of(&r)) {
                p = Some(self.plain_pill(level));
            }
            if let Some(p) = p.filter(|p| !self.has(&out, *p)) {
                out.push(p);
            }
        }
        out
    }

    /// Whether the same is in a list.
    fn has(&self, all: &[P], p: P) -> bool {
        self.position(all, p).is_some()
    }

    fn position(&self, all: &[P], p: P) -> Option<usize> {
        all.iter().position(|q| self.same(*q) == self.same(p))
    }

    /// What a set is a set of, where it stands for all that is in it rather than
    /// for whether something is.
    fn members_of(&self, r: &Ref) -> Option<Fid> {
        let s = *self.b.named.get(&r.source)?;
        let f = &self.b.fields[*self.b.sources[s].fields.get(&format!("[{}]", r.inner))?];
        let level = f.level.filter(|_| f.set.is_some() && f.settled())?;
        self.b.fields[level].settled().then_some(level)
    }

    fn lines<'a>(&mut self, e: E, name: &str, how: Lines<'a>) -> (Vec<Value>, Vec<String>) {
        how.of(e, |t| {
            if let Some(r) = first_ref(t).filter(|r| r.source == "Parameters") {
                let F::Node::Param(title, ..) = &**self.b.params.get(&format!("[{}]", r.inner))? else {
                    return None;
                };
                self.b.used.insert(title.clone());
                return Some(format!("{{{}}}", words::name(&format!("Parameters.{title}"))));
            }
            let p = self.find(t, name)?;
            Some(self.said(p))
        })
    }

    // -- a sheet -----------------------------------------------------------

    fn sheet(&mut self, w: E) -> Res<()> {
        let name = w.get("name").unwrap_or_default();
        let on = [w.text_at("table/cols"), w.text_at("table/rows")];
        let mut cols = self.on_shelf(on[0], name);
        let mut rows = self.on_shelf(on[1], name);
        let usual: HashMap<P, _> = cols.iter().chain(&rows).map(|p| (*p, self.pills[*p].total)).collect();
        let mut panes = Vec::new();
        let mut held: Vec<(usize, String, P)> = Vec::new();
        for e in w.all("table/panes/pane") {
            let mark = e.one("mark").and_then(|m| m.get("class")).unwrap_or("Automatic");
            let mut on = Vec::new();
            for x in e.all("encodings/*") {
                let column = x.get("column").unwrap_or_default();
                let carried = first_ref(column).is_some_and(|r| self.carried.contains(&r.inner));
                if carried && matches!(&*x.tag, "lod" | "text") && mark != "Polygon" {
                    held.extend(self.find(column, name).map(|q| (panes.len(), x.tag.clone(), q)));
                    continue;
                }
                if let Some(q) = self.find(column, name) {
                    on.push((x.tag.clone(), q));
                }
            }
            let axis = e.some("x-axis-name").or(e.get("y-axis-name"));
            let mark = mark.to_string();
            panes.push(Pane { e, mark, axis, on });
        }
        // Dots along one axis are told apart by nothing but that.
        let all = panes.iter().flat_map(|p| &p.on).map(|(_, q)| q).chain(&cols).chain(&rows);
        let alone = !all.copied().any(|q| !self.adds(q));
        let dots = panes.iter().any(|p| p.mark == "Circle" && p.axis.is_some());
        if alone && dots && !cols.is_empty() | !rows.is_empty() {
            for (at, tag, q) in held {
                panes[at].on.push((tag, q));
            }
        }
        let marked = panes.iter().flat_map(|p| &p.on).filter(|(tag, _)| tag != "lod").map(|(_, q)| *q);
        let seen: Vec<P> = cols.iter().chain(&rows).copied().chain(marked).collect();
        let shelved: Vec<Ref> = on.iter().flat_map(|t| refs(t)).collect();
        let only_carried = !shelved.is_empty() && shelved.iter().all(|r| self.carried.contains(&r.inner));
        let source = seen.first().and_then(|p| {
            let table = self.of(*p).table?;
            self.b.named.values().copied().find(|s| self.b.sources[*s].tables.contains(&table))
        });
        let Some(source) = source.filter(|_| !only_carried) else {
            self.empty.push(name.into());
            return Ok(());
        };

        let mut o = O::new();
        o.insert("name".into(), json!(name));
        o.insert("source".into(), json!(self.b.sources[source].title));
        self.written_here(w, &seen);
        let prices = self.prices(source, &panes, &cols);
        if on.iter().any(|t| t.contains("(generated)]")) && self.map(&mut o, name, &cols, &rows, &panes) {
        } else if let Some((day, prices)) = prices {
            let marks: O = prices.into_iter().map(|(k, p)| (k, self.out(p))).collect();
            o.insert("chart".into(), json!("candlestick"));
            o.insert("columns".into(), self.outs(&[day]));
            o.insert("marks".into(), Value::Object(marks));
            o.insert("candles".into(), self.candles(&panes));
            (rows, cols) = (Vec::new(), vec![day]);
        } else if let Some(circle) = rings::found(self, name, &cols, &rows, &panes, source) {
            let mut marks = O::new();
            if let Some(paint) = circle.paint {
                marks.insert("color".into(), self.out(paint));
            }
            if let Some(label) = circle.label {
                marks.insert("label".into(), self.outs(&[label]));
                if let Some(ink) = circle.ink {
                    o.insert("text".into(), json!([{"text": self.said(label), "size": "small", "color": ink}]));
                }
            }
            (cols, rows) = (vec![circle.around], vec![circle.out]);
            o.insert("chart".into(), json!("heatmap"));
            o.insert("columns".into(), self.outs(&cols));
            o.insert("rows".into(), self.outs(&rows));
            o.insert("rings".into(), circle.how);
            o.insert("marks".into(), Value::Object(marks));
        } else {
            self.chart(&mut o, w, name, &mut cols, &mut rows, &panes);
            self.along(&mut o, &seen);
        }
        let chart = o["chart"].as_str().unwrap_or_default().to_string();
        // What a table there says in its cells is what the names say here.
        if chart != "table" {
            for (key, pills) in [("columns", &cols), ("rows", &rows)] {
                for &p in pills {
                    let total = usual.get(&p).copied().unwrap_or(self.pills[p].total);
                    let on_rows = key == "rows";
                    let heading = self.heading(w, name, p, total, on_rows);
                    let axis = self.axis(w, name, p, on_rows, chart == "bar");
                    let numeric = (self.adds(p) || self.pills[p].green) && self.of(p).numeric();
                    let axis = axis.filter(|_| numeric && can_lie_over(&chart));
                    let own = self.pair(p);
                    let all = o.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten();
                    for q in all.filter(|q| pair(q) == own) {
                        if self.pills[p].hidden {
                            q["hidden"] = json!(true);
                        }
                        if let Some(axis) = &axis {
                            q["axis"] = axis.clone();
                        }
                        if let Some(heading) = heading.as_ref().filter(|_| q.get("hidden").is_none()) {
                            q["heading"] = json!(heading);
                        }
                    }
                }
            }
        }
        let coloured = o["marks"].get("color").is_some();
        let mut look = looks::of_sheet(w, coloured);
        if let Some(first) = self.first.take().filter(|f| !f.is_empty() && !coloured)
            && list(&o, "rows").iter().chain(list(&o, "columns")).any(|p| p.get("over").is_some())
        {
            look.insert("marks".into(), json!(first));
        }
        if !look.is_empty() {
            o.insert("look".into(), Value::Object(look));
        }
        if chart == "bar" {
            let bars = panes.iter().filter(|p| matches!(&*p.mark, "Bar" | "Automatic"));
            let last = bars.filter_map(thickness).next_back();
            if let Some(last) = last {
                o.insert("thickness".into(), json!(last));
            }
            // Nothing is to say what the sheet does already.
            for shelf in ["rows", "columns"] {
                for p in o[shelf].as_array_mut().into_iter().flatten().filter_map(Value::as_object_mut) {
                    let Some(style) = p.get_mut("style").and_then(Value::as_object_mut) else { continue };
                    if style.get("thickness").and_then(Value::as_i64) == last {
                        style.remove("thickness");
                    }
                    if style.is_empty() {
                        p.remove("style");
                    }
                }
            }
        }
        let mut filters = Vec::new();
        for f in w.all("table/view/filter") {
            filters.extend(self.filter(f, name));
        }
        if o.contains_key("rings") {
            rings::narrow(self, source, &panes, &mut filters, w, name)?;
        }
        o.insert("filters".into(), json!(filters));
        if chart == "scatter" {
            self.picture_behind(&mut o, name, source);
        }
        if chart == "bar" && self.whole.contains(name) {
            o.insert("fit_bars".into(), json!(true));
        }
        if chart == "bar" && (coloured || o["marks"].get("detail").is_some()) {
            // The first of them is furthest from zero there.
            o.insert("reverse_stack".into(), json!(true));
        }
        self.titled(&mut o, w, name);
        self.hover(&mut o, w, name);
        self.reference_lines(&mut o, w, name);
        if chart != "table" && self.listed(name) == Some(false) {
            o.insert("legend".into(), json!(false));
        }
        self.names.insert(name.into());
        missed::of_sheet(self, w, &mut o, &panes);
        self.out.push(o);
        Ok(())
    }

    /// Places shaded by something. Whether it is one.
    fn map(&mut self, o: &mut O, name: &str, cols: &[P], rows: &[P], panes: &[Pane]) -> bool {
        let all = panes.iter().flat_map(|p| &p.on);
        let on: IndexMap<_, P> = all.map(|(t, p)| ((t.clone(), self.same(*p)), *p)).collect();
        let on: Vec<(String, P)> = on.into_iter().map(|((t, _), p)| (t, p)).collect();
        let places = on.iter().map(|(_, p)| *p).filter(|p| self.of(*p).geo.is_some() && !self.adds(*p));
        let mut places: Vec<P> = places.collect();
        places.sort_by_key(|p| self.of(*p).geo);
        let Some(&area) = places.last() else {
            self.b.note(
                Affects::Looks,
                format!("The map on '{name}', which goes by points or by nothing that has a place here."),
            );
            return false;
        };
        let mut marks = O::new();
        marks.insert("area".into(), self.out(area));
        if panes.iter().any(|p| matches!(&*p.mark, "Circle" | "Shape" | "Pie" | "Square")) {
            self.b.each(Affects::Looks, "The marks at places on {}. The places themselves are shaded instead.", name);
        }
        if let Some((_, p)) = on.iter().find(|(tag, _)| tag == "color") {
            marks.insert("color".into(), self.out(*p));
        }
        for (tag, p) in &on {
            if tag == "size" && !marks.contains_key("color") {
                marks.insert("color".into(), self.out(*p));
            } else if tag == "text" {
                pushed(&mut marks, "label", self.out(*p));
            } else if self.adds(*p) && tag != "color" {
                pushed(&mut marks, "tooltip", self.out(*p));
            } else if tag == "lod" && !self.has(&places, *p) {
                pushed(&mut marks, "detail", self.out(*p));
            }
        }
        let names = |all: &[P]| -> Value {
            let names = all.iter().filter(|p| !self.adds(**p));
            names.map(|p| self.out(*p)).collect()
        };
        o.insert("chart".into(), json!("map"));
        o.insert("columns".into(), names(cols));
        o.insert("rows".into(), names(rows));
        o.insert("marks".into(), Value::Object(marks));
        let title = self.title(area);
        self.b.each(
            Affects::Looks,
            format!(
                "The outlines of the places on {{}}. Get a file that has them, a GeoJSON or a shapefile, right-click \
                 '{title}' in the Data panel and choose Areas."
            ),
            name,
        );
        if places.len() > 1 {
            let first = self.title(places[0]);
            self.b.each(
                Affects::Looks,
                format!("That places on {{}} were told apart by '{first}' as well. Here it is only by '{title}'."),
                name,
            );
        }
        true
    }

    /// A picture that lies behind the two numbers of a scatter plot.
    fn picture_behind(&mut self, o: &mut O, name: &str, source: Sid) {
        let number = |key| {
            let number = list(o, key).iter().find(|p| p["continuous"] == true);
            number.map(|p| pair(p).0)
        };
        let (Some(x), Some(y)) = (number("columns"), number("rows")) else {
            return;
        };
        let sources = self.b.xml.all("datasources/datasource");
        let ds = sources.into_iter().find(|d| d.is("name", &self.b.sources[source].name));
        for i in ds.map(|d| d.iter("mapped-image")).unwrap_or_default() {
            let Some(m) = i.one("mapping") else { continue };
            let is = |k, title: &str| {
                let f = self.b.sources[source].fields.get(m.get(k).unwrap_or_default());
                f.is_some_and(|f| self.b.fields[*f].title == title)
            };
            if !is("x", &x) || !is("y", &y) {
                continue;
            }
            let picture = i.get("expression").unwrap_or_default();
            if self.b.image(picture) {
                let mut out = json!({"picture": picture});
                for k in ["left", "right", "bottom", "top"] {
                    out[k] = json!(m.num(k));
                }
                o.insert("behind".into(), out);
            } else {
                let file = picture.strip_prefix("file:///").unwrap_or(picture);
                self.b.note(
                    Affects::Looks,
                    format!(
                        "The picture behind '{name}', whose file is not there: {file}. Choose it again with 'Picture \
                     behind' on the Chart panel."
                    ),
                );
            }
            return;
        }
    }

    /// The words of a label say which field, but not whether it is the share of
    /// one. Where both are there, the one that they are not about has to go.
    fn meant(&mut self, w: E, name: &str, marks: &mut IndexMap<&'static str, Mark>) {
        let mut said: Vec<P> = Vec::new();
        // Only the first that says something is written here.
        for l in w.iter("customized-label") {
            for r in l.iter("run").into_iter().flat_map(|r| refs(r.text())) {
                said.extend(self.find(&r.text, name));
            }
            if !said.is_empty() {
                break;
            }
        }
        if let Some(Mark::Many(all)) = marks.get_mut("label") {
            let there = all.clone();
            all.retain(|p| {
                let twin = |q: &&P| self.pair(**q) == self.pair(*p) && self.same(**q) != self.same(*p);
                self.has(&said, *p) || !there.iter().filter(twin).any(|q| self.has(&said, *q))
            });
        }
    }

    /// The date that a field is for every row.
    fn one_day(&self, text: &str) -> Option<String> {
        let r = first_ref(text)?;
        let source = &self.b.sources[*self.b.named.get(&r.source)?];
        let whole = source.fields.get(&format!("[{}]", r.inner)).copied();
        let f = self.b.plain(whole.or_else(|| Some(source.taken_apart(&r.inner)?.2))?);
        match self.b.fields[f].ast.as_deref()? {
            Date(day) => Some(day.clone()),
            _ => None,
        }
    }

    /// Another number that a line across a single bar is at.
    fn goal(&mut self, w: E, name: &str, bar: P) -> Option<P> {
        let [line] = w.iter("reference-line")[..] else { return None };
        let goal = self.find(line.get("value-column")?, name)?;
        (self.adds(goal) && self.same(goal) != self.same(bar)).then_some(goal)
    }

    /// The averages and the like that are drawn over a chart.
    fn reference_lines(&mut self, o: &mut O, w: E, name: &str) {
        let there: Vec<_> = list(o, "columns").iter().chain(list(o, "rows")).map(pair).collect();
        let chart = o["chart"].as_str().unwrap_or_default().to_string();
        let digits =
            |t: Option<&str>| t.filter(|t| t.chars().all(|c| c.is_ascii_digit())).and_then(|t| t.parse::<i64>().ok());
        let mut lost = false;
        let mut lines: Vec<Value> = Vec::new();
        let guess = w.one("table/forecast-specification").filter(|g| g.is("enabled", "true"));
        if let Some(guess) = guess.filter(|_| chart == "line") {
            let ahead = guess.some("forecast-forward").or(guess.some("range-forward"));
            let mut line = json!({
                "kind": "forecast",
                "seasons": guess.some("model-type").unwrap_or("season").contains("season"),
                "unfinished": guess.get("ignore-last").is_some_and(|l| l != "0"),
            });
            if let Some(ahead) = digits(ahead) {
                line["ahead"] = json!(ahead);
            }
            lines.push(line);
            self.b.each(
                Affects::Numbers,
                "The numbers of the forecast on {}, which are worked out anew here and can differ.",
                name,
            );
        }
        if self.clustered.contains(name) {
            if chart == "scatter" {
                let mut line = json!({"kind": "similar"});
                if let [count] = self.b.xml.iter("number-of-desired-clusters")[..]
                    && let Some(count) = digits(Some(count.text()))
                {
                    line["count"] = json!(count);
                }
                lines.push(line);
                self.b.each(
                    Affects::Numbers,
                    "Which points are together on {}: that is worked out anew here and can differ.",
                    name,
                );
            } else {
                self.b.each(Affects::Looks, "The colors by cluster on {}.", name);
            }
        }
        for e in w.iter("reference-line") {
            let how = e.get("formula").unwrap_or_default();
            let of = e.get("value-column").unwrap_or_default();
            let held = first_ref(of).filter(|r| r.source == "Parameters");
            let held = held.and_then(|r| self.b.params.get(&format!("[{}]", r.inner)).cloned());
            let on = |s: &Self, p: Option<P>| p.filter(|p| chart != "table" && there.contains(&s.pair(*p)));
            if held.is_some() || how == "constant" {
                let p = self.find(e.get("axis-column").unwrap_or_default(), name);
                let (title, at) = match held.as_deref() {
                    Some(Param(title, _, value)) => (title.as_str(), value.json().filter(Value::is_number)),
                    _ => ("", e.num("value").filter(|v| !v.is_nan()).map(|v| json!(v))),
                };
                let (Some(p), Some(at)) = (on(self, p), at) else {
                    lost = true;
                    continue;
                };
                let mut line =
                    json!({"kind": "fixed", "value": at, "name": title, "on": self.here(self.pills[p].field)});
                line.as_object_mut().into_iter().for_each(|l| l.extend(looks::drawn(w, e)));
                lines.push(line);
                if held.is_some() {
                    self.b.note(
                        Affects::Use,
                        format!("What changing '{title}' did to the line on '{name}': it stays where it was."),
                    );
                }
                continue;
            }
            if how == "average" && e.some("paired-distribution-id").is_some() {
                // In the middle of the margin of error, which has one.
                continue;
            }
            let p = self.find(of, name);
            if p.is_some_and(|p| pair(&o["marks"]["target"]) == self.pair(p)) {
                continue;
            }
            // One date for all of it, on an axis of dates.
            if let Some(day) = self.one_day(of).filter(|_| chart != "table") {
                let axis = self.find(e.get("axis-column").unwrap_or_default(), name);
                if axis.is_some_and(|a| self.of(a).dated() && there.contains(&self.pair(a))) {
                    let named = e.get("label").filter(|_| e.is("label-type", "custom")).unwrap_or_default();
                    let plain = Some(named).filter(|n| !n.contains('<')).unwrap_or_default();
                    let mut line = json!({"kind": "day", "day": day, "name": plain});
                    line.as_object_mut().into_iter().for_each(|l| l.extend(looks::drawn(w, e)));
                    lines.push(line);
                    continue;
                }
            }
            let kind = match how {
                "average" => Some("average"),
                "median" => Some("median"),
                "confidence" => Some("margin"),
                "quantiles" if e.is("tile-count", "4") => Some("middle_half"),
                _ => None,
            };
            let (Some(kind), Some(p)) = (kind, on(self, p)) else {
                lost = true;
                continue;
            };
            let mut line = json!({"kind": kind, "on": self.here(self.pills[p].field)});
            line.as_object_mut().into_iter().for_each(|l| l.extend(looks::drawn(w, e)));
            if let Some(percent) = digits(e.get("probability")).filter(|_| kind == "margin") {
                line["percent"] = json!(percent);
            }
            lines.push(line);
        }
        let mut once: Vec<Value> = Vec::new();
        for line in lines {
            if !once.contains(&line) {
                once.push(line);
            }
        }
        if !once.is_empty() {
            o.insert("lines".into(), json!(once));
        }
        if lost {
            self.b.each(Affects::Looks, "Some of the reference lines. Add them from the Analytics tab.", name);
        }
    }

    /// Whether the pages a sheet is on list its colours. None if it is on none
    /// of them.
    fn listed(&self, name: &str) -> Option<bool> {
        let mut on = None;
        for d in self.b.xml.all("dashboards/dashboard") {
            let own = d.iter("zone").into_iter().filter(|z| z.is("name", name));
            let kinds: Vec<_> = own.map(|z| z.get("type-v2")).collect();
            if kinds.contains(&None) {
                let lists = kinds.iter().any(|k| matches!(k, Some("color" | "shape")));
                on = Some(on.unwrap_or(false) || lists);
            }
        }
        on
    }

    /// Dots have no axis to go along. All of them together are looked at.
    fn along(&self, o: &mut O, seen: &[P]) {
        let looks_at =
            seen.iter().filter(|p| self.pills[**p].work.is_some() || self.b.field_across(self.pills[**p].field));
        let looks_at: HashSet<_> = looks_at.map(|p| self.pair(*p)).collect();
        let number = |p: &Value| p.get("total").is_none_or(|t| t != "none") || p["continuous"] == true;
        let mut shelves = list(o, "columns").iter().chain(list(o, "rows"));
        if o["chart"] == "table" || !shelves.all(number) {
            return;
        }
        for p in missed::everywhere(o) {
            if looks_at.contains(&pair(p)) && p.get("along").is_none() {
                p["along"] = json!("all");
            }
        }
    }

    /// Candles are made of thin and thick bars there, and a chart here.
    fn prices(&mut self, source: Sid, panes: &[Pane], cols: &[P]) -> Option<(P, Vec<(String, P)>)> {
        if !panes.iter().any(|p| p.mark == "GanttBar") {
            return None;
        }
        let day = *cols.iter().find(|p| self.of(**p).dated())?;
        let single = matches!(self.pills[day].by, Some("day" | "exact"));
        let mut found: IndexMap<String, Fid> = IndexMap::new();
        for &t in &self.b.sources[source].tables {
            for &f in &self.b.tables[t].fields {
                let name = self.b.fields[f].column.as_deref().unwrap_or_default().to_lowercase();
                if matches!(&*name, "open" | "high" | "low" | "close") {
                    found.entry(name).or_insert(f);
                }
            }
        }
        if found.len() < 4 {
            return None;
        }
        let pill =
            |field| Pill { field, total: if single { None } else { Some("min") }, green: single, ..Default::default() };
        let found = found.into_iter().map(|(k, f)| (k, self.pill(pill(f))));
        Some((day, found.collect()))
    }

    /// They are all filled there, in shades from falling to rising.
    fn candles(&self, panes: &[Pane]) -> Value {
        for (_, q) in panes.iter().flat_map(|p| &p.on).filter(|(tag, _)| tag == "color") {
            if let Some(shades) = self.fields.shades.get(&self.pills[*q].field) {
                return json!({"rising": shades["most"], "falling": shades["least"], "filled": true});
            }
        }
        json!({"filled": true})
    }

    fn chart(&mut self, o: &mut O, w: E, name: &str, cols: &mut Vec<P>, rows: &mut Vec<P>, all: &[Pane]) {
        let mut panes = all.to_vec();
        if panes.is_empty() {
            let e: E = Box::leak(Box::default());
            let mark = "Automatic".to_string();
            panes.push(Pane { e, mark, axis: None, on: Vec::new() });
        }
        // The axes that had no field of their own only made room for text or
        // pictures beside each other.
        let axes = refs(w.text_at("table/cols"));
        let mut empty_axes = panes.len() > 2 && axes.iter().filter(|a| self.hollow(&a.text)).count() > 1;
        // An axis with nothing on it but pictures only says where they go.
        let mut drawn = Vec::new();
        for pane in panes.iter().filter(|p| p.mark == "Bar") {
            drawn.push(self.find(pane.axis.unwrap_or_default(), name));
        }
        for pane in &panes[1..] {
            if pane.mark == "Shape"
                && !drawn.is_empty()
                && pane.has("shape")
                && let Some(p) = self.find(pane.axis.unwrap_or_default(), name)
                && !drawn.iter().flatten().any(|d| self.same(*d) == self.same(p))
            {
                cols.retain(|c| self.same(*c) != self.same(p));
            }
        }
        let real: Vec<P> = cols.iter().chain(rows.iter()).copied().collect();
        let mut main = panes[0].clone();
        if panes.len() > 1 && !empty_axes {
            // That of the number that comes first, wherever it is said.
            let mut best: Option<(usize, usize)> = None;
            for (i, pane) in panes.iter().enumerate().skip(1) {
                let p = self.find(pane.axis.unwrap_or_default(), name);
                if let Some(at) = p.and_then(|p| self.position(&real, p))
                    && best.is_none_or(|(least, _)| at < least)
                {
                    best = Some((at, i));
                }
            }
            if let Some((_, i)) = best {
                let pane = &panes[i];
                if pane.mark != "Automatic" {
                    main.mark = pane.mark.clone();
                }
                if !pane.on.is_empty() {
                    main.on = pane.on.clone();
                }
            }
        }
        // Two on each other, the upper one plain, to have a hole in the middle.
        let pie = panes[1..].iter().find(|p| p.mark == "Pie" && p.has("wedge-size")).cloned();
        let plain = panes[1..].iter().find(|p| matches!(&*p.mark, "Pie" | "Circle") && !p.has("wedge-size"));
        if let (Some(pie), Some(plain)) = (pie, plain)
            && !real.iter().any(|p| self.adds(*p))
        {
            let have: Vec<P> = pie.on.iter().map(|(_, p)| *p).collect();
            let inner = plain.on.iter().filter(|(t, p)| t == "text" && !self.has(&have, *p));
            let inner: Vec<_> = inner.map(|(_, p)| self.title(*p)).collect();
            (main, empty_axes) = (pie, false);
            o.insert("hole".into(), json!(60));
            if !inner.is_empty() {
                self.b.note(
                    Affects::Numbers,
                    format!(
                        "On '{name}', {} in the middle. The total of the parts is there, if they add up to one.",
                        listed(inner)
                    ),
                );
            }
            panes = vec![main.clone()];
        }
        let (mark, mut on) = (main.mark, main.on);
        let dims: Vec<P> = real.iter().copied().filter(|p| !self.adds(*p)).collect();
        let mut adds: Vec<P> = real.iter().copied().filter(|p| self.adds(*p)).collect();
        let green: Vec<P> = dims.iter().copied().filter(|p| self.pills[*p].green).collect();
        // The same field can be on several of them.
        let shapes = panes.iter().flat_map(|p| &p.on).filter(|(tag, _)| tag == "shape");
        let shapes: IndexMap<Same, P> = shapes.map(|(_, p)| (self.same(*p), *p)).collect();
        let mut pictures = Vec::new();
        for p in shapes.into_values() {
            if self.pictured(p, name) {
                pictures.push(p);
            }
        }
        on.retain(|(tag, _)| tag != "shape");
        if mark == "Pie" {
            // How large the pies are, by a number, has no place here.
            if on.iter().any(|(t, _)| t == "size") {
                self.b.each(Affects::Looks, "The sizes of the pies on {}. They are all the same here.", name);
            }
            on.retain(|(tag, _)| tag != "size");
            for (tag, _) in on.iter_mut().filter(|(tag, _)| tag == "wedge-size") {
                *tag = "size".into();
            }
        }
        let sized = on.iter().any(|(t, p)| t == "size" && self.adds(*p));
        let mut chart;
        if real.is_empty() && sized && matches!(&*mark, "Automatic" | "Square" | "Circle") {
            chart = if mark == "Circle" { "bubbles" } else { "treemap" };
        } else if empty_axes {
            chart = "table";
            let texts = panes.iter().flat_map(|p| &p.on).filter(|(t, _)| t == "text");
            on = texts.cloned().collect();
            rows.retain(|p| !self.adds(*p));
            cols.clear();
            if self.cells(o, w, name, rows, cols, &panes) {
                on.clear();
                pictures.clear();
            }
        } else if mark == "Automatic" {
            chart = if adds.len() > 1 && dims.is_empty() {
                "scatter"
            } else if !adds.is_empty() && dims.iter().any(|p| self.of(*p).dated()) {
                "line"
            } else if !adds.is_empty() {
                "bar"
            } else {
                "table"
            };
        } else {
            // What the marks of all are by default has nothing to do with those
            // of each, which are bars with ticks at their ends.
            let bars = mark == "GanttBar" && !adds.is_empty() && panes.iter().any(|p| p.mark == "Bar");
            let usual = if bars { Some("bar") } else { chart_of(&mark) };
            chart = usual.unwrap_or_else(|| {
                self.b.note(Affects::Looks, format!("On '{name}', marks of the kind '{mark}'. It is a table here."));
                "table"
            });
        }
        if chart == "pie" && cols.iter().chain(rows.iter()).any(|p| !self.adds(*p)) {
            // All of the slices would be in one, without saying of what.
            let apart = cols.iter().chain(rows.iter()).filter(|p| !self.adds(**p));
            let apart = listed(apart.map(|p| self.title(*p)));
            self.b
                .note(Affects::Looks, format!("On '{name}', a pie for each {apart}. Here it is one for all of them."));
            cols.retain(|p| self.adds(*p));
            rows.retain(|p| self.adds(*p));
        }
        // Bars that begin at a date, with what says how long they are.
        let lasting = panes.iter().filter(|p| p.mark == "GanttBar").find_map(|p| {
            let (_, size) = p.on.iter().find(|(t, q)| t == "size" && self.adds(*q))?;
            let from = self.find(p.axis.unwrap_or_default(), name).filter(|q| self.of(*q).dated())?;
            Some((from, *size))
        });
        let lasting = lasting.filter(|(from, _)| self.has(&green, *from));
        if let Some((from, _)) = lasting {
            if chart == "table" && mark == "GanttBar" {
                chart = "bar";
            }
            let own = panes.iter().find(|p| p.mark == "GanttBar" && p.on.iter().any(|(t, _)| t == "size"));
            let bare = own.is_some_and(|own| looks::labelled(own.e) == Some(false));
            for q in cols.iter().chain(rows.iter()).copied().collect::<Vec<_>>() {
                if bare && self.same(q) == self.same(from) {
                    self.pills[q].style = Some(json!({"labels": "none"}));
                }
            }
            // Text at other dates is at the ends of them.
            let text = panes.iter().filter(|p| p.mark == "Text");
            let mut text: Vec<P> = text.filter_map(|p| self.find(p.axis.unwrap_or_default(), name)).collect();
            text.retain(|q| self.same(*q) != self.same(from) && self.has(&green, *q));
            cols.retain(|q| !self.has(&text, *q));
            rows.retain(|q| !(self.has(&text, *q) && self.pills[*q].green));
        }
        let shelved = cols.len() + rows.len();
        if !matches!(chart, "pie" | "treemap" | "bubbles")
            && (cols.is_empty() || rows.is_empty())
            && shelved < 2
            && !(shelved > 0 && chart == "bar")
        {
            chart = "table";
        }
        if matches!(chart, "bar" | "line" | "area") && adds.is_empty() && lasting.is_none() {
            // The same for every row of a point, so any total will do.
            match rows.iter().find(|p| green.contains(p)).or(green.last()).copied() {
                Some(v) => {
                    self.pills[v].total = Some("average");
                    adds = vec![v];
                }
                None => chart = "table",
            }
        }
        debug_assert!(chart != "bar" || !adds.is_empty() || lasting.is_some());

        let mut marks: IndexMap<&'static str, Mark> = IndexMap::new();
        if chart == "table" {
            for &q in &pictures {
                let here = cols.iter().chain(rows.iter()).copied().find(|p| self.same(*p) == self.same(q));
                if let Some(here) = here {
                    self.pills[here].show = Some("both");
                } else if self.adds(q) {
                    self.b.each(Affects::Looks, "The pictures on {}.", name);
                } else {
                    self.pills[q].show = Some("pictures");
                    rows.push(q);
                }
            }
            let mut have: Vec<Same> = cols.iter().chain(rows.iter()).map(|p| self.same(*p)).collect();
            for (_, p) in &on {
                if !have.contains(&self.same(*p)) {
                    have.push(self.same(*p));
                    if self.adds(*p) { &mut *cols } else { &mut *rows }.push(*p);
                }
            }
        } else {
            let shown: Vec<P> = cols.iter().chain(rows.iter()).copied().collect();
            let (mut label, mut detail, mut tooltip) = (Vec::new(), Vec::new(), Vec::new());
            let put = |s: &Self, all: &mut Vec<P>, p: P| {
                if !s.has(all, p) {
                    all.push(p);
                }
            };
            // Numbers written beside a picture that lies over the mark.
            if !on.iter().any(|(tag, _)| tag == "text") {
                let more = panes.iter().flat_map(|p| &p.on);
                on.extend(more.filter(|(t, p)| t == "text" && self.adds(*p)).cloned().collect::<Vec<_>>());
            }
            for (tag, p) in &on {
                let p = *p;
                let place = match &**tag {
                    "color" => Some("color"),
                    "size" => Some("size"),
                    _ => None,
                };
                if let Some(place) = place.filter(|place| !marks.contains_key(place)) {
                    marks.insert(place, Mark::One(p));
                    continue;
                }
                let splits = !self.has(&shown, p);
                match &**tag {
                    "text" => put(self, &mut label, p),
                    "color" | "size" | "tooltip" => {}
                    "lod" if splits => {}
                    _ => continue,
                }
                if self.adds(p) || self.pills[p].whole {
                    if tag != "text" {
                        put(self, &mut tooltip, p);
                    }
                } else if splits && (tag != "text" || !matches!(chart, "line" | "area")) {
                    // A name splits the marks wherever it is put. Here only some
                    // places do. One line stays whole for its labels.
                    put(self, &mut detail, p);
                }
            }
            if let Some((_, size)) = lasting.filter(|_| chart == "bar") {
                marks.insert("length", Mark::One(size));
            }
            let one = |m: &Mark| if let Mark::One(p) = m { Some(*p) } else { None };
            let split: Vec<P> = marks.values().filter_map(one).collect();
            detail.retain(|p| !self.has(&split, *p));
            for (key, all) in [("label", label), ("detail", detail), ("tooltip", tooltip)] {
                if !all.is_empty() {
                    marks.insert(key, Mark::Many(all));
                }
            }
            // Those that lie beside bars take the place of their names.
            let first = pictures.first().copied();
            let named = first.filter(|_| chart == "bar").and_then(|p| Some(rows[self.position(rows, p)?]));
            if let Some(named) = named {
                self.pills[named].show = Some("pictures");
                self.pills[named].hidden = false;
            } else if let Some(first) = first {
                marks.insert("picture", Mark::One(first));
            }
            if pictures.len() > 1 {
                self.b.each(Affects::Looks, "Some of the pictures on {}.", name);
            }
            // Pictures over some of the dots, on an axis that has no value for
            // the others. Here that says which have one.
            if let Some(first) = first.filter(|_| chart == "scatter") {
                for pane in &panes[1..] {
                    let Some(p) = self.find(pane.axis.unwrap_or_default(), name) else {
                        continue;
                    };
                    let shelf = if self.has(cols, p) { &mut *cols } else { &mut *rows };
                    let many = shelf.iter().filter(|q| self.adds(**q)).count() > 1;
                    if self.has(shelf, p) && many && self.b.field_across(self.pills[p].field) {
                        shelf.retain(|q| self.same(*q) != self.same(p));
                        if let Some((_, size)) = pane.on.iter().rfind(|(t, _)| t == "size") {
                            marks.insert("size", Mark::One(*size));
                        }
                        self.pills[first].pictures_for = Some(format!("not is_empty({})", self.asked(p)));
                    }
                }
            }
        }
        let mut written = if empty_axes { Vec::new() } else { self.label(w, name) };
        if !written.is_empty() {
            self.meant(w, name, &mut marks);
        }
        // One bar for one number says nothing by its length, only by its label.
        if chart == "bar"
            && !empty_axes
            && !written.is_empty()
            && marks.keys().all(|k| matches!(&**k, "label" | "tooltip"))
            && let [only] = real[..]
            && self.adds(only)
            && let Some(goal) = self.goal(w, name, only)
        {
            // By how far it is from another number it does.
            chart = "bullet";
            marks.insert("target", Mark::One(goal));
        } else if chart == "bar"
            && !empty_axes
            && !written.is_empty()
            && marks.keys().all(|k| matches!(&**k, "label" | "tooltip"))
            && let [only] = real[..]
            && self.adds(only)
        {
            chart = "card";
            // For how the words are to write their numbers.
            marks.retain(|k, _| *k == "label");
            cols.clear();
            rows.clear();
        }
        if chart == "table" && !empty_axes {
            // Text by itself, however many fields it is of.
            let on_all = |tag: &'static str| panes.iter().flat_map(move |p| &p.on).filter(move |(t, _)| t == tag);
            let text: Vec<P> = on_all("text").map(|(_, p)| *p).collect();
            let split = panes[0].on.iter().filter(|(t, p)| t == "lod" && !self.adds(*p));
            let split: IndexMap<Same, P> = split.map(|(_, p)| (self.same(*p), *p)).collect();
            let split: Vec<P> = split.into_values().collect();
            let paint = on_all("color").next().map(|(_, p)| *p);
            let alone = real.is_empty();
            let picture = pictures.first().map(|p| ("picture", Mark::One(*p)));
            let split = (!split.is_empty()).then_some(("detail", Mark::Many(split)));
            if alone && (!written.is_empty() || text.len() == 1) {
                chart = "card";
                marks = split.into_iter().chain(picture).collect();
                let numbers: Vec<P> = text.iter().copied().filter(|p| self.adds(*p)).collect();
                if !numbers.is_empty() {
                    marks.insert("label", Mark::Many(numbers));
                }
                if written.is_empty() {
                    written = vec![json!({"text": self.said(text[0])})];
                }
            } else if alone && picture.is_some() && (text.is_empty() || unlabelled(w)) {
                chart = "card";
                marks = picture.into_iter().chain(split).collect();
                o.insert("only_pictures".into(), json!(true));
                written.clear();
            }
            if chart == "card" {
                cols.clear();
                rows.clear();
                // A number by itself is on the right there, unless it says otherwise.
                let number = text.iter().any(|p| self.adds(*p));
                if matches!(&*mark, "Text" | "Automatic") && number && side(w).is_none() {
                    for line in written.iter_mut().filter(|l| l.get("side").is_none()) {
                        line["side"] = json!("right");
                    }
                }
                // Text on one bar that is as large as the sheet.
                if let Some(paint) = paint.filter(|p| mark == "Bar" && !self.adds(*p)) {
                    marks.insert("color", Mark::One(paint));
                    o.insert("filled".into(), json!(true));
                    o.insert("legend".into(), json!(false));
                }
            }
        }
        if !written.is_empty() && chart != "table" {
            o.insert("text".into(), json!(written));
        }
        self.sort(w, name, cols, rows);
        let labels = match marks.get("label") {
            Some(Mark::Many(all)) => all.clone(),
            Some(Mark::One(one)) => vec![*one],
            None => Vec::new(),
        };
        self.above(w, name, chart, cols, rows, &panes, marks.get("color"), (&written, &labels));
        let mut logs = Vec::new();
        for e in w.all("table/style/style-rule/encoding").into_iter().filter(|e| e.is("scale", "log")) {
            let q = self.find(e.get("field").unwrap_or_default(), name);
            logs.extend(q.map(|q| self.same(q)));
        }
        let mut lost = chart == "table" && !logs.is_empty();
        for &p in cols.iter().chain(rows.iter()) {
            if logs.contains(&self.same(p)) {
                let over = self.pills[p].over.as_ref().and_then(|o| o["chart"].as_str());
                let can = matches!(over.unwrap_or(chart), "scatter" | "line");
                self.pills[p].log = can;
                lost |= !can;
            }
        }
        if lost {
            self.b.note(Affects::Looks, format!("The log scale of '{name}'. Only dots and lines can have one here."));
        }
        let marks = marks.iter().map(|(k, m)| {
            let out = match m {
                Mark::One(p) => self.out(*p),
                Mark::Many(all) => self.outs(all),
            };
            (k.to_string(), out)
        });
        o.insert("marks".into(), Value::Object(marks.collect()));
        o.insert("chart".into(), json!(chart));
        o.insert("columns".into(), self.outs(cols));
        o.insert("rows".into(), self.outs(rows));
    }

    /// The numbers that lie over the one before them, on an axis of their own or
    /// the same one.
    #[allow(clippy::too_many_arguments)]
    fn above(
        &mut self,
        w: E,
        name: &str,
        chart: &str,
        cols: &mut Vec<P>,
        rows: &mut Vec<P>,
        panes: &[Pane],
        coloured: Option<&Mark>,
        (written, labels): (&[Value], &[P]),
    ) {
        self.first = None;
        let mut folded: HashMap<(&str, &str, &str), bool> = HashMap::new();
        for e in w.all("table/style/style-rule/encoding") {
            if e.is("attr", "space") && e.is("fold", "true") {
                let get = |k| e.get(k).unwrap_or_default();
                let key = (get("scope"), get("field"), e.get("class").unwrap_or("0"));
                folded.insert(key, e.is("synchronized", "true"));
            }
        }
        // The same number can be there twice, and says which time it is.
        let placed = |place: &str| {
            let mut seen: HashMap<String, usize> = HashMap::new();
            let all = refs(w.text_at(&format!("table/{place}"))).into_iter().map(|r| {
                let nth = seen.entry(r.text.clone()).or_default();
                *nth += 1;
                (r.text, (*nth - 1).to_string())
            });
            all.collect::<Vec<_>>()
        };
        let number = |s: &Self, p: P| s.adds(p) || s.pills[p].green && s.of(p).numeric();
        let mut drawn: HashMap<(String, String), &Pane> = HashMap::new();
        for axis in ["x", "y"] {
            for p in panes {
                if let Some(of) = p.e.some(&format!("{axis}-axis-name")) {
                    let nth = p.e.get(&format!("{axis}-index")).unwrap_or("0");
                    drawn.insert((of.into(), nth.into()), p);
                }
            }
        }
        // Those that only have pictures say where they go, which is seen to.
        let pictures = |own: Option<&&Pane>| own.is_some_and(|p| p.has("shape"));
        let names = looks::of_measures(w, self.b.xml);
        // With numbers on both, those along the bottom say where the others are.
        let up = rows.iter().any(|r| number(self, *r));
        // What is written on them, where there is more than one.
        let many = cols.iter().chain(rows.iter()).filter(|p| number(self, **p)).count() > 1 || !folded.is_empty();
        let wording = (many && chart != "table").then(|| json!(written).to_string());
        let wording = wording.as_deref().map(|text| (text, labels));
        for place in ["cols", "rows"] {
            let (shelf, other): (&mut Vec<P>, &[P]) = match place {
                "cols" => (&mut *cols, &*rows),
                _ => (&mut *rows, &*cols),
            };
            let mut met: Vec<Same> = Vec::new();
            let mut before: Option<(usize, Option<&Pane>, Option<String>)> = None;
            for (text, nth) in placed(place) {
                let q = self.find(&text, name);
                let at = q.and_then(|q| shelf.iter().position(|r| self.same(*r) == self.same(q) && number(self, *r)));
                let (Some(q), Some(mut at)) = (q, at) else { continue };
                let again = met.contains(&self.same(q));
                met.push(self.same(q));
                let own = drawn.get(&(text.clone(), nth.clone())).copied();
                let tint = own.filter(|_| coloured.is_none());
                let mut tint = tint.and_then(|own| looks::of_marks(own.e).or_else(|| names.get(&text).cloned()));
                // Those of one colour among others that have those of names.
                let plain = own.filter(|own| coloured.is_some() && !own.has("color"));
                tint = tint.or_else(|| plain.map(|own| looks::as_said(own.e).unwrap_or_else(|| USUAL.into())));
                let shared = folded.get(&(place, &*text, &*nth)).copied();
                let (Some((under, below, below_tint)), Some(shared)) = (before.clone(), shared) else {
                    if !again {
                        let said = own.filter(|_| many && coloured.is_none()).and_then(|own| looks::as_said(own.e));
                        let ink = said.or_else(|| plain.and(tint.clone()));
                        self.styled(shelf[at], own, ink.as_deref(), wording);
                        before = Some((at, own, tint));
                    }
                    continue;
                };
                if pictures(own.as_ref()) {
                    continue;
                }
                if again && self.same(shelf[under]) == self.same(q) {
                    // The same number, only there to carry its label: one of
                    // them is enough, and the one that can be seen is it.
                    let sized = own.is_some_and(|own| own.has("size"));
                    if own.is_some_and(|own| looks::unseen(own.e) || own.mark == "GanttBar" && !sized || own.mark == "Text") {
                        self.labelled(shelf[under], own, wording);
                        continue;
                    }
                    if below.is_some_and(|below| looks::unseen(below.e)) {
                        self.styled(shelf[under], own, plain.and(tint.as_deref()), wording);
                        self.labelled(shelf[under], below, wording);
                        before = Some((under, own, tint));
                        continue;
                    }
                }
                let kind = own.map_or("Automatic", |p| &p.mark);
                let kind = if kind == "Automatic" { &panes[0].mark } else { kind };
                let mut shelved = other.iter().chain(shelf.iter());
                let how = match kind {
                    "Automatic" if shelved.any(|p| !self.adds(*p) && self.of(*p).dated()) => Some("line"),
                    // Among dots on one line a bar would hide the others.
                    "Automatic" if chart == "scatter" && other.is_empty() => Some("scatter"),
                    "Automatic" => Some("bar"),
                    kind => chart_of(kind),
                };
                let title = self.title(q);
                let fits = place == "rows" || !up;
                let Some(how) = how.filter(|how| fits && can_lie_over(chart) && can_lie_over(how)) else {
                    if chart != "table" {
                        let now = if again { "is there once." } else { "has a chart of its own." };
                        self.b.note(Affects::Looks, format!(
                            "On '{name}', '{title}' lay over another number. Only bars, lines, areas and dots can do that \
                             here, so it {now}"
                        ));
                    }
                    continue;
                };
                let mut p = shelf[at];
                if again {
                    p = self.pill(self.pills[p].clone());
                    at = under + 1;
                    shelf.insert(at, p);
                }
                // A number is as long as itself, whatever its axis was before.
                let shared = shared || self.same(shelf[under]) == self.same(q);
                let mut over = json!({"chart": how, "same_axis": shared});
                if again && names.is_empty() && coloured.is_none() {
                    // Dots on a line of the same number, both in the usual color.
                    tint = tint.or(below_tint.clone()).or_else(|| Some(USUAL.into()));
                }
                if let Some(tint) = &tint {
                    over["color"] = json!(tint);
                }
                self.pills[p].over = Some(over);
                self.styled(p, own, None, wording);
                if again && wording.is_some() {
                    // Once is enough, and what is in front is what is read.
                    let silent = |s: &Self, p: P| s.pills[p].style.as_ref().is_some_and(|s| s["labels"] == "none");
                    if !silent(self, p) {
                        self.pills[shelf[under]].style.get_or_insert_with(|| json!({}))["labels"] = json!("none");
                    }
                }
                let split = |x: Option<&Pane>| -> HashSet<Same> {
                    let on = x.map(|x| x.on.iter()).into_iter().flatten();
                    on.filter(|(t, q)| t == "color" && !self.adds(*q)).map(|(_, q)| self.same(*q)).collect()
                };
                if coloured.is_some() && plain.is_none() && split(below).difference(&split(own)).next().is_some() {
                    self.b.note(
                        Affects::Looks,
                        format!("On '{name}', '{title}' was not split by the colors of what it lies over. Here it is."),
                    );
                }
                self.first = self.first.take().or(below_tint);
                before = Some((at, own, tint));
            }
        }
    }

    /// Have a number carry the labels of another mark of it that is left out.
    fn labelled(&mut self, p: P, from: Option<&Pane>, wording: Option<(&str, &[P])>) {
        let (Some(from), Some(wording)) = (from, wording) else { return };
        if looks::labelled(from.e) == Some(false) || !from.on.iter().any(|(t, q)| t == "text" && self.same(*q) == self.same(p)) {
            return;
        }
        let said = wording.0.contains(&self.said(p));
        let style = self.pills[p].style.get_or_insert_with(|| json!({}));
        match style.as_object_mut() {
            Some(style) if said => drop(style.remove("labels")),
            _ => style["labels"] = json!("number"),
        }
    }

    /// How the marks of one number look, where those of the others look different.
    fn styled(&mut self, p: P, own: Option<&Pane>, tint: Option<&str>, wording: Option<(&str, &[P])>) {
        let mut style = O::new();
        if let (Some(own), Some(wording)) = (own, wording) {
            let text: Vec<P> = own.on.iter().filter(|(t, _)| t == "text").map(|(_, q)| *q).collect();
            let usual = wording.1.iter().any(|q| self.same(*q) == self.same(p)) && wording.0.contains(&self.said(p));
            if !looks::labelled(own.e).unwrap_or(!text.is_empty()) {
                style.insert("labels".into(), json!("none"));
            } else if !usual && (self.has(&text, p) || !text.iter().any(|q| self.has(wording.1, *q))) {
                // Of what is written on other marks, nothing is about these.
                style.insert("labels".into(), json!("number"));
            }
        }
        let bars = own.filter(|own| matches!(&*own.mark, "Bar" | "Automatic"));
        if let Some(thick) = bars.and_then(thickness) {
            style.insert("thickness".into(), json!(thick));
        }
        if let Some(tint) = tint {
            style.insert("color".into(), json!(tint));
        }
        self.pills[p].style = (!style.is_empty()).then_some(Value::Object(style));
    }

    /// A table made of axes beside each other, one for each column. Fills `rows`
    /// and `cols`, and tells whether it could.
    fn cells(&mut self, o: &mut O, w: E, name: &str, rows: &mut Vec<P>, cols: &mut Vec<P>, panes: &[Pane]) -> bool {
        let axes: IndexSet<String> = refs(w.text_at("table/cols")).into_iter().map(|r| r.text).collect();
        let mut done: Vec<P> = Vec::new();
        let mut shares = Vec::new();
        let mut waiting = 0;
        for axis in &axes {
            let Some(pane) = panes.iter().find(|p| p.axis == Some(axis)) else {
                continue;
            };
            let e = pane.e;
            let date = self.find(axis, name).filter(|d| self.of(*d).dated());
            let mut days = Vec::new();
            let sizes = e.all("style/style-rule/format").into_iter().filter(|f| f.is("attr", "size"));
            let size = sizes.filter_map(|f| f.num("value")).next();
            let by = |tag: &str| -> Vec<P> { pane.on.iter().filter(|(t, _)| t == tag).map(|(_, p)| *p).collect() };
            let kind = match &*pane.mark {
                "Area" => Some("area"),
                "Line" => Some("line"),
                "Bar" => Some("bars"),
                _ => None,
            };
            let p;
            if let (Some(kind), Some(date)) = (kind, date) {
                let Some(q) = by("lod").into_iter().find(|q| self.adds(*q)) else {
                    self.b.note(Affects::Looks, format!("A small chart in the cells of '{name}'."));
                    continue;
                };
                p = q;
                let over = self.here(self.pills[date].field);
                self.pills[p].column.insert("chart".into(), json!({"kind": kind, "by": "exact", "over": over}));
                self.risen(p, &by("color"));
                cols.push(p);
                // Its hover card is about the point under the mouse.
                let points = by("tooltip").into_iter().filter(|q| self.of(*q).dated());
                let points: Vec<P> = points.collect();
                days = points.iter().map(|q| self.said(*q)).collect();
                self.fields.on(&self.b, w);
                let style = |q: &P| self.fields.days.get(&(name.to_string(), self.pills[*q].field)).copied();
                if let Some(style) = points.iter().find_map(style) {
                    self.fields.day_of.insert(self.pills[date].field, style);
                }
            } else if let Some(&q) = by("shape").first() {
                p = q;
                if !self.pictured(p, name) {
                    continue;
                }
                let share = round(size.filter(|s| *s != 0.0).unwrap_or(9.0) * SHAPES);
                let same = rows.iter().copied().find(|q| self.same(*q) == self.same(p));
                if let Some(same) = same.filter(|s| !done.contains(s)) {
                    // Its name comes next, or else has no column at all.
                    self.pills[same].show = Some("both");
                    waiting += 1;
                    if share < 100 {
                        self.pills[same].column.insert("picture_size".into(), json!(share));
                    }
                    continue;
                }
                self.pills[p].show = Some("pictures");
                // In the middle of its axis, as every mark that goes by none.
                self.pills[p].column.insert("picture_side".into(), json!("center"));
                if share < 100 {
                    self.pills[p].column.insert("picture_size".into(), json!(share));
                }
                self.split(p, &by("color"));
                rows.push(p);
            } else if let texts @ [first, ..] = &by("text")[..] {
                let there = rows.iter().copied().find(|q| !done.contains(q) && self.has(texts, *q));
                p = there.unwrap_or(*first);
                if let Some(label) = e.iter("customized-label").first() {
                    let how = Lines { exact: true, ..Default::default() };
                    let (mut text, _) = self.lines(label, name, how);
                    // What is written at a mark is around it there: beside the
                    // picture that it goes with, or in the middle.
                    let beside = done.last().is_some_and(|q| self.pills[*q].show == Some("pictures"));
                    for l in text.iter_mut().filter(|_| self.adds(p)) {
                        l["side"] = json!(if beside { "left" } else { "center" });
                        if let Some(t) = l.get("text").and_then(Value::as_str).filter(|_| beside) {
                            l["text"] = json!(t.trim_start());
                        }
                    }
                    self.pills[p].column.insert("text".into(), json!(text));
                }
                let said = self.pills[p].column.get("text").and_then(Value::as_array);
                if self.adds(p) && said.is_none_or(Vec::is_empty) {
                    self.split(p, &by("color"));
                }
                if !rows.contains(&p) {
                    if self.adds(p) { &mut *cols } else { &mut *rows }.push(p);
                }
            } else {
                continue;
            }
            if let Some(tip) = e.iter("customized-tooltip").first() {
                let how = Lines { exact: true, ..Default::default() };
                let (mut text, sheets) = self.lines(tip, name, how);
                if let Some(date) = date {
                    let said = self.said(date);
                    for day in &days {
                        text.iter_mut().for_each(|line| words::swap(line, day, &said));
                    }
                }
                let hover = json!({"text": text, "sheets": three(sheets), "names": false});
                self.pills[p].column.insert("hover".into(), hover);
            }
            self.pills[p].column.insert("place".into(), json!(done.len()));
            done.push(p);
            shares.push((1 + waiting, self.pills[p].show == Some("pictures")));
            waiting = 0;
        }
        if done.is_empty() {
            return false;
        }
        let off = w.all("table/style/style-rule[@element='axis']/format").into_iter();
        let off = off.filter(|f| f.is("attr", "display") && f.is("value", "false"));
        let off: HashSet<_> = off.filter_map(|f| f.get("field")).collect();
        // What is left has only room for text or a picture, and no numbers.
        if axes.iter().filter(|a| !off.contains(a.as_str())).all(|a| self.hollow(a)) {
            o.insert("headings".into(), json!(false));
        }
        let lines = w.all("table/style/style-rule[@element='table-div']/format").into_iter();
        let lines = lines.filter(|f| f.is("scope", "rows"));
        let lines: HashMap<_, _> = lines.filter_map(|f| Some((f.get("attr")?, f.get("value")?))).collect();
        let is = |k: &str, v: &str| lines.get(k) == Some(&v);
        let level = lines.get("div-level").and_then(|l| float(l)).unwrap_or(0.0);
        if level != 0.0 && !is("stroke-size", "0") && !is("line-visibility", "off") {
            o.insert("row_lines".into(), json!(true));
        }
        let views = self.b.xml.iter("viewpoint").into_iter().filter(|v| v.is("name", name));
        let zooms: Vec<_> = views.filter_map(|v| v.one("zoom")?.get("type")).collect();
        for (key, own) in [("fill_height", "fit-height"), ("fill_width", "fit-width")] {
            if zooms.iter().any(|z| *z == "entire-view" || *z == own) {
                o.insert(key.into(), json!(true));
            }
        }
        self.shares.insert(name.into(), shares);
        true
    }

    /// One colour above zero and another below, for shades that go through it.
    fn split(&mut self, p: P, colours: &[P]) {
        let by = colours.iter().copied().find(|q| self.adds(*q));
        let shades = by.and_then(|by| Some((by, self.fields.shades.get(&self.pills[by].field)?)));
        if let Some((by, shades)) = shades.filter(|(_, s)| s.contains_key("middle")) {
            let colours = json!({"above": shades["most"], "below": shades["least"], "by": self.order(by)});
            self.pills[p].column.insert("colors".into(), colours);
        }
    }

    /// Only which number it is.
    fn order(&self, p: P) -> Value {
        let mut out = self.out(p);
        if let Some(o) = out.as_object_mut() {
            o.retain(|k, _| matches!(&**k, "field" | "table" | "total"));
        }
        out
    }

    fn risen(&mut self, p: P, colours: &[P]) {
        let by = colours.iter().copied().find(|q| self.of(*q).ty == "yes_no");
        let names = by.and_then(|by| Some((by, self.fields.names.get(&self.pills[by].field)?)));
        if let Some((by, names)) = names
            && let (Some(above), Some(below)) = (names.get("true"), names.get("false"))
        {
            let asks = format!("max(if {} then 1 else -1)", self.asked(by));
            let colours = json!({"above": above, "below": below, "by": {"formula": asks}});
            self.pills[p].column.insert("colors".into(), colours);
        }
    }

    /// The wording of its labels, if it has any.
    fn label(&mut self, w: E, name: &str) -> Vec<Value> {
        let back = looks::background(w);
        for e in w.iter("customized-label") {
            let how = Lines { on: back.as_deref(), side: side(w), exact: false };
            let (found, _) = self.lines(e, name, how);
            if !found.is_empty() {
                return found;
            }
        }
        Vec::new()
    }

    /// What stands above it, if that is not only its name.
    fn titled(&mut self, o: &mut O, w: E, name: &str) {
        let Some(title) = w.one("layout-options/title") else { return };
        let said: String = title.iter("run").iter().map(|r| r.text()).collect();
        if said.trim().is_empty() || said.contains('<') {
            return;
        }
        let back = looks::background(w);
        let how = Lines { on: back.as_deref(), ..Default::default() };
        let (mut found, _) = self.lines(title, name, how);
        if found.len() == 1 && words::plain(&found[0]).trim() != name {
            o.insert("title".into(), found.remove(0));
        }
    }

    fn hover(&mut self, o: &mut O, w: E, name: &str) {
        let none = w.one("table/tooltip-style").is_some_and(|s| s.is("tooltip-mode", "none"));
        if none || self.shares.contains_key(name) {
            o.insert("hover".into(), json!({"names": false}));
            return;
        }
        let back = looks::background(w);
        for e in w.iter("customized-tooltip") {
            let how = Lines { on: back.as_deref(), ..Default::default() };
            let (text, sheets) = self.lines(e, name, how);
            if !text.is_empty() || !sheets.is_empty() {
                let names = !text.is_empty();
                o.insert("hover".into(), json!({"text": text, "sheets": three(sheets), "names": names}));
                return;
            }
        }
    }

    fn pictured(&mut self, p: P, name: &str) -> bool {
        let there = self.b.pictures_of(self.pills[p].field).is_some();
        if !there {
            self.b.each(Affects::Looks, "The pictures on {}.", name);
        }
        there
    }

    fn sort(&mut self, w: E, name: &str, cols: &[P], rows: &[P]) {
        for c in w.iter("computed-sort") {
            let of = self.find(c.get("column").unwrap_or_default(), name);
            let by = self.find(c.get("using").unwrap_or_default(), name);
            let way = if c.is("direction", "ASC") { "ascending" } else { "descending" };
            let shelved: Vec<P> = cols.iter().chain(rows).copied().collect();
            let names = shelved.iter().copied().filter(|p| !self.adds(*p));
            let names: Vec<P> = names.filter(|p| of.is_some_and(|of| self.same(*p) == self.same(of))).collect();
            // The bars of a name can only be sorted by themselves if there is
            // one name.
            let along = if names.first().is_some_and(|n| rows.contains(n)) { rows } else { cols };
            let inner = along.iter().filter(|p| !self.adds(**p)).count();
            if let Some(by) = by
                && self.adds(by)
                && !names.is_empty()
                && (!self.has(&shelved, by) || inner > 1)
                && !self.b.field_across(self.pills[by].field)
            {
                let order = self.order(by);
                for p in names {
                    self.pills[p].sort = Some(way);
                    self.pills[p].sort_by = Some(order.clone());
                }
                continue;
            }
            // The last of those that are the same.
            let there = |s: &Self, p: P| shelved.iter().rev().copied().find(|q| s.same(*q) == s.same(p));
            if let Some(p) = by.and_then(|by| there(self, by)) {
                self.pills[p].sort = Some(way);
            } else if let Some(of) = of.filter(|of| there(self, *of).is_some()) {
                let by = by.map_or("something".into(), |by| format!("'{}'", self.title(by)));
                let of = self.title(of);
                self.b.note(
                    Affects::Looks,
                    format!("The order of '{of}' on '{name}', which is by {by} that is not on the sheet."),
                );
            }
        }
    }

    // -- filters -----------------------------------------------------------

    fn filter(&mut self, f: E, name: &str) -> Option<Value> {
        let column = f.get("column").unwrap_or_default();
        let whole = first_ref(column);
        let g = f.one("groupfilter");
        let list = f.is("class", "categorical");
        if let Some(r) = whole.as_ref().filter(|_| g.is_none() && list)
            && self.members_of(r).is_some()
        {
            let s = self.b.named[&r.source];
            let of = self.b.sources[s].fields[&format!("[{}]", r.inner)];
            let mut o = self.here(of);
            o["keep"] = json!(["true"]);
            return Some(o);
        }
        if ["[:Measure Names]", "[Tooltip (", "[Action ("].iter().any(|t| column.contains(t)) {
            return None;
        }
        if g.is_some_and(|g| g.is("function", "level-members")) {
            return None;
        }
        let s = whole.as_ref().and_then(|r| self.b.named.get(&r.source).copied());
        let Some(p) = self.find(column, name) else {
            let all = whole.zip(s).is_some_and(|(r, s)| {
                let (name, s) = (format!("[{}]", r.inner), &self.b.sources[s]);
                let is_all = |f: &Fid| matches!(self.b.fields[*f].ast.as_deref(), Some(Bool(true)));
                s.sets.contains_key(&name) && s.fields.get(&name).is_some_and(is_all)
            });
            if s.is_some() && !all {
                self.b.each(Affects::Numbers, "A filter, so that these show more than they did.", name);
            }
            return None;
        };
        match self.filtered(f, g, s?, p) {
            Ok(o) => Some(o),
            Err(why) => {
                let title = self.title(p);
                let text = format!("A filter, so that these show more than they did: {why}.");
                self.b.each(Affects::Numbers, text, format!("{title} on {name}"));
                None
            }
        }
    }

    /// The setting that something takes its count from.
    fn counted(&self, g: E) -> Option<F::N> {
        let name = g.get("count")?;
        self.b.params.get(name.strip_prefix("[Parameters].").unwrap_or(name)).cloned()
    }

    /// Whether a list of values is all rows where a field of yes and no holds,
    /// as the condition on it is that field and nothing else.
    fn holds(&self, g: E, s: Sid, p: P) -> bool {
        let own = g.get("expression").and_then(|e| self.b.sources[s].fields.get(e.trim()));
        let inner = g.all("groupfilter");
        // What the condition is asked of has to have them in it.
        let yes = match &inner[..] {
            [all] if all.is("function", "level-members") => true,
            [some] => members(some).is_some_and(|(_, values, out)| values.contains(&Some("true".into())) != out),
            _ => false,
        };
        g.is("function", "filter") && self.of(p).ty == "yes_no" && own == Some(&self.pills[p].field) && yes
    }

    fn filtered(&mut self, f: E, g: Option<E>, s: Sid, p: P) -> Res<Value> {
        let mut o = self.here(self.pills[p].field);
        let ty = self.of(p).ty;
        let dated = self.of(p).dated();
        match (f.get("class"), g) {
            (Some("categorical"), Some(g)) if g.is("function", "end") => {
                o["top"] = self.top(s, g)?;
                if let Some(Param(title, ..)) = self.counted(g).as_deref() {
                    self.b.used.insert(title.clone());
                    o["parameters"] = json!({"count": title});
                }
            }
            (Some("categorical"), Some(g)) => {
                let (_, values, out) = match self.holds(g, s, p) {
                    true => (None, vec![Some("true".into())], false),
                    false => members(g).ok_or("it is worked out")?,
                };
                let by = self.pills[p].by;
                if !matches!(by, None | Some("exact")) && !(by == Some("day") && ty == "date") {
                    return cannot("it is about parts of a date");
                }
                let mut all = Vec::new();
                for v in values {
                    all.push(match v {
                        None => Value::Null,
                        Some(v) => match &*literal(&v, Some(ty))? {
                            Bool(b) => json!(b.to_string()),
                            v => json!(v.json()),
                        },
                    });
                }
                o[if out { "drop" } else { "keep" }] = json!(all);
            }
            (Some("quantitative"), _) => {
                let get = |k| f.one(k).map(Elem::text).filter(|t| !t.is_empty());
                let (a, b) = (get("min"), get("max"));
                if dated {
                    o["from"] = json!(a.map(F::day_of).transpose()?);
                    o["to"] = json!(b.map(F::day_of).transpose()?);
                } else {
                    if let Some(total) = self.pills[p].total {
                        o["total"] = json!(total);
                    }
                    let read = |t: &str| float(t).ok_or_else(|| format!("'{t}' is not a number"));
                    o["min"] = json!(a.map(read).transpose()?);
                    o["max"] = json!(b.map(read).transpose()?);
                }
            }
            (Some("relative-date"), _) => {
                let (a, b) = period(f)?;
                o["from"] = json!(a);
                o["to"] = json!(b);
            }
            _ => return cannot("there is nothing like it"),
        }
        Ok(o)
    }

    fn top(&self, s: Sid, g: E) -> Res<Value> {
        let worked = "it is worked out";
        let order = g.one("groupfilter").ok_or(worked)?;
        let text = order.some("expression").ok_or(worked)?;
        let count = match self.counted(g).as_deref() {
            Some(Param(.., value)) => crate::data::plain_text(value),
            _ => g.get("count").unwrap_or_default().into(),
        };
        let digits = !count.is_empty() && count.chars().all(|c| c.is_ascii_digit());
        let count: i64 = count.parse().ok().filter(|_| digits).ok_or(worked)?;
        let by = F::read(text, &mut Direct(&self.b, s))?;
        let lowest = order.is("direction", "ASC") != g.is("end", "bottom");
        let mut o = json!({"count": count, "lowest": lowest});
        let field = |n: &F::N| match &**n {
            Field(f) if self.b.fields[*f].settled() => Some(self.b.fields[*f].title.clone()),
            _ => None,
        };
        if let Call(name, args) = &*by
            && let Some(total) = simple(name)
            && let Some(title) = args.first().and_then(field)
        {
            o["by"] = json!(title);
            o["total"] = json!(total);
            return Ok(o);
        }
        let title = field(&by).ok_or("it ranks by something that is not a field")?;
        o["by"] = json!(title);
        Ok(o)
    }
}

/// The names of the first three.
fn three(names: Vec<String>) -> Vec<String> {
    names.into_iter().collect::<IndexSet<_>>().into_iter().take(3).collect()
}

fn side(w: E) -> Option<&'static str> {
    let all = w.all("table/panes/pane/style/style-rule[@element='cell']/format").into_iter();
    let all = all.filter(|f| f.is("attr", "text-align")).filter_map(|f| f.get("value"));
    all.into_iter().find(|v| matches!(*v, "left" | "center" | "right"))
}

fn unlabelled(w: E) -> bool {
    let all = w.all("table/panes/pane/style/style-rule/format");
    all.iter().any(|f| f.is("attr", "mark-labels-show") && f.is("value", "false"))
}

/// The two dates of so many periods around a fixed one.
fn period(f: E) -> Res<(String, String)> {
    let anchor = f.some("period-anchor").ok_or("it counts from today. Set 'Recent' on the filter here")?;
    let day = F::day_of(anchor)?;
    let day: NaiveDate = day.parse().map_err(|_| format!("{day} is not a day"))?;
    let unit = f.some("period-type-v2").or(f.get("period-type")).unwrap_or("None");
    let count = |k| f.num(k).filter(|c| c.abs() < 1e5).ok_or("it does not say how many periods");
    let (first, last) = (count("first-period")? as i64, count("last-period")? as i64);
    let odd = || "it goes too far".to_string();
    let (a, b) = if let "day" | "week" = unit {
        let size = if unit == "week" { 7 } else { 1 };
        let back = if unit == "week" { i64::from(day.weekday().num_days_from_sunday()) } else { 0 };
        let at = |days| day.checked_add_signed(Duration::days(days - back)).ok_or_else(odd);
        (at(size * first)?, at(size * (last + 1) - 1)?)
    } else {
        let size = match unit {
            "month" => 1,
            "quarter" => 3,
            "year" => 12,
            _ => return cannot(format!("it counts in {unit}")),
        };
        let month = i64::from(day.year()) * 12 + i64::from(day.month0()) / size * size;
        let at = |k: i64| {
            let month = month + k * size;
            let year = i32::try_from(month.div_euclid(12)).ok();
            let day = year.and_then(|y| NaiveDate::from_ymd_opt(y, month.rem_euclid(12) as u32 + 1, 1));
            day.ok_or_else(odd)
        };
        (at(first)?, at(last + 1)? - Duration::days(1))
    };
    Ok((a.to_string(), b.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periods_begin_and_end_where_they_should() {
        let of = |unit: &str, first: i32, last: i32| {
            let text = format!(
                "<f period-anchor='#2026-08-19#' period-type='{unit}' first-period='{first}' last-period='{last}'/>"
            );
            period(crate::xml::parse(&text).unwrap()).unwrap()
        };
        let days = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(of("month", -1, 0), days("2026-07-01", "2026-08-31"));
        assert_eq!(of("quarter", 0, 0), days("2026-07-01", "2026-09-30"));
        assert_eq!(of("year", -1, -1), days("2025-01-01", "2025-12-31"));
        assert_eq!(of("week", 0, 0), days("2026-08-16", "2026-08-22"));
        assert_eq!(of("day", -6, 0), days("2026-08-13", "2026-08-19"));
    }

    #[test]
    fn what_is_done_with_a_field_is_not_its_name() {
        assert_eq!(stem("sum:Price: net:qk"), "[Price: net]");
        assert_eq!(first_ref("[a].[b]] c]").unwrap().inner, "b]] c");
    }
}
