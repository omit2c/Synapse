//! Questions asked of the index: find, explore, impact, context, route and expand.
//!
//! Every answer is one JSON body that fits its budget. The service, the CLI and the MCP adapter
//! all send the same request and print the same body. The database lock is held while the
//! answer is gathered, and released before it is packed or a file is read.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::Query;
use axum::http::Uri;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::budget::{self, Fitted};
use crate::graph::{self, Edge, Link, Location, LOCATIONS};
use crate::knowledge::{self, Shown};
use crate::map;
use crate::registry::{Checkout, Registry, ResolveError};
use crate::uses;

/// The most nodes one query may gather. Reaching it sets `limited`.
const NODE_LIMIT: usize = 500;
/// The most edges one node may follow. Reaching it sets `limited`.
const EDGE_LIMIT: usize = 50;
const DEPTH_MAX: u32 = 12;
// ponytail: a route is searched for from one end, for at most this long each way, and then the answer says that the search is unfinished. Upgrade path: search from both ends.
const ROUTE_TIME: Duration = Duration::from_secs(1);
/// The most lines listed for one file. The rest is counted.
const LINES_SHOWN: usize = 20;
const BUDGET_MAX: u64 = 20_000;
const QUERY_MAX: usize = 256;
/// The indexer reads at most this much of a file, so an answer never reads more.
const SIZE_LIMIT: u64 = 2 * 1024 * 1024;

/// The query string of a request. Unknown names are a 400.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    q: Option<String>,
    handle: Option<String>,
    path: Option<String>,
    workspace: Option<String>,
    budget: Option<String>,
    snapshot: Option<String>,
    tokenizer: Option<String>,
    depth: Option<String>,
    within: Option<String>,
    links: Option<String>,
    to: Option<String>,
}

/// An HTTP status and a JSON body. Errors are bodies with an `error` field.
#[derive(Debug)]
pub struct Reply {
    pub status: u16,
    pub body: String,
}

/// Handles issued to principals. A handle names a range of a file at one snapshot.
pub struct Handles {
    secret: [u8; 32],
    ttl: Duration,
    limit: usize,
    held: HashMap<String, Held>,
    order: VecDeque<String>,
}

struct Held {
    record: Record,
    expires: Instant,
}

/// What a handle names: a fact and its file range, in the snapshot and checkout it was issued for.
/// The rest of a range that `expand` cut has no key, so it opens but is no subject.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    principal: String,
    pub(crate) checkout: String,
    snapshot: String,
    pub(crate) key: String,
    pub(crate) path: String,
    pub(crate) start: u32,
    pub(crate) end: u32,
}

impl Handles {
    /// A store whose handles last `ttl` and that keeps at most `limit`, oldest out first.
    pub fn new(ttl: Duration, limit: usize) -> Handles {
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).expect("operating system randomness is unavailable");
        Handles {
            secret,
            ttl,
            limit,
            held: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn handle_of(&self, record: &Record) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.secret);
        for field in [
            &record.principal,
            &record.checkout,
            &record.snapshot,
            &record.key,
            &record.path,
        ] {
            hasher.update((field.len() as u64).to_be_bytes());
            hasher.update(field.as_bytes());
        }
        hasher.update(record.start.to_be_bytes());
        hasher.update(record.end.to_be_bytes());
        graph::hex(&hasher.finalize()[..6])
    }

    /// Stores `record` and returns its handle. The same record gives the same handle.
    fn remember(&mut self, record: Record) -> String {
        let handle = self.handle_of(&record);
        let expires = Instant::now() + self.ttl;
        if let Some(held) = self.held.get_mut(&handle) {
            held.expires = expires;
            held.record = record;
            return handle;
        }
        while self.held.len() >= self.limit {
            match self.order.pop_front() {
                Some(old) => {
                    self.held.remove(&old);
                }
                None => break,
            }
        }
        self.order.push_back(handle.clone());
        self.held.insert(handle.clone(), Held { record, expires });
        handle
    }

    /// The record of `handle` when it is unexpired and was issued to `principal`.
    fn lookup(&mut self, handle: &str, principal: &str) -> Option<Record> {
        let held = self.held.get(handle)?;
        if held.expires <= Instant::now() {
            self.held.remove(handle);
            self.order.retain(|known| known != handle);
            return None;
        }
        (held.record.principal == principal).then(|| held.record.clone())
    }
}

/// Stores a handle for one fact and returns it.
pub(crate) fn issue(
    handles: &Mutex<Handles>,
    principal: &str,
    checkout: &str,
    snapshot: &str,
    key: &str,
    (path, start, end): (&str, u32, u32),
) -> String {
    lock(handles).remember(Record {
        principal: principal.to_string(),
        checkout: checkout.to_string(),
        snapshot: snapshot.to_string(),
        key: key.to_string(),
        path: path.to_string(),
        start,
        end,
    })
}

fn lock(handles: &Mutex<Handles>) -> MutexGuard<'_, Handles> {
    handles.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What `handle` names, when it was issued to `principal` and has not expired.
pub(crate) fn lookup(handles: &Mutex<Handles>, principal: &str, handle: &str) -> Option<Record> {
    lock(handles).lookup(handle, principal)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Find,
    Explore,
    Impact,
    Context,
    Route,
}

enum Request {
    Search {
        kind: Kind,
        text: String,
        path: PathBuf,
        workspace: Option<String>,
        budget: u64,
        snapshot: Option<String>,
        depth: u32,
        data: bool,
        to: Option<String>,
    },
    Expand {
        handle: String,
        budget: u64,
    },
}

fn fail(status: u16, body: Value) -> Reply {
    Reply {
        status,
        body: body.to_string(),
    }
}

pub(crate) fn reason(status: u16, message: &str) -> Reply {
    fail(status, json!({ "error": message }))
}

pub(crate) fn is_handle(text: &str) -> bool {
    text.len() == 12
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(crate) fn parse_budget(raw: Option<&str>, default: u64) -> Result<u64, Reply> {
    match raw {
        None => Ok(default),
        Some(text) => match text.parse::<u64>() {
            Ok(value) if (1..=BUDGET_MAX).contains(&value) => Ok(value),
            _ => Err(reason(400, "budget must be a whole number from 1 to 20000")),
        },
    }
}

/// Whether only the links that move data are asked for.
fn only_data(links: Option<&str>) -> Result<bool, Reply> {
    match links {
        None => Ok(false),
        Some("data") => Ok(true),
        Some(_) => Err(reason(400, "links must be data, or left out for all")),
    }
}

impl Request {
    fn parse(route: &str, params: Params) -> Result<Request, Reply> {
        if route == "/api/expand" {
            if params.path.is_some()
                || params.workspace.is_some()
                || params.snapshot.is_some()
                || params.tokenizer.is_some()
                || params.depth.is_some()
                || params.links.is_some()
                || params.to.is_some()
                || params.q.is_some()
            {
                return Err(reason(400, "expand takes handle and budget only"));
            }
            let handle = params
                .handle
                .ok_or_else(|| reason(400, "handle is required"))?;
            if !is_handle(&handle) {
                return Err(reason(400, "handle must be 12 lowercase hex characters"));
            }
            let budget = parse_budget(params.budget.as_deref(), 1500)?;
            return Ok(Request::Expand { handle, budget });
        }
        if params.handle.is_some() {
            return Err(reason(400, "handle is a parameter of expand only"));
        }
        let kind = match route {
            "/api/find" => Kind::Find,
            "/api/explore" => Kind::Explore,
            "/api/impact" => Kind::Impact,
            "/api/context" => Kind::Context,
            "/api/route" => Kind::Route,
            _ => return Err(reason(404, "not found")),
        };
        if let Some(tokenizer) = &params.tokenizer {
            if tokenizer != "estimate" {
                return Err(reason(
                    400,
                    "tokenizer must be estimate, the only one offered",
                ));
            }
        }
        let text = params.q.ok_or_else(|| reason(400, "q is required"))?;
        if text.is_empty() || text.chars().count() > QUERY_MAX || text.contains('\0') {
            return Err(reason(400, "q must be 1 to 256 characters"));
        }
        let path = params
            .path
            .filter(|path| Path::new(path).is_absolute())
            .ok_or_else(|| reason(400, "path must be an absolute path"))?;
        let depth = match (kind, params.depth.as_deref()) {
            // Who uses a fact is the first question. What those users reach is asked for by depth.
            (Kind::Impact, None) => 1,
            (Kind::Explore, None) => DEPTH_MAX,
            (Kind::Explore | Kind::Impact, Some(text)) => match text.parse::<u32>() {
                Ok(value) if (1..=DEPTH_MAX).contains(&value) => value,
                _ => return Err(reason(400, "depth must be a whole number from 1 to 12")),
            },
            (_, Some(_)) => return Err(reason(400, "depth applies to explore and impact")),
            _ => DEPTH_MAX,
        };
        let data = only_data(params.links.as_deref())?;
        if data && !matches!(kind, Kind::Explore | Kind::Impact | Kind::Route) {
            return Err(reason(
                400,
                "links applies to explore, impact, route and map",
            ));
        }
        match (kind == Kind::Route, &params.to) {
            (true, None) => return Err(reason(400, "to is required")),
            (false, Some(_)) => return Err(reason(400, "to is a parameter of route only")),
            (_, Some(to))
                if to.is_empty() || to.chars().count() > QUERY_MAX || to.contains('\0') =>
            {
                return Err(reason(400, "to must be 1 to 256 characters"));
            }
            _ => {}
        }
        if let Some(snapshot) = &params.snapshot {
            let valid = (16..=64).contains(&snapshot.len())
                && snapshot.bytes().all(|byte| byte.is_ascii_hexdigit());
            if !valid {
                return Err(reason(400, "snapshot must be 16 to 64 hex characters"));
            }
        }
        let default = if kind == Kind::Find { 500 } else { 1500 };
        let budget = parse_budget(params.budget.as_deref(), default)?;
        Ok(Request::Search {
            kind,
            text,
            path: PathBuf::from(path),
            workspace: params.workspace,
            budget,
            snapshot: params
                .snapshot
                .map(|snapshot| snapshot.to_ascii_lowercase()),
            depth,
            data,
            to: params.to,
        })
    }
}

/// The paths that `answer` serves.
pub fn is_route(path: &str) -> bool {
    matches!(
        path,
        "/api/find"
            | "/api/explore"
            | "/api/impact"
            | "/api/context"
            | "/api/route"
            | "/api/expand"
            | "/api/map"
    )
}

/// Answers the request in `uri` for `principal`. `uri` is the path and query of `/api/...`.
pub fn answer(registry: &Registry, handles: &Mutex<Handles>, principal: &str, uri: &Uri) -> Reply {
    let params = match Query::<Params>::try_from_uri(uri) {
        Ok(Query(params)) => params,
        Err(error) => return reason(400, &format!("invalid parameters: {error}")),
    };
    if uri.path() == "/api/map" {
        return map(registry, handles, principal, params);
    }
    if params.within.is_some() {
        return reason(400, "within is a parameter of map only");
    }
    let request = match Request::parse(uri.path(), params) {
        Ok(request) => request,
        Err(reply) => return reply,
    };
    match request {
        Request::Search {
            kind,
            text,
            path,
            workspace,
            budget,
            snapshot,
            depth,
            data,
            to,
        } => search(
            registry,
            handles,
            principal,
            &Search {
                kind,
                text,
                path,
                workspace,
                budget,
                snapshot,
                depth,
                data,
                to,
            },
        ),
        Request::Expand { handle, budget } => expand(registry, handles, principal, &handle, budget),
    }
}

fn map(registry: &Registry, handles: &Mutex<Handles>, principal: &str, params: Params) -> Reply {
    let others = [
        &params.q,
        &params.handle,
        &params.budget,
        &params.snapshot,
        &params.tokenizer,
        &params.depth,
        &params.to,
    ];
    if others.iter().any(|other| other.is_some()) {
        return reason(400, "map takes path, workspace, within and links only");
    }
    let Some(path) = params.path.filter(|path| Path::new(path).is_absolute()) else {
        return reason(400, "path must be an absolute path");
    };
    let data = match only_data(params.links.as_deref()) {
        Ok(data) => data,
        Err(reply) => return reply,
    };
    map::answer(
        registry,
        handles,
        principal,
        Path::new(&path),
        params.workspace.as_deref(),
        params.within.as_deref().unwrap_or(""),
        data,
    )
}

struct Search {
    kind: Kind,
    text: String,
    path: PathBuf,
    workspace: Option<String>,
    budget: u64,
    snapshot: Option<String>,
    depth: u32,
    /// Follow only the links that move data.
    data: bool,
    /// Where a route ends.
    to: Option<String>,
}

pub(crate) fn resolve_error(error: ResolveError) -> Reply {
    match error {
        ResolveError::NotRegistered => reason(404, "not registered"),
        ResolveError::Ambiguous(workspaces) => fail(
            409,
            json!({"error": "registered in several workspaces", "workspaces": workspaces}),
        ),
        ResolveError::Escapes => reason(403, "path leaves its checkout through a link"),
        other => {
            eprintln!("synapse: {other}");
            reason(500, "internal error")
        }
    }
}

pub(crate) fn internal(error: impl std::fmt::Display) -> Reply {
    eprintln!("synapse: {error}");
    reason(500, "internal error")
}

fn search(
    registry: &Registry,
    handles: &Mutex<Handles>,
    principal: &str,
    search: &Search,
) -> Reply {
    let checkout = match registry.resolve(&search.path, search.workspace.as_deref()) {
        Ok(checkout) => checkout,
        Err(error) => return resolve_error(error),
    };
    let gathered = match gather(registry, handles, principal, &checkout, search) {
        Ok(gathered) => gathered,
        Err(reply) => return reply,
    };
    let fitted = budget::fit(gathered.entries.len(), search.budget, |count| {
        render(&gathered, count)
    });
    let fitted = match fitted {
        Ok(fitted) => fitted,
        Err(needed) => return fail(422, json!({"error": "budget too small", "needed": needed})),
    };
    remember_included(handles, &gathered.entries[..fitted.count]);
    Reply {
        status: 200,
        body: fitted.body,
    }
}

/// Subjects and walks run here, inside one read transaction on the registry connection.
fn gather(
    registry: &Registry,
    handles: &Mutex<Handles>,
    principal: &str,
    checkout: &Checkout,
    search: &Search,
) -> Result<Gathered, Reply> {
    // A subject that is a handle is looked up before the database lock is taken.
    let subject_handle = if search.kind == Kind::Explore || search.kind == Kind::Impact {
        if is_handle(&search.text) {
            let record = lock(handles).lookup(&search.text, principal);
            match record {
                Some(record) if record.checkout == checkout.id => Some(record),
                _ => return Err(reason(410, "unknown or expired handle")),
            }
        } else {
            None
        }
    } else {
        None
    };

    let mut conn = registry.conn();
    let tx = conn.transaction().map_err(internal)?;
    let snapshot = graph::current_snapshot(&tx, &checkout.id).map_err(internal)?;
    if let Some(expected) = &search.snapshot {
        if !snapshot.starts_with(expected) {
            return Err(stale(&snapshot));
        }
    }
    if let Some(record) = &subject_handle {
        if record.snapshot != snapshot {
            return Err(stale(&snapshot));
        }
    }
    let state = index_state(&tx, &checkout.id).map_err(internal)?;
    let within = within(&checkout.root, &search.path);
    let mut hint = None;
    // The direct uses by file, and the search for uses that no link shows.
    let mut uses = None;

    let (nodes, limited) = match search.kind {
        Kind::Find => {
            let (found, limited) =
                find(&tx, &checkout.id, &search.text, &within).map_err(internal)?;
            if found.is_empty() {
                hint = Some(FIND_NOTHING.to_string());
            }
            (plain(found), limited)
        }
        Kind::Context => {
            let (nodes, limited) =
                context(&tx, &checkout.id, &search.text, &within).map_err(internal)?;
            if nodes.is_empty() {
                hint = Some(CONTEXT_NOTHING.to_string());
            }
            (nodes, limited)
        }
        Kind::Route => {
            let (nodes, limited, said) =
                route(&tx, &checkout.id, search, &within).map_err(internal)?;
            hint = Some(said);
            (nodes, limited)
        }
        Kind::Explore | Kind::Impact => {
            let dir = if search.kind == Kind::Explore {
                Dir::Forward
            } else {
                Dir::Backward
            };
            let (mut subjects, feature) = match &subject_handle {
                Some(record) => (
                    fact_of_handle(&tx, &checkout.id, record).map_err(internal)?,
                    None,
                ),
                None => subjects_of(&tx, &checkout.id, &search.text).map_err(internal)?,
            };
            let chosen = match feature {
                Some(_) => None,
                None => choose(&mut subjects, &within),
            };
            hint = match (&feature, subjects.as_slice()) {
                (Some((title, gone)), _) => Some(feature_said(title, *gone, dir)),
                (None, []) => Some(SUBJECT_NOTHING.to_string()),
                (None, [only]) if only.kind == "file" => Some(FILE_NOTHING.to_string()),
                (None, [_]) => chosen,
                (None, _) => Some(SUBJECT_SEVERAL.to_string()),
            };
            // A feature's facts are listed for impact and walked together for explore.
            let listed = match &feature {
                Some(_) => dir == Dir::Backward,
                None => subjects.len() > 1,
            };
            match subjects.len() {
                0 => (Vec::new(), false),
                1 if subjects[0].kind == "file" => (plain(subjects), false),
                _ if listed => (
                    subjects
                        .into_iter()
                        .map(|loc| Node {
                            ambiguous: true,
                            ..Node::root(loc)
                        })
                        .collect(),
                    false,
                ),
                _ => {
                    let members = if dir == Dir::Backward {
                        members_of(&tx, &checkout.id, &subjects[0].key).map_err(internal)?
                    } else {
                        Vec::new()
                    };
                    if dir == Dir::Backward {
                        let places =
                            uses::direct(&tx, &checkout.id, &subjects[0], &members, search.data)
                                .map_err(internal)?;
                        // A name in a text does not tell what kind of link it would be.
                        let search = if search.data {
                            None
                        } else {
                            uses::search(&tx, &checkout.id, &subjects[0], &places)
                                .map_err(internal)?
                        };
                        uses = Some((places, search));
                    }
                    let (nodes, limited, deeper) = walk(
                        &tx,
                        &checkout.id,
                        subjects,
                        members,
                        (dir, search.data),
                        search.depth,
                    )
                    .map_err(internal)?;
                    // One edge back is the direct users, so what lies behind them is not cut off.
                    let whole = dir == Dir::Backward && search.depth == 1;
                    if dir == Dir::Backward {
                        let mut text = hint.take().map_or(String::new(), |hint| hint + " ");
                        text += if search.data {
                            "`files` is every direct use that moves data, apart from any counted in `omitted`."
                        } else {
                            "`files` is every direct use the index found, apart from any counted in `omitted`."
                        };
                        if whole && deeper {
                            text += " For indirect uses set depth to 2 or more.";
                        }
                        hint = Some(text);
                    }
                    (nodes, limited || (deeper && !whole))
                }
            }
        }
    };

    let mut entries = Vec::new();
    // A module, its class and a method can all contain one gap. The first to list it reports it.
    let mut reported = HashSet::new();
    let handles_guard = lock(handles);
    for (index, node) in nodes.iter().enumerate() {
        let record = Record {
            principal: principal.to_string(),
            checkout: checkout.id.clone(),
            snapshot: snapshot.clone(),
            key: node.loc.key.clone(),
            path: node.loc.path.clone(),
            start: node.loc.start_line,
            end: node.loc.end_line,
        };
        let handle = handles_guard.handle_of(&record);
        entries.push(Entry::item(node, handle, record));
        for unresolved in &node.unresolved {
            entries.push(Entry::unresolved(index, unresolved));
        }
        for (start, end, reason) in gaps_in(&tx, &checkout.id, &node.loc).map_err(internal)? {
            if reported.insert((node.loc.path.clone(), start, end, reason.clone())) {
                entries.push(Entry::gap(index, &node.loc.path, start, end, &reason));
            }
        }
        for note in knowledge::shown_in(&tx, &checkout.id, &node.loc.key).map_err(internal)? {
            entries.push(Entry::note(index, &note));
        }
    }
    drop(handles_guard);
    tx.commit().map_err(internal)?;
    drop(conn);

    // The files are read after the database lock is released.
    if let Some((places, search)) = uses {
        let mut rows: Vec<Entry> = places
            .iter()
            .map(|(path, lines)| Entry::place(Part::File, path, lines))
            .collect();
        if let Some(search) = search {
            let (mentions, unread) = search.run(&checkout.root);
            let mut said = if mentions.is_empty() {
                " No other file has the name in its text, except for other facts of that name."
            } else {
                " `mentions` is every other file with the name in its text, where no link was found."
            }
            .to_string();
            said += &match unread.as_slice() {
                [] => " No text search is needed.".to_string(),
                [path] => format!(" Only {path} could not be searched."),
                [path, rest @ ..] => {
                    format!(" Not searched: {path} and {} more files.", rest.len())
                }
            };
            hint = hint.map(|hint| hint + &said);
            rows.extend(
                mentions
                    .iter()
                    .map(|(path, lines)| Entry::place(Part::Mention, path, lines)),
            );
        }
        // After the subject and before the details, so a small budget keeps the list of files.
        entries.splice(1..1, rows);
    }
    if search.depth > 1 && matches!(search.kind, Kind::Explore | Kind::Impact) {
        let mut ends = ends_of(&nodes);
        if !ends.is_empty() {
            let over = if search.data {
                "links that move data"
            } else {
                "any kind of link"
            };
            let stops = if search.kind == Kind::Explore {
                "a table, a fact that uses nothing more, or a name `outside` the index"
            } else {
                "a service binding, an app, or what nothing else uses"
            };
            let said = format!("`ends` is where the chain stops, over {over}: {stops}.");
            hint = Some(hint.map_or(String::new(), |hint| hint + " ") + &said);
            // Both lists come before the details. Many ends, such as tests, leave room for the files.
            let rest = ends.split_off(ends.len().min(ENDS_FIRST));
            let places = |entry: &Entry| matches!(entry.part, Part::File | Part::Mention);
            let after = entries.iter().rposition(places).map_or(1, |last| last + 1);
            entries.splice(after..after, rest);
            entries.splice(1..1, ends);
        }
    }
    Ok(Gathered {
        snapshot,
        state,
        hint,
        entries,
        limited,
    })
}

/// The ends that come before the files that use the subject.
const ENDS_FIRST: usize = 20;

/// The ends of a walk by file: service bindings, tables and apps, then what nothing leads beyond,
/// the furthest first and tests last. After them come the names that are not in the index.
fn ends_of(nodes: &[Node]) -> Vec<Entry> {
    let border =
        |node: &Node| matches!(node.loc.kind.as_str(), "service-binding" | "table" | "app");
    let mut found: Vec<&Node> = nodes
        .iter()
        .filter(|node| node.end || (node.depth > 0 && border(node)))
        .collect();
    found.sort_by_key(|node| (is_test(&node.loc), !border(node), Reverse(node.depth)));
    let mut files: Vec<(&Location, BTreeSet<u32>)> = Vec::new();
    for Node { loc, .. } in found {
        match files
            .iter_mut()
            .find(|(first, _)| first.path == loc.path && first.kind == loc.kind)
        {
            Some((_, lines)) => {
                lines.insert(loc.start_line);
            }
            None => files.push((loc, BTreeSet::from([loc.start_line]))),
        }
    }
    let mut ends: Vec<Entry> = files
        .into_iter()
        .map(|(loc, lines)| {
            let mut entry = Entry::place(Part::End, &loc.path, &lines);
            entry.value["kind"] = json!(loc.kind);
            entry
        })
        .collect();
    let mut outside = HashSet::new();
    for unresolved in nodes.iter().flat_map(|node| &node.unresolved) {
        if outside.insert(&unresolved.to) {
            ends.push(Entry {
                part: Part::End,
                value: json!({"outside": unresolved.to}),
                record: None,
            });
        }
    }
    ends
}

const FIND_NOTHING: &str = "Nothing matches. find takes one name or a part of a path. For a task in words use context. The text may still be in a file, so search the files too.";
const CONTEXT_NOTHING: &str =
    "No fact has one of these words in its name. Search the files instead.";
const SUBJECT_NOTHING: &str = "No fact has this name or key, so this says nothing about its links. Use find with a part of the name to get the key.";
const FILE_NOTHING: &str = "The index found nothing in this file, so this says nothing about its links. Search the files for its name.";
const SUBJECT_SEVERAL: &str = "Several facts fit and none was followed. Ask again with the key of one of them, or with a path to the folder it is in.";

/// The folder or file asked from, relative to the checkout and with `/`. Empty at its root.
fn within(root: &Path, path: &Path) -> String {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let parts: Vec<_> = path
        .strip_prefix(root)
        .map(|rest| rest.components().map(|part| part.as_os_str()).collect())
        .unwrap_or_default();
    parts
        .iter()
        .map(|part| part.to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Whether the file `path` is `within` or lies in it.
fn inside(path: &str, within: &str) -> bool {
    within.is_empty()
        || path
            .strip_prefix(within)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The path asked from chooses between facts of one name.
fn prefer_inside(facts: &mut Vec<Location>, within: &str) {
    if facts.iter().any(|loc| inside(&loc.path, within)) {
        facts.retain(|loc| inside(&loc.path, within));
    }
}

/// Chooses between facts of one name: by the path asked from, then a table or view over a behavior
/// definition or its alias of that name, as `/DMO/AGENCY` names the table. Says what it left out.
fn choose(facts: &mut Vec<Location>, within: &str) -> Option<String> {
    let named = facts.len();
    prefer_inside(facts, within);
    let near = facts.len();
    let keys: HashSet<String> = facts.iter().map(|loc| loc.key.clone()).collect();
    facts.retain(|loc| {
        loc.key.split_once("/BDEF/").is_none_or(|(system, _)| {
            !keys.contains(&format!("{system}/DATA/{}", loc.name.to_ascii_uppercase()))
        })
    });
    let mut said = Vec::new();
    if near < named {
        said.push(format!(
            "The path chose this fact. Others of this name outside it: {}.",
            named - near
        ));
    }
    if facts.len() < near {
        said.push(format!(
            "This is the data object. Behavior definitions also use this name: {}. Use find to get their keys.",
            near - facts.len()
        ));
    }
    (!said.is_empty()).then(|| said.join(" "))
}

fn stale(current: &str) -> Reply {
    fail(
        409,
        json!({"error": "stale snapshot", "snapshot": &current[..16.min(current.len())]}),
    )
}

/// The indexing state when it is not `ready`. Before the first pass there is no row, which reads as `indexing`.
pub(crate) fn index_state(conn: &Connection, checkout: &str) -> rusqlite::Result<Option<String>> {
    let state: Option<String> = conn
        .query_row(
            "SELECT state FROM index_state WHERE checkout_id = ?1",
            [checkout],
            |row| row.get(0),
        )
        .optional()?;
    Ok(match state {
        None => Some("indexing".to_string()),
        Some(state) if state == "ready" => None,
        Some(state) => Some(state),
    })
}

/// What a query gathered, in the order an answer lists it. A prefix of `entries` is an answer.
struct Gathered {
    snapshot: String,
    state: Option<String>,
    /// What to do next, when the answer alone does not say it.
    hint: Option<String>,
    entries: Vec<Entry>,
    limited: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Item,
    Unresolved,
    Gap,
    Note,
    /// A file that uses the subject of impact.
    File,
    /// A file with the name of the subject in its text, and no link to it.
    Mention,
    /// Where the walk ends: a file nothing leads beyond, or a name outside the index.
    End,
}

struct Entry {
    part: Part,
    value: Value,
    record: Option<Record>,
}

impl Entry {
    fn item(node: &Node, handle: String, record: Record) -> Entry {
        let loc = &node.loc;
        let mut value = Map::new();
        value.insert("key".into(), json!(loc.key));
        value.insert("kind".into(), json!(loc.kind));
        value.insert(
            "at".into(),
            json!(range(&loc.path, loc.start_line, loc.end_line)),
        );
        value.insert("handle".into(), json!(handle));
        if let Some(via) = &node.via {
            value.insert("via".into(), json!(via));
        }
        if let Some(from) = node.from {
            value.insert("from".into(), json!(from));
        }
        if let Some(seen) = &node.seen {
            value.insert("seen".into(), json!(seen));
        }
        if node.ambiguous {
            value.insert("ambiguous".into(), json!(true));
        }
        if loc.stale {
            value.insert("stale".into(), json!(true));
        }
        Entry {
            part: Part::Item,
            value: Value::Object(value),
            record: Some(record),
        }
    }

    fn unresolved(from: usize, unresolved: &Unresolved) -> Entry {
        Entry {
            part: Part::Unresolved,
            value: json!({
                "from": from,
                "via": unresolved.via,
                "to": unresolved.to,
                "seen": unresolved.seen,
            }),
            record: None,
        }
    }

    fn gap(from: usize, path: &str, start: u32, end: u32, reason: &str) -> Entry {
        let at = if start == end {
            format!("{path}:{start}")
        } else {
            format!("{path}:{start}-{end}")
        };
        Entry {
            part: Part::Gap,
            value: json!({"from": from, "at": at, "reason": reason}),
            record: None,
        }
    }

    fn place(part: Part, path: &str, lines: &BTreeSet<u32>) -> Entry {
        let shown: Vec<&u32> = lines.iter().take(LINES_SHOWN).collect();
        let mut value = json!({"path": path, "lines": shown});
        if lines.len() > shown.len() {
            value["more"] = json!(lines.len() - shown.len());
        }
        Entry {
            part,
            value,
            record: None,
        }
    }

    fn note(from: usize, note: &Shown) -> Entry {
        let mut value = json!({"from": from, "origin": note.origin});
        if note.kind == "feature" {
            value["feature"] = json!(note.title);
        }
        if !note.body.is_empty() {
            value["body"] = json!(note.body);
        }
        if note.stale {
            value["stale"] = json!(true);
        }
        Entry {
            part: Part::Note,
            value,
            record: None,
        }
    }
}

fn range(path: &str, start: u32, end: u32) -> String {
    format!("{path}:{start}-{end}")
}

/// The body for the first `count` entries of a gathered answer. `cost` is added by the fitting.
/// `omitted` counts what the prefix leaves out, per part.
fn render(gathered: &Gathered, count: usize) -> Value {
    let mut lists: [Vec<Value>; 7] = Default::default();
    for entry in &gathered.entries[..count] {
        lists[entry.part as usize].push(entry.value.clone());
    }
    let total = |part: Part| {
        gathered
            .entries
            .iter()
            .filter(|entry| entry.part == part)
            .count()
    };
    let omitted_of = |part: Part, shown: usize| total(part) - shown;
    let mut body = Map::new();
    body.insert(
        "snapshot".into(),
        json!(&gathered.snapshot[..16.min(gathered.snapshot.len())]),
    );
    if let Some(state) = &gathered.state {
        body.insert("state".into(), json!(state));
    }
    if let Some(hint) = &gathered.hint {
        body.insert("hint".into(), json!(hint));
    }
    let shown: [usize; 7] = std::array::from_fn(|slot| lists[slot].len());
    let [items, unresolved, gaps, notes, files, mentions, ends] = lists;
    body.insert("items".into(), Value::Array(items));
    let mut omitted = Map::new();
    omitted.insert("items".into(), json!(omitted_of(Part::Item, shown[0])));
    for (name, part, list) in [
        ("unresolved", Part::Unresolved, unresolved),
        ("gaps", Part::Gap, gaps),
        ("notes", Part::Note, notes),
        ("files", Part::File, files),
        ("mentions", Part::Mention, mentions),
        ("ends", Part::End, ends),
    ] {
        if !list.is_empty() {
            body.insert(name.into(), Value::Array(list));
        }
        if total(part) > 0 {
            omitted.insert(name.into(), json!(omitted_of(part, shown[part as usize])));
        }
    }
    body.insert("omitted".into(), Value::Object(omitted));
    if gathered.limited {
        body.insert("limited".into(), json!(true));
    }
    Value::Object(body)
}

fn plain(locations: Vec<Location>) -> Vec<Node> {
    locations.into_iter().map(Node::root).collect()
}

fn remember_included(handles: &Mutex<Handles>, entries: &[Entry]) {
    let mut store = lock(handles);
    for record in entries.iter().filter_map(|entry| entry.record.clone()) {
        store.remember(record);
    }
}

/// A node of an answer: an item, and what it was reached by.
#[derive(Clone)]
struct Node {
    loc: Location,
    via: Option<String>,
    from: Option<usize>,
    seen: Option<String>,
    ambiguous: bool,
    depth: u32,
    /// The walk came here and nothing leads further.
    end: bool,
    unresolved: Vec<Unresolved>,
}

impl Node {
    fn root(loc: Location) -> Node {
        Node {
            loc,
            via: None,
            from: None,
            seen: None,
            ambiguous: false,
            depth: 0,
            end: false,
            unresolved: Vec::new(),
        }
    }
}

#[derive(Clone)]
struct Unresolved {
    via: String,
    to: String,
    seen: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dir {
    Forward,
    Backward,
}

fn rows(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Vec<Location>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let found = stmt
        .query_map(params, graph::location_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(found)
}

pub(crate) fn facts_by_key(
    conn: &Connection,
    checkout: &str,
    key: &str,
) -> rusqlite::Result<Vec<Location>> {
    rows(
        conn,
        &format!("{LOCATIONS} WHERE f.checkout_id = ?1 AND f.key = ?2 ORDER BY +f.path, f.start_line, f.key"),
        params![checkout, key],
    )
}

fn fact_of_handle(
    conn: &Connection,
    checkout: &str,
    record: &Record,
) -> rusqlite::Result<Vec<Location>> {
    rows(
        conn,
        &format!("{LOCATIONS} WHERE f.checkout_id = ?1 AND f.key = ?2 AND f.path = ?3 AND f.start_line = ?4 AND f.end_line = ?5 LIMIT 1"),
        params![checkout, record.key, record.path, record.start, record.end],
    )
}

fn facts_by_name(
    conn: &Connection,
    checkout: &str,
    name: &str,
    collate: &str,
) -> rusqlite::Result<Vec<Location>> {
    rows(
        conn,
        &format!("{LOCATIONS} WHERE f.checkout_id = ?1 AND f.name = ?2 {collate} ORDER BY +f.path, f.start_line, f.key"),
        params![checkout, name],
    )
}

type Ident = (String, String, u32, u32);

fn ident(loc: &Location) -> Ident {
    (
        loc.path.clone(),
        loc.key.clone(),
        loc.start_line,
        loc.end_line,
    )
}

/// Drops `export` facts whose target is also in `matched`, as the rule for find and subjects says.
fn drop_exports(
    conn: &Connection,
    checkout: &str,
    locations: Vec<Location>,
    matched: &HashSet<String>,
) -> rusqlite::Result<Vec<Location>> {
    let mut kept = Vec::new();
    for loc in locations {
        if loc.kind == "export" {
            let targets = graph::links(conn, checkout, "source_key", &loc.key)?;
            let shadowed = targets
                .iter()
                .filter(|link| link.edge.kind == "exports")
                .any(|link| link.targets.iter().any(|key| matched.contains(key)));
            if shadowed {
                continue;
            }
        }
        kept.push(loc);
    }
    Ok(kept)
}

/// Drops a module that has the name of something in it, such as `CheckoutForm.tsx` with the
/// component `CheckoutForm`.
fn drop_modules(locations: &mut Vec<Location>) {
    let is_module = |loc: &Location| matches!(loc.kind.as_str(), "module" | "test-module");
    let inside: HashSet<(String, String)> = locations
        .iter()
        .filter(|loc| !is_module(loc))
        .map(|loc| (loc.path.clone(), loc.name.clone()))
        .collect();
    locations
        .retain(|loc| !is_module(loc) || !inside.contains(&(loc.path.clone(), loc.name.clone())));
}

/// The subject of explore or impact: a key, else the facts named `text`, after the export rule,
/// else the facts whose key ends in `text`. A file has no links, so what it defines stands
/// for it, without the members of that.
fn subject(conn: &Connection, checkout: &str, text: &str) -> rusqlite::Result<Vec<Location>> {
    let by_key = facts_by_key(conn, checkout, text)?;
    if by_key.iter().any(|loc| loc.kind == "file") {
        let mut inside = rows(
            conn,
            &format!("{LOCATIONS} WHERE f.checkout_id = ?1 AND f.path = ?2 AND f.kind <> 'file' ORDER BY f.start_line, f.key"),
            params![checkout, text],
        )?;
        let keys: HashSet<String> = inside.iter().map(|loc| loc.key.clone()).collect();
        inside.retain(|loc| {
            // An SQL view is a second name of the view next to it.
            loc.kind != "sql-view"
                && !loc
                    .key
                    .match_indices(['.', '#', '~'])
                    .any(|(at, _)| keys.contains(&loc.key[..at]))
        });
        return Ok(if inside.is_empty() { by_key } else { inside });
    }
    if !by_key.is_empty() {
        return Ok(by_key);
    }
    let mut named = facts_by_name(conn, checkout, text, "")?;
    // ABAP is written in either case, so there an exact match is no better than another.
    if named.iter().all(|loc| loc.key.starts_with("sap:")) {
        named = facts_by_name(conn, checkout, text, "COLLATE NOCASE")?;
    }
    if named.is_empty() {
        named = facts_by_ending(conn, checkout, text)?;
    }
    drop_modules(&mut named);
    let matched: HashSet<String> = named.iter().map(|loc| loc.key.clone()).collect();
    drop_exports(conn, checkout, named, &matched)
}

/// What explore and impact start from: the facts, and for a feature its title and its gone keys.
type Subjects = (Vec<Location>, Option<(String, usize)>);

/// The subjects of explore or impact, and for a feature its title with how many of its keys are
/// gone. `feature:` names a feature. A bare title is one only when no fact fits the text.
fn subjects_of(conn: &Connection, checkout: &str, text: &str) -> rusqlite::Result<Subjects> {
    if let Some(title) = feature_title(text) {
        return Ok(match knowledge::feature_facts(conn, checkout, title)? {
            Some((facts, gone)) => (facts, Some((title.to_string(), gone))),
            None => (Vec::new(), None),
        });
    }
    let found = subject(conn, checkout, text)?;
    if !found.is_empty() {
        return Ok((found, None));
    }
    Ok(match knowledge::feature_facts(conn, checkout, text)? {
        Some((facts, gone)) => (facts, Some((text.to_string(), gone))),
        None => (found, None),
    })
}

/// The title after `feature:`, which may be in any case.
fn feature_title(text: &str) -> Option<&str> {
    let head = text.get(..8)?;
    head.eq_ignore_ascii_case("feature:")
        .then(|| text[8..].trim())
}

fn feature_said(title: &str, gone: usize, dir: Dir) -> String {
    let mut said = match dir {
        Dir::Forward => format!("`{title}` is a feature, so the walk starts from each of its facts."),
        Dir::Backward => format!(
            "`{title}` is a feature, so no fact is walked. Ask again with the key of one of its facts."
        ),
    };
    if gone > 0 {
        said += &format!(" {gone} of its facts are gone from the index.");
    }
    said
}

/// Facts whose key ends in `text`, written the way source code and people write it: `=>`, `->`
/// and `::` stand for `#`, a TypeScript file may keep its extension, and case does not count. So
/// `zcl_order=>submit` and `lib/auth.tsx#useUser` name one method and one constant.
fn facts_by_ending(
    conn: &Connection,
    checkout: &str,
    text: &str,
) -> rusqlite::Result<Vec<Location>> {
    let mut wanted = text.to_ascii_lowercase();
    for sign in ["=>", "->", "::"] {
        wanted = wanted.replace(sign, "#");
    }
    let (file, member) = wanted.split_once('#').unwrap_or((&wanted, ""));
    let file = [".tsx", ".ts"]
        .iter()
        .find_map(|extension| file.strip_suffix(extension))
        .unwrap_or(file);
    let wanted = if member.is_empty() {
        file.to_string()
    } else {
        format!("{file}#{member}")
    };
    // ponytail: reads every key of the checkout, and only for a text that is no key and no name. Upgrade path: a column with the reversed key and an index on it.
    let mut found = rows(
        conn,
        &format!(
            "{LOCATIONS} WHERE f.checkout_id = ?1 AND f.kind <> 'file' \
             AND substr(replace(lower(f.key), '=>', '#'), -length(?2)) = ?2 \
             ORDER BY +f.path, f.start_line, f.key"
        ),
        params![checkout, wanted],
    )?;
    // The match has to start where a part of the key starts: `auth#useUser` is not `oauth#useUser`.
    found.retain(|loc| {
        let key = loc.key.to_ascii_lowercase().replace("=>", "#");
        let before = key
            .strip_suffix(&wanted)
            .and_then(|rest| rest.chars().last());
        before.is_none_or(|ch| "/:#~.".contains(ch))
    });
    Ok(found)
}

/// Facts whose key is `key` plus `.`, `#` or `~` and more, sorted by key.
fn members_of(conn: &Connection, checkout: &str, key: &str) -> rusqlite::Result<Vec<Location>> {
    let mut keys = Vec::new();
    for separator in ['.', '#', '~'] {
        let low = format!("{key}{separator}");
        let high = format!("{key}{}", char::from(separator as u8 + 1));
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT key FROM fact WHERE checkout_id = ?1 AND key >= ?2 AND key < ?3",
        )?;
        let found = stmt
            .query_map(params![checkout, low, high], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        keys.extend(found.into_iter().filter(|found| found.len() > low.len()));
    }
    keys.sort();
    keys.dedup();
    let mut members = Vec::new();
    for member in keys {
        members.extend(facts_by_key(conn, checkout, &member)?);
    }
    Ok(members)
}

fn gaps_in(
    conn: &Connection,
    checkout: &str,
    loc: &Location,
) -> rusqlite::Result<Vec<(u32, u32, String)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT start_line, end_line, reason FROM gap \
         WHERE checkout_id = ?1 AND path = ?2 AND start_line BETWEEN ?3 AND ?4 \
         ORDER BY start_line, reason",
    )?;
    let found = stmt
        .query_map(
            params![checkout, loc.path, loc.start_line, loc.end_line],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(found)
}

/// Find: exact key, exact name, name without case, name prefix, then any other match of name or
/// path. Within a rank, what lies `within` the path asked from comes first and `file` facts come
/// last, then path, line and key.
fn find(
    conn: &Connection,
    checkout: &str,
    text: &str,
    within: &str,
) -> rusqlite::Result<(Vec<Location>, bool)> {
    // ponytail: candidates are ranked in Rust over every match. Upgrade path: rank in SQL with LIMIT.
    let sql = format!(
        "{LOCATIONS} WHERE f.checkout_id = ?1 AND (f.key = ?2 OR lower(f.name) = lower(?2) \
         OR lower(substr(f.name, 1, ?3)) = lower(?2) \
         OR f.id IN (SELECT rowid FROM fact_search WHERE fact_search MATCH ?4))"
    );
    let length = text.chars().count() as i64;
    let mut found = rows(
        conn,
        &sql,
        params![checkout, text, length, graph::phrase(text)],
    )?;
    // Facts of a feature whose title contains the text are candidates too.
    let titled = knowledge::titled_keys(conn, checkout, text)?;
    let exact: HashSet<String> = titled
        .iter()
        .filter(|(_, exact)| *exact)
        .map(|(key, _)| key.clone())
        .collect();
    let mut known: HashSet<String> = found.iter().map(|loc| loc.key.clone()).collect();
    for (key, _) in &titled {
        if known.insert(key.clone()) {
            found.extend(facts_by_key(conn, checkout, key)?);
        }
    }
    let lowered = text.to_ascii_lowercase();
    let rank = |loc: &Location| -> u8 {
        let name = loc.name.to_ascii_lowercase();
        if loc.key == text {
            0
        } else if loc.name == text {
            1
        } else if name == lowered || exact.contains(&loc.key) {
            2
        } else if name.starts_with(&lowered) {
            3
        } else {
            4
        }
    };
    found.sort_by_cached_key(|loc| {
        (
            rank(loc),
            !inside(&loc.path, within),
            loc.kind == "file",
            loc.path.clone(),
            loc.start_line,
            loc.key.clone(),
        )
    });
    let matched: HashSet<String> = found.iter().map(|loc| loc.key.clone()).collect();
    let found = drop_exports(conn, checkout, found, &matched)?;
    let limited = found.len() > NODE_LIMIT;
    Ok((found.into_iter().take(NODE_LIMIT).collect(), limited))
}

/// Edges followed from (forward) or into (backward) the fact `loc`, in order.
fn links_of(
    conn: &Connection,
    checkout: &str,
    loc: &Location,
    (dir, data): (Dir, bool),
) -> rusqlite::Result<Vec<Link>> {
    let mut links = match dir {
        Dir::Forward => graph::links(conn, checkout, "source_key", &loc.key)?,
        Dir::Backward => uses::links_into(conn, checkout, &loc.key)?,
    };
    links.retain(|link| {
        let Edge {
            kind,
            source_key,
            target_key,
            ..
        } = &link.edge;
        kind != "forwards"
            && !target_key.starts_with("npm:")
            && (!data || graph::moves_data(kind, source_key))
    });
    let child = |link: &Link| match dir {
        Dir::Forward => link
            .targets
            .first()
            .cloned()
            .unwrap_or_else(|| link.edge.target_key.clone()),
        Dir::Backward => link.edge.source_key.clone(),
    };
    links.sort_by_cached_key(|link| {
        (
            link.path.clone(),
            link.edge.start_line,
            link.edge.kind.clone(),
            child(link),
        )
    });
    Ok(links)
}

/// The first links of a fact, up to [`EDGE_LIMIT`].
fn edges_of(
    conn: &Connection,
    checkout: &str,
    loc: &Location,
    way: (Dir, bool),
    limited: &mut bool,
) -> rusqlite::Result<Vec<Link>> {
    let mut links = links_of(conn, checkout, loc, way)?;
    if links.len() > EDGE_LIMIT {
        *limited = true;
        links.truncate(EDGE_LIMIT);
    }
    Ok(links)
}

struct Child {
    loc: Location,
    via: String,
    seen: String,
    ambiguous: bool,
}

/// The facts the edges lead to. An edge with no target becomes unresolved, listed where it is
/// first seen; one with several gives an ambiguous child for each.
fn children_of(
    conn: &Connection,
    checkout: &str,
    links: &[Link],
    dir: Dir,
    unresolved: &mut Vec<Unresolved>,
) -> rusqlite::Result<Vec<Child>> {
    let mut children = Vec::new();
    for link in links {
        let seen = format!("{}:{}", link.path, link.edge.start_line);
        if link.targets.is_empty() {
            let known = unresolved
                .iter()
                .any(|known| known.via == link.edge.kind && known.to == link.edge.target_key);
            if !known {
                unresolved.push(Unresolved {
                    via: link.edge.kind.clone(),
                    to: link.edge.target_key.clone(),
                    seen,
                });
            }
            continue;
        }
        let locations = match dir {
            Dir::Forward => {
                let mut found = Vec::new();
                for key in &link.targets {
                    found.extend(facts_by_key(conn, checkout, key)?);
                }
                found
            }
            // The source may live in another file than the edge, so it is found by key.
            Dir::Backward => facts_by_key(conn, checkout, &link.edge.source_key)?,
        };
        let ambiguous = locations.len() > 1;
        for loc in locations {
            children.push(Child {
                loc,
                via: link.edge.kind.clone(),
                seen: seen.clone(),
                ambiguous,
            });
        }
    }
    Ok(children)
}

/// Breadth first from the subject, or against the edges for impact. Members of the subject start
/// a walk of their own, and are listed only when the walk reaches through them. Returns the nodes,
/// whether a cap cut them, and whether there is more below `max_depth`.
fn walk(
    conn: &Connection,
    checkout: &str,
    roots: Vec<Location>,
    members: Vec<Location>,
    (dir, data): (Dir, bool),
    max_depth: u32,
) -> rusqlite::Result<(Vec<Node>, bool, bool)> {
    let mut limited = false;
    let mut deeper = false;
    let mut nodes: Vec<Node> = Vec::new();
    let mut visited: HashSet<Ident> = HashSet::new();
    let mut queue: VecDeque<Result<usize, Location>> = VecDeque::new();
    for root in roots {
        if visited.insert(ident(&root)) {
            nodes.push(Node::root(root));
            queue.push_back(Ok(nodes.len() - 1));
        }
    }
    for member in members {
        queue.push_back(Err(member));
    }

    while let Some(work) = queue.pop_front() {
        let (loc, depth, parent) = match work {
            Ok(index) => (nodes[index].loc.clone(), nodes[index].depth, Some(index)),
            Err(member) => {
                if visited.contains(&ident(&member)) {
                    continue;
                }
                (member, 0, None)
            }
        };
        let links = edges_of(conn, checkout, &loc, (dir, data), &mut limited)?;
        if let Some(index) = parent {
            nodes[index].end = depth > 0 && links.is_empty();
        }
        if depth >= max_depth {
            deeper |= !links.is_empty();
            continue;
        }
        let mut unresolved = Vec::new();
        let mut children = children_of(conn, checkout, &links, dir, &mut unresolved)?;
        children.retain(|child| !visited.contains(&ident(&child.loc)));
        let index = match parent {
            Some(index) => index,
            None => {
                // A member is listed only when something new is reached through it.
                if children.is_empty() && unresolved.is_empty() {
                    continue;
                }
                if nodes.len() >= NODE_LIMIT {
                    return Ok((nodes, true, deeper));
                }
                visited.insert(ident(&loc));
                nodes.push(Node::root(loc));
                nodes.len() - 1
            }
        };
        nodes[index].unresolved = unresolved;
        for child in children {
            if visited.contains(&ident(&child.loc)) {
                continue;
            }
            if nodes.len() >= NODE_LIMIT {
                return Ok((nodes, true, deeper));
            }
            visited.insert(ident(&child.loc));
            nodes.push(Node {
                loc: child.loc,
                via: Some(child.via),
                from: Some(index),
                seen: Some(child.seen),
                ambiguous: child.ambiguous,
                depth: depth + 1,
                end: false,
                unresolved: Vec::new(),
            });
            if !child.ambiguous {
                queue.push_back(Ok(nodes.len() - 1));
            }
        }
    }
    Ok((nodes, limited, deeper))
}

/// The route between the two facts of the search, whether a limit cut it short, and what to say about
/// it. The first is asked to use the second, and if it does not, the other way round.
fn route(
    conn: &Connection,
    checkout: &str,
    search: &Search,
    within: &str,
) -> rusqlite::Result<(Vec<Node>, bool, String)> {
    let mut ends = Vec::new();
    for text in [Some(&search.text), search.to.as_ref()]
        .into_iter()
        .flatten()
    {
        let mut found = subject(conn, checkout, text)?;
        choose(&mut found, within);
        match found.len() {
            0 => return Ok((Vec::new(), false, format!("`{text}`: {SUBJECT_NOTHING}"))),
            1 if found[0].kind == "file" => {
                return Ok((plain(found), false, format!("`{text}`: {FILE_NOTHING}")))
            }
            1 => ends.extend(found),
            _ => {
                let nodes = found.into_iter().map(|loc| Node {
                    ambiguous: true,
                    ..Node::root(loc)
                });
                return Ok((
                    nodes.collect(),
                    false,
                    format!("`{text}`: {SUBJECT_SEVERAL}"),
                ));
            }
        }
    }
    let mut limited = false;
    for (user, used) in [(0, 1), (1, 0)] {
        let found = steps(
            conn,
            checkout,
            &ends[user],
            &ends[used],
            search.data,
            &mut limited,
        )?;
        let Some(nodes) = found else { continue };
        let (user, used) = (&ends[user].name, &ends[used].name);
        let unclear: Vec<String> = (1..nodes.len())
            .filter(|at| nodes[*at].ambiguous)
            .map(|at| format!("{} to {}", nodes[at - 1].loc.name, nodes[at].loc.name))
            .collect();
        let over = match nodes.len() {
            1 => String::new(),
            2 => "directly".to_string(),
            count => format!("over {} links", count - 1),
        };
        let said = match unclear.as_slice() {
            _ if nodes.len() == 1 => {
                format!("`{user}` and `{used}` are one, or one is a part of the other.")
            }
            [] => format!("`{user}` uses `{used}` {over}. Each link is confirmed."),
            unclear => format!(
                "`{user}` possibly uses `{used}` {over}. Weakest, because the name there fits several facts: {}.",
                unclear.join(", ")
            ),
        };
        // A route that was found is whole, whatever else was left out.
        return Ok((nodes, false, said));
    }
    let mut said = format!(
        "No route between `{}` and `{}`. Over the links of the index neither uses the other.",
        ends[0].name, ends[1].name
    );
    if limited {
        said += " The search reached a limit, so there may be one.";
    }
    Ok((Vec::new(), limited, said))
}

/// The way from `user` to `used` or one of its members, along the links. A way with fewer unclear
/// links wins over a shorter one. A way that starts at a member of `user` comes after one that starts
/// at `user` itself.
fn steps(
    conn: &Connection,
    checkout: &str,
    user: &Location,
    used: &Location,
    data: bool,
    limited: &mut bool,
) -> rusqlite::Result<Option<Vec<Node>>> {
    let whole = |loc: &Location| -> rusqlite::Result<Vec<Location>> {
        let mut parts = vec![loc.clone()];
        parts.extend(members_of(conn, checkout, &loc.key)?);
        Ok(parts)
    };
    let goals: HashSet<Ident> = whole(used)?.iter().map(ident).collect();
    // `from` points into this list until the way is known.
    let mut reached: Vec<Node> = whole(user)?.into_iter().map(Node::root).collect();
    let mut queue: BinaryHeap<_> = (0..reached.len())
        .map(|at| Reverse((0, at > 0, 0, at)))
        .collect();
    let mut visited = HashSet::new();
    let started = Instant::now();
    while let Some(Reverse((unclear, part, length, at))) = queue.pop() {
        let loc = reached[at].loc.clone();
        if goals.contains(&ident(&loc)) {
            let mut way = Vec::new();
            let mut next = Some(at);
            while let Some(at) = next {
                next = reached[at].from;
                way.push(reached[at].clone());
            }
            way.reverse();
            for (at, node) in way.iter_mut().enumerate() {
                node.from = at.checked_sub(1);
            }
            return Ok(Some(way));
        }
        if !visited.insert(ident(&loc)) {
            continue;
        }
        if started.elapsed() > ROUTE_TIME {
            *limited = true;
            break;
        }
        let links = links_of(conn, checkout, &loc, (Dir::Forward, data))?;
        for child in children_of(conn, checkout, &links, Dir::Forward, &mut Vec::new())? {
            if visited.contains(&ident(&child.loc)) {
                continue;
            }
            queue.push(Reverse((
                unclear + u32::from(child.ambiguous),
                part,
                length + 1,
                reached.len(),
            )));
            reached.push(Node {
                via: Some(child.via),
                from: Some(at),
                seen: Some(child.seen),
                ambiguous: child.ambiguous,
                ..Node::root(child.loc)
            });
        }
    }
    Ok(None)
}

// ponytail: tests are told by their path, so `latest.ts` counts as one and is only listed later. Upgrade path: a fact property set by the analyzers.
fn is_test(loc: &Location) -> bool {
    let path = loc.path.to_ascii_lowercase();
    loc.kind.contains("test") || path.contains("test") || path.contains(".spec.")
}

/// Context: the words of the task (three or more characters) score the facts whose names contain
/// them. The best five are the seeds: an identifier the task spells out, then what lies `within`
/// the path asked from, then the most words, then the shortest name, and tests only after
/// everything else. Each seed gets its direct neighbours
/// in both directions, tests last.
fn context(
    conn: &Connection,
    checkout: &str,
    text: &str,
    within: &str,
) -> rusqlite::Result<(Vec<Node>, bool)> {
    let split = || {
        text.split(|ch: char| !ch.is_alphanumeric())
            .filter(|word| word.chars().count() >= 3)
    };
    // A capital inside a word, as in `submitOrder`, marks an identifier.
    let spelled: HashSet<String> = split()
        .filter(|word| word.chars().any(char::is_lowercase))
        .filter(|word| word.chars().skip(1).any(char::is_uppercase))
        .map(str::to_ascii_lowercase)
        .collect();
    let mut words: Vec<String> = split().map(str::to_ascii_lowercase).collect();
    words.sort();
    words.dedup();

    let mut candidates: BTreeMap<Ident, Location> = BTreeMap::new();
    for word in &words {
        let found = rows(
            conn,
            &format!("{LOCATIONS} WHERE f.checkout_id = ?1 AND f.id IN (SELECT rowid FROM fact_search WHERE fact_search MATCH ?2)"),
            params![checkout, graph::phrase(word)],
        )?;
        for loc in found {
            if loc.name.to_ascii_lowercase().contains(word.as_str()) {
                candidates.entry(ident(&loc)).or_insert(loc);
            }
        }
    }
    let mut seeds: Vec<Location> = candidates
        .into_values()
        .filter(|loc| loc.kind != "file")
        .collect();
    drop_modules(&mut seeds);
    seeds.sort_by_cached_key(|loc| {
        let name = loc.name.to_ascii_lowercase();
        let count = words.iter().filter(|word| name.contains(*word)).count();
        (
            !spelled.contains(&name),
            is_test(loc),
            !inside(&loc.path, within),
            Reverse(count),
            name.len(),
            ident(loc),
        )
    });
    // The facts of a feature whose title words are all in the task come first.
    let mut titled = Vec::new();
    for key in knowledge::keys_of_titles_in(conn, checkout, &words)? {
        titled.extend(facts_by_key(conn, checkout, &key)?);
    }
    let titled_idents: HashSet<Ident> = titled.iter().map(ident).collect();
    seeds.retain(|loc| !titled_idents.contains(&ident(loc)));
    titled.append(&mut seeds);
    let mut seeds = titled;
    seeds.truncate(5);

    let mut limited = false;
    let mut nodes: Vec<Node> = seeds.iter().cloned().map(Node::root).collect();
    let mut visited: HashSet<Ident> = seeds.iter().map(ident).collect();
    for index in 0..seeds.len() {
        let mut unresolved = Vec::new();
        let forward = edges_of(
            conn,
            checkout,
            &seeds[index],
            (Dir::Forward, false),
            &mut limited,
        )?;
        let outgoing = children_of(conn, checkout, &forward, Dir::Forward, &mut unresolved)?;
        let backward = edges_of(
            conn,
            checkout,
            &seeds[index],
            (Dir::Backward, false),
            &mut limited,
        )?;
        let incoming = children_of(conn, checkout, &backward, Dir::Backward, &mut Vec::new())?;
        nodes[index].unresolved = unresolved;
        let (tests, others): (Vec<Child>, Vec<Child>) = outgoing
            .into_iter()
            .chain(incoming)
            .partition(|child| is_test(&child.loc));
        for child in others.into_iter().chain(tests) {
            if visited.contains(&ident(&child.loc)) {
                continue;
            }
            if nodes.len() >= NODE_LIMIT {
                return Ok((nodes, true));
            }
            visited.insert(ident(&child.loc));
            nodes.push(Node {
                loc: child.loc,
                via: Some(child.via),
                from: Some(index),
                seen: Some(child.seen),
                ambiguous: child.ambiguous,
                depth: 1,
                end: false,
                unresolved: Vec::new(),
            });
        }
    }
    Ok((nodes, limited))
}

/// The handle of a record, computed with the process secret. Items get handles only when they
/// are part of the answer, which the caller stores with `remember_included`.
fn handle_for(handles: &Mutex<Handles>, record: &Record) -> String {
    lock(handles).handle_of(record)
}

// ---------------------------------------------------------------------------------------------
// expand

fn expand(
    registry: &Registry,
    handles: &Mutex<Handles>,
    principal: &str,
    handle: &str,
    budget: u64,
) -> Reply {
    let Some(record) = lock(handles).lookup(handle, principal) else {
        return reason(410, "unknown or expired handle");
    };
    let checkout = match registry.list() {
        Ok(rows) => match rows.into_iter().find(|row| row.id == record.checkout) {
            Some(checkout) => checkout,
            None => return reason(404, "not registered"),
        },
        Err(error) => return internal(error),
    };
    // The handle checks come first, so nothing below runs for a stale or foreign handle.
    let current = match registry.snapshot(&checkout.id) {
        Ok(current) => current,
        Err(error) => return internal(error),
    };
    if current != record.snapshot {
        return stale(&current);
    }
    let indexed = match indexed_digest(registry, &checkout.id, &record.path) {
        Ok(digest) => digest,
        Err(error) => return internal(error),
    };
    let Some(indexed) = indexed else {
        return stale(&current);
    };
    let file = match read_indexed_file(&checkout.root, &record.path) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            return fail(
                403,
                json!({"error": "path leaves its checkout through a link"}),
            )
        }
        Err(_) => return stale(&current),
    };
    if graph::hex(&Sha256::digest(&file)) != indexed {
        return stale(&current);
    }
    let text = String::from_utf8_lossy(&file);
    let lines: Vec<&str> = text.lines().collect();
    let start = record.start as usize;
    let end = (record.end as usize).min(lines.len());
    if start == 0 || start > end {
        return stale(&current);
    }
    let wanted = &lines[start - 1..end];
    let render = |count: usize| {
        let mut body = Map::new();
        body.insert("snapshot".into(), json!(&current[..16]));
        let last = record.start + (count.max(1) - 1) as u32;
        body.insert("at".into(), json!(range(&record.path, record.start, last)));
        body.insert("source".into(), json!(wanted[..count].join("\n")));
        if count < wanted.len() {
            let rest = Record {
                key: String::new(),
                start: record.start + count as u32,
                ..record.clone()
            };
            body.insert("next".into(), json!(handle_for(handles, &rest)));
        }
        Value::Object(body)
    };
    // The page with one line is priced first: a page with no line would hand back the same handle,
    // so it is refused with the tokens that one line needs.
    let one_line = budget::needed(render(1), budget);
    let fitted: Fitted = match budget::fit(wanted.len(), budget, render) {
        Ok(fitted) if fitted.count == 0 => {
            return fail(
                422,
                json!({"error": "budget too small", "needed": one_line}),
            );
        }
        Ok(fitted) => fitted,
        Err(needed) => return fail(422, json!({"error": "budget too small", "needed": needed})),
    };
    if fitted.count < wanted.len() {
        let rest = Record {
            key: String::new(),
            start: record.start + fitted.count as u32,
            ..record.clone()
        };
        lock(handles).remember(rest);
    }
    Reply {
        status: 200,
        body: fitted.body,
    }
}

fn indexed_digest(
    registry: &Registry,
    checkout: &str,
    path: &str,
) -> rusqlite::Result<Option<String>> {
    let conn = registry.conn();
    match conn.query_row(
        "SELECT digest FROM file WHERE checkout_id = ?1 AND path = ?2",
        params![checkout, path],
        |row| row.get(0),
    ) {
        Ok(digest) => Ok(Some(digest)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The bytes of an indexed file, read only when it is a regular file inside the checkout. None
/// when the path leaves the checkout through a link.
pub(crate) fn read_indexed_file(root: &Path, relative: &str) -> std::io::Result<Option<Vec<u8>>> {
    let mut path = root.to_path_buf();
    for part in relative.split('/') {
        let plain = matches!(
            Path::new(part).components().next(),
            Some(Component::Normal(_))
        ) && Path::new(part).components().count() == 1;
        if !plain {
            return Err(std::io::Error::other("not a checkout path"));
        }
        path.push(part);
    }
    let kind = fs::symlink_metadata(&path)?.file_type();
    if kind.is_symlink() {
        return Ok(None);
    }
    // Opening a pipe would wait for a writer.
    if !kind.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let canonical = fs::canonicalize(&path)?;
    if !canonical.starts_with(root) {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    File::open(&canonical)?
        .take(SIZE_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > SIZE_LIMIT {
        return Err(std::io::Error::other(
            "file is larger than the indexed size",
        ));
    }
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(principal: &str, start: u32) -> Record {
        Record {
            principal: principal.into(),
            checkout: "checkout".into(),
            snapshot: "a".repeat(64),
            key: "rs:lib".into(),
            path: "src/lib.rs".into(),
            start,
            end: start + 2,
        }
    }

    #[test]
    fn the_same_record_gives_the_same_handle_and_another_gives_another() {
        let mut store = Handles::new(Duration::from_secs(3600), 10);
        let first = store.remember(record("p", 1));
        assert_eq!(store.remember(record("p", 1)), first);
        assert_ne!(store.remember(record("p", 2)), first);
        assert_eq!(first.len(), 12);
    }

    #[test]
    fn a_handle_is_refused_after_its_lifetime_and_for_other_principals() {
        let mut expired = Handles::new(Duration::ZERO, 10);
        let handle = expired.remember(record("p", 1));
        assert!(expired.lookup(&handle, "p").is_none());

        let mut store = Handles::new(Duration::from_secs(3600), 10);
        let handle = store.remember(record("p", 1));
        assert_eq!(store.lookup(&handle, "p"), Some(record("p", 1)));
        assert!(store.lookup(&handle, "q").is_none());
    }

    #[test]
    fn the_oldest_handle_goes_first_when_full() {
        let mut store = Handles::new(Duration::from_secs(3600), 2);
        let oldest = store.remember(record("p", 1));
        let middle = store.remember(record("p", 2));
        let newest = store.remember(record("p", 3));
        assert!(store.lookup(&oldest, "p").is_none());
        assert!(store.lookup(&middle, "p").is_some());
        assert!(store.lookup(&newest, "p").is_some());
    }

    #[test]
    fn only_twelve_lowercase_hex_characters_are_handles() {
        assert!(is_handle("0123456789ab"));
        assert!(!is_handle("0123456789AB"));
        assert!(!is_handle("0123456789a"));
        assert!(!is_handle("0123456789ag"));
    }
}
