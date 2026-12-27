use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Barrier};

use rusqlite::Connection;
use synapse::registry::{OpenError, RegisterError, Registry, ResolveError};

static NEXT: AtomicU32 = AtomicU32::new(0);

fn scratch(name: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("registry-{name}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn dir(path: PathBuf) -> PathBuf {
    fs::create_dir_all(&path).unwrap();
    path
}

fn git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

#[test]
fn nested_checkouts_resolve_to_the_nearest_root() {
    let base = scratch("nested");
    let registry = Registry::open(&base.join("state")).unwrap();
    let shop = dir(base.join("shop"));
    let ui = dir(shop.join("packages/ui/src"))
        .parent()
        .unwrap()
        .to_path_buf();
    let docs = dir(shop.join("docs"));
    let outer = registry.register(&shop, "main").unwrap();
    let inner = registry.register(&ui, "main").unwrap();
    assert_ne!(outer.id, inner.id);
    assert_eq!(
        registry.resolve(&ui.join("src"), None).unwrap().id,
        inner.id
    );
    assert_eq!(registry.resolve(&docs, None).unwrap().id, outer.id);
    let elsewhere = dir(base.join("elsewhere"));
    assert!(matches!(
        registry.resolve(&elsewhere, None),
        Err(ResolveError::NotRegistered)
    ));
}

#[test]
fn one_root_in_two_workspaces_needs_a_choice() {
    let base = scratch("workspaces");
    let registry = Registry::open(&base.join("state")).unwrap();
    let root = dir(base.join("shop"));
    let first = registry.register(&root, "work").unwrap();
    let second = registry.register(&root, "home").unwrap();
    assert_eq!(first.id, second.id);
    match registry.resolve(&root, None) {
        Err(ResolveError::Ambiguous(names)) => assert_eq!(names, ["home", "work"]),
        other => panic!("expected ambiguity, got {other:?}"),
    }
    assert_eq!(
        registry.resolve(&root, Some("home")).unwrap().workspace,
        "home"
    );
    assert_eq!(
        registry.resolve(&root, Some("work")).unwrap().workspace,
        "work"
    );
    assert!(matches!(
        registry.resolve(&root, Some("other")),
        Err(ResolveError::NotRegistered)
    ));
    assert_eq!(registry.list().unwrap().len(), 2);
}

#[test]
fn worktrees_of_one_repository_share_a_project() {
    let base = scratch("worktrees");
    let main = dir(base.join("shop"));
    git(&main, &["init", "-q"]);
    git(
        &main,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ],
    );
    let fix = base.join("shop-fix");
    git(&main, &["worktree", "add", "-q", fix.to_str().unwrap()]);
    let registry = Registry::open(&base.join("state")).unwrap();
    let a = registry.register(&main, "main").unwrap();
    let b = registry.register(&fix, "main").unwrap();
    assert_ne!(a.id, b.id);
    assert_eq!(a.project_id, b.project_id);
    assert_eq!(registry.list().unwrap().len(), 2);
}

#[test]
fn registration_is_idempotent() {
    let base = scratch("idempotent");
    let registry = Registry::open(&base.join("state")).unwrap();
    let root = dir(base.join("shop"));
    let first = registry.register(&root, "main").unwrap();
    let again = registry.register(&root, "main").unwrap();
    assert_eq!(first, again);
    assert_eq!(registry.list().unwrap().len(), 1);
}

#[cfg(unix)]
#[test]
fn link_out_of_a_checkout_is_an_escape() {
    let base = scratch("escape");
    let registry = Registry::open(&base.join("state")).unwrap();
    let shop = dir(base.join("shop"));
    let outside = dir(base.join("outside"));
    fs::write(outside.join("file.txt"), "outside").unwrap();
    std::os::unix::fs::symlink(&outside, shop.join("link")).unwrap();
    registry.register(&shop, "main").unwrap();
    assert!(matches!(
        registry.resolve(&shop.join("link"), None),
        Err(ResolveError::Escapes)
    ));
    assert!(matches!(
        registry.resolve(&shop.join("link/file.txt"), None),
        Err(ResolveError::Escapes)
    ));
}

#[cfg(unix)]
#[test]
fn link_from_one_checkout_into_another_is_an_escape() {
    let base = scratch("cross");
    let registry = Registry::open(&base.join("state")).unwrap();
    let shop = dir(base.join("shop"));
    let other = dir(base.join("other"));
    std::os::unix::fs::symlink(&other, shop.join("link")).unwrap();
    registry.register(&shop, "main").unwrap();
    registry.register(&other, "main").unwrap();
    assert!(matches!(
        registry.resolve(&shop.join("link"), None),
        Err(ResolveError::Escapes)
    ));
}

#[test]
fn dot_dot_that_stays_inside_is_not_an_escape() {
    let base = scratch("dotdot");
    let registry = Registry::open(&base.join("state")).unwrap();
    let shop = dir(base.join("shop"));
    dir(shop.join("A"));
    dir(shop.join("B"));
    let registered = registry.register(&shop, "main").unwrap();
    let found = registry.resolve(&shop.join("A/../B"), None).unwrap();
    assert_eq!(found.id, registered.id);
}

#[cfg(unix)]
#[test]
fn root_reached_through_a_symlinked_parent_resolves() {
    let base = scratch("symlinked-parent");
    let registry = Registry::open(&base.join("state")).unwrap();
    dir(base.join("real/parent/shop/sub"));
    std::os::unix::fs::symlink(base.join("real/parent"), base.join("alias")).unwrap();
    let registered = registry
        .register(&base.join("real/parent/shop"), "main")
        .unwrap();
    let found = registry
        .resolve(&base.join("alias/shop/sub"), None)
        .unwrap();
    assert_eq!(found.id, registered.id);
}

#[test]
fn checkouts_may_not_overlap_the_state_directory() {
    let base = scratch("overlap");
    let state = base.join("state");
    let registry = Registry::open(&state).unwrap();
    let inner = dir(state.join("inner"));
    for path in [state.clone(), inner, base.clone()] {
        assert!(
            matches!(
                registry.register(&path, "main"),
                Err(RegisterError::InsideStateDir)
            ),
            "{} should be refused",
            path.display()
        );
    }
}

#[test]
fn rejects_empty_workspace_and_non_directory_roots() {
    let base = scratch("invalid");
    let registry = Registry::open(&base.join("state")).unwrap();
    let file = base.join("file.txt");
    fs::write(&file, "not a directory").unwrap();
    let root = dir(base.join("shop"));
    assert!(matches!(
        registry.register(&root, ""),
        Err(RegisterError::EmptyWorkspace)
    ));
    assert!(matches!(
        registry.register(&file, "main"),
        Err(RegisterError::NotDirectory)
    ));
    assert!(matches!(
        registry.register(&base.join("missing"), "main"),
        Err(RegisterError::NotDirectory)
    ));
}

// macOS (APFS) refuses non-UTF-8 file names, so this case can only be built on Linux.
#[cfg(target_os = "linux")]
#[test]
fn rejects_non_utf8_roots() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let base = scratch("non-utf8");
    let registry = Registry::open(&base.join("state")).unwrap();
    let odd = dir(base.join(OsStr::from_bytes(b"odd-\xff")));
    assert!(matches!(
        registry.register(&odd, "main"),
        Err(RegisterError::NonUtf8Root)
    ));
}

#[test]
fn reopening_keeps_checkout_ids() {
    let base = scratch("reopen");
    let state = base.join("state");
    let root = dir(base.join("shop"));
    let first = Registry::open(&state)
        .unwrap()
        .register(&root, "main")
        .unwrap();
    let again = Registry::open(&state)
        .unwrap()
        .register(&root, "main")
        .unwrap();
    assert_eq!(first.id, again.id);
}

#[test]
fn newer_schema_is_refused_without_changes() {
    let base = scratch("newer");
    let state = base.join("state");
    drop(Registry::open(&state).unwrap());
    {
        let conn = Connection::open(state.join("synapse.db")).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
    }
    let before = fs::read(state.join("synapse.db")).unwrap();
    assert!(matches!(
        Registry::open(&state),
        Err(OpenError::NewerSchema { found: 99 })
    ));
    assert_eq!(fs::read(state.join("synapse.db")).unwrap(), before);
}

#[test]
fn concurrent_first_starts_all_succeed() {
    // Repeated because the race for a fresh database is narrow.
    for _ in 0..25 {
        let state = scratch("threads").join("state");
        let barrier = Arc::new(Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let state = state.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    Registry::open(&state).map(|_| ())
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap().unwrap();
        }
        let conn = Connection::open(state.join("synapse.db")).unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 2);
    }
}

#[test]
fn bundled_sqlite_has_fts5() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE VIRTUAL TABLE notes USING fts5(body);
         INSERT INTO notes(body) VALUES ('checkout registry'), ('unrelated');",
    )
    .unwrap();
    let mut stmt = conn
        .prepare("SELECT body FROM notes WHERE notes MATCH 'checkout'")
        .unwrap();
    let hits: Vec<String> = stmt
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(hits, ["checkout registry"]);
}

#[cfg(unix)]
#[test]
fn dot_dot_after_a_link_follows_the_link() {
    let base = scratch("link-dot-dot");
    let registry = Registry::open(&base.join("state")).unwrap();
    let shop = dir(base.join("shop"));
    let outside = dir(base.join("outside/deep"));
    std::os::unix::fs::symlink(&outside, shop.join("link")).unwrap();
    registry.register(&shop, "main").unwrap();
    // The system opens base/outside here, so answering `shop` would be wrong.
    assert!(matches!(
        registry.resolve(&shop.join("link/.."), None),
        Err(ResolveError::Escapes)
    ));
}

#[test]
fn registering_again_after_git_init_updates_the_project() {
    let base = scratch("late-git");
    let registry = Registry::open(&base.join("state")).unwrap();
    let shop = dir(base.join("shop"));
    let before = registry.register(&shop, "main").unwrap();
    git(&shop, &["init", "-q"]);
    let after = registry.register(&shop, "main").unwrap();
    assert_eq!(before.id, after.id);
    assert_ne!(before.project_id, after.project_id);
}

#[cfg(unix)]
#[test]
fn database_is_private_in_an_existing_open_directory() {
    use std::os::unix::fs::PermissionsExt;
    let state = scratch("private-db");
    fs::set_permissions(&state, fs::Permissions::from_mode(0o755)).unwrap();
    let _registry = Registry::open(&state).unwrap();
    for name in ["synapse.db", "synapse.db-wal"] {
        let mode = fs::metadata(state.join(name)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{name}");
    }
}
