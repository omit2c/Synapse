//! Records through `.synapse/knowledge/`: export, review, import and keep, over HTTP and the
//! command line. Each test runs on a scratch state directory and copies of `fixtures/shop`, and
//! never on the default state directory.

// Not every helper is used by every test.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_synapse");
static NEXT: AtomicU32 = AtomicU32::new(0);

fn scratch(name: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("exchange-{name}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A copy of the shop fixture under `base/name`, without its expectations file.
fn copy_shop(base: &Path, name: &str) -> PathBuf {
    let root = base.join(name);
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/shop");
    copy_dir(&source, &root);
    fs::remove_file(root.join("expected.json")).unwrap();
    root
}

fn cli(state: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .arg("--state-dir")
        .arg(state)
        .args(args)
        .output()
        .unwrap()
}

fn cli_ok(state: &Path, args: &[&str]) -> String {
    let output = cli(state, args);
    assert!(
        output.status.success(),
        "{args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out += &format!("%{byte:02X}"),
        }
    }
    out
}

fn target(route: &str, params: &[(&str, &str)]) -> String {
    let query: Vec<String> = params
        .iter()
        .map(|(name, value)| format!("{name}={}", encode(value)))
        .collect();
    format!("{route}?{}", query.join("&"))
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// A real repository with a fake identity, so a test can show what Git sees.
fn git_init(root: &Path) {
    git(root, &["init", "-q"]);
    git(root, &["config", "user.name", "Mia"]);
    git(root, &["config", "user.email", "mia@example.com"]);
}

/// A real `synapse serve` process on an ephemeral port, killed on drop if still running.
struct Service {
    child: Child,
    port: u16,
    state: PathBuf,
}

struct Reply {
    status: u16,
    body: String,
}

impl Service {
    fn start(state: &Path) -> Service {
        let child = Command::new(BIN)
            .arg("--state-dir")
            .arg(state)
            .args(["serve", "--port", "0"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let info = state.join("service.json");
        let deadline = Instant::now() + Duration::from_secs(20);
        let port = loop {
            let parsed = fs::read_to_string(&info)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .and_then(|value| value["port"].as_u64());
            if let Some(port) = parsed {
                break port as u16;
            }
            assert!(Instant::now() < deadline, "service did not start");
            sleep(Duration::from_millis(20));
        };
        Service {
            child,
            port,
            state: state.to_path_buf(),
        }
    }

    /// One request with the given headers and an optional JSON body.
    fn call(
        &self,
        method: &str,
        route: &str,
        body: Option<&Value>,
        headers: &[(&str, &str)],
    ) -> Reply {
        let payload = body.map(Value::to_string).unwrap_or_default();
        let mut request = format!(
            "{method} {route} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n",
            self.port
        );
        for (name, value) in headers {
            request += &format!("{name}: {value}\r\n");
        }
        if body.is_some() {
            request += &format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                payload.len()
            );
        }
        request += "\r\n";
        request += &payload;
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        std::io::Write::write_all(&mut stream, request.as_bytes()).unwrap();
        let mut raw = String::new();
        std::io::Read::read_to_string(&mut stream, &mut raw).unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap();
        Reply {
            status: head.split(' ').nth(1).unwrap().parse().unwrap(),
            body: body.to_string(),
        }
    }

    /// A request from this client: the credential, and the origin the service expects.
    fn ask(&self, method: &str, route: &str, body: Option<&Value>) -> Reply {
        let auth = format!(
            "Bearer {}",
            fs::read_to_string(self.state.join("credential")).unwrap()
        );
        let origin = format!("http://127.0.0.1:{}", self.port);
        self.call(
            method,
            route,
            body,
            &[("Authorization", &auth), ("Origin", &origin)],
        )
    }

    fn get(&self, route: &str, params: &[(&str, &str)]) -> Value {
        let reply = self.ask("GET", &target(route, params), None);
        assert_eq!(reply.status, 200, "{route}: {}", reply.body);
        serde_json::from_str(&reply.body).unwrap()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Registers `root` in the workspace `main` and waits until the index answers.
fn serve_shop(service: &Service, state: &Path, root: &Path) {
    let path = root.to_str().unwrap();
    cli_ok(state, &["init", path, "--workspace", "main"]);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let reply = service.ask(
            "GET",
            &target("/api/find", &[("q", "submitOrder"), ("path", path)]),
            None,
        );
        if reply.status == 200 && !reply.body.contains(r#""state":"#) {
            return;
        }
        assert!(Instant::now() < deadline, "the index did not become ready");
        sleep(Duration::from_millis(25));
    }
}

// ---------------------------------------------------------------------------------------------
// Helpers over the routes

const NOTE_KEY: &str = "ts:api/client#post";
const FEATURE_KEY: &str = "ts:orders/submitOrder#submitOrder";

fn listing(service: &Service, root: &Path) -> Value {
    service.get("/api/knowledge", &[("path", root.to_str().unwrap())])
}

fn rows(service: &Service, root: &Path) -> Vec<Value> {
    listing(service, root)["records"]
        .as_array()
        .unwrap()
        .clone()
}

fn incoming(service: &Service, root: &Path) -> Vec<Value> {
    listing(service, root)
        .get("incoming")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn find(rows: &[Value], id: &str) -> Value {
    rows.iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("no record {id} in {rows:?}"))
        .clone()
}

fn id_of(reply: &Reply) -> String {
    assert_eq!(reply.status, 200, "{}", reply.body);
    let answer: Value = serde_json::from_str(&reply.body).unwrap();
    answer["id"].as_str().unwrap().to_string()
}

fn save_note(service: &Service, root: &Path, text: &str) -> String {
    id_of(&service.ask(
        "POST",
        "/api/knowledge/save",
        Some(&json!({
            "path": root, "kind": "note", "body": text, "about": [NOTE_KEY], "by": "mia"
        })),
    ))
}

fn save_feature(service: &Service, root: &Path, title: &str) -> String {
    id_of(&service.ask(
        "POST",
        "/api/knowledge/save",
        Some(&json!({
            "path": root, "kind": "feature", "title": title, "body": "From the form to the order.",
            "about": [FEATURE_KEY], "by": "mia"
        })),
    ))
}

/// Changes a record's text against `revision`, as the save route does.
fn edit(service: &Service, root: &Path, id: &str, revision: &str, text: &str) -> Reply {
    service.ask(
        "POST",
        "/api/knowledge/save",
        Some(&json!({"path": root, "id": id, "revision": revision, "body": text})),
    )
}

/// A batch write: export, import or keep, with the revisions the person looked at.
fn batch(service: &Service, route: &str, root: &Path, picks: &[(&str, &str)]) -> Reply {
    let records: Vec<Value> = picks
        .iter()
        .map(|(id, revision)| json!({"id": id, "revision": revision}))
        .collect();
    service.ask(
        "POST",
        route,
        Some(&json!({"path": root, "records": records})),
    )
}

fn export(service: &Service, root: &Path, picks: &[(&str, &str)]) -> Reply {
    batch(service, "/api/knowledge/export", root, picks)
}

fn import(service: &Service, root: &Path, picks: &[(&str, &str)]) -> Reply {
    batch(service, "/api/knowledge/import", root, picks)
}

fn keep(service: &Service, root: &Path, picks: &[(&str, &str)]) -> Reply {
    batch(service, "/api/knowledge/keep", root, picks)
}

fn file_of(root: &Path, id: &str) -> PathBuf {
    root.join(".synapse")
        .join("knowledge")
        .join(format!("{id}.json"))
}

fn json_file(root: &Path, id: &str) -> Value {
    serde_json::from_slice(&fs::read(file_of(root, id)).unwrap()).unwrap()
}

/// A checkout with `.synapse/` copied from `from`, as a pull or a branch switch would leave it.
fn take_files(from: &Path, to: &Path) {
    let _ = fs::remove_dir_all(to.join(".synapse"));
    let source = from.join(".synapse");
    if source.exists() {
        copy_dir(&source, &to.join(".synapse"));
    }
}

/// Two checkouts of the same code, both registered, with one note exported from `a` and imported
/// into `b`. Returns the note id and its revision in `a`.
fn shared_pair(base: &Path, state: &Path, service: &Service) -> (PathBuf, PathBuf, String, String) {
    let a = copy_shop(base, "a");
    let b = copy_shop(base, "b");
    serve_shop(service, state, &a);
    serve_shop(service, state, &b);
    let id = save_note(service, &a, "Retries are missing here");
    let revision = find(&rows(service, &a), &id)["revision"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(export(service, &a, &[(&id, &revision)]).status, 200);
    take_files(&a, &b);
    assert_eq!(import(service, &b, &[(&id, &revision)]).status, 200);
    (a, b, id, revision)
}

// ---------------------------------------------------------------------------------------------
// The eight groups

#[test]
fn export_writes_exactly_the_chosen_files_and_a_second_export_changes_no_byte() {
    let base = scratch("export");
    let state = base.join("state");
    let root = copy_shop(&base, "shop");
    git_init(&root);
    let service = Service::start(&state);
    serve_shop(&service, &state, &root);
    let note = save_note(&service, &root, "Retries are missing here");
    let feature = save_feature(&service, &root, "Checkout");
    let snapshot = listing(&service, &root)["snapshot"].clone();
    let revision = find(&rows(&service, &root), &feature)["revision"]
        .as_str()
        .unwrap()
        .to_string();

    assert_eq!(
        export(&service, &root, &[(&feature, &revision)]).status,
        200
    );
    assert!(file_of(&root, &feature).is_file());
    assert!(
        !file_of(&root, &note).exists(),
        "only the chosen record is written"
    );
    let file = json_file(&root, &feature);
    assert_eq!(file["version"], 1);
    assert_eq!(file["id"], feature.as_str());
    assert_eq!(file["kind"], "feature");
    assert_eq!(file["title"], "Checkout");
    let first = fs::read(file_of(&root, &feature)).unwrap();
    assert!(first.ends_with(b"\n") && !first.contains(&b'\r'));

    let status = git(&root, &["status", "--porcelain", "--untracked-files=all"]);
    assert!(
        status.lines().all(|line| line.starts_with("?? ")),
        "{status}"
    );
    let ours: Vec<&str> = status
        .lines()
        .filter(|line| line.contains(".synapse"))
        .collect();
    assert_eq!(
        ours,
        [format!("?? .synapse/knowledge/{feature}.json")],
        "{status}"
    );

    // Exporting the same record again writes the same bytes.
    assert_eq!(
        export(&service, &root, &[(&feature, &revision)]).status,
        200
    );
    assert_eq!(fs::read(file_of(&root, &feature)).unwrap(), first);
    // The export is not part of the snapshot.
    assert_eq!(listing(&service, &root)["snapshot"], snapshot);

    // The command line writes the private record too, and says what it wrote.
    let all = cli_ok(
        &state,
        &[
            "knowledge",
            "export",
            "--all",
            "--path",
            root.to_str().unwrap(),
        ],
    );
    assert!(
        all.contains(&format!("written .synapse/knowledge/{note}.json")),
        "{all}"
    );
    assert!(file_of(&root, &note).is_file());
    assert_eq!(listing(&service, &root)["snapshot"], snapshot);
}

#[test]
fn a_second_checkout_imports_a_new_record_and_a_code_change_makes_it_stale() {
    let base = scratch("second");
    let state = base.join("state");
    let service = Service::start(&state);
    let (_a, b, id, revision) = shared_pair(&base, &state, &service);

    let row = find(&rows(&service, &b), &id);
    assert_eq!(row["shared"], "same");
    assert_eq!(
        row["revision"],
        revision.as_str(),
        "the same content has the same revision"
    );
    assert!(row.get("stale").is_none());
    assert_eq!(row["body"], "Retries are missing here");
    assert_eq!(row["by"], "mia");
    assert!(listing(&service, &b).get("incoming").is_none());

    // A checkout that has the file but not the record sees it as new, and review says so.
    let fresh = copy_shop(&base, "c");
    serve_shop(&service, &state, &fresh);
    take_files(&b, &fresh);
    let waiting = incoming(&service, &fresh);
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert_eq!(waiting[0]["state"], "new");
    assert_eq!(waiting[0]["id"], id.as_str());
    let review = cli_ok(
        &state,
        &["knowledge", "review", "--path", fresh.to_str().unwrap()],
    );
    assert!(review.contains(&id), "{review}");
    let imported = cli_ok(
        &state,
        &[
            "knowledge",
            "import",
            "--all",
            "--path",
            fresh.to_str().unwrap(),
        ],
    );
    assert!(imported.contains(&id), "{imported}");
    let row = find(&rows(&service, &fresh), &id);
    assert_eq!(row["shared"], "same");
    assert!(row.get("stale").is_none());

    // A change to the cited code makes the record stale in this checkout only.
    let source = fresh.join("api/client.ts");
    let text = fs::read_to_string(&source).unwrap();
    fs::write(&source, format!("{text}\n// reviewed\n")).unwrap();
    let row = find(&rows(&service, &fresh), &id);
    assert_eq!(row["stale"], true);
}

#[test]
fn both_edits_are_a_conflict_that_export_refuses_and_keep_or_import_settles() {
    for (tag, keep_mine) in [("keep", true), ("import", false)] {
        let base = scratch(&format!("conflict-{tag}"));
        let state = base.join("state");
        let service = Service::start(&state);
        let (a, b, id, first) = shared_pair(&base, &state, &service);

        // Checkout a edits and exports; checkout b edits the same record on its own.
        let a_text = "Retries are missing in the client";
        let from_a = find(&rows(&service, &a), &id)["revision"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(edit(&service, &a, &id, &from_a, a_text).status, 200);
        let a_rev = find(&rows(&service, &a), &id)["revision"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(export(&service, &a, &[(&id, &a_rev)]).status, 200);
        assert_ne!(a_rev, first);
        take_files(&a, &b);
        // The pull brought a's file; b's own edit comes after, so b's record now differs from it.
        let b_text = "Retries are missing in the server";
        let from_b = find(&rows(&service, &b), &id)["revision"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(edit(&service, &b, &id, &from_b, b_text).status, 200);

        let waiting = incoming(&service, &b);
        assert_eq!(waiting.len(), 1, "{waiting:?}");
        assert_eq!(waiting[0]["state"], "conflict");
        let theirs = waiting[0]["revision"].as_str().unwrap().to_string();
        let mine = find(&rows(&service, &b), &id)["revision"]
            .as_str()
            .unwrap()
            .to_string();

        let refused = export(&service, &b, &[(&id, &mine)]);
        assert_eq!(refused.status, 409, "{}", refused.body);
        assert!(refused.body.contains(&id), "{}", refused.body);

        if keep_mine {
            assert_eq!(keep(&service, &b, &[(&id, &theirs)]).status, 200);
            let row = find(&rows(&service, &b), &id);
            assert_eq!(row["body"], b_text);
            let mine_now = row["revision"].as_str().unwrap().to_string();
            assert_eq!(export(&service, &b, &[(&id, &mine_now)]).status, 200);
            assert_eq!(
                json_file(&b, &id)["body"],
                b_text,
                "keeping mine wins the export"
            );
        } else {
            assert_eq!(import(&service, &b, &[(&id, &theirs)]).status, 200);
            let row = find(&rows(&service, &b), &id);
            assert_eq!(row["body"], a_text, "importing theirs wins");
            assert_eq!(row["shared"], "same");
        }
    }
}

#[test]
fn an_older_file_from_another_branch_is_older_and_all_does_not_take_it() {
    let base = scratch("older");
    let state = base.join("state");
    let service = Service::start(&state);
    let a = copy_shop(&base, "a");
    let b = copy_shop(&base, "b");
    serve_shop(&service, &state, &a);
    serve_shop(&service, &state, &b);
    let id = save_note(&service, &a, "First text");
    let first = find(&rows(&service, &a), &id)["revision"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(export(&service, &a, &[(&id, &first)]).status, 200);
    let old_branch = base.join("old-branch");
    copy_dir(&a.join(".synapse"), &old_branch);

    take_files(&a, &b);
    assert_eq!(import(&service, &b, &[(&id, &first)]).status, 200);
    let second_text = "Second text";
    assert_eq!(edit(&service, &a, &id, &first, second_text).status, 200);
    let second = find(&rows(&service, &a), &id)["revision"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(export(&service, &a, &[(&id, &second)]).status, 200);
    take_files(&a, &b);
    assert_eq!(import(&service, &b, &[(&id, &second)]).status, 200);

    // Switching b back to the older branch puts the first file back.
    fs::remove_dir_all(b.join(".synapse")).unwrap();
    copy_dir(&old_branch, &b.join(".synapse"));
    let waiting = incoming(&service, &b);
    assert_eq!(waiting[0]["state"], "older", "{waiting:?}");
    assert_eq!(waiting[0]["revision"], first.as_str());

    let all = cli_ok(
        &state,
        &[
            "knowledge",
            "import",
            "--all",
            "--path",
            b.to_str().unwrap(),
        ],
    );
    assert!(!all.contains(&id), "{all}");
    assert_eq!(find(&rows(&service, &b), &id)["body"], second_text);

    assert_eq!(
        import(
            &service,
            &b,
            &[(&id, waiting[0]["revision"].as_str().unwrap())]
        )
        .status,
        200
    );
    assert_eq!(find(&rows(&service, &b), &id)["body"], "First text");
}

#[test]
fn a_deleted_file_leaves_the_record_missing_and_a_deleted_folder_leaves_all_of_them() {
    let base = scratch("missing");
    let state = base.join("state");
    let service = Service::start(&state);
    let (_a, b, id, _revision) = shared_pair(&base, &state, &service);
    let other = save_note(&service, &b, "Another note on the client");

    fs::remove_file(file_of(&b, &id)).unwrap();
    let row = find(&rows(&service, &b), &id);
    assert_eq!(row["shared"], "missing");
    assert_eq!(row["body"], "Retries are missing here");

    fs::remove_dir_all(b.join(".synapse")).unwrap();
    let listed = rows(&service, &b);
    assert_eq!(listed.len(), 2, "no record is removed by a missing folder");
    assert_eq!(find(&listed, &id)["shared"], "missing");
    assert_eq!(find(&listed, &other)["shared"], "private");
}

#[test]
fn private_paths_and_secrets_are_blocked_one_rule_each_and_near_misses_pass() {
    let base = scratch("blocked");
    let state = base.join("state");
    let service = Service::start(&state);
    let root = copy_shop(&base, "shop");
    serve_shop(&service, &state, &root);

    // Secrets are put together from parts, so no scanner finds one in this file.
    let github = ["gh", "p_"].concat() + "0123456789abcdefABCDEF";
    let jwt = ["eyJ", "hbGciOi"].concat() + ".payload0123." + "sig4567";
    let pem = format!("-----BEGIN {}PRIVATE KEY-----", "RSA ");
    let api_key = format!("api_key={}", ["abcdefgh", "1234"].concat());
    let url = format!(
        "https://mia:{}@host.example/path",
        ["pass", "1234"].concat()
    );
    let root_text = format!("Open {} to see it", root.display());
    let windows = format!("Copied from {} earlier", "C:\\Users\\mia\\work");
    let cases = [
        (root_text, "body"),
        ("Copied from /home/mia/work/app".to_string(), "body"),
        (windows, "body"),
        (pem, "body"),
        (github.clone(), "body"),
        (api_key.clone(), "body"),
        (url.clone(), "body"),
        (jwt.clone(), "body"),
    ];
    for (text, field) in &cases {
        let id = save_note(&service, &root, text);
        let row = find(&rows(&service, &root), &id);
        let reason = row["blocked"]
            .as_str()
            .unwrap_or_else(|| panic!("not blocked: {text}"));
        assert!(reason.contains(field), "{reason}");
        for secret in [&github, &api_key, &url, &jwt] {
            assert!(
                !reason.contains(secret.as_str()),
                "the reason repeats a value: {reason}"
            );
        }
        let refused = export(&service, &root, &[(&id, row["revision"].as_str().unwrap())]);
        assert_eq!(refused.status, 400, "{}", refused.body);
    }

    let feature = service.ask(
        "POST",
        "/api/knowledge/save",
        Some(&json!({
            "path": root, "kind": "feature", "title": "Home /home/mia/work",
            "about": [FEATURE_KEY], "by": "mia"
        })),
    );
    let feature = id_of(&feature);
    assert!(find(&rows(&service, &root), &feature)["blocked"]
        .as_str()
        .unwrap()
        .contains("title"));

    // Near misses: the word token in a sentence, a route, a password without a value.
    for text in [
        "The token is refreshed on each call.",
        "Route /users/list is documented.",
        "Reset the password page.",
        "See web/src/home/Page.tsx and pages/Users/List.tsx.",
    ] {
        let id = save_note(&service, &root, text);
        let row = find(&rows(&service, &root), &id);
        assert!(row.get("blocked").is_none(), "{text}: {row}");
        let exported = export(&service, &root, &[(&id, row["revision"].as_str().unwrap())]);
        assert_eq!(exported.status, 200, "{}", exported.body);
    }
}

#[test]
fn broken_files_are_listed_as_invalid_and_the_good_file_beside_them_is_offered() {
    let base = scratch("broken");
    let state = base.join("state");
    let service = Service::start(&state);
    let (a, b, _id, _revision) = shared_pair(&base, &state, &service);
    let good_id = save_note(&service, &a, "A good note on the client");
    let good_rev = find(&rows(&service, &a), &good_id)["revision"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(export(&service, &a, &[(&good_id, &good_rev)]).status, 200);
    take_files(&a, &b);

    let folder = b.join(".synapse").join("knowledge");
    let good = fs::read(file_of(&b, &good_id)).unwrap();
    let mut version: Value = serde_json::from_slice(&good).unwrap();
    version["version"] = json!(2);
    let mut traversal: Value = serde_json::from_slice(&good).unwrap();
    traversal["about"][0]["path"] = json!("../secret.ts");
    let names = [
        "a".repeat(32),
        "b".repeat(32),
        "c".repeat(32),
        "d".repeat(32),
        "e".repeat(32),
        "9".repeat(32),
    ];
    fs::write(
        folder.join(format!("{}.json", names[0])),
        "{\n<<<<<<< HEAD\n}\n",
    )
    .unwrap();
    fs::write(folder.join(format!("{}.json", names[1])), &good).unwrap();
    fs::write(
        folder.join(format!("{}.json", names[2])),
        serde_json::to_vec_pretty(&version).unwrap(),
    )
    .unwrap();
    fs::write(
        folder.join(format!("{}.json", names[3])),
        serde_json::to_vec_pretty(&traversal).unwrap(),
    )
    .unwrap();
    fs::write(
        folder.join(format!("{}.json", names[4])),
        vec![b' '; 70 * 1024],
    )
    .unwrap();
    fs::create_dir(folder.join(format!("{}.json", names[5]))).unwrap();
    fs::write(folder.join("notes.txt"), "not a record").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        file_of(&b, &good_id),
        folder.join(format!("{}.json", "f".repeat(32))),
    )
    .unwrap();

    let listed = listing(&service, &b);
    let invalid = listed["invalid"].as_array().unwrap();
    for name in names.iter() {
        let file = format!("{name}.json");
        let entry = invalid
            .iter()
            .find(|entry| entry["file"] == file.as_str())
            .unwrap_or_else(|| panic!("{file} is not listed as invalid: {listed}"));
        assert!(!entry["reason"].as_str().unwrap().is_empty());
    }
    assert!(!invalid.iter().any(|entry| entry["file"] == "notes.txt"));
    #[cfg(unix)]
    assert!(invalid
        .iter()
        .any(|entry| entry["file"] == format!("{}.json", "f".repeat(32)).as_str()));
    let offered: Vec<&Value> = listed["incoming"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["id"] == good_id.as_str())
        .collect();
    assert_eq!(offered.len(), 1, "{listed}");
    assert_eq!(offered[0]["state"], "new");
}

#[test]
fn an_export_never_overwrites_a_file_it_cannot_read() {
    let base = scratch("unreadable");
    let state = base.join("state");
    let service = Service::start(&state);
    let root = copy_shop(&base, "shop");
    serve_shop(&service, &state, &root);
    let id = save_note(&service, &root, "Retries are missing here");
    let revision = find(&rows(&service, &root), &id)["revision"].clone();
    let picks = [(id.as_str(), revision.as_str().unwrap())];
    assert_eq!(export(&service, &root, &picks).status, 200);

    // A merge left both sides in the file. A field name with an escape sequence is another case.
    for text in ["{\n<<<<<<< HEAD\n}\n", "{\"\\u001b[2Jx\": 1}"] {
        fs::write(file_of(&root, &id), text).unwrap();
        assert_eq!(find(&rows(&service, &root), &id)["shared"], "invalid");
        let refused = export(&service, &root, &picks);
        assert_eq!(refused.status, 409, "{}", refused.body);
        assert_eq!(fs::read_to_string(file_of(&root, &id)).unwrap(), text);
        let shown = cli_ok(
            &state,
            &["knowledge", "review", "--path", root.to_str().unwrap()],
        );
        assert!(shown.starts_with("invalid\t"), "{shown}");
        assert!(!shown.contains('\u{1b}'), "{shown:?}");
    }
}

#[test]
fn review_shows_whole_texts_init_counts_them_and_forget_names_the_file() {
    let base = scratch("shown");
    let state = base.join("state");
    let service = Service::start(&state);
    let root = copy_shop(&base, "shop");
    serve_shop(&service, &state, &root);
    let path = root.to_str().unwrap();
    let id = save_note(&service, &root, "First line\nsecond line");
    let revision = find(&rows(&service, &root), &id)["revision"].clone();
    assert_eq!(
        export(&service, &root, &[(&id, revision.as_str().unwrap())]).status,
        200
    );
    assert_eq!(
        edit(
            &service,
            &root,
            &id,
            revision.as_str().unwrap(),
            "My own text"
        )
        .status,
        200
    );
    let mut theirs = json_file(&root, &id);
    theirs["body"] = json!("First line\ntheir second line");
    fs::write(file_of(&root, &id), theirs.to_string()).unwrap();

    let shown = cli_ok(&state, &["knowledge", "review", "--path", path]);
    for part in [
        "conflict\t",
        "    their second line\n",
        "    My own text\n",
        "    about api/client.ts:",
    ] {
        assert!(shown.contains(part), "{part:?} is missing in {shown}");
    }
    assert!(cli_ok(&state, &["init", path, "--workspace", "main"])
        .contains("1 shared records to review"));
    let forgot = cli_ok(&state, &["knowledge", "forget", &id, "--path", path]);
    assert!(forgot.contains("is still there"), "{forgot}");
    assert!(file_of(&root, &id).exists());
}

#[test]
fn a_file_that_changed_between_review_and_import_is_refused_and_stores_nothing() {
    let base = scratch("changed");
    let state = base.join("state");
    let service = Service::start(&state);
    let a = copy_shop(&base, "a");
    let b = copy_shop(&base, "b");
    serve_shop(&service, &state, &a);
    serve_shop(&service, &state, &b);
    let id = save_note(&service, &a, "Retries are missing here");
    let first = find(&rows(&service, &a), &id)["revision"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(export(&service, &a, &[(&id, &first)]).status, 200);
    take_files(&a, &b);

    let reviewed = incoming(&service, &b);
    let seen = reviewed[0]["revision"].as_str().unwrap().to_string();
    assert_eq!(
        edit(
            &service,
            &a,
            &id,
            &first,
            "Retries are missing in the client"
        )
        .status,
        200
    );
    let second = find(&rows(&service, &a), &id)["revision"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(export(&service, &a, &[(&id, &second)]).status, 200);
    take_files(&a, &b);

    let refused = import(&service, &b, &[(&id, &seen)]);
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(refused.body.contains(&id), "{}", refused.body);
    assert!(rows(&service, &b).is_empty(), "nothing was stored");
}
