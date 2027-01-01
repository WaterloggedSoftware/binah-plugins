//! Colours, fonts and how numbers are written.

use crate::data::{Book, Fid};
use crate::re;
use crate::sheets::{P, Sheets, first_ref};
use crate::xml::{E, float};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

const WHITE: &str = "#ffffff";
const NIGHT: &str = "#1e1e1e";

/// As #rrggbb. None for what cannot be seen through or is not one.
pub fn colour(text: Option<&str>) -> Option<String> {
    let text = text?.to_lowercase();
    let m = re!(r"^(#[0-9a-f]{6})([0-9a-f]{2})?$").captures(&text)?;
    let seen = m.get(2).is_none_or(|m| m.as_str() == "ff");
    seen.then(|| m[1].to_string())
}

fn light(c: &str) -> f64 {
    let part = |i: usize| {
        let v = f64::from(u8::from_str_radix(&c[i..i + 2], 16).unwrap_or(0)) / 255.0;
        if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * part(1) + 0.7152 * part(3) + 0.0722 * part(5)
}

/// Whether text can be read on a background, or with none on those of both
/// themes.
pub fn readable(c: Option<&str>, on: Option<&str>) -> bool {
    let Some(c) = c else { return false };
    let apart = |b: &str| {
        let (a, b) = (light(c), light(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 2.2
    };
    match on {
        Some(on) => apart(on),
        None => apart(WHITE) && apart(NIGHT),
    }
}

fn if_readable(c: Option<String>, on: Option<&str>) -> Option<String> {
    c.filter(|c| readable(Some(c), on))
}

/// Those that come with the original are on no computer without it.
pub fn font(name: Option<&str>) -> Option<String> {
    name.filter(|n| !n.is_empty() && !n.starts_with("Tableau")).map(Into::into)
}

type Rules = HashMap<(&'static str, &'static str), &'static str>;

/// The settings for all of something, by what they are for.
pub fn rules(element: E, path: &str) -> Rules {
    let mut out = HashMap::new();
    for r in element.all(path) {
        for f in r.all("format") {
            if f.some("field").is_none() && f.some("scope").is_none() {
                let key = (r.get("element").unwrap_or_default(), f.get("attr").unwrap_or_default());
                out.insert(key, f.get("value").unwrap_or_default());
            }
        }
    }
    out
}

pub const OF_SHEET: &str = "table/style/style-rule";
pub const OF_ALL: &str = "style/style-rule";

fn say(r: &Rules, element: &'static str, attr: &'static str) -> Option<&'static str> {
    r.get(&(element, attr)).copied()
}

pub fn made(parts: &[(&str, Option<String>)]) -> Map<String, Value> {
    let there = parts.iter().filter_map(|(k, v)| Some((k.to_string(), json!(v.as_ref()?))));
    there.collect()
}

pub fn background(w: E) -> Option<String> {
    colour(say(&rules(w, OF_SHEET), "table", "background-color"))
}

pub fn of_sheet(w: E, coloured: bool) -> Map<String, Value> {
    let r = rules(w, OF_SHEET);
    let back = colour(say(&r, "table", "background-color"));
    let text = if_readable(colour(say(&r, "worksheet", "color")), back.as_deref());
    let pane = w.one("table/panes/pane").filter(|_| !coloured);
    let marks = pane.and_then(mark_colour);
    made(&[
        ("font", font(say(&r, "worksheet", "font-family"))),
        ("marks", if_readable(marks, back.as_deref())),
        ("background", back),
        ("text", text),
    ])
}

fn mark_colour(pane: E) -> Option<String> {
    let on = rules(pane, OF_ALL);
    let seen = say(&on, "mark", "mark-transparency") != Some("0");
    colour(say(&on, "mark", "mark-color")).filter(|_| seen)
}

/// The one colour of its marks, if it says one that can be seen.
pub fn of_marks(pane: E) -> Option<String> {
    if_readable(mark_colour(pane), None)
}

/// Whether anything is to be written on its marks, if it says so.
pub fn labelled(pane: E) -> Option<bool> {
    say(&rules(pane, OF_ALL), "mark", "mark-labels-show").map(|v| v == "true")
}

/// Whether its marks are there only for the room or the labels they make.
pub fn unseen(pane: E) -> bool {
    say(&rules(pane, OF_ALL), "mark", "mark-transparency") == Some("0")
}

/// The same however pale it is, for what others lie on.
pub fn as_said(pane: E) -> Option<String> {
    mark_colour(pane)
}

/// The colours of numbers that are told apart by them, by what each is called
/// on an axis.
pub fn of_measures(w: E, xml: E) -> HashMap<String, String> {
    let names = |e: E, k| e.get(k).is_some_and(|c| c.ends_with("[:Measure Names]"));
    let mut out = HashMap::new();
    if !w.all("table/panes/pane/encodings/color").into_iter().any(|e| names(e, "column")) {
        return out;
    }
    let mut all = xml.all("datasources/datasource/style/style-rule/encoding");
    all.extend(w.all("table/style/style-rule/encoding"));
    for e in all.into_iter().filter(|e| e.is("attr", "color") && names(e, "field")) {
        for m in e.all("map") {
            if let Some(c) = if_readable(colour(m.get("to")), None) {
                let of = m.all("bucket").into_iter().filter_map(|b| of_values(b.text()));
                out.extend(of.map(|b| (b, c.clone())));
            }
        }
    }
    out
}

/// The style, colour and name of a line that is worked out.
pub fn drawn(w: E, e: E) -> Map<String, Value> {
    let rules = w.all("table/style/style-rule[@element='refline']/format");
    let own = rules.into_iter().filter(|x| x.get("id") == e.get("id"));
    let said: HashMap<_, _> = own.map(|x| (x.get("attr").unwrap_or_default(), x.get("value"))).collect();
    let get = |k| said.get(k).copied().flatten();
    let mut out = Map::new();
    if let Some(style @ ("solid" | "dashed" | "dotted")) = get("line-pattern-only") {
        out.insert("style".into(), json!(style));
    }
    if let Some(c) = colour(get("stroke-color")) {
        out.insert("color".into(), json!(c));
    }
    if e.is("label-type", "none") {
        out.insert("named".into(), json!(false));
    }
    out
}

pub fn whole(z: E, k: &str) -> i64 {
    z.num(k).unwrap_or(0.0) as i64
}

/// Thin rows of empty boxes, each of a colour, along the edges of a page.
pub fn strips(zones: E) -> Option<Value> {
    let mut colours: Option<Vec<String>> = None;
    let mut out = Map::new();
    for z in zones.iter("zone") {
        let mut kids = z.all("zone");
        let (y, h) = (whole(z, "y"), whole(z, "h"));
        if kids.len() < 2 || h > 3000 || whole(z, "w") < 95000 {
            continue;
        }
        kids.sort_by_key(|k| whole(k, "x"));
        let empty = kids.iter().all(|k| k.is("type-v2", "empty"));
        let paints = kids.iter().map(|k| of_zone(k)).collect::<Option<Vec<_>>>();
        let Some(paints) = paints.filter(|_| empty) else {
            continue;
        };
        let edge = match () {
            _ if y < 1000 => "top",
            _ if y + h > 99000 => "bottom",
            _ => continue,
        };
        if colours.as_ref().is_none_or(|c| *c == paints) {
            out.insert("colors".into(), json!(paints));
            out.insert(edge.into(), json!(true));
            colours = Some(paints);
        }
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

pub fn of_book(xml: E) -> Map<String, Value> {
    let r = rules(xml, OF_ALL);
    let text = if_readable(colour(say(&r, "all", "color")), None);
    made(&[("font", font(say(&r, "all", "font-family"))), ("text", text)])
}

/// How a page looks, and its background.
pub fn of_page(d: E) -> (Map<String, Value>, String) {
    let r = rules(d, OF_ALL);
    // Pages are white there unless they are something else.
    let back = colour(say(&r, "table", "background-color")).unwrap_or_else(|| WHITE.into());
    let text = if_readable(colour(say(&r, "dash-text", "color")), Some(&back));
    (made(&[("background", Some(back.clone())), ("text", text)]), back)
}

pub fn titles_bold(xml: E) -> bool {
    say(&rules(xml, OF_ALL), "title", "font-weight") == Some("bold")
}

/// The look of a sheet that is only a button.
pub fn of_button(w: E) -> Option<Map<String, Value>> {
    let r = rules(w, OF_SHEET);
    let back = colour(say(&r, "header", "background-color"))?;
    let text = if_readable(colour(say(&r, "worksheet", "color")), Some(&back));
    Some(made(&[("background", Some(back)), ("text", text)]))
}

fn zone_says(z: E, attr: &str) -> Option<&'static str> {
    let mut all = z.all("zone-style/format").into_iter();
    all.find(|f| f.is("attr", attr)).and_then(|f| f.get("value"))
}

pub fn of_zone(z: E) -> Option<String> {
    colour(zone_says(z, "background-color"))
}

pub fn edge(z: E) -> Option<&'static str> {
    zone_says(z, "border-style")
}

/// How a day is written, from the way it is said there.
fn day(text: &str) -> Option<&'static str> {
    Some(match &*text.trim_start_matches('*').trim().to_lowercase() {
        "l" | "dddd, mmmm d, yyyy" => "weekday",
        "mmmm d, yyyy" | "mmmm dd, yyyy" => "long",
        "d mmmm yyyy" | "dd mmmm yyyy" => "day_first",
        "mmm d, yyyy" | "mmm dd, yyyy" => "short",
        "mmm d" | "mmm dd" => "month_day",
        "d mmm" | "dd mmm" => "day_month",
        "mmm 'yy" | "mmm yy" => "short_year",
        "mm/dd/yyyy" | "m/d/yyyy" => "slashes",
        "dd/mm/yyyy" | "d/m/yyyy" => "slashes_day_first",
        "yyyy-mm-dd" => "plain",
        "d mmm yyyy" | "dd mmm yyyy" => "short_day_first",
        "dd.mm.yyyy" | "d.m.yyyy" => "dots",
        "dd-mmm-yyyy" | "d-mmm-yyyy" | "mmm-yyyy" => "dashes",
        "dd-mmm-yy" | "d-mmm-yy" | "mmm-yy" => "short_dashes",
        _ => return None,
    })
}

/// How numbers are written, from the first part of a pattern such as
/// c"$"#,##0.00;-"$"#,##0.00. None if it is not for numbers, or says nothing.
fn number(text: Option<&str>) -> Option<Value> {
    let text = text?;
    let pattern = text.strip_prefix(['*', 'c', 'n', 'p'])?;
    let mut parts = pattern.split(';');
    let first = parts.next().unwrap_or_default();
    let second = parts.next();
    let m = re!(r##"(?s)^((?:"[^"]*"|[^#0"])*)([#0,]*0)(,*)(?:\.(0+))?(,*)((?:"[^"]*"|[^#0"])*)$"##).captures(first)?;
    let plain = |i| m.get(i).map_or("", |m| m.as_str()).replace(['"', '\\'], "");
    let (before, mut after) = (plain(1), plain(6));
    let mut out = Map::new();
    out.insert("decimals".into(), json!(m.get(4).map_or(0, |m| m.len())));
    if after.contains('%') {
        out.insert("percent".into(), json!(true));
        after = after.replace('%', "");
    }
    if !m[2].contains(',') {
        out.insert("ungrouped".into(), json!(true));
    }
    // Before the decimals or after them.
    let units = match m[3].len() + m[5].len() {
        0 => None,
        1 => Some(("thousands", "K")),
        2 => Some(("millions", "M")),
        3 => Some(("billions", "B")),
        _ => return None,
    };
    if let Some((name, sign)) = units {
        out.insert("units".into(), json!(name));
        after = after.strip_prefix(sign).map(Into::into).unwrap_or(after);
    }
    if before.chars().count() > 16 || after.chars().count() > 16 {
        return None;
    }
    if text.contains(";(") {
        out.insert("brackets".into(), json!(true));
    } else if second.is_some_and(|s| s.contains(['0', '#']) && !s.contains('-')) {
        out.insert("no_minus".into(), json!(true));
    }
    if !before.is_empty() {
        out.insert("before".into(), json!(before));
    }
    if !after.is_empty() {
        out.insert("after".into(), json!(after));
    }
    Some(Value::Object(out))
}

/// A value in a list of colours, as the application writes it.
fn of_values(text: &str) -> Option<String> {
    if text.len() > 1 && text.starts_with('"') && text.ends_with('"') {
        return Some(text[1..text.len() - 1].replace("\\\"", "\""));
    }
    (text != "%null%").then(|| text.into())
}

/// The colours and number formats of fields, from wherever they are said.
#[derive(Default)]
pub struct Fields {
    pub names: HashMap<Fid, Map<String, Value>>,
    pub shades: HashMap<Fid, Map<String, Value>>,
    numbers: HashMap<Fid, Value>,
    /// Whether the way that some dates were written is lost.
    pub dates: Vec<String>,
    /// How dates are written, by sheet, and those of whole fields.
    pub days: HashMap<(String, Fid), &'static str>,
    pub day_of: HashMap<Fid, &'static str>,
    called: HashMap<Fid, Map<String, Value>>,
    folders: HashMap<Fid, String>,
}

/// The field that something is about.
fn field(b: &Book, text: Option<&str>) -> Option<Fid> {
    let m = re!(r"\[((?:[^\]]|\]\])*)\]\.\[((?:[^\]]|\]\])*)\]").captures(text?)?;
    let s = &b.sources[*b.named.get(&m[1])?];
    let f = match s.fields.get(&format!("[{}]", &m[2])) {
        Some(f) => *f,
        // Its total by number is not its values.
        None => s.taken_apart(&m[2]).filter(|(_, how, ..)| how != "io")?.2,
    };
    Some(b.plain(f))
}

impl Fields {
    pub fn new(b: &Book) -> Self {
        let mut out = Fields::default();
        for ds in b.xml.all("datasources/datasource") {
            let of = |name: Option<&str>| {
                let source = ds.get("name").unwrap_or_default();
                field(b, Some(&format!("[{source}].{}", name.unwrap_or_default())))
            };
            for d in ds.iter("folder") {
                for f in d.all("folder-item").into_iter().filter_map(|i| of(i.get("name"))) {
                    out.folders.insert(f, d.get("name").unwrap_or_default().into());
                }
            }
            for e in ds.iter("encoding") {
                if !e.is("attr", "color") || !e.is("type", "palette") {
                    continue;
                }
                let Some(f) = of(e.get("field")) else { continue };
                let mut names = Map::new();
                for m in e.all("map") {
                    for name in m.all("bucket").into_iter().filter_map(|b| of_values(b.text())) {
                        match colour(m.get("to")) {
                            Some(c) => names.insert(name, json!(c)),
                            None => names.remove(&name),
                        };
                    }
                }
                if !names.is_empty() {
                    out.names.insert(f, names);
                }
            }
            for c in ds.iter("column") {
                if let (Some(f), Some(n)) = (of(c.get("name")), number(c.get("default-format"))) {
                    out.numbers.insert(f, n);
                }
            }
            if !ds.all("aliases").iter().any(|a| a.is("enabled", "yes")) {
                continue;
            }
            for c in ds.all("column") {
                let mut names = Map::new();
                for a in c.all("aliases/alias") {
                    let key = of_values(a.get("key").unwrap_or_default()).filter(|k| !k.is_empty());
                    let key = key.unwrap_or_else(|| "(blank)".into());
                    match a.some("value") {
                        Some(v) => names.insert(key, json!(v)),
                        None => names.remove(&key),
                    };
                }
                if let Some(f) = of(c.get("name")).filter(|f| !b.fields[*f].dated())
                    && !names.is_empty()
                {
                    out.called.insert(f, names);
                }
            }
        }
        for e in b.xml.all("worksheets/worksheet/table/style/style-rule/encoding") {
            let runs = e.iter("color").into_iter().map(|c| colour(Some(c.text()))).collect::<Option<Vec<_>>>();
            let (true, Some(runs)) = (e.is("attr", "color"), runs.filter(|r| r.len() > 1)) else {
                continue;
            };
            if let Some(f) = field(b, e.get("field")) {
                out.shades.entry(f).or_insert_with(|| {
                    let middle = (runs.len() > 2).then(|| runs[runs.len() / 2].clone());
                    let (least, most) = (runs.first().cloned(), runs.last().cloned());
                    made(&[("least", least), ("most", most), ("middle", middle)])
                });
            }
        }
        // The way it is written most, for all of its sheets.
        let mut said: IndexMap<Fid, Vec<(Value, usize)>> = IndexMap::new();
        for w in b.xml.all("worksheets/worksheet") {
            for ((f, _), n) in out.on(b, w) {
                let seen = said.entry(f).or_default();
                match seen.iter_mut().find(|(v, _)| *v == n) {
                    Some((_, count)) => *count += 1,
                    None => seen.push((n, 1)),
                }
            }
        }
        for (f, seen) in said {
            let most = seen.into_iter().rev().max_by_key(|(_, count)| *count);
            if let Some((n, _)) = most {
                out.numbers.entry(f).or_insert(n);
            }
        }
        out
    }

    /// What a sheet says itself, the cells before the axes. With each field is
    /// whether that is of what was worked out from its totals: a share of them
    /// is not written like the total that stands beside it.
    pub fn on(&mut self, b: &Book, w: E) -> Vec<((Fid, bool), Value)> {
        let name = w.get("name").unwrap_or_default();
        let mut found: IndexMap<(Fid, bool), Value> = IndexMap::new();
        for kind in ["cell", "label"] {
            for x in w.all(&format!("table/style/style-rule[@element='{kind}']/format")) {
                let Some(f) = field(b, x.get("field")).filter(|_| x.is("attr", "text-format")) else {
                    continue;
                };
                let dated = b.fields[f].dated();
                if let Some(n) = number(x.get("value")).filter(|_| !dated) {
                    let of = first_ref(x.get("field").unwrap_or_default());
                    let worked = of.is_some_and(|r| re!(r"^(pcto|pcdf|diff|cum|rank|win)[^:]*:").is_match(&r.inner));
                    found.entry((f, worked)).or_insert(n);
                } else if let Some(style) = x.some("value").filter(|_| dated) {
                    match day(style) {
                        Some(style) => drop(self.days.entry((name.into(), f)).or_insert(style)),
                        None if self.dates.iter().any(|n| n == name) => {}
                        None => self.dates.push(name.into()),
                    }
                }
            }
        }
        found.into_iter().collect()
    }

    pub fn add(&self, b: &Book, f: Fid, out: &mut Map<String, Value>) {
        let mut put = |key: &str, value: Option<Value>| {
            if let Some(value) = value {
                out.insert(key.into(), value);
            }
        };
        put("number", self.numbers.get(&f).filter(|_| b.fields[f].numeric()).cloned());
        put("date_style", self.day_of.get(&f).map(|d| json!(d)));
        let of = |all: &HashMap<Fid, Map<_, _>>| all.get(&f).cloned().map(Value::Object);
        let colours = [("names", of(&self.names)), ("shades", of(&self.shades))];
        let colours: Map<_, _> = colours.into_iter().filter_map(|(k, v)| Some((k.to_string(), v?))).collect();
        put("colors", (!colours.is_empty()).then_some(Value::Object(colours)));
        put("names", of(&self.called));
        put("folder", self.folders.get(&f).map(|n| json!(n)));
    }
}

impl Sheets {
    /// Have the fields of a sheet written its way where that is not the usual.
    pub fn written_here(&mut self, w: E, pills: &[P]) {
        let name = w.get("name").unwrap_or_default().to_string();
        let own: HashMap<(Fid, bool), Value> = self.fields.on(&self.b, w).into_iter().collect();
        let undrawn = self.undrawn(w, &name);
        for &p in pills {
            let f = self.pills[p].field;
            let worked = own.get(&(f, true)).filter(|_| self.pills[p].work.is_some());
            if let Some(n) = worked.or(own.get(&(f, false))).filter(|n| self.fields.numbers.get(&f) != Some(*n)) {
                self.pills[p].number = Some(n.clone());
            }
            self.pills[p].day = self.fields.days.get(&(name.clone(), f)).copied();
            self.pills[p].hidden = undrawn.contains(&f);
        }
    }

    /// Fields whose heading or axis is not drawn. The second axis of two that
    /// lie over each other is of no concern.
    fn undrawn(&mut self, w: E, name: &str) -> HashSet<Fid> {
        let mut out = HashSet::new();
        for r in w.all(OF_SHEET) {
            if !matches!(r.get("element"), Some("axis" | "label")) {
                continue;
            }
            for x in r.all("format") {
                if x.is("attr", "display") && x.is("value", "false") && first_class(x) {
                    let p = self.find(x.get("field").unwrap_or_default(), name);
                    out.extend(p.map(|p| self.pills[p].field));
                }
            }
        }
        out
    }

    /// Whether something in the style of a sheet is about a field.
    fn is_about(&mut self, x: E, name: &str, p: P) -> bool {
        let there = self.find(x.get("field").unwrap_or_default(), name);
        there.is_some_and(|q| self.pills[q].field == self.pills[p].field)
    }

    /// Where the axis of a field begins and ends. None if as far as the numbers
    /// go.
    pub fn axis(&mut self, w: E, name: &str, p: P, on_rows: bool, bars: bool) -> Option<Value> {
        let place = if on_rows { "rows" } else { "cols" };
        let mut out = json!({"zero": true}).as_object().cloned()?;
        for x in w.all("table/style/style-rule/encoding") {
            let here = x.get("scope").unwrap_or(place) == place;
            if !x.is("attr", "space") || !first_class(x) || !here || !self.is_about(x, name, p) {
                continue;
            }
            if x.is("include-zero", "false") {
                out.remove("zero");
            }
            if let Some("fixed" | "fixedmin" | "fixedmax") = x.get("range-type") {
                for (end, to) in [("min", "from"), ("max", "to")] {
                    if let Some(at) = x.num(end) {
                        out.insert(to.into(), json!(at));
                    }
                }
            }
        }
        // Bars begin at zero anyway, and there is none on a log scale.
        if bars || self.pills[p].log || out.contains_key("from") {
            out.remove("zero");
        }
        (!out.is_empty()).then_some(Value::Object(out))
    }

    /// What is written at its axis or above its names, if not the usual.
    pub fn heading(&mut self, w: E, name: &str, p: P, total: Option<&str>, on_rows: bool) -> Option<String> {
        let place = if on_rows { "rows" } else { "cols" };
        let axis = self.adds(p) || self.pills[p].green;
        for r in w.all(OF_SHEET) {
            for x in r.all("format") {
                if x.get("scope").unwrap_or(place) != place {
                    continue;
                }
                if !axis && x.is("attr", "display-field-labels") && x.is("value", "false") {
                    return Some(String::new());
                }
                let titled = axis && x.is("attr", "title") && r.is("element", "axis") && first_class(x);
                if titled && self.is_about(x, name, p) {
                    return Some(x.get("value").unwrap_or_default().into());
                }
            }
        }
        // There a total is only called one if it is not a sum.
        let pill = &self.pills[p];
        if !axis || pill.by.is_some() || pill.work.is_some() || pill.total.is_none() {
            return None;
        }
        let title = &self.b.fields[pill.field].title;
        Some(match total {
            Some("average") => format!("Avg. {title}"),
            Some("min") => format!("Min. {title}"),
            Some("max") => format!("Max. {title}"),
            Some("count") => format!("Count of {title}"),
            Some("distinct") => format!("Distinct count of {title}"),
            _ => title.clone(),
        })
    }
}

/// Whether it is about the first of two axes that lie over each other.
fn first_class(x: E) -> bool {
    x.get("class").unwrap_or("0") == "0"
}

/// A number that someone wrote, if it is one.
pub fn number_of(text: Option<&str>) -> Option<f64> {
    text.and_then(float)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_of_numbers_are_understood() {
        let of = |t: &str| number(Some(t));
        let dollars = json!({"decimals": 2, "before": "$"});
        assert_eq!(of("c\"$\"#,##0.00;-\"$\"#,##0.00"), Some(dollars));
        let short = json!({"decimals": 1, "units": "thousands"});
        assert_eq!(of("n#,##0.0,K;-#,##0.0,K"), Some(short));
        let millions = json!({"decimals": 1, "units": "millions"});
        assert_eq!(of("n#,##0,,.0M;-#,##0,,.0M"), Some(millions));
        assert_eq!(of("p0%"), Some(json!({"decimals": 0, "percent": true, "ungrouped": true})));
        assert_eq!(of("n#,##0;(#,##0)"), Some(json!({"decimals": 0, "brackets": true})));
        assert_eq!(of("*yyyy"), None);
        assert_eq!(of("S"), None);
    }

    #[test]
    fn colours_that_cannot_be_read_are_told() {
        assert_eq!(colour(Some("#FFAA00ff")).as_deref(), Some("#ffaa00"));
        assert_eq!(colour(Some("#ffaa0080")), None);
        assert!(readable(Some("#4e79a7"), None));
        assert!(!readable(Some("#ffffff"), None));
        assert!(readable(Some("#ffffff"), Some("#000000")));
    }
}
