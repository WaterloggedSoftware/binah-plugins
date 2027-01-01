//! What a sheet or page had that is not brought over and that nothing else
//! says. It is easy to lose something without a word, and worse than losing it.

use crate::data::{Affects, State};
use crate::re;
use crate::sheets::{O, P, Pane, Sheets, first_ref, list, pair, pushed, refs};
use crate::{looks, words};
use crate::xml::E;
use indexmap::{IndexMap, IndexSet};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub fn listed<T: AsRef<str>>(names: impl IntoIterator<Item = T>) -> String {
    let names: IndexSet<String> = names.into_iter().map(|n| format!("'{}'", n.as_ref())).collect();
    let names: Vec<String> = names.into_iter().collect();
    match &names[..] {
        [] => String::new(),
        [one] => one.clone(),
        [all @ .., last] => format!("{} and {last}", all.join(", ")),
    }
}

/// The fields on everything but the shelves, some of which hold several.
pub fn on_marks(o: &O) -> Vec<&Value> {
    let marks = o["marks"].as_object().into_iter().flat_map(|m| m.values());
    let mut out = Vec::new();
    for m in marks {
        match m.as_array() {
            Some(several) => out.extend(several),
            None => out.push(m),
        }
    }
    out
}

/// All fields that a sheet shows.
pub fn shown(o: &O) -> Vec<&Value> {
    let mut out: Vec<&Value> = list(o, "columns").iter().chain(list(o, "rows")).collect();
    out.extend(on_marks(o));
    out
}

/// The same, to change them.
pub fn everywhere(o: &mut O) -> Vec<&mut Value> {
    let mut out = Vec::new();
    for (key, v) in o.iter_mut() {
        match &**key {
            "columns" | "rows" => out.extend(v.as_array_mut().into_iter().flatten()),
            "marks" => {
                for m in v.as_object_mut().into_iter().flat_map(|m| m.values_mut()) {
                    if m.is_array() {
                        out.extend(m.as_array_mut().into_iter().flatten());
                    } else {
                        out.push(m);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Whether a label says more than one value does.
fn worded(e: E) -> bool {
    let text: String = e.iter("run").iter().map(|r| r.text()).collect();
    let text = text.replace('Æ', "");
    let own = re!(r"(?s)<\[.*?\]>|<Sheet [^>]*>").replace_all(&text, "");
    re!(r"\w").is_match(&own) || text.matches("<[").count() > 1
}

/// All texts in something.
fn texts(v: &Value, out: &mut String) {
    match v {
        Value::String(t) => {
            out.push_str(t);
            out.push('\n');
        }
        Value::Array(all) => all.iter().for_each(|v| texts(v, out)),
        Value::Object(all) => all.values().for_each(|v| texts(v, out)),
        _ => {}
    }
}

/// `o` is the sheet as it was brought over.
pub fn of_sheet(s: &mut Sheets, w: E, o: &mut O, panes: &[Pane]) {
    let name = &o["name"].as_str().unwrap_or_default().to_string();
    if o.contains_key("rings") {
        if !list(o, "rows").iter().any(|p| p["colored"] == true) {
            s.b.note(Affects::Looks, format!("The colors of the names around '{name}'."));
        }
        return;
    }
    // A size for the one searched for, where that has a picture of its own size
    // over it and nothing of the dot is seen.
    let under = panes.iter().flat_map(|p| &p.on).filter(|(t, _)| t == "size");
    let under: Vec<_> = under.map(|(_, p)| s.at(s.pills[*p].field)).collect();
    let only = o["marks"]["picture"].get("pictures_for").is_some() && under.len() > 1;
    let covered: HashSet<_> = under.into_iter().filter(|_| only).collect();
    let chart = &*o["chart"].as_str().unwrap_or_default().to_string();
    let mut shelved = list(o, "rows").iter().chain(list(o, "columns"));
    let some = |v: &Value| v.as_array().is_some_and(|l| !l.is_empty());
    let own = chart == "table" && shelved.any(|p| some(&p["column"]["text"]));
    if !o.contains_key("text") && !own && w.iter("customized-label").into_iter().any(worded) {
        s.b.each(Affects::Looks, "The wording and layout of the labels on {}.", name);
    }
    if matches!(chart, "card" | "map") || matches!(chart, "candlestick" | "table") && panes.len() > 2 {
        return;
    }
    let have: HashSet<_> = shown(o).into_iter().map(pair).collect();
    let labels = o["marks"]["label"].as_array();
    let mut label: HashSet<_> = labels.into_iter().flatten().map(pair).collect();
    // Numbers that are written on their own marks.
    let shelves = list(o, "rows").iter().chain(list(o, "columns"));
    label.extend(shelves.filter(|p| p["style"]["labels"] == "number").map(pair));
    // What was written has whatever it needs.
    let mut told = String::new();
    for key in ["text", "hover"] {
        o.get(key).into_iter().for_each(|v| texts(v, &mut told));
    }
    let hidden = |p: &Pane, tag: &str| tag == "text" && looks::labelled(p.e) == Some(false);
    let on = panes.iter().flat_map(|p| p.on.iter().filter(move |(tag, _)| !hidden(p, tag)));
    let on = on.map(|(tag, p)| (&**tag, s.at(s.pills[*p].field), *p));
    let on = on.filter(|(_, (f, t), _)| !told.contains(&words::name(&format!("{t}.{f}"))));
    let on: Vec<_> = on.collect();
    let gone = |tag: &str, f| !matches!(tag, "shape" | "lod" | "text") && !have.contains(f) && !covered.contains(f);
    let mut lost: Vec<_> = on.iter().filter(|(tag, f, _)| gone(tag, f)).collect();
    if chart != "table" {
        lost.extend(on.iter().filter(|(tag, f, _)| *tag == "text" && !label.contains(f)));
        // Nothing was seen there of what the text for it leaves out.
        let tips = w.iter("customized-tooltip");
        let mut said: HashSet<(String, String)> = HashSet::new();
        for r in tips.iter().flat_map(|t| t.iter("run")).flat_map(|r| refs(r.text())) {
            said.extend(s.find(&r.text, name).map(|p| s.at(s.pills[p].field)));
        }
        lost.retain(|(tag, f, _)| *tag != "tooltip" || tips.is_empty() || said.contains(f));
        // Pointing at a mark tells them.
        {
            let mut more: IndexMap<_, _> = IndexMap::new();
            for (tag, f, p) in lost.iter().filter(|(_, f, _)| !have.contains(f)) {
                more.entry(f.clone()).or_insert((*tag, *p));
            }
            lost.retain(|(tag, f, _)| matches!(*tag, "color" | "size") || !more.contains_key(f));
            let more: Vec<P> = more.into_values().map(|(_, p)| p).collect();
            match o.get_mut("hover").map(|h| &mut h["text"]) {
                Some(Value::Array(lines)) => {
                    let line = |p: &P| json!({"text": format!("{}: {}", s.title(*p), s.said(*p))});
                    lines.extend(more.iter().map(line));
                }
                // It was to say nothing at all.
                Some(_) => {}
                None => {
                    let more: Vec<Value> = more.iter().map(|p| s.out(*p)).collect();
                    if let Some(marks) = o.get_mut("marks").and_then(Value::as_object_mut) {
                        more.into_iter().for_each(|p| pushed(marks, "tooltip", p));
                    }
                }
            }
        }
    }
    let lost: Vec<&str> = lost.into_iter().map(|(_, f, _)| &*f.0).collect();
    if !lost.is_empty() {
        s.b.each(
            Affects::Looks,
            if chart == "table" {
                "The chart showed these fields as well. There is no place for them here."
            } else {
                "The colors or sizes by these fields, of some of the marks. Pointing at a mark tells them."
            },
            format!(
                "{} on {name}",
                lost.iter().collect::<IndexSet<_>>().into_iter().copied().collect::<Vec<_>>().join(", ")
            ),
        );
    }
}

/// What a click does beyond filtering the other sheets of its page. `leads` says
/// where a click on a sheet of a page goes.
pub fn of_clicks(s: &mut Sheets, leads: &HashMap<(String, String), String>) {
    let xml = s.b.xml;
    let mut places: IndexMap<&str, HashSet<&str>> = IndexMap::new();
    for d in xml.all("dashboards/dashboard") {
        let held = d.iter("zone").into_iter().filter_map(|z| z.get("name"));
        places.insert(d.get("name").unwrap_or_default(), held.filter(|n| s.names.contains(*n)).collect());
    }
    // Which sheets follow a set, and whether before all else.
    let mut filtered: HashMap<String, HashMap<&str, bool>> = HashMap::new();
    for w in xml.all("worksheets/worksheet") {
        let name = w.get("name").unwrap_or_default();
        for f in w.all("table/view/filter") {
            if let Some(r) = first_ref(f.get("column").unwrap_or_default()).filter(|_| s.names.contains(name)) {
                filtered.entry(r.inner).or_default().insert(name, f.is("context", "true"));
            }
        }
    }
    let mut fixed: IndexMap<String, Vec<String>> = IndexMap::new();
    for a in xml.all("actions/edit-group-action") {
        let target = a.iter("param").into_iter().find(|p| p.is("name", "target-group"));
        let target = target.and_then(|p| first_ref(p.get("value").unwrap_or_default()));
        let (Some(src), Some(r)) = (a.one("source"), target) else {
            continue;
        };
        let (on, sheet) = (src.get("dashboard"), src.get("worksheet").unwrap_or_default());
        let reached = filtered.get(&r.inner).cloned().unwrap_or_default();
        let there = s.names.contains(sheet);
        if let Some(on) = on.filter(|on| there && !on.is_empty()) {
            let near = places.get(on).is_some_and(|held| held.iter().any(|h| *h != sheet && reached.contains_key(h)));
            if !near {
                s.b.only_far.insert((on.into(), sheet.into()));
            }
        }
        let lead = leads.get(&(on.unwrap_or_default().to_string(), sheet.to_string()));
        let far = places.iter().filter(|(d, held)| {
            Some(**d) != on && held.iter().any(|h| reached.contains_key(h)) && lead.is_none_or(|l| l != *d)
        });
        let far: Vec<_> = far.map(|(d, _)| *d).collect();
        if !far.is_empty() && there {
            let on = on.unwrap_or("None");
            s.b.note(
                Affects::Use,
                format!(
                    "A click on '{sheet}' on '{on}' also filtered {}. Here it only filters its own dashboard.",
                    listed(far)
                ),
            );
        }
        for o in &s.out {
            let name = o["name"].as_str().unwrap_or_default();
            if reached.get(name) != Some(&true) {
                continue;
            }
            for f in s.behind(o) {
                // Those with a formula follow it here as well.
                let field = &s.b.fields[f];
                if field.state == State::Column && field.ast.as_ref().is_some_and(|a| s.b.frozen_total(a)) {
                    fixed.entry(field.title.clone()).or_default().push(name.into());
                }
            }
        }
    }
    if !fixed.is_empty() {
        s.b.note(Affects::Numbers, format!(
            "{} followed what was clicked. Here they are always worked out from all the rows, so after a click {} can \
             show the wrong thing, or nothing.",
            listed(fixed.keys()),
            listed(fixed.values().flatten())
        ));
    }
}

pub fn of_sources(s: &mut Sheets) {
    for ds in s.b.xml.all("datasources/datasource") {
        if !s.b.named.contains_key(ds.get("name").unwrap_or_default()) {
            continue;
        }
        for c in ds.all("column") {
            let dated = matches!(c.get("datatype"), Some("date" | "datetime"));
            if let Some(first) = c.one("aliases/alias").filter(|_| dated && c.get("param-domain-type").is_none()) {
                let name = c.some("caption").or(c.get("name")).unwrap_or_default();
                let first = first.get("value").unwrap_or_default();
                s.b.note(
                    Affects::Looks,
                    format!(
                        "The names shown for values of '{name}', such as '{first}'. The values themselves show instead."
                    ),
                );
            }
        }
    }
}
