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
    pub resolved: bool,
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

const LOCATIONS: &str = "SELECT f.path, f.name, f.kind, f.key, f.start_line, f.end_line, \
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
             ORDER BY f.path, f.start_line, f.key"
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
        let phrase = format!("\"{}\"", text.replace('"', "\"\""));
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

    /// Edges whose source is `key`. `resolved` means the target key has a fact.
    pub fn edges_from(&self, checkout: &str, key: &str) -> rusqlite::Result<Vec<Link>> {
        self.links(checkout, "source_key", key)
    }

    /// Edges whose target is `key`. `resolved` means the target key has a fact.
    pub fn edges_to(&self, checkout: &str, key: &str) -> rusqlite::Result<Vec<Link>> {
        self.links(checkout, "target_key", key)
    }

    fn links(&self, checkout: &str, column: &str, key: &str) -> rusqlite::Result<Vec<Link>> {
        let conn = self.conn();
        // `column` is one of two constants chosen by the callers above.
        let sql = format!(
            "SELECT e.path, e.source_key, e.kind, e.target_key, e.start_line, e.end_line, \
             EXISTS (SELECT 1 FROM fact f WHERE f.checkout_id = e.checkout_id AND f.key = e.target_key) \
             FROM edge e WHERE e.checkout_id = ?1 AND e.{column} = ?2 \
             ORDER BY e.path, e.start_line, e.kind"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![checkout, key], |row| {
            Ok(Link {
                path: row.get(0)?,
                edge: Edge {
                    source_key: row.get(1)?,
                    kind: row.get(2)?,
                    target_key: row.get(3)?,
                    start_line: row.get(4)?,
                    end_line: row.get(5)?,
                },
                resolved: row.get(6)?,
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
        let conn = self.conn();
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

fn location_row(row: &rusqlite::Row) -> rusqlite::Result<Location> {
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
