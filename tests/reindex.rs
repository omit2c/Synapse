use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rusqlite::Connection;
use serde_json::{json, Value};
use std::sync::Mutex;
use synapse::graph::{Analysis, Edge, Fact, LocateError};
use synapse::index::{reconcile, Analyzer, Mode};
use synapse::knowledge;
use synapse::query::Handles;
use synapse::registry::{Checkout, Registry};
use synapse::{locate, Evidence, Scope};

static NEXT: AtomicU32 = AtomicU32::new(0);

fn scratch(name: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("reindex-{name}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// Toy analyzer: `def NAME` defines NAME, `call NAME` calls it, `twice NAME` calls it twice on one
/// line, `boom` returns Err, `panic` panics. The stamp `panic` panics outside the analysis.
struct Toy {
    calls: Arc<AtomicUsize>,
    stamp: String,
}

impl Analyzer for Toy {
    fn stamp(&self) -> String {
        assert_ne!(self.stamp, "panic");
        self.stamp.clone()
    }

    fn accepts(&self, path: &str) -> bool {
        path.ends_with(".toy")
    }

    fn analyze(&self, path: &str, source: &[u8]) -> Result<Analysis, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut out = Analysis::default();
        for (index, line) in String::from_utf8_lossy(source).lines().enumerate() {
            let line_no = index as u32 + 1;
            let line = line.trim();
            if let Some(name) = line.strip_prefix("def ") {
                out.facts.push(Fact {
                    key: name.into(),
                    kind: "def".into(),
                    name: name.into(),
                    start_line: line_no,
                    end_line: line_no,
                });
            } else if let Some(name) = line.strip_prefix("call ") {
                out.edges.push(Edge {
                    source_key: path.into(),
                    kind: "call".into(),
                    target_key: name.into(),
                    start_line: line_no,
                    end_line: line_no,
                });
            } else if let Some(name) = line.strip_prefix("twice ") {
                let edge = Edge {
                    source_key: path.into(),
                    kind: "call".into(),
                    target_key: name.into(),
                    start_line: line_no,
                    end_line: line_no,
                };
                out.edges.extend([edge.clone(), edge]);
            } else if let Some(module) = line.strip_prefix("forward ") {
                out.edges.push(Edge {
                    source_key: path.trim_end_matches(".toy").into(),
                    kind: "forwards".into(),
                    target_key: module.into(),
                    start_line: line_no,
                    end_line: line_no,
                });
            } else if line == "boom" {
                return Err("toy analyzer rejected the file".into());
            } else if line == "panic" {
                panic!("toy analyzer panicked");
            }
        }
        Ok(out)
    }
}

fn toy(calls: &Arc<AtomicUsize>, stamp: &str) -> Vec<Box<dyn Analyzer>> {
    vec![Box::new(Toy {
        calls: calls.clone(),
        stamp: stamp.into(),
    })]
}

fn full(registry: &Registry, checkout: &Checkout, analyzers: &[Box<dyn Analyzer>]) {
    reconcile(registry, checkout, analyzers, Mode::Full).unwrap();
}

fn quick(registry: &Registry, checkout: &Checkout, analyzers: &[Box<dyn Analyzer>]) {
    reconcile(registry, checkout, analyzers, Mode::Quick).unwrap();
}

fn names(registry: &Registry, checkout: &Checkout, name: &str) -> Vec<(String, u32, bool)> {
    registry
        .locate(&checkout.id, None, name)
        .unwrap()
        .into_iter()
        .map(|found| (found.path, found.start_line, found.stale))
        .collect()
}

fn setup(name: &str) -> (PathBuf, Registry, Checkout) {
    let base = scratch(name);
    let registry = Registry::open(&base.join("state")).unwrap();
    let root = base.join("shop");
    fs::create_dir_all(&root).unwrap();
    let checkout = registry.register(&root, "main").unwrap();
    (base, registry, checkout)
}

#[test]
fn unchanged_pass_does_no_analysis() {
    let (base, registry, checkout) = setup("unchanged");
    write(&base.join("shop/form.toy"), "def submit\ncall client\n");
    let calls = Arc::new(AtomicUsize::new(0));
    let analyzers = toy(&calls, "toy-1");
    full(&registry, &checkout, &analyzers);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // Unchanged files cost no write: this trigger would fail the pass.
    let injector = Connection::open(base.join("state/synapse.db")).unwrap();
    injector.busy_timeout(Duration::from_secs(5)).unwrap();
    injector
        .execute_batch(
            "CREATE TRIGGER no_progress_writes BEFORE UPDATE OF indexed_at, digest ON file \
             BEGIN SELECT RAISE(ABORT, 'unexpected write'); END;",
        )
        .unwrap();
    full(&registry, &checkout, &analyzers);
    quick(&registry, &checkout, &analyzers);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let status = registry.index_status(&checkout.id).unwrap().unwrap();
    assert_eq!((status.state.as_str(), status.done), ("ready", 1));
}

#[test]
fn edit_delete_and_rename_follow_the_disk() {
    let (base, registry, checkout) = setup("edit");
    let root = base.join("shop");
    let calls = Arc::new(AtomicUsize::new(0));
    let analyzers = toy(&calls, "toy-1");
    write(&root.join("a.toy"), "def first\n");
    full(&registry, &checkout, &analyzers);
    assert_eq!(names(&registry, &checkout, "first").len(), 1);

    write(&root.join("a.toy"), "def second\n");
    full(&registry, &checkout, &analyzers);
    assert!(names(&registry, &checkout, "first").is_empty());
    assert_eq!(names(&registry, &checkout, "second")[0].0, "a.toy");

    fs::rename(root.join("a.toy"), root.join("b.toy")).unwrap();
    full(&registry, &checkout, &analyzers);
    assert_eq!(names(&registry, &checkout, "second")[0].0, "b.toy");

    fs::remove_file(root.join("b.toy")).unwrap();
    full(&registry, &checkout, &analyzers);
    assert!(names(&registry, &checkout, "second").is_empty());
    assert!(registry
        .search(&checkout.id, "second", 10)
        .unwrap()
        .is_empty());
}

#[test]
fn two_worktrees_share_analysis_but_not_rows() {
    let base = scratch("worktrees");
    let registry = Registry::open(&base.join("state")).unwrap();
    let (a_root, b_root) = (base.join("a"), base.join("b"));
    write(&a_root.join("x.toy"), "def shared\n");
    write(&b_root.join("x.toy"), "def shared\n");
    let a = registry.register(&a_root, "main").unwrap();
    let b = registry.register(&b_root, "main").unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let analyzers = toy(&calls, "toy-1");
    full(&registry, &a, &analyzers);
    full(&registry, &b, &analyzers);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "identical content is analyzed once"
    );

    write(&b_root.join("x.toy"), "def changed\n");
    full(&registry, &b, &analyzers);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(names(&registry, &a, "shared").len(), 1);
    assert!(names(&registry, &a, "changed").is_empty());
    assert!(names(&registry, &b, "shared").is_empty());
    assert_eq!(names(&registry, &b, "changed").len(), 1);
    assert_ne!(
        registry.snapshot(&a.id).unwrap(),
        registry.snapshot(&b.id).unwrap()
    );
}

#[test]
fn new_stamp_reanalyzes() {
    let (base, registry, checkout) = setup("stamp");
    write(&base.join("shop/a.toy"), "def one\n");
    let calls = Arc::new(AtomicUsize::new(0));
    full(&registry, &checkout, &toy(&calls, "toy-1"));
    full(&registry, &checkout, &toy(&calls, "toy-2"));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(names(&registry, &checkout, "one").len(), 1);
}

#[test]
fn rejected_and_panicking_analysis_keep_old_facts_as_stale_and_recover() {
    let (base, registry, checkout) = setup("failures");
    let path = base.join("shop/a.toy");
    let calls = Arc::new(AtomicUsize::new(0));
    let analyzers = toy(&calls, "toy-1");
    write(&path, "def good\n");
    full(&registry, &checkout, &analyzers);

    for bad in ["def good\nboom\n", "def good\npanic\n"] {
        write(&path, bad);
        full(&registry, &checkout, &analyzers);
        assert_eq!(
            names(&registry, &checkout, "good"),
            [("a.toy".into(), 1, true)]
        );
        let status = registry.index_status(&checkout.id).unwrap().unwrap();
        assert_eq!(status.failed, 1);
        assert_eq!(status.stale, 1);
        assert_eq!(status.errors[0].path, "a.toy");
    }

    write(&path, "def good\ndef again\n");
    full(&registry, &checkout, &analyzers);
    assert_eq!(
        names(&registry, &checkout, "good"),
        [("a.toy".into(), 1, false)]
    );
    assert_eq!(
        names(&registry, &checkout, "again"),
        [("a.toy".into(), 2, false)]
    );
    let status = registry.index_status(&checkout.id).unwrap().unwrap();
    assert_eq!((status.failed, status.stale), (0, 0));
}

#[test]
fn failed_write_leaves_no_partial_rows_and_recovers_without_duplicates() {
    let (base, registry, checkout) = setup("write");
    let path = base.join("shop/a.toy");
    let calls = Arc::new(AtomicUsize::new(0));
    let analyzers = toy(&calls, "toy-1");
    write(&path, "def old\ncall helper\n");
    full(&registry, &checkout, &analyzers);

    let injector = Connection::open(base.join("state/synapse.db")).unwrap();
    injector.busy_timeout(Duration::from_secs(5)).unwrap();
    injector
        .execute_batch(
            "CREATE TRIGGER fail_edges BEFORE INSERT ON edge \
             BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;",
        )
        .unwrap();
    write(&path, "def new\ncall helper\n");
    full(&registry, &checkout, &analyzers);
    let status = registry.index_status(&checkout.id).unwrap().unwrap();
    assert_eq!(status.state, "failed");
    assert!(status.error.unwrap().contains("injected"));
    assert_eq!(
        names(&registry, &checkout, "old"),
        [("a.toy".into(), 1, true)]
    );
    assert!(names(&registry, &checkout, "new").is_empty());
    assert_eq!(registry.edges_from(&checkout.id, "a.toy").unwrap().len(), 1);

    injector.execute_batch("DROP TRIGGER fail_edges").unwrap();
    drop(injector);
    full(&registry, &checkout, &analyzers);
    assert_eq!(
        names(&registry, &checkout, "new"),
        [("a.toy".into(), 1, false)]
    );
    assert!(names(&registry, &checkout, "old").is_empty());
    let links = registry.edges_from(&checkout.id, "a.toy").unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(
        registry.index_status(&checkout.id).unwrap().unwrap().state,
        "ready"
    );
}

#[test]
fn missing_root_and_unreadable_directory_delete_nothing() {
    let (base, registry, checkout) = setup("missing");
    let root = base.join("shop");
    let calls = Arc::new(AtomicUsize::new(0));
    let analyzers = toy(&calls, "toy-1");
    write(&root.join("a.toy"), "def kept\n");
    write(&root.join("sub/b.toy"), "def also\n");
    full(&registry, &checkout, &analyzers);

    let moved = base.join("moved");
    fs::rename(&root, &moved).unwrap();
    full(&registry, &checkout, &analyzers);
    let status = registry.index_status(&checkout.id).unwrap().unwrap();
    assert_eq!(status.state, "failed");
    assert_eq!(status.files, 2);
    assert!(!names(&registry, &checkout, "kept")[0].2);
    fs::rename(&moved, &root).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let sub = root.join("sub");
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o000)).unwrap();
        full(&registry, &checkout, &analyzers);
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).unwrap();
        let status = registry.index_status(&checkout.id).unwrap().unwrap();
        assert_eq!(status.state, "failed");
        assert_eq!(names(&registry, &checkout, "also").len(), 1);
    }
    full(&registry, &checkout, &analyzers);
    assert_eq!(
        registry.index_status(&checkout.id).unwrap().unwrap().state,
        "ready"
    );
}

#[cfg(unix)]
#[test]
fn unreadable_directory_does_not_keep_deleted_files_elsewhere() {
    use std::os::unix::fs::PermissionsExt;
    let (base, registry, checkout) = setup("partial");
    let root = base.join("shop");
    let analyzers = toy(&Arc::new(AtomicUsize::new(0)), "toy-1");
    write(&root.join("gone.toy"), "def gone\n");
    write(&root.join("sub/kept.toy"), "def kept\n");
    write(&root.join("sub-2/gone.toy"), "def neighbor\n");
    full(&registry, &checkout, &analyzers);

    fs::remove_file(root.join("gone.toy")).unwrap();
    fs::remove_file(root.join("sub-2/gone.toy")).unwrap();
    let sub = root.join("sub");
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o000)).unwrap();
    full(&registry, &checkout, &analyzers);
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(names(&registry, &checkout, "gone").is_empty());
    assert!(names(&registry, &checkout, "neighbor").is_empty());
    assert_eq!(names(&registry, &checkout, "kept").len(), 1);
}

#[test]
fn repeated_edge_on_one_line_is_stored_once() {
    let (base, registry, checkout) = setup("repeat");
    write(&base.join("shop/a.toy"), "twice helper\n");
    full(
        &registry,
        &checkout,
        &toy(&Arc::new(AtomicUsize::new(0)), "toy-1"),
    );
    let status = registry.index_status(&checkout.id).unwrap().unwrap();
    assert_eq!((status.state.as_str(), status.failed), ("ready", 0));
    assert_eq!(registry.edges_from(&checkout.id, "a.toy").unwrap().len(), 1);
}

#[test]
fn panic_during_a_pass_does_not_disable_the_registry() {
    let (base, registry, checkout) = setup("poison");
    write(&base.join("shop/a.toy"), "def kept\n");
    let calls = Arc::new(AtomicUsize::new(0));
    let broken = toy(&calls, "panic");
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        reconcile(&registry, &checkout, &broken, Mode::Full)
    }));
    assert!(outcome.is_err());
    full(&registry, &checkout, &toy(&calls, "toy-1"));
    assert_eq!(names(&registry, &checkout, "kept").len(), 1);
}

#[test]
fn quick_mode_catches_a_missed_event_and_same_size_edits_in_one_tick() {
    let (base, registry, checkout) = setup("quick");
    let path = base.join("shop/a.toy");
    let calls = Arc::new(AtomicUsize::new(0));
    let analyzers = toy(&calls, "toy-1");
    write(&path, "def aaa\n");
    full(&registry, &checkout, &analyzers);
    // Same size, written within the same second: no event is needed to see it.
    write(&path, "def bbb\n");
    quick(&registry, &checkout, &analyzers);
    assert_eq!(names(&registry, &checkout, "bbb").len(), 1);
    assert!(names(&registry, &checkout, "aaa").is_empty());
    // A longer edit with no event at all.
    write(&path, "def bbb\ndef ccc\n");
    quick(&registry, &checkout, &analyzers);
    assert_eq!(names(&registry, &checkout, "ccc").len(), 1);
}

#[test]
fn edge_follows_a_removed_definition_and_returns() {
    let (base, registry, checkout) = setup("edges");
    let root = base.join("shop");
    let calls = Arc::new(AtomicUsize::new(0));
    let analyzers = toy(&calls, "toy-1");
    write(&root.join("a.toy"), "call helper\n");
    write(&root.join("b.toy"), "def helper\n");
    full(&registry, &checkout, &analyzers);
    let links = registry.edges_from(&checkout.id, "a.toy").unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].targets, ["helper"]);
    assert_eq!(links[0].edge.target_key, "helper");

    write(&root.join("b.toy"), "def other\n");
    full(&registry, &checkout, &analyzers);
    assert!(registry.edges_from(&checkout.id, "a.toy").unwrap()[0]
        .targets
        .is_empty());
    assert!(registry
        .edges_to(&checkout.id, "helper")
        .unwrap()
        .iter()
        .all(|l| l.targets.is_empty()));

    write(&root.join("b.toy"), "def helper\n");
    full(&registry, &checkout, &analyzers);
    assert_eq!(
        registry.edges_from(&checkout.id, "a.toy").unwrap()[0].targets,
        ["helper"]
    );
    let back = registry.edges_to(&checkout.id, "helper").unwrap();
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].path, "a.toy");
}

#[test]
fn search_follows_facts_and_hostile_text_is_inert() {
    let (base, registry, checkout) = setup("search");
    let path = base.join("shop/a.toy");
    let calls = Arc::new(AtomicUsize::new(0));
    let analyzers = toy(&calls, "toy-1");
    write(&path, "def checkoutFlow\n");
    full(&registry, &checkout, &analyzers);
    let hits = registry.search(&checkout.id, "checkoutFlow", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].name, "checkoutFlow");
    assert_eq!(registry.search(&checkout.id, "Flow", 10).unwrap().len(), 1);

    write(&path, "def other\n");
    full(&registry, &checkout, &analyzers);
    assert!(registry
        .search(&checkout.id, "checkoutFlow", 10)
        .unwrap()
        .is_empty());
    assert_eq!(registry.search(&checkout.id, "other", 10).unwrap().len(), 1);

    for text in [
        "\"",
        "\" OR 1=1 --",
        "NEAR(",
        "*",
        "a\"b",
        "other\" OR \"x",
        "",
    ] {
        assert!(registry.search(&checkout.id, text, 10).is_ok(), "{text:?}");
    }
}

#[test]
fn notes_survive_edits_deletion_and_rebuild_and_only_citing_notes_go_stale() {
    let (base, registry, checkout) = setup("notes");
    let root = base.join("shop");
    let handles = Mutex::new(Handles::new(Duration::from_secs(3600), 100));
    let calls = Arc::new(AtomicUsize::new(0));
    let analyzers = toy(&calls, "toy-1");
    write(&root.join("a.toy"), "def submit\n");
    write(&root.join("b.toy"), "def other\n");
    full(&registry, &checkout, &analyzers);
    let citing_a = note(
        &registry,
        &handles,
        &checkout,
        json!({"path": root, "kind": "note", "body": "a is fine because of the form",
               "about": ["submit"], "by": "tester"}),
    );
    let citing_b = note(
        &registry,
        &handles,
        &checkout,
        json!({"path": root, "kind": "note", "body": "b reads well",
               "about": ["other"], "by": "tester"}),
    );

    write(&root.join("a.toy"), "def submit\ndef extra\n");
    full(&registry, &checkout, &analyzers);
    let notes = knowledge::on(&registry, &checkout.id, "submit").unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].id, citing_a);
    assert!(notes[0].stale);
    let other = knowledge::on(&registry, &checkout.id, "other").unwrap();
    assert_eq!(
        (other[0].id.as_str(), other[0].stale),
        (citing_b.as_str(), false)
    );

    fs::remove_file(root.join("a.toy")).unwrap();
    full(&registry, &checkout, &analyzers);
    assert!(knowledge::on(&registry, &checkout.id, "submit")
        .unwrap()
        .iter()
        .any(|n| n.id == citing_a && n.stale));

    registry.request_rebuild(&checkout.id).unwrap();
    assert!(registry.index_status(&checkout.id).unwrap().is_none());
    full(&registry, &checkout, &analyzers);
    let after = knowledge::on(&registry, &checkout.id, "submit").unwrap();
    assert!(after.iter().any(|n| n.id == citing_a && n.stale));
    let after = knowledge::on(&registry, &checkout.id, "other").unwrap();
    assert!(after.iter().any(|n| n.body == "b reads well" && !n.stale));
}

/// Saves a record through the same parse and save the service uses, and returns its id.
fn note(
    registry: &Registry,
    handles: &Mutex<Handles>,
    checkout: &Checkout,
    request: Value,
) -> String {
    let save = knowledge::Save::parse(request.to_string().as_bytes()).unwrap();
    let reply = knowledge::save(registry, handles, "tester", checkout, &save);
    assert_eq!(reply.status, 200, "{}", reply.body);
    let answer: Value = serde_json::from_str(&reply.body).unwrap();
    answer["id"].as_str().unwrap().to_string()
}

#[test]
fn snapshot_follows_content_and_returns_when_content_returns() {
    let (base, registry, checkout) = setup("snapshot");
    let path = base.join("shop/a.toy");
    let calls = Arc::new(AtomicUsize::new(0));
    let analyzers = toy(&calls, "toy-1");
    write(&path, "def one\n");
    full(&registry, &checkout, &analyzers);
    let first = registry.snapshot(&checkout.id).unwrap();
    assert_eq!(first.len(), 64);
    assert_eq!(first, registry.snapshot(&checkout.id).unwrap());
    write(&path, "def two\n");
    full(&registry, &checkout, &analyzers);
    let second = registry.snapshot(&checkout.id).unwrap();
    assert_ne!(first, second);
    write(&path, "def one\n");
    full(&registry, &checkout, &analyzers);
    assert_eq!(first, registry.snapshot(&checkout.id).unwrap());
}

#[test]
fn locate_agrees_with_the_library_lookup() {
    let base = scratch("locate");
    let registry = Registry::open(&base.join("state")).unwrap();
    let analyzers = toy(&Arc::new(AtomicUsize::new(0)), "toy-1");
    // Written by hand, so the library lookup is an independent reference.
    let files = [
        ("main", "b.toy", "def submit\n", vec![("submit", 1)]),
        (
            "main",
            "a.toy",
            "def other\ndef submit\n\ndef submit\n",
            vec![("other", 1), ("submit", 2), ("submit", 4)],
        ),
        ("fix", "a.toy", "def submit\n", vec![("submit", 1)]),
    ];
    for (tree, path, text, _) in &files {
        write(&base.join(tree).join(path), text);
    }
    let mut rows = Vec::new();
    let mut scopes = Vec::new();
    for tree in ["main", "fix"] {
        let checkout = registry.register(&base.join(tree), "main").unwrap();
        full(&registry, &checkout, &analyzers);
        let current = registry.snapshot(&checkout.id).unwrap();
        for (_, path, _, symbols) in files.iter().filter(|file| file.0 == tree) {
            rows.extend(symbols.iter().map(|(symbol, line)| Evidence {
                checkout: checkout.id.clone(),
                snapshot: current.clone(),
                symbol: symbol.to_string(),
                file: path.to_string(),
                line: *line,
            }));
        }
        scopes.push(Scope {
            checkout: checkout.id,
            current,
        });
    }
    for scope in &scopes {
        for symbol in ["submit", "other", "unknown"] {
            let expected: Vec<(String, u32)> = locate(scope, Some(&scope.current), symbol, &rows)
                .unwrap()
                .into_iter()
                .map(|hit| (hit.file.clone(), hit.line))
                .collect();
            let found: Vec<(String, u32)> = registry
                .locate(&scope.checkout, Some(&scope.current), symbol)
                .unwrap()
                .into_iter()
                .map(|hit| (hit.path, hit.start_line))
                .collect();
            assert_eq!(found, expected, "{symbol}");
        }
        assert!(matches!(
            registry.locate(&scope.checkout, Some("old"), "submit"),
            Err(LocateError::Stale)
        ));
    }
}

#[test]
fn version_one_database_migrates_and_keeps_registrations() {
    let base = scratch("migrate");
    let state = base.join("state");
    fs::create_dir_all(&state).unwrap();
    let root = base.join("shop");
    fs::create_dir_all(&root).unwrap();
    let root = fs::canonicalize(root).unwrap(); // as `register` stores it
    {
        let conn = Connection::open(state.join("synapse.db")).unwrap();
        conn.execute_batch(include_str!("../migrations/001_registry.sql"))
            .unwrap();
        conn.execute_batch(&format!(
            "INSERT INTO workspace (name) VALUES ('main');
             INSERT INTO project (identity) VALUES ('{}');
             INSERT INTO checkout (id, project_id, root) VALUES ('fixed', 1, '{}');
             INSERT INTO registration (workspace_id, checkout_id) VALUES (1, 'fixed');
             PRAGMA user_version = 1;",
            base.join("identity").display(),
            root.display()
        ))
        .unwrap();
    }
    let registry = Registry::open(&state).unwrap();
    let rows = registry.list().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "fixed");
    write(&root.join("a.toy"), "def migrated\n");
    let checkout = rows[0].clone();
    full(
        &registry,
        &checkout,
        &toy(&Arc::new(AtomicUsize::new(0)), "toy-1"),
    );
    assert_eq!(names(&registry, &checkout, "migrated").len(), 1);
}

#[test]
fn names_resolve_through_forwarding_modules_both_ways() {
    let (base, registry, checkout) = setup("forwards");
    let root = base.join("shop");
    let analyzers = toy(&Arc::new(AtomicUsize::new(0)), "toy-1");
    write(&root.join("form.toy"), "call index#submit\n");
    // A cycle, a chain and a module that defines the name itself.
    write(&root.join("index.toy"), "forward api\nforward index\n");
    write(&root.join("api.toy"), "forward orders\nforward index\n");
    write(&root.join("orders.toy"), "def orders#submit\n");
    write(
        &root.join("other.toy"),
        "forward orders\ndef other#submit\n",
    );
    write(&root.join("else.toy"), "call other#submit\n");
    full(&registry, &checkout, &analyzers);
    let from = |key: &str| registry.edges_from(&checkout.id, key).unwrap();
    assert_eq!(from("form.toy")[0].targets, ["orders#submit"]);
    assert_eq!(from("else.toy")[0].targets, ["other#submit"]);
    let callers = |key: &str| -> Vec<String> {
        registry
            .edges_to(&checkout.id, key)
            .unwrap()
            .into_iter()
            .map(|link| link.path)
            .collect()
    };
    assert_eq!(callers("orders#submit"), ["form.toy"]);
    assert_eq!(callers("other#submit"), ["else.toy"]);

    // Two forwarded definitions are ambiguous, and neither is chosen.
    write(&root.join("copy.toy"), "def copy#submit\n");
    write(&root.join("index.toy"), "forward api\nforward copy\n");
    full(&registry, &checkout, &analyzers);
    assert_eq!(
        from("form.toy")[0].targets,
        ["copy#submit", "orders#submit"]
    );
}

/// Prefixes every definition with the content of `toy.conf`.
struct Configured(String);

impl Analyzer for Configured {
    fn stamp(&self) -> String {
        format!("configured/{}", self.0)
    }

    fn accepts(&self, path: &str) -> bool {
        path.ends_with(".toy")
    }

    fn analyze(&self, _path: &str, source: &[u8]) -> Result<Analysis, String> {
        let name = format!("{}{}", self.0, String::from_utf8_lossy(source).trim());
        Ok(Analysis {
            facts: vec![Fact {
                key: name.clone(),
                kind: "def".into(),
                name,
                start_line: 1,
                end_line: 1,
            }],
            ..Analysis::default()
        })
    }

    fn configures(&self, path: &str) -> bool {
        path == "toy.conf"
    }

    fn configure(&self, files: &[(String, Vec<u8>)], _paths: &[&str]) -> Option<Box<dyn Analyzer>> {
        let (_, source) = files.first()?;
        let prefix = String::from_utf8_lossy(source).trim().to_string();
        Some(Box::new(Configured(prefix)))
    }
}

#[test]
fn changed_configuration_reanalyzes_the_files_it_governs() {
    let (base, registry, checkout) = setup("configured");
    let root = base.join("shop");
    let analyzers: Vec<Box<dyn Analyzer>> = vec![Box::new(Configured(String::new()))];
    write(&root.join("a.toy"), "submit\n");
    full(&registry, &checkout, &analyzers);
    assert_eq!(names(&registry, &checkout, "submit").len(), 1);
    write(&root.join("toy.conf"), "shop-\n");
    quick(&registry, &checkout, &analyzers);
    assert!(names(&registry, &checkout, "submit").is_empty());
    assert_eq!(names(&registry, &checkout, "shop-submit").len(), 1);
    fs::remove_file(root.join("toy.conf")).unwrap();
    quick(&registry, &checkout, &analyzers);
    assert_eq!(names(&registry, &checkout, "submit").len(), 1);
}
