//! Handover: a task saved by one client and resumed by another, over HTTP, the CLI and MCP.
//! The HTTP and process tests start the real binary on a scratch state directory.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rusqlite::Connection;
use synapse::registry::Registry;

static NEXT: AtomicU32 = AtomicU32::new(0);

fn scratch(name: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("handover-{name}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_version_two_database_keeps_its_notes_after_migration() {
    let base = scratch("migrate");
    let state = base.join("state");
    fs::create_dir_all(&state).unwrap();
    let db = state.join("synapse.db");
    {
        let conn = Connection::open(&db).unwrap();
        for file in ["001_registry.sql", "002_graph.sql"] {
            let sql = fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("migrations")
                    .join(file),
            )
            .unwrap();
            conn.execute_batch(&sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 2).unwrap();
        conn.execute("INSERT INTO project (identity) VALUES ('shop')", [])
            .unwrap();
        conn.execute(
            "INSERT INTO checkout (id, project_id, root) VALUES ('c1', 1, '/shop')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO annotation (id, checkout_id, subject, body, origin, created_at) \
             VALUES ('n1', 'c1', 'fact', 'keep this note', 'cli', 1)",
            [],
        )
        .unwrap();
    }

    Registry::open(&state).unwrap();

    let conn = Connection::open(&db).unwrap();
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 3);
    let body: String = conn
        .query_row("SELECT body FROM annotation WHERE id = 'n1'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(body, "keep this note");
}
