//! Records through `.synapse/knowledge/`: one file per record, so Git merges stay small. Everything
//! read from there is untrusted. A file is checked before it is shown, and a bad file is listed as
//! invalid while the others go on. Synapse never runs Git and never deletes a file there.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::random_hex;
use crate::knowledge::{self, Shared};
use crate::query::{self, Reply};
use crate::registry::{Checkout, Registry};

/// The most bytes one shared file may hold.
const FILE_MAX: u64 = 64 * 1024;
/// The most files that are read, and the most records one write names.
const FILES_MAX: usize = 1000;

/// What the shared folder holds: the files that check out, by record id, with their revision, and
/// the files that do not, with the reason.
#[derive(Default)]
pub(crate) struct Scan {
    pub(crate) files: BTreeMap<String, (Shared, String)>,
    pub(crate) invalid: Vec<(String, String)>,
}

/// Reads the shared folder of a checkout. Nothing is followed, and a file that does not check out
/// is named with its reason.
pub(crate) fn scan(root: &Path) -> Scan {
    let mut scan = Scan::default();
    let dir = match share_dir(root) {
        Ok(Some(dir)) => dir,
        Ok(None) => return scan,
        Err(reason) => {
            scan.invalid.push((".synapse".to_string(), reason));
            return scan;
        }
    };
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) => {
            scan.invalid
                .push(("knowledge".to_string(), error.to_string()));
            return scan;
        }
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| is_record_file(name))
        .collect();
    names.sort();
    if names.len() > FILES_MAX {
        names.truncate(FILES_MAX);
        scan.invalid.push((
            "knowledge".to_string(),
            format!("more than {FILES_MAX} record files, the rest are not read"),
        ));
    }
    for name in names {
        match read_file(root, &name) {
            Ok((shared, revision)) => {
                scan.files.insert(shared.id.clone(), (shared, revision));
            }
            // The reason may repeat a field name of the file, and a terminal acts on control characters.
            Err(reason) => scan
                .invalid
                .push((name, reason.replace(char::is_control, " "))),
        }
    }
    scan
}

impl Scan {
    /// True when the record has a file that does not check out.
    pub(crate) fn is_invalid(&self, id: &str) -> bool {
        self.invalid
            .iter()
            .any(|(name, _)| name.strip_suffix(".json") == Some(id))
    }
}

/// The folder `.synapse/knowledge`, or None when it is not there yet. A link, or a file in place of
/// a folder, is an error: nothing is read or written through it.
fn share_dir(root: &Path) -> Result<Option<PathBuf>, String> {
    let mut dir = root.to_path_buf();
    for name in [".synapse", "knowledge"] {
        dir.push(name);
        match fs::symlink_metadata(&dir) {
            Ok(meta) if meta.file_type().is_symlink() => return Err(format!("{name} is a link")),
            Ok(meta) if !meta.is_dir() => return Err(format!("{name} is not a folder")),
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(Some(dir))
}

/// A name of a record file: 32 lowercase hex characters and `.json`.
fn is_record_file(name: &str) -> bool {
    name.len() == 37 && name.ends_with(".json") && name.get(..32).is_some_and(is_hex)
}

fn is_hex(text: &str) -> bool {
    text.bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Reads one record file if it is a regular file of the right size, holds a record that checks,
/// and is named after its id.
fn read_file(root: &Path, name: &str) -> Result<(Shared, String), String> {
    let path = root.join(".synapse").join("knowledge").join(name);
    let meta = fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
    if meta.file_type().is_symlink() {
        return Err("is a link, not read".to_string());
    }
    if !meta.is_file() {
        return Err("is not a regular file".to_string());
    }
    if meta.len() > FILE_MAX {
        return Err("is larger than 64 KB".to_string());
    }
    let bytes = query::read_indexed_file(root, &format!(".synapse/knowledge/{name}"))
        .map_err(|error| error.to_string())?
        .ok_or("is a link, not read")?;
    let shared: Shared = serde_json::from_slice(&bytes).map_err(|error| {
        format!("is not valid JSON, a Git conflict marker is one cause ({error})")
    })?;
    if name.strip_suffix(".json") != Some(shared.id.as_str()) {
        return Err("id is not the file name".to_string());
    }
    shared.check()?;
    let revision = shared.revision();
    Ok((shared, revision))
}

/// True when a shared file exists for a record id. Used by forget, which keeps the file.
pub(crate) fn shared_file_exists(root: &Path, id: &str) -> bool {
    share_dir(root)
        .ok()
        .flatten()
        .is_some_and(|dir| fs::symlink_metadata(dir.join(format!("{id}.json"))).is_ok())
}

/// Where a record stands against its shared file. `local` is the revision the checkout holds
/// and the base, `file` the file's revision, and `seen` whether that file revision was in step
/// before. None when neither side has the record.
pub(crate) fn state_of(
    local: Option<(&str, Option<&str>)>,
    file: Option<&str>,
    seen: bool,
) -> Option<&'static str> {
    Some(match (local, file) {
        (None, None) => return None,
        (None, Some(_)) => "new",
        (Some((_, None)), None) => "private",
        (Some((_, Some(_))), None) => "missing",
        (Some((local, base)), Some(file)) => {
            if local == file {
                "same"
            } else if Some(local) == base {
                if seen {
                    "older"
                } else {
                    "update"
                }
            } else if Some(file) == base {
                "changed"
            } else if seen {
                "older"
            } else {
                "conflict"
            }
        }
    })
}

/// How many shared records wait for a person: new, updated, older or in conflict.
pub fn incoming_count(registry: &Registry, checkout: &Checkout) -> rusqlite::Result<usize> {
    let scan = scan(&checkout.root);
    let conn = registry.conn();
    let mut count = 0;
    for (id, (_, revision)) in &scan.files {
        let local = knowledge::load(&conn, &checkout.id, id)?;
        let base = base_of(&conn, &checkout.id, id)?;
        let local_revision = local.as_ref().map(Shared::revision);
        let seen = was_seen(&conn, &checkout.id, id, revision)?;
        let state = state_of(
            local_revision
                .as_deref()
                .map(|local| (local, base.as_deref())),
            Some(revision),
            seen,
        );
        if is_incoming(state.unwrap_or("new")) {
            count += 1;
        }
    }
    Ok(count)
}

/// The states that a person has to look at before anything else is done with the record.
pub(crate) fn is_incoming(state: &str) -> bool {
    matches!(state, "new" | "update" | "older" | "conflict")
}

/// The revision last in step with the shared file, if any.
pub(crate) fn base_of(
    conn: &Connection,
    checkout: &str,
    id: &str,
) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT base FROM record WHERE checkout_id = ?1 AND id = ?2",
        params![checkout, id],
        |row| row.get::<_, Option<String>>(0),
    )
    .optional()
    .map(Option::flatten)
}

/// True when the record was in step with this revision before.
pub(crate) fn was_seen(
    conn: &Connection,
    checkout: &str,
    id: &str,
    revision: &str,
) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM record_seen WHERE checkout_id = ?1 AND record_id = ?2 AND revision = ?3)",
        params![checkout, id, revision],
        |row| row.get(0),
    )
}

/// Why a record may not leave the checkout, naming the field and never the value. None when it may.
pub(crate) fn blocked(record: &Shared, root: &Path) -> Option<String> {
    // What import would refuse must not be written.
    if let Err(reason) = record.check() {
        return Some(reason);
    }
    if file_text(record).len() as u64 > FILE_MAX {
        return Some("the record is larger than 64 KB".to_string());
    }
    let private = private_paths(root);
    let written = [
        ("title", record.title.as_str()),
        ("body", record.body.as_str()),
        ("by", record.by.as_str()),
    ];
    let cited = record.about.iter().flat_map(|cite| {
        [
            ("about path", cite.path.as_str()),
            ("about key", cite.key.as_str()),
        ]
    });
    for (field, text) in written.into_iter().chain(cited) {
        if private_path(text, &private) || home_path(text) {
            return Some(format!("{field} holds a private path"));
        }
    }
    // Paths and keys are names in the repository already, such as a test called "token: expires".
    written
        .iter()
        .find(|(_, text)| secret(text))
        .map(|(field, _)| format!("{field} holds something that looks like a secret"))
}

/// Slashes and case do not matter for a path. Only the separators are the same on every system.
fn normal(text: &str) -> String {
    text.replace('\\', "/").trim_end_matches('/').to_lowercase()
}

/// The checkout root and the home folders, when they are deeper than one folder. HOME may be `/`
/// or unset in CI, and then it names no private place.
fn private_paths(root: &Path) -> Vec<String> {
    let mut paths = vec![root.to_string_lossy().into_owned()];
    paths.extend(
        ["HOME", "USERPROFILE"]
            .iter()
            .filter_map(|name| env::var(name).ok()),
    );
    paths
        .iter()
        .map(|path| {
            // Windows gives a canonical path as `\\?\D:\work`, and people write `D:\work`.
            let path = normal(path);
            let plain = path.strip_prefix("//?/unc").or(path.strip_prefix("//?/"));
            plain.unwrap_or(&path).to_string()
        })
        .filter(|path| {
            path.split('/')
                .filter(|part| !part.is_empty() && !part.ends_with(':'))
                .count()
                >= 2
        })
        .collect()
}

fn private_path(text: &str, private: &[String]) -> bool {
    let text = normal(text);
    private.iter().any(|path| text.contains(path.as_str()))
}

/// A home folder with a name after it, as macOS, Windows and Linux write them. The case matters,
/// so a route such as `/users/list` is not a path, and it has to start there: `src/home/Page.tsx`
/// is a place in the project.
fn home_path(text: &str) -> bool {
    let text = text.replace('\\', "/");
    ["/Users/", "/home/"].iter().any(|marker| {
        text.match_indices(marker).any(|(at, _)| {
            text[at + marker.len()..].starts_with(char::is_alphanumeric)
                && !text[..at].ends_with(|ch: char| {
                    ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | ')' | ']')
                })
        })
    })
}

const TOKEN_PREFIXES: [&str; 14] = [
    "ghp_",
    "gho_",
    "ghs_",
    "ghu_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "sk-",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "AKIA",
    "ASIA",
    "AIza",
];
const KEYWORDS: [&str; 7] = [
    "password", "passwd", "secret", "token", "api_key", "apikey", "api-key",
];

/// A private key, a known token, a JWT, a keyword with a value, or a URL with a password in it.
// ponytail: a word scanner, not a secret scanner: it misses tokens with other prefixes. Upgrade path: a list of prefixes from the providers that matter.
fn secret(text: &str) -> bool {
    if text
        .split("-----BEGIN ")
        .skip(1)
        .any(|rest| rest.contains("PRIVATE KEY"))
    {
        return true;
    }
    for word in
        text.split(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.')))
    {
        let known = TOKEN_PREFIXES
            .iter()
            .any(|prefix| word.starts_with(prefix) && word.len() >= prefix.len() + 16);
        let jwt = word.starts_with("eyJ") && word.matches('.').count() == 2 && word.len() >= 19;
        if known || jwt {
            return true;
        }
    }
    let lower = text.to_ascii_lowercase();
    for keyword in KEYWORDS {
        for (at, _) in lower.match_indices(keyword) {
            let rest = lower[at + keyword.len()..].trim_start_matches(['"', '\'']);
            let Some(value) = rest.strip_prefix(['=', ':']) else {
                continue;
            };
            let value =
                value.trim_start_matches(|ch: char| ch.is_whitespace() || ch == '"' || ch == '\'');
            let length = value
                .chars()
                .take_while(|ch| !ch.is_whitespace() && *ch != '"' && *ch != '\'')
                .count();
            if length >= 8 {
                return true;
            }
        }
    }
    for (at, _) in text.match_indices("://") {
        let authority = text[at + 3..]
            .split(|ch: char| ch.is_whitespace() || ch == '/')
            .next()
            .unwrap_or("");
        if let Some((userinfo, _)) = authority.rsplit_once('@') {
            if userinfo
                .split_once(':')
                .is_some_and(|(user, password)| !user.is_empty() && !password.is_empty())
            {
                return true;
            }
        }
    }
    false
}

/// A write over picked records, as `POST /api/knowledge/{export,import,keep}` reads it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub path: String,
    pub workspace: Option<String>,
    pub records: Vec<Pick>,
}

/// One record and the revision the person looked at.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pick {
    pub id: String,
    pub revision: String,
}

impl Batch {
    pub fn parse(bytes: &[u8]) -> Result<Batch, Reply> {
        let batch: Batch = serde_json::from_slice(bytes)
            .map_err(|error| bad(&format!("expected JSON for a shared write: {error}")))?;
        if !Path::new(&batch.path).is_absolute() {
            return Err(bad("path must be an absolute path"));
        }
        if !(1..=FILES_MAX).contains(&batch.records.len()) {
            return Err(bad("records needs 1 to 1000 entries"));
        }
        let mut seen = BTreeSet::new();
        for pick in &batch.records {
            // The id becomes a file name, so it must be exactly a record id.
            if pick.id.len() != 32 || !is_hex(&pick.id) {
                return Err(bad("id is 32 lowercase hex characters"));
            }
            if !seen.insert(pick.id.as_str()) {
                return Err(bad("a record is listed twice"));
            }
        }
        Ok(batch)
    }
}

/// Writes the picked records to `.synapse/knowledge/`, one file each, and marks them as shared.
/// Every pick is checked first, so a refusal writes nothing. A failure midway names the files that
/// were written, and only those are marked.
pub fn export(registry: &Registry, checkout: &Checkout, batch: &Batch) -> Reply {
    match export_in(registry, checkout, batch) {
        Ok(reply) | Err(reply) => reply,
    }
}

fn export_in(registry: &Registry, checkout: &Checkout, batch: &Batch) -> Result<Reply, Reply> {
    let scan = scan(&checkout.root);
    let mut planned: Vec<(&str, String, Vec<u8>)> = Vec::new();
    {
        let conn = registry.conn();
        for pick in &batch.records {
            let record = knowledge::load(&conn, &checkout.id, &pick.id)?
                .ok_or_else(|| query::reason(404, "no such record"))?;
            let revision = record.revision();
            if pick.revision != revision {
                return Err(changed(&pick.id, &revision));
            }
            let base = base_of(&conn, &checkout.id, &pick.id)?;
            let file = scan.files.get(&pick.id).map(|(_, rev)| rev.as_str());
            let seen = match file {
                Some(rev) => was_seen(&conn, &checkout.id, &pick.id, rev)?,
                None => false,
            };
            let state =
                state_of(Some((&revision, base.as_deref())), file, seen).unwrap_or("private");
            if !matches!(state, "private" | "missing" | "changed" | "same") {
                return Err(query::reason(
                    409,
                    &format!("record {} is {state}: import or keep it first", pick.id),
                ));
            }
            if let Some(reason) = blocked(&record, &checkout.root) {
                return Err(bad(&format!(
                    "record {} cannot be exported: {reason}",
                    pick.id
                )));
            }
            planned.push((pick.id.as_str(), revision, file_text(&record)));
        }
    }
    let folder = checkout.root.join(".synapse").join("knowledge");
    if share_dir(&checkout.root)
        .map_err(|reason| bad(&reason))?
        .is_some()
    {
        for (id, _, _) in &planned {
            // A file that could not be read may hold the other side of a Git conflict.
            let there = fs::symlink_metadata(folder.join(format!("{id}.json"))).is_ok();
            if there && !scan.files.contains_key(*id) {
                return Err(query::reason(
                    409,
                    &format!("{id}.json is there but not valid, so it is not overwritten: repair or delete it first"),
                ));
            }
        }
    }
    fs::create_dir_all(&folder).map_err(query::internal)?;

    let mut written: Vec<&str> = Vec::new();
    let mut failure = None;
    for (id, _, bytes) in &planned {
        match write_new(&folder, id, bytes) {
            Ok(()) => written.push(*id),
            Err(error) => {
                failure = Some(format!("{id}.json: {error}"));
                break;
            }
        }
    }
    {
        let mut conn = registry.conn();
        let tx = conn.transaction()?;
        for (id, revision, _) in &planned {
            if written.contains(id) {
                knowledge::set_base(&tx, &checkout.id, id, revision)?;
            }
        }
        tx.commit()?;
    }
    let names: Vec<String> = written
        .iter()
        .map(|id| format!(".synapse/knowledge/{id}.json"))
        .collect();
    match failure {
        None => Ok(answer(200, json!({"written": names}))),
        Some(error) => {
            let missing: Vec<&str> = planned
                .iter()
                .map(|(id, _, _)| *id)
                .filter(|id| !written.contains(id))
                .collect();
            Ok(answer(
                500,
                json!({
                    "error": format!("could not write {error}"),
                    "written": names,
                    "unwritten": missing,
                }),
            ))
        }
    }
}

/// The text of a shared file: the record as pretty JSON with a line end at the end.
fn file_text(record: &Shared) -> Vec<u8> {
    let mut text = serde_json::to_string_pretty(record).expect("a record serializes");
    text.push('\n');
    text.into_bytes()
}

/// Writes `id.json` through a temporary file in the same folder, renamed into place, so a reader
/// never sees half a file.
fn write_new(folder: &Path, id: &str, bytes: &[u8]) -> std::io::Result<()> {
    let temp = folder.join(format!(".{id}.{}.tmp", &random_hex()[..16]));
    let done = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .and_then(|mut file| file.write_all(bytes))
        .and_then(|()| fs::rename(&temp, folder.join(format!("{id}.json"))));
    if done.is_err() {
        let _ = fs::remove_file(&temp);
    }
    done
}

/// Takes the shared version of the picked records into the checkout. `import` replaces the text
/// and `keep` only marks the file as seen, so the local text is kept and can be exported.
pub fn import(registry: &Registry, checkout: &Checkout, batch: &Batch) -> Reply {
    take(registry, checkout, batch, true)
}

pub fn keep(registry: &Registry, checkout: &Checkout, batch: &Batch) -> Reply {
    take(registry, checkout, batch, false)
}

fn take(registry: &Registry, checkout: &Checkout, batch: &Batch, replace: bool) -> Reply {
    match take_in(registry, checkout, batch, replace) {
        Ok(reply) | Err(reply) => reply,
    }
}

fn take_in(
    registry: &Registry,
    checkout: &Checkout,
    batch: &Batch,
    replace: bool,
) -> Result<Reply, Reply> {
    let scan = scan(&checkout.root);
    let mut conn = registry.conn();
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut plans: Vec<(&Shared, &str, bool)> = Vec::new();
    for pick in &batch.records {
        let Some((shared, file)) = scan.files.get(&pick.id) else {
            return Err(query::reason(
                404,
                &format!("no shared file for record {}", pick.id),
            ));
        };
        if pick.revision != *file {
            return Err(changed(&pick.id, file));
        }
        let local = knowledge::load(&tx, &checkout.id, &pick.id)?;
        let base = base_of(&tx, &checkout.id, &pick.id)?;
        let local_revision = local.as_ref().map(Shared::revision);
        let seen = was_seen(&tx, &checkout.id, &pick.id, file)?;
        let state = state_of(
            local_revision
                .as_deref()
                .map(|revision| (revision, base.as_deref())),
            Some(file.as_str()),
            seen,
        )
        .unwrap_or("private");
        let allowed = if replace {
            matches!(state, "new" | "update" | "older" | "conflict")
        } else {
            matches!(state, "update" | "older" | "conflict")
        };
        if !allowed {
            return Err(query::reason(
                409,
                &format!("record {} is {state}, so there is nothing to take", pick.id),
            ));
        }
        plans.push((shared, file.as_str(), local.is_none()));
    }
    let new = plans.iter().filter(|(_, _, is_new)| *is_new).count() as i64;
    let count: i64 = tx.query_row(
        "SELECT COUNT(*) FROM record WHERE checkout_id = ?1",
        [&checkout.id],
        |row| row.get(0),
    )?;
    if replace && count + new > knowledge::RECORDS_MAX {
        return Err(bad("a checkout holds at most 1000 records"));
    }
    let mut ids = Vec::new();
    for (shared, revision, is_new) in plans {
        if replace {
            knowledge::store(&tx, &checkout.id, shared, is_new)?;
        }
        knowledge::set_base(&tx, &checkout.id, &shared.id, revision)?;
        ids.push(shared.id.clone());
    }
    tx.commit()?;
    Ok(answer(200, json!({"records": ids})))
}

fn bad(message: &str) -> Reply {
    query::reason(400, message)
}

/// A refusal because the file or record changed since the person looked at it.
fn changed(id: &str, revision: &str) -> Reply {
    answer(
        409,
        json!({
            "error": format!("record {id} changed since it was read"),
            "id": id,
            "revision": revision,
        }),
    )
}

fn answer(status: u16, value: Value) -> Reply {
    Reply {
        status,
        body: value.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_canonical_windows_root_is_found_the_way_people_write_it() {
        for (root, text) in [
            (r"\\?\D:\work\shop", r"Open D:\work\shop\web to see it"),
            (r"\\?\D:\work\shop", "Open d:/work/shop to see it"),
            (r"\\?\UNC\server\share\shop", r"Open \\server\share\shop"),
        ] {
            let private = private_paths(Path::new(root));
            assert!(private_path(text, &private), "{root}: {private:?}");
        }
        let private = private_paths(Path::new(r"\\?\D:\work\shop"));
        assert!(!private_path(r"Open D:\work\other", &private));
    }
}
