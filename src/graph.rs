use std::collections::HashMap;
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::auth::random_hex;
use crate::registry::Registry;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact {
    pub key: String,
    pub kind: String,
    pub name: String,
    pub start_line: u32,
    pub end_line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edge {
    pub source_key: String,
    pub kind: String,
    pub target_key: String,
    pub start_line: u32,
    pub end_line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    pub start_line: u32,
    pub end_line: u32,
    pub reason: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Analysis {
    pub facts: Vec<Fact>,
    pub edges: Vec<Edge>,
    pub gaps: Vec<Gap>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Location {
    pub path: String,
    pub name: String,
    pub kind: String,
    pub key: String,
    pub start_line: u32,
    pub end_line: u32,
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Link {
    pub path: String,
    pub edge: Edge,
    /// Keys of the facts the edge reaches. None is a gap, several are ambiguous.
    pub targets: Vec<String>,
}

/// Whether an edge moves data: a read, a write, a projection, or a step from an app over its service
/// to the data. An association only offers a way, and behavior code is no data. The web interface
/// draws these links apart and repeats this rule in `layout.ts`.
pub fn moves_data(kind: &str, source_key: &str) -> bool {
    matches!(kind, "binds" | "exposes" | "projects" | "reads" | "writes")
        || source_key.starts_with("fiori:")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Annotation {
    pub id: String,
    pub subject: String,
    pub body: String,
    pub origin: String,
    pub created_at: i64,
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileError {
    pub path: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IndexStatus {
    pub state: String,
    pub done: i64,
    pub total: i64,
    pub error: Option<String>,
    pub snapshot: String,
    pub files: i64,
    pub stale: i64,
    pub failed: i64,
    pub gaps: i64,
    pub errors: Vec<FileError>,
}

#[derive(Debug)]
pub enum LocateError {
    Stale,
    Db(rusqlite::Error),
}

// A lookup by key or name sorts by `+f.path`: without the plus, SQLite picks the index that is
// already in path order and reads every fact of the checkout.
pub(crate) const LOCATIONS: &str =
    "SELECT f.path, f.name, f.kind, f.key, f.start_line, f.end_line, \
    fl.facts_digest IS NOT fl.digest \
    FROM fact f JOIN file fl ON fl.checkout_id = f.checkout_id AND fl.path = f.path";

pub(crate) fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `text` as one quoted FTS phrase, with inner quotes doubled.
pub(crate) fn phrase(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

/// The snapshot as stored, or computed from the file rows when nothing is stored.
pub(crate) fn current_snapshot(conn: &Connection, checkout: &str) -> rusqlite::Result<String> {
    let stored: Option<String> = conn
        .query_row(
            "SELECT snapshot FROM index_state WHERE checkout_id = ?1",
            [checkout],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    if let Some(snapshot) = stored {
        return Ok(snapshot);
    }
    let mut stmt = conn.prepare(
        "SELECT path, digest, facts_digest, analyzer FROM file \
         WHERE checkout_id = ?1 ORDER BY path",
    )?;
    let rows = stmt.query_map([checkout], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    let mut hasher = Sha256::new();
    for row in rows {
        let (path, digest, facts_digest, analyzer) = row?;
        for field in [Some(path), Some(digest), facts_digest, Some(analyzer)] {
            match field {
                Some(text) => {
                    hasher.update((text.len() as u64).to_be_bytes());
                    hasher.update(text.as_bytes());
                }
                None => hasher.update(u64::MAX.to_be_bytes()),
            }
        }
    }
    Ok(hex(&hasher.finalize()))
}

impl Registry {
    /// A SHA-256 over the checkout's file rows. Every change clears it and the end of a pass stores it.
    pub fn snapshot(&self, checkout: &str) -> rusqlite::Result<String> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        current_snapshot(&tx, checkout)
    }

    /// Facts named `name`, in path and line order. Fails when `expected` is not the current snapshot.
    pub fn locate(
        &self,
        checkout: &str,
        expected: Option<&str>,
        name: &str,
    ) -> Result<Vec<Location>, LocateError> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let current = current_snapshot(&tx, checkout)?;
        if matches!(expected, Some(id) if id != current) {
            return Err(LocateError::Stale);
        }
        let sql = format!(
            "{LOCATIONS} WHERE f.checkout_id = ?1 AND f.name = ?2 \
             ORDER BY +f.path, f.start_line, f.key"
        );
        let mut stmt = tx.prepare(&sql)?;
        let rows = stmt
            .query_map(params![checkout, name], location_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        tx.commit()?;
        Ok(rows)
    }

    /// Facts whose name or path contains `text`, matched as a literal phrase.
    pub fn search(
        &self,
        checkout: &str,
        text: &str,
        limit: u32,
    ) -> rusqlite::Result<Vec<Location>> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        // ponytail: the trigram index matches nothing for text under three characters. Upgrade path: a LIKE fallback for short text.
        let phrase = phrase(text);
        let conn = self.conn();
        let sql = format!(
            "{LOCATIONS} JOIN fact_search ON fact_search.rowid = f.id \
             WHERE f.checkout_id = ?1 AND fact_search MATCH ?2 \
             ORDER BY f.path, f.start_line, f.key LIMIT ?3"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![checkout, phrase, limit], location_row)?;
        rows.collect()
    }

    /// Edges whose source is `key`.
    pub fn edges_from(&self, checkout: &str, key: &str) -> rusqlite::Result<Vec<Link>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        links(&tx, checkout, "source_key", key)
    }

    /// Edges that reach `key`, directly or through modules that forward its name.
    pub fn edges_to(&self, checkout: &str, key: &str) -> rusqlite::Result<Vec<Link>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let mut out = Vec::new();
        for alias in aliases(&tx, checkout, key)? {
            out.extend(links(&tx, checkout, "target_key", &alias)?);
        }
        out.sort_by(|a, b| {
            (&a.path, a.edge.start_line, &a.edge.kind).cmp(&(
                &b.path,
                b.edge.start_line,
                &b.edge.kind,
            ))
        });
        Ok(out)
    }

    /// Facts extracted from one file, in line order.
    pub fn facts(&self, checkout: &str, path: &str) -> rusqlite::Result<Vec<Fact>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT key, kind, name, start_line, end_line FROM fact \
             WHERE checkout_id = ?1 AND path = ?2 ORDER BY start_line, key",
        )?;
        let rows = stmt.query_map([checkout, path], |row| {
            Ok(Fact {
                key: row.get(0)?,
                kind: row.get(1)?,
                name: row.get(2)?,
                start_line: row.get(3)?,
                end_line: row.get(4)?,
            })
        })?;
        rows.collect()
    }

    /// Gaps an analyzer reported in one file, in line order.
    pub fn gaps(&self, checkout: &str, path: &str) -> rusqlite::Result<Vec<Gap>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT start_line, end_line, reason FROM gap \
             WHERE checkout_id = ?1 AND path = ?2 ORDER BY start_line, reason",
        )?;
        let rows = stmt.query_map([checkout, path], |row| {
            Ok(Gap {
                start_line: row.get(0)?,
                end_line: row.get(1)?,
                reason: row.get(2)?,
            })
        })?;
        rows.collect()
    }

    /// Stores a note on `subject`. Each evidence path records its current digest.
    pub fn annotate(
        &self,
        checkout: &str,
        subject: &str,
        body: &str,
        origin: &str,
        evidence: &[&str],
    ) -> rusqlite::Result<String> {
        let id = random_hex();
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO annotation (id, checkout_id, subject, body, origin, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, checkout, subject, body, origin, now_millis()],
        )?;
        for path in evidence {
            let digest: Option<String> = tx
                .query_row(
                    "SELECT digest FROM file WHERE checkout_id = ?1 AND path = ?2",
                    params![checkout, path],
                    |row| row.get(0),
                )
                .optional()?;
            tx.execute(
                "INSERT OR IGNORE INTO annotation_evidence (annotation_id, path, digest) VALUES (?1, ?2, ?3)",
                params![id, path, digest.unwrap_or_default()],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Notes on `subject`. A note is stale when cited evidence changed or is gone.
    pub fn annotations(&self, checkout: &str, subject: &str) -> rusqlite::Result<Vec<Annotation>> {
        annotations_in(&self.conn(), checkout, subject)
    }

    /// Indexing state of a checkout, or None before its first pass starts.
    pub fn index_status(&self, checkout: &str) -> rusqlite::Result<Option<IndexStatus>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let state: Option<(String, i64, i64, Option<String>)> = tx
            .query_row(
                "SELECT state, done, total, error FROM index_state WHERE checkout_id = ?1",
                [checkout],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((state, done, total, error)) = state else {
            return Ok(None);
        };
        let snapshot = current_snapshot(&tx, checkout)?;
        let count = |sql: &str| -> rusqlite::Result<i64> {
            tx.query_row(sql, [checkout], |row| row.get(0))
        };
        let files = count("SELECT COUNT(*) FROM file WHERE checkout_id = ?1")?;
        let stale = count(
            "SELECT COUNT(*) FROM file WHERE checkout_id = ?1 AND facts_digest IS NOT digest",
        )?;
        let failed =
            count("SELECT COUNT(*) FROM file WHERE checkout_id = ?1 AND error IS NOT NULL")?;
        let gaps = count("SELECT COUNT(*) FROM gap WHERE checkout_id = ?1")?;
        let mut stmt = tx.prepare(
            "SELECT path, error FROM file WHERE checkout_id = ?1 AND error IS NOT NULL \
             ORDER BY path LIMIT 20",
        )?;
        let errors = stmt
            .query_map([checkout], |row| {
                Ok(FileError {
                    path: row.get(0)?,
                    error: row.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        tx.commit()?;
        Ok(Some(IndexStatus {
            state,
            done,
            total,
            error,
            snapshot,
            files,
            stale,
            failed,
            gaps,
            errors,
        }))
    }

    /// Deletes the index state and file rows of a checkout. Notes and the analysis cache stay.
    pub fn request_rebuild(&self, checkout: &str) -> rusqlite::Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM index_state WHERE checkout_id = ?1", [checkout])?;
        tx.execute("DELETE FROM file WHERE checkout_id = ?1", [checkout])?;
        tx.commit()
    }
}

/// Notes on `subject` in one checkout, read on `conn`.
pub(crate) fn annotations_in(
    conn: &Connection,
    checkout: &str,
    subject: &str,
) -> rusqlite::Result<Vec<Annotation>> {
    let mut stmt = conn.prepare(
        "SELECT a.id, a.subject, a.body, a.origin, a.created_at, EXISTS ( \
                SELECT 1 FROM annotation_evidence e WHERE e.annotation_id = a.id AND NOT EXISTS ( \
                    SELECT 1 FROM file f WHERE f.checkout_id = a.checkout_id \
                    AND f.path = e.path AND f.digest = e.digest AND e.digest <> '')) \
             FROM annotation a WHERE a.checkout_id = ?1 AND a.subject = ?2 \
             ORDER BY a.created_at, a.id",
    )?;
    let rows = stmt.query_map(params![checkout, subject], |row| {
        Ok(Annotation {
            id: row.get(0)?,
            subject: row.get(1)?,
            body: row.get(2)?,
            origin: row.get(3)?,
            created_at: row.get(4)?,
            stale: row.get(5)?,
        })
    })?;
    rows.collect()
}

pub(crate) fn links(
    conn: &Connection,
    checkout: &str,
    column: &str,
    key: &str,
) -> rusqlite::Result<Vec<Link>> {
    // `column` is one of two constants chosen by the callers. The index is named because SQLite
    // otherwise prefers the primary key, which reads every edge of the checkout.
    let index = if column == "source_key" {
        "edge_from"
    } else {
        "edge_to"
    };
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT path, source_key, kind, target_key, start_line, end_line FROM edge \
         INDEXED BY {index} WHERE checkout_id = ?1 AND {column} = ?2 ORDER BY path, start_line, kind, target_key"
    ))?;
    let edges = stmt
        .query_map([checkout, key], |row| {
            Ok((
                row.get(0)?,
                Edge {
                    source_key: row.get(1)?,
                    kind: row.get(2)?,
                    target_key: row.get(3)?,
                    start_line: row.get(4)?,
                    end_line: row.get(5)?,
                },
            ))
        })?
        .collect::<rusqlite::Result<Vec<(String, Edge)>>>()?;
    // Links into a fact share their target, and following forwards is the slow part.
    let mut resolved: HashMap<String, Vec<String>> = HashMap::new();
    let mut links = Vec::new();
    for (path, edge) in edges {
        let targets = match resolved.get(&edge.target_key) {
            Some(targets) => targets.clone(),
            None => {
                let targets = resolve(conn, checkout, &edge.target_key)?;
                resolved.insert(edge.target_key.clone(), targets.clone());
                targets
            }
        };
        links.push(Link {
            path,
            targets,
            edge,
        });
    }
    Ok(links)
}

// ponytail: chains of forwarding modules are followed this many modules wide. Raise it if a real project needs more.
const FORWARD_LIMIT: usize = 256;

fn defined(conn: &Connection, checkout: &str, key: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT EXISTS (SELECT 1 FROM fact WHERE checkout_id = ?1 AND key = ?2)")?
        .query_row([checkout, key], |row| row.get(0))
}

/// `MODULE#NAME` split, when the name can come from another module. `export *` leaves out `default`.
fn forwardable(key: &str) -> Option<(&str, &str)> {
    key.split_once('#').filter(|(_, name)| *name != "default")
}

/// Keys of the facts `key` stands for: its own, else the nearest ones its module forwards to.
pub(crate) fn resolve(
    conn: &Connection,
    checkout: &str,
    key: &str,
) -> rusqlite::Result<Vec<String>> {
    if defined(conn, checkout, key)? {
        return Ok(vec![key.to_string()]);
    }
    let Some((module, name)) = forwardable(key) else {
        return Ok(Vec::new());
    };
    let mut forwards = conn.prepare_cached(
        "SELECT target_key FROM edge INDEXED BY edge_from WHERE checkout_id = ?1 AND source_key = ?2 \
         AND kind = 'forwards' ORDER BY target_key",
    )?;
    let mut modules = vec![module.to_string()];
    let mut found = Vec::new();
    let mut next = 0;
    while next < modules.len() && modules.len() < FORWARD_LIMIT {
        let targets = forwards
            .query_map([checkout, &modules[next]], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        next += 1;
        for target in targets {
            if modules.contains(&target) {
                continue;
            }
            let key = format!("{target}#{name}");
            if defined(conn, checkout, &key)? {
                found.push(key);
            } else {
                modules.push(target);
            }
        }
    }
    found.sort();
    found.dedup();
    Ok(found)
}

/// `key` and every key that resolves to it through forwarding modules.
pub(crate) fn aliases(
    conn: &Connection,
    checkout: &str,
    key: &str,
) -> rusqlite::Result<Vec<String>> {
    let mut keys = vec![key.to_string()];
    let Some((_, name)) = forwardable(key) else {
        return Ok(keys);
    };
    let mut forwarders = conn.prepare_cached(
        "SELECT source_key FROM edge INDEXED BY edge_to WHERE checkout_id = ?1 AND target_key = ?2 \
         AND kind = 'forwards' ORDER BY source_key",
    )?;
    let mut next = 0;
    while next < keys.len() && keys.len() < FORWARD_LIMIT {
        let module = keys[next].split('#').next().unwrap_or_default().to_string();
        next += 1;
        let sources = forwarders
            .query_map([checkout, &module], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        for source in sources {
            let alias = format!("{source}#{name}");
            // A module's own definition wins over what it forwards.
            if !keys.contains(&alias) && !defined(conn, checkout, &alias)? {
                keys.push(alias);
            }
        }
    }
    Ok(keys)
}

pub(crate) fn location_row(row: &rusqlite::Row) -> rusqlite::Result<Location> {
    Ok(Location {
        path: row.get(0)?,
        name: row.get(1)?,
        kind: row.get(2)?,
        key: row.get(3)?,
        start_line: row.get(4)?,
        end_line: row.get(5)?,
        stale: row.get(6)?,
    })
}

impl fmt::Display for LocateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LocateError::Stale => write!(f, "expected snapshot is not the current one"),
            LocateError::Db(error) => write!(f, "{error}"),
        }
    }
}

impl From<rusqlite::Error> for LocateError {
    fn from(error: rusqlite::Error) -> Self {
        LocateError::Db(error)
    }
}
