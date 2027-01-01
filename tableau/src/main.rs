//! Brings in workbooks: their data, and as sheets and dashboards.

mod data;
mod formula;
mod hyper;
mod looks;
mod missed;
mod pages;
mod rings;
mod sheets;
mod words;
mod xml;

use data::{Book, Query, State};
use formula::{self as F, Res};
use plugin_kit::{Answer, Cell, Column, Error, Plugin, Result, Rows, Settings, Tables, Type};
use serde_json::{Value, json};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

/// A pattern that is only put together once.
#[macro_export]
macro_rules! re {
    ($pattern:expr) => {{
        static PATTERN: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($pattern).expect("a pattern of our own"));
        &*PATTERN
    }};
}

/// How to read one table.
struct Plan {
    name: String,
    file: String,
    /// Name, type and SQL of each column.
    columns: Vec<[String; 3]>,
    from: String,
}

fn plans(b: &mut Book) -> Res<Vec<Plan>> {
    let mut out = Vec::new();
    for s in b.named.values().copied().collect::<Vec<_>>() {
        // Those read from files of their own are not asked for here.
        let Some(file) = b.sources[s].file.clone() else {
            continue;
        };
        for t in b.sources[s].tables.clone() {
            let mut q = Query::new(Some(s), Some(t));
            let mut columns = Vec::new();
            for f in b.tables[t].fields.clone() {
                let what = q.column(b, f)?;
                columns.push([b.fields[f].title.clone(), b.fields[f].ty.into(), what]);
            }
            for (f, tree) in b.tables[t].made.clone() {
                debug_assert!(b.fields[f].state == State::Column);
                let what = F::sql(b, &mut q, &tree)?;
                columns.push([b.fields[f].title.clone(), b.fields[f].ty.into(), what]);
            }
            out.push(Plan {
                name: b.tables[t].title.clone(),
                file: file.clone(),
                columns,
                from: q.from(b)?,
            });
        }
    }
    Ok(out)
}

/// What the plans of a file go by. Another file, or another version of this
/// program, has others.
fn about(path: &Path) -> Option<String> {
    let of = |path: &Path| {
        let about = std::fs::metadata(path).ok()?;
        let at = about.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some((data::full(path), at.as_nanos(), about.len()))
    };
    Some(format!("{:?} {:?}", of(path)?, of(&std::env::current_exe().ok()?)?))
}

/// Where it is written down how to read the tables of a file, as working that
/// out takes longer than reading them.
fn kept(about: &str) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    about.hash(&mut hasher);
    std::env::temp_dir().join(format!("twbx-{:016x}.json", hasher.finish()))
}

fn remembered(about: &str) -> Option<Vec<Plan>> {
    let text = std::fs::read(kept(about)).ok()?;
    let all: Value = serde_json::from_slice(&text).ok()?;
    // Two can have the same place, though hardly ever.
    if all["about"] != about {
        return None;
    }
    let text = |v: &Value| v.as_str().map(String::from);
    let plan = |p: &Value| {
        let column = |c: &Value| Some([text(&c[0])?, text(&c[1])?, text(&c[2])?]);
        Some(Plan {
            name: text(&p["name"])?,
            file: text(&p["file"])?,
            columns: p["columns"].as_array()?.iter().map(column).collect::<Option<_>>()?,
            from: text(&p["from"])?,
        })
    };
    all["plans"].as_array()?.iter().map(plan).collect()
}

fn remember(about: &str, plans: &[Plan]) {
    let plan = |p: &Plan| json!({"name": p.name, "file": p.file, "columns": p.columns, "from": p.from});
    let all = json!({"about": about, "plans": plans.iter().map(plan).collect::<Vec<_>>()});
    // In one go, as another of these can be reading it. It is only faster with it.
    let to = kept(about);
    let part = to.with_extension(std::process::id().to_string());
    if std::fs::write(&part, all.to_string()).is_ok() && std::fs::rename(&part, &to).is_err() {
        let _ = std::fs::remove_file(&part);
    }
}

fn type_of(name: &str) -> Type {
    match name {
        "integer" => Type::Integer,
        "number" => Type::Number,
        "yes_no" => Type::YesNo,
        "date" => Type::Date,
        "date_time" => Type::DateTime,
        _ => Type::Text,
    }
}

/// How to read a table. With the workbook, if that had to be looked at.
fn planned(path: &Path) -> Res<(Vec<Plan>, Option<Book>)> {
    let about = about(path);
    if let Some(plans) = about.as_deref().and_then(remembered) {
        return Ok((plans, None));
    }
    let mut book = Book::open(path, false)?;
    let plans = plans(&mut book)?;
    if let Some(about) = about {
        remember(&about, &plans);
    }
    Ok((plans, Some(book)))
}

struct Workbooks;

impl Plugin for Workbooks {
    fn tables(&self, settings: &Settings) -> Result<Tables> {
        let (plans, _) = planned(Path::new(settings.needed("path")?)).map_err(Error::new)?;
        let column = |[name, ty, _]: &[String; 3]| Column::new(name, type_of(ty));
        let table = |p: &Plan| plugin_kit::Table::new(&p.name, p.columns.iter().map(column).collect());
        Ok(plans.iter().map(table).collect::<Vec<_>>().into())
    }

    fn rows(&self, asked: &Rows, answer: &mut Answer) -> Result<()> {
        let path = Path::new(asked.settings.needed("path")?);
        let (plans, book) = planned(path).map_err(Error::new)?;
        let plan = plans.iter().find(|p| p.name == asked.table);
        let plan = plan.ok_or_else(|| Error::new(format!("There is no table '{}' in this file any more.", asked.table)))?;
        let mut what = Vec::new();
        let mut types = Vec::new();
        for wanted in &asked.columns {
            let column = plan.columns.iter().find(|[name, ..]| name == wanted);
            let missing = || Error::new(format!("There is no column '{wanted}' in '{}' any more.", plan.name));
            let [_, ty, sql] = column.ok_or_else(missing)?;
            // Dates as text, which is how they are sent.
            what.push(match &**ty {
                "date" | "date_time" => format!("CAST(CAST({sql} AS {}) AS TEXT)", F::sql_type(ty)),
                _ => format!("CAST({sql} AS {})", F::sql_type(ty)),
            });
            types.push(type_of(ty));
        }
        let mut book = match book {
            Some(book) => book,
            None => Book::open(path, true).map_err(Error::new)?,
        };
        let unreadable = |e: String| Error::new(data::unreadable(e));
        let c = book.connection(Some(&plan.file)).map_err(Error::new)?;
        let text = format!("SELECT {} {}", what.join(", "), plan.from);
        let mut found = c.execute_query(&text).map_err(|e| unreadable(hyper::why(e)))?;
        while let Some(chunk) = found.next_chunk().map_err(|e| unreadable(hyper::why(e)))? {
            for row in &chunk {
                let texts: Vec<Option<String>> = (types.iter().enumerate())
                    .map(|(i, ty)| match ty {
                        Type::Integer | Type::Number | Type::YesNo => None,
                        _ => row.get_string(i),
                    })
                    .collect();
                let cells = types.iter().zip(&texts).enumerate().map(|(i, (ty, text))| {
                    let cell = match ty {
                        Type::Integer => row.get_i64(i).map(Cell::Integer),
                        Type::Number => row.get_f64(i).filter(|v| v.is_finite()).map(Cell::Number),
                        Type::YesNo => row.get_bool(i).map(Cell::YesNo),
                        _ => text.as_deref().map(Cell::Text),
                    };
                    cell.unwrap_or(Cell::Blank)
                });
                answer.row(&cells.collect::<Vec<_>>())?;
            }
        }
        Ok(())
    }

    fn workbook(&self, path: &Path) -> Result<Value> {
        let mut book = Book::open(path, false).map_err(Error::new)?;
        // Its rows are asked for next.
        if let (Some(about), Ok(plans)) = (about(path), plans(&mut book)) {
            remember(&about, &plans);
        }
        pages::describe(book).map_err(Error::new)
    }
}

/// Formulas can be made of formulas for a long way down.
const STACK: usize = 512 << 20;

fn main() {
    let work = std::thread::Builder::new().stack_size(STACK);
    let done = work.spawn(|| plugin_kit::run(Workbooks)).map(|t| t.join());
    std::process::exit(if matches!(done, Ok(Ok(()))) { 0 } else { 1 });
}
