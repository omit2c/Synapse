//! Handover: a task is saved by one client and resumed by another. A save keeps where the work
//! stands and the evidence it cites. A resume reads that back with what changed in the code since
//! the save. Saved text is project data: it is returned as given and never acted on.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;

use axum::extract::Query;
use axum::http::Uri;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::auth::random_hex;
use crate::budget;
use crate::graph::{self, Location};
use crate::query::{self, Handles, Reply};
use crate::registry::{Checkout, Registry};

pub(crate) const TITLE_MAX: usize = 200;
pub(crate) const BY_MAX: usize = 64;
pub(crate) const ENTRY_MAX: usize = 1000;
const LIST_MAX: usize = 50;
const CHANGED_MAX: usize = 50;
const DEFAULT_BUDGET: u64 = 1500;

// A failed statement answers 500 with the same body as every other internal error.
impl From<rusqlite::Error> for Reply {
    fn from(error: rusqlite::Error) -> Reply {
        query::internal(error)
    }
}

/// A save, as `POST /api/save` reads it. Unknown names and values of the wrong type are refused.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Save {
    pub path: String,
    pub workspace: Option<String>,
    pub task: Option<String>,
    pub title: Option<String>,
    pub by: Option<String>,
    #[serde(default)]
    pub done: Vec<String>,
    #[serde(default)]
    pub pending: Vec<String>,
    #[serde(default)]
    pub questions: Vec<String>,
    #[serde(default)]
    pub decisions: Vec<String>,
    #[serde(default)]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub close: bool,
}

impl Save {
    /// Reads and checks a save body. Text is trimmed before the limits are applied.
    pub fn parse(bytes: &[u8]) -> Result<Save, Reply> {
        let mut save: Save = serde_json::from_slice(bytes)
            .map_err(|error| bad(&format!("expected JSON for a save: {error}")))?;
        if !Path::new(&save.path).is_absolute() {
            return Err(bad("path must be an absolute path"));
        }
        save.title = save
            .title
            .as_deref()
            .map(|text| line("title", text, TITLE_MAX))
            .transpose()?;
        save.by = save
            .by
            .as_deref()
            .map(|text| line("by", text, BY_MAX))
            .transpose()?;
        save.done = entries("done", save.done)?;
        save.pending = entries("pending", save.pending)?;
        save.questions = entries("questions", save.questions)?;
        save.decisions = entries("decisions", save.decisions)?;
        save.evidence = entries("evidence", save.evidence)?;
        let empty = save.done.is_empty()
            && save.pending.is_empty()
            && save.questions.is_empty()
            && save.decisions.is_empty()
            && save.evidence.is_empty();
        if empty && !save.close && save.title.is_none() {
            return Err(bad("nothing to save: give an entry, close or a new title"));
        }
        Ok(save)
    }
}

/// A resume, as `GET /api/resume` reads it.
pub struct Resume {
    pub task: String,
    pub path: String,
    pub workspace: Option<String>,
    pub budget: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResumeParams {
    task: Option<String>,
    path: Option<String>,
    workspace: Option<String>,
    budget: Option<String>,
}

impl Resume {
    pub fn parse(uri: &Uri) -> Result<Resume, Reply> {
        let Query(params) = Query::<ResumeParams>::try_from_uri(uri)
            .map_err(|error| query::reason(400, &format!("invalid parameters: {error}")))?;
        let task = params.task.ok_or_else(|| bad("task is required"))?;
        let path = params
            .path
            .filter(|path| Path::new(path).is_absolute())
            .ok_or_else(|| bad("path must be an absolute path"))?;
        let budget = query::parse_budget(params.budget.as_deref(), DEFAULT_BUDGET)?;
        Ok(Resume {
            task,
            path,
            workspace: params.workspace,
            budget,
        })
    }
}

/// Saves the state of a task, or of a new one, in one immediate transaction. A refusal stores nothing.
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
    let (task, is_new) = match &request.task {
        Some(id) => {
            task_of(&tx, id, checkout.project_id)?.ok_or_else(no_task)?;
            (id.clone(), false)
        }
        None => {
            if request.title.is_none() {
                return Err(bad("a new task needs a title"));
            }
            // ponytail: an id collision is a 500. Upgrade path: retry the insert with a new id.
            (random_hex()[..8].to_string(), true)
        }
    };
    let cites = request
        .evidence
        .iter()
        .map(|entry| cite(&tx, handles, principal, checkout, entry))
        .collect::<Result<Vec<Cite>, Reply>>()?;

    let now = now_secs();
    if is_new {
        tx.execute(
            "INSERT INTO task (id, checkout_id, title, closed, personal, created_at) \
             VALUES (?1, ?2, ?3, ?4, 0, ?5)",
            params![task, checkout.id, request.title, request.close, now],
        )?;
    } else {
        tx.execute(
            "UPDATE task SET closed = ?2, title = COALESCE(?3, title) WHERE id = ?1",
            params![task, request.close, request.title],
        )?;
    }
    let snapshot = graph::current_snapshot(&tx, &checkout.id)?;
    let by = request.by.as_deref().unwrap_or("unknown");
    tx.execute(
        "INSERT INTO handover (task_id, checkout_id, saved_by, snapshot, saved_at) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![task, checkout.id, by, snapshot, now],
    )?;
    let save_id = tx.last_insert_rowid();
    let items = [
        ("pending", &request.pending),
        ("question", &request.questions),
        ("decision", &request.decisions),
        ("done", &request.done),
    ];
    for (kind, list) in items {
        for (position, body) in list.iter().enumerate() {
            tx.execute(
                "INSERT INTO handover_item (handover_id, kind, position, body) VALUES (?1, ?2, ?3, ?4)",
                params![save_id, kind, position as i64, body],
            )?;
        }
    }
    for (position, cite) in cites.iter().enumerate() {
        tx.execute(
            "INSERT INTO handover_evidence (handover_id, position, path, key, start_line, end_line, digest) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                save_id,
                position as i64,
                cite.path,
                cite.key,
                cite.start,
                cite.end,
                cite.digest
            ],
        )?;
    }
    // The files as this save saw them. The next resume compares against these.
    tx.execute("DELETE FROM task_file WHERE task_id = ?1", [&task])?;
    tx.execute(
        "INSERT INTO task_file (task_id, path, digest) \
         SELECT ?1, path, digest FROM file WHERE checkout_id = ?2 AND digest <> ''",
        params![task, checkout.id],
    )?;
    let saves: i64 = tx.query_row(
        "SELECT COUNT(*) FROM handover WHERE task_id = ?1",
        [&task],
        |row| row.get(0),
    )?;
    tx.commit()?;
    Ok(json_reply(
        200,
        json!({"task": task, "saves": saves, "snapshot": short(&snapshot)}),
    ))
}

/// The state of a task as the latest save left it, with what changed in this checkout since.
pub fn resume(
    registry: &Registry,
    handles: &Mutex<Handles>,
    principal: &str,
    checkout: &Checkout,
    request: &Resume,
) -> Reply {
    let mut conn = registry.conn();
    match resume_in(&mut conn, handles, principal, checkout, request) {
        Ok(reply) | Err(reply) => reply,
    }
}

fn resume_in(
    conn: &mut Connection,
    handles: &Mutex<Handles>,
    principal: &str,
    checkout: &Checkout,
    request: &Resume,
) -> Result<Reply, Reply> {
    let tx = conn.transaction()?;
    let task = task_of(&tx, &request.task, checkout.project_id)?.ok_or_else(no_task)?;
    let (latest, by, saved_at): (i64, String, i64) = tx.query_row(
        "SELECT id, saved_by, saved_at FROM handover WHERE task_id = ?1 ORDER BY id DESC LIMIT 1",
        [&task.id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let saves: i64 = tx.query_row(
        "SELECT COUNT(*) FROM handover WHERE task_id = ?1",
        [&task.id],
        |row| row.get(0),
    )?;
    let state = query::index_state(&tx, &checkout.id)?;
    let snapshot = graph::current_snapshot(&tx, &checkout.id)?;

    let mut task_json = json!({
        "id": task.id,
        "title": task.title,
        "by": by,
        "saves": saves,
        "saved_at": saved_at,
    });
    if task.closed {
        task_json["closed"] = json!(true);
    }
    let mut entries = Vec::new();
    for (part, kind) in [(Part::Pending, "pending"), (Part::Question, "question")] {
        for body in strings(
            &tx,
            "SELECT body FROM handover_item WHERE handover_id = ?1 AND kind = ?2 ORDER BY position",
            params![latest, kind],
        )? {
            entries.push(Entry {
                part,
                value: json!(body),
            });
        }
    }
    for body in across_saves(&tx, &task.id, "decision")? {
        entries.push(Entry {
            part: Part::Decision,
            value: body,
        });
    }
    let evidence = query_list(
        &tx,
        "SELECT path, key, start_line, end_line, digest FROM handover_evidence \
         WHERE handover_id = ?1 ORDER BY position",
        [latest],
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
    for cite in &evidence {
        entries.push(Entry {
            part: Part::Evidence,
            value: evidence_value(&tx, handles, principal, checkout, &snapshot, cite)?,
        });
    }
    for body in across_saves(&tx, &task.id, "done")? {
        entries.push(Entry {
            part: Part::Done,
            value: body,
        });
    }
    if task.personal {
        for body in strings(
            &tx,
            "SELECT body FROM personal_note ORDER BY created_at, id",
            [],
        )? {
            entries.push(Entry {
                part: Part::Personal,
                value: json!(body),
            });
        }
    }
    let changes = changes(&tx, &task.id, &checkout.id)?;
    for (path, change) in changes.iter().take(CHANGED_MAX) {
        entries.push(Entry {
            part: Part::Changed,
            value: json!({"path": path, "change": change}),
        });
    }
    let mut totals = [0usize; PARTS.len()];
    for entry in &entries {
        totals[entry.part as usize] += 1;
    }
    totals[Part::Changed as usize] = changes.len();
    tx.commit()?;

    let gathered = Gathered {
        snapshot: short(&snapshot).to_string(),
        state,
        task: task_json,
        entries,
        totals,
    };
    match budget::fit(gathered.entries.len(), request.budget, |count| {
        render(&gathered, count)
    }) {
        Ok(fitted) => Ok(Reply {
            status: 200,
            body: fitted.body,
        }),
        Err(needed) => Ok(json_reply(
            422,
            json!({"error": "budget too small", "needed": needed}),
        )),
    }
}

/// What a resume gathered, in the order its answer lists it. A prefix of `entries` is an answer.
struct Gathered {
    snapshot: String,
    state: Option<String>,
    task: Value,
    entries: Vec<Entry>,
    totals: [usize; PARTS.len()],
}

#[derive(Clone, Copy)]
enum Part {
    Pending,
    Question,
    Decision,
    Evidence,
    Done,
    Personal,
    Changed,
}

const PARTS: [Part; 7] = [
    Part::Pending,
    Part::Question,
    Part::Decision,
    Part::Evidence,
    Part::Done,
    Part::Personal,
    Part::Changed,
];

impl Part {
    fn name(self) -> &'static str {
        match self {
            Part::Pending => "pending",
            Part::Question => "questions",
            Part::Decision => "decisions",
            Part::Evidence => "evidence",
            Part::Done => "done",
            Part::Personal => "personal",
            Part::Changed => "changed",
        }
    }
}

struct Entry {
    part: Part,
    value: Value,
}

/// The body for the first `count` entries. Lists with nothing in them are left out, and `omitted`
/// counts what the prefix leaves out, per list.
fn render(gathered: &Gathered, count: usize) -> Value {
    let mut lists: [Vec<Value>; PARTS.len()] = Default::default();
    for entry in &gathered.entries[..count] {
        lists[entry.part as usize].push(entry.value.clone());
    }
    let mut body = Map::new();
    body.insert("snapshot".into(), json!(gathered.snapshot));
    if let Some(state) = &gathered.state {
        body.insert("state".into(), json!(state));
    }
    body.insert("task".into(), gathered.task.clone());
    let mut omitted = Map::new();
    for (part, list) in PARTS.iter().zip(lists) {
        let left = gathered.totals[*part as usize] - list.len();
        if left > 0 {
            omitted.insert(part.name().into(), json!(left));
        }
        if !list.is_empty() {
            body.insert(part.name().into(), Value::Array(list));
        }
    }
    body.insert("omitted".into(), Value::Object(omitted));
    Value::Object(body)
}

/// A piece of evidence: a fact's key with its lines, or a plain range. `digest` is the file's.
/// A key with no path names a fact only, for notes saved before any file was cited.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Cite {
    pub(crate) path: String,
    pub(crate) key: String,
    pub(crate) start: u32,
    pub(crate) end: u32,
    pub(crate) digest: String,
}

/// Resolves one evidence entry for a save: a handle from an earlier answer to the same caller, a
/// fact's exact key, or `path:line` and `path:start-end` inside an indexed file.
pub(crate) fn cite(
    conn: &Connection,
    handles: &Mutex<Handles>,
    principal: &str,
    checkout: &Checkout,
    entry: &str,
) -> Result<Cite, Reply> {
    if query::is_handle(entry) {
        let record = query::lookup(handles, principal, entry)
            .filter(|record| record.checkout == checkout.id)
            .ok_or_else(|| query::reason(410, &format!("unknown or expired handle: {entry}")))?;
        if record.key.is_empty() {
            return range(
                conn,
                checkout,
                entry,
                &record.path,
                record.start,
                record.end,
            );
        }
        let (digest, lines) =
            indexed(conn, checkout, &record.path)?.ok_or_else(|| refused(entry))?;
        return Ok(match keyed(conn, checkout, &record.key, &record.path)? {
            Some(fact) => keyed_cite(fact, digest),
            // The fact left the file, so the whole file stands in for it.
            None => Cite {
                path: record.path,
                key: String::new(),
                start: 1,
                end: lines.max(1),
                digest,
            },
        });
    }
    if let Some(fact) = query::facts_by_key(conn, &checkout.id, entry)?
        .into_iter()
        .next()
    {
        let (digest, _) = indexed(conn, checkout, &fact.path)?.ok_or_else(|| refused(entry))?;
        return Ok(keyed_cite(fact, digest));
    }
    match ranged(entry) {
        Some((path, start, end)) => range(conn, checkout, entry, path, start, end),
        None => Err(refused(entry)),
    }
}

fn keyed_cite(fact: Location, digest: String) -> Cite {
    Cite {
        path: fact.path,
        key: fact.key,
        start: fact.start_line,
        end: fact.end_line,
        digest,
    }
}

/// A plain range, when the indexed file holds those lines now.
fn range(
    conn: &Connection,
    checkout: &Checkout,
    entry: &str,
    path: &str,
    start: u32,
    end: u32,
) -> Result<Cite, Reply> {
    let (digest, lines) = indexed(conn, checkout, path)?.ok_or_else(|| refused(entry))?;
    if start == 0 || start > end || end > lines {
        return Err(refused(entry));
    }
    Ok(Cite {
        path: path.to_string(),
        key: String::new(),
        start,
        end,
        digest,
    })
}

/// `path:line` or `path:start-end`, split at the last colon.
fn ranged(entry: &str) -> Option<(&str, u32, u32)> {
    let (path, lines) = entry.rsplit_once(':')?;
    let (start, end) = match lines.split_once('-') {
        Some((start, end)) => (start.parse().ok()?, end.parse().ok()?),
        None => {
            let line = lines.parse().ok()?;
            (line, line)
        }
    };
    Some((path, start, end))
}

/// The digest and line count of an indexed file, read as it is now. None when the index does not
/// hold the path or could not read it, or the file cannot be read inside the checkout.
pub(crate) fn indexed(
    conn: &Connection,
    checkout: &Checkout,
    path: &str,
) -> rusqlite::Result<Option<(String, u32)>> {
    let listed: Option<String> = conn
        .query_row(
            "SELECT digest FROM file WHERE checkout_id = ?1 AND path = ?2 AND digest <> ''",
            params![checkout.id, path],
            |row| row.get(0),
        )
        .optional()?;
    if listed.is_none() {
        return Ok(None);
    }
    let Ok(Some(bytes)) = query::read_indexed_file(&checkout.root, path) else {
        return Ok(None);
    };
    let lines = String::from_utf8_lossy(&bytes).lines().count() as u32;
    Ok(Some((graph::hex(&Sha256::digest(&bytes)), lines)))
}

/// The first fact with `key` in `path`, with its current lines.
pub(crate) fn keyed(
    conn: &Connection,
    checkout: &Checkout,
    key: &str,
    path: &str,
) -> rusqlite::Result<Option<Location>> {
    Ok(query::facts_by_key(conn, &checkout.id, key)?
        .into_iter()
        .find(|fact| fact.path == path))
}

/// What one saved piece of evidence says now: where it is, whether its file changed since the
/// save, and a handle to open it. A plain range gets a handle only while its file is unchanged.
pub(crate) fn evidence_value(
    conn: &Connection,
    handles: &Mutex<Handles>,
    principal: &str,
    checkout: &Checkout,
    snapshot: &str,
    saved: &Cite,
) -> rusqlite::Result<Value> {
    if saved.path.is_empty() {
        // Only the key is known. Its first fact stands for it, or it is missing.
        let Some(fact) = query::facts_by_key(conn, &checkout.id, &saved.key)?
            .into_iter()
            .next()
        else {
            return Ok(missing(saved));
        };
        let range = (fact.path.as_str(), fact.start_line, fact.end_line);
        let handle = query::issue(handles, principal, &checkout.id, snapshot, &fact.key, range);
        return Ok(json!({
            "at": span(&fact.path, fact.start_line, fact.end_line),
            "key": fact.key,
            "handle": handle,
        }));
    }
    let current: Option<String> = conn
        .query_row(
            "SELECT digest FROM file WHERE checkout_id = ?1 AND path = ?2",
            params![checkout.id, saved.path],
            |row| row.get(0),
        )
        .optional()?;
    let Some(now) = current else {
        return Ok(missing(saved));
    };
    let changed = now != saved.digest;
    if saved.key.is_empty() {
        let mut value = json!({"at": span(&saved.path, saved.start, saved.end)});
        if changed {
            value["changed"] = json!(true);
        } else {
            let range = (saved.path.as_str(), saved.start, saved.end);
            value["handle"] = json!(query::issue(
                handles,
                principal,
                &checkout.id,
                snapshot,
                "",
                range
            ));
        }
        return Ok(value);
    }
    let Some(fact) = keyed(conn, checkout, &saved.key, &saved.path)? else {
        return Ok(missing(saved));
    };
    let range = (fact.path.as_str(), fact.start_line, fact.end_line);
    let handle = query::issue(handles, principal, &checkout.id, snapshot, &fact.key, range);
    let mut value = json!({
        "at": span(&fact.path, fact.start_line, fact.end_line),
        "key": fact.key,
        "handle": handle,
    });
    if changed {
        value["changed"] = json!(true);
    }
    Ok(value)
}

fn missing(saved: &Cite) -> Value {
    let mut value = json!({"missing": true});
    if !saved.path.is_empty() {
        value["at"] = json!(span(&saved.path, saved.start, saved.end));
    }
    if !saved.key.is_empty() {
        value["key"] = json!(saved.key);
    }
    value
}

/// Files that differ from the last save of a task, read from the checkout that asks. Files whose
/// digest is empty are skipped, as the indexer has not read them.
fn changes(
    conn: &Connection,
    task: &str,
    checkout: &str,
) -> rusqlite::Result<Vec<(String, &'static str)>> {
    let saved: BTreeMap<String, String> = query_list(
        conn,
        "SELECT path, digest FROM task_file WHERE task_id = ?1",
        [task],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?
    .into_iter()
    .collect();
    let now: BTreeMap<String, String> = query_list(
        conn,
        "SELECT path, digest FROM file WHERE checkout_id = ?1",
        [checkout],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?
    .into_iter()
    .collect();
    let paths: BTreeSet<&String> = saved.keys().chain(now.keys()).collect();
    Ok(paths
        .into_iter()
        .filter_map(|path| {
            let change = match (saved.get(path), now.get(path)) {
                (_, Some(digest)) if digest.is_empty() => None,
                (None, Some(_)) => Some("added"),
                (Some(_), None) => Some("removed"),
                (Some(then), Some(digest)) if then != digest => Some("edited"),
                _ => None,
            };
            change.map(|change| (path.clone(), change))
        })
        .collect())
}

/// Decisions or done items of every save, newest save first, each in its order inside a save.
fn across_saves(conn: &Connection, task: &str, kind: &str) -> rusqlite::Result<Vec<Value>> {
    query_list(
        conn,
        "SELECT i.body, h.saved_by FROM handover_item i JOIN handover h ON h.id = i.handover_id \
         WHERE h.task_id = ?1 AND i.kind = ?2 ORDER BY h.id DESC, i.position",
        params![task, kind],
        |row| Ok(json!({"text": row.get::<_, String>(0)?, "by": row.get::<_, String>(1)?})),
    )
}

/// A task of `project`. A task of another project is not there, so it reads like a missing one.
struct TaskRow {
    id: String,
    title: String,
    closed: bool,
    personal: bool,
}

fn task_of(conn: &Connection, id: &str, project: i64) -> rusqlite::Result<Option<TaskRow>> {
    conn.query_row(
        "SELECT t.title, t.closed, t.personal FROM task t JOIN checkout c ON c.id = t.checkout_id \
         WHERE t.id = ?1 AND c.project_id = ?2",
        params![id, project],
        |row| {
            Ok(TaskRow {
                id: id.to_string(),
                title: row.get(0)?,
                closed: row.get(1)?,
                personal: row.get(2)?,
            })
        },
    )
    .optional()
}

/// A task as `synapse tasks` lists it.
pub struct Summary {
    pub id: String,
    pub closed: bool,
    pub saves: i64,
    pub title: String,
    pub root: String,
}

impl Registry {
    /// Every task, the one with the newest save first.
    pub fn tasks(&self) -> rusqlite::Result<Vec<Summary>> {
        query_list(
            &self.conn(),
            "SELECT t.id, t.closed, COUNT(h.id), t.title, c.root FROM task t \
             JOIN checkout c ON c.id = t.checkout_id \
             LEFT JOIN handover h ON h.task_id = t.id \
             GROUP BY t.id ORDER BY MAX(h.id) DESC",
            [],
            |row| {
                Ok(Summary {
                    id: row.get(0)?,
                    closed: row.get(1)?,
                    saves: row.get(2)?,
                    title: row.get(3)?,
                    root: row.get(4)?,
                })
            },
        )
    }

    /// Deletes a task and every save of it. False when there is no such task.
    pub fn forget_task(&self, id: &str) -> rusqlite::Result<bool> {
        Ok(self
            .conn()
            .execute("DELETE FROM task WHERE id = ?1", [id])?
            > 0)
    }

    /// Lets a task show the personal notes, or stops it. False when there is no such task.
    pub fn share_personal(&self, task: &str, shared: bool) -> rusqlite::Result<bool> {
        let changed = self.conn().execute(
            "UPDATE task SET personal = ?2 WHERE id = ?1",
            params![task, shared],
        )?;
        Ok(changed > 0)
    }

    /// Adds a private note and returns its id.
    pub fn add_personal(&self, body: &str) -> rusqlite::Result<String> {
        // ponytail: an id collision is a failed insert. Upgrade path: retry with a new id.
        let id = random_hex()[..8].to_string();
        self.conn().execute(
            "INSERT INTO personal_note (id, body, created_at) VALUES (?1, ?2, ?3)",
            params![id, body, now_secs()],
        )?;
        Ok(id)
    }

    /// Every personal note as (id, text), oldest first.
    pub fn personal_notes(&self) -> rusqlite::Result<Vec<(String, String)>> {
        query_list(
            &self.conn(),
            "SELECT id, body FROM personal_note ORDER BY created_at, id",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    }

    /// Deletes a personal note. False when there is no such note.
    pub fn forget_personal(&self, id: &str) -> rusqlite::Result<bool> {
        Ok(self
            .conn()
            .execute("DELETE FROM personal_note WHERE id = ?1", [id])?
            > 0)
    }
}

/// A note as it is stored: trimmed, 1 to 1000 characters, no NUL. None when it does not fit.
pub fn note(text: &str) -> Option<String> {
    let text = text.trim();
    let count = text.chars().count();
    ((1..=ENTRY_MAX).contains(&count) && !text.contains('\0')).then(|| text.to_string())
}

/// Trims each entry of one list and checks the limits of the list.
fn entries(name: &str, list: Vec<String>) -> Result<Vec<String>, Reply> {
    if list.len() > LIST_MAX {
        return Err(bad(&format!("{name}: at most {LIST_MAX} entries")));
    }
    list.iter()
        .map(|text| {
            note(text).ok_or_else(|| {
                bad(&format!(
                    "{name}: each entry is 1 to {ENTRY_MAX} characters without NUL"
                ))
            })
        })
        .collect()
}

/// A short text that must stay on one line, such as a title or a name.
pub(crate) fn line(name: &str, text: &str, max: usize) -> Result<String, Reply> {
    let text = text.trim();
    let count = text.chars().count();
    if (1..=max).contains(&count) && !text.chars().any(char::is_control) {
        Ok(text.to_string())
    } else {
        Err(bad(&format!(
            "{name} must be one line of 1 to {max} characters"
        )))
    }
}

fn bad(message: &str) -> Reply {
    query::reason(400, message)
}

fn refused(entry: &str) -> Reply {
    query::reason(400, &format!("evidence not found: {entry}"))
}

fn no_task() -> Reply {
    query::reason(
        404,
        "no such task in this project. The id may be mistyped, so ask the user for it: `synapse tasks` shows them every id",
    )
}

fn json_reply(status: u16, value: Value) -> Reply {
    Reply {
        status,
        body: value.to_string(),
    }
}

pub(crate) fn short(snapshot: &str) -> &str {
    &snapshot[..16.min(snapshot.len())]
}

fn span(path: &str, start: u32, end: u32) -> String {
    format!("{path}:{start}-{end}")
}

fn now_secs() -> i64 {
    graph::now_millis() / 1000
}

pub(crate) fn query_list<P: rusqlite::Params, T>(
    conn: &Connection,
    sql: &str,
    params: P,
    map: impl FnMut(&rusqlite::Row) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map(params, map)?
        .collect::<rusqlite::Result<Vec<T>>>();
    rows
}

/// One string column, as values in query order.
fn strings<P: rusqlite::Params>(
    conn: &Connection,
    sql: &str,
    params: P,
) -> rusqlite::Result<Vec<String>> {
    query_list(conn, sql, params, |row| row.get(0))
}
