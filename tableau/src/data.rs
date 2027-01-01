//! The data of a workbook: its tables, fields and formulas.

use crate::formula::{self as F, N, Names, Node, Node::*, Nothing, Res, bin, call, cannot, n};
use crate::hyper::Hyper;
use crate::missed::listed;
use crate::re;
use crate::xml::{E, Elem, float};
use base64::Engine;
use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub type Fid = usize;
pub type Tid = usize;
pub type Sid = usize;

const MOST: u64 = 1024 * 1024 * 1024;
const PICTURE: u64 = 8 << 20;

fn local_type(name: Option<&str>) -> &'static str {
    match name {
        Some("integer") => "integer",
        Some("real") => "number",
        Some("boolean") => "yes_no",
        Some("date") => "date",
        Some("datetime") => "date_time",
        _ => "text",
    }
}

/// How exact a kind of place is, from countries on.
fn place_of(role: &str) -> Option<u8> {
    Some(match role {
        "[Country].[ISO3166_2]" | "[Country].[Name]" => 1,
        "[State].[Name]" => 2,
        "[County].[Name]" => 3,
        "[City].[Name]" => 4,
        "[ZipCode].[Name]" => 5,
        _ => return None,
    })
}

pub fn simple(name: &str) -> Option<&'static str> {
    Some(match name {
        "SUM" => "sum",
        "AVG" => "average",
        "MIN" => "min",
        "MAX" => "max",
        "COUNT" => "count",
        "COUNTD" => "distinct",
        _ => return None,
    })
}

/// Newer versions write some twice, for older ones to pass over one.
fn is_relation(e: &Elem) -> bool {
    e.tag == "relation" || e.tag.ends_with("true...relation")
}

/// What was joined before it was put into an extract, with the object it is.
fn joined(ds: E) -> Vec<(Option<&'static str>, E)> {
    let join = |e: E| e.kids.iter().find(|r| is_relation(r) && r.is("type", "join"));
    let objects = ds.iter("object");
    if objects.is_empty() {
        return ds.one("extract/connection").and_then(join).map(|r| (None, r)).into_iter().collect();
    }
    let of = |o: &E| {
        let within = o.all("properties").into_iter().find(|p| p.is("context", "extract"))?;
        Some((o.some("id"), join(within)?))
    };
    objects.iter().filter_map(of).collect()
}

/// The tables in a join, the first one first.
fn leaves(rel: E) -> Vec<E> {
    if !rel.is("type", "join") {
        return vec![rel];
    }
    rel.kids.iter().filter(|r| is_relation(r)).flat_map(leaves).collect()
}

/// What a table is called in a join, and in the file.
fn named(rel: E) -> (String, String) {
    let table = rel.get("table").unwrap_or_default();
    let table = table.rsplit_once("].[").map(|(_, t)| format!("[{t}"));
    let name = rel.get("name").unwrap_or_default();
    (name.into(), table.map(|t| bare(&t)).unwrap_or_else(|| bare(rel.get("table").unwrap_or_default())))
}

fn titled(name: &str) -> String {
    let title = without(re!(r"\.(csv|xlsx?|txt)$"), name).replace('.', " ");
    let title = title.trim();
    if title.is_empty() { "Data".into() } else { title.into() }
}

fn together(op: &'static str, tests: Vec<N>) -> N {
    let all = tests.into_iter().reduce(|a, b| bin(op, a, b));
    all.unwrap_or_else(|| n(Bool(false)))
}

/// What became of a field.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Nothing,
    Working,
    Column,
    Formula,
}

/// The group or set that a field is, as the application keeps them.
#[derive(Clone)]
pub struct Made {
    pub kind: &'static str,
    pub of: Fid,
    pub more: Map<String, Value>,
    pub by: Option<Fid>,
}

pub struct Field {
    pub local: String,
    pub title: String,
    pub ty: &'static str,
    pub role: Option<String>,
    pub table: Option<Tid>,
    pub column: Option<String>,
    /// None for a column of the source.
    pub ast: Option<N>,
    pub hidden: bool,
    pub state: State,
    pub why: Option<String>,
    pub text: Option<String>,
    formula: Option<String>,
    parsed: bool,
    pub set: Option<E>,
    bins: Option<E>,
    /// Which kind of place it is, by name.
    pub geo: Option<u8>,
    pub made: Option<Made>,
    /// The fields that it puts beside each other.
    parts: Option<Vec<Fid>>,
    /// What a set is a set of.
    pub level: Option<Fid>,
}

impl Field {
    fn new(local: &str, title: &str, ty: &'static str, ast: Option<N>) -> Self {
        Field {
            local: local.into(),
            title: title.into(),
            ty,
            role: None,
            table: None,
            column: None,
            hidden: false,
            state: if ast.is_none() { State::Column } else { State::Nothing },
            why: None,
            text: None,
            formula: None,
            parsed: ast.is_none(),
            ast,
            set: None,
            bins: None,
            geo: None,
            made: None,
            parts: None,
            level: None,
        }
    }

    /// One that is said about in the workbook, or not.
    fn column(name: String, about: Option<&E>, ty: &'static str, table: Tid, raw: &str) -> Self {
        let get = |k| about.and_then(|a| a.some(k));
        Field {
            role: get("role").map(Into::into),
            table: Some(table),
            column: Some(raw.into()),
            hidden: get("hidden") == Some("true"),
            ..Field::new(&name, get("caption").unwrap_or(&bare(&name)), ty, None)
        }
    }

    pub fn settled(&self) -> bool {
        self.state != State::Nothing
    }

    pub fn dated(&self) -> bool {
        matches!(self.ty, "date" | "date_time")
    }

    pub fn numeric(&self) -> bool {
        matches!(self.ty, "integer" | "number")
    }
}

#[derive(Default)]
pub struct Table {
    pub id: String,
    /// What it is called in SQL.
    pub key: String,
    pub title: String,
    pub fields: Vec<Fid>,
    /// Columns worked out here, with what they come from.
    pub made: Vec<(Fid, N)>,
    pub formulas: Vec<Fid>,
    /// A file that it is read from, those with more rows, and its table there.
    pub file: Option<String>,
    pub more: Vec<(String, Option<String>)>,
    pub name: Option<String>,
}

#[derive(Clone)]
pub struct Link {
    pub a: Tid,
    pub b: Tid,
    pub keys: Vec<(Fid, Fid)>,
    /// Whether there is one of the second for each of the first.
    pub one: bool,
}

#[derive(Default)]
pub struct Source {
    pub name: String,
    pub title: String,
    pub tables: Vec<Tid>,
    pub fields: IndexMap<String, Fid>,
    pub sets: IndexMap<String, E>,
    pub links: Vec<Link>,
    /// Read from files of its own rather than from what is in the workbook.
    pub live: bool,
    pub file: Option<String>,
    /// How tables go together where that is not the usual way.
    pub kinds: HashMap<(Tid, Tid), String>,
    pub levels: Vec<(String, Vec<Fid>)>,
    /// Tables that were joined into another, which relations go by.
    within: HashMap<Tid, Tid>,
}

impl Source {
    /// What a sheet does with a field: what is worked out from its totals, how
    /// it is totalled, the field, and its kind. Names can have colons in them.
    pub fn taken_apart(&self, inner: &str) -> Option<(Vec<String>, String, Fid, String)> {
        let m = re!(r"^(.+):(\w\w)(?::\d+)?$").captures(inner)?;
        let parts: Vec<&str> = m[1].split(':').collect();
        for i in 1..parts.len() {
            if let Some(&f) = self.fields.get(&format!("[{}]", parts[i..].join(":")))
                && parts[..i].iter().all(|p| re!(r"^\w+$").is_match(p))
            {
                let before = parts[..i - 1].iter().map(|p| p.to_string()).collect();
                return Some((before, parts[i - 1].into(), f, m[2].into()));
            }
        }
        None
    }
}

pub fn bare(name: &str) -> String {
    match name.strip_prefix('[') {
        Some(rest) => rest.strip_suffix(']').unwrap_or(rest).replace("]]", "]"),
        None => name.into(),
    }
}

pub fn unique(name: &str, taken: &mut HashSet<String>) -> String {
    let mut out = name.to_string();
    let mut count = 2;
    while !taken.insert(out.to_lowercase()) {
        out = format!("{name} ({count})");
        count += 1;
    }
    out
}

fn without(ending: &regex::Regex, text: &str) -> String {
    ending.replace(text, "").into_owned()
}

struct Zip {
    archive: zip::ZipArchive<File>,
    /// Name and size of every file in it.
    names: Vec<(String, u64)>,
}

impl Zip {
    fn open(path: &Path) -> Option<Zip> {
        let mut archive = zip::ZipArchive::new(File::open(path).ok()?).ok()?;
        let mut names = Vec::new();
        for i in 0..archive.len() {
            let file = archive.by_index_raw(i).ok()?;
            let name = file.name().ok()?.into_owned();
            names.push((name, file.size()));
        }
        Some(Zip { archive, names })
    }

    fn has(&self, name: &str) -> bool {
        self.names.iter().any(|(n, _)| n == name)
    }

    /// A file that is not larger than it says.
    fn read(&mut self, at: usize, most: u64) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        let file = self.archive.by_index(at).ok()?;
        file.take(most).read_to_end(&mut out).ok()?;
        Some(out)
    }
}

pub type Pictures = IndexMap<String, String>;

pub struct Book {
    pub path: PathBuf,
    pub xml: E,
    zip: Option<Zip>,
    hyper: Hyper,
    notes: IndexMap<String, Affects>,
    grouped: HashMap<String, IndexSet<String>>,
    pub params: HashMap<String, N>,
    /// The fields that the choices of some settings are from, by their titles.
    pub lists: HashMap<String, String>,
    pub settings: IndexMap<String, Value>,
    /// Settings that something other than a formula goes by.
    pub used: HashSet<String>,
    pub fields: Vec<Field>,
    pub tables: Vec<Table>,
    pub sources: Vec<Source>,
    /// Those that could be brought over, in order.
    pub named: IndexMap<String, Sid>,
    titles: HashSet<String>,
    pub images: Pictures,
    matched: Option<HashMap<Fid, Pictures>>,
    /// What was asked of the data reader before. Each question takes a while.
    worth: HashMap<String, N>,
    /// Fields in formulas, until all titles are settled: what, and from where.
    pub refs: Vec<(Fid, Option<Tid>)>,
    /// Clicks that change nothing on their own page.
    pub only_far: HashSet<(String, String)>,
}

pub fn full(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.into())
}

impl Book {
    /// With `data_only` nothing is looked at but the data, once it is known
    /// how to read that.
    pub fn open(path: &Path, data_only: bool) -> Res<Book> {
        if !path.is_file() {
            let path = path.display();
            return cannot(format!("There is no file {path}. Check that it was not moved or renamed."));
        }
        let damaged = || "This is not a Tableau workbook, or it is damaged.".to_string();
        let mut zip = Zip::open(path);
        let xml = if data_only {
            Box::leak(Box::default())
        } else {
            let text = match &mut zip {
                Some(zip) => {
                    let at = zip.names.iter().position(|(n, _)| n.to_lowercase().ends_with(".twb"));
                    let at = at.ok_or("There is no workbook in this file.")?;
                    if zip.names[at].1 > MOST {
                        return cannot("The workbook in this file is too big.");
                    }
                    zip.read(at, MOST).ok_or_else(damaged)?
                }
                None => std::fs::read(path).map_err(|e| format!("{} could not be read: {e}", path.display()))?,
            };
            let text = String::from_utf8(text).map_err(|_| damaged())?;
            // Entities could make a small file a huge one.
            if text.contains("<!DOCTYPE") || text.contains("<!ENTITY") {
                return cannot("This workbook is written in a way that is not safe to read.");
            }
            crate::xml::parse(text.trim_start_matches('\u{feff}'))?
        };
        let mut book = Book {
            path: path.into(),
            xml,
            zip,
            hyper: Hyper::default(),
            notes: Default::default(),
            grouped: Default::default(),
            params: Default::default(),
            lists: Default::default(),
            settings: Default::default(),
            used: Default::default(),
            fields: Vec::new(),
            tables: Vec::new(),
            sources: Vec::new(),
            named: Default::default(),
            titles: Default::default(),
            images: Default::default(),
            matched: None,
            worth: Default::default(),
            refs: Vec::new(),
            only_far: Default::default(),
        };
        if !data_only {
            book.load()?;
        }
        Ok(book)
    }

    // -- what is said ------------------------------------------------------

    pub fn note(&mut self, affects: Affects, text: impl Into<String>) {
        self.notes.entry(text.into()).or_insert(affects);
    }

    /// The same about several things, said once. Their names go where the text
    /// has room for them, or else after it.
    pub fn each(&mut self, affects: Affects, text: impl Into<String>, name: impl Into<String>) {
        let text = text.into();
        self.grouped.entry(text.clone()).or_default().insert(name.into());
        self.note(affects, text);
    }

    pub fn noted(&self, part: &str) -> bool {
        self.notes.keys().any(|n| n.contains(part))
    }

    /// What is not there, with what it affects and the places it is about.
    pub fn missing(&self) -> Vec<Value> {
        let one = |(text, affects): (&String, &Affects)| {
            let on = self.grouped.get(text).cloned().unwrap_or_default();
            match text.contains("{}") {
                true => json!({"affects": affects.name(), "text": text.replace("{}", &listed(on))}),
                false => json!({"affects": affects.name(), "text": text, "on": on}),
            }
        };
        self.notes.iter().map(one).collect()
    }

    /// The same as plain lines, for an application that does not know of that yet.
    pub fn said(&self) -> Vec<String> {
        let one = |n: &String| match self.grouped.get(n) {
            Some(names) if n.contains("{}") => n.replace("{}", &listed(names)),
            Some(names) => format!("{n} {}", listed(names)),
            None => n.clone(),
        };
        self.notes.keys().map(one).collect()
    }

    // -- pictures ----------------------------------------------------------

    /// What a field is if it is only another name for one.
    pub fn plain(&self, mut f: Fid) -> Fid {
        while let Some(Field(g)) = self.fields[f].ast.as_deref() {
            f = *g;
        }
        f
    }

    /// The names of the pictures for the values of a field.
    pub fn pictures_of(&mut self, field: Fid) -> Option<Pictures> {
        if self.matched.is_none() {
            let matched = self.match_pictures();
            self.matched = Some(matched);
        }
        self.matched.as_ref()?.get(&field).cloned()
    }

    fn match_pictures(&mut self) -> HashMap<Fid, Pictures> {
        let mut out: HashMap<Fid, Pictures> = HashMap::new();
        let shapes = self.xml.iter("shape");
        let files: HashMap<&str, &str> = shapes.iter().filter_map(|s| Some((s.some("name")?, s.text()))).collect();
        for source in self.xml.all("datasources/datasource") {
            let Some(&s) = self.named.get(source.get("name").unwrap_or_default()) else {
                continue;
            };
            for e in source.iter("encoding") {
                if !e.is("attr", "shape") {
                    continue;
                }
                let name = e.get("field").unwrap_or_default();
                let name = re!(r"^\[\w+:(.*):\w\w(:\d+)?\]$").replace(name, "[$1]");
                let Some(&f) = self.sources[s].fields.get(&*name) else {
                    continue;
                };
                let f = self.plain(f);
                for m in e.all("map") {
                    let to = m.get("to").unwrap_or_default();
                    let Some(file) = files.get(to).filter(|f| !f.is_empty()) else {
                        continue;
                    };
                    for v in m.all("bucket").into_iter().filter_map(|b| member(b.text.as_deref())) {
                        self.images.insert(to.into(), file.to_string());
                        out.entry(f).or_default().insert(v, to.into());
                    }
                }
            }
        }
        out
    }

    /// Take in a picture that is a file of its own. Whether it is there.
    pub fn image(&mut self, name: &str) -> bool {
        if name.is_empty() || self.images.contains_key(name) {
            return !name.is_empty();
        }
        let encoded = |bytes: Vec<u8>| base64::engine::general_purpose::STANDARD.encode(bytes);
        if re!(r"^(file:///)?[A-Za-z]:[/\\]").is_match(name) {
            let own = Path::new(name.strip_prefix("file:///").unwrap_or(name));
            let kind = own.extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase();
            let picture = matches!(&*kind, "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg");
            if picture
                && std::fs::metadata(own).is_ok_and(|m| m.is_file() && m.len() <= PICTURE)
                && let Ok(bytes) = std::fs::read(own)
            {
                self.images.insert(name.into(), encoded(bytes));
                return true;
            }
        }
        let end = format!("/{name}");
        if let Some(zip) = &mut self.zip
            && let Some(at) = zip.names.iter().position(|(n, _)| n == name || n.ends_with(&end))
            && zip.names[at].1 <= PICTURE
            && let Some(bytes) = zip.read(at, PICTURE)
        {
            self.images.insert(name.into(), encoded(bytes));
            return true;
        }
        false
    }

    // -- data files --------------------------------------------------------

    /// The connection to one of the data files, or to none for working
    /// something out.
    pub fn connection(&mut self, file: Option<&str>) -> Res<&hyperdb_api::Connection> {
        let zip = &mut self.zip;
        self.hyper.connection(file, |name, to| {
            let gone = || "The data that this workbook speaks of is not in it.".to_string();
            let zip = zip.as_mut().ok_or_else(gone)?;
            let at = zip.names.iter().position(|(n, _)| n == name).ok_or_else(gone)?;
            if zip.names[at].1 > MOST {
                return cannot("The data in this file is too big.");
            }
            let lost =
                |e: std::io::Error| format!("The data could not be unpacked: {e}. Check that the disk has room.");
            let from = zip.archive.by_index(at).map_err(|e| lost(e.into()))?;
            let mut to = File::create(to).map_err(lost)?;
            std::io::copy(&mut from.take(MOST), &mut to).map_err(lost)?;
            Ok(())
        })
    }

    pub fn query(&mut self, s: Sid, text: &str) -> Res<Vec<Vec<N>>> {
        let file = self.sources[s].file.clone().ok_or("there is no data to ask")?;
        crate::hyper::rows(self.connection(Some(&file))?, text)
    }

    /// The one thing that a query comes to.
    fn scalar(&mut self, s: Sid, text: &str) -> Res<N> {
        let first = self.query(s, text)?.into_iter().flatten().next();
        Ok(first.unwrap_or_else(|| n(Null)))
    }

    // -- the workbook ------------------------------------------------------

    fn load(&mut self) -> Res<()> {
        let sources = self.xml.all("datasources/datasource");
        let mut taken = HashSet::new();
        if let Some(params) = sources.iter().find(|d| d.is("name", "Parameters")) {
            for c in params.all("column") {
                self.setting(c, &mut taken);
            }
        }
        for ds in sources {
            if !ds.is("name", "Parameters") {
                self.source(ds)?;
            }
        }
        Ok(())
    }

    fn setting(&mut self, c: E, taken: &mut HashSet<String>) {
        let name = c.get("name").unwrap_or_default();
        let title = c.some("caption").map(Into::into).unwrap_or_else(|| bare(name));
        let title = re!(r"\s+").replace_all(&title, " ").trim().chars().take(90).collect::<String>();
        let title = unique(&title, taken);
        match self.setting_of(c, &title) {
            Ok((node, o)) => {
                self.params.insert(name.into(), node);
                // Newer versions write what the attribute is for before its name.
                let from = c.attrs.iter().find(|(n, _)| n.ends_with("source-field")).map(|(_, v)| v.clone());
                if let Some(from) = from.filter(|_| o.get("choices").is_none()) {
                    self.lists.insert(title.clone(), from);
                }
                self.settings.insert(title, o);
            }
            Err(_) => self.note(Affects::Use, format!("The setting '{title}'.")),
        }
    }

    fn setting_of(&mut self, c: E, title: &str) -> Res<(N, Value)> {
        let kind = match local_type(c.get("datatype")) {
            "date_time" => "date",
            kind => kind,
        };
        let mut plainly = |text: Option<&str>| -> Res<N> {
            let of = F::read(text.ok_or("nothing")?, &mut Nothing)?;
            let of = self.value(&of)?;
            Ok(match &*of {
                Int(v) if kind == "number" => n(Num(*v as f64)),
                Null => return cannot("nothing"),
                _ => of,
            })
        };
        let text = c.one("calculation").and_then(|c| c.some("formula")).or(c.get("value"));
        let mut now = plainly(text)?;
        // A text that was typed with quotes around it.
        if let Str(v) = &*now
            && re!(r#"^".+"$"#).is_match(v)
        {
            now = n(Str(v[1..v.len() - 1].into()));
        }
        let mut o = json!({"name": title, "type": kind, "value": now.json()});
        let names: HashMap<_, _> = c.all("aliases/alias").iter().map(|a| (a.get("key"), a.some("value"))).collect();
        let mut choices = Vec::new();
        for m in c.all("members/member") {
            let v = plainly(m.get("value"))?.json();
            let named = m.some("alias").or(names.get(&m.get("value")).copied().flatten());
            choices.push(match named {
                Some(name) => json!({"value": v, "name": name}),
                None => json!(v),
            });
        }
        if !choices.is_empty() {
            o["choices"] = json!(choices);
        }
        if let Some(r) = c.one("range")
            && let (Some(from), Some(to)) = (r.some("min"), r.some("max"))
            && matches!(kind, "integer" | "number")
        {
            let read = |t: &str| float(t).ok_or("not a number");
            let step = r.some("granularity").map(read).transpose()?.unwrap_or(0.0);
            o["range"] = json!({"from": read(from)?, "to": read(to)?, "step": step});
        }
        Ok((n(Param(title.into(), kind, now)), o))
    }

    fn source(&mut self, ds: E) -> Res<()> {
        let name = ds.get("name").unwrap_or_default();
        let title = ds.some("caption").unwrap_or(name);
        let s = self.sources.len();
        self.sources.push(Source { name: name.into(), title: title.into(), ..Default::default() });
        let extract = ds.one("extract/connection");
        let extract = extract.or_else(|| ds.iter("connection").into_iter().find(|c| c.is("class", "hyper")));
        let file = extract.and_then(|e| e.get("dbname"));
        match file.filter(|f| self.zip.as_ref().is_some_and(|z| z.has(f))) {
            Some(file) => {
                self.sources[s].file = Some(file.into());
                self.extracted(s, ds)?;
                self.link(s, ds)?;
            }
            None => {
                self.sources[s].live = true;
                if !self.live(s, ds)? {
                    return Ok(());
                }
            }
        }
        for c in ds.all("column") {
            if let Some(&f) = self.sources[s].fields.get(c.get("name").unwrap_or_default())
                && let Some(role) = c.some("semantic-role")
            {
                self.fields[f].geo = place_of(role);
            }
        }
        self.calculated(s, ds)
    }

    fn add(&mut self, f: Field) -> Fid {
        self.fields.push(f);
        self.fields.len() - 1
    }

    fn add_to(&mut self, s: Sid, t: Tid, f: Field) {
        let local = f.local.clone();
        let f = self.add(f);
        self.tables[t].fields.push(f);
        self.sources[s].fields.insert(local, f);
    }

    fn extracted(&mut self, s: Sid, ds: E) -> Res<()> {
        let file = self.sources[s].file.clone();
        let found = crate::hyper::tables(self.connection(file.as_deref())?).map_err(unreadable)?;
        let objects = ds.iter("object");
        let captions: HashMap<_, _> = objects.iter().filter_map(|o| Some((o.some("id")?, o.some("caption")))).collect();
        let shown = shown(ds);
        let mut local = HashMap::new();
        for r in ds.iter("metadata-record").into_iter().filter(|r| r.is("class", "column")) {
            let get = |tag: &str| r.kids.iter().rev().find(|x| x.tag == tag).map(|x| x.text());
            if let (Some(remote), Some(name)) = (get("remote-name"), get("local-name")) {
                local.insert((bare(get("parent-name").unwrap_or_default()), remote), name);
            }
        }
        let wholes = joined(ds);
        let mut apart = HashSet::new();
        for (id, rel) in &wholes {
            let parts: Vec<(String, String)> = leaves(rel).into_iter().map(named).collect();
            // A table that is joined several times is one of each.
            if parts.iter().any(|(_, of)| !found.iter().any(|t| t.name == *of)) {
                continue;
            }
            let mut there = HashMap::new();
            let mut base = None;
            for (name, of) in parts {
                let Some(t) = found.iter().find(|t| t.name == of) else { continue };
                let at = self.tables.len();
                let base = *base.get_or_insert(at);
                self.sources[s].within.insert(at, base);
                let title = unique(&titled(&name), &mut self.titles);
                self.tables.push(Table {
                    id: id.filter(|_| at == base).unwrap_or(&name).into(),
                    key: t.key.clone(),
                    title,
                    ..Default::default()
                });
                for (raw, ty) in &t.columns {
                    let own = local.get(&(name.clone(), &**raw)).map(|n| n.to_string());
                    let own = own.unwrap_or_else(|| match at == base {
                        true => format!("[{raw}]"),
                        false => format!("[{raw} ({name})]"),
                    });
                    let about = shown.get(&*own).copied();
                    self.add_to(s, at, Field::column(own, about.as_ref(), ty, at, raw));
                }
                self.sources[s].tables.push(at);
                there.insert(name, at);
                apart.insert(of);
            }
            self.join(s, rel, &there, false)?;
        }
        let found: Vec<_> = found.into_iter().filter(|t| !apart.contains(&t.name)).collect();
        let alone = found.len() == 1 && apart.is_empty();
        for t in found {
            let usual = if alone { &self.sources[s].title } else { &t.name };
            let title = captions.get(&*t.name).copied().flatten().unwrap_or(usual);
            let title = unique(&titled(title), &mut self.titles);
            let at = self.tables.len();
            self.tables.push(Table { id: t.name.clone(), key: t.key, title, ..Default::default() });
            for (raw, ty) in t.columns {
                let name = local.get(&(t.name.clone(), &*raw));
                let name = name.map(|n| n.to_string()).unwrap_or_else(|| format!("[{raw}]"));
                let about = shown.get(&*name).copied();
                self.add_to(s, at, Field::column(name, about.as_ref(), ty, at, &raw));
            }
            self.sources[s].tables.push(at);
        }
        Ok(())
    }

    /// How the tables of a join go together. Gives back those in it.
    fn join(&mut self, s: Sid, rel: E, there: &HashMap<String, Tid>, optional: bool) -> Res<Vec<Tid>> {
        if !rel.is("type", "join") {
            return Ok(there.get(rel.get("name").unwrap_or_default()).copied().into_iter().collect());
        }
        let mut kids = rel.kids.iter().filter(|r| is_relation(r));
        let (Some(first), Some(second)) = (kids.next(), kids.next()) else {
            return Ok(Vec::new());
        };
        let how = rel.get("join").unwrap_or("inner");
        let mut left = self.join(s, first, there, optional || matches!(how, "right" | "full"))?;
        let mut right = self.join(s, second, there, optional || matches!(how, "left" | "full"))?;
        let all = [&left[..], &right].concat();
        let mut how = match how {
            "left" | "inner" | "full" => how,
            // All rows of the second, and what there is of the first.
            "right" => {
                (left, right) = (right, left);
                "left"
            }
            _ => "inner",
        };
        let field = |op: &str| {
            let m = re!(r"^\[(.+?)\]\.\[(.+)\]$").captures(op)?;
            let fields = &self.tables[*there.get(&m[1])?].fields;
            fields.iter().copied().find(|f| self.fields[*f].column.as_deref() == Some(&m[2]))
        };
        let side = |f: Fid, of: &[Tid]| self.fields[f].table.is_some_and(|t| of.contains(&t));
        let mut keys = Vec::new();
        // Anything but this and that being the same cannot be said of a join.
        let mut plain = !rel.all("clause").is_empty();
        for e in rel.all("clause//expression") {
            match e.get("op").unwrap_or_default() {
                "=" => {
                    let ends = e.kids.iter().map(|x| field(x.get("op")?)).collect::<Option<Vec<_>>>();
                    match ends.as_deref() {
                        Some(&[x, y]) if side(x, &left) && side(y, &right) => keys.push((x, y)),
                        Some(&[x, y]) if side(y, &left) && side(x, &right) => keys.push((y, x)),
                        _ => plain = false,
                    }
                }
                op => plain &= op == "AND" || op.starts_with('['),
            }
        }
        let ends = |k: &(Fid, Fid)| Some((self.fields[k.0].table?, self.fields[k.1].table?));
        let first = keys.first().and_then(ends).filter(|e| plain && keys.iter().all(|k| ends(k) == Some(*e)));
        let Some((mut a, mut b)) = first else {
            let names: BTreeSet<String> = all.iter().map(|t| self.tables[*t].title.clone()).collect();
            self.note(Affects::Numbers, format!("How some of these tables go together: {}.", listed(&names)));
            return Ok(all);
        };
        let mut one = self.is_key(s, b, keys.iter().map(|k| k.1).collect())?;
        if !one && how == "inner" && self.is_key(s, a, keys.iter().map(|k| k.0).collect())? {
            (a, b, one) = (b, a, true);
            keys = keys.into_iter().map(|(x, y)| (y, x)).collect();
        }
        // It would leave out rows of a table that keeps all of its own.
        if optional && how == "inner" {
            how = "left";
            let (a, b) = (&self.tables[a].title, &self.tables[b].title);
            self.note(Affects::Numbers, format!("That '{a}' has only rows with one in '{b}'."));
        }
        self.sources[s].links.push(Link { a, b, keys, one });
        self.sources[s].kinds.insert((a, b), how.into());
        Ok(all)
    }

    /// Its tables as they are in the files that it was made from.
    fn live(&mut self, s: Sid, ds: E) -> Res<bool> {
        let mut take = Live {
            s,
            ds,
            connections: Default::default(),
            local: Default::default(),
            shown: shown(ds),
            joins: Vec::new(),
            wrong: Default::default(),
        };
        for c in ds.iter("named-connection") {
            if let (Some(name), Some(of)) = (c.get("name"), c.one("connection")) {
                take.connections.insert(name, of);
            }
        }
        for m in ds.iter("map") {
            if let (Some(k), Some(v)) = (m.get("value"), m.get("key")) {
                take.local.insert(k.into(), v.into());
            }
        }
        for r in ds.iter("metadata-record").into_iter().filter(|r| r.is("class", "column")) {
            let get = |tag: &str| r.kids.iter().rev().find(|x| x.tag == tag).map(|x| x.text());
            if let Some(parent) = get("parent-name").filter(|p| !p.is_empty()) {
                let key = format!("{parent}.[{}]", get("remote-name").unwrap_or_default());
                let name = get("local-name").unwrap_or_default().to_string();
                take.local.entry(key).or_insert(name);
            }
        }
        let objects = ds.iter("object").into_iter().filter_map(|o| {
            let within = o.all("properties").into_iter().flat_map(|p| &p.kids);
            Some((o.get("id"), within.into_iter().find(|r| is_relation(r))?))
        });
        let mut objects: Vec<(Option<&str>, E)> = objects.collect();
        if objects.is_empty() {
            let whole = ds.one("connection").and_then(|c| c.kids.iter().find(|r| is_relation(r)));
            objects.extend(whole.map(|r| (None, r)));
        }
        for (id, rel) in objects {
            take.table(self, rel, id);
        }
        let title = self.sources[s].title.clone();
        if !take.wrong.is_empty() || self.sources[s].tables.is_empty() {
            let what: Vec<_> = take.wrong.into_iter().collect();
            let what = if what.is_empty() { "nothing that can be read".into() } else { what.join(" and ") };
            self.note(Affects::Numbers, format!(
                "The data source '{title}', which reads from {what}. Save the workbook with an extract to bring it over."
            ));
            return Ok(false);
        }
        for (how, rel) in &take.joins {
            let mut keys = Vec::new();
            for e in rel.all("clause//expression").into_iter().filter(|e| e.is("op", "=")) {
                let ends = e.kids.iter().map(|x| {
                    let name = take.local.get(x.get("op")?)?;
                    self.sources[s].fields.get(name).copied()
                });
                if let Some([x, y]) = ends.collect::<Option<Vec<_>>>().as_deref()
                    && self.fields[*x].table != self.fields[*y].table
                {
                    keys.push((*x, *y));
                }
            }
            let ends = keys.first().and_then(|(x, y)| Some((self.fields[*x].table?, self.fields[*y].table?)));
            let Some((a, b)) = ends else {
                self.note(Affects::Numbers, format!("How two of the tables of '{title}' go together."));
                continue;
            };
            let turned = |(x, y): (Fid, Fid)| if self.fields[x].table == Some(a) { (x, y) } else { (y, x) };
            let keys = keys.into_iter().map(turned).collect();
            let how = how.filter(|h| matches!(*h, "inner" | "left" | "right" | "full")).unwrap_or("inner");
            self.sources[s].links.push(Link { a, b, keys, one: true });
            self.sources[s].kinds.insert((a, b), how.into());
        }
        self.link(s, ds)?;
        Ok(true)
    }

    /// Where a file is, from the workbook if it does not say in full.
    fn place(&mut self, path: &str) -> String {
        let path = path.replace('\\', "/");
        if re!(r"^([A-Za-z]:)?/").is_match(&path) {
            return path;
        }
        if self.zip.as_ref().is_some_and(|z| z.has(&path)) {
            self.note(
                Affects::Numbers,
                format!(
                    "The file '{path}' is packed into the workbook without an extract. Save it with one, or change the \
                 ending of a copy to .zip, unpack that and choose the file."
                ),
            );
        }
        let from = full(&self.path);
        let at = from.parent().unwrap_or(Path::new("")).join(path);
        full(&at).display().to_string()
    }

    fn calculated(&mut self, s: Sid, ds: E) -> Res<()> {
        for g in ds.all("group") {
            self.sources[s].sets.insert(g.get("name").unwrap_or_default().into(), g);
        }
        for (name, c) in shown(ds) {
            let Some(calc) = c.one("calculation").filter(|_| !self.sources[s].fields.contains_key(name)) else {
                continue;
            };
            let title = c.some("caption").map(Into::into).unwrap_or_else(|| bare(name));
            let f = Field {
                role: c.get("role").map(Into::into),
                hidden: c.is("hidden", "true"),
                formula: calc.get("formula").map(Into::into),
                bins: matches!(calc.get("class"), Some("categorical-bin" | "bin")).then_some(calc),
                ..Field::new(name, &title, local_type(c.get("datatype")), Some(n(Null)))
            };
            let f = self.add(f);
            self.sources[s].fields.insert(name.into(), f);
        }
        for (name, g) in self.sources[s].sets.clone() {
            if self.sources[s].fields.contains_key(&name) {
                continue;
            }
            let title = g.some("caption").map(Into::into).unwrap_or_else(|| bare(&name));
            let f = Field {
                role: Some("dimension".into()),
                hidden: g.is("hidden", "true") || !self.sources[s].live,
                set: Some(g),
                ..Field::new(&name, &title, "yes_no", Some(n(Null)))
            };
            let f = self.add(f);
            self.sources[s].fields.insert(name, f);
        }
        let all: Vec<Fid> = self.sources[s].fields.values().copied().collect();
        for &f in &all {
            self.parse(s, f, &[]);
        }
        for &f in &all {
            self.settle(s, f)?;
        }
        self.prune(s);
        for p in ds.iter("drill-path") {
            let names = p.all("field").into_iter().filter_map(|x| self.sources[s].fields.get(x.text()));
            let fields: Vec<Fid> = names.copied().filter(|f| self.fields[*f].settled()).collect();
            if fields.len() > 1 {
                let name = p.some("name").unwrap_or("Hierarchy").to_string();
                self.sources[s].levels.push((name, fields));
            }
        }
        for t in self.sources[s].tables.clone() {
            let within = self.sources[s].fields.values().copied();
            let formulas =
                within.filter(|f| self.fields[*f].table == Some(t) && self.fields[*f].state == State::Formula);
            self.tables[t].formulas = formulas.collect();
            let mut taken = HashSet::new();
            let table = &self.tables[t];
            for f in table.all() {
                let title = self.fields[f].title.trim();
                let title = if title.is_empty() { "Field" } else { title };
                self.fields[f].title = unique(title, &mut taken);
            }
        }
        self.named.insert(self.sources[s].name.clone(), s);
        if ds.one("filter").is_some() {
            let title = &self.sources[s].title;
            self.note(Affects::Numbers, format!("The filters of the data source '{title}'."));
        }
        Ok(())
    }

    /// Relations, each from the table with many rows to that with one.
    fn link(&mut self, s: Sid, ds: E) -> Res<()> {
        let mut seen = HashSet::new();
        for r in ds.iter("relationship") {
            let (Some(first), Some(second)) = (r.one("first-end-point"), r.one("second-end-point")) else {
                continue;
            };
            let find = |e: E| {
                let mut all = self.sources[s].tables.iter().rev().copied();
                all.find(|t| e.is("object-id", &self.tables[*t].id))
            };
            let (a, b) = (find(first), find(second));
            let all = match r.one("expression") {
                Some(e) if e.is("op", "=") => vec![e],
                Some(e) => e.kids.iter().collect(),
                None => Vec::new(),
            };
            let mut keys = Vec::new();
            for eq in all {
                let ends = eq.kids.iter().map(|x| self.sources[s].fields.get(x.get("op")?).copied());
                if let Some([x, y]) = ends.collect::<Option<Vec<_>>>().as_deref() {
                    let of = self.fields[*x].table;
                    let of = of.map(|t| self.sources[s].within.get(&t).copied().unwrap_or(t));
                    keys.push(if of == a { (*x, *y) } else { (*y, *x) });
                }
            }
            let (Some(mut a), Some(mut b)) = (a, b) else { continue };
            // The field can be of a table that was joined into it.
            if let Some((x, y)) = keys.first()
                && let (Some(x), Some(y)) = (self.fields[*x].table, self.fields[*y].table)
                && !self.sources[s].within.is_empty()
            {
                (a, b) = (x, y);
                keys.retain(|(x, y)| self.fields[*x].table == Some(a) && self.fields[*y].table == Some(b));
            }
            if !seen.insert((a, b)) {
                continue;
            }
            if keys.is_empty() {
                let (a, b) = (&self.tables[a].title, &self.tables[b].title);
                self.note(Affects::Numbers, format!("How '{a}' and '{b}' go together."));
                continue;
            }
            let (one, turn) = if self.sources[s].live {
                // Nothing to look it up in. They are drawn from the many to
                // the one, unless they say otherwise.
                (true, first.is("unique-key", "true") && !second.is("unique-key", "true"))
            } else if self.is_key(s, b, keys.iter().map(|k| k.1).collect())? {
                (true, false)
            } else {
                let one = self.is_key(s, a, keys.iter().map(|k| k.0).collect())?;
                (one, one)
            };
            if turn {
                (a, b) = (b, a);
                keys = keys.into_iter().map(|(x, y)| (y, x)).collect();
            }
            self.sources[s].links.push(Link { a, b, keys, one });
        }
        let ones: HashSet<Tid> = self.sources[s].links.iter().map(|l| l.b).collect();
        self.sources[s].tables.sort_by_key(|t| ones.contains(t));
        Ok(())
    }

    fn is_key(&mut self, s: Sid, table: Tid, fields: Vec<Fid>) -> Res<bool> {
        let cols: Vec<_> = fields.iter().map(|f| ident(self.fields[*f].column.as_deref())).collect();
        let (key, cols) = (&self.tables[table].key, cols.join(", "));
        let q = format!("SELECT COUNT(*) FROM (SELECT 1 AS x FROM {key} GROUP BY {cols} HAVING COUNT(*) > 1) t");
        Ok(self.scalar(s, &q).map_err(unreadable)?.number() == Some(0.0))
    }

    // -- formulas ----------------------------------------------------------

    fn parse(&mut self, s: Sid, f: Fid, above: &[Fid]) {
        if self.fields[f].parsed {
            return;
        }
        let ast = if above.contains(&f) || above.len() > 60 {
            cannot("it builds on itself")
        } else {
            let above = [above, &[f]].concat();
            self.parsed(s, f, &above)
        };
        let field = &mut self.fields[f];
        field.parsed = true;
        match ast {
            Ok(ast) => field.ast = Some(ast),
            Err(why) => {
                field.ast = Some(n(Null));
                field.why = Some(why);
            }
        }
    }

    fn parsed(&mut self, s: Sid, f: Fid, above: &[Fid]) -> Res<N> {
        let mut r = Resolver { s, f, above, levels: false, b: self };
        let field = &r.b.fields[f];
        if let Some(set) = field.set {
            return r.set(set);
        }
        if let Some(bins) = field.bins {
            return r.binned(bins);
        }
        let formula = field.formula.clone().ok_or("it is not a formula")?;
        r.levels = true;
        F::read(&formula, &mut r)
    }

    /// Add a calculated field of our own. None if that cannot be done.
    pub fn worked_out(&mut self, s: Sid, title: &str, formula: String, table: Tid) -> Res<Option<Fid>> {
        let all = self.sources[s].fields.values();
        let mut taken: HashSet<String> = all.map(|f| self.fields[*f].title.to_lowercase()).collect();
        let f = Field {
            table: Some(table),
            role: Some("dimension".into()),
            formula: Some(formula),
            ..Field::new(&format!("[{title} (made)]"), &unique(title, &mut taken), "text", Some(n(Null)))
        };
        let local = f.local.clone();
        let f = self.add(f);
        self.parse(s, f, &[]);
        self.settle(s, f)?;
        let table = self.fields[f].table.filter(|_| self.fields[f].state == State::Formula);
        let Some(t) = table else {
            // As a column nobody would ask for it: how to read the tables is
            // settled before sheets are looked at.
            self.sources[s].tables.iter().for_each(|t| self.tables[*t].made.retain(|(g, _)| *g != f));
            return Ok(None);
        };
        self.sources[s].fields.insert(local, f);
        if !self.tables[t].formulas.contains(&f) {
            self.tables[t].formulas.push(f);
        }
        Ok(Some(f))
    }

    /// The fields that the formula of one speaks of.
    pub fn spoken_of(&self, f: Fid) -> Vec<Fid> {
        let text = self.fields[f].text.as_deref().unwrap_or_default();
        let found = re!("\u{e000}([0-9]+)\u{e001}").captures_iter(text);
        found.filter_map(|m| m[1].parse::<usize>().ok()).map(|at| self.refs[at].0).collect()
    }

    /// Drop what was made for formulas that then went another way.
    fn prune(&mut self, s: Sid) {
        let fields: Vec<Fid> = self.sources[s].fields.values().copied().collect();
        let formulas = fields.iter().filter(|f| self.fields[**f].state == State::Formula);
        let used: HashSet<Fid> = formulas.flat_map(|f| self.spoken_of(*f)).collect();
        for t in self.sources[s].tables.clone() {
            let mut made = std::mem::take(&mut self.tables[t].made);
            made.retain(|(f, _)| used.contains(f) || self.sources[s].fields.contains_key(&self.fields[*f].local));
            self.tables[t].made = made;
        }
    }

    pub fn reach(&self, s: Sid, t: Tid) -> Vec<Tid> {
        let mut out = vec![t];
        let mut at = 0;
        while let Some(&x) = out.get(at) {
            for l in &self.sources[s].links {
                if l.a == x && l.one && !out.contains(&l.b) {
                    out.push(l.b);
                }
            }
            at += 1;
        }
        out
    }

    /// The table of several that has the others beside its rows.
    fn many(&self, s: Sid, used: &[Tid]) -> Res<Tid> {
        let mut tables = self.sources[s].tables.iter().copied();
        let found = tables.find(|t| {
            let there = self.reach(s, *t);
            used.contains(t) && used.iter().all(|u| there.contains(u))
        });
        found.ok_or_else(|| "it uses tables that do not go together one to one".into())
    }

    fn tables_of(&self, n: &Node) -> Vec<Tid> {
        self.columns(n).into_iter().filter_map(|f| self.fields[f].table).collect()
    }

    /// Decide how a calculated field gets there.
    fn settle(&mut self, s: Sid, f: Fid) -> Res<()> {
        if self.fields[f].settled() || self.fields[f].why.is_some() {
            return Ok(());
        }
        self.work_out(s, f);
        let Some(why) = self.fields[f].why.clone() else {
            return Ok(());
        };
        let ast = self.ast(f);
        let held = self.held(&ast);
        if !held.is_empty() {
            // Better as it was than not at all.
            self.fields[f].ast = Some(self.frozen(&ast));
            self.fields[f].why = None;
            self.work_out(s, f);
            if self.fields[f].why.is_some() {
                self.fields[f].why = Some(why);
            } else {
                self.stays(f, &held);
            }
        }
        Ok(())
    }

    /// What a field comes from, which for a column is itself.
    pub fn ast(&self, f: Fid) -> N {
        self.fields[f].ast.clone().unwrap_or_else(|| n(Field(f)))
    }

    fn stays(&mut self, f: Fid, held: &BTreeSet<String>) {
        for title in held {
            let name = self.fields[f].title.clone();
            self.each(Affects::Use, stays(title), &name);
        }
    }

    fn work_out(&mut self, s: Sid, f: Fid) {
        if let Err(why) = self.try_work_out(s, f) {
            self.fields[f].state = State::Nothing;
            self.fields[f].why = Some(why);
        }
    }

    fn try_work_out(&mut self, s: Sid, f: Fid) -> Res<()> {
        let ast = self.ast(f);
        let used = self.tables_of(&ast);
        let table = match used.is_empty() {
            true => *self.sources[s].tables.first().ok_or("there is no table")?,
            false => self.many(s, &used)?,
        };
        self.fields[f].table = Some(table);
        self.fields[f].state = State::Working;
        let w = W { s, f };
        // Not a formula that says nothing.
        let ast = F::settled(self, &ast)?;
        self.fields[f].ast = Some(ast.clone());
        let text = F::own(self, w, &ast)?;
        if self.fields[f].state == State::Column {
            return Ok(());
        }
        if text.chars().count() > 15000 {
            return self.whole(w);
        }
        self.fields[f].state = State::Formula;
        self.fields[f].text = Some(text);
        Ok(())
    }

    // -- while a formula is written ----------------------------------------

    fn refer(&mut self, to: Fid, from: Option<Tid>) -> String {
        self.refs.push((to, from));
        format!("\u{e000}{}\u{e001}", self.refs.len() - 1)
    }

    pub fn name(&mut self, w: W, g: Fid) -> Res<String> {
        if self.fields[g].ast.is_some() {
            self.settle(w.s, g)?;
            let field = &self.fields[g];
            if matches!(field.state, State::Working | State::Nothing) {
                let why = field.why.as_deref().unwrap_or("it builds on itself");
                return cannot(format!("it uses '{}', and {why}", field.title));
            }
        }
        Ok(self.refer(g, self.fields[w.f].table))
    }

    /// Have all of a field as a column.
    fn whole(&mut self, w: W) -> Res<()> {
        let ast = self.ast(w.f);
        let Some(table) = self.fields[w.f].table.filter(|_| !self.aggregated(&ast) && !self.sources[w.s].live) else {
            return cannot("it is too long");
        };
        self.check(w, &ast, table)?;
        self.stays(w.f, &self.held(&ast));
        self.tables[table].made.push((w.f, ast));
        self.fields[w.f].state = State::Column;
        Ok(())
    }

    /// Make a column of what there is no formula for.
    pub fn column_for(&mut self, w: W, of: &N) -> Res<String> {
        if self.aggregated(of) || self.across(of) {
            // Says what is wrong.
            F::own_inner(self, w, of)?;
        }
        if self.fields[w.f].ast.as_ref().is_some_and(|ast| Rc::ptr_eq(ast, of)) {
            self.whole(w)?;
            return Ok(String::new());
        }
        if self.constant(of) {
            return cannot("it could not be worked out");
        }
        let table = self.many(w.s, &self.tables_of(of))?;
        let from = self.fields[w.f].table;
        if let Some((g, _)) = self.tables[table].made.iter().find(|(_, tree)| tree == of) {
            return Ok(self.refer(*g, from));
        }
        self.check(w, of, table)?;
        self.stays(w.f, &self.held(of));
        let title = format!("{} part ", self.fields[w.f].title);
        let made = self.tables[table].made.iter();
        let part = 1 + made.filter(|(g, _)| self.fields[*g].title.starts_with(&title)).count();
        let local = format!("[{} part {part}]", self.fields[w.f].local);
        let g = Field {
            table: Some(table),
            hidden: true,
            state: State::Column,
            ..Field::new(&local, &format!("{title}{part}"), self.typ(of).unwrap_or("text"), Some(of.clone()))
        };
        let g = self.add(g);
        self.tables[table].made.push((g, of.clone()));
        Ok(self.refer(g, from))
    }

    fn check(&mut self, w: W, of: &N, table: Tid) -> Res<()> {
        let mut q = Query::new(Some(w.s), Some(table));
        let what = F::sql(self, &mut q, of)?;
        let text = format!("SELECT {what} {} LIMIT 1", q.from(self)?);
        self.query(w.s, &text).map_err(not_worked_out)?;
        Ok(())
    }

    /// What something without fields comes to.
    pub fn value(&mut self, of: &N) -> Res<N> {
        if matches!(&**of, Int(_) | Num(_) | Str(_) | Bool(_) | Null | Date(_)) {
            return Ok(of.clone());
        }
        // Not worth a question.
        if let Neg(v) = &**of {
            match &**v {
                Int(v) => return Ok(n(Int(-v))),
                Num(v) => return Ok(n(Num(-v))),
                _ => {}
            }
        }
        let text = F::sql(self, &mut Query::new(None, None), of)?;
        let got = match self.worth.get(&text) {
            Some(got) => got.clone(),
            None => {
                let asked = self.connection(None).and_then(|c| crate::hyper::rows(c, &format!("SELECT {text}")));
                let got = asked.map_err(not_worked_out)?.into_iter().flatten().next();
                let got = got.unwrap_or_else(|| n(Null));
                self.worth.insert(text, got.clone());
                got
            }
        };
        as_tree(&got, self.typ(of))
    }

    /// A formula with the names of its fields. `filtered` if its totals follow
    /// the filters.
    pub fn written(&self, text: &str, filtered: bool) -> String {
        let text = text.replace(F::UNFILTERED, if filtered { "" } else { " unfiltered" });
        let name = |m: &regex::Captures| {
            let (g, from) = self.refs[m[1].parse::<usize>().unwrap_or_default()];
            let g = &self.fields[g];
            let name = match g.table.filter(|t| Some(*t) != from) {
                Some(t) => format!("{}.{}", self.tables[t].title, g.title),
                None => g.title.clone(),
            };
            crate::words::name(&name)
        };
        re!("\u{e000}([0-9]+)\u{e001}").replace_all(&text, name).into_owned()
    }
}

impl Table {
    /// All that it has of its own.
    pub fn all(&self) -> Vec<Fid> {
        let made = self.made.iter().map(|(f, _)| f);
        self.fields.iter().chain(made).chain(&self.formulas).copied().collect()
    }
}

/// What someone has to know of it for, if something is not there.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Affects {
    /// A number can be another one, or rows are missing.
    Numbers,
    /// It cannot be clicked, chosen or changed any more.
    Use,
    Looks,
    /// All of it is there, in another way.
    Known,
}

impl Affects {
    fn name(self) -> &'static str {
        match self {
            Affects::Numbers => "numbers",
            Affects::Use => "use",
            Affects::Looks => "looks",
            Affects::Known => "known",
        }
    }
}

fn stays(title: &str) -> String {
    format!("What changing '{title}' did to {{}}: it is worked out with the value it had.")
}

fn first_line(why: &str) -> &str {
    why.lines().next().unwrap_or_default()
}

pub fn unreadable(why: String) -> String {
    format!("The data in this file could not be read: {}", first_line(&why))
}

fn not_worked_out(why: String) -> String {
    format!("it could not be worked out: {}", first_line(&why))
}

fn shown(ds: E) -> IndexMap<&'static str, E> {
    ds.all("column").into_iter().map(|c| (c.get("name").unwrap_or_default(), c)).collect()
}

fn ident(name: Option<&str>) -> String {
    format!("\"{}\"", name.unwrap_or_default().replace('"', "\"\""))
}

/// Takes in the tables of a source that reads files of its own.
struct Live {
    s: Sid,
    ds: E,
    connections: HashMap<&'static str, E>,
    local: HashMap<String, String>,
    shown: IndexMap<&'static str, E>,
    joins: Vec<(Option<&'static str>, E)>,
    wrong: IndexSet<String>,
}

impl Live {
    /// A file, and the table in it.
    fn file_of(&mut self, b: &mut Book, rel: E) -> Option<(String, Option<String>)> {
        let c = rel.get("connection").and_then(|c| self.connections.get(c).copied());
        let c = c.or_else(|| self.ds.one("connection"));
        let kind = c.and_then(|c| c.get("class")).unwrap_or_default();
        let get = |k| c.and_then(|c| c.get(k)).unwrap_or_default();
        let table = bare(rel.get("table").unwrap_or_default());
        match kind {
            "textscan" => {
                let name = match table.rsplit_once('#') {
                    Some((name, ending)) => format!("{name}.{ending}"),
                    None => rel.get("name").unwrap_or_default().into(),
                };
                let folder = get("directory").trim_end_matches(['/', '\\']);
                Some((b.place(&format!("{folder}/{name}")), None))
            }
            "excel-direct" | "excel" => {
                let sheet = table.trim_matches('\'');
                let sheet = sheet.strip_suffix('$').unwrap_or(sheet);
                Some((b.place(get("filename")), Some(sheet.into())))
            }
            _ => {
                self.wrong.insert(match kind {
                    "hyper" => "an extract that is a file of its own".into(),
                    _ => format!("a source of the kind '{kind}'"),
                });
                None
            }
        }
    }

    /// Whether there was a table in it.
    fn table(&mut self, b: &mut Book, rel: E, id: Option<&str>) {
        let kind = rel.get("type").unwrap_or("None");
        let kids: Vec<E> = rel.kids.iter().filter(|r| is_relation(r)).collect();
        match kind {
            "join" => {
                if let [first, second] = kids[..] {
                    self.table(b, first, id);
                    self.table(b, second, None);
                    self.joins.push((rel.get("join"), rel));
                }
                return;
            }
            "collection" => {
                for kid in kids {
                    self.table(b, kid, None);
                }
                return;
            }
            _ => {}
        }
        // Rows of several files under one another.
        let parts = if kind == "union" { kids } else { vec![rel] };
        if parts.is_empty() || parts.iter().any(|p| !p.is("type", "table")) {
            self.wrong.insert(match kind {
                "text" => "a query".into(),
                _ => format!("a table of the kind '{kind}'"),
            });
            return;
        }
        let files: Vec<_> = parts.iter().map(|p| self.file_of(b, p)).collect();
        let Some(files) = files.into_iter().collect::<Option<Vec<_>>>() else {
            return;
        };
        let name = rel.get("name").unwrap_or_default();
        let title = without(re!(r"\.(csv|xlsx?|txt|tsv)\+?$"), name);
        let title = title.trim().trim_end_matches('+');
        let title = unique(if title.is_empty() { "Data" } else { title }, &mut b.titles);
        let at = b.tables.len();
        b.tables.push(Table {
            id: id.unwrap_or(name).into(),
            title,
            file: Some(files[0].0.clone()),
            name: files[0].1.clone(),
            more: files[1..].to_vec(),
            ..Default::default()
        });
        let columns = std::iter::once(&rel).chain(&parts).find_map(|r| r.one("columns"));
        let real: HashSet<_> = parts.iter().flat_map(|p| p.iter("column")).map(|x| x.get("name")).collect();
        for c in columns.map(|c| c.kids.iter()).into_iter().flatten() {
            // Which file a row is from is not in the file.
            if kind == "union" && !real.contains(&c.get("name")) {
                continue;
            }
            let raw = c.get("name").unwrap_or_default();
            let local = self.local.get(&format!("[{name}].[{raw}]"));
            let local = local.cloned().unwrap_or_else(|| format!("[{raw}]"));
            let about = self.shown.get(&*local).copied();
            let f = Field::column(local, about.as_ref(), local_type(c.get("datatype")), at, raw);
            b.add_to(self.s, at, f);
        }
        b.sources[self.s].tables.push(at);
    }
}

/// Finds the fields of a formula, each worked out before.
struct Resolver<'a> {
    b: &'a mut Book,
    s: Sid,
    f: Fid,
    above: &'a [Fid],
    levels: bool,
}

impl Names for Resolver<'_> {
    fn resolve(&mut self, name: &str) -> Res<N> {
        if let Some(m) = re!(r"^\[Parameters\]\.(\[.*\])$").captures(name) {
            let found = self.b.params.get(&m[1]).cloned();
            return found.ok_or_else(|| "it uses a setting that is not there".into());
        }
        let fields = &self.b.sources[self.s].fields;
        let mut name = name;
        if !fields.contains_key(name)
            && let Some(m) = re!(r"^\[[^\]]*\]\.\[").find(name)
        {
            name = &name[m.end() - 1..];
        }
        let g = *fields.get(name).ok_or_else(|| format!("there is no field {name}"))?;
        self.b.parse(self.s, g, self.above);
        let g_ = &self.b.fields[g];
        match &g_.why {
            Some(why) => cannot(format!("it uses '{}', and {why}", g_.title)),
            None => Ok(n(Field(g))),
        }
    }

    fn has_levels(&self) -> bool {
        self.levels
    }

    /// What a total that goes by the fields of its sheet is for each of. Here a
    /// field is the same on all sheets, so they have to agree.
    fn level(&mut self, how: &str, dims: Vec<N>) -> Option<Res<Vec<N>>> {
        self.levels.then(|| self.beside(how, dims))
    }
}

fn field_of(n: &N) -> Option<Fid> {
    match &**n {
        Field(f) => Some(*f),
        _ => None,
    }
}

impl Resolver<'_> {
    fn beside(&mut self, how: &str, dims: Vec<N>) -> Res<Vec<N>> {
        let local = self.b.fields[self.f].local.clone();
        let mut found: Vec<BTreeSet<&str>> = Vec::new();
        let mut place = "";
        for w in self.b.xml.all("worksheets/worksheet") {
            let Some(table) = w.one("table") else { continue };
            let all = table.iter("column-instance");
            let used: HashMap<_, _> = all.iter().map(|i| (i.get("name").unwrap_or_default(), *i)).collect();
            if !used.values().any(|i| i.is("column", &local)) {
                continue;
            }
            let mut texts = vec![table.text_at("rows"), table.text_at("cols")];
            let on = table.all("panes/pane/encodings/*").into_iter().filter(|e| e.tag != "tooltip");
            texts.extend(on.filter_map(|e| e.get("column")));
            let mut on = BTreeSet::new();
            for m in re!(r"\]\.(\[(?:[^\]]|\]\])*\])").captures_iter(&texts.join(" ")) {
                let Some(i) = used.get(&m[1]) else { continue };
                if i.is("type", "quantitative") || i.is("derivation", "Attribute") {
                    continue;
                }
                if !i.is("derivation", "None") {
                    return cannot(format!("it totals with {how}, by parts of a date"));
                }
                on.insert(i.get("column").unwrap_or_default());
            }
            if found.is_empty() {
                place = w.get("name").unwrap_or_default();
            }
            found.push(on);
        }
        let Some(first) = found.first().filter(|first| found.iter().all(|x| x == *first)) else {
            return cannot(format!("it totals with {how}, which goes by what is on each sheet"));
        };
        let inner: Vec<Fid> = dims.iter().filter_map(field_of).collect();
        let mut on = Vec::new();
        for name in first {
            let d = self.resolve(name)?;
            if !field_of(&d).is_some_and(|f| inner.contains(&f)) {
                on.push(d);
            }
        }
        if how == "INCLUDE" {
            on.extend(dims);
        }
        let title = &self.b.fields[self.f].title;
        let text = format!("How '{title}' followed the fields of its sheet: it goes by those that are on {{}} now.");
        self.b.each(Affects::Known, text, place);
        Ok(on)
    }

    fn typ(&self, n: &N) -> Option<&'static str> {
        self.b.typ(n)
    }

    fn is(&self, of: &N, v: Option<&str>) -> Res<N> {
        Ok(match v {
            None => call("ISNULL", vec![of.clone()]),
            Some(v) => bin("=", of.clone(), literal(v, self.typ(of))?),
        })
    }

    fn as_text(&self, of: &N) -> N {
        match self.typ(of) {
            Some("text") => of.clone(),
            _ => call("STR", vec![of.clone()]),
        }
    }

    fn binned(&mut self, c: E) -> Res<N> {
        if c.is("class", "bin") {
            let mut read = |k, usual| F::read(c.some(k).unwrap_or(usual), self);
            let (of, size, peg) = (read("formula", "")?, read("size", "1")?, read("peg", "0")?);
            let types = (self.typ(&of), self.typ(&size));
            let (Some("integer" | "number"), Some("integer" | "number")) = types else {
                return cannot("its values cannot be put in steps");
            };
            let whole = types == (Some("integer"), Some("integer"));
            self.b.fields[self.f].ty = if whole { "integer" } else { "number" };
            let zero = peg.number() == Some(0.0);
            let from = if zero { of } else { bin("-", of, peg.clone()) };
            let steps = call("FLOOR", vec![bin("/", from, size.clone())]);
            let steps = bin("*", steps, size);
            return Ok(if zero { steps } else { bin("+", steps, peg) });
        }
        let of = self.resolve(c.get("column").unwrap_or_default())?;
        let whole = self.b.plain(field_of(&of).ok_or("it is made of a setting")?);
        let (mut cases, mut groups) = (Vec::new(), Vec::new());
        for b in c.all("bin") {
            let name = member(b.get("value")).unwrap_or_default();
            let values = b.all("value");
            let mut tests = Vec::new();
            if let Some(parts) = self.b.fields[whole].parts.clone() {
                // Names of several fields together.
                for v in values {
                    let found = re!(r#""(?:[^"\\]|\\.)*"|%null%|[^(),\s][^,)]*"#).find_iter(v.text());
                    let found: Vec<&str> = found.map(|m| m.as_str()).collect();
                    if found.len() != parts.len() {
                        return cannot("its groups are of something else");
                    }
                    let mut each = Vec::new();
                    for (p, x) in parts.iter().zip(found) {
                        each.push(self.is(&n(Field(*p)), member(Some(x)).as_deref())?);
                    }
                    tests.push(together("AND", each));
                }
            } else {
                let values: Vec<_> = values.iter().map(|v| member(Some(v.text()))).collect();
                for v in &values {
                    tests.push(self.is(&of, v.as_deref())?);
                }
                groups.push(json!({"name": name, "values": values}));
            }
            if !tests.is_empty() {
                cases.push((together("OR", tests), n(Str(name))));
            }
        }
        let rest = c.some("default").and_then(|r| member(Some(r)));
        let own = self.as_text(&of);
        if !groups.is_empty() && self.b.fields[whole].table.is_some() {
            let mut more = Map::new();
            more.insert("groups".into(), json!(groups));
            if let Some(rest) = &rest {
                more.insert("rest".into(), json!(rest));
            }
            self.b.fields[self.f].made = Some(Made { kind: "groups", of: whole, more, by: None });
        }
        self.b.fields[self.f].ty = "text";
        Ok(match cases.is_empty() {
            true => own,
            false => n(If(cases, rest.map(|r| n(Str(r))).unwrap_or(own))),
        })
    }

    fn set(&mut self, set: E) -> Res<N> {
        let inner = set.all("groupfilter");
        let [g] = inner[..] else {
            return cannot(WORKED_OUT);
        };
        if g.is("function", "level-members") {
            return Ok(n(Bool(true)));
        }
        let local = &self.b.fields[self.f].local;
        if g.is("function", "crossjoin") && !re!(r"^\[(Action|Tooltip) \(").is_match(local) {
            let mut parts = Vec::new();
            for k in &g.kids {
                if !k.is("function", "level-members") {
                    return cannot(WORKED_OUT);
                }
                parts.push(self.resolve(k.get("level").unwrap_or_default())?);
            }
            let texts: Vec<N> = parts.iter().map(|p| self.as_text(p)).collect();
            let comma = n(Str(", ".into()));
            let all = texts.into_iter().reduce(|a, b| bin("+", bin("+", a, comma.clone()), b));
            let all = all.ok_or(WORKED_OUT)?;
            let field = &mut self.b.fields[self.f];
            field.parts = Some(parts.iter().filter_map(field_of).collect());
            field.ty = "text";
            return Ok(all);
        }
        self.within(g, true)
    }

    /// Whether something is in a set. `only` if that is all there is to the
    /// field.
    fn within(&mut self, g: E, only: bool) -> Res<N> {
        let how = g.get("function").unwrap_or_default();
        let kids = g.all("groupfilter");
        if how == "level-members" {
            return Ok(n(Bool(true)));
        }
        if how == "reference" {
            return self.resolve(g.get("field").unwrap_or_default());
        }
        if let ("end", [order]) = (how, &kids[..])
            && order.is("function", "order")
        {
            return self.first_of(g, order, only);
        }
        let got = members(g);
        if matches!(how, "union" | "intersection" | "except")
            && kids.len() > 1
            && kids.iter().any(|k| !k.is("function", "member"))
            && got.is_none()
        {
            let mut out: Option<N> = None;
            for k in &kids {
                let e = self.within(k, false)?;
                out = Some(match (out, how) {
                    (None, _) => e,
                    (Some(out), "union") => bin("OR", out, e),
                    (Some(out), "intersection") => bin("AND", out, e),
                    (Some(out), _) => bin("AND", out, n(Not(e))),
                });
            }
            for k in kids.iter().filter(|k| k.is("function", "reference")) {
                if self.b.fields[self.f].level.is_none() {
                    let of = self.resolve(k.get("field").unwrap_or_default())?;
                    self.b.fields[self.f].level = field_of(&of).and_then(|f| self.b.fields[f].level);
                }
            }
            return out.ok_or_else(|| WORKED_OUT.into());
        }
        let (level, values, out) = got.ok_or(WORKED_OUT)?;
        let of = self.resolve(level.unwrap_or_default())?;
        let whole = field_of(&of).ok_or(WORKED_OUT)?;
        self.b.fields[self.f].level = Some(whole);
        if only && !out && self.b.sources[self.s].live && self.b.fields[whole].ast.is_none() {
            let more = [("values".to_string(), json!(values))].into_iter().collect();
            self.b.fields[self.f].made = Some(Made { kind: "set", of: whole, more, by: None });
        }
        let mut tests = Vec::new();
        for v in &values {
            tests.push(self.is(&of, v.as_deref())?);
        }
        let e = together("OR", tests);
        Ok(if out { n(Not(e)) } else { e })
    }

    /// The largest or smallest of something.
    fn first_of(&mut self, g: E, order: E, only: bool) -> Res<N> {
        let all = order.iter("groupfilter");
        let level = all.iter().find(|k| k.is("function", "level-members")).and_then(|k| k.get("level"));
        let by = F::read(order.get("expression").unwrap_or_default(), self)?;
        let count = F::read(g.get("count").unwrap_or_default(), self)?;
        let title = self.b.fields[self.f].title.clone();
        for held in self.b.held(&count) {
            self.b.each(Affects::Use, stays(&held), &title);
        }
        let count = self.b.frozen(&count).number().map(|c| c as i64);
        let (Some(level), Some(count)) = (level, count.filter(|c| *c >= 1)) else {
            return cannot(WORKED_OUT);
        };
        let of = self.resolve(level)?;
        let whole = field_of(&of).ok_or(WORKED_OUT)?;
        let lowest = order.is("direction", "ASC") != g.is("end", "bottom");
        self.b.fields[self.f].level = Some(whole);
        if let Call(name, args) = &*by
            && let Some(total) = simple(name)
            && let [arg] = &args[..]
            && let Some(measured) = field_of(arg)
            && only
            && self.b.fields[whole].ast.is_none()
            && self.b.fields[measured].ast.is_none()
        {
            let mut more = Map::new();
            more.insert(if lowest { "smallest" } else { "largest" }.into(), json!(count));
            more.insert("total".into(), json!(total));
            self.b.fields[self.f].made = Some(Made { kind: "set", of: whole, more, by: Some(measured) });
        }
        Ok(n(Top(of, by, count, lowest)))
    }
}

const WORKED_OUT: &str = "it is a set that is worked out";

/// One SELECT, and what it needs to read from.
pub struct Query {
    s: Option<Sid>,
    base: Option<Tid>,
    used: Vec<Tid>,
    extra: Vec<String>,
}

const APART: &str = "it uses tables that do not go together one to one";

impl Query {
    pub fn new(s: Option<Sid>, base: Option<Tid>) -> Self {
        Query { s, base, used: base.into_iter().collect(), extra: Vec::new() }
    }

    fn alias(&self, b: &Book, t: Tid) -> Res<String> {
        let at = self.s.and_then(|s| b.sources[s].tables.iter().position(|x| *x == t));
        Ok(format!("t{}", at.ok_or(APART)?))
    }

    pub fn column(&mut self, b: &Book, f: Fid) -> Res<String> {
        let t = b.fields[f].table.ok_or("there is no table")?;
        if !self.used.contains(&t) {
            self.used.push(t);
        }
        Ok(format!("{}.{}", self.alias(b, t)?, ident(b.fields[f].column.as_deref())))
    }

    /// A total of its own, for each of something.
    pub fn fixed(&mut self, b: &mut Book, of: &N, dims: &[N], e: &N) -> Res<String> {
        let nowhere = "it is a total of nothing";
        let s = self.s.ok_or(nowhere)?;
        let used = b.tables_of(of);
        let base = match used.is_empty() {
            true => self.base.ok_or(nowhere)?,
            false => b.many(s, &used)?,
        };
        let mut q = Query::new(self.s, Some(base));
        let what = F::sql(b, &mut q, e)?;
        if dims.is_empty() {
            let text = format!("SELECT {what} {}", q.from(b)?);
            let got = b.scalar(s, &text).map_err(not_worked_out)?;
            let got = as_tree(&got, b.typ(e))?;
            return F::sql(b, self, &got);
        }
        let mut by = Vec::new();
        for (i, d) in dims.iter().enumerate() {
            by.push(format!("{} AS d{i}", F::sql(b, &mut q, d)?));
        }
        // First, as these can need others that have to be joined before.
        let mut mine = Vec::new();
        for d in dims {
            mine.push(F::sql(b, self, d)?);
        }
        let name = format!("x{}", self.extra.len());
        let group: Vec<_> = (1..=dims.len()).map(|i| i.to_string()).collect();
        let (by, group, from) = (by.join(", "), group.join(", "), q.from(b)?);
        let on = mine.iter().enumerate().map(|(i, m)| format!("{name}.d{i} IS NOT DISTINCT FROM {m}"));
        let on = on.collect::<Vec<_>>().join(" AND ");
        self.extra.push(format!("LEFT JOIN (SELECT {by}, {what} AS v {from} GROUP BY {group}) {name} ON {on}"));
        Ok(format!("{name}.v"))
    }

    pub fn from(&self, b: &Book) -> Res<String> {
        let (Some(s), Some(base)) = (self.s, self.base) else {
            return cannot("it is a total of nothing");
        };
        let mut out = format!("FROM {} {}", b.tables[base].key, self.alias(b, base)?);
        let (mut walked, mut joined) = (vec![base], vec![base]);
        let mut at = 0;
        while let Some(&x) = walked.get(at) {
            at += 1;
            for l in b.sources[s].links.iter().filter(|l| l.a == x && l.one) {
                if walked.contains(&l.b) {
                    continue;
                }
                walked.push(l.b);
                let there = b.reach(s, l.b);
                let inner = b.sources[s].kinds.get(&(l.a, l.b)).is_some_and(|k| k == "inner");
                // That leaves out rows, whether or not anything of it is asked for.
                if !inner && !self.used.iter().any(|t| there.contains(t)) {
                    continue;
                }
                let (a, c) = (self.alias(b, l.a)?, self.alias(b, l.b)?);
                let column = |f: Fid| ident(b.fields[f].column.as_deref());
                let on = l.keys.iter().map(|(x, y)| format!("{a}.{} = {c}.{}", column(*x), column(*y)));
                let on = on.collect::<Vec<_>>().join(" AND ");
                let how = if inner { "JOIN" } else { "LEFT JOIN" };
                out += &format!(" {how} {} {c} ON {on}", b.tables[l.b].key);
                joined.push(l.b);
            }
        }
        if self.used.iter().any(|t| !joined.contains(t)) {
            return cannot(APART);
        }
        for more in &self.extra {
            out = format!("{out} {more}");
        }
        Ok(out)
    }
}

/// Which field a formula is written for.
#[derive(Clone, Copy)]
pub struct W {
    pub s: Sid,
    pub f: Fid,
}

/// How a value is written where it stands alone.
pub fn plain_text(v: &Node) -> String {
    match v {
        Int(v) => v.to_string(),
        Num(v) => F::shown(*v),
        Str(v) | Date(v) => v.clone(),
        Bool(true) => "True".into(),
        Bool(false) => "False".into(),
        _ => "None".into(),
    }
}

fn as_tree(v: &N, ty: Option<&str>) -> Res<N> {
    let number = v.number();
    Ok(match (&**v, ty, number) {
        (Null | Bool(_), ..) => v.clone(),
        (_, Some("date" | "date_time"), _) => {
            let text: String = plain_text(v).chars().take(19).collect();
            return F::date_of(&text);
        }
        (_, Some("number"), Some(v)) => n(Num(v)),
        (Int(_), Some("integer"), _) => v.clone(),
        (_, Some("integer"), Some(v)) => n(Int(v as i64)),
        _ => n(Str(plain_text(v))),
    })
}

pub fn literal(v: &str, ty: Option<&str>) -> Res<N> {
    let number = || float(v).ok_or_else(|| format!("'{v}' is not a number"));
    Ok(match ty {
        Some("number") => n(Num(number()?)),
        Some("integer") => n(Int(number()? as i64)),
        Some("yes_no") => n(Bool(v.eq_ignore_ascii_case("true"))),
        Some("date" | "date_time") => return F::date_of(v),
        _ => n(Str(v.into())),
    })
}

/// A value in a filter. None for a blank.
pub fn member(text: Option<&str>) -> Option<String> {
    let text = text.filter(|t| *t != "%null%")?;
    Some(match text.strip_prefix('"') {
        Some(rest) => rest.strip_suffix('"').unwrap_or(rest).replace("\\\"", "\"").replace("\"\"", "\""),
        None => text.trim_matches('#').into(),
    })
}

pub type Members = (Option<&'static str>, Vec<Option<String>>, bool);

/// The field, the values and whether they are left out, if it is a list.
pub fn members(g: E) -> Option<Members> {
    let how = g.get("function")?;
    if how == "member" {
        return Some((g.get("level"), vec![member(g.get("member"))], false));
    }
    let inner = g.all("groupfilter");
    let kids: Vec<_> = inner.iter().map(|k| members(k)).collect();
    if how == "union" {
        let kids = kids.into_iter().collect::<Option<Vec<_>>>()?;
        let level = kids.first()?.0;
        let alike = kids.iter().all(|k| !k.2 && k.0 == level);
        return alike.then(|| (level, kids.into_iter().flat_map(|k| k.1).collect(), false));
    }
    if let ("except", [all, _], [_, Some((level, values, false))]) = (how, &inner[..], &kids[..])
        && all.is("function", "level-members")
    {
        return Some((*level, values.clone(), true));
    }
    None
}
