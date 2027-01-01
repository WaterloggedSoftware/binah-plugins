//! Dashboards, and the workbook as a whole.

use crate::data::{Affects, Book, Fid, Sid, State, full, plain_text};
use crate::formula::{self as F, Node, Res, children};
use crate::looks::{self, whole};
use crate::missed::{self, listed, shown};
use crate::re;
use crate::sheets::{O, Sheets, first_ref, list, pair, pushed, refs, stem};
use crate::words::{self, Lines};
use crate::xml::E;
use indexmap::{IndexMap, IndexSet};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};

/// What there is between two columns.
const GAP: i64 = 8;

type Box4 = (i64, i64, i64, i64);

fn bounds(z: E) -> Box4 {
    (whole(z, "x"), whole(z, "y"), whole(z, "w"), whole(z, "h"))
}

/// What a click does.
#[derive(Default, Clone)]
struct Does {
    /// Settings, and what they are set to.
    sets: IndexMap<String, String>,
    clears: bool,
    pointing: bool,
    goes_to: Option<String>,
}

struct Pages {
    s: Sheets,
    out: Vec<Value>,
    clicks: HashSet<(Option<&'static str>, &'static str)>,
    windows: HashMap<&'static str, &'static str>,
    /// What is on each page.
    at: IndexMap<&'static str, HashSet<&'static str>>,
    /// The settings that something still goes by.
    live: HashSet<String>,
    placed: HashSet<String>,
    dead: BTreeSet<String>,
    does: HashMap<(String, String), Does>,
    // Of the page that is being made:
    name: &'static str,
    wide: i64,
    missing: IndexMap<&'static str, usize>,
    turned: HashMap<&'static str, &'static str>,
    /// The parts that a button shows and hides.
    switched: HashSet<String>,
    /// What each part is on, from the page inwards.
    on: Vec<String>,
}

fn worksheet(b: &Book, name: &str) -> Option<E> {
    b.xml.all("worksheets/worksheet").into_iter().find(|w| w.is("name", name))
}

impl Pages {
    fn new(s: Sheets) -> Pages {
        let xml = s.b.xml;
        let mut clicks = HashSet::new();
        for a in xml.all("actions/*") {
            let src = a.one("source").filter(|_| matches!(&*a.tag, "action" | "edit-group-action"));
            if let Some((src, sheet)) = src.and_then(|src| Some((src, src.some("worksheet")?))) {
                clicks.insert((src.get("dashboard"), sheet));
            }
        }
        let mut windows = HashMap::new();
        for w in xml.all("windows/window") {
            for i in w.iter("simple-id") {
                windows.insert(i.get("uuid").unwrap_or_default(), w.get("name").unwrap_or_default());
            }
        }
        let held = |d: E| d.iter("zone").into_iter().filter_map(|z| z.some("name")).collect();
        let pages = xml.all("dashboards/dashboard").into_iter();
        // What each setting still changes, before clicks add to it.
        let live = s.out.iter().flat_map(|o| s.settings_of(o)).collect();
        Pages {
            out: Vec::new(),
            clicks,
            windows,
            at: pages.map(|d| (d.get("name").unwrap_or_default(), held(d))).collect(),
            live,
            placed: HashSet::new(),
            dead: BTreeSet::new(),
            does: HashMap::new(),
            name: "",
            wide: 0,
            missing: IndexMap::new(),
            turned: HashMap::new(),
            switched: HashSet::new(),
            on: Vec::new(),
            s,
        }
    }

    fn all(&mut self) {
        self.actions();
        for d in self.s.b.xml.all("dashboards/dashboard") {
            if d.is("type", "storyboard") {
                let name = d.get("name").unwrap_or_default();
                self.s.b.note(
                    Affects::Known,
                    format!("The story '{name}'. Its sheets and dashboards are there by themselves."),
                );
            } else {
                self.page(d);
            }
        }
        for name in self.s.empty.clone() {
            if self.placed.contains(&name) {
                continue;
            }
            let shelves = worksheet(&self.s.b, &name).map(|w| [w.text_at("table/rows"), w.text_at("table/cols")]);
            let lost = shelves.into_iter().flatten().flat_map(refs).any(|r| {
                self.s.b.named.contains_key(&r.source)
                    && !r.inner.contains("(generated)")
                    && self.set_field(&r.text).is_none()
            });
            self.s.b.note(
                Affects::Use,
                match lost {
                    true => format!("The sheet '{name}', whose fields are in none of the tables."),
                    false => format!("The sheet '{name}', which has no data on it or is only there to be clicked."),
                },
            );
        }
        for title in std::mem::take(&mut self.dead) {
            self.s.b.each(Affects::Use, "Settings that only changed something that is not here.", title);
        }
    }

    fn set_field(&self, text: &str) -> Option<Fid> {
        let r = first_ref(text)?;
        let s = *self.s.b.named.get(&r.source)?;
        self.s.b.sources[s].fields.get(&stem(&r.inner)).copied()
    }

    /// What clicks do, for each sheet of each page.
    fn actions(&mut self) {
        for a in self.s.b.xml.all("actions/*") {
            let Some((src, sheet)) = a.one("source").and_then(|src| Some((src, src.some("worksheet")?))) else {
                continue;
            };
            let given: HashMap<_, _> = a.iter("param").into_iter().map(|p| (p.get("name"), p.get("value"))).collect();
            let given = |k| given.get(&Some(k)).copied().flatten();
            let on: Vec<&str> = match src.some("dashboard") {
                Some(d) => vec![d],
                None => self.at.iter().filter(|(_, held)| held.contains(sheet)).map(|(d, _)| *d).collect(),
            };
            for d in on {
                let does = self.does.entry((d.into(), sheet.into())).or_default();
                match &*a.tag {
                    "nav-action" => does.goes_to = given("sheet").map(Into::into),
                    "edit-group-action" => does.clears = true,
                    "edit-parameter-action" => {
                        does.pointing |= a.one("activation[@type='on-hover']").is_some();
                        let target = given("target-parameter").and_then(first_ref);
                        let held = target.and_then(|r| self.s.b.params.get(&format!("[{}]", r.inner)));
                        if let Some(Node::Param(title, ..)) = held.map(|p| &**p) {
                            let from = given("source-field").unwrap_or_default();
                            does.sets.insert(title.clone(), from.into());
                        }
                    }
                    _ => {}
                }
            }
        }
        let leads = self.does.iter().filter_map(|(at, does)| Some((at.clone(), does.goes_to.clone()?)));
        missed::of_clicks(&mut self.s, &leads.collect());
    }

    fn doing(&self, name: &str) -> Option<Does> {
        self.does.get(&(self.name.to_string(), name.to_string())).cloned()
    }

    fn sheet_out(&mut self, name: &str) -> Option<&mut O> {
        self.s.out.iter_mut().find(|o| o["name"] == name)
    }

    /// Have a sheet do what a click on it did.
    fn clicked(&mut self, o: &mut Value, name: &str) {
        let does = self.doing(name).unwrap_or_default();
        if let Some(to) = does.goes_to.filter(|to| self.at.contains_key(&**to)) {
            o["goes_to"] = json!(to);
        }
        for (title, from) in does.sets {
            if !self.live.contains(&title) {
                self.dead.insert(title);
                continue;
            }
            let f = self.set_field(&from).filter(|f| self.s.b.fields[*f].settled() && !self.s.b.totals(*f));
            let Some(f) = f else {
                self.s.b.note(Affects::Use, format!("On '{}', a click on '{name}' that changes '{title}'.", self.name));
                continue;
            };
            // What was clicked is known by what is on the sheet.
            let own = self.s.at(f);
            let mut pill = self.s.here(f);
            pill["total"] = json!("none");
            let mut hide = false;
            if let Some(out) = self.sheet_out(name)
                && !shown(out).into_iter().any(|p| pair(p) == own)
            {
                if out["chart"] == "table" {
                    pushed(out, "rows", pill);
                    hide = true;
                } else if let Some(marks) = out.get_mut("marks").and_then(Value::as_object_mut) {
                    pushed(marks, "detail", pill);
                }
            }
            if hide {
                let text = format!("A way to hide '{}' on {{}}. It is only there because a click uses it.", own.0);
                self.s.b.each(Affects::Known, text, name);
            }
            o["sets"][title] = json!(own.0);
        }
        if does.pointing && o.get("sets").is_some() {
            o["pointing"] = json!(true);
        }
    }

    /// The fields that clicks filter other sheets of a page by, but not this one.
    fn unfiltered(&self, name: &str) -> Vec<Value> {
        let held = &self.at[self.name];
        let (mut own, mut others) = (HashSet::new(), BTreeSet::new());
        for w in self.s.b.xml.all("worksheets/worksheet") {
            let columns = w.all("table/view/filter").into_iter().filter_map(|f| f.get("column"));
            if w.is("name", name) {
                own.extend(columns);
            } else if held.contains(w.get("name").unwrap_or_default()) {
                others.extend(columns);
            }
        }
        let mut out: IndexSet<(String, String)> = IndexSet::new();
        for column in others.into_iter().filter(|c| !own.contains(c)) {
            let level = first_ref(column).and_then(|r| {
                let s = &self.s.b.sources[*self.s.b.named.get(&r.source)?];
                let set = s.sets.get(&format!("[{}]", r.inner))?;
                let level = set.iter("groupfilter").into_iter().find_map(|g| g.get("level"))?;
                Some(self.s.b.plain(*s.fields.get(level)?))
            });
            if let Some(f) = level.filter(|f| self.s.b.fields[*f].settled())
                && out.insert(self.s.at(f))
            {
                // Of a column that was worked out from it nobody could tell.
                out.extend(self.said_by_clicks(f));
            }
        }
        out.into_iter().map(|(f, t)| json!({"field": f, "table": t})).collect()
    }

    /// The columns worked out from a field that a click filters by, too.
    fn said_by_clicks(&self, f: Fid) -> Vec<(String, String)> {
        let mut used = HashSet::new();
        for o in &self.s.out {
            if !self.clicks.iter().any(|(_, sheet)| o["name"] == *sheet) {
                continue;
            }
            used.extend(shown(o).into_iter().map(pair));
            for c in self.s.behind(o) {
                used.extend(self.s.b.spoken_of(c).into_iter().map(|g| self.s.at(g)));
            }
        }
        let tables = self.s.b.named.values().flat_map(|s| &self.s.b.sources[*s].tables);
        let made = tables.flat_map(|t| &self.s.b.tables[*t].made).filter(|(_, tree)| comes_from(&self.s.b, tree, f));
        made.map(|(g, _)| self.s.at(*g)).filter(|own| used.contains(own)).collect()
    }

    /// The value of a field that is the same everywhere.
    fn same_value(&mut self, f: Option<Fid>) -> Option<F::N> {
        let field = &self.s.b.fields[f?];
        let ast = field.ast.clone().filter(|_| field.why.is_none())?;
        self.s.b.constant(&ast).then(|| self.s.b.value(&ast).ok())?
    }

    /// What a sheet that is only there to be clicked says.
    fn words_on(&mut self, name: &str, w: E) -> String {
        let runs = w.iter("customized-label").into_iter().flat_map(|e| e.iter("run"));
        let text: String = runs.map(|r| r.text().replace('Æ', " ")).collect();
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if !text.is_empty() && first_ref(&text).is_none() {
            return text;
        }
        for place in ["table/rows", "table/cols"] {
            for r in refs(w.text_at(place)) {
                if let Some(v) = self.same_value(self.set_field(&r.text)) {
                    let said = plain_text(&v).split_whitespace().collect::<Vec<_>>().join(" ");
                    if re!(r"\w").is_match(&said) {
                        return said;
                    }
                }
            }
        }
        name.into()
    }

    /// A button, or the setting itself, for a sheet only there to be clicked.
    fn instead(&mut self, name: &str) -> Option<Value> {
        let does = self.doing(name)?;
        let w = worksheet(&self.s.b, name)?;
        let (mut sets, mut open) = (O::new(), Vec::new());
        for (title, from) in &does.sets {
            if !self.live.contains(title) {
                self.dead.insert(title.clone());
                continue;
            }
            match self.same_value(self.set_field(from)) {
                Some(v) => drop(sets.insert(title.clone(), json!(v.json()))),
                None => open.push(title),
            }
        }
        if sets.is_empty() && !does.clears {
            if !does.sets.is_empty() {
                self.placed.insert(name.into());
            }
            // It looked like buttons, being a sheet with a mark for each value.
            let first = open.first()?;
            let title = w.one("layout-options/title").map(|title| {
                let how = Lines { on: self.on.last().map(|o| &**o), exact: true, ..Default::default() };
                how.of(title, |_| None).0
            });
            let title = title.unwrap_or_default();
            let mut tile = json!({"parameter": first, "buttons": true, "titled": title.is_empty()});
            if title.is_empty() {
                return Some(tile);
            }
            tile["share"] = json!(2);
            return Some(json!({"stacked": [{"text": title, "share": 1}, tile]}));
        }
        self.placed.insert(name.into());
        let mut o = json!({"button": self.words_on(name, w), "sets": sets, "clears": does.clears});
        if let Some(look) = looks::of_button(w) {
            o["look"] = Value::Object(look);
        }
        Some(o)
    }

    // -- a page ------------------------------------------------------------

    fn page(&mut self, d: E) {
        self.name = d.get("name").unwrap_or_default();
        let size = d.one("size");
        let most = |k| size.map_or(0, |s| whole(s, k));
        self.wide = Some(most("maxwidth")).filter(|w| *w != 0).unwrap_or(1200);
        let mut o = json!({"name": self.name, "floating": []});
        if size.is_some_and(|s| s.is("sizing-mode", "fixed")) {
            o["width"] = json!(most("maxwidth"));
            o["height"] = json!(most("maxheight"));
        }
        self.missing.clear();
        self.turned.clear();
        for f in d.all("style/style-rule[@element='dash-text']/format") {
            let way = match f.get("value") {
                Some("90") => "right",
                Some("-90") => "left",
                _ => continue,
            };
            if let Some(id) = f.some("id").filter(|_| f.is("attr", "text-orientation")) {
                self.turned.insert(id.rsplit('_').next().unwrap_or(id), way);
            }
        }
        let (mut look, back) = looks::of_page(d);
        if looks::titles_bold(self.s.b.xml) {
            look.insert("title_bold".into(), json!(true));
        }
        let empty: E = Box::leak(Box::default());
        let zones = d.one("zones").unwrap_or(empty);
        let all = zones.iter("zone");
        let there: HashSet<&str> = all.iter().filter_map(|z| z.get("id")).collect();
        let switched = all.iter().filter_map(|z| z.one("button")).flat_map(switches);
        self.switched = switched.filter(|id| there.contains(&**id)).collect();
        let named: Vec<E> = all.iter().copied().filter(|z| z.some("name").is_some()).collect();
        if !named.is_empty() && named.iter().all(|z| looks::edge(z) == Some("none")) {
            look.insert("border".into(), json!(false));
        }
        o["look"] = Value::Object(look);
        self.on = vec![back];
        if let Some(along) = looks::strips(zones) {
            o["strips"] = along;
        }
        let tops = zones.all("zone");
        let layout = tops.first().and_then(|z| self.part(z));
        let mut floating = Vec::new();
        for z in tops.iter().skip(1) {
            if z.is("hidden-by-user", "true") || !z.all("zone").is_empty() {
                self.apart(z, &mut floating);
                continue;
            }
            let Some(mut p) = self.part(z) else { continue };
            let (mut x, mut y, mut w, h) = bounds(z);
            let text = p.get("text").is_some();
            if text && looks::of_zone(z).is_none() {
                p["see_through"] = json!(true);
                (x, y) = self.beside_axis(&all, (x, y, w, h));
            }
            if text && p.get("turned").is_none() {
                // Room for what is kept free around text here.
                (x, w) = (x - 800, w + 1600);
            }
            p["at"] = [x, y, w, h].iter().map(|v| *v as f64 / 100_000.0).collect();
            floating.push(p);
        }
        if let Some(mut layout) = layout {
            // Empty room that something floats in is there for that.
            let filled =
                tops[0].iter("zone").into_iter().filter(|z| z.some("name").is_some() || z.is("type-v2", "text"));
            let filled: Vec<Box4> = filled.map(bounds).collect();
            let low = filled.iter().map(|b| b.1 + b.3).max().unwrap_or(100_000);
            let top = filled.iter().map(|b| b.1).min().unwrap_or(0);
            let under = |f: &Value| f["at"][1].as_f64().unwrap_or(0.0) * 100_000.0 >= (low - 100) as f64;
            if low < 99_000 && floating.iter().any(under) {
                layout["share"] = json!(low - top);
                let room = json!({"text": " ", "see_through": true, "share": 100_000 - low});
                layout = json!({"stacked": [layout, room]});
            }
            o["layout"] = layout;
        }
        o["floating"] = json!(floating);
        for (what, count) in std::mem::take(&mut self.missing) {
            let text = match what {
                "button" => "Buttons of dashboards.".to_string(),
                _ => format!("Parts of dashboards of the kind '{what}'."),
            };
            self.s.b.each(Affects::Use, text, format!("{count} on {}", self.name));
        }
        self.out.push(o);
    }

    /// What is in a floating group, each floating by itself: only single things
    /// can float here.
    fn apart(&mut self, z: E, floating: &mut Vec<Value>) {
        let first = floating.len();
        self.each_apart(z, floating);
        floating[first..].iter_mut().for_each(|p| self.switch(z, p));
    }

    /// Have what comes from a zone be hidden if that is, and say which button
    /// shows it.
    fn switch(&self, z: E, o: &mut Value) {
        let group = z.get("id").filter(|id| self.switched.contains(*id));
        let hidden = z.is("hidden-by-user", "true");
        if group.is_none() && !hidden {
            return;
        }
        let mut holds = false;
        for key in ["beside", "stacked"] {
            for inner in o.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
                holds = true;
                self.switch(z, inner);
            }
        }
        if holds {
            return;
        }
        if hidden {
            o["hidden"] = json!(true);
        }
        // One inside another goes by its own.
        if let Some(group) = group.filter(|_| o.get("group").is_none()) {
            o["group"] = json!(group);
        }
    }

    fn each_apart(&mut self, z: E, floating: &mut Vec<Value>) {
        let kids = z.all("zone");
        if kids.is_empty() {
            let Some(mut p) = self.part(z) else { return };
            let (x, y, w, h) = bounds(z);
            if p.get("text").is_some() && p["look"].get("background").is_none() {
                p["see_through"] = json!(true);
            }
            p["at"] = [x, y, w, h].iter().map(|v| *v as f64 / 100_000.0).collect();
            floating.push(p);
            return;
        }
        let own = looks::of_zone(z);
        let under = self.on.last().cloned().unwrap_or_default();
        self.on.push(own.clone().unwrap_or_else(|| under.clone()));
        // It comes over what is there, which would be seen between its parts.
        if let Some(own) = own.as_ref().filter(|_| z.get("id").is_some_and(|id| self.switched.contains(id))) {
            let (x, y, w, h) = bounds(z);
            let at: Value = [x, y, w, h].iter().map(|v| *v as f64 / 100_000.0).collect();
            let edge = looks::edge(z).is_some_and(|e| e != "none");
            floating.push(json!({"text": " ", "at": at, "look": {"background": own, "border": edge}}));
        }
        let first = floating.len();
        kids.into_iter().for_each(|k| self.apart(k, floating));
        self.on.pop();
        if let Some(own) = own.filter(|own| *own != under) {
            for p in &mut floating[first..] {
                self.paint(p, &own);
                if let Some(p) = p.as_object_mut() {
                    p.remove("see_through");
                }
            }
        }
    }

    /// What a text shows in place of a setting: its value, as it is at the time
    /// if anything can change it.
    fn setting_in_text(&mut self, text: &str) -> Option<String> {
        let r = first_ref(text).filter(|r| r.source == "Parameters")?;
        let Node::Param(title, _, now) = &**self.s.b.params.get(&format!("[{}]", r.inner))? else {
            return None;
        };
        if self.live.contains(title) {
            self.s.b.used.insert(title.clone());
            return Some(format!("{{{}}}", words::name(&format!("Parameters.{title}"))));
        }
        let now = now.json()?;
        let choices = self.s.b.settings.get(title).and_then(|o| o.get("choices")?.as_array());
        let named = choices.into_iter().flatten().find(|c| c.get("value") == Some(&now));
        let text = match named.map_or(&now, |c| &c["name"]) {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        // A brace would begin a formula.
        Some(text.replace('{', "{{"))
    }

    /// Where a text goes that lies on a chart. The name of an axis is above the
    /// chart here, not beside it.
    fn beside_axis(&self, zones: &[E], (mut x, mut y, w, _): Box4) -> (i64, i64) {
        let middle = x as f64 + w as f64 / 2.0;
        for c in zones {
            let (cx, cy, cw, ch) = bounds(c);
            let sheet = self.s.out.iter().find(|o| c.is("name", o["name"].as_str().unwrap_or_default()));
            let axes = sheet.is_some_and(|o| o["chart"] == "scatter" || o["chart"] == "line");
            let on = cx as f64 <= middle && middle <= (cx + cw) as f64 && cy <= y && y <= cy + ch;
            if axes && on {
                if y as f64 <= cy as f64 + ch as f64 / 4.0 {
                    y += 2400;
                }
                // Nor over the numbers of the axis, which take more room here.
                x += if middle < cx as f64 + cw as f64 / 2.0 { 3000 } else { -1200 };
                break;
            }
        }
        (x, y)
    }

    /// A zone and what is in it. None if nothing is left of it.
    fn part(&mut self, z: E) -> Option<Value> {
        let own = looks::of_zone(z);
        let under = self.on.last().cloned().unwrap_or_default();
        self.on.push(own.clone().unwrap_or_else(|| under.clone()));
        let out = self.inside(z);
        self.on.pop();
        let mut out = out?;
        self.switch(z, &mut out);
        // Of a sheet, its own is on top. What holds others gives them its.
        if let Some(own) = own.filter(|own| *own != under) {
            self.paint(&mut out, &own);
        }
        Some(out)
    }

    fn paint(&self, o: &mut Value, back: &str) {
        let mut holds = false;
        for key in ["beside", "stacked"] {
            for inner in o.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
                holds = true;
                self.paint(inner, back);
            }
        }
        let sheet = self.s.out.iter().find(|s| o.get("sheet") == Some(&s["name"]));
        let own = sheet.is_some_and(|s| s.get("look").is_some_and(|l| l.get("background").is_some()));
        if !holds && !own && o["look"].get("background").is_none() {
            o["look"]["background"] = json!(back);
        }
    }

    fn inside(&mut self, z: E) -> Option<Value> {
        let kids = z.all("zone");
        if !kids.is_empty() {
            let parts = kids.into_iter().map(|k| Some((bounds(k), self.part(k)?)));
            return arrange(parts.collect::<Vec<_>>().into_iter().flatten().collect());
        }
        match (z.get("type-v2"), z.some("name")) {
            (Some("text"), _) => return self.text(z),
            (None, Some(name)) if !self.s.names.contains(name) => return self.instead(name),
            (None, Some(name)) => {
                let mut o = json!({"sheet": name, "titled": !z.is("show-title", "false")});
                let clicked = self.clicks.contains(&(Some(self.name), name)) || self.clicks.contains(&(None, name));
                if clicked && !self.s.b.only_far.contains(&(self.name.into(), name.into())) {
                    o["filters_others"] = json!(true);
                }
                self.widths(z, name);
                self.clicked(&mut o, name);
                let out = self.unfiltered(name);
                if !out.is_empty() {
                    o["not_filtered_by"] = json!(out);
                }
                return Some(o);
            }
            (Some("filter"), _) => {
                let p = self.s.find(z.get("param").unwrap_or_default(), self.name)?;
                let table = self.s.of(p).table?;
                let mut o = self.s.here(self.s.pills[p].field);
                let source = self.s.b.named.values().find(|s| self.s.b.sources[**s].tables.contains(&table))?;
                o["source"] = json!(self.s.b.sources[*source].title);
                return Some(json!({"filter": o, "titled": !z.is("show-title", "false"), "called": called(z)}));
            }
            (Some("paramctrl"), _) => {
                let r = first_ref(z.get("param").unwrap_or_default())?;
                let held = self.s.b.params.get(&format!("[{}]", r.inner))?;
                let Node::Param(title, ..) = &**held else { return None };
                if self.live.contains(title) {
                    return Some(json!({"parameter": title, "titled": !z.is("show-title", "false"), "called": called(z)}));
                }
                self.dead.insert(title.clone());
                return None;
            }
            _ => {}
        }
        if let Some(button) = z.one("button").and_then(|b| self.button(b)) {
            return Some(button);
        }
        let picture = z.get("param").unwrap_or_default();
        let what = match z.get("type-v2") {
            Some("bitmap") if self.s.b.image(picture) => return Some(json!({"picture": picture})),
            Some("bitmap") => "picture",
            Some("dashboard-object") => "button",
            Some("web") if re!("^(?i)https?://").is_match(picture) => return Some(json!({"web": picture})),
            Some("web") => "web page",
            _ => return None,
        };
        *self.missing.entry(what).or_default() += 1;
        None
    }

    /// One that leads to something that is there, or shows and hides it.
    fn button(&mut self, b: E) -> Option<Value> {
        let shown: Vec<String> = switches(b).filter(|id| self.switched.contains(id)).collect();
        if !shown.is_empty() {
            let said = b.iter("caption").first().map_or("", |c| c.text()).trim().to_string();
            let mut o = json!({"button": said, "switches": shown});
            let pictures: Vec<&str> = b.iter("image-path").iter().map(|p| p.text().trim()).collect();
            if let Some(picture) = pictures.into_iter().find(|p| self.s.b.image(p)) {
                o["picture"] = json!(picture);
            }
            return Some(o);
        }
        let action = re!(r#"^tabdoc:goto-sheet window-id="(.*?)""#).captures(b.get("action")?)?;
        let to = *self.windows.get(&action[1])?;
        if !self.at.contains_key(to) && !self.s.names.contains(to) {
            return None;
        }
        let said = b.text_at("button-visual-state/caption").split_whitespace().collect::<Vec<_>>().join(" ");
        let mut o = json!({"button": said, "goes_to": to});
        let style = b.one("button-visual-state/button-caption-font-style");
        let back = b.all("button-visual-state/format").into_iter().find(|f| f.is("attr", "background-color"));
        let back = back.and_then(|f| looks::colour(f.get("value")));
        let text = style.and_then(|s| looks::colour(s.get("fontcolor")));
        let under = back.as_deref().or(self.on.last().map(|o| &**o));
        let text = text.filter(|t| looks::readable(Some(t), under));
        let font = style.and_then(|s| looks::font(s.get("fontname")));
        let look = looks::made(&[("background", back.clone()), ("text", text), ("font", font)]);
        if !look.is_empty() {
            o["look"] = Value::Object(look);
        }
        Some(o)
    }

    /// How wide the columns of a table are. Texts right above it that go from one
    /// end to the other are its headings, and say it best.
    fn widths(&mut self, z: E, name: &str) {
        let Some(shares) = self.s.shares.remove(name) else {
            return;
        };
        let (x, y, w, _) = bounds(z);
        let pages = self.s.b.xml.all("dashboards/dashboard").into_iter();
        let zones = pages.filter(|d| d.is("name", self.name)).flat_map(|d| d.iter("zone"));
        let over = zones.filter(|t| t.is("type-v2", "text")).map(bounds);
        let over: BTreeSet<Box4> = over
            .filter(|b| (0..1500).contains(&(y - (b.1 + b.3))) && x - 50 <= b.0 && b.0 + b.2 <= x + w + 50)
            .collect();
        // A picture and the number after it are one of them.
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for (i, (_, picture)) in shares.iter().enumerate() {
            match groups.last_mut() {
                Some(last) if shares[i - 1].1 && !picture => last.push(i),
                _ => groups.push(vec![i]),
            }
        }
        let mut parts = vec![0.0; shares.len()];
        if over.len() == groups.len() && (over.iter().map(|b| b.2).sum::<i64>() - w).abs() < 500 {
            for (g, b) in groups.iter().zip(&over) {
                for (k, i) in g.iter().enumerate() {
                    let of = match (g.len(), k) {
                        (1, _) => 1.0,
                        (_, 0) => 0.4,
                        _ => 0.6,
                    };
                    parts[*i] = b.2 as f64 * of;
                }
            }
        } else {
            let all: usize = shares.iter().map(|(n, _)| n).sum();
            for (part, (n, _)) in parts.iter_mut().zip(&shares) {
                *part = (w * *n as i64) as f64 / all as f64;
            }
        }
        let wide = self.wide as f64;
        let Some(out) = self.sheet_out(name) else { return };
        for p in missed::everywhere(out) {
            if let Some(part) = p["column"]["place"].as_u64().and_then(|at| parts.get(at as usize)) {
                let width = (wide * part / 100_000.0).round_ties_even() as i64 - GAP;
                p["column"]["width"] = json!(width.max(24));
            }
        }
    }

    fn text(&mut self, z: E) -> Option<Value> {
        let read = |r: E| {
            // Small and white is there to take up room, not to be read.
            let white = r.get("fontcolor").is_some_and(|c| c.eq_ignore_ascii_case("#ffffff"));
            match white && looks::number_of(r.some("fontsize")).unwrap_or(10.0) < 8.0 {
                true => "\n".repeat(r.text().matches('\n').count()),
                false => r.text().into(),
            }
        };
        let on = self.on.last().cloned();
        let how = Lines { on: on.as_deref(), exact: true, ..Default::default() };
        let (out, _) = how.read(z, read, |text| self.setting_in_text(text));
        if out.iter().all(|l| words::plain(l).trim().is_empty()) {
            return None;
        }
        let mut o = json!({"text": out});
        if let Some(way) = z.get("id").and_then(|id| self.turned.get(id)) {
            o["turned"] = json!(way);
        }
        Some(o)
    }
}

/// The zones that a button shows and hides.
fn switches(b: E) -> impl Iterator<Item = String> + use<> {
    let action = b.text_at("toggle-action");
    let ids = re!(r"zone-ids=\[([0-9, ]*)\]").captures(action).map_or(String::new(), |m| m[1].to_string());
    let ids: Vec<String> = ids.split(',').map(|id| id.trim().to_string()).filter(|id| !id.is_empty()).collect();
    ids.into_iter()
}

/// Lay out boxes by cutting between them, one way and then the other.
fn arrange(mut parts: Vec<(Box4, Value)>) -> Option<Value> {
    if parts.len() < 2 {
        return parts.pop().map(|(_, p)| p);
    }
    for (name, side) in [("beside", 0), ("stacked", 1)] {
        let at = |b: &Box4| if side == 0 { (b.0, b.2) } else { (b.1, b.3) };
        let mut sorted = parts.clone();
        sorted.sort_by_key(|(b, _)| at(b).0);
        let mut groups: Vec<Vec<(Box4, Value)>> = Vec::new();
        let mut end = 0;
        for p in sorted {
            let (from, long) = at(&p.0);
            match groups.last_mut() {
                Some(last) if (from as f64) < end as f64 - long as f64 * 0.02 - 1.0 => last.push(p),
                _ => groups.push(vec![p]),
            }
            end = end.max(from + long);
        }
        if groups.len() < 2 {
            continue;
        }
        let mut out = Vec::new();
        for g in groups {
            let from = g.iter().map(|(b, _)| at(b).0).min().unwrap_or(0);
            let to = g.iter().map(|(b, _)| at(b).0 + at(b).1).max().unwrap_or(0);
            let mut inner = arrange(g)?;
            inner["share"] = json!((to - from).max(1));
            out.push(inner);
        }
        return Some(json!({ name: out }));
    }
    // On top of each other: below each other is the next best.
    for (b, p) in &mut parts {
        p["share"] = json!(if b.3 == 0 { 1 } else { b.3 });
    }
    let all: Vec<Value> = parts.into_iter().map(|(_, p)| p).collect();
    Some(json!({"stacked": all}))
}

fn comes_from(b: &Book, tree: &Node, f: Fid) -> bool {
    match tree {
        Node::Field(g) => *g == f || b.fields[*g].ast.as_ref().is_some_and(|a| comes_from(b, a, f)),
        _ => children(tree).into_iter().any(|c| comes_from(b, c, f)),
    }
}

impl Sheets {
    /// The calculated fields that what a sheet shows comes from, and columns that
    /// were worked out for them.
    pub fn behind(&self, o: &O) -> Vec<Fid> {
        let filters = list(o, "filters");
        self.behind_all(shown(o).into_iter().chain(filters))
    }

    fn behind_all<'a>(&self, all: impl Iterator<Item = &'a Value>) -> Vec<Fid> {
        let mut used = HashSet::new();
        for p in all {
            used.insert(pair(p));
            if let Some(by) = p.get("sort_by").filter(|by| by.get("field").is_some()) {
                used.insert(pair(by));
            }
            if let Some(by) = p["top"]["by"].as_str() {
                used.insert((by.into(), pair(p).1));
            }
        }
        let fields = self.b.named.values().flat_map(|s| self.b.sources[*s].fields.values().copied());
        let there = fields.filter(|f| self.b.fields[*f].table.is_some() && used.contains(&self.at(*f)));
        let mut waiting: Vec<Fid> = there.collect();
        let mut out = IndexSet::new();
        while let Some(f) = waiting.pop() {
            if self.b.fields[f].ast.is_some() && out.insert(f) && self.b.fields[f].state == State::Formula {
                waiting.extend(self.b.spoken_of(f));
            }
        }
        out.into_iter().collect()
    }

    fn text_of(&self, f: Fid) -> &str {
        let f = &self.b.fields[f];
        f.text.as_deref().filter(|_| f.state == State::Formula).unwrap_or_default()
    }

    /// The settings that what a sheet shows depends on.
    fn settings_of(&self, o: &O) -> HashSet<String> {
        let held = list(o, "filters").iter().filter_map(|f| f.get("parameters")?.as_object());
        let held = held.flat_map(|p| p.values()).filter_map(|t| t.as_str().map(Into::into));
        let mut out: HashSet<String> = held.collect();
        for f in self.behind(o) {
            let found = re!(r"\[Parameters\.((?:[^\]]|\]\])*)\]").captures_iter(self.text_of(f));
            out.extend(found.map(|m| m[1].replace("]]", "]")));
        }
        out
    }

    /// The fields whose totals follow the filters. In the original only some
    /// filters reach these, and here all of them do or none.
    fn reached(&mut self) -> HashSet<Fid> {
        let used: Vec<(String, Vec<Fid>)> =
            self.out.iter().map(|o| (o["name"].as_str().unwrap_or_default().into(), self.behind(o))).collect();
        let mut some = HashSet::new();
        for w in self.b.xml.all("worksheets/worksheet") {
            if w.all("table/view/filter").iter().any(|f| f.is("context", "true")) {
                some.insert(w.get("name").unwrap_or_default());
            }
        }
        let some = |name: &String| some.contains(&**name);
        let out: HashSet<Fid> = used.iter().filter(|(name, _)| some(name)).flat_map(|(_, f)| f).copied().collect();
        let mut notes: Vec<String> = Vec::new();
        for (o, (name, used)) in self.out.iter().zip(&used) {
            let total = |f: Fid| self.text_of(f).contains(F::UNFILTERED);
            let totals = used.iter().filter(|f| out.contains(*f) && total(**f));
            let totals: Vec<_> = totals.map(|f| &self.b.fields[*f].title).collect();
            // A filter by such a total comes after it here, too.
            let before = list(o, "filters").iter().any(|f| !self.behind_all([f].into_iter()).into_iter().any(total));
            if !totals.is_empty() && !some(name) && before {
                notes.push(format!(
                    "On '{name}', {} followed no filter. Here they do, as they have to elsewhere.",
                    listed(totals)
                ));
            }
        }
        notes.into_iter().for_each(|n| self.b.note(Affects::Numbers, n));
        out
    }

    fn role(&self, f: Fid) -> Option<&str> {
        self.b.fields[f].role.as_deref().filter(|r| !r.is_empty())
    }

    fn column(&mut self, f: Fid) -> O {
        let field = &self.b.fields[f];
        let o = json!({"name": field.title, "type": field.ty, "title": field.title, "hidden": field.hidden});
        let mut o = o.as_object().cloned().unwrap_or_default();
        if let Some(role @ ("dimension" | "measure")) = self.role(f) {
            o.insert("role".into(), json!(role));
        }
        self.finished(f, o)
    }

    fn finished(&mut self, f: Fid, mut o: O) -> O {
        if let Some(pictures) = self.b.pictures_of(f) {
            o.insert("pictures".into(), json!(pictures));
        }
        self.fields.add(&self.b, f, &mut o);
        o
    }

    fn calculated(&mut self, f: Fid, filtered: bool) -> O {
        let field = &self.b.fields[f];
        let mut formula = self.b.written(field.text.as_deref().unwrap_or_default(), filtered);
        let mut c = O::new();
        if let Some(made) = &field.made {
            let mut more = made.more.clone();
            more.insert("of".into(), self.here(made.of));
            if let Some(by) = made.by {
                more.insert("by".into(), self.here(by));
                more.insert("unfiltered".into(), json!(!filtered));
            }
            c.insert(made.kind.into(), Value::Object(more));
            formula.clear();
        } else if field.set.is_some() && field.ty == "yes_no" && !field.hidden {
            c.insert("names".into(), json!({"true": "In", "false": "Not in"}));
        }
        c.insert("name".into(), json!(field.title));
        c.insert("formula".into(), json!(formula));
        c.insert("hidden".into(), json!(field.hidden));
        if let Some(role) = self.role(f) {
            c.insert("role".into(), json!(role));
        }
        self.finished(f, c)
    }

    fn source(&mut self, s: Sid, filtered: &HashSet<Fid>) -> Value {
        let live = self.b.sources[s].live;
        let mut tables = Vec::new();
        for t in self.b.sources[s].tables.clone() {
            let mut columns = Vec::new();
            for f in self.b.tables[t].fields.clone() {
                let mut c = self.column(f);
                if live {
                    c.insert("name".into(), json!(self.b.fields[f].column));
                }
                columns.push(c);
            }
            for (f, _) in self.b.tables[t].made.clone() {
                columns.push(self.column(f));
            }
            let formulas = self.b.tables[t].formulas.clone();
            let formulas: Vec<O> = formulas.into_iter().map(|f| self.calculated(f, filtered.contains(&f))).collect();
            let t = &self.b.tables[t];
            let mut o = json!({"name": t.title, "title": t.title, "columns": columns, "calculated": formulas});
            if live {
                o["name"] = json!(t.name.as_deref().unwrap_or_default());
                o["file"] = json!(t.file);
                let more = t.more.iter().map(|(file, name)| match name.as_deref().filter(|n| !n.is_empty()) {
                    Some(name) => json!({"file": file, "name": name}),
                    None => json!({"file": file}),
                });
                o["more"] = more.collect();
            }
            tables.push(o);
        }
        let s = &self.b.sources[s];
        let joins = s.links.iter().map(|l| {
            let on = l.keys.iter().map(|(x, y)| json!([self.b.fields[*x].title, self.b.fields[*y].title]));
            json!({
                "left": self.b.tables[l.a].title,
                "right": self.b.tables[l.b].title,
                "kind": s.kinds.get(&(l.a, l.b)).map_or("left", |k| k),
                "on": on.collect::<Vec<_>>(),
            })
        });
        let levels = s.levels.iter().map(
            |(name, fields)| json!({"name": name, "fields": fields.iter().map(|f| self.here(*f)).collect::<Vec<_>>()}),
        );
        json!({
            "name": s.title,
            "settings": {"path": full(&self.b.path)},
            "tables": tables,
            "joins": joins.collect::<Vec<_>>(),
            "hierarchies": levels.collect::<Vec<_>>(),
            // What is in the file does not change by itself.
            "extract": !s.live,
        })
    }
}

/// A whole workbook, as the application reads it.
pub fn describe(b: Book) -> Res<Value> {
    let mut sheets = Sheets::new(b);
    sheets.all()?;
    let mut pages = Pages::new(sheets);
    pages.all();
    let Pages { mut s, out: dashboards, .. } = pages;
    let filtered = s.reached();
    let mut sources = Vec::new();
    for at in s.b.named.values().copied().collect::<Vec<_>>() {
        sources.push(s.source(at, &filtered));
        for f in s.b.sources[at].fields.values().copied().collect::<Vec<_>>() {
            let field = &s.b.fields[f];
            let Some(why) = field.why.as_ref().filter(|_| field.ast.is_some() && field.set.is_none()) else {
                continue;
            };
            let said = format!("'{}': {why}.", field.title);
            // Not again, if a sheet that it is on said so.
            if !s.b.noted(&said) {
                s.b.note(Affects::Numbers, format!("The calculated field {said}"));
            }
        }
    }
    missed::of_sources(&mut s);
    s.b.note(Affects::Known, "Lines, borders, spacing and text sizes: they are like those of other sheets here.");
    for name in std::mem::take(&mut s.fields.dates) {
        s.b.each(Affects::Looks, "The way that some dates were written on {}.", &name);
    }
    let all = s.b.named.values().flat_map(|at| s.b.sources[*at].fields.values());
    let texts: String = all.map(|f| s.text_of(*f)).collect();
    let needed =
        s.b.settings.iter().filter(|(title, _)| {
            s.b.used.contains(*title) || texts.contains(&words::name(&format!("Parameters.{title}")))
        });
    let mut needed: Vec<Value> = needed.map(|(_, o)| o.clone()).collect();
    for o in &mut needed {
        // Its choices are what a field has at the time.
        let of = o["name"].as_str().and_then(|title| s.b.lists.get(title)).and_then(|of| first_ref(of));
        let found = of.and_then(|r| {
            let source = &s.b.sources[*s.b.named.get(&r.source)?];
            let field = *source.fields.get(&format!("[{}]", r.inner))?;
            s.b.fields[field].settled().then(|| (s.here(field), source.title.clone()))
        });
        if let Some((mut list, source)) = found {
            list["source"] = json!(source);
            o["list_from"] = list;
        }
    }
    Ok(json!({
        "title": s.b.path.file_stem().unwrap_or_default().to_string_lossy(),
        "look": looks::of_book(s.b.xml),
        "parameters": needed,
        "pictures": s.b.images,
        "sources": sources,
        "sheets": s.out,
        "dashboards": dashboards,
        "left_out": s.b.said(),
        "missing": s.b.missing(),
    }))
}

/// What was written above a filter or a setting, if that is not its name.
fn called(z: E) -> Option<String> {
    let text = z.one("formatted-text").filter(|_| z.is("custom-title", "true"))?;
    let said: String = text.iter("run").iter().map(|r| r.text()).collect();
    // A field in it is not known by then.
    Some(said.trim().replace('\u{c6}', "")).filter(|t| !t.is_empty() && !t.contains('<'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_in_a_floating_group_floats_by_itself() {
        let zone = |id: u8, more: &str, text: &str| {
            format!(
                "<zone id='{id}' type-v2='text' x='{id}0000' y='0' w='9000' h='9000' {more}><formatted-text><run>{text}</run></formatted-text></zone>"
            )
        };
        let (first, second) = (zone(1, "", "of &lt;[Parameters].[P 1]&gt; {x}"), zone(2, "", "b"));
        let hidden = zone(3, "hidden-by-user='true'", "c");
        let xml = format!(
            "<?xml version='1.0' encoding='utf-8' ?><workbook><datasources><datasource name='Parameters'>\
             <column caption='Owner' datatype='string' name='[P 1]' param-domain-type='any' role='measure' \
             type='nominal' value='&quot;Ann&quot;'/></datasource></datasources><worksheets/><dashboards>\
             <dashboard name='Page'><zones><zone id='8' type-v2='layout-basic' x='0' y='0' w='100000' h='100000'/>\
             <zone id='9' type-v2='layout-flow' x='0' y='0' w='50000' h='9000'>{first}{second}{hidden}</zone>\
             <zone id='5' type-v2='dashboard-object' x='90000' y='0' w='2000' h='2000'><button action=''>\
             <toggle-action>tabdoc:toggle-button-click-action window-id=\"{{A}}\" zone-id=\"5\" zone-ids=[3, 77]\
             </toggle-action></button></zone></zones></dashboard></dashboards></workbook>"
        );
        let path = std::env::temp_dir().join(format!("floating group {}.twb", std::process::id()));
        std::fs::write(&path, xml).unwrap();
        let out = Book::open(&path, false).and_then(describe);
        std::fs::remove_file(&path).unwrap();
        let out = out.unwrap();
        let floating = out["dashboards"][0]["floating"].as_array().unwrap();
        assert_eq!(floating.len(), 4, "{floating:?}");
        assert!(floating[2]["hidden"] == true && floating[2]["group"] == "3" && floating[1].get("hidden").is_none());
        // Only what is there.
        assert_eq!(floating[3]["switches"], json!(["3"]));
        assert_eq!(floating[1]["at"], json!([0.2, 0.0, 0.09, 0.09]));
        // No other thing goes by the setting, so it is what it was.
        assert_eq!(words::plain(&floating[0]["text"][0]).trim(), "of Ann {{x}");
    }

    #[test]
    fn a_filter_that_is_a_field_of_yes_and_no_keeps_where_it_holds() {
        let filter = |expression: &str, member: &str| {
            format!(
                "<filter class='categorical' column='[data].[none:Open:nk]'><groupfilter expression='{expression}' \
                 function='filter'><groupfilter function='member' level='[none:Open:nk]' member='{member}'/>\
                 </groupfilter></filter>"
            )
        };
        let sheet = |name: &str, filter: String| {
            format!(
                "<worksheet name='{name}'><table><view>{filter}</view><panes><pane><mark class='Bar'/></pane></panes>\
                 <rows>[data].[none:Stage:nk]</rows><cols/></table></worksheet>"
            )
        };
        let sheets = [
            sheet("Held", filter("[Open]", "true")),
            sheet("Other", filter("[Stage] = &quot;Won&quot;", "true")),
            sheet("Never", filter("[Open]", "false")),
        ];
        let folder = std::env::temp_dir().join(format!("yes and no {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("data.csv"), "Stage\nWon\n").unwrap();
        let xml = format!(
            "<?xml version='1.0' encoding='utf-8' ?><workbook><datasources><datasource name='data' caption='Data'>\
             <connection class='federated'><named-connections><named-connection name='n'><connection class='textscan' \
             directory='{}' filename='data.csv'/></named-connection></named-connections><relation connection='n' \
             name='data.csv' table='[data#csv]' type='table'><columns header='yes' separator=','><column \
             datatype='string' name='Stage' ordinal='0'/></columns></relation></connection>\
             <column caption='Is Open' datatype='boolean' name='[Open]' role='dimension' type='nominal'><calculation \
             class='tableau' formula='[Stage] = &quot;Open&quot;'/></column></datasource></datasources>\
             <worksheets>{}</worksheets></workbook>",
            folder.display(),
            sheets.concat()
        );
        let path = folder.join("book.twb");
        std::fs::write(&path, xml).unwrap();
        let out = Book::open(&path, false).and_then(describe);
        std::fs::remove_dir_all(&folder).unwrap();
        let out = out.unwrap();
        let of = |at: usize| out["sheets"][at]["filters"].as_array().cloned().unwrap_or_default();
        assert_eq!(of(0)[0]["keep"], json!(["true"]), "{out:#}");
        assert!(of(1).is_empty() && of(2).is_empty());
        let missing = out["missing"].as_array().unwrap();
        let filters: Vec<_> = missing.iter().filter(|m| m["text"].as_str().unwrap().starts_with("A filter")).collect();
        assert_eq!(filters.len(), 1);
        assert_eq!(filters[0]["affects"], "numbers");
        assert_eq!(filters[0]["on"], json!(["Is Open on Other", "Is Open on Never"]));
    }
}
