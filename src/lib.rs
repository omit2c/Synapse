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
    Ok(rows.iter().filter(|row| {
        row.checkout == scope.checkout
            && row.snapshot == scope.current
            && row.symbol == symbol
    }).collect())
}
