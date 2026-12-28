//! The map: what a folder or file holds and how its parts depend on each other, for the web
//! interface. Folders are summed up, so a large checkout stays a few dozen nodes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection};
use serde_json::{json, Value};

use crate::graph;
use crate::query::{self, Handles, Reply};
use crate::registry::Registry;

/// The most groups or facts one map lists. The rest is counted in `omitted`.
const LIMIT: usize = 60;
/// The most places outside the folder or file that a map lists, those with the most links first.
const OUTSIDE_LIMIT: usize = 12;

struct Fact {
    path: String,
    key: String,
    kind: String,
    start: u32,
    end: u32,
}

#[derive(Default)]
struct Group {
    folder: bool,
    files: Vec<String>,
    facts: usize,
    gaps: usize,
    unresolved: usize,
}

/// A connection between two entries. It is certain when one edge has a single target.
#[derive(Default)]
struct Bond {
    count: usize,
    certain: bool,
    /// At least one edge moves data.
    data: bool,
}

/// Where the end of an edge is on the map.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    Shown(usize),
    /// Inside, but left out by the limit.
    Omitted,
    /// In the folder or file with this path, next to the one the map is for or to its parents.
    Outside(String),
}

/// Answers for the folder or file `within`, relative to the checkout. The root is empty. `data` leaves
/// only the links that move data.
pub(crate) fn answer(
    registry: &Registry,
    handles: &Mutex<Handles>,
    principal: &str,
    path: &Path,
    workspace: Option<&str>,
    within: &str,
    data: bool,
) -> Reply {
    let checkout = match registry.resolve(path, workspace) {
        Ok(checkout) => checkout,
        Err(error) => return query::resolve_error(error),
    };
    let gathered = || -> rusqlite::Result<_> {
        let mut conn = registry.conn();
        let tx = conn.transaction()?;
        let snapshot = graph::current_snapshot(&tx, &checkout.id)?;
        let state = query::index_state(&tx, &checkout.id)?;
        let files = files(&tx, &checkout.id)?;
        let facts = facts(&tx, &checkout.id)?;
        let edges = edges(&tx, &checkout.id, &facts)?;
        Ok((snapshot, state, files, facts, edges))
    };
    let (snapshot, state, files, facts, edges) = match gathered() {
        Ok(gathered) => gathered,
        Err(error) => return query::internal(error),
    };

    let mut body = if files.contains_key(within) {
        let mut shown: Vec<&Fact> = facts.iter().filter(|fact| fact.path == within).collect();
        let omitted = shown.len().saturating_sub(LIMIT);
        shown.truncate(LIMIT);
        let slots: HashMap<&str, usize> = shown
            .iter()
            .enumerate()
            .map(|(slot, fact)| (fact.key.as_str(), slot))
            .collect();
        let items: Vec<Value> = shown
            .iter()
            .map(|fact| {
                let location = (fact.path.as_str(), fact.start, fact.end);
                let handle = query::issue(
                    handles,
                    principal,
                    &checkout.id,
                    &snapshot,
                    &fact.key,
                    location,
                );
                json!({
                    "key": fact.key,
                    "kind": fact.kind,
                    "at": format!("{}:{}-{}", fact.path, fact.start, fact.end),
                    "handle": handle,
                })
            })
            .collect();
        let (outside, links) = connect(&edges, data, shown.len(), |key, path| {
            if path == within {
                slots
                    .get(key)
                    .map_or(Place::Omitted, |slot| Place::Shown(*slot))
            } else {
                Place::Outside(neighbour(within, path))
            }
        });
        json!({"within": within, "items": items, "outside": outside, "links": links,
            "omitted": {"items": omitted}})
    } else {
        let Some((folder, groups, empty)) = groups(within, &files, &facts, &edges) else {
            return query::reason(404, "nothing is indexed there");
        };
        let mut shown: Vec<(&String, &Group)> = groups.iter().collect();
        shown.sort_by_key(|(id, group)| (std::cmp::Reverse(group.facts), *id));
        let omitted = shown.len().saturating_sub(LIMIT);
        shown.truncate(LIMIT);
        shown.sort_by_key(|(id, _)| *id);
        let slots: HashMap<&str, usize> = shown
            .iter()
            .enumerate()
            .flat_map(|(slot, (_, group))| group.files.iter().map(move |f| (f.as_str(), slot)))
            .collect();
        let prefix = prefix_of(&folder);
        let (outside, links) =
            connect(&edges, data, shown.len(), |_, path| match slots.get(path) {
                Some(slot) => Place::Shown(*slot),
                None if path.starts_with(&prefix) => Place::Omitted,
                None => Place::Outside(neighbour(&folder, path)),
            });
        let groups: Vec<Value> = shown
            .iter()
            .map(|(id, group)| {
                json!({
                    "id": id,
                    "kind": if group.folder { "folder" } else { "file" },
                    "files": group.files.len(),
                    "facts": group.facts,
                    "gaps": group.gaps,
                    "unresolved": group.unresolved,
                })
            })
            .collect();
        json!({"within": folder, "groups": groups, "outside": outside, "links": links,
            "omitted": {"groups": omitted, "empty": empty}})
    };
    body["snapshot"] = json!(&snapshot[..16.min(snapshot.len())]);
    if let Some(state) = state {
        body["state"] = json!(state);
    }
    Reply {
        status: 200,
        body: body.to_string(),
    }
}

/// Every indexed file with its number of gaps.
fn files(conn: &Connection, checkout: &str) -> rusqlite::Result<BTreeMap<String, usize>> {
    conn.prepare(
        "SELECT f.path, count(g.id) FROM file f \
         LEFT JOIN gap g ON g.checkout_id = f.checkout_id AND g.path = f.path \
         WHERE f.checkout_id = ?1 GROUP BY f.path",
    )?
    .query_map([checkout], |row| {
        Ok((row.get(0)?, row.get::<_, i64>(1)? as usize))
    })?
    .collect()
}

fn facts(conn: &Connection, checkout: &str) -> rusqlite::Result<Vec<Fact>> {
    conn.prepare(
        "SELECT path, key, kind, start_line, end_line FROM fact \
         WHERE checkout_id = ?1 AND kind <> 'file' ORDER BY path, start_line, end_line DESC, key",
    )?
    .query_map([checkout], |row| {
        Ok(Fact {
            path: row.get(0)?,
            key: row.get(1)?,
            kind: row.get(2)?,
            start: row.get(3)?,
            end: row.get(4)?,
        })
    })?
    .collect()
}

struct Edge {
    path: String,
    source: String,
    data: bool,
    /// The key and path of each fact it leads to. Several mean that it is not clear which.
    targets: Vec<(String, String)>,
}

/// The edges between facts. Packages from outside have no place on the map.
fn edges(conn: &Connection, checkout: &str, facts: &[Fact]) -> rusqlite::Result<Vec<Edge>> {
    let mut places: HashMap<&str, Vec<&str>> = HashMap::new();
    for fact in facts {
        places.entry(&fact.key).or_default().push(&fact.path);
    }
    let mut resolved: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT path, source_key, target_key, kind FROM edge \
         WHERE checkout_id = ?1 AND kind <> 'forwards' AND target_key NOT LIKE 'npm:%' \
         ORDER BY path, source_key, target_key",
    )?;
    let mut rows = stmt.query(params![checkout])?;
    let mut edges = Vec::new();
    while let Some(row) = rows.next()? {
        let target: String = row.get(2)?;
        let targets = match resolved.get(&target) {
            Some(targets) => targets.clone(),
            None => {
                let mut targets = Vec::new();
                for key in graph::resolve(conn, checkout, &target)? {
                    for path in places.get(key.as_str()).into_iter().flatten() {
                        targets.push((key.clone(), path.to_string()));
                    }
                }
                resolved.insert(target, targets.clone());
                targets
            }
        };
        let source: String = row.get(1)?;
        edges.push(Edge {
            path: row.get(0)?,
            data: graph::moves_data(&row.get::<_, String>(3)?, &source),
            source,
            targets,
        });
    }
    Ok(edges)
}

/// Sums up the edges between places. Returns the places outside, which take the slots from
/// `first` on, and the links between slots.
fn connect(
    edges: &[Edge],
    data: bool,
    first: usize,
    place: impl Fn(&str, &str) -> Place,
) -> (Value, Value) {
    let mut bonds: BTreeMap<(Place, Place), Bond> = BTreeMap::new();
    for edge in edges.iter().filter(|edge| edge.data || !data) {
        let from = place(&edge.source, &edge.path);
        let mut targets: Vec<Place> = edge
            .targets
            .iter()
            .map(|(key, path)| place(key, path))
            .collect();
        // Several targets in one place still lead there for certain.
        targets.sort();
        targets.dedup();
        let certain = targets.len() == 1;
        for to in targets {
            let inside = |place: &Place| matches!(place, Place::Shown(_));
            if from == to || !(inside(&from) || inside(&to)) {
                continue;
            }
            let bond = bonds.entry((from.clone(), to)).or_default();
            bond.count += 1;
            bond.certain |= certain;
            bond.data |= edge.data;
        }
    }

    let mut weights: BTreeMap<&String, usize> = BTreeMap::new();
    for ((from, to), bond) in &bonds {
        for end in [from, to] {
            if let Place::Outside(id) = end {
                *weights.entry(id).or_default() += bond.count;
            }
        }
    }
    let mut outside: Vec<&String> = weights.keys().copied().collect();
    outside.sort_by_key(|id| (std::cmp::Reverse(weights[id]), *id));
    outside.truncate(OUTSIDE_LIMIT);
    outside.sort();
    let slot = |place: &Place| match place {
        Place::Shown(slot) => Some(*slot),
        Place::Omitted => None,
        Place::Outside(id) => outside
            .iter()
            .position(|known| *known == id)
            .map(|at| first + at),
    };
    let mut links = Vec::new();
    for ((from, to), bond) in &bonds {
        let (Some(from), Some(to)) = (slot(from), slot(to)) else {
            continue;
        };
        let mut link = json!({"from": from, "to": to, "count": bond.count});
        if !bond.certain {
            link["possible"] = json!(true);
        }
        if bond.data {
            link["data"] = json!(true);
        }
        links.push(link);
    }
    (json!(outside), Value::Array(links))
}

fn prefix_of(folder: &str) -> String {
    if folder.is_empty() {
        String::new()
    } else {
        format!("{folder}/")
    }
}

/// The part of `path` just below the deepest folder it shares with `within`.
fn neighbour(within: &str, path: &str) -> String {
    let shared = path
        .split('/')
        .zip(within.split('/'))
        .take_while(|(a, b)| a == b)
        .count();
    let parts: Vec<&str> = path.split('/').take(shared + 1).collect();
    parts.join("/")
}

/// The folders and files directly in `within`. A folder that only holds one folder is passed
/// through, so the map never shows a single step. Files without facts or gaps, such as images, are
/// only counted, in the last value. None when nothing is there.
fn groups(
    within: &str,
    files: &BTreeMap<String, usize>,
    facts: &[Fact],
    edges: &[Edge],
) -> Option<(String, BTreeMap<String, Group>, usize)> {
    let mut folder = within.trim_matches('/').to_string();
    let prefix = prefix_of(&folder);
    let inside = files.iter().filter(|(path, _)| path.starts_with(&prefix));
    let with_facts: HashSet<&str> = facts.iter().map(|fact| fact.path.as_str()).collect();
    let (listed, empty): (Vec<_>, Vec<_>) =
        inside.partition(|(path, gaps)| **gaps > 0 || with_facts.contains(path.as_str()));
    if listed.is_empty() && empty.is_empty() && !folder.is_empty() {
        return None;
    }
    let mut groups: BTreeMap<String, Group>;
    loop {
        let prefix = prefix_of(&folder);
        let mut children: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (path, _) in &listed {
            if let Some(rest) = path.strip_prefix(&prefix) {
                let child = rest.split('/').next().unwrap_or(rest);
                children.entry(child).or_default().push(path);
            }
        }
        groups = BTreeMap::new();
        for (child, paths) in children {
            let direct = format!("{prefix}{child}");
            let is_folder = paths[0] != direct;
            let id = if is_folder {
                shared_folder(&paths)
            } else {
                direct
            };
            groups.insert(
                id,
                Group {
                    folder: is_folder,
                    files: paths.into_iter().map(str::to_string).collect(),
                    ..Group::default()
                },
            );
        }
        match groups.iter().next() {
            Some((id, only)) if groups.len() == 1 && only.folder => folder = id.clone(),
            _ => break,
        }
    }

    let mut owner: HashMap<String, String> = HashMap::new();
    for (id, group) in &mut groups {
        for file in &group.files {
            group.gaps += files[file];
            owner.insert(file.clone(), id.clone());
        }
    }
    for fact in facts {
        if let Some(group) = owner.get(&fact.path).and_then(|id| groups.get_mut(id)) {
            group.facts += 1;
        }
    }
    for edge in edges.iter().filter(|edge| edge.targets.is_empty()) {
        if let Some(group) = owner.get(&edge.path).and_then(|id| groups.get_mut(id)) {
            group.unresolved += 1;
        }
    }
    Some((folder, groups, empty.len()))
}

/// The deepest folder that holds all of `paths`, which are sorted.
fn shared_folder(paths: &[&str]) -> String {
    let (first, last) = (paths[0], paths[paths.len() - 1]);
    let parent = |path: &str| path.rsplit_once('/').map_or("", |(dir, _)| dir).to_string();
    let (first, last) = (parent(first), parent(last));
    first
        .split('/')
        .zip(last.split('/'))
        .take_while(|(a, b)| a == b)
        .map(|(part, _)| part)
        .collect::<Vec<_>>()
        .join("/")
}
