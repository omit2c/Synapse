pub mod analyzers;
pub mod assets;
pub mod auth;
pub mod budget;
pub mod cli;
pub mod exchange;
pub mod graph;
pub mod index;
pub mod knowledge;
mod map;
pub mod mcp;
pub mod memory;
pub mod query;
pub mod registry;
pub mod service;
mod uses;
pub mod watch;

#[derive(Debug)]
pub struct Scope {
    pub checkout: String,
    pub current: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Evidence {
    pub checkout: String,
    pub snapshot: String,
    pub symbol: String,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum LookupError {
    StaleSnapshot,
}

pub fn locate<'a>(
    scope: &Scope,
    expected: Option<&str>,
    symbol: &str,
    rows: &'a [Evidence],
) -> Result<Vec<&'a Evidence>, LookupError> {
    if matches!(expected, Some(id) if id != scope.current) {
        return Err(LookupError::StaleSnapshot);
    }
    let mut hits: Vec<_> = rows
        .iter()
        .filter(|row| {
            row.checkout == scope.checkout && row.snapshot == scope.current && row.symbol == symbol
        })
        .collect();
    hits.sort_unstable_by(|a, b| a.file.cmp(&b.file).then(a.line.cmp(&b.line)));
    hits.dedup();
    Ok(hits)
}
