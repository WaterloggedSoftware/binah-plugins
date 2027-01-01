//! Polygons that make up rings, as a heatmap that goes around in them.

use crate::data::{Affects, Query, Sid, Tid, plain_text};
use crate::formula::{self as F, N, Node, Res};
use crate::sheets::{P, Pane, Sheets, pair};
use crate::words;
use crate::xml::E;
use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

const MOST: usize = 200_000;

pub struct Circle {
    /// What goes around, and what the rings are.
    pub around: P,
    pub out: P,
    pub paint: Option<P>,
    pub label: Option<P>,
    /// The hole and how far it goes around.
    pub how: Value,
    /// The colour of labels.
    pub ink: Option<String>,
}

/// In turns clockwise from the top.
fn turn(x: f64, y: f64) -> f64 {
    (x.atan2(y) / std::f64::consts::TAU).rem_euclid(1.0)
}

type Span = (f64, f64);
type Key = Vec<Option<String>>;

struct Cell {
    names: Key,
    /// Where it begins and ends, around and outwards.
    ends: [Span; 2],
}

fn span(all: impl Iterator<Item = f64> + Clone) -> Span {
    (all.clone().fold(f64::INFINITY, f64::min), all.fold(f64::NEG_INFINITY, f64::max))
}

type Order = Vec<(Option<String>, Span)>;

/// The names a field has, in order of where they are, if every one has a place of
/// its own there.
fn spans(cells: &[Cell], at: usize, of: usize) -> Option<Order> {
    let mut ends: IndexMap<Option<String>, Span> = IndexMap::new();
    for c in cells {
        let (a, b) = c.ends[of];
        let span = ends.entry(c.names[at].clone()).or_insert((a, b));
        *span = (a.min(span.0), b.max(span.1));
    }
    let mut order: Order = ends.into_iter().collect();
    order.sort_by(|a, b| a.1.0.total_cmp(&b.1.0).then(a.1.1.total_cmp(&b.1.1)));
    let apart = order.windows(2).all(|w| w[0].1.1 <= w[1].1.0 + 1e-3 * w[1].1.1.max(1.0));
    (apart && order.len() > 1).then_some(order)
}

fn text(v: &N) -> Option<String> {
    (**v != Node::Null).then(|| plain_text(v))
}

/// What is asked, and who asks.
struct Asking<'a> {
    s: &'a mut Sheets,
    source: Sid,
    table: Tid,
}

impl Asking<'_> {
    /// Rows of trees, of those for which some are not blank.
    fn rows(&mut self, start: &str, what: &[N], there: &[N], end: &str) -> Res<Vec<Vec<N>>> {
        let mut q = Query::new(Some(self.source), Some(self.table));
        let mut read = |trees: &[N]| {
            let all = trees.iter().map(|t| F::sql(&mut self.s.b, &mut q, t));
            all.collect::<Res<Vec<_>>>()
        };
        let (what, there) = (read(what)?, read(there)?);
        let only: Vec<_> = there.iter().map(|t| format!("{t} IS NOT NULL")).collect();
        let only = if only.is_empty() { String::new() } else { format!(" WHERE {}", only.join(" AND ")) };
        let text = format!("SELECT {start} {} {}{only} {end}", what.join(", "), q.from(&self.s.b)?);
        self.s.b.query(self.source, &text)
    }

    fn tree(&self, p: P) -> N {
        self.s.b.ast(self.s.pills[p].field)
    }

    /// A number field that puts these names in this order, as a formula.
    fn rank(&mut self, names: &[Option<String>], field: P, there: &[N]) -> Res<Option<(String, &'static str)>> {
        let own = self.s.pills[field].field;
        for f in self.s.b.tables[self.table].fields.clone() {
            if !self.s.b.fields[f].numeric() || f == own {
                continue;
            }
            let (name, number) = (self.s.b.ast(own), self.s.b.ast(f));
            let mut there = there.to_vec();
            there.extend([name.clone(), number.clone()]);
            for (how, total) in [("min", "MIN"), ("sum", "SUM")] {
                let what = [name.clone(), F::call(total, vec![number.clone()]), F::call("MAX", vec![number.clone()])];
                let got = self.rows("", &what, &there, "GROUP BY 1")?;
                let got = got.iter().filter_map(|r| Some((text(&r[0]), (r[1].number()?, r[2].number()?))));
                let got: HashMap<_, _> = got.collect();
                let Some(values) = names.iter().map(|n| got.get(n).copied()).collect::<Option<Vec<_>>>() else {
                    continue;
                };
                if how == "min" && values.iter().any(|(low, high)| low != high) {
                    continue;
                }
                let title = words::name(&self.s.b.fields[f].title);
                for (way, sign) in [("ascending", 1.0), ("descending", -1.0)] {
                    if values.windows(2).all(|w| sign * w[0].0 < sign * w[1].0) {
                        return Ok(Some((format!("{how}({title})"), way)));
                    }
                }
            }
        }
        Ok(None)
    }
}

/// The polygons that are drawn along a path.
fn polygons(panes: &[Pane]) -> Option<&Pane> {
    panes.iter().find(|p| p.mark == "Polygon" && p.has("path"))
}

/// None if it is anything else.
pub fn found(s: &mut Sheets, name: &str, cols: &[P], rows: &[P], panes: &[Pane], source: Sid) -> Option<Circle> {
    let pane = polygons(panes)?;
    let ([across], [first, ..]) = (cols, rows) else {
        return None;
    };
    s.b.sources[source].file.as_ref()?;
    let high = s.find(pane.axis.unwrap_or_default(), name).unwrap_or(*first);
    let up = *rows.iter().find(|p| s.same(**p) == s.same(high))?;
    let table = s.of(*across).table?;
    let mut asking = Asking { s, source, table };
    worked_out(&mut asking, name, *across, up, pane, panes).ok().flatten()
}

fn worked_out(q: &mut Asking, name: &str, across: P, up: P, pane: &Pane, panes: &[Pane]) -> Res<Option<Circle>> {
    let dims = pane.on.iter().filter(|(t, p)| t == "lod" && !q.s.adds(*p) && q.s.of(*p).column.is_some());
    let dims: Vec<P> = dims.map(|(_, p)| *p).collect();
    let limit = format!("LIMIT {MOST}");
    let ends = [q.tree(across), q.tree(up)];
    let mut what = ends.to_vec();
    what.extend(dims.iter().map(|p| q.tree(*p)));
    let mut corners: IndexMap<Key, Vec<(f64, f64)>> = IndexMap::new();
    for r in q.rows("", &what, &ends, &limit)? {
        if let (Some(x), Some(y)) = (r[0].number(), r[1].number()) {
            corners.entry(r[2..].iter().map(text).collect()).or_default().push((x, y));
        }
    }
    if !(4..=20_000).contains(&corners.len()) {
        return Ok(None);
    }
    let mut cells = Vec::new();
    for (names, at) in corners {
        let turns = span(at.iter().map(|(x, y)| turn(*x, *y)));
        let outs = span(at.iter().map(|(x, y)| x.hypot(*y)));
        if turns.1 - turns.0 > 0.5 {
            return Ok(None);
        }
        cells.push(Cell { names, ends: [turns, outs] });
    }
    let Some((i, around)) = (0..dims.len()).find_map(|i| Some((i, spans(&cells, i, 0)?))) else {
        return Ok(None);
    };
    // Of names for the same rings, those that are written beside them.
    let texts = panes.iter().find(|p| p.has("text"));
    let said = texts.and_then(|t| Some((t, t.first("text")?)));
    let mut beside = HashSet::new();
    if let Some((_, said)) = said {
        let tree = q.tree(said);
        beside = q.rows("DISTINCT", &[tree], &[], &limit)?.iter().map(|r| text(&r[0])).collect();
    }
    let outs = (0..dims.len()).filter(|o| *o != i).filter_map(|o| Some((o, spans(&cells, o, 1)?)));
    let outs: Vec<(usize, Order)> = outs.collect();
    // The first of those with the most.
    let known = |c: &&(usize, Order)| c.1.iter().filter(|(n, _)| beside.contains(n)).count();
    let Some((j, out)) = outs.iter().rev().max_by_key(known).cloned() else {
        return Ok(None);
    };
    // Every one has its own place in both, or it would not be a grid.
    let grid: HashSet<_> = cells.iter().map(|c| (&c.names[i], &c.names[j])).collect();
    if grid.len() != cells.len() {
        return Ok(None);
    }
    let races: Vec<Option<String>> = around.iter().map(|(n, _)| n.clone()).collect();
    let rings: Vec<Option<String>> = out.iter().rev().map(|(n, _)| n.clone()).collect();
    let mut a = ordered(q, name, dims[i], &races, &ends, None)?;
    let r = ordered(q, name, dims[j], &rings, &ends, Some((across, up)))?;
    let (first, last) = (around[0].1, around[around.len() - 1].1);
    let gap = around[1].1.0 - first.1;
    let edge = out[out.len() - 1].1.1;
    let round = |v: f64| v.round_ties_even() as i64;
    let how = json!({
        "hole": round(100.0 * out[0].1.0 / edge),
        "around": round(360.0 * (last.1 + gap / 2.0)).clamp(90, 360),
    });
    let paint = pane.first("color");
    let mut circle = Circle { around: a, out: r, paint, label: None, how, ink: None };

    // Texts around it are the names there, and those on it its labels.
    let Some((texts, said)) = said else {
        return Ok(Some(circle));
    };
    let high = q.s.find(texts.axis.unwrap_or_default(), name).unwrap_or(up);
    let want = [across, high, said, dims[i], dims[j]].map(|p| q.tree(p));
    let mut placed = Vec::new();
    for r in q.rows("", &want, &[], &limit)? {
        if let (Some(x), Some(y), Some(t)) = (r[0].number(), r[1].number(), text(&r[2])) {
            placed.push((turn(x, y), x.hypot(y), t, text(&r[3]), text(&r[4])));
        }
    }
    let quoted = |t: &str| format!("\"{}\"", t.replace('"', "\"\""));
    let field = |q: &Asking, p: P| format!("[{}]", q.s.of(p).local.trim_matches(['[', ']']));
    let mut outer: IndexMap<Option<String>, String> = IndexMap::new();
    for (_, far, t, g, s) in &placed {
        if s.is_none() && races.contains(g) && *far > edge {
            outer.insert(g.clone(), t.clone());
        }
    }
    let differ = outer.values().collect::<HashSet<_>>().len() == outer.len();
    if outer.len() == races.iter().collect::<HashSet<_>>().len() && differ {
        let cases =
            outer.iter().map(|(k, v)| format!("WHEN {} THEN {}", quoted(k.as_deref().unwrap_or("None")), quoted(v)));
        let cases: Vec<_> = cases.collect();
        let formula = format!("CASE {} {} END", field(q, a), cases.join(" "));
        let title = format!("{} label", q.s.title(a));
        if let Some(f) = q.s.b.worked_out(q.source, &title, formula, q.table)? {
            let before = q.s.pills[a].clone();
            a = q.s.plain_pill(f);
            (q.s.pills[a].sort, q.s.pills[a].sort_by) = (before.sort, before.sort_by);
            circle.around = a;
        }
    }
    let places: HashMap<_, _> = cells.iter().map(|c| ((&c.names[i], &c.names[j]), c.ends)).collect();
    let mut on_it: IndexMap<String, Vec<(String, String)>> = IndexMap::new();
    for (at, far, t, g, s) in &placed {
        if let (Some([turns, outs]), Some(g), Some(s)) = (places.get(&(g, s)), g, s)
            && (turns.0..=turns.1).contains(at)
            && (outs.0..=outs.1).contains(far)
        {
            on_it.entry(t.clone()).or_default().push((g.clone(), s.clone()));
        }
    }
    let of = texts.first("color");
    let paints = of.and_then(|of| q.s.fields.names.get(&q.s.pills[of].field).cloned()).unwrap_or_default();
    // Which text is written in which colour.
    let mut tints: IndexMap<String, IndexSet<String>> = IndexMap::new();
    if let Some(of) = of.filter(|_| !paints.is_empty()) {
        let what = [q.tree(of), q.tree(said)];
        for r in q.rows("DISTINCT", &what, &[], &limit)? {
            if let (Some(paint), Some(t)) = (text(&r[0]).and_then(|t| paints.get(&t)?.as_str()), text(&r[1])) {
                tints.entry(t).or_default().insert(paint.into());
            }
        }
    }
    tinted(q.s, r, &rings, &tints);
    if !on_it.is_empty() && on_it.values().map(Vec::len).sum::<usize>() <= 60 {
        let base = q.s.plain_pill(q.s.pills[dims[i]].field);
        let (x, y) = (field(q, base), field(q, r));
        let cases = on_it.iter().map(|(t, at)| {
            let tests = at.iter().map(|(g, s)| format!("({x} = {} AND {y} = {})", quoted(g), quoted(s)));
            format!("{} THEN {}", tests.collect::<Vec<_>>().join(" OR "), quoted(t))
        });
        let formula = format!("IF {} END", cases.collect::<Vec<_>>().join(" ELSEIF "));
        if let Some(f) = q.s.b.worked_out(q.source, &format!("{name} mark"), formula, q.table)? {
            circle.label = Some(q.s.plain_pill(f));
            // The color they had, if it is the same for all.
            let inks: IndexSet<_> = on_it.keys().filter_map(|t| tints.get(t)).flatten().collect();
            if let [ink] = inks.into_iter().collect::<Vec<_>>()[..] {
                circle.ink = Some(ink.clone());
            }
        }
    }
    Ok(Some(circle))
}

/// A field with its names in this order, if anything says that.
fn ordered(
    q: &mut Asking,
    name: &str,
    dim: P,
    order: &[Option<String>],
    there: &[N],
    outwards: Option<(P, P)>,
) -> Res<P> {
    let p = q.s.plain_pill(q.s.pills[dim].field);
    let mut by = q.rank(order, p, there)?;
    if let Some((x, y)) = outwards.filter(|(_, y)| by.is_none() && q.s.of(*y).table == Some(q.table)) {
        let (x, y) = (words::name(&q.s.title(x)), words::name(&q.s.title(y)));
        by = Some((format!("max({x} * {x} + {y} * {y})"), "descending"));
    }
    match by {
        Some((formula, way)) => {
            q.s.pills[p].sort_by = Some(json!({"formula": formula}));
            q.s.pills[p].sort = Some(way);
        }
        None => {
            let title = q.s.title(p);
            q.s.b.note(Affects::Looks, format!("The order of '{title}' on '{name}'."));
        }
    }
    Ok(p)
}

/// Write the names of the rings in the colours they had beside them.
fn tinted(s: &mut Sheets, ring: P, rings: &[Option<String>], tints: &IndexMap<String, IndexSet<String>>) {
    let field = s.pills[ring].field;
    if s.fields.names.contains_key(&field) {
        return;
    }
    // One that had several would be written in whichever came last.
    let one = tints.iter().filter(|(t, c)| c.len() == 1 && rings.contains(&Some(t.to_string())));
    let names: Map<String, Value> = one.map(|(t, c)| (t.clone(), json!(c[0]))).collect();
    if !names.is_empty() {
        s.fields.names.insert(field, names);
        s.pills[ring].colored = true;
    }
}

/// Have filters keep only what the rings are made of, and not the texts around
/// them, which are rows of their own.
pub fn narrow(s: &mut Sheets, source: Sid, panes: &[Pane], filters: &mut [Value], w: E, name: &str) -> Res<()> {
    let Some(pane) = polygons(panes) else {
        return Ok(());
    };
    let across = s.on_shelf(w.text_at("table/cols"), name);
    let up = s.find(pane.axis.unwrap_or_default(), name);
    let Some(table) = across.first().and_then(|p| s.of(*p).table) else {
        return Ok(());
    };
    for f in filters {
        let own = pair(f);
        let fields = s.b.sources[source].fields.values().copied();
        let of = fields.into_iter().find(|x| s.at(*x) == own && s.b.fields[*x].column.is_some());
        let (Some(of), Some(keep)) = (of, f.get("keep").and_then(Value::as_array).cloned()) else {
            continue;
        };
        let mut q = Asking { s, source, table };
        let there: Vec<N> = across.first().copied().into_iter().chain(up).map(|p| q.tree(p)).collect();
        let what = [q.s.b.ast(of)];
        let used = q.rows("DISTINCT", &what, &there, "").map_err(crate::data::unreadable)?;
        let used: Vec<Value> = used.iter().map(|r| json!(r[0].json())).collect();
        let kept: Vec<Value> = keep.into_iter().filter(|k| used.contains(k)).collect();
        if !kept.is_empty() {
            f["keep"] = json!(kept);
        }
    }
    Ok(())
}
