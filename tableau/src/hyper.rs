//! Asks Hyper, which comes with the plugin and reads the data files.

use crate::formula::{N, Node, Res, n};
use crate::re;
use hyperdb_api::{
    Catalog, Connection, CreateMode, HyperProcess, Parameters, Row, SqlType, TableName, TransportMode,
};
use std::path::{Path, PathBuf};

/// A folder that is gone when it is no longer needed.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Starts when it is first asked. The order matters: what is written first here
/// ends first.
#[derive(Default)]
pub struct Hyper {
    connections: Vec<(Option<String>, Connection)>,
    process: Option<HyperProcess>,
    temp: Option<Temp>,
}

/// The first line of what went wrong, without the codes around it.
pub fn why(e: impl std::fmt::Display) -> String {
    let text = e.to_string();
    let text = text.lines().next().unwrap_or_default().trim_end();
    let coded = re!(r"^server error \(\w+\): ERROR:\s*(.*?)(?: \(\w+\))?$");
    coded.captures(text).map(|m| m[1].to_string()).unwrap_or_else(|| text.into())
}

fn program() -> Res<PathBuf> {
    let name = if cfg!(windows) { "hyperd.exe" } else { "hyperd" };
    let own = std::env::current_exe().map_err(why)?;
    let beside = own.parent().unwrap_or(Path::new("")).join("hyper").join(name);
    let said = std::env::var_os("HYPERD_PATH").map(PathBuf::from);
    let found = [Some(beside), said].into_iter().flatten().find(|p| p.is_file());
    found.ok_or_else(|| "A part of this plugin is missing, the one that reads data. Add the plugin again.".into())
}

impl Hyper {
    fn start(&mut self) -> Res<(&HyperProcess, PathBuf)> {
        if self.process.is_none() {
            // Another of these can be running.
            let now = std::time::UNIX_EPOCH.elapsed().map(|t| t.as_nanos()).unwrap_or_default();
            let folder = std::env::temp_dir().join(format!("twbx{}-{now}", std::process::id()));
            std::fs::create_dir(&folder).map_err(why)?;
            self.temp = Some(Temp(folder.clone()));
            let mut settings = Parameters::new();
            // Nobody else has to reach it, and a port could make a firewall ask.
            settings.set_transport_mode(TransportMode::Ipc);
            settings.set("log_dir", folder.to_string_lossy());
            self.process = Some(HyperProcess::new(Some(&program()?), Some(&settings)).map_err(why)?);
        }
        match (&self.process, &self.temp) {
            (Some(process), Some(temp)) => Ok((process, temp.0.clone())),
            _ => Err("The program that reads data did not start.".into()),
        }
    }

    /// The connection to a file, which `unpack` puts where it is told to.
    pub fn connection(
        &mut self,
        file: Option<&str>,
        unpack: impl FnOnce(&str, &Path) -> Res<()>,
    ) -> Res<&Connection> {
        let at = self.connections.iter().position(|(f, _)| f.as_deref() == file);
        let at = match at {
            Some(at) => at,
            None => {
                let count = self.connections.len();
                let (process, folder) = self.start()?;
                let made = match file {
                    Some(name) => {
                        let to = folder.join(format!("{count}.hyper"));
                        unpack(name, &to)?;
                        Connection::new(process, &to, CreateMode::DoNotCreate)
                    }
                    None => Connection::without_database(&process.connection_endpoint_string().unwrap_or_default()),
                };
                self.connections.push((file.map(Into::into), made.map_err(why)?));
                count
            }
        };
        Ok(&self.connections[at].1)
    }
}

pub struct Found {
    pub name: String,
    /// What it is called in SQL.
    pub key: String,
    pub columns: Vec<(String, &'static str)>,
}

fn type_of(ty: Option<SqlType>) -> &'static str {
    match ty {
        Some(SqlType::Bool) => "yes_no",
        Some(SqlType::SmallInt | SqlType::Int | SqlType::BigInt) => "integer",
        Some(SqlType::Double | SqlType::Float | SqlType::Numeric { .. }) => "number",
        Some(SqlType::Date) => "date",
        Some(SqlType::Timestamp | SqlType::TimestampTz) => "date_time",
        _ => "text",
    }
}

/// All tables of a file, each name once.
pub fn tables(c: &Connection) -> Res<Vec<Found>> {
    let catalog = Catalog::new(c);
    let mut out: Vec<Found> = Vec::new();
    for schema in catalog.get_schema_names::<&str>(None).map_err(why)? {
        for name in catalog.get_table_names(schema.clone()).map_err(why)? {
            let key = TableName::try_new(name.clone()).and_then(|t| t.with_schema(schema.to_string()));
            let key = key.map_err(why)?;
            let about = catalog.get_table_definition(key.clone()).map_err(why)?;
            let columns = about.columns().iter().map(|c| (c.name.clone(), type_of(c.sql_type())));
            let found = Found {
                columns: columns.collect(),
                key: key.to_string(),
                name,
            };
            match out.iter_mut().find(|t| t.name == found.name) {
                Some(same) => *same = found,
                None => out.push(found),
            }
        }
    }
    Ok(out)
}

fn cell(row: &Row, i: usize) -> N {
    let value = || {
        Some(match row.sql_type(i)? {
            SqlType::Bool => Node::Bool(row.get_bool(i)?),
            SqlType::SmallInt => Node::Int(row.get_i16(i)?.into()),
            SqlType::Int => Node::Int(row.get_i32(i)?.into()),
            SqlType::BigInt => Node::Int(row.get_i64(i)?),
            SqlType::Double => Node::Num(row.get_f64(i)?),
            SqlType::Float => Node::Num(row.get_f32(i)?.into()),
            SqlType::Numeric { .. } => Node::Num(row.get_numeric(i)?.to_f64()),
            SqlType::Date => Node::Date(row.get_date(i)?.to_string()),
            SqlType::Timestamp => Node::Date(row.get_timestamp(i)?.to_string()),
            SqlType::TimestampTz => Node::Date(row.get_offset_timestamp(i)?.to_string()),
            _ => Node::Str(row.get_string(i)?),
        })
    };
    n(value().unwrap_or(Node::Null))
}

pub fn rows(c: &Connection, text: &str) -> Res<Vec<Vec<N>>> {
    let mut out = Vec::new();
    let mut found = c.execute_query(text).map_err(why)?;
    while let Some(chunk) = found.next_chunk().map_err(why)? {
        out.extend(chunk.iter().map(|r| (0..r.column_count()).map(|i| cell(r, i)).collect()));
    }
    Ok(out)
}
