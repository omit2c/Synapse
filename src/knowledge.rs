//! Records: what people write on facts. A note is a text on facts. A feature is a title with the
//! facts that belong to it and an optional text. Records live in the state directory, per
//! checkout, and an answer shows the ones that cite a fact. Record text is data: it is returned as
//! given and never acted on.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Mutex;

use axum::extract::Query;
use axum::http::Uri;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::auth::random_hex;
use crate::graph::{self, Location};
use crate::memory::{self, Cite};
use crate::query::{self, Handles, Reply};
use crate::registry::{Checkout, Registry};

/// The most records a checkout holds. Checked when a record starts.
const RECORDS_MAX: i64 = 1000;
/// The most facts and places one record cites.
const ABOUT_MAX: usize = 50;

/// A save, as `POST /api/knowledge/save` reads it. Without `id` a new record starts. With `id` the
/// names that are left out keep their values.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Save {
    pub path: String,
    pub workspace: Option<String>,
    pub id: Option<String>,
    pub revision: Option<String>,
    pub kind: Option<String>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub about: Option<Vec<String>>,
    pub by: Option<String>,
}

impl Save {
    /// Reads and checks the shape of a save. What the record already holds is checked on save.
    pub fn parse(bytes: &[u8]) -> Result<Save, Reply> {
        let mut save: Save = serde_json::from_slice(bytes)
            .map_err(|error| bad(&format!("expected JSON for a record: {error}")))?;
        if !Path::new(&save.path).is_absolute() {
            return Err(bad("path must be an absolute path"));
        }
        if !matches!(save.kind.as_deref(), None | Some("note" | "feature")) {
            return Err(bad("kind must be note or feature"));
        }
        save.title = save
            .title
            .as_deref()
            .map(|text| memory::line("title", text, memory::TITLE_MAX))
            .transpose()?;
        save.by = save
            .by
            .as_deref()
            .map(|text| memory::line("by", text, memory::BY_MAX))
            .transpose()?;
        save.body = save.body.as_deref().map(body).transpose()?;
        save.about = save.about.map(about).transpose()?;
        Ok(save)
    }
}

/// A body as it is stored: trimmed, and at most 1000 characters. It may be empty here.
fn body(text: &str) -> Result<String, Reply> {
    let text = text.trim();
    if text.chars().count() > memory::ENTRY_MAX || text.contains('\0') {
        return Err(bad("body is at most 1000 characters"));
    }
    Ok(text.to_string())
}

fn about(list: Vec<String>) -> Result<Vec<String>, Reply> {
    if !(1..=ABOUT_MAX).contains(&list.len()) {
        return Err(bad("about needs 1 to 50 entries"));
    }
    list.iter()
        .map(|entry| memory::line("about", entry, memory::ENTRY_MAX))
        .collect()
}

/// A forget, as `POST /api/knowledge/forget` reads it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Forget {
    pub path: String,
    pub workspace: Option<String>,
    pub id: String,
}

impl Forget {
    pub fn parse(bytes: &[u8]) -> Result<Forget, Reply> {
        let forget: Forget = serde_json::from_slice(bytes)
            .map_err(|error| bad(&format!("expected JSON for a forget: {error}")))?;
        if !Path::new(&forget.path).is_absolute() {
            return Err(bad("path must be an absolute path"));
        }
        Ok(forget)
    }
}

/// A listing, as `GET /api/knowledge` reads it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListParams {
    path: Option<String>,
    workspace: Option<String>,
}

pub struct Listing {
    pub path: String,
    pub workspace: Option<String>,
}

impl Listing {
    pub fn parse(uri: &Uri) -> Result<Listing, Reply> {
        let Query(params) = Query::<ListParams>::try_from_uri(uri)
            .map_err(|error| query::reason(400, &format!("invalid parameters: {error}")))?;
        let path = params
            .path
            .filter(|path| Path::new(path).is_absolute())
            .ok_or_else(|| bad("path must be an absolute path"))?;
        Ok(Listing {
            path,
            workspace: params.workspace,
        })
    }
}

/// A record as the database holds it, with its cites.
struct Stored {
    id: String,
    kind: String,
    title: String,
    body: String,
    origin: String,
    saved_at: i64,
    cites: Vec<Cite>,
}

/// What a shared file holds, with a record's text, author, time and evidence. Its revision is the
/// hash of its canonical JSON, so it is computed and never stored.
#[derive(Serialize)]
pub(crate) struct Shared<'a> {
    version: u32,
    id: &'a str,
    kind: &'a str,
    title: &'a str,
    body: &'a str,
    by: &'a str,
    saved_at: i64,
    about: &'a [Cite],
}

impl Stored {
    fn revision(&self) -> String {
        let shared = Shared {
            version: 1,
            id: &self.id,
            kind: &self.kind,
            title: &self.title,
            body: &self.body,
            by: &self.origin,
            saved_at: self.saved_at,
            about: &self.cites,
        };
        let text = serde_json::to_vec(&shared).expect("a record serializes");
        graph::hex(&Sha256::digest(text))
    }
}

/// Saves a new record or changes one, in one immediate transaction. A refusal stores nothing.
pub fn save(
    registry: &Registry,
    handles: &Mutex<Handles>,
    principal: &str,
    checkout: &Checkout,
    request: &Save,
) -> Reply {
    let mut conn = registry.conn();
    match save_in(&mut conn, handles, principal, checkout, request) {
        Ok(reply) | Err(reply) => reply,
    }
}

fn save_in(
    conn: &mut Connection,
    handles: &Mutex<Handles>,
    principal: &str,
    checkout: &Checkout,
    request: &Save,
) -> Result<Reply, Reply> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if query::index_state(&tx, &checkout.id)?.as_deref() == Some("indexing") {
        return Err(query::reason(503, "the index is not ready, try again"));
    }
    let now = graph::now_millis() / 1000;
    let mut record = match &request.id {
        Some(id) => {
            let current =
                load(&tx, &checkout.id, id)?.ok_or_else(|| query::reason(404, "no such record"))?;
            if request.kind.is_some() {
                return Err(bad(
                    "kind cannot change: forget the record and save a new one",
                ));
            }
            let given = request
                .revision
                .as_deref()
                .ok_or_else(|| bad("revision is required to change a record"))?;
            let revision = current.revision();
            if given != revision {
                return Ok(reply(
                    409,
                    json!({"error": "the record changed since it was read", "revision": revision}),
                ));
            }
            current
        }
        None => {
            if request.revision.is_some() {
                return Err(bad("revision is only for a change of an existing record"));
            }
            let kind = request
                .kind
                .clone()
                .ok_or_else(|| bad("kind is required: note or feature"))?;
            let count: i64 = tx.query_row(
                "SELECT COUNT(*) FROM record WHERE checkout_id = ?1",
                [&checkout.id],
                |row| row.get(0),
            )?;
            if count >= RECORDS_MAX {
                return Err(bad("a checkout holds at most 1000 records"));
            }
            Stored {
                // ponytail: an id collision is a 500. Upgrade path: retry the insert with a new id.
                id: random_hex()[..32].to_string(),
                kind,
                title: String::new(),
                body: String::new(),
                origin: "unknown".to_string(),
                saved_at: now,
                cites: Vec::new(),
            }
        }
    };
    if let Some(title) = &request.title {
        if record.kind == "note" {
            return Err(bad("a note has no title"));
        }
        record.title = title.clone();
    }
    if let Some(text) = &request.body {
        record.body = text.clone();
    }
    if let Some(by) = &request.by {
        record.origin = by.clone();
    }
    if record.kind == "feature" && record.title.is_empty() {
        return Err(bad("a feature needs a title"));
    }
    if record.kind == "note" && record.body.is_empty() {
        return Err(bad("a note needs a body of 1 to 1000 characters"));
    }
    match &request.about {
        Some(entries) => {
            let mut cites: Vec<Cite> = Vec::new();
            for entry in entries {
                let cite = memory::cite(&tx, handles, principal, checkout, entry)?;
                if !cites.contains(&cite) {
                    cites.push(cite);
                }
            }
            record.cites = cites;
        }
        None if request.id.is_none() => return Err(bad("about needs 1 to 50 entries")),
        None => confirm(&tx, checkout, &mut record.cites)?,
    }
    if record.kind == "note" && record.cites.iter().all(|cite| cite.key.is_empty()) {
        return Err(bad("a note needs an about entry that names a fact"));
    }

    record.saved_at = now;
    if request.id.is_some() {
        tx.execute(
            "UPDATE record SET title = ?3, body = ?4, origin = ?5, saved_at = ?6 \
             WHERE checkout_id = ?1 AND id = ?2",
            params![
                checkout.id,
                record.id,
                record.title,
                record.body,
                record.origin,
                now
            ],
        )?;
    } else {
        tx.execute(
            "INSERT INTO record (checkout_id, id, kind, title, body, origin, base, saved_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7)",
            params![
                checkout.id,
                record.id,
                record.kind,
                record.title,
                record.body,
                record.origin,
                now
            ],
        )?;
    }
    tx.execute(
        "DELETE FROM record_cite WHERE checkout_id = ?1 AND record_id = ?2",
        params![checkout.id, record.id],
    )?;
    for (position, cite) in record.cites.iter().enumerate() {
        tx.execute(
            "INSERT INTO record_cite (checkout_id, record_id, position, path, key, start_line, end_line, digest) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                checkout.id,
                record.id,
                position as i64,
                cite.path,
                cite.key,
                cite.start,
                cite.end,
                cite.digest
            ],
        )?;
    }
    let revision = record.revision();
    tx.commit()?;
    Ok(reply(200, json!({"id": record.id, "revision": revision})))
}

/// Each cite that is still there takes its current lines and digest. A cite that is gone stays as
/// it was, so the record stays stale.
fn confirm(conn: &Connection, checkout: &Checkout, cites: &mut [Cite]) -> rusqlite::Result<()> {
    for cite in cites.iter_mut().filter(|cite| !cite.path.is_empty()) {
        let Some((digest, lines)) = memory::indexed(conn, checkout, &cite.path)? else {
            continue;
        };
        if cite.key.is_empty() {
            if 1 <= cite.start && cite.start <= cite.end && cite.end <= lines {
                cite.digest = digest;
            }
        } else if let Some(fact) = memory::keyed(conn, checkout, &cite.key, &cite.path)? {
            cite.start = fact.start_line;
            cite.end = fact.end_line;
            cite.digest = digest;
        }
    }
    Ok(())
}

/// Deletes a record and its cites. A record that is not there is a 404.
pub fn forget(registry: &Registry, checkout: &Checkout, id: &str) -> Reply {
    let deleted = registry.conn().execute(
        "DELETE FROM record WHERE checkout_id = ?1 AND id = ?2",
        params![checkout.id, id],
    );
    match deleted {
        Ok(0) => query::reason(404, "no such record"),
        Ok(_) => reply(200, json!({"forgot": id})),
        Err(error) => query::internal(error),
    }
}

/// Every record of a checkout: features first by title, then notes, newest first. Each one says
/// what its cites say now, and whether one of them changed or is missing.
pub fn list(
    registry: &Registry,
    handles: &Mutex<Handles>,
    principal: &str,
    checkout: &Checkout,
) -> Reply {
    match listed(registry, handles, principal, checkout) {
        Ok(body) => reply(200, body),
        Err(error) => query::internal(error),
    }
}

fn listed(
    registry: &Registry,
    handles: &Mutex<Handles>,
    principal: &str,
    checkout: &Checkout,
) -> rusqlite::Result<Value> {
    let mut conn = registry.conn();
    let tx = conn.transaction()?;
    let snapshot = graph::current_snapshot(&tx, &checkout.id)?;
    let ids: Vec<String> = memory::query_list(
        &tx,
        "SELECT id FROM record WHERE checkout_id = ?1 ORDER BY kind = 'note', title, saved_at DESC, id",
        [&checkout.id],
        |row| row.get(0),
    )?;
    let mut records = Vec::new();
    for id in ids {
        let Some(record) = load(&tx, &checkout.id, &id)? else {
            continue;
        };
        let mut about = Vec::new();
        let mut stale = false;
        for cite in &record.cites {
            let value = memory::evidence_value(&tx, handles, principal, checkout, &snapshot, cite)?;
            stale |= value.get("changed").is_some() || value.get("missing").is_some();
            about.push(value);
        }
        let mut row = json!({
            "id": record.id,
            "kind": record.kind,
            "body": record.body,
            "by": record.origin,
            "saved_at": record.saved_at,
            "revision": record.revision(),
            "about": about,
        });
        if record.kind == "feature" {
            row["title"] = json!(record.title);
        }
        if stale {
            row["stale"] = json!(true);
        }
        records.push(row);
    }
    tx.commit()?;
    Ok(json!({"snapshot": memory::short(&snapshot), "records": records}))
}

fn load(conn: &Connection, checkout: &str, id: &str) -> rusqlite::Result<Option<Stored>> {
    let row = conn
        .query_row(
            "SELECT kind, title, body, origin, saved_at FROM record WHERE checkout_id = ?1 AND id = ?2",
            params![checkout, id],
            |row| {
                Ok(Stored {
                    id: id.to_string(),
                    kind: row.get(0)?,
                    title: row.get(1)?,
                    body: row.get(2)?,
                    origin: row.get(3)?,
                    saved_at: row.get(4)?,
                    cites: Vec::new(),
                })
            },
        )
        .optional()?;
    let Some(mut record) = row else {
        return Ok(None);
    };
    record.cites = memory::query_list(
        conn,
        "SELECT path, key, start_line, end_line, digest FROM record_cite \
         WHERE checkout_id = ?1 AND record_id = ?2 ORDER BY position",
        params![checkout, id],
        |row| {
            Ok(Cite {
                path: row.get(0)?,
                key: row.get(1)?,
                start: row.get(2)?,
                end: row.get(3)?,
                digest: row.get(4)?,
            })
        },
    )?;
    Ok(Some(record))
}

/// A record as an answer shows it. `stale` is set when a file it cites changed or is gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub origin: String,
    pub stale: bool,
}

/// The records of one checkout that cite `key`, oldest first.
pub fn on(registry: &Registry, checkout: &str, key: &str) -> rusqlite::Result<Vec<Shown>> {
    shown_in(&registry.conn(), checkout, key)
}

pub(crate) fn shown_in(
    conn: &Connection,
    checkout: &str,
    key: &str,
) -> rusqlite::Result<Vec<Shown>> {
    let mut stmt = conn.prepare(
        "SELECT r.id, r.kind, r.title, r.body, r.origin, EXISTS ( \
                SELECT 1 FROM record_cite c WHERE c.checkout_id = r.checkout_id AND c.record_id = r.id \
                AND c.path <> '' AND NOT EXISTS ( \
                    SELECT 1 FROM file f WHERE f.checkout_id = c.checkout_id \
                    AND f.path = c.path AND f.digest = c.digest AND c.digest <> '')) \
             FROM record r WHERE r.checkout_id = ?1 AND EXISTS ( \
                SELECT 1 FROM record_cite k WHERE k.checkout_id = r.checkout_id \
                AND k.record_id = r.id AND k.key = ?2) \
             ORDER BY r.saved_at, r.id",
    )?;
    let rows = stmt.query_map(params![checkout, key], |row| {
        Ok(Shown {
            id: row.get(0)?,
            kind: row.get(1)?,
            title: row.get(2)?,
            body: row.get(3)?,
            origin: row.get(4)?,
            stale: row.get(5)?,
        })
    })?;
    rows.collect()
}

/// Keys that features cite, each with whether the title is `text` in any case. Only features whose
/// title contains `text` count.
// ponytail: every feature title of the checkout is read for each find. Upgrade path: an index on the title words.
pub(crate) fn titled_keys(
    conn: &Connection,
    checkout: &str,
    text: &str,
) -> rusqlite::Result<Vec<(String, bool)>> {
    memory::query_list(
        conn,
        "SELECT c.key, lower(r.title) = lower(?2) FROM record r \
         JOIN record_cite c ON c.checkout_id = r.checkout_id AND c.record_id = r.id \
         WHERE r.checkout_id = ?1 AND r.kind = 'feature' AND c.key <> '' \
         AND instr(lower(r.title), lower(?2)) > 0",
        params![checkout, text],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
}

/// The facts of the features titled `title` in any case, and how many of the keys they cite are
/// gone. None when no feature has that title.
pub(crate) fn feature_facts(
    conn: &Connection,
    checkout: &str,
    title: &str,
) -> rusqlite::Result<Option<(Vec<Location>, usize)>> {
    let keys: Vec<Option<String>> = memory::query_list(
        conn,
        "SELECT c.key FROM record r LEFT JOIN record_cite c \
         ON c.checkout_id = r.checkout_id AND c.record_id = r.id AND c.key <> '' \
         WHERE r.checkout_id = ?1 AND r.kind = 'feature' AND lower(r.title) = lower(?2)",
        params![checkout, title],
        |row| row.get(0),
    )?;
    if keys.is_empty() {
        return Ok(None);
    }
    let keys: BTreeSet<String> = keys.into_iter().flatten().collect();
    let mut facts = Vec::new();
    let mut gone = 0;
    for key in keys {
        let found = query::facts_by_key(conn, checkout, &key)?;
        if found.is_empty() {
            gone += 1;
        }
        facts.extend(found);
    }
    Ok(Some((facts, gone)))
}

/// Keys cited by features whose title words (three or more characters) are all among `words`.
/// `words` are lower case.
// ponytail: every feature cite of the checkout is read for each context. Upgrade path: an index on the title words.
pub(crate) fn keys_of_titles_in(
    conn: &Connection,
    checkout: &str,
    words: &[String],
) -> rusqlite::Result<Vec<String>> {
    let pairs: Vec<(String, String)> = memory::query_list(
        conn,
        "SELECT r.title, c.key FROM record r \
         JOIN record_cite c ON c.checkout_id = r.checkout_id AND c.record_id = r.id \
         WHERE r.checkout_id = ?1 AND r.kind = 'feature' AND c.key <> ''",
        [checkout],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let mut keys: Vec<String> = pairs
        .into_iter()
        .filter(|(title, _)| {
            let parts: Vec<String> = title
                .split(|ch: char| !ch.is_alphanumeric())
                .filter(|part| part.chars().count() >= 3)
                .map(str::to_lowercase)
                .collect();
            !parts.is_empty() && parts.iter().all(|part| words.contains(part))
        })
        .map(|(_, key)| key)
        .collect();
    keys.sort();
    keys.dedup();
    Ok(keys)
}

/// A refusal of the request, as a bad request.
fn bad(message: &str) -> Reply {
    query::reason(400, message)
}

fn reply(status: u16, value: Value) -> Reply {
    Reply {
        status,
        body: value.to_string(),
    }
}
