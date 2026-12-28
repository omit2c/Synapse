//! Handover: a task saved by one client and resumed by another, over HTTP, the CLI and MCP.
//! Each test starts the real binary on a scratch state directory and a copy of `fixtures/shop`.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{json, Value};
use synapse::registry::Registry;

const BIN: &str = env!("CARGO_BIN_EXE_synapse");
static NEXT: AtomicU32 = AtomicU32::new(0);

fn scratch(name: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("handover-{name}-{}-{n}", std::process::id()));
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

fn git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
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

/// A real `synapse serve` process on an ephemeral port, killed on drop if still running.
struct Service {
    child: Child,
    port: u16,
    state: PathBuf,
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

    fn get(&self, target: &str, headers: &[(&str, &str)]) -> Reply {
        self.send("GET", target, headers, "")
    }

    fn post(&self, target: &str, headers: &[(&str, &str)], body: &str) -> Reply {
        self.send("POST", target, headers, body)
    }

    fn send(&self, method: &str, target: &str, headers: &[(&str, &str)], body: &str) -> Reply {
        let mut request = format!(
            "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n",
            self.port
        );
        if !body.is_empty() {
            request += &format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            );
        }
        for (name, value) in headers {
            request += &format!("{name}: {value}\r\n");
        }
        request += "\r\n";
        request += body;
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        Reply {
            status,
            head: head.to_ascii_lowercase(),
            body: body.to_string(),
        }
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

struct Reply {
    status: u16,
    head: String,
    body: String,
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

fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        sleep(Duration::from_millis(25));
    }
}

/// An answer carries `state` until the first pass is over.
fn ready(service: &Service, root: &Path) {
    let root = root.to_str().unwrap().to_string();
    wait_until("the index", || {
        let reply = service.get(
            &target("/api/find", &[("q", "submitOrder"), ("path", &root)]),
            &[("Authorization", &service.bearer())],
        );
        reply.status == 200 && !reply.body.contains(r#""state":"#)
    });
}

fn index_ready(state: &Path, root: &Path) {
    let root = root.to_str().unwrap();
    cli_ok(state, &["init", root, "--workspace", "main"]);
}

fn ok_json(service: &Service, route: &str, params: &[(&str, &str)]) -> Value {
    let reply = service.get(
        &target(route, params),
        &[("Authorization", &service.bearer())],
    );
    assert_eq!(reply.status, 200, "{route} {params:?}: {}", reply.body);
    serde_json::from_str(&reply.body).unwrap()
}

fn first_handle(answer: &Value, key: &str) -> String {
    answer["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["key"] == key)
        .unwrap_or_else(|| panic!("{key} is not an item"))["handle"]
        .as_str()
        .unwrap()
        .to_string()
}

/// A shop checkout registered and indexed in `main`, and a service running on it.
struct Shop {
    base: PathBuf,
    state: PathBuf,
    root: PathBuf,
    service: Service,
}

fn setup(name: &str) -> Shop {
    let base = scratch(name);
    let state = base.join("state");
    let root = copy_shop(&base, "shop");
    let service = Service::start(&state);
    index_ready(&state, &root);
    ready(&service, &root);
    Shop {
        base,
        state,
        root,
        service,
    }
}

/// Saves through the HTTP route with the local credential.
fn save(service: &Service, body: Value) -> Reply {
    service.post(
        "/api/save",
        &[("Authorization", &service.bearer())],
        &body.to_string(),
    )
}

fn resume(service: &Service, params: &[(&str, &str)]) -> Reply {
    service.get(
        &target("/api/resume", params),
        &[("Authorization", &service.bearer())],
    )
}

fn task_of(reply: &Reply) -> String {
    assert_eq!(reply.status, 200, "{}", reply.body);
    let value: Value = serde_json::from_str(&reply.body).unwrap();
    value["task"].as_str().unwrap().to_string()
}

fn body_of(reply: &Reply) -> Value {
    assert_eq!(reply.status, 200, "{}", reply.body);
    serde_json::from_str(&reply.body).unwrap()
}

fn session_cookie(shop: &Shop) -> String {
    let url = cli_ok(&shop.state, &["login"]);
    let code = url.trim().rsplit("code=").next().unwrap().to_string();
    let login = shop.service.get(&target("/login", &[("code", &code)]), &[]);
    assert_eq!(login.status, 303);
    login
        .head
        .lines()
        .find(|line| line.starts_with("set-cookie: "))
        .unwrap()
        .trim_start_matches("set-cookie: ")
        .split(';')
        .next()
        .unwrap()
        .to_string()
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
    assert_eq!(version, 4);
    let (kind, body, origin): (String, String, String) = conn
        .query_row(
            "SELECT kind, body, origin FROM record WHERE id = 'n1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        (kind.as_str(), body.as_str(), origin.as_str()),
        ("note", "keep this note", "cli")
    );
    let cite: (String, String, i64) = conn
        .query_row(
            "SELECT path, key, start_line FROM record_cite WHERE record_id = 'n1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(cite, (String::new(), "fact".to_string(), 0));
}

// ---------------------------------------------------------------------------------------------
// Saves and resumes over HTTP

#[test]
fn an_edit_made_just_before_a_save_is_not_reported_as_a_change() {
    let shop = setup("fresh");
    let root = shop.root.to_str().unwrap().to_string();
    let file = shop.root.join("orders/submitOrder.ts");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        text.replace(
            "client.submit(order)",
            "client.submit(order) /* just now */",
        ),
    )
    .unwrap();

    let saved = save(
        &shop.service,
        json!({"path": root, "title": "Validate the cart total", "done": ["checked the total"]}),
    );
    let task = task_of(&saved);
    let before = body_of(&resume(&shop.service, &[("task", &task), ("path", &root)]));
    assert!(before.get("changed").is_none(), "{before}");

    // A later edit is reported, and only that file.
    fs::write(&file, format!("{text}// after the save\n")).unwrap();
    let after = body_of(&resume(&shop.service, &[("task", &task), ("path", &root)]));
    assert_eq!(
        after["changed"],
        json!([{"path": "orders/submitOrder.ts", "change": "edited"}]),
        "{after}"
    );
    fs::write(
        shop.root.join("orders/added.ts"),
        "export const added = 1;\n",
    )
    .unwrap();
    fs::remove_file(shop.root.join("legacy/submitOrder.ts")).unwrap();
    let after = body_of(&resume(&shop.service, &[("task", &task), ("path", &root)]));
    assert_eq!(
        after["changed"],
        json!([
            {"path": "legacy/submitOrder.ts", "change": "removed"},
            {"path": "orders/added.ts", "change": "added"},
            {"path": "orders/submitOrder.ts", "change": "edited"}
        ]),
        "{after}"
    );
}

/// The watcher notices the same edit a little later, so its own pass must not get in the way.
#[test]
fn a_save_at_any_moment_after_an_edit_finds_the_index_ready() {
    let shop = setup("moments");
    let root = shop.root.to_str().unwrap().to_string();
    let file = shop.root.join("orders/submitOrder.ts");
    let text = fs::read_to_string(&file).unwrap();
    for round in 0..16u64 {
        fs::write(&file, format!("{text}// round {round}\n")).unwrap();
        sleep(Duration::from_millis(round * 30));
        let saved = save(
            &shop.service,
            json!({"path": root, "title": "Round", "done": ["edited"]}),
        );
        let task = task_of(&saved);
        let body = body_of(&resume(&shop.service, &[("task", &task), ("path", &root)]));
        assert!(body.get("changed").is_none(), "round {round}: {body}");
    }
}

#[test]
fn tasks_are_private_to_their_project_and_resume_from_a_worktree() {
    let base = scratch("projects");
    let state = base.join("state");
    let root = copy_shop(&base, "shop");
    git(&root, &["init", "-q"]);
    git(&root, &["add", "-A"]);
    git(
        &root,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "-m",
            "init",
        ],
    );
    let fix = base.join("shop-fix");
    git(&root, &["worktree", "add", "-q", fix.to_str().unwrap()]);
    let other = copy_shop(&base, "other");

    let service = Service::start(&state);
    index_ready(&state, &root);
    index_ready(&state, &other);
    ready(&service, &root);
    ready(&service, &other);
    let root_text = root.to_str().unwrap();
    let other_text = other.to_str().unwrap();
    let fix_text = fix.to_str().unwrap();

    let task_a = task_of(&save(
        &service,
        json!({"path": root_text, "title": "Validate the cart total", "pending": ["write the total check"], "decisions": ["the total is computed on the server"]}),
    ));
    let task_b = task_of(&save(
        &service,
        json!({"path": other_text, "title": "Rename the warehouse table", "done": ["renamed the table"]}),
    ));

    let own = resume(&service, &[("task", &task_a), ("path", root_text)]);
    assert_eq!(own.status, 200, "{}", own.body);
    assert!(!own.body.contains("Rename the warehouse"), "{}", own.body);
    assert!(!own.body.contains("renamed the table"), "{}", own.body);

    let unknown = resume(&service, &[("task", "0123abcd"), ("path", root_text)]);
    let foreign = resume(&service, &[("task", &task_b), ("path", root_text)]);
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    assert!(unknown.body.contains("synapse tasks"), "{}", unknown.body);
    assert_eq!(foreign.status, 404, "{}", foreign.body);
    assert_eq!(unknown.body, foreign.body);
    let stolen = save(
        &service,
        json!({"path": root_text, "task": task_b, "done": ["took over"]}),
    );
    assert_eq!(stolen.status, 404, "{}", stolen.body);
    assert_eq!(stolen.body, unknown.body);

    // A Git worktree is the same project, so the task resumes from it.
    index_ready(&state, &fix);
    let from_worktree = body_of(&resume(&service, &[("task", &task_a), ("path", fix_text)]));
    assert_eq!(from_worktree["task"]["id"], task_a.as_str());
}

#[test]
fn both_routes_need_the_credential_and_a_session_save_needs_an_origin() {
    let shop = setup("auth");
    let root = shop.root.to_str().unwrap().to_string();
    let body = json!({"path": root, "title": "Auth", "done": ["x"]}).to_string();

    let anonymous = shop.service.post("/api/save", &[], &body);
    assert_eq!(anonymous.status, 401);
    let anonymous = shop.service.get(
        &target("/api/resume", &[("task", "0123abcd"), ("path", &root)]),
        &[],
    );
    assert_eq!(anonymous.status, 401);

    let cookie = session_cookie(&shop);
    let no_origin = shop
        .service
        .post("/api/save", &[("Cookie", &cookie)], &body);
    assert_eq!(no_origin.status, 403, "{}", no_origin.body);
    let origin = format!("http://127.0.0.1:{}", shop.service.port);
    let with_origin = shop.service.post(
        "/api/save",
        &[("Cookie", &cookie), ("Origin", &origin)],
        &body,
    );
    assert_eq!(with_origin.status, 200, "{}", with_origin.body);

    // Nothing lists tasks or personal notes over HTTP.
    for route in ["/api/tasks", "/api/personal", "/api/personal/notes"] {
        let listed = shop
            .service
            .get(route, &[("Authorization", &shop.service.bearer())]);
        assert_eq!(listed.status, 404, "{route}");
    }
}

#[test]
fn evidence_is_taken_as_it_is_now_or_refused_by_name_and_stores_nothing() {
    let shop = setup("evidence");
    let root = shop.root.to_str().unwrap().to_string();
    fs::write(shop.root.join(".env"), "TOKEN=not-for-agents\n").unwrap();
    fs::write(shop.base.join("outside.txt"), "outside\n").unwrap();

    let found = ok_json(
        &shop.service,
        "/api/find",
        &[("q", "submitOrder"), ("path", &root)],
    );
    let handle = first_handle(&found, "ts:orders/submitOrder#submitOrder");
    let task = task_of(&save(
        &shop.service,
        json!({"path": root, "title": "Submit orders", "evidence": [handle]}),
    ));

    // An edit above the fact moves it. The handle from before the edit still names it.
    let file = shop.root.join("orders/submitOrder.ts");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("// header\n{text}")).unwrap();
    let moved = save(
        &shop.service,
        json!({"path": root, "task": task, "evidence": [handle, "orders/index.ts:1-1"]}),
    );
    assert_eq!(moved.status, 200, "{}", moved.body);
    let stored = resume(&shop.service, &[("task", &task), ("path", &root)]);
    let stored = body_of(&stored);
    assert_eq!(
        stored["evidence"][0]["at"], "orders/submitOrder.ts:5-7",
        "{stored}"
    );
    assert_eq!(
        stored["evidence"][0]["key"],
        "ts:orders/submitOrder#submitOrder"
    );

    // Edit the fact's file after the save: its keyed fact is changed, the plain range is not.
    fs::write(&file, format!("// header\n{text}// tail\n")).unwrap();
    fs::remove_file(shop.root.join("orders/index.ts")).unwrap();
    let after = body_of(&resume(&shop.service, &[("task", &task), ("path", &root)]));
    assert_eq!(after["evidence"][0]["changed"], true, "{after}");
    assert!(after["evidence"][1].get("changed").is_none(), "{after}");
    assert_eq!(after["evidence"][1]["missing"], true, "{after}");
    assert_eq!(after["evidence"][1]["at"], "orders/index.ts:1-1", "{after}");
    assert!(after["evidence"][1].get("handle").is_none(), "{after}");
    assert_eq!(after["changed"][0]["change"], "removed", "{after}");

    // Refused evidence is named, and the save stores nothing.
    let saves_before = after["task"]["saves"].as_u64().unwrap();
    let refusals = [
        (".env:1-1", 400),
        ("../outside.txt:1-1", 400),
        ("orders/submitOrder.ts:4-99", 400),
        ("0123456789ab", 410),
    ];
    for (entry, status) in refusals {
        let refused = save(
            &shop.service,
            json!({"path": root, "task": task, "done": ["x"], "evidence": [entry]}),
        );
        assert_eq!(refused.status, status, "{entry}: {}", refused.body);
        assert!(refused.body.contains(entry), "{entry}: {}", refused.body);
    }
    let still = body_of(&resume(&shop.service, &[("task", &task), ("path", &root)]));
    assert_eq!(still["task"]["saves"].as_u64().unwrap(), saves_before);
}

#[test]
fn bad_saves_are_refused_and_store_nothing() {
    let shop = setup("limits");
    let root = shop.root.to_str().unwrap().to_string();
    let task = task_of(&save(
        &shop.service,
        json!({"path": root, "title": "Limits", "done": ["one"]}),
    ));
    let long_title = "t".repeat(201);
    let cases = [
        json!({"path": root, "task": task, "title": long_title}),
        json!({"path": root, "task": task, "title": "two\nlines"}),
        json!({"path": root, "task": task, "done": vec!["x"; 51]}),
        json!({"path": root, "task": task, "done": ["x".repeat(1001)]}),
        json!({"path": root, "task": task, "done": ["   "]}),
        json!({"path": root, "task": task, "done": ["x"], "by": "y".repeat(65)}),
        json!({"path": root, "task": task, "limit": 3, "done": ["x"]}),
        json!({"path": root, "task": task, "done": "one"}),
        json!({"path": root, "task": task}),
        json!({"path": "relative/path", "task": task, "done": ["x"]}),
        json!({"path": root, "title": "a new task", "done": ["x"], "by": "two\nlines"}),
    ];
    for case in cases {
        let reply = save(&shop.service, case.clone());
        assert_eq!(reply.status, 400, "{case}: {}", reply.body);
    }
    let answer = body_of(&resume(&shop.service, &[("task", &task), ("path", &root)]));
    assert_eq!(answer["task"]["saves"], 1, "{answer}");
    assert_eq!(answer["task"]["title"], "Limits", "{answer}");
    // The refused save with a new title did not start a task either.
    assert_eq!(cli_ok(&shop.state, &["tasks"]).lines().count(), 1);
}

#[test]
fn a_small_budget_cuts_from_the_end_and_an_impossible_one_says_what_it_needs() {
    let shop = setup("budget");
    let root = shop.root.to_str().unwrap().to_string();
    let decisions: Vec<String> = (0..40)
        .map(|number| format!("decision {number}: {}", "word ".repeat(20)))
        .collect();
    let task = task_of(&save(
        &shop.service,
        json!({"path": root, "title": "Budget", "pending": ["the pending item"], "decisions": decisions}),
    ));

    let small = body_of(&resume(
        &shop.service,
        &[("task", &task), ("path", &root), ("budget", "300")],
    ));
    let shown = small["decisions"].as_array().map_or(0, Vec::len);
    assert!(shown > 0 && shown < 40, "{small}");
    assert_eq!(small["omitted"]["decisions"], 40 - shown, "{small}");
    assert_eq!(small["pending"][0], "the pending item", "{small}");
    assert!(small["cost"]["tokens"].as_u64().unwrap() <= 300, "{small}");

    let tiny = resume(
        &shop.service,
        &[("task", &task), ("path", &root), ("budget", "5")],
    );
    assert_eq!(tiny.status, 422, "{}", tiny.body);
    let needed: Value = serde_json::from_str(&tiny.body).unwrap();
    assert!(needed["needed"].as_u64().unwrap() > 5, "{}", tiny.body);
}

// ---------------------------------------------------------------------------------------------
// MCP, the CLI and the direct commands

/// The MCP adapter as a child process, one request at a time over stdin and stdout.
struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Mcp {
    /// A client that has said who it is in `initialize`.
    fn client(state: &Path, name: &str) -> Mcp {
        let mut child = Command::new(BIN)
            .arg("--state-dir")
            .arg(state)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut mcp = Mcp {
            child,
            stdin,
            stdout,
        };
        let reply = mcp.request(
            0,
            "initialize",
            json!({"protocolVersion": "2025-06-18", "clientInfo": {"name": name}}),
        );
        assert_eq!(reply["result"]["serverInfo"]["name"], "synapse");
        mcp
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        writeln!(
            self.stdin,
            "{}",
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
        )
        .unwrap();
        self.stdin.flush().unwrap();
        let mut reply = String::new();
        self.stdout.read_line(&mut reply).unwrap();
        serde_json::from_str(&reply).expect("a JSON-RPC line on stdout")
    }

    /// The text of a successful tool call, parsed as JSON.
    fn tool(&mut self, id: u64, name: &str, arguments: Value) -> Value {
        let reply = self.request(
            id,
            "tools/call",
            json!({"name": name, "arguments": arguments}),
        );
        assert_eq!(reply["result"]["isError"], false, "{name}: {reply}");
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str(text).unwrap()
    }

    fn tool_text(&mut self, id: u64, name: &str, arguments: Value) -> String {
        let reply = self.request(
            id,
            "tools/call",
            json!({"name": name, "arguments": arguments}),
        );
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_save_over_mcp_resumes_for_another_client_with_what_changed() {
    let shop = setup("handoff");
    let root = shop.root.to_str().unwrap().to_string();
    let found = ok_json(
        &shop.service,
        "/api/find",
        &[("q", "submitOrder"), ("path", &root)],
    );
    let handle = first_handle(&found, "ts:orders/submitOrder#submitOrder");

    let mut codex = Mcp::client(&shop.state, "codex-test");
    let saved = codex.tool(
        1,
        "save",
        json!({
            "path": root,
            "title": "Validate the cart total",
            "done": ["read the order flow"],
            "pending": ["write the total check"],
            "questions": ["round before or after tax?"],
            "decisions": ["the total is computed on the server"],
            "evidence": [handle, "orders/index.ts:1-1"],
        }),
    );
    let task = saved["task"].as_str().unwrap().to_string();

    let file = shop.root.join("orders/submitOrder.ts");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("// header\n{text}")).unwrap();

    let mut claude = Mcp::client(&shop.state, "claude-test");
    let answer = claude.tool(2, "resume", json!({"task": task, "path": root}));
    assert_eq!(answer["task"]["by"], "codex-test", "{answer}");
    assert_eq!(
        answer["pending"],
        json!(["write the total check"]),
        "{answer}"
    );
    assert_eq!(
        answer["questions"],
        json!(["round before or after tax?"]),
        "{answer}"
    );
    assert_eq!(
        answer["decisions"],
        json!([{"text": "the total is computed on the server", "by": "codex-test"}]),
        "{answer}"
    );
    assert_eq!(
        answer["done"],
        json!([{"text": "read the order flow", "by": "codex-test"}]),
        "{answer}"
    );
    assert_eq!(
        answer["changed"],
        json!([{"path": "orders/submitOrder.ts", "change": "edited"}]),
        "{answer}"
    );
    assert_eq!(
        answer["evidence"][0]["at"], "orders/submitOrder.ts:5-7",
        "{answer}"
    );
    assert_eq!(answer["evidence"][0]["changed"], true, "{answer}");
    let opened = answer["evidence"][0]["handle"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(answer["evidence"][1].get("changed").is_none(), "{answer}");
    assert!(answer["evidence"][1].get("handle").is_some(), "{answer}");

    let source = claude.tool(3, "expand", json!({"handle": opened}));
    assert!(source["source"]
        .as_str()
        .unwrap()
        .contains("client.submit(order)"));

    // The other way: claude saves, codex resumes and sees the decisions of both saves.
    claude.tool(
        4,
        "save",
        json!({"path": root, "task": task, "decisions": ["keep the old endpoint for now"]}),
    );
    let both = codex.tool(5, "resume", json!({"task": task, "path": root}));
    assert_eq!(both["task"]["by"], "claude-test", "{both}");
    assert_eq!(
        both["decisions"],
        json!([
            {"text": "keep the old endpoint for now", "by": "claude-test"},
            {"text": "the total is computed on the server", "by": "codex-test"}
        ]),
        "{both}"
    );
}

#[test]
fn http_the_cli_and_mcp_return_the_same_resume_body() {
    let shop = setup("bodies");
    let root = shop.root.to_str().unwrap().to_string();
    let found = ok_json(
        &shop.service,
        "/api/find",
        &[("q", "submitOrder"), ("path", &root)],
    );
    let handle = first_handle(&found, "ts:orders/submitOrder#submitOrder");
    let task = task_of(&save(
        &shop.service,
        json!({"path": root, "title": "Same body", "pending": ["one"], "done": ["two"],
               "evidence": [handle, "orders/index.ts:1-1"]}),
    ));

    // The latest save carries the pending work and the evidence; the first save's done items stay.
    let saved = cli_ok(
        &shop.state,
        &[
            "save",
            "--task",
            &task,
            "--done",
            "three",
            "--pending",
            "one",
            "--evidence",
            "orders/index.ts:1-1",
            "--path",
            &root,
        ],
    );
    assert_eq!(
        saved.trim(),
        format!("saved {task}, resume with: synapse resume {task}")
    );

    for budget in [None, Some("400")] {
        let mut params = vec![("task", task.as_str()), ("path", root.as_str())];
        let mut args = vec!["resume", task.as_str(), "--path", root.as_str(), "--json"];
        let mut arguments = json!({"task": task, "path": root});
        if let Some(budget) = budget {
            params.push(("budget", budget));
            args.extend(["--budget", budget]);
            arguments["budget"] = json!(400);
        }
        let http = resume(&shop.service, &params);
        assert_eq!(http.status, 200, "{}", http.body);
        assert_eq!(cli_ok(&shop.state, &args).trim_end(), http.body, "CLI");
        let mut mcp = Mcp::client(&shop.state, "codex-test");
        let text = mcp.tool_text(1, "resume", arguments);
        assert_eq!(text, http.body, "MCP");
    }

    let text = cli_ok(&shop.state, &["resume", &task, "--path", &root]);
    assert!(text.starts_with("Same body ("), "{text}");
    assert!(text.contains("\npending:\n  one\n"), "{text}");
    assert!(
        text.contains("done:\n  three (cli)\n  two (unknown)\n"),
        "{text}"
    );
    assert!(
        text.contains("evidence:\n  orders/index.ts:1-1  handle "),
        "{text}"
    );
}

#[test]
fn personal_notes_reach_a_task_only_when_it_shares_them() {
    let shop = setup("personal");
    let root = shop.root.to_str().unwrap().to_string();
    let task = task_of(&save(
        &shop.service,
        json!({"path": root, "title": "Private", "done": ["checked"]}),
    ));

    let id = cli_ok(&shop.state, &["personal", "add", "my own remark"]);
    let id = id.trim();
    let hidden = body_of(&resume(&shop.service, &[("task", &task), ("path", &root)]));
    assert!(hidden.get("personal").is_none(), "{hidden}");

    cli_ok(&shop.state, &["personal", "share", &task]);
    let shared = body_of(&resume(&shop.service, &[("task", &task), ("path", &root)]));
    assert_eq!(shared["personal"], json!(["my own remark"]), "{shared}");

    cli_ok(&shop.state, &["personal", "unshare", &task]);
    let unshared = body_of(&resume(&shop.service, &[("task", &task), ("path", &root)]));
    assert!(unshared.get("personal").is_none(), "{unshared}");

    let listed = cli_ok(&shop.state, &["personal", "list"]);
    assert_eq!(listed.trim(), format!("{id}\tmy own remark"));
    cli_ok(&shop.state, &["personal", "forget", id]);
    assert_eq!(cli_ok(&shop.state, &["personal", "list"]), "");

    let mut mcp = Mcp::client(&shop.state, "codex-test");
    let tools = mcp.request(1, "tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["find", "explore", "impact", "context", "expand", "save", "resume"]
    );
}

#[test]
fn an_unknown_task_is_an_error_for_the_direct_commands() {
    let shop = setup("unknown");
    for args in [
        vec!["forget", "0123abcd"],
        vec!["personal", "share", "0123abcd"],
        vec!["personal", "unshare", "0123abcd"],
    ] {
        let output = cli(&shop.state, &args);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("no such task"));
    }
}

#[test]
fn a_rebuild_keeps_tasks_and_forget_removes_every_row() {
    let shop = setup("forget");
    let root = shop.root.to_str().unwrap().to_string();
    let found = ok_json(
        &shop.service,
        "/api/find",
        &[("q", "submitOrder"), ("path", &root)],
    );
    let handle = first_handle(&found, "ts:orders/submitOrder#submitOrder");
    let task = task_of(&save(
        &shop.service,
        json!({"path": root, "title": "Rebuild me", "pending": ["p"], "questions": ["q"],
               "decisions": ["d"], "done": ["x"], "evidence": [handle, "orders/index.ts:1-1"]}),
    ));
    let other = task_of(&save(
        &shop.service,
        json!({"path": root, "title": "Keep me", "done": ["kept"]}),
    ));

    cli_ok(&shop.state, &["rebuild", &root]);
    let after = body_of(&resume(&shop.service, &[("task", &task), ("path", &root)]));
    assert!(after.get("changed").is_none(), "{after}");
    assert_eq!(after["task"]["title"], "Rebuild me");

    let listed = cli_ok(&shop.state, &["tasks"]);
    assert!(
        listed.contains(&format!("{task}\topen\t1\tRebuild me\t")),
        "{listed}"
    );

    cli_ok(
        &shop.state,
        &["save", "--task", &task, "--close", "--path", &root],
    );
    let closed = cli_ok(&shop.state, &["resume", &task, "--path", &root]);
    assert!(closed.starts_with("Rebuild me ("), "{closed}");
    assert!(closed.contains(", closed, 2 saves,"), "{closed}");

    cli_ok(&shop.state, &["forget", &task]);
    let gone = resume(&shop.service, &[("task", &task), ("path", &root)]);
    assert_eq!(gone.status, 404, "{}", gone.body);
    assert_eq!(cli_ok(&shop.state, &["tasks"]).matches(&other).count(), 1);

    let db = Connection::open(shop.state.join("synapse.db")).unwrap();
    for (sql, what) in [
        ("SELECT COUNT(*) FROM task WHERE id = ?1", "task"),
        (
            "SELECT COUNT(*) FROM handover WHERE task_id = ?1",
            "handover",
        ),
        (
            "SELECT COUNT(*) FROM task_file WHERE task_id = ?1",
            "task_file",
        ),
    ] {
        let count: i64 = db.query_row(sql, [&task], |row| row.get(0)).unwrap();
        assert_eq!(count, 0, "{what} rows of the forgotten task");
    }
    let orphans: i64 = db
        .query_row(
            "SELECT (SELECT COUNT(*) FROM handover_item WHERE handover_id NOT IN (SELECT id FROM handover)) \
             + (SELECT COUNT(*) FROM handover_evidence WHERE handover_id NOT IN (SELECT id FROM handover))",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(orphans, 0);
}
