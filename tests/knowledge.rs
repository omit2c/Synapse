//! Records that people write on facts: saved, listed, shown in answers and forgotten. Over HTTP,
//! the command line and the library, each on a scratch state directory and a copy of
//! `fixtures/shop`. Never on the default state directory.

// Not every helper in the shared fixture module is used by every test file.
#[allow(dead_code)]
mod support;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use support::Fixture;
use synapse::knowledge::{self, Save};
use synapse::query::{self, Handles};

const BIN: &str = env!("CARGO_BIN_EXE_synapse");
const PRINCIPAL: &str = "principal-a";
static NEXT: AtomicU32 = AtomicU32::new(0);

fn scratch(name: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("knowledge-{name}-{}-{n}", std::process::id()));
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

/// A real `synapse serve` process on an ephemeral port, killed on drop if still running.
struct Service {
    child: Child,
    port: u16,
    state: PathBuf,
}

struct Reply {
    status: u16,
    head: String,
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

    fn bearer(&self) -> String {
        format!(
            "Bearer {}",
            fs::read_to_string(self.state.join("credential")).unwrap()
        )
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
            head: head.to_string(),
            body: body.to_string(),
        }
    }

    /// A request from this client: the credential, and the origin the service expects.
    fn ask(&self, method: &str, route: &str, body: Option<&Value>) -> Reply {
        let auth = self.bearer();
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

    fn save(&self, body: Value) -> Reply {
        self.ask("POST", "/api/knowledge/save", Some(&body))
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

fn records(service: &Service, root: &Path) -> Value {
    service.get("/api/knowledge", &[("path", root.to_str().unwrap())])
}

fn rows(service: &Service, root: &Path) -> Vec<Value> {
    records(service, root)["records"]
        .as_array()
        .unwrap()
        .clone()
}

fn id_of(reply: &Reply) -> String {
    assert_eq!(reply.status, 200, "{}", reply.body);
    let answer: Value = serde_json::from_str(&reply.body).unwrap();
    answer["id"].as_str().unwrap().to_string()
}

fn row(rows: &[Value], id: &str) -> Value {
    rows.iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("no record {id}"))
        .clone()
}

// ---------------------------------------------------------------------------------------------
// Over HTTP

#[test]
fn a_note_and_a_feature_are_listed_shown_and_kept_over_edits_and_rebuilds() {
    let base = scratch("kept");
    let state = base.join("state");
    let root = copy_shop(&base, "shop");
    let path = root.to_str().unwrap();
    let service = Service::start(&state);
    serve_shop(&service, &state, &root);

    let note = id_of(&service.save(json!({
        "path": path, "kind": "note", "body": "Retries are missing here",
        "about": ["ts:api/client#post"], "by": "web"
    })));
    let feature = id_of(&service.save(json!({
        "path": path, "kind": "feature", "title": "Checkout",
        "body": "From the form to the order.", "by": "web",
        "about": ["ts:orders/submitOrder#submitOrder", "ts:web/src/checkout/CheckoutForm#CheckoutForm"]
    })));

    let listed = rows(&service, &root);
    let kinds: Vec<&str> = listed
        .iter()
        .map(|row| row["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["feature", "note"], "features first");
    assert_eq!(listed[0]["id"], feature.as_str());
    assert_eq!(listed[0]["title"], "Checkout");
    assert_eq!(listed[1]["about"][0]["key"], "ts:api/client#post");
    assert!(listed.iter().all(|row| row.get("stale").is_none()));

    let about = get_explore(&service, path, "ts:api/client#post");
    assert_eq!(about["notes"].as_array().unwrap().len(), 1);
    assert_eq!(about["notes"][0]["body"], "Retries are missing here");
    assert_eq!(about["notes"][0]["origin"], "web");
    assert!(about["notes"][0].get("feature").is_none());
    let order = get_explore(&service, path, "ts:orders/submitOrder#submitOrder");
    assert!(order["notes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|note| note["feature"] == "Checkout"
            && note["body"] == "From the form to the order."
            && note["origin"] == "web"));

    // An edit above the fact moves its lines: the note cites it, so it is stale.
    let file = root.join("api/client.ts");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        text.replace(
            "export interface Order {",
            "// reviewed\nexport interface Order {",
        ),
    )
    .unwrap();
    let listed = rows(&service, &root);
    assert_eq!(row(&listed, &note)["stale"], true);
    assert_eq!(row(&listed, &note)["about"][0]["changed"], true);
    assert!(
        row(&listed, &feature).get("stale").is_none(),
        "the feature cites other facts"
    );
    let about = get_explore(&service, path, "ts:api/client#post");
    assert_eq!(about["notes"][0]["stale"], true);

    // Saving again without about confirms the evidence where the fact still is.
    let revision = row(&listed, &note)["revision"]
        .as_str()
        .unwrap()
        .to_string();
    let confirm = service.save(json!({
        "path": path, "id": note, "revision": revision, "body": "Retries are missing here"
    }));
    assert_eq!(confirm.status, 200, "{}", confirm.body);
    let listed = rows(&service, &root);
    assert!(row(&listed, &note).get("stale").is_none());
    assert!(row(&listed, &note)["about"][0].get("changed").is_none());

    // The fact leaves the file: the cite stays, so confirming again keeps the record stale.
    fs::remove_file(&file).unwrap();
    let listed = rows(&service, &root);
    assert_eq!(row(&listed, &note)["about"][0]["missing"], true);
    let revision = row(&listed, &note)["revision"]
        .as_str()
        .unwrap()
        .to_string();
    let again = service.save(json!({"path": path, "id": note, "revision": revision}));
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(row(&rows(&service, &root), &note)["stale"], true);

    // A rebuild keeps every record.
    cli_ok(&state, &["rebuild", path]);
    let deadline = Instant::now() + Duration::from_secs(20);
    while service
        .ask(
            "GET",
            &target("/api/find", &[("q", "submitOrder"), ("path", path)]),
            None,
        )
        .body
        .contains(r#""state":"#)
    {
        assert!(Instant::now() < deadline, "the rebuild did not finish");
        sleep(Duration::from_millis(25));
    }
    assert_eq!(rows(&service, &root).len(), 2);
}

fn get_explore(service: &Service, path: &str, key: &str) -> Value {
    service.get("/api/explore", &[("q", key), ("path", path)])
}

#[test]
fn a_stale_revision_an_unknown_id_and_bad_input_are_refused_and_store_nothing() {
    let base = scratch("refused");
    let state = base.join("state");
    let root = copy_shop(&base, "shop");
    let path = root.to_str().unwrap();
    let service = Service::start(&state);
    serve_shop(&service, &state, &root);
    let about = json!(["ts:api/client#post"]);
    let note = id_of(&service.save(json!({
        "path": path, "kind": "note", "body": "Retries are missing here", "about": about.clone()
    })));
    let before = service.get("/api/knowledge", &[("path", path)]);
    let before_text = serde_json::to_string(&before).unwrap();
    let current = before["records"][0]["revision"]
        .as_str()
        .unwrap()
        .to_string();

    // An old revision is a conflict that names the current one and changes nothing.
    let conflict =
        service.save(json!({"path": path, "id": note, "revision": "0".repeat(64), "body": "new"}));
    assert_eq!(conflict.status, 409, "{}", conflict.body);
    let answer: Value = serde_json::from_str(&conflict.body).unwrap();
    assert_eq!(answer["error"], "the record changed since it was read");
    assert_eq!(answer["revision"], current.as_str());
    assert_eq!(
        service.get("/api/knowledge", &[("path", path)]).to_string(),
        before_text
    );

    let unknown =
        service.save(json!({"path": path, "id": "f".repeat(32), "revision": current, "body": "x"}));
    assert_eq!(unknown.status, 404);
    let no_revision = service.save(json!({"path": path, "id": note, "body": "x"}));
    assert_eq!(no_revision.status, 400);
    let kind_on_edit =
        service.save(json!({"path": path, "id": note, "revision": current, "kind": "feature"}));
    assert_eq!(kind_on_edit.status, 400);

    // Each refusal names one reason and stores nothing.
    let refused = [
        json!({"path": path, "body": "no kind", "about": about.clone()}),
        json!({"path": path, "kind": "task", "body": "x", "about": about.clone()}),
        json!({"path": path, "kind": "note", "title": "Title", "body": "x", "about": about.clone()}),
        json!({"path": path, "kind": "note", "body": "", "about": about.clone()}),
        json!({"path": path, "kind": "note", "body": "x".repeat(1001), "about": about.clone()}),
        json!({"path": path, "kind": "note", "body": "x", "about": []}),
        json!({"path": path, "kind": "note", "body": "x", "about": vec!["ts:api/client#post"; 51]}),
        json!({"path": path, "kind": "note", "body": "x", "about": ["api/client.ts:6-8"]}),
        json!({"path": path, "kind": "note", "body": "x", "about": ["ts:nothing#here"]}),
        json!({"path": path, "kind": "feature", "body": "x", "about": about.clone()}),
        json!({"path": path, "kind": "feature", "title": "", "about": about.clone()}),
        json!({"path": path, "kind": "note", "body": "x", "about": about.clone(), "colour": "red"}),
    ];
    for body in &refused {
        let reply = service.save(body.clone());
        assert_eq!(reply.status, 400, "{body}: {}", reply.body);
        assert!(reply.body.contains("error"), "{}", reply.body);
    }
    assert_eq!(
        service.get("/api/knowledge", &[("path", path)]).to_string(),
        before_text
    );
}

#[test]
fn a_record_of_one_checkout_is_in_no_answer_of_another() {
    let base = scratch("apart");
    let state = base.join("state");
    let shop = copy_shop(&base, "shop");
    let other = copy_shop(&base, "other");
    let service = Service::start(&state);
    serve_shop(&service, &state, &shop);
    serve_shop(&service, &state, &other);
    let before = service.ask(
        "GET",
        &target(
            "/api/explore",
            &[
                ("q", "ts:api/client#post"),
                ("path", other.to_str().unwrap()),
            ],
        ),
        None,
    );

    id_of(&service.save(json!({
        "path": shop.to_str().unwrap(), "kind": "note", "body": "Only here",
        "about": ["ts:api/client#post"]
    })));

    let after = service.ask(
        "GET",
        &target(
            "/api/explore",
            &[
                ("q", "ts:api/client#post"),
                ("path", other.to_str().unwrap()),
            ],
        ),
        None,
    );
    assert_eq!(
        after.body, before.body,
        "a record of another checkout changes no byte"
    );
    assert!(rows(&service, &other).is_empty());
    let here = get_explore(&service, shop.to_str().unwrap(), "ts:api/client#post");
    assert_eq!(here["notes"][0]["body"], "Only here");
}

#[test]
fn no_credential_is_401_and_a_session_without_origin_is_403_on_both_writes() {
    let base = scratch("auth");
    let state = base.join("state");
    let root = copy_shop(&base, "shop");
    let path = root.to_str().unwrap();
    let service = Service::start(&state);
    serve_shop(&service, &state, &root);
    let origin = format!("http://127.0.0.1:{}", service.port);
    // A browser session carries an origin. Only a session is checked for one.
    let code = cli_ok(&state, &["login"]);
    let code = code.trim().rsplit("code=").next().unwrap();
    let login = service.call("GET", &format!("/login?code={code}"), None, &[]);
    assert_eq!(login.status, 303);
    let cookie = login
        .head
        .lines()
        .find(|line| line.to_ascii_lowercase().starts_with("set-cookie:"))
        .unwrap()["set-cookie:".len()..]
        .trim()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let body = json!({"path": path, "kind": "note", "body": "x", "about": ["ts:api/client#post"]});
    let forget = json!({"path": path, "id": "f".repeat(32)});

    let no_credential = service.call(
        "POST",
        "/api/knowledge/save",
        Some(&body),
        &[("Origin", &origin)],
    );
    assert_eq!(no_credential.status, 401);
    let listing = service.call(
        "GET",
        &target("/api/knowledge", &[("path", path)]),
        None,
        &[],
    );
    assert_eq!(listing.status, 401);
    let no_origin = service.call(
        "POST",
        "/api/knowledge/save",
        Some(&body),
        &[("Cookie", &cookie)],
    );
    assert_eq!(no_origin.status, 403);
    let no_origin = service.call(
        "POST",
        "/api/knowledge/forget",
        Some(&forget),
        &[("Cookie", &cookie)],
    );
    assert_eq!(no_origin.status, 403);
    assert!(rows(&service, &root).is_empty());

    let saved = service.call(
        "POST",
        "/api/knowledge/save",
        Some(&body),
        &[("Cookie", &cookie), ("Origin", &origin)],
    );
    assert_eq!(saved.status, 200, "{}", saved.body);
    assert_eq!(rows(&service, &root).len(), 1);
}

#[test]
fn no_mcp_tool_names_knowledge() {
    let base = scratch("mcp");
    let state = base.join("state");
    let mut child = Command::new(BIN)
        .arg("--state-dir")
        .arg(&state)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18"}}}}"#).unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{{}}}}"#
    )
    .unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let listing: Value = serde_json::from_str(text.lines().nth(1).unwrap()).unwrap();
    let names: Vec<&str> = listing["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(
        !names.iter().any(|name| name.contains("knowledge")),
        "{names:?}"
    );
}

#[test]
fn the_knowledge_commands_each_work_once_against_a_running_service() {
    let base = scratch("commands");
    let state = base.join("state");
    let root = copy_shop(&base, "shop");
    let path = root.to_str().unwrap();
    let service = Service::start(&state);
    serve_shop(&service, &state, &root);

    let note = cli_ok(
        &state,
        &[
            "knowledge",
            "note",
            "Retries are missing here",
            "--about",
            "ts:api/client#post",
            "--by",
            "mia",
            "--path",
            path,
        ],
    );
    let note = note.trim().strip_prefix("saved ").unwrap().to_string();
    let feature = cli_ok(
        &state,
        &[
            "knowledge",
            "feature",
            "Checkout",
            "--about",
            "ts:orders/submitOrder#submitOrder",
            "--text",
            "From the form to the order.",
            "--path",
            path,
        ],
    );
    let feature = feature.trim().strip_prefix("saved ").unwrap().to_string();

    let listed = cli_ok(&state, &["knowledge", "--path", path]);
    let lines: Vec<&str> = listed.lines().collect();
    assert_eq!(lines.len(), 2, "{listed}");
    assert!(
        lines.iter().any(|line| line.starts_with(&feature)
            && line.contains("current")
            && line.ends_with("Checkout")),
        "{listed}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with(&note) && line.ends_with("Retries are missing here")),
        "{listed}"
    );

    let edited = cli_ok(
        &state,
        &[
            "knowledge",
            "edit",
            &note,
            "--text",
            "Retries are still missing",
            "--path",
            path,
        ],
    );
    assert!(edited.starts_with("saved "), "{edited}");
    let listed = cli_ok(&state, &["knowledge", "--json", "--path", path]);
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let edited = row(listed["records"].as_array().unwrap(), &note);
    assert_eq!(edited["body"], "Retries are still missing");
    assert_eq!(edited["by"], "mia", "an edit keeps the author");
    // The command and the list use one credential, so the handle opens.
    let handle = edited["about"][0]["handle"].as_str().unwrap();
    assert!(cli_ok(&state, &["expand", handle]).contains("post"));

    let explained = cli_ok(
        &state,
        &[
            "explore",
            "ts:orders/submitOrder#submitOrder",
            "--path",
            path,
        ],
    );
    assert!(
        explained.contains("feature Checkout (cli): From the form to the order."),
        "{explained}"
    );

    let forgot = cli_ok(&state, &["knowledge", "forget", &feature, "--path", path]);
    assert!(forgot.starts_with("forgot "), "{forgot}");
    assert_eq!(
        cli_ok(&state, &["knowledge", "--path", path])
            .lines()
            .count(),
        1
    );

    let missing = cli(
        &state,
        &["knowledge", "forget", &"f".repeat(32), "--path", path],
    );
    assert_eq!(missing.status.code(), Some(1));
    let missing = cli(
        &state,
        &[
            "knowledge",
            "edit",
            &"f".repeat(32),
            "--text",
            "x",
            "--path",
            path,
        ],
    );
    assert_eq!(missing.status.code(), Some(1));
}

// ---------------------------------------------------------------------------------------------
// Answers from the library

fn handles() -> Mutex<Handles> {
    Mutex::new(Handles::new(Duration::from_secs(3600), 10_000))
}

/// Asks the library the question the route asks, for the checkout of `fixture`.
fn ask(fixture: &Fixture, handles: &Mutex<Handles>, route: &str, params: &[(&str, &str)]) -> Value {
    let mut uri = format!("/api/{route}?");
    for (name, value) in params {
        uri += &format!("{name}={}&", encode(value));
    }
    uri += &format!("path={}", encode(fixture.root.to_str().unwrap()));
    let reply = query::answer(&fixture.registry, handles, PRINCIPAL, &uri.parse().unwrap());
    assert_eq!(reply.status, 200, "{route} {params:?}: {}", reply.body);
    serde_json::from_str(&reply.body).unwrap()
}

fn keys(answer: &Value) -> Vec<String> {
    answer["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["key"].as_str().unwrap().to_string())
        .collect()
}

fn save_record(fixture: &Fixture, handles: &Mutex<Handles>, request: Value) -> String {
    let mut request = request;
    request["path"] = json!(fixture.root);
    let save = Save::parse(request.to_string().as_bytes()).unwrap();
    let reply = knowledge::save(
        &fixture.registry,
        handles,
        PRINCIPAL,
        &fixture.checkout,
        &save,
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    let answer: Value = serde_json::from_str(&reply.body).unwrap();
    answer["id"].as_str().unwrap().to_string()
}

#[test]
fn a_feature_is_asked_by_prefix_or_title_and_its_facts_lead_a_context() {
    let fixture = Fixture::open("shop", "feature-queries");
    let handles = handles();
    save_record(
        &fixture,
        &handles,
        json!({
            "kind": "feature", "title": "Checkout", "body": "From the form to the order.",
            "about": ["ts:web/src/checkout/CheckoutForm#CheckoutForm",
                      "ts:orders/submitOrder#submitOrder",
                      "ts:web/src/checkout/Receipt#loadReceipt"],
            "by": "web"
        }),
    );
    save_record(
        &fixture,
        &handles,
        json!({
            "kind": "feature", "title": "Order flow", "about": ["ts:orders/submitOrder#submitOrder"]
        }),
    );
    // One fact of the feature goes away.
    fixture.edit(
        "web/src/checkout/Receipt.tsx",
        "loadReceipt",
        "loadReceipts",
    );

    let by_prefix = ask(&fixture, &handles, "explore", &[("q", "feature:CHECKOUT")]);
    let by_title = ask(&fixture, &handles, "explore", &[("q", "checkout")]);
    assert_eq!(
        keys(&by_prefix),
        keys(&by_title),
        "the bare title is the feature too"
    );
    let walked = keys(&by_prefix);
    assert!(walked.contains(&"ts:web/src/checkout/CheckoutForm#CheckoutForm".to_string()));
    assert!(walked.contains(&"ts:orders/submitOrder#submitOrder".to_string()));
    assert!(by_prefix["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item.get("ambiguous").is_none()));
    let hint = by_prefix["hint"].as_str().unwrap();
    assert!(hint.contains("feature"), "{hint}");
    assert!(hint.contains("1 of its facts are gone"), "{hint}");

    let impact = ask(&fixture, &handles, "impact", &[("q", "feature:Checkout")]);
    let facts = impact["items"].as_array().unwrap();
    assert_eq!(facts.len(), 2);
    assert!(facts.iter().all(|item| item["ambiguous"] == true));
    assert!(impact.get("files").is_none(), "nothing is walked");
    assert!(impact["hint"]
        .as_str()
        .unwrap()
        .contains("key of one of its facts"));

    let found = ask(&fixture, &handles, "find", &[("q", "order flow")]);
    assert_eq!(
        keys(&found)[0],
        "ts:orders/submitOrder#submitOrder",
        "an equal title ranks like a name"
    );

    let context = ask(
        &fixture,
        &handles,
        "context",
        &[("q", "fix the checkout form")],
    );
    let first: Vec<String> = keys(&context).into_iter().take(2).collect();
    assert_eq!(
        first,
        [
            "ts:orders/submitOrder#submitOrder",
            "ts:web/src/checkout/CheckoutForm#CheckoutForm"
        ]
    );
}
