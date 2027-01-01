//! Text with fields in it: labels, cards and what shows on pointing at a mark.

use crate::looks;
use crate::re;
use crate::xml::{E, float};
use serde_json::{Map, Value, json};

pub fn name(text: &str) -> String {
    format!("[{}]", text.replace(']', "]]"))
}

fn grey(colour: Option<&str>) -> bool {
    let Some(m) = re!(r"^#?([0-9a-fA-F]{6})$").captures(colour.unwrap_or_default()) else {
        return false;
    };
    let part = |i: usize| f64::from(u8::from_str_radix(&m[1][i..i + 2], 16).unwrap_or(0)) / 255.0;
    let all = [part(0), part(2), part(4)];
    let most = all.into_iter().fold(0.0, f64::max);
    let least = all.into_iter().fold(1.0, f64::min);
    let light = (most + least) / 2.0;
    most - least < 0.2 && 0.25 < light && light < 0.85
}

fn size(points: Option<f64>) -> &'static str {
    match points {
        Some(p) if p <= 9.0 => "small",
        Some(p) if p <= 13.0 => "normal",
        Some(p) if p <= 19.0 => "large",
        Some(_) => "huge",
        None => "normal",
    }
}

fn side_of(alignment: Option<&str>) -> Option<&'static str> {
    match alignment? {
        "0" => Some("left"),
        "1" => Some("center"),
        "2" => Some("right"),
        _ => None,
    }
}

/// How much of a line a piece of text is, whatever its fields are called.
fn weight(piece: &str) -> usize {
    let text = re!(r"\{[^{}]+\}").replace_all(piece, "12345");
    text.trim().chars().count()
}

/// All that a line says, however it looks.
pub fn plain(line: &Value) -> String {
    let text = |v: &Value| v["text"].as_str().unwrap_or_default().to_string();
    match line["parts"].as_array() {
        Some(parts) => parts.iter().map(text).collect(),
        None => text(line),
    }
}

/// Write some of the text of a line another way.
pub fn swap(line: &mut Value, old: &str, new: &str) {
    let change = |v: &mut Value| {
        if let Some(text) = v.get_mut("text") {
            *text = json!(text.as_str().unwrap_or_default().replace(old, new));
        }
    };
    match line.get_mut("parts").and_then(Value::as_array_mut) {
        Some(parts) => parts.iter_mut().for_each(change),
        None => change(line),
    }
}

/// A piece of text, and the part of the workbook that says how it looks.
type Run = (String, E);

/// The runs of a text, with those that look the same as one. The name of a field
/// can be cut into several.
fn merged(element: E, read: impl Fn(E) -> String) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    for run in element.iter("run") {
        let text = read(run).replace('Æ', "");
        match out.last_mut() {
            Some((before, look)) if look.attrs == run.attrs => before.push_str(&text),
            _ => out.push((text, run)),
        }
    }
    out
}

#[derive(Clone, PartialEq)]
struct Look {
    size: Value,
    bold: bool,
    grey: bool,
    colour: Option<String>,
    font: Option<String>,
    link: Option<String>,
}

impl Look {
    fn of(look: E, text: &str, on: Option<&str>, exact: bool) -> Look {
        let points = look.some("fontsize").and_then(float);
        let mut out = Look {
            // In pixels, of which there are 96 to an inch.
            size: match points.filter(|_| exact) {
                Some(p) => json!((p * 4.0 / 3.0).round_ties_even() as i64),
                None => json!(size(points)),
            },
            bold: look.is("bold", "true"),
            grey: grey(look.get("fontcolor")),
            colour: None,
            font: looks::font(look.get("fontname")),
            link: None,
        };
        let colour = looks::colour(look.get("fontcolor"));
        // A line that is drawn with characters can be as light as it likes.
        let drawn = text.trim_matches(['─', '━', '—', '_', '-', ' ']).is_empty() && text.trim().chars().count() > 3;
        // Of a sign, the color is all that it says.
        let sign = re!(r"^[■●▲▼◆★]\s*$").is_match(text);
        if colour.is_some() && (drawn || sign) {
            out.grey = false;
            out.colour = colour;
        } else if !out.grey && looks::readable(colour.as_deref(), on) {
            out.colour = colour;
        }
        let link = re!(r#"tabdoc:load-url url=(?:&quot;|")(https?://.*?)(?:&quot;|")"#);
        out.link = link.captures(look.get("hyperlink").unwrap_or_default()).map(|m| m[1].into());
        out
    }

    fn said(self, text: String) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("text".into(), json!(text));
        out.insert("size".into(), self.size);
        out.insert("bold".into(), json!(self.bold));
        out.insert("grey".into(), json!(self.grey));
        for (name, value) in [("color", self.colour), ("font", self.font), ("link", self.link)] {
            if let Some(value) = value {
                out.insert(name.into(), json!(value));
            }
        }
        out
    }
}

/// Writes the lines of a formatted text.
#[derive(Default)]
pub struct Lines<'a> {
    /// The background.
    pub on: Option<&'a str>,
    pub side: Option<&'a str>,
    /// Whether text is as large as it was, and not only about that.
    pub exact: bool,
}

impl Lines<'_> {
    /// The lines, and the sheets shown in them. `find` gives the formula for
    /// what something refers to.
    pub fn of(&self, element: E, find: impl FnMut(&str) -> Option<String>) -> (Vec<Value>, Vec<String>) {
        self.read(element, |run| run.text().into(), find)
    }

    pub fn read(
        &self,
        element: E,
        read: impl Fn(E) -> String,
        mut find: impl FnMut(&str) -> Option<String>,
    ) -> (Vec<Value>, Vec<String>) {
        let (mut out, mut now, mut sheets) = (Vec::new(), Vec::new(), Vec::new());
        let sheet = re!(r#"(?s)<Sheet name="(.*?)"(?:\s+[\w-]+="[^"]*")*\s*/?>"#);
        let field = re!(r"<(\[(?:[^\]]|\]\])*\]\.\[(?:[^\]]|\]\])*\])>");
        for (text, look) in merged(element, read) {
            sheets.extend(sheet.captures_iter(&text).map(|m| m[1].to_string()));
            let text = sheet.replace_all(&text, "");
            let (mut whole, mut at) = (String::new(), 0);
            for m in field.captures_iter(&text) {
                whole += &text[at..m.get_match().start()].replace('{', "{{");
                whole += &find(&m[1]).unwrap_or_default();
                at = m.get_match().end();
            }
            whole += &text[at..].replace('{', "{{");
            for (i, piece) in whole.split('\n').enumerate() {
                if i > 0 {
                    self.end(&mut out, std::mem::take(&mut now));
                }
                if !piece.is_empty() {
                    now.push((piece.to_string(), look));
                }
            }
        }
        self.end(&mut out, now);
        let empty = |line: &Value| plain(line).trim().is_empty();
        while out.last().is_some_and(empty) {
            out.pop();
        }
        let first = out.iter().position(|l| !empty(l)).unwrap_or(0);
        out.drain(..first);
        (out, sheets)
    }

    /// The pieces of a line are each by themselves if they are fields of which
    /// only one has a value, each in a colour of its own.
    fn end(&self, out: &mut Vec<Value>, now: Vec<Run>) {
        let only = now.iter().all(|(t, _)| re!(r"^\{[^{}]+\}$").is_match(t.trim()));
        let colours: Vec<_> = now.iter().filter_map(|(_, r)| r.get("fontcolor")).collect();
        let own = (1..colours.len()).all(|i| !colours[..i].contains(&colours[i]));
        if now.len() > 1 && only && colours.len() == now.len() && own {
            out.extend(now.into_iter().map(|n| self.line(vec![n])));
        } else {
            out.push(self.line(now));
        }
    }

    fn line(&self, now: Vec<Run>) -> Value {
        let mut parts: Vec<(String, Look)> = Vec::new();
        for (text, look) in &now {
            let text = text.replace('\t', " ");
            let look = Look::of(look, &text, self.on, self.exact);
            let alone = parts.len() == 1;
            match parts.last_mut() {
                // Of spaces only how wide they are can be seen.
                Some(last) if text.trim().is_empty() || last.1 == look => last.0 += &text,
                Some(last) if alone && last.0.trim().is_empty() => *last = (last.0.clone() + &text, look),
                _ => parts.push((text, look)),
            }
        }
        let Some(last) = parts.last_mut() else {
            return json!({"text": ""});
        };
        last.0.truncate(last.0.trim_end().len());
        let mut parts: Vec<_> = parts.into_iter().map(|(text, look)| look.said(text)).collect();
        let mut out = match parts.len() {
            1 => parts.remove(0),
            _ => [("parts".to_string(), json!(parts))].into_iter().collect(),
        };
        // The first of those with the most.
        let most = now.iter().rev().max_by_key(|(text, _)| weight(text));
        let own = most.and_then(|(_, look)| side_of(look.get("fontalignment")));
        if let Some(side) = own.or(self.side) {
            out.insert("side".into(), json!(side));
        }
        Value::Object(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(xml: &str) -> Vec<Value> {
        let find = |of: &str| Some(format!("{{sum({of})}}"));
        Lines::default().of(crate::xml::parse(xml).unwrap(), find).0
    }

    #[test]
    fn a_name_that_is_cut_into_pieces_is_read_as_one() {
        let out = lines("<t><run bold='true'>a &lt;[s].</run><run bold='true'>[f]&gt;</run><run>Æ\n</run><run>b{</run></t>");
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["text"], "a {sum([s].[f])}");
        assert_eq!(out[0]["bold"], true);
        assert_eq!(out[1]["text"], "b{{");
    }

    #[test]
    fn what_looks_different_stays_apart() {
        let out = lines("<t><run fontsize='8'>a </run><run fontsize='20' fontalignment='2'>long</run></t>");
        assert_eq!(out[0]["parts"][0]["size"], "small");
        assert_eq!(out[0]["parts"][1]["size"], "huge");
        assert_eq!(out[0]["side"], "right");
        assert_eq!(plain(&out[0]), "a long");
    }
}
