use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rusqlite::{Connection, TransactionBehavior};
use serde::Serialize;

// ponytail: one SQLite connection behind a mutex serializes every registry call.
// Upgrade path: a small connection pool, since WAL readers do not block each other.
const MIGRATIONS: [&str; 4] = [
    include_str!("../migrations/001_registry.sql"),
    include_str!("../migrations/002_graph.sql"),
    include_str!("../migrations/003_memory.sql"),
    include_str!("../migrations/004_knowledge.sql"),
];

const CHECKOUT_QUERY: &str = "SELECT c.id, c.project_id, c.root, w.name \
    FROM registration r \
    JOIN checkout c ON c.id = r.checkout_id \
    JOIN workspace w ON w.id = r.workspace_id";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Checkout {
    pub id: String,
    pub project_id: i64,
    pub root: PathBuf,
    pub workspace: String,
}

#[derive(Debug)]
pub enum OpenError {
    Io(io::Error),
    Db(rusqlite::Error),
    NewerSchema { found: i64 },
}

#[derive(Debug)]
pub enum RegisterError {
    NotDirectory,
    EmptyWorkspace,
    NonUtf8Root,
    InsideStateDir,
    Io(io::Error),
    Db(rusqlite::Error),
}

#[derive(Debug)]
pub enum ResolveError {
    NotRegistered,
    Ambiguous(Vec<String>),
    Escapes,
    Io(io::Error),
    Db(rusqlite::Error),
}

pub struct Registry {
    conn: Mutex<Connection>,
    state_dir: PathBuf,
}

impl Registry {
    pub fn open(state_dir: &Path) -> Result<Self, OpenError> {
        create_state_dir(state_dir)?;
        // One opener at a time. SQLite skips the busy timeout when it switches a new
        // database to WAL, so concurrent first starts would fail with "database is locked".
        let opening = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(state_dir.join("open.lock"))?;
        opening.lock()?;
        let db = state_dir.join("synapse.db");
        // It holds session tokens, and the directory may predate us with looser permissions.
        // SQLite gives its WAL files the mode of the database.
        match private_file(&db) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error.into()),
            _ => {}
        }
        let mut conn = Connection::open(db)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        // Refuse a newer schema before any write, so the file stays untouched.
        let found: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if found > MIGRATIONS.len() as i64 {
            return Err(OpenError::NewerSchema { found });
        }
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        migrate(&mut conn)?;
        Ok(Registry {
            conn: Mutex::new(conn),
            state_dir: fs::canonicalize(state_dir)?,
        })
    }

    /// A panic while the lock was held rolled its transaction back, so the connection stays usable.
    pub(crate) fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// Registers a checkout in a workspace. Registering the same root again returns the same checkout.
    pub fn register(&self, root: &Path, workspace: &str) -> Result<Checkout, RegisterError> {
        if workspace.is_empty() {
            return Err(RegisterError::EmptyWorkspace);
        }
        let root = match fs::canonicalize(root) {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(RegisterError::NotDirectory)
            }
            Err(error) => return Err(error.into()),
        };
        if !root.is_dir() {
            return Err(RegisterError::NotDirectory);
        }
        if root.starts_with(&self.state_dir) || self.state_dir.starts_with(&root) {
            return Err(RegisterError::InsideStateDir);
        }
        let identity = project_identity(&root)?;
        let root_text = root.to_str().ok_or(RegisterError::NonUtf8Root)?;
        let identity_text = identity.to_str().ok_or(RegisterError::NonUtf8Root)?;

        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT OR IGNORE INTO workspace (name) VALUES (?1)",
            [workspace],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO project (identity) VALUES (?1)",
            [identity_text],
        )?;
        tx.execute(
            "INSERT INTO checkout (project_id, root) \
             SELECT id, ?2 FROM project WHERE identity = ?1 \
             ON CONFLICT (root) DO UPDATE SET project_id = excluded.project_id",
            [identity_text, root_text],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO registration (workspace_id, checkout_id) \
             SELECT w.id, c.id FROM workspace w, checkout c \
             WHERE w.name = ?1 AND c.root = ?2",
            [workspace, root_text],
        )?;
        let sql = format!("{CHECKOUT_QUERY} WHERE w.name = ?1 AND c.root = ?2");
        let checkout = tx.query_row(&sql, [workspace, root_text], checkout_row)?;
        tx.commit()?;
        Ok(checkout)
    }

    /// Finds the nearest registered checkout that contains `path`.
    pub fn resolve(&self, path: &Path, workspace: Option<&str>) -> Result<Checkout, ResolveError> {
        // Resolve the path as given: `link/..` is the parent of the link's target.
        let lexical = normalize(path);
        let target = match fs::canonicalize(path) {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(ResolveError::NotRegistered)
            }
            Err(error) => return Err(error.into()),
        };
        let all = self.list()?;

        // Every registered root the lexical path passes through must still contain the
        // target. Otherwise a link leads out of it, possibly into another checkout.
        let escapes = lexical.ancestors().any(|ancestor| {
            fs::canonicalize(ancestor).is_ok_and(|canonical| {
                all.iter().any(|row| row.root == canonical) && !target.starts_with(&canonical)
            })
        });
        if escapes {
            return Err(ResolveError::Escapes);
        }

        let scoped: Vec<Checkout> = all
            .into_iter()
            .filter(|row| workspace.is_none_or(|name| row.workspace == name))
            .collect();
        let near = nearest(&scoped, &target);
        if near.is_empty() {
            return Err(ResolveError::NotRegistered);
        }
        let mut names: Vec<String> = near.iter().map(|row| row.workspace.clone()).collect();
        if workspace.is_none() && names.len() > 1 {
            names.sort();
            return Err(ResolveError::Ambiguous(names));
        }
        Ok(near[0].clone())
    }

    /// One row per registration, sorted by root and then workspace.
    pub fn list(&self) -> Result<Vec<Checkout>, rusqlite::Error> {
        let conn = self.conn();
        let sql = format!("{CHECKOUT_QUERY} ORDER BY c.root, w.name");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], checkout_row)?;
        rows.collect()
    }
}

/// Rows whose root is the deepest ancestor-or-self of `target`. Ties share one root.
fn nearest<'a>(rows: &'a [Checkout], target: &Path) -> Vec<&'a Checkout> {
    let depth = rows
        .iter()
        .filter(|row| target.starts_with(&row.root))
        .map(|row| row.root.components().count())
        .max();
    match depth {
        None => Vec::new(),
        Some(depth) => rows
            .iter()
            .filter(|row| target.starts_with(&row.root))
            .filter(|row| row.root.components().count() == depth)
            .collect(),
    }
}

fn checkout_row(row: &rusqlite::Row) -> rusqlite::Result<Checkout> {
    Ok(Checkout {
        id: row.get(0)?,
        project_id: row.get(1)?,
        root: PathBuf::from(row.get::<_, String>(2)?),
        workspace: row.get(3)?,
    })
}

/// Removes `.` and resolves `..` without touching the file system.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The canonical Git common directory, read from `.git` as files. Falls back to the root.
fn project_identity(root: &Path) -> io::Result<PathBuf> {
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        return fs::canonicalize(&dot_git);
    }
    if !dot_git.is_file() {
        return Ok(root.to_path_buf());
    }
    let text = fs::read_to_string(&dot_git)?;
    let Some(pointer) = text.lines().find_map(|line| line.strip_prefix("gitdir:")) else {
        return Ok(root.to_path_buf());
    };
    let Ok(git_dir) = fs::canonicalize(root.join(pointer.trim())) else {
        return Ok(root.to_path_buf());
    };
    match fs::read_to_string(git_dir.join("commondir")) {
        Ok(common) => fs::canonicalize(git_dir.join(common.trim())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(git_dir),
        Err(error) => Err(error),
    }
}

/// Creates a file only its owner can read. Fails if it exists.
pub(crate) fn private_file(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn create_state_dir(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        // Another process created it between the check above and here.
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && path.is_dir() => Ok(()),
        result => result,
    }
}

fn migrate(conn: &mut Connection) -> Result<(), OpenError> {
    for (index, sql) in MIGRATIONS.iter().enumerate() {
        let version = index as i64 + 1;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: i64 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if current > MIGRATIONS.len() as i64 {
            return Err(OpenError::NewerSchema { found: current });
        }
        if current < version {
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", version)?;
        }
        tx.commit()?;
    }
    Ok(())
}

impl fmt::Display for RegisterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegisterError::NotDirectory => write!(f, "root is not an existing directory"),
            RegisterError::EmptyWorkspace => write!(f, "workspace name is empty"),
            RegisterError::NonUtf8Root => write!(f, "root path is not valid UTF-8"),
            RegisterError::InsideStateDir => write!(f, "root overlaps the state directory"),
            RegisterError::Io(error) => write!(f, "{error}"),
            RegisterError::Db(error) => write!(f, "{error}"),
        }
    }
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpenError::NewerSchema { found } => write!(
                f,
                "state database schema version {found} is newer than this build supports"
            ),
            OpenError::Io(error) => write!(f, "{error}"),
            OpenError::Db(error) => write!(f, "{error}"),
        }
    }
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResolveError::NotRegistered => write!(f, "path is not inside a registered checkout"),
            ResolveError::Ambiguous(names) => {
                write!(
                    f,
                    "path is registered in several workspaces: {}",
                    names.join(", ")
                )
            }
            ResolveError::Escapes => write!(f, "path leaves its checkout through a link"),
            ResolveError::Io(error) => write!(f, "{error}"),
            ResolveError::Db(error) => write!(f, "{error}"),
        }
    }
}

impl From<io::Error> for OpenError {
    fn from(error: io::Error) -> Self {
        OpenError::Io(error)
    }
}

impl From<rusqlite::Error> for OpenError {
    fn from(error: rusqlite::Error) -> Self {
        OpenError::Db(error)
    }
}

impl From<io::Error> for RegisterError {
    fn from(error: io::Error) -> Self {
        RegisterError::Io(error)
    }
}

impl From<rusqlite::Error> for RegisterError {
    fn from(error: rusqlite::Error) -> Self {
        RegisterError::Db(error)
    }
}

impl From<io::Error> for ResolveError {
    fn from(error: io::Error) -> Self {
        ResolveError::Io(error)
    }
}

impl From<rusqlite::Error> for ResolveError {
    fn from(error: rusqlite::Error) -> Self {
        ResolveError::Db(error)
    }
}
