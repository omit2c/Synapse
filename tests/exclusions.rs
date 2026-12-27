use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use rusqlite::Connection;
use synapse::index::{reconcile, Analyzer, Mode};
use synapse::registry::{Checkout, Registry};

static NEXT: AtomicU32 = AtomicU32::new(0);

fn scratch(name: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("exclusions-{name}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

fn pass(registry: &Registry, checkout: &Checkout) {
    let none: Vec<Box<dyn Analyzer>> = Vec::new();
    reconcile(registry, checkout, &none, Mode::Full).unwrap();
}

/// Paths that have a `file` row for this checkout, read from the state database.
fn indexed(state: &Path, checkout: &Checkout) -> Vec<String> {
    let conn = Connection::open(state.join("synapse.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT path FROM file WHERE checkout_id = ?1 ORDER BY path")
        .unwrap();
    stmt.query_map([&checkout.id], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// Scans `root` as a registered checkout and returns the indexed paths.
fn scan(name: &str, files: &[(&str, &str)]) -> Vec<String> {
    let base = scratch(name);
    let state = base.join("state");
    let root = base.join("shop");
    for (path, text) in files {
        write(&root.join(path), text);
    }
    let registry = Registry::open(&state).unwrap();
    let checkout = registry.register(&root, "main").unwrap();
    pass(&registry, &checkout);
    indexed(&state, &checkout)
}

fn tree(dir: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut out = Vec::new();
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            out.push((path.clone(), None));
            out.extend(tree(&path));
        } else {
            out.push((path.clone(), Some(fs::read(&path).unwrap())));
        }
    }
    out
}

#[test]
fn always_excluded_names_are_never_indexed() {
    let key_header = ["-----BEGIN ", "OPENSSH ", "PRIVATE KEY-----"].concat();
    let key_footer = ["-----END ", "OPENSSH ", "PRIVATE KEY-----"].concat();
    let key = format!("{key_header}\nAAAA\n{key_footer}\n");
    let excluded = [
        ".git/config",
        "sub/.git/config",
        ".hg/store",
        ".svn/entries",
        "node_modules/pkg/index.js",
        "bower_components/x/y.js",
        "__pycache__/m.pyc",
        ".gradle/cache.bin",
        "Pods/Lib/a.swift",
        "pods/Lib/b.swift",
        "DerivedData/build.log",
        "cache/CACHEDIR.TAG",
        "cache/data.txt",
        "venv/pyvenv.cfg",
        "venv/lib/site.py",
        ".ssh/config",
        ".aws/credentials",
        ".gnupg/pubring.kbx",
        ".docker/config.json",
        ".kube/config",
        ".env",
        ".env.local",
        ".ENV.PRODUCTION",
        "cert.pem",
        "tls.key",
        "keys/client.p12",
        "keys/client.PFX",
        "keys/app.jks",
        "keys/app.keystore",
        "keys/vault.kdbx",
        "id_rsa",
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
        "secrets.yml",
        "config/secrets.toml",
        "service-account-prod.json",
    ];
    let kept = [
        ".env.example",
        ".env.sample",
        ".env.template",
        "README.md",
        "src/app.ts",
        ".synapseignore",
        "docs/secrets.md",
    ];
    let mut files: Vec<(&str, &str)> = excluded.iter().map(|p| (*p, "secret\n")).collect();
    files.push(("keys/private.txt", key.as_str()));
    files.extend(kept.iter().map(|p| (*p, "ok\n")));
    files.push((".synapseignore", "!.env\n!node_modules/\n"));
    let mut expected: Vec<&str> = kept.to_vec();
    expected.sort();
    assert_eq!(scan("classes", &files), expected);
}

#[test]
fn nested_gitignore_and_negation_apply_without_git() {
    let found = scan(
        "gitignore",
        &[
            (".gitignore", "*.log\n!keep.log\n"),
            ("sub/.gitignore", "secret.txt\n"),
            ("a.log", "x\n"),
            ("keep.log", "x\n"),
            ("sub/secret.txt", "x\n"),
            ("sub/keep.txt", "x\n"),
            ("sub/other.log", "x\n"),
        ],
    );
    assert_eq!(
        found,
        [".gitignore", "keep.log", "sub/.gitignore", "sub/keep.txt"]
    );
}

#[test]
fn worktree_ignored_by_its_parent_still_indexes() {
    let base = scratch("parent-ignore");
    write(&base.join(".gitignore"), "shop/\n");
    write(&base.join("shop/main.txt"), "x\n");
    let state = base.join("state");
    let registry = Registry::open(&state).unwrap();
    let checkout = registry.register(&base.join("shop"), "main").unwrap();
    pass(&registry, &checkout);
    assert_eq!(indexed(&state, &checkout), ["main.txt"]);
}

#[test]
fn nested_registered_root_and_linked_worktree_are_skipped() {
    let base = scratch("nested-worktree");
    let outer = base.join("outer");
    write(&outer.join("README.md"), "outer\n");
    git(&outer, &["init", "-q"]);
    git(&outer, &["add", "README.md"]);
    git(&outer, &["commit", "-q", "-m", "init"]);
    let linked = outer.join("linked");
    git(&outer, &["worktree", "add", "-q", linked.to_str().unwrap()]);
    write(&outer.join("inner/inner.txt"), "inner\n");
    let state = base.join("state");
    let registry = Registry::open(&state).unwrap();
    let outer_checkout = registry.register(&outer, "main").unwrap();
    let inner_checkout = registry.register(&outer.join("inner"), "main").unwrap();
    pass(&registry, &outer_checkout);
    pass(&registry, &inner_checkout);
    assert_eq!(indexed(&state, &outer_checkout), ["README.md"]);
    assert_eq!(indexed(&state, &inner_checkout), ["inner.txt"]);
}

#[cfg(unix)]
#[test]
fn links_that_escape_or_loop_are_not_followed() {
    use std::os::unix::fs::symlink;
    let base = scratch("links");
    let root = base.join("shop");
    write(&root.join("real.txt"), "real\n");
    let outside = base.join("outside");
    write(&outside.join("secret.txt"), "outside\n");
    symlink(outside.join("secret.txt"), root.join("file-link.txt")).unwrap();
    symlink(&outside, root.join("dir-link")).unwrap();
    symlink(&root, root.join("loop")).unwrap();
    let state = base.join("state");
    let registry = Registry::open(&state).unwrap();
    let checkout = registry.register(&root, "main").unwrap();
    pass(&registry, &checkout);
    assert_eq!(indexed(&state, &checkout), ["real.txt"]);
}

#[cfg(unix)]
#[test]
fn fifo_is_skipped_without_blocking() {
    let base = scratch("fifo");
    let root = base.join("shop");
    write(&root.join("a.txt"), "a\n");
    let status = Command::new("mkfifo")
        .arg(root.join("pipe"))
        .status()
        .unwrap();
    assert!(status.success());
    let state = base.join("state");
    let registry = Registry::open(&state).unwrap();
    let checkout = registry.register(&root, "main").unwrap();
    pass(&registry, &checkout);
    assert_eq!(indexed(&state, &checkout), ["a.txt"]);
}

#[test]
fn binary_oversize_and_private_key_content_are_handled() {
    let base = scratch("content");
    let root = base.join("shop");
    write(&root.join("image.dat"), "head\0tail\n");
    write(&root.join("notes.txt"), "plain\n");
    let key_header = ["-----BEGIN ", "RSA ", "PRIVATE KEY-----"].concat();
    write(&root.join("pasted.txt"), &format!("{key_header}\nAAAA\n"));
    let big = vec![b'a'; 2 * 1024 * 1024 + 1];
    fs::write(root.join("huge.txt"), &big).unwrap();
    let mut photo = big;
    photo[10] = 0;
    fs::write(root.join("photo.png"), photo).unwrap();
    let state = base.join("state");
    let registry = Registry::open(&state).unwrap();
    let checkout = registry.register(&root, "main").unwrap();
    pass(&registry, &checkout);
    assert_eq!(indexed(&state, &checkout), ["huge.txt", "notes.txt"]);
    let status = registry.index_status(&checkout.id).unwrap().unwrap();
    assert_eq!(status.errors.len(), 1);
    assert_eq!(status.errors[0].path, "huge.txt");
    assert_eq!(status.failed, 1);
}

#[test]
fn file_that_becomes_ignored_loses_its_row() {
    let base = scratch("ignored-later");
    let root = base.join("shop");
    write(&root.join("a.txt"), "a\n");
    write(&root.join("b.txt"), "b\n");
    let state = base.join("state");
    let registry = Registry::open(&state).unwrap();
    let checkout = registry.register(&root, "main").unwrap();
    pass(&registry, &checkout);
    assert_eq!(indexed(&state, &checkout), ["a.txt", "b.txt"]);
    write(&root.join(".synapseignore"), "a.txt\n");
    pass(&registry, &checkout);
    assert_eq!(indexed(&state, &checkout), [".synapseignore", "b.txt"]);
}

#[test]
fn scanning_never_changes_the_tree() {
    let base = scratch("unchanged");
    let root = base.join("shop");
    write(&root.join("src/app.ts"), "export const x = 1;\n");
    write(&root.join(".env"), "TOKEN=fictional\n");
    write(&root.join("node_modules/a/index.js"), "x\n");
    let before = tree(&root);
    let state = base.join("state");
    let registry = Registry::open(&state).unwrap();
    let checkout = registry.register(&root, "main").unwrap();
    pass(&registry, &checkout);
    assert_eq!(tree(&root), before);
}
