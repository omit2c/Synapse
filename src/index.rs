use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use ignore::{DirEntry, WalkBuilder};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};

use crate::graph::{current_snapshot, hex, now_millis, Analysis, Edge, Fact, Gap};
use crate::registry::{Checkout, Registry};

const SIZE_LIMIT: u64 = 2 * 1024 * 1024;
const SNIFF_BYTES: u64 = 8000;
// Mtimes this close to now may still change within the same tick, so they are not trusted.
const TRUSTED_MTIME_NANOS: i64 = 2_000_000_000;

/// Reads one language. See [`crate::analyzers`] for how keys join files.
pub trait Analyzer: Send + Sync {
    /// Name, version and configuration. Any change reanalyzes the files this analyzer accepts.
    fn stamp(&self) -> String;
    /// First analyzer that accepts a path owns it.
    fn accepts(&self, path: &str) -> bool;
    /// Facts, edges and gaps for one file. Keys are unique per file and start line; the indexer adds the file fact with the path as key.
    fn analyze(&self, path: &str, source: &[u8]) -> Result<Analysis, String>;
    /// True for a project file that changes how this analyzer reads others, such as `tsconfig.json`.
    fn configures(&self, _path: &str) -> bool {
        false
    }
    /// The analyzer to use in a checkout with these configuration files, sorted by path. Its stamp
    /// must cover everything it took from them, so that a changed setting reanalyzes. `paths` are
    /// all files of the checkout, for settings that depend on which files exist.
    fn configure(
        &self,
        _files: &[(String, Vec<u8>)],
        _paths: &[&str],
    ) -> Option<Box<dyn Analyzer>> {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Full,
    /// Trusts an unchanged size and mtime, and skips the read.
    // ponytail: a same-size edit that keeps the mtime after two seconds is missed until a Full pass. Upgrade path: a content hash in Quick mode.
    Quick,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub files: usize,
    pub failed: usize,
}

#[derive(Debug)]
pub enum ReconcileError {
    Db(rusqlite::Error),
}

impl From<rusqlite::Error> for ReconcileError {
    fn from(error: rusqlite::Error) -> Self {
        ReconcileError::Db(error)
    }
}

/// A regular file found by the walk.
struct Candidate {
    rel: String,
    full: PathBuf,
    size: u64,
    mtime: Option<i64>,
    /// `mtime`, unless the file was so fresh that another write could still carry the same one.
    settled: Option<i64>,
}

struct Stored {
    digest: String,
    analyzer: String,
    size: i64,
    mtime: Option<i64>,
    error: Option<String>,
}

enum Step {
    Excluded,
    Kept { failed: bool },
    Unreadable(String),
}

enum Input {
    Oversize,
    Text(Vec<u8>),
}

enum Outcome {
    Facts {
        analysis: Analysis,
        lines: u32,
        cache: bool,
    },
    Oversize(String),
    Failed(String),
}

/// Brings the rows of one checkout in line with its files on disk.
pub fn reconcile(
    registry: &Registry,
    checkout: &Checkout,
    analyzers: &[Box<dyn Analyzer>],
    mode: Mode,
) -> Result<Report, ReconcileError> {
    let nested: Vec<PathBuf> = registry
        .list()?
        .into_iter()
        .map(|row| row.root)
        .filter(|root| root != &checkout.root && root.starts_with(&checkout.root))
        .collect();
    let mut conn = registry.conn();
    conn.execute(
        "INSERT OR REPLACE INTO index_state (checkout_id, state, done, total, error, snapshot, finished_at) \
         VALUES (?1, 'indexing', 0, 0, NULL, NULL, NULL)",
        [&checkout.id],
    )?;

    if let Err(error) = fs::read_dir(&checkout.root) {
        return finish(
            &conn,
            checkout,
            0,
            Some(format!("root is not readable: {error}")),
            0,
        );
    }
    let Walk {
        candidates,
        errors,
        unread,
    } = walk(&checkout.root, &nested);
    conn.execute(
        "UPDATE index_state SET total = ?2 WHERE checkout_id = ?1",
        params![checkout.id, candidates.len() as i64],
    )?;

    let paths: Vec<&str> = candidates.iter().map(|found| found.rel.as_str()).collect();
    let configured: Vec<_> = analyzers
        .iter()
        .map(|analyzer| {
            let files = configuration(checkout, &candidates, &**analyzer);
            analyzer.configure(&files, &paths)
        })
        .collect();
    let analyzers: Vec<&dyn Analyzer> = analyzers
        .iter()
        .zip(&configured)
        .map(|(general, own)| own.as_deref().unwrap_or(&**general))
        .collect();

    let mut failure = errors.into_iter().next();
    let mut failed = 0;
    let mut keep = HashSet::new();
    for (index, candidate) in candidates.iter().enumerate() {
        let done = index as i64 + 1;
        let message = match process(&mut conn, checkout, &analyzers, mode, candidate, done) {
            Ok(Step::Excluded) => continue,
            Ok(Step::Kept {
                failed: file_failed,
            }) => {
                keep.insert(candidate.rel.clone());
                failed += usize::from(file_failed);
                continue;
            }
            Ok(Step::Unreadable(message)) => {
                keep.insert(candidate.rel.clone());
                failed += 1;
                record_or_log(&mut conn, checkout, &candidate.rel, &message);
                continue;
            }
            // A failed write rolled back. Its row is kept and marked stale, and the pass ends failed.
            Err(error) => error.to_string(),
        };
        keep.insert(candidate.rel.clone());
        failed += 1;
        record_or_log(&mut conn, checkout, &candidate.rel, &message);
        failure.get_or_insert(message);
    }

    delete_gone(&mut conn, checkout, &keep, &unread)?;
    finish(&conn, checkout, candidates.len(), failure, failed)
}

fn record_or_log(conn: &mut Connection, checkout: &Checkout, path: &str, message: &str) {
    if let Err(error) = record_failed_write(conn, checkout, path, message) {
        eprintln!("synapse: cannot record a failure for {path}: {error}");
    }
}

fn finish(
    conn: &Connection,
    checkout: &Checkout,
    files: usize,
    failure: Option<String>,
    failed: usize,
) -> Result<Report, ReconcileError> {
    let state = if failure.is_some() { "failed" } else { "ready" };
    // Nothing else writes file rows between the hash and the update except a rebuild request,
    // and that removes the row this updates.
    let snapshot = current_snapshot(conn, &checkout.id)?;
    conn.execute(
        "UPDATE index_state SET state = ?2, error = ?3, snapshot = ?4, finished_at = ?5, done = total \
         WHERE checkout_id = ?1",
        params![checkout.id, state, failure, snapshot, now_millis()],
    )?;
    Ok(Report { files, failed })
}

#[derive(Default)]
struct Walk {
    candidates: Vec<Candidate>,
    errors: Vec<String>,
    /// Paths that could not be read. What they held is unknown, so their rows stay. Empty means the root.
    unread: Vec<String>,
}

/// Lists the files that may be indexed. Errors are reported, never skipped silently.
fn walk(root: &Path, nested: &[PathBuf]) -> Walk {
    let mut found = Walk::default();
    let nested = nested.to_vec();
    let walker = WalkBuilder::new(root)
        .follow_links(false)
        .hidden(false)
        .require_git(false)
        .parents(false)
        .git_global(false)
        .add_custom_ignore_filename(".synapseignore")
        .filter_entry(move |entry| !excluded(entry, &nested))
        .build();
    for entry in walker {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                let path = error_path(&error).and_then(|path| relative(root, path));
                found.unread.push(path.unwrap_or_default());
                found.errors.push(error.to_string());
                continue;
            }
        };
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let Some(rel) = relative(root, entry.path()) else {
            found.errors.push(format!(
                "path is not valid UTF-8: {}",
                entry.path().display()
            ));
            continue;
        };
        match entry.metadata() {
            Ok(metadata) => {
                let mtime = metadata.modified().ok().and_then(nanos);
                let now = nanos(SystemTime::now()).unwrap_or(0);
                found.candidates.push(Candidate {
                    rel,
                    full: entry.path().to_path_buf(),
                    size: metadata.len(),
                    mtime,
                    settled: mtime.filter(|saved| (now - saved).abs() >= TRUSTED_MTIME_NANOS),
                })
            }
            Err(error) => {
                found.unread.push(rel);
                found.errors.push(error.to_string());
            }
        }
    }
    found
}

/// `path` below `root` with `/` separators, or None when it is elsewhere or not UTF-8.
fn relative(root: &Path, path: &Path) -> Option<String> {
    path.strip_prefix(root)
        .ok()?
        .components()
        .map(|part| part.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()
        .map(|parts| parts.join("/"))
}

fn error_path(error: &ignore::Error) -> Option<&Path> {
    match error {
        ignore::Error::WithPath { path, .. } => Some(path),
        ignore::Error::WithDepth { err, .. } | ignore::Error::WithLineNumber { err, .. } => {
            error_path(err)
        }
        _ => None,
    }
}

fn nanos(time: SystemTime) -> Option<i64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .map(|elapsed| elapsed.as_nanos() as i64)
}

/// True for a directory that is never indexed, whatever the ignore files say.
pub(crate) fn excluded_dir(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    ALWAYS_DIRS.contains(&name.to_lowercase().as_str())
        || path.join("CACHEDIR.TAG").is_file()
        || path.join("pyvenv.cfg").is_file()
}

fn excluded(entry: &DirEntry, nested: &[PathBuf]) -> bool {
    if entry.depth() == 0 {
        return false;
    }
    let name = entry.file_name().to_string_lossy().to_lowercase();
    let path = entry.path();
    if name == ".git" {
        return true; // a file in linked worktrees and submodules
    }
    if entry.depth() == 1 && is_share_dir(&name) {
        return true;
    }
    if entry.file_type().is_some_and(|kind| kind.is_dir()) {
        excluded_dir(path) || nested.iter().any(|root| root == path) || is_linked_worktree(path)
    } else {
        excluded_file(&name)
    }
}

/// The folder of shared records at the root of a checkout. It is not indexed, so exporting a record
/// does not change the snapshot, and the watcher does not reindex when it changes. `name` is
/// lowercase.
pub(crate) fn is_share_dir(name: &str) -> bool {
    name == ".synapse"
}

const ALWAYS_DIRS: [&str; 14] = [
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "bower_components",
    "__pycache__",
    ".gradle",
    "pods",
    "deriveddata",
    ".ssh",
    ".aws",
    ".gnupg",
    ".docker",
    ".kube",
];

const EXCLUDED_FILE_NAMES: [&str; 13] = [
    "id_rsa",
    "id_dsa",
    "id_ecdsa",
    "id_ed25519",
    ".netrc",
    "_netrc",
    ".npmrc",
    ".pypirc",
    ".pgpass",
    ".htpasswd",
    ".git-credentials",
    "credentials",
    "credentials.json",
];

const EXCLUDED_EXTENSIONS: [&str; 7] =
    [".pem", ".key", ".p12", ".pfx", ".jks", ".keystore", ".kdbx"];

/// `name` is lowercase.
fn excluded_file(name: &str) -> bool {
    if EXCLUDED_FILE_NAMES.contains(&name)
        || EXCLUDED_EXTENSIONS.iter().any(|ext| name.ends_with(ext))
    {
        return true;
    }
    if name == ".env" {
        return true;
    }
    if name.starts_with(".env.") {
        let allowed = [".example", ".sample", ".template"]
            .iter()
            .any(|suffix| name.ends_with(suffix));
        return !allowed;
    }
    if name.starts_with("secrets.") {
        return [".yml", ".yaml", ".json", ".toml"]
            .iter()
            .any(|suffix| name.ends_with(suffix));
    }
    name.starts_with("service-account") && name.ends_with(".json")
}

/// A `.git` file whose `gitdir` sits under a `worktrees` directory.
fn is_linked_worktree(dir: &Path) -> bool {
    let Ok(text) = fs::read_to_string(dir.join(".git")) else {
        return false;
    };
    let Some(target) = text.lines().find_map(|line| line.strip_prefix("gitdir:")) else {
        return false;
    };
    dir.join(target.trim())
        .parent()
        .and_then(|parent| parent.file_name())
        .is_some_and(|name| name.eq_ignore_ascii_case("worktrees"))
}

/// The files that configure `analyzer`. One that cannot be read reports its error as a file.
fn configuration(
    checkout: &Checkout,
    candidates: &[Candidate],
    analyzer: &dyn Analyzer,
) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = candidates
        .iter()
        .filter(|candidate| analyzer.configures(&candidate.rel))
        .filter_map(|candidate| {
            let bytes = read_source(&checkout.root, &candidate.full).ok()??;
            (bytes.len() as u64 <= SIZE_LIMIT).then(|| (candidate.rel.clone(), bytes))
        })
        .collect();
    files.sort();
    files
}

fn process(
    conn: &mut Connection,
    checkout: &Checkout,
    analyzers: &[&dyn Analyzer],
    mode: Mode,
    candidate: &Candidate,
    done: i64,
) -> rusqlite::Result<Step> {
    let analyzer = analyzers
        .iter()
        .find(|analyzer| analyzer.accepts(&candidate.rel));
    let stamp = analyzer
        .map(|analyzer| analyzer.stamp())
        .unwrap_or_default();
    let stored: Option<Stored> = conn
        .query_row(
            "SELECT digest, analyzer, size, mtime, error FROM file WHERE checkout_id = ?1 AND path = ?2",
            params![checkout.id, candidate.rel],
            |row| {
                Ok(Stored {
                    digest: row.get(0)?,
                    analyzer: row.get(1)?,
                    size: row.get(2)?,
                    mtime: row.get(3)?,
                    error: row.get(4)?,
                })
            },
        )
        .optional()?;
    if let (Mode::Quick, Some(old)) = (mode, &stored) {
        if !old.digest.is_empty()
            && old.analyzer == stamp
            && old.size == candidate.size as i64
            && old.mtime.is_some()
            && old.mtime == candidate.mtime
        {
            return Ok(Step::Kept {
                failed: old.error.is_some(),
            });
        }
    }

    let bytes = match read_source(&checkout.root, &candidate.full) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok(Step::Excluded),
        // Deleted since the walk.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Step::Excluded),
        Err(error) => return Ok(Step::Unreadable(format!("cannot read file: {error}"))),
    };
    let (digest, input) = if bytes.len() as u64 > SIZE_LIMIT {
        let size = candidate.size.max(bytes.len() as u64);
        (format!("oversize:{size}"), Input::Oversize)
    } else {
        (hex(&Sha256::digest(&bytes)), Input::Text(bytes))
    };

    if let Some(old) = &stored {
        if old.digest == digest && old.analyzer == stamp {
            if (old.size, old.mtime) != (candidate.size as i64, candidate.settled) {
                conn.execute(
                    "UPDATE file SET size = ?3, mtime = ?4 WHERE checkout_id = ?1 AND path = ?2",
                    params![
                        checkout.id,
                        candidate.rel,
                        candidate.size as i64,
                        candidate.settled
                    ],
                )?;
            }
            return Ok(Step::Kept {
                failed: old.error.is_some(),
            });
        }
    }

    let lines = match &input {
        Input::Text(bytes) => line_count(bytes),
        Input::Oversize => 1,
    };
    let outcome = match input {
        Input::Oversize => Outcome::Oversize("file is larger than 2 MiB".into()),
        Input::Text(bytes) => match analyzer {
            None => Outcome::Facts {
                analysis: Analysis::default(),
                lines,
                cache: false,
            },
            // ponytail: the analysis cache is never pruned. Upgrade path: delete rows whose digest no file row references.
            Some(analyzer) => match cached(conn, &digest, &candidate.rel, &stamp) {
                Some(analysis) => Outcome::Facts {
                    analysis,
                    lines,
                    cache: false,
                },
                None => match run_analyzer(*analyzer, &candidate.rel, &bytes) {
                    Ok(analysis) => Outcome::Facts {
                        analysis,
                        lines,
                        cache: true,
                    },
                    Err(message) => Outcome::Failed(message),
                },
            },
        },
    };
    let failed = !matches!(outcome, Outcome::Facts { .. });
    commit_file(conn, checkout, candidate, &digest, &stamp, outcome, done)?;
    Ok(Step::Kept { failed })
}

fn line_count(bytes: &[u8]) -> u32 {
    String::from_utf8_lossy(bytes).lines().count().max(1) as u32
}

/// Up to one byte over the size limit, or None for a file that must not be indexed: one that
/// resolves outside the root, has a NUL near its start, or holds a private key.
fn read_source(root: &Path, path: &Path) -> io::Result<Option<Vec<u8>>> {
    if !fs::canonicalize(path)?.starts_with(root) {
        return Ok(None);
    }
    let mut file = File::open(path)?.take(SIZE_LIMIT + 1);
    let mut bytes = Vec::new();
    file.by_ref().take(SNIFF_BYTES).read_to_end(&mut bytes)?;
    if bytes.contains(&0) {
        return Ok(None);
    }
    file.read_to_end(&mut bytes)?;
    Ok((!has_private_key(&bytes)).then_some(bytes))
}

fn has_private_key(bytes: &[u8]) -> bool {
    String::from_utf8_lossy(bytes)
        .lines()
        .any(|line| line.starts_with("-----BEGIN ") && line.ends_with("PRIVATE KEY-----"))
}

/// Runs on a thread of its own: syntax trees are walked by recursion, which needs a known stack.
fn run_analyzer(analyzer: &dyn Analyzer, path: &str, bytes: &[u8]) -> Result<Analysis, String> {
    thread::scope(|scope| {
        thread::Builder::new()
            .stack_size(32 << 20)
            .spawn_scoped(scope, || analyzer.analyze(path, bytes))
            .map_err(|error| format!("analyzer could not start: {error}"))?
            .join()
            .unwrap_or_else(|_| Err("analyzer panicked".into()))
    })
}

fn cached(conn: &Connection, digest: &str, path: &str, stamp: &str) -> Option<Analysis> {
    let output: String = conn
        .query_row(
            "SELECT output FROM analysis WHERE digest = ?1 AND path = ?2 AND analyzer = ?3",
            params![digest, path, stamp],
            |row| row.get(0),
        )
        .optional()
        .ok()??;
    serde_json::from_str(&output).ok()
}

/// Marks a file whose rows could not be written or read. The blank digest reads as stale and is retried.
fn record_failed_write(
    conn: &mut Connection,
    checkout: &Checkout,
    path: &str,
    message: &str,
) -> rusqlite::Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO file (checkout_id, path, digest, analyzer, facts_digest, error, size, mtime, indexed_at) \
         VALUES (?1, ?2, '', '', NULL, ?3, 0, NULL, ?4) \
         ON CONFLICT (checkout_id, path) DO UPDATE SET digest = '', error = excluded.error",
        params![checkout.id, path, message, now_millis()],
    )?;
    tx.execute(
        "UPDATE index_state SET snapshot = NULL WHERE checkout_id = ?1",
        [&checkout.id],
    )?;
    tx.commit()
}

/// Replaces the rows of one file in a single transaction.
fn commit_file(
    conn: &mut Connection,
    checkout: &Checkout,
    candidate: &Candidate,
    digest: &str,
    stamp: &str,
    outcome: Outcome,
    done: i64,
) -> rusqlite::Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let id = checkout.id.as_str();
    let path = candidate.rel.as_str();
    let error = match &outcome {
        Outcome::Facts { .. } => None,
        Outcome::Oversize(message) | Outcome::Failed(message) => Some(message.as_str()),
    };
    tx.execute(
        "INSERT INTO file (checkout_id, path, digest, analyzer, facts_digest, error, size, mtime, indexed_at) \
         VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8) \
         ON CONFLICT (checkout_id, path) DO UPDATE SET digest = excluded.digest, \
         analyzer = excluded.analyzer, error = excluded.error, size = excluded.size, \
         mtime = excluded.mtime, indexed_at = excluded.indexed_at",
        params![id, path, digest, stamp, error, candidate.size as i64, candidate.settled, now_millis()],
    )?;
    match outcome {
        Outcome::Failed(_) => {}
        Outcome::Oversize(_) => {
            clear_rows(&tx, id, path)?;
            tx.execute(
                "UPDATE file SET facts_digest = digest WHERE checkout_id = ?1 AND path = ?2",
                params![id, path],
            )?;
        }
        Outcome::Facts {
            analysis,
            lines,
            cache,
        } => {
            clear_rows(&tx, id, path)?;
            if cache {
                let output = serde_json::to_string(&analysis).expect("analysis serializes");
                tx.execute(
                    "INSERT OR REPLACE INTO analysis (digest, path, analyzer, output) VALUES (?1, ?2, ?3, ?4)",
                    params![digest, path, stamp, output],
                )?;
            }
            let name = path.rsplit('/').next().unwrap_or(path);
            let file_fact = Fact {
                key: path.into(),
                kind: "file".into(),
                name: name.into(),
                start_line: 1,
                end_line: lines,
            };
            insert_fact(&tx, id, path, &file_fact)?;
            for fact in &analysis.facts {
                insert_fact(&tx, id, path, fact)?;
            }
            for edge in &analysis.edges {
                insert_edge(&tx, id, path, edge)?;
            }
            for gap in &analysis.gaps {
                insert_gap(&tx, id, path, gap)?;
            }
            tx.execute(
                "UPDATE file SET facts_digest = digest WHERE checkout_id = ?1 AND path = ?2",
                params![id, path],
            )?;
        }
    }
    tx.execute(
        "UPDATE index_state SET done = ?2, snapshot = NULL WHERE checkout_id = ?1",
        params![id, done],
    )?;
    tx.commit()
}

fn clear_rows(tx: &Connection, checkout: &str, path: &str) -> rusqlite::Result<()> {
    for table in ["fact", "edge", "gap"] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE checkout_id = ?1 AND path = ?2"),
            params![checkout, path],
        )?;
    }
    Ok(())
}

// An analyzer may report the same thing twice, such as two calls to one function on a line.
fn insert_fact(tx: &Connection, checkout: &str, path: &str, fact: &Fact) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO fact (checkout_id, path, key, kind, name, start_line, end_line) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT DO NOTHING",
        params![
            checkout,
            path,
            fact.key,
            fact.kind,
            fact.name,
            fact.start_line,
            fact.end_line
        ],
    )?;
    Ok(())
}

fn insert_edge(tx: &Connection, checkout: &str, path: &str, edge: &Edge) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO edge (checkout_id, path, source_key, kind, target_key, start_line, end_line) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT DO NOTHING",
        params![
            checkout,
            path,
            edge.source_key,
            edge.kind,
            edge.target_key,
            edge.start_line,
            edge.end_line
        ],
    )?;
    Ok(())
}

fn insert_gap(tx: &Connection, checkout: &str, path: &str, gap: &Gap) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO gap (checkout_id, path, start_line, end_line, reason) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![checkout, path, gap.start_line, gap.end_line, gap.reason],
    )?;
    Ok(())
}

/// Removes rows of files that are no longer indexed.
fn delete_gone(
    conn: &mut Connection,
    checkout: &Checkout,
    keep: &HashSet<String>,
    unread: &[String],
) -> rusqlite::Result<()> {
    let unknown = |path: &str| {
        unread.iter().any(|dir| {
            dir.is_empty()
                || path
                    .strip_prefix(dir.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let stored: Vec<String> = {
        let mut stmt = tx.prepare("SELECT path FROM file WHERE checkout_id = ?1")?;
        let rows = stmt.query_map([&checkout.id], |row| row.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for path in stored
        .iter()
        .filter(|path| !keep.contains(*path) && !unknown(path))
    {
        tx.execute(
            "DELETE FROM file WHERE checkout_id = ?1 AND path = ?2",
            params![checkout.id, path],
        )?;
    }
    tx.execute(
        "UPDATE index_state SET snapshot = NULL WHERE checkout_id = ?1",
        [&checkout.id],
    )?;
    tx.commit()
}
