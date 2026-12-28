//! Who uses a fact directly, by file. The links the analyzers found say where it is used. A search
//! for its name says where they may have missed one, so an answer can tell how sure it is.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::ErrorKind;
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection};

use crate::graph::{self, Link, Location};
use crate::query::read_indexed_file;

/// Lines by file.
pub(crate) type Places = BTreeMap<String, BTreeSet<u32>>;

// ponytail: every indexed file is read for each question, for at most this long, and then the answer says that the search is unfinished. Upgrade path: an index of the words in each file.
const SEARCH_TIME: Duration = Duration::from_secs(2);

/// The links into `key`, also through modules that forward it. The forwards are no links.
pub(crate) fn links_into(
    conn: &Connection,
    checkout: &str,
    key: &str,
) -> rusqlite::Result<Vec<Link>> {
    let mut found = Vec::new();
    for alias in graph::aliases(conn, checkout, key)? {
        found.extend(graph::links(conn, checkout, "target_key", &alias)?);
    }
    let mut seen = HashSet::new();
    found.retain(|link| {
        link.edge.kind != "forwards"
            && seen.insert((
                link.path.clone(),
                link.edge.start_line,
                link.edge.kind.clone(),
                link.edge.source_key.clone(),
                link.edge.target_key.clone(),
            ))
    });
    Ok(found)
}

/// Every place that uses the subject or one of its members, also under the name another module
/// exports it as. What the subject does with its own members is no use of it. `data` leaves only the
/// uses that move data.
pub(crate) fn direct(
    conn: &Connection,
    checkout: &str,
    subject: &Location,
    members: &[Location],
    data: bool,
) -> rusqlite::Result<Places> {
    let mut keys: Vec<String> = [subject]
        .into_iter()
        .chain(members)
        .map(|loc| loc.key.clone())
        .collect();
    let own: HashSet<String> = keys.iter().cloned().collect();
    let mut places = Places::new();
    let mut next = 0;
    while next < keys.len() {
        for link in links_into(conn, checkout, &keys[next])? {
            if own.contains(&link.edge.source_key) {
                continue;
            }
            if link.edge.kind == "exports" && !keys.contains(&link.edge.source_key) {
                keys.push(link.edge.source_key.clone());
            }
            if data && !graph::moves_data(&link.edge.kind, &link.edge.source_key) {
                continue;
            }
            places
                .entry(link.path)
                .or_default()
                .insert(link.edge.start_line);
        }
        next += 1;
    }
    Ok(places)
}

/// A search for the name of a subject in the files that no link explains.
pub(crate) struct Search {
    name: String,
    any_case: bool,
    files: Vec<String>,
}

/// The search for `subject`, or None when its name is no word that code would repeat, such as the
/// name of a module. Left out are the files in `known`, and those that define or use another fact
/// of that name.
pub(crate) fn search(
    conn: &Connection,
    checkout: &str,
    subject: &Location,
    known: &Places,
) -> rusqlite::Result<Option<Search>> {
    let unnamed = [
        "app",
        "behavior",
        "data-source",
        "entity-behavior",
        "exposure",
        "file",
        "model",
        "module",
        "test",
        "test-module",
    ];
    let name = &subject.name;
    if unnamed.contains(&subject.kind.as_str()) || name == "default" || name.chars().count() < 3 {
        return Ok(None);
    }
    let mut explained: HashSet<String> = known.keys().cloned().collect();
    explained.insert(subject.path.clone());
    let mut others = conn.prepare_cached(
        "SELECT DISTINCT path FROM fact WHERE checkout_id = ?1 AND name = ?2 COLLATE NOCASE",
    )?;
    for path in others.query_map([checkout, name], |row| row.get(0))? {
        explained.insert(path?);
    }
    let mut links = conn.prepare_cached(
        "SELECT DISTINCT path, target_key FROM edge WHERE checkout_id = ?1 \
         AND substr(target_key, -length(?2)) = ?2 COLLATE NOCASE",
    )?;
    let links = links
        .query_map([checkout, name], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(String, String)>>>()?;
    for (path, key) in links {
        let whole = key
            .get(..key.len() - name.len())
            .is_some_and(|before| !before.ends_with(is_word));
        if whole
            && !explained.contains(&path)
            && (key.starts_with("npm:") || !graph::resolve(conn, checkout, &key)?.is_empty())
        {
            explained.insert(path);
        }
    }
    let mut files = conn
        .prepare_cached("SELECT path FROM file WHERE checkout_id = ?1 ORDER BY path")?
        .query_map(params![checkout], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    files.retain(|path| !explained.contains(path));
    Ok(Some(Search {
        name: name.clone(),
        // ABAP is written in either case.
        any_case: subject.key.starts_with("sap:"),
        files,
    }))
}

impl Search {
    /// Where the name stands as a word, and the files that were not searched: the ones that cannot
    /// be read, such as one above the size limit, and the rest when the time is up.
    pub(crate) fn run(&self, root: &Path) -> (Places, Vec<&str>) {
        let started = Instant::now();
        let mut places = Places::new();
        let mut unread = Vec::new();
        for path in &self.files {
            if started.elapsed() > SEARCH_TIME {
                unread.push(path.as_str());
                continue;
            }
            let bytes = match read_indexed_file(root, path) {
                Ok(Some(bytes)) => bytes,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Ok(None) | Err(_) => {
                    unread.push(path.as_str());
                    continue;
                }
            };
            let lines = lines_with(&String::from_utf8_lossy(&bytes), &self.name, self.any_case);
            if !lines.is_empty() {
                places.insert(path.clone(), lines);
            }
        }
        (places, unread)
    }
}

fn is_word(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '$'
}

/// The lines, counted from 1, on which `name` stands as a word. The last part of a path, as in
/// `import "../api/client"`, is no such word.
fn lines_with(text: &str, name: &str, any_case: bool) -> BTreeSet<u32> {
    let (text, name) = if any_case {
        (text.to_ascii_lowercase(), name.to_ascii_lowercase())
    } else {
        (text.to_string(), name.to_string())
    };
    if !text.contains(&name) {
        return BTreeSet::new();
    }
    (1..)
        .zip(text.lines())
        .filter(|(_, line)| {
            line.match_indices(&name).any(|(at, _)| {
                !line[..at].ends_with(|ch| is_word(ch) || ch == '/')
                    && !line[at + name.len()..].starts_with(is_word)
            })
        })
        .map(|(number, _)| number)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::lines_with;

    #[test]
    fn a_name_counts_only_as_a_whole_word() {
        let text = "useUser()\nuseUserName()\nconst reuseUser = 1;\n// see useUser.\nUSEUSER\nimport \"./useUser\"";
        assert_eq!(Vec::from_iter(lines_with(text, "useUser", false)), [1, 4]);
        assert_eq!(Vec::from_iter(lines_with(text, "useUser", true)), [1, 4, 5]);
        let abap = "SELECT FROM /dmo/travel AS t.\nSELECT FROM /DMO/TRAVEL_D.";
        assert_eq!(Vec::from_iter(lines_with(abap, "/DMO/Travel", true)), [1]);
    }
}
