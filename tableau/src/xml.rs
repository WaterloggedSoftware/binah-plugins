//! The parts of a workbook, looked through by name.
//!
//! What is read stays until the program ends, which it does after one question.

pub type E = &'static Elem;

#[derive(Debug, Default)]
pub struct Elem {
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    /// What is written before the first part of it.
    pub text: Option<String>,
    pub kids: Vec<Elem>,
}

pub fn parse(text: &str) -> Result<E, String> {
    let options = roxmltree::ParsingOptions {
        // Entities could make a small file a huge one.
        allow_dtd: false,
        ..Default::default()
    };
    let doc = roxmltree::Document::parse_with_options(text, options);
    let doc = doc.map_err(|_| "This is not a Tableau workbook, or it is damaged.".to_string())?;
    Ok(Box::leak(Box::new(made(doc.root_element()))))
}

fn full(space: Option<&str>, name: &str) -> String {
    match space {
        Some(space) => format!("{{{space}}}{name}"),
        None => name.to_string(),
    }
}

fn made(node: roxmltree::Node) -> Elem {
    let mut out = Elem {
        tag: full(node.tag_name().namespace(), node.tag_name().name()),
        ..Default::default()
    };
    for a in node.attributes() {
        let name = full(a.namespace(), a.name());
        out.attrs.push((name, a.value().to_string()));
    }
    out.attrs.sort();
    for kid in node.children() {
        if kid.is_element() {
            out.kids.push(made(kid));
        } else if kid.is_text() && out.kids.is_empty() {
            let more = kid.text().unwrap_or_default();
            out.text.get_or_insert_default().push_str(more);
        }
    }
    out
}

impl Elem {
    pub fn get(&self, name: &str) -> Option<&str> {
        let found = self.attrs.iter().find(|(n, _)| n == name);
        found.map(|(_, v)| v.as_str())
    }

    /// The same, or nothing if it is there but empty.
    pub fn some(&self, name: &str) -> Option<&str> {
        self.get(name).filter(|v| !v.is_empty())
    }

    pub fn is(&self, name: &str, value: &str) -> bool {
        self.get(name) == Some(value)
    }

    pub fn num(&self, name: &str) -> Option<f64> {
        float(self.get(name)?)
    }

    pub fn text(&self) -> &str {
        self.text.as_deref().unwrap_or_default()
    }

    /// All with a name, at any depth, itself too.
    pub fn iter(&'static self, tag: &str) -> Vec<E> {
        let mut out = Vec::new();
        self.gather(tag, &mut out);
        out
    }

    fn gather(&'static self, tag: &str, out: &mut Vec<E>) {
        if self.tag == tag {
            out.push(self);
        }
        for kid in &self.kids {
            kid.gather(tag, out);
        }
    }

    /// Along a path such as `table/panes/pane`. `*` is any name, `//` is at any
    /// depth, and `a[@b='c']` only those of which something is so.
    pub fn all(&'static self, path: &str) -> Vec<E> {
        let mut now = vec![self];
        let mut deep = false;
        for part in path.split('/') {
            if part.is_empty() {
                deep = true;
                continue;
            }
            let mut next = Vec::new();
            let (part, only) = match part.split_once("[@") {
                Some((part, only)) => (part, only.trim_end_matches("']").split_once("='")),
                None => (part, None),
            };
            for e in now {
                for kid in &e.kids {
                    if deep {
                        kid.gather(part, &mut next);
                    } else if part == "*" || kid.tag == part {
                        next.push(kid);
                    }
                }
            }
            next.retain(|e| only.is_none_or(|(name, value)| e.is(name, value)));
            (now, deep) = (next, false);
        }
        now
    }

    pub fn one(&'static self, path: &str) -> Option<E> {
        self.all(path).into_iter().next()
    }

    /// What is written in the first of them.
    pub fn text_at(&'static self, path: &str) -> &'static str {
        self.one(path).map(Elem::text).unwrap_or_default()
    }
}

/// Reads a number the way that files say them.
pub fn float(text: &str) -> Option<f64> {
    text.trim().parse().ok()
}
