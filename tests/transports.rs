//! The three transports answer the same bodies: HTTP, `synapse ... --json` and the MCP adapter.
//! Each runs against a real `synapse serve` process on a scratch state directory.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_synapse");
static NEXT: AtomicU32 = AtomicU32::new(0);

/// A query: tool name, route, HTTP parameters, and the CLI arguments that ask the same.
type Case<'a> = (&'a str, &'a str, Vec<(&'a str, &'a str)>, Vec<&'a str>);

fn scratch(name: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("transports-{name}-{}-{n}", std::process::id()));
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

/// A copy of the shop fixture, registered and indexed through the state directory.
fn shop(base: &Path) -> PathBuf {
    let root = base.join("shop");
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
        let mut request = format!(
            "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n",
            self.port
        );
        for (name, value) in headers {
            request += &format!("{name}: {value}\r\n");
        }
        request += "\r\n";
        send(self.port, &request)
    }

    fn stop(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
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

fn send(port: u16, request: &str) -> Reply {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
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

/// The MCP adapter as a child process, one request at a time over stdin and stdout.
struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Mcp {
    fn start(state: &Path) -> Mcp {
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
        Mcp {
            child,
            stdin,
            stdout,
        }
    }

    fn raw(&mut self, line: &str) -> Value {
        writeln!(self.stdin, "{line}").unwrap();
        self.stdin.flush().unwrap();
        let mut reply = String::new();
        self.stdout.read_line(&mut reply).unwrap();
        serde_json::from_str(&reply).expect("a JSON-RPC line on stdout")
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.raw(
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string(),
        )
    }

    fn tool(&mut self, id: u64, name: &str, arguments: Value) -> Value {
        self.request(
            id,
            "tools/call",
            json!({"name": name, "arguments": arguments}),
        )
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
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

// ---------------------------------------------------------------------------------------------
// Bodies

#[test]
fn http_cli_and_mcp_bodies_are_equal_for_every_query() {
    let base = scratch("bodies");
    let state = base.join("state");
    let root = shop(&base);
    let service = Service::start(&state);
    index_ready(&state, &root);
    ready(&service, &root);
    let root_text = root.to_str().unwrap();
    let bearer = service.bearer();
    let auth = [("Authorization", bearer.as_str())];

    let queries: Vec<Case> = vec![
        (
            "find",
            "/api/find",
            vec![("q", "submitOrder"), ("budget", "4000")],
            vec!["submitOrder", "--budget", "4000"],
        ),
        (
            "explore",
            "/api/explore",
            vec![
                ("q", "ts:web/src/checkout/CheckoutForm#CheckoutForm"),
                ("depth", "3"),
            ],
            vec![
                "ts:web/src/checkout/CheckoutForm#CheckoutForm",
                "--depth",
                "3",
            ],
        ),
        (
            "impact",
            "/api/impact",
            vec![("q", "ts:api/client#client"), ("budget", "20000")],
            vec!["ts:api/client#client", "--budget", "20000"],
        ),
        (
            "context",
            "/api/context",
            vec![("q", "submit order form"), ("budget", "3000")],
            vec!["submit order form", "--budget", "3000"],
        ),
    ];
    let mut bodies = Vec::new();
    for (name, route, mut params, args) in queries {
        params.push(("path", root_text));
        let http = service.get(&target(route, &params), &auth);
        assert_eq!(http.status, 200, "{name}: {}", http.body);

        let mut argv: Vec<&str> = vec![name];
        argv.extend(args.iter().copied());
        argv.extend(["--path", root_text, "--json"]);
        let json_out = cli_ok(&state, &argv);
        assert_eq!(
            json_out.trim_end(),
            http.body,
            "{name}: --json differs from HTTP"
        );

        let mut mcp = Mcp::start(&state);
        let mut arguments = json!({"q": params[0].1, "path": root_text});
        if let Some(depth) = params.iter().find(|(key, _)| *key == "depth") {
            arguments["depth"] = json!(depth.1.parse::<u64>().unwrap());
        }
        if let Some(budget) = params.iter().find(|(key, _)| *key == "budget") {
            arguments["budget"] = json!(budget.1.parse::<u64>().unwrap());
        }
        let reply = mcp.tool(1, name, arguments);
        assert_eq!(reply["result"]["isError"], false, "{name}: {reply}");
        assert_eq!(
            reply["result"]["content"][0]["text"],
            http.body.as_str(),
            "{name}: MCP differs from HTTP"
        );
        bodies.push(http.body);
    }

    // The handle from find expands the same way on every transport.
    let found: Value = serde_json::from_str(&bodies[0]).unwrap();
    let handle = first_handle(&found, "ts:orders/submitOrder#submitOrder");
    let http = service.get(&target("/api/expand", &[("handle", &handle)]), &auth);
    assert_eq!(http.status, 200, "{}", http.body);
    let json_out = cli_ok(&state, &["expand", &handle, "--json"]);
    assert_eq!(
        json_out.trim_end(),
        http.body,
        "expand: --json differs from HTTP"
    );
    let mut mcp = Mcp::start(&state);
    let reply = mcp.tool(2, "expand", json!({"handle": handle}));
    assert_eq!(
        reply["result"]["content"][0]["text"],
        http.body.as_str(),
        "expand: MCP differs from HTTP"
    );
}

// ---------------------------------------------------------------------------------------------
// Authentication and handles

#[test]
fn api_without_a_credential_is_401_and_handles_are_refused_when_unknown_or_foreign() {
    let base = scratch("auth");
    let state = base.join("state");
    let root = shop(&base);
    let service = Service::start(&state);
    index_ready(&state, &root);
    ready(&service, &root);
    let root_text = root.to_str().unwrap();

    let anonymous = service.get(
        &target("/api/find", &[("q", "submitOrder"), ("path", root_text)]),
        &[],
    );
    assert_eq!(anonymous.status, 401);

    let bearer = service.bearer();
    let found = ok_json(
        &service,
        "/api/find",
        &[("q", "submitOrder"), ("path", root_text)],
    );
    let handle = first_handle(&found, "ts:orders/submitOrder#submitOrder");

    let unknown = service.get(
        &target("/api/expand", &[("handle", "0123456789ab")]),
        &[("Authorization", &bearer)],
    );
    assert_eq!(unknown.status, 410);

    // A browser session is another principal: its handles do not open with the credential.
    let url = cli_ok(&state, &["login"]);
    let code = url.trim().rsplit("code=").next().unwrap().to_string();
    let login = service.get(&target("/login", &[("code", &code)]), &[]);
    assert_eq!(login.status, 303);
    let cookie = login
        .head
        .lines()
        .find(|line| line.starts_with("set-cookie: "))
        .unwrap()
        .trim_start_matches("set-cookie: ")
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let session_find = service.get(
        &target("/api/find", &[("q", "submitOrder"), ("path", root_text)]),
        &[("Cookie", &cookie)],
    );
    assert_eq!(session_find.status, 200);
    let session_handle = first_handle(
        &serde_json::from_str(&session_find.body).unwrap(),
        "ts:orders/submitOrder#submitOrder",
    );
    let foreign = service.get(
        &target("/api/expand", &[("handle", &session_handle)]),
        &[("Authorization", &bearer)],
    );
    assert_eq!(
        foreign.status, 410,
        "a session's handle is refused for the credential"
    );
    let own = service.get(
        &target("/api/expand", &[("handle", &session_handle)]),
        &[("Cookie", &cookie)],
    );
    assert_eq!(own.status, 200, "the session's own handle still opens");

    // Resetting the credential ends the old bearer, and handles made with it.
    cli_ok(&state, &["reset-credential"]);
    let old = service.get(
        &target("/api/expand", &[("handle", &handle)]),
        &[("Authorization", &bearer)],
    );
    assert_eq!(
        old.status, 401,
        "the old credential no longer authenticates"
    );
    let new_bearer = service.bearer();
    assert_ne!(new_bearer, bearer);
    let stale = service.get(
        &target("/api/expand", &[("handle", &handle)]),
        &[("Authorization", &new_bearer)],
    );
    assert_eq!(
        stale.status, 410,
        "handles from the old credential are refused"
    );
}

#[test]
fn a_handle_is_refused_after_an_edit_as_stale() {
    let base = scratch("edit");
    let state = base.join("state");
    let root = shop(&base);
    let service = Service::start(&state);
    index_ready(&state, &root);
    ready(&service, &root);
    let root_text = root.to_str().unwrap();

    let found = ok_json(
        &service,
        "/api/find",
        &[("q", "submitOrder"), ("path", root_text)],
    );
    let before = found["snapshot"].as_str().unwrap().to_string();
    let handle = first_handle(&found, "ts:orders/submitOrder#submitOrder");

    let file = root.join("orders/submitOrder.ts");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        text.replace("client.submit(order)", "client.submit(order) /* edited */"),
    )
    .unwrap();
    wait_until("a new snapshot", || {
        ok_json(
            &service,
            "/api/find",
            &[("q", "submitOrder"), ("path", root_text)],
        )["snapshot"]
            .as_str()
            != Some(before.as_str())
    });

    let bearer = service.bearer();
    let reply = service.get(
        &target("/api/expand", &[("handle", &handle)]),
        &[("Authorization", &bearer)],
    );
    assert_eq!(reply.status, 409, "{}", reply.body);
    assert!(reply.body.contains("stale snapshot"));
}

#[cfg(unix)]
#[test]
fn a_symlink_swapped_in_for_an_indexed_file_is_refused() {
    let base = scratch("symlink");
    let state = base.join("state");
    let root = shop(&base);
    let service = Service::start(&state);
    index_ready(&state, &root);
    ready(&service, &root);
    let root_text = root.to_str().unwrap();

    let found = ok_json(
        &service,
        "/api/find",
        &[("q", "submitOrder"), ("path", root_text)],
    );
    let handle = first_handle(&found, "ts:orders/submitOrder#submitOrder");

    let secret = base.join("outside-secret.txt");
    fs::write(&secret, "outside text that must never be read\n").unwrap();
    let file = root.join("orders/submitOrder.ts");
    fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(&secret, &file).unwrap();

    let bearer = service.bearer();
    let reply = service.get(
        &target("/api/expand", &[("handle", &handle)]),
        &[("Authorization", &bearer)],
    );
    // 409 when the watcher has already dropped the file from the index.
    assert!(
        reply.status == 403 || reply.status == 409,
        "status {}: {}",
        reply.status,
        reply.body
    );
    assert!(
        !reply.body.contains("outside text"),
        "outside content was read"
    );
}

#[test]
fn the_cli_prints_text_and_errors_that_say_what_to_do() {
    let base = scratch("text");
    let state = base.join("state");
    let root = shop(&base);
    let service = Service::start(&state);
    index_ready(&state, &root);
    ready(&service, &root);
    let root_text = root.to_str().unwrap();

    let text = cli_ok(
        &state,
        &["impact", "ts:api/client#client", "--path", root_text],
    );
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].starts_with("hint: "), "{text}");
    assert!(lines.contains(&"used in orders/submitOrder.ts:5"), "{text}");
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("constant ts:api/client#client  api/client.ts:")),
        "{text}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("  ") && line.contains(" via references  ")),
        "{text}"
    );
    assert!(lines.last().unwrap().starts_with("omitted: "), "{text}");

    cli_ok(&state, &["init", root_text, "--workspace", "second"]);
    let asked = ["find", "submitOrder", "--path", root_text];
    let output = cli(&state, &asked);
    assert_eq!(output.status.code(), Some(1));
    let reason = String::from_utf8(output.stderr).unwrap();
    assert!(reason.contains("(name one: main, second)"), "{reason}");
    let named = cli_ok(&state, &[&asked[..], &["--workspace", "main"]].concat());
    assert!(
        named.contains("ts:orders/submitOrder#submitOrder"),
        "{named}"
    );

    // MCP passes the same reasons on, and does not drop an argument it cannot use.
    let mut mcp = Mcp::start(&state);
    for (arguments, expected) in [
        (
            json!({"q": "x", "path": root_text}),
            "name one: main, second",
        ),
        (
            json!({"q": "x", "path": root_text, "budget": "lots"}),
            "budget must be",
        ),
        (
            json!({"q": "x", "path": root_text, "budget": [1]}),
            "budget must be",
        ),
        (
            json!({"q": "x", "path": root_text, "limit": 3}),
            "unknown argument limit",
        ),
        (json!({"path": root_text}), "q is required"),
        (json!({"q": "x"}), "not registered"),
    ] {
        let reply = mcp.tool(1, "find", arguments);
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(expected), "{expected}: {text}");
    }
}

// ---------------------------------------------------------------------------------------------
// MCP and stopped service

#[test]
fn mcp_handshake_unknown_method_and_malformed_lines() {
    let base = scratch("mcp");
    let state = base.join("state");
    let mut mcp = Mcp::start(&state);

    let newest = mcp.request(1, "initialize", json!({"protocolVersion": "1999-01-01"}));
    assert_eq!(newest["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(newest["result"]["serverInfo"]["name"], "synapse");
    let echoed = mcp.request(2, "initialize", json!({"protocolVersion": "2025-06-18"}));
    assert_eq!(echoed["result"]["protocolVersion"], "2025-06-18");

    // A notification gets no reply, so the next line answered is the ping.
    writeln!(
        mcp.stdin,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .unwrap();
    let pong = mcp.request(3, "ping", json!({}));
    assert_eq!(pong["id"], 3);
    assert_eq!(pong["result"], json!({}));

    let tools = mcp.request(4, "tools/list", json!({}));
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

    let unknown = mcp.request(5, "resources/list", json!({}));
    assert_eq!(unknown["error"]["code"], -32601);
    assert_eq!(unknown["id"], 5);

    let malformed = mcp.raw("{not json");
    assert_eq!(malformed["error"]["code"], -32700);
    assert_eq!(malformed["id"], Value::Null);
    let batch = mcp.raw(r#"[{"jsonrpc":"2.0","id":6,"method":"ping"}]"#);
    assert_eq!(batch["error"]["code"], -32600);
}

#[test]
fn a_stopped_service_is_an_error_for_cli_and_mcp() {
    let base = scratch("stopped");
    let state = base.join("state");
    let root = shop(&base);
    let mut service = Service::start(&state);
    index_ready(&state, &root);
    ready(&service, &root);
    service.stop();

    let output = cli(
        &state,
        &["find", "submitOrder", "--path", root.to_str().unwrap()],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("the service is not running"));
    assert!(output.stdout.is_empty());

    let mut mcp = Mcp::start(&state);
    let reply = mcp.tool(
        1,
        "find",
        json!({"q": "submitOrder", "path": root.to_str().unwrap()}),
    );
    assert_eq!(reply["result"]["isError"], true);
    assert!(reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("the service is not running"));
}
