use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_synapse");
static NEXT: AtomicU32 = AtomicU32::new(0);

fn scratch(name: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("api-{name}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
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

    fn call(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Reply {
        call(self.port, method, path, headers, body)
    }

    #[cfg(unix)]
    fn wait_exit(&mut self) -> std::process::ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "service did not exit");
            sleep(Duration::from_millis(20));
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

fn call(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Reply {
    let mut request = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    if !headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("host"))
    {
        request += &format!("Host: 127.0.0.1:{port}\r\n");
    }
    for (name, value) in headers {
        request += &format!("{name}: {value}\r\n");
    }
    if !body.is_empty() {
        request += &format!("Content-Length: {}\r\n", body.len());
    }
    request += "\r\n";
    request += body;
    send(port, &request)
}

fn login_code(state: &Path) -> String {
    let url = cli_ok(state, &["login"]);
    url.trim().rsplit("code=").next().unwrap().to_string()
}

fn session_cookie(reply: &Reply) -> String {
    let line = reply
        .head
        .lines()
        .find(|line| line.starts_with("set-cookie: "))
        .expect("set-cookie header");
    let value = line.trim_start_matches("set-cookie: ");
    value
        .split(';')
        .next()
        .unwrap()
        .trim_start_matches("synapse_session=")
        .to_string()
}

fn cookie(session: &str) -> String {
    format!("synapse_session={session}")
}

#[test]
fn host_is_checked_before_anything_else() {
    let base = scratch("host");
    let state = base.join("state");
    cli_ok(&state, &["status"]);
    let service = Service::start(&state);
    let bearer = service.bearer();
    let evil = [("Host", "evil.test"), ("Authorization", bearer.as_str())];
    assert_eq!(service.call("GET", "/", &evil[..1], "").status, 403);
    assert_eq!(service.call("GET", "/api/status", &evil, "").status, 403);
    let missing_host = send(service.port, "GET / HTTP/1.1\r\nConnection: close\r\n\r\n");
    assert_eq!(missing_host.status, 403);
    assert_eq!(
        service
            .call("GET", "/", &[("Host", "localhost:1")], "")
            .status,
        403
    );
    let localhost = format!("localhost:{}", service.port);
    assert_eq!(
        service
            .call("GET", "/", &[("Host", localhost.as_str())], "")
            .status,
        200
    );
}

#[test]
fn origin_must_match_the_host() {
    let base = scratch("origin");
    let state = base.join("state");
    cli_ok(&state, &["status"]);
    let service = Service::start(&state);
    let bearer = service.bearer();
    let own = format!("http://127.0.0.1:{}", service.port);
    let foreign = [
        ("Authorization", bearer.as_str()),
        ("Origin", "http://evil.test"),
    ];
    assert_eq!(service.call("GET", "/api/status", &foreign, "").status, 403);
    let null = [("Authorization", bearer.as_str()), ("Origin", "null")];
    assert_eq!(service.call("GET", "/api/status", &null, "").status, 403);
    let matching = [("Authorization", bearer.as_str()), ("Origin", own.as_str())];
    assert_eq!(
        service.call("GET", "/api/status", &matching, "").status,
        200
    );
}

#[test]
fn api_requires_a_credential_with_one_constant_body() {
    let base = scratch("auth");
    let state = base.join("state");
    let shop = base.join("shop");
    fs::create_dir_all(&shop).unwrap();
    cli_ok(
        &state,
        &["init", shop.to_str().unwrap(), "--workspace", "secret-ws"],
    );
    let service = Service::start(&state);

    let known = service.call("GET", "/api/status", &[], "");
    let unknown = service.call("GET", "/api/nope", &[], "");
    let wrong = service.call(
        "GET",
        "/api/status",
        &[("Authorization", "Bearer wrong")],
        "",
    );
    let empty = service.call("GET", "/api/status", &[("Authorization", "Bearer ")], "");
    for reply in [&known, &unknown, &wrong, &empty] {
        assert_eq!(reply.status, 401);
        assert_eq!(reply.body, "unauthorized\n");
        assert!(!reply.body.contains("secret-ws"));
        assert!(!reply.body.contains("shop"));
    }
    let bearer = service.bearer();
    let authed = service.call(
        "GET",
        "/api/nope",
        &[("Authorization", bearer.as_str())],
        "",
    );
    assert_eq!(authed.status, 404);
}

#[test]
fn status_lists_checkouts_with_security_headers() {
    let base = scratch("status");
    let state = base.join("state");
    let shop = base.join("shop");
    fs::create_dir_all(&shop).unwrap();
    cli_ok(
        &state,
        &["init", shop.to_str().unwrap(), "--workspace", "main"],
    );
    let service = Service::start(&state);
    let bearer = service.bearer();
    let reply = service.call(
        "GET",
        "/api/status",
        &[("Authorization", bearer.as_str())],
        "",
    );
    assert_eq!(reply.status, 200);
    assert!(reply.head.contains("cache-control: no-store"));
    assert!(reply.head.contains("referrer-policy: no-referrer"));
    assert!(reply.head.contains("x-content-type-options: nosniff"));
    let json: Value = serde_json::from_str(&reply.body).unwrap();
    let checkouts = json["checkouts"].as_array().unwrap();
    assert_eq!(checkouts.len(), 1);
    assert_eq!(checkouts[0]["workspace"], "main");
    assert_eq!(
        checkouts[0]["root"].as_str().unwrap(),
        fs::canonicalize(&shop).unwrap().to_str().unwrap()
    );
}

#[test]
fn login_code_is_single_use_expires_and_sets_a_strict_cookie() {
    let base = scratch("login");
    let state = base.join("state");
    fs::create_dir_all(&state).unwrap();
    let not_running = cli(&state, &["login"]);
    assert_eq!(not_running.status.code(), Some(1));
    let service = Service::start(&state);

    let code = login_code(&state);
    let first = service.call("GET", &format!("/login?code={code}"), &[], "");
    assert_eq!(first.status, 303);
    assert!(first.head.contains("location: /"));
    assert!(first.head.contains("httponly"));
    assert!(first.head.contains("samesite=strict"));
    assert!(first.head.contains("path=/"));
    assert!(first.head.contains("max-age=28800"));
    let session = session_cookie(&first);
    let cookie_header = cookie(&session);
    let with_cookie = service.call(
        "GET",
        "/api/status",
        &[("Cookie", cookie_header.as_str())],
        "",
    );
    assert_eq!(with_cookie.status, 200);

    let reused = service.call("GET", &format!("/login?code={code}"), &[], "");
    assert_eq!(reused.status, 401);
    assert_eq!(
        service.call("GET", "/login?code=bogus", &[], "").status,
        401
    );

    let stale = login_code(&state);
    let conn = Connection::open(state.join("synapse.db")).unwrap();
    conn.execute(
        "UPDATE browser_token SET expires_at = 0 WHERE kind = 'code'",
        [],
    )
    .unwrap();
    drop(conn);
    let expired = service.call("GET", &format!("/login?code={stale}"), &[], "");
    assert_eq!(expired.status, 401);
}

#[test]
fn cookie_writes_need_an_origin_but_bearer_writes_do_not() {
    let base = scratch("cookie-write");
    let state = base.join("state");
    fs::create_dir_all(&state).unwrap();
    let service = Service::start(&state);
    let session = session_cookie(&service.call(
        "GET",
        &format!("/login?code={}", login_code(&state)),
        &[],
        "",
    ));
    let other = base.join("other");
    fs::create_dir_all(&other).unwrap();
    let body = format!(
        "{{\"root\":{:?},\"workspace\":\"web\"}}",
        other.to_str().unwrap()
    );
    let cookie_header = cookie(&session);
    let without_origin = [("Cookie", cookie_header.as_str())];
    assert_eq!(
        service
            .call("POST", "/api/checkouts", &without_origin, &body)
            .status,
        403
    );
    let origin = format!("http://127.0.0.1:{}", service.port);
    let with_origin = [
        ("Cookie", cookie_header.as_str()),
        ("Origin", origin.as_str()),
    ];
    assert_eq!(
        service
            .call("POST", "/api/checkouts", &with_origin, &body)
            .status,
        200
    );
    let bearer = service.bearer();
    let by_bearer = [("Authorization", bearer.as_str())];
    let other_again = base.join("other-again");
    fs::create_dir_all(&other_again).unwrap();
    let body = format!(
        "{{\"root\":{:?},\"workspace\":\"web\"}}",
        other_again.to_str().unwrap()
    );
    assert_eq!(
        service
            .call("POST", "/api/checkouts", &by_bearer, &body)
            .status,
        200
    );
}

#[test]
fn resolve_reports_each_outcome() {
    let base = scratch("resolve");
    let state = base.join("state");
    let shop = base.join("shop");
    let spaced = base.join("My Repo");
    let outside = base.join("outside");
    fs::create_dir_all(shop.join("sub")).unwrap();
    fs::create_dir_all(&spaced).unwrap();
    fs::create_dir_all(&outside).unwrap();
    cli_ok(
        &state,
        &["init", shop.to_str().unwrap(), "--workspace", "alpha"],
    );
    cli_ok(
        &state,
        &["init", spaced.to_str().unwrap(), "--workspace", "alpha"],
    );
    let service = Service::start(&state);
    let bearer = service.bearer();
    let auth = [("Authorization", bearer.as_str())];
    let get = |path: &str| service.call("GET", path, &auth, "").status;
    let sub = shop.join("sub");
    let sub = sub.to_str().unwrap();

    assert_eq!(get("/api/resolve?path=relative/dir"), 400);
    assert_eq!(get("/api/resolve"), 400);
    let gone = base.join("gone");
    let gone = gone.to_str().unwrap();
    assert_eq!(get(&format!("/api/resolve?path={gone}")), 404);
    assert_eq!(get(&format!("/api/resolve?path={sub}")), 200);
    for space in ["%20", "+"] {
        let encoded = spaced.to_str().unwrap().replace(' ', space);
        assert_eq!(get(&format!("/api/resolve?path={encoded}")), 200);
    }

    let body = format!(
        "{{\"root\":{:?},\"workspace\":\"beta\"}}",
        shop.to_str().unwrap()
    );
    assert_eq!(
        service.call("POST", "/api/checkouts", &auth, &body).status,
        200
    );
    let ambiguous = service.call("GET", &format!("/api/resolve?path={sub}"), &auth, "");
    assert_eq!(ambiguous.status, 409);
    let json: Value = serde_json::from_str(&ambiguous.body).unwrap();
    assert_eq!(json["workspaces"], serde_json::json!(["alpha", "beta"]));
    assert_eq!(get(&format!("/api/resolve?path={sub}&workspace=beta")), 200);

    let bad_body = service.call("POST", "/api/checkouts", &auth, "not json");
    assert_eq!(bad_body.status, 400);
    let missing = format!(
        "{{\"root\":{:?},\"workspace\":\"beta\"}}",
        base.join("gone").to_str().unwrap()
    );
    assert_eq!(
        service
            .call("POST", "/api/checkouts", &auth, &missing)
            .status,
        400
    );

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, shop.join("escape")).unwrap();
        let escape = format!(
            "/api/resolve?path={}",
            shop.join("escape").to_str().unwrap()
        );
        assert_eq!(get(&escape), 403);
    }
}

#[test]
fn second_serve_exits_and_names_the_running_address() {
    let base = scratch("second");
    let state = base.join("state");
    fs::create_dir_all(&state).unwrap();
    let service = Service::start(&state);
    let output = cli(&state, &["serve", "--port", "0"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(&format!("127.0.0.1:{}", service.port)),
        "stderr was: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn sigterm_shuts_down_cleanly_and_removes_service_info() {
    let base = scratch("sigterm");
    let state = base.join("state");
    fs::create_dir_all(&state).unwrap();
    let mut service = Service::start(&state);
    let status = Command::new("kill")
        .args(["-TERM", &service.child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    assert!(service.wait_exit().success());
    assert!(!state.join("service.json").exists());
}

#[cfg(unix)]
#[test]
fn sigkill_leaves_status_stopped_and_serve_starts_again() {
    let base = scratch("sigkill");
    let state = base.join("state");
    fs::create_dir_all(&state).unwrap();
    let mut service = Service::start(&state);
    service.child.kill().unwrap();
    service.wait_exit();
    let json: Value = serde_json::from_str(&cli_ok(&state, &["status", "--json"])).unwrap();
    assert_eq!(json["running"], false);
    assert!(cli_ok(&state, &["status"]).starts_with("stopped"));
    // SIGKILL leaves the old service.json behind on purpose; clear it so the helper waits for the new port.
    fs::remove_file(state.join("service.json")).unwrap();
    let restarted = Service::start(&state);
    assert_eq!(restarted.call("GET", "/", &[], "").status, 200);
}

#[test]
fn reset_credential_invalidates_bearer_and_sessions_while_running() {
    let base = scratch("reset");
    let state = base.join("state");
    fs::create_dir_all(&state).unwrap();
    let service = Service::start(&state);
    let old_bearer = service.bearer();
    let session = session_cookie(&service.call(
        "GET",
        &format!("/login?code={}", login_code(&state)),
        &[],
        "",
    ));
    let cookie_header = cookie(&session);
    let old = [("Authorization", old_bearer.as_str())];
    assert_eq!(service.call("GET", "/api/status", &old, "").status, 200);

    cli_ok(&state, &["reset-credential"]);

    assert_eq!(service.call("GET", "/api/status", &old, "").status, 401);
    let stale_cookie = [("Cookie", cookie_header.as_str())];
    assert_eq!(
        service.call("GET", "/api/status", &stale_cookie, "").status,
        401
    );
    let new_bearer = service.bearer();
    assert_ne!(new_bearer, old_bearer);
    let new = [("Authorization", new_bearer.as_str())];
    assert_eq!(service.call("GET", "/api/status", &new, "").status, 200);
}

#[cfg(unix)]
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>, u32)> {
    use std::os::unix::fs::PermissionsExt;
    let mut out = Vec::new();
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        if path.is_dir() {
            out.push((path.clone(), Vec::new(), mode));
            out.extend(snapshot(&path));
        } else {
            out.push((path.clone(), fs::read(&path).unwrap(), mode));
        }
    }
    out
}

#[cfg(unix)]
#[test]
fn read_only_source_tree_registers_and_is_unchanged() {
    use std::os::unix::fs::PermissionsExt;
    let base = scratch("read-only");
    let state = base.join("state");
    let shop = base.join("shop");
    fs::create_dir_all(shop.join("src")).unwrap();
    fs::write(shop.join("src/app.ts"), "export const x = 1;\n").unwrap();
    fs::write(shop.join("README.md"), "# shop\n").unwrap();
    let before = snapshot(&shop);
    fs::set_permissions(shop.join("src/app.ts"), fs::Permissions::from_mode(0o444)).unwrap();
    fs::set_permissions(shop.join("src"), fs::Permissions::from_mode(0o555)).unwrap();
    fs::set_permissions(&shop, fs::Permissions::from_mode(0o555)).unwrap();

    cli_ok(
        &state,
        &["init", shop.to_str().unwrap(), "--workspace", "main"],
    );
    let service = Service::start(&state);
    let bearer = service.bearer();
    let auth = [("Authorization", bearer.as_str())];
    let resolved = service.call(
        "GET",
        &format!("/api/resolve?path={}", shop.join("src").to_str().unwrap()),
        &auth,
        "",
    );
    assert_eq!(resolved.status, 200);

    fs::set_permissions(&shop, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(shop.join("src"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(shop.join("src/app.ts"), fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(snapshot(&shop), before);
}

fn write_file(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn index_status(service: &Service) -> Value {
    let bearer = service.bearer();
    let reply = service.call(
        "GET",
        "/api/status",
        &[("Authorization", bearer.as_str())],
        "",
    );
    assert_eq!(reply.status, 200);
    let value: Value = serde_json::from_str(&reply.body).unwrap();
    value["checkouts"][0]["index"].clone()
}

fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        sleep(Duration::from_millis(25));
    }
}

/// `finished_at` and `done` of the index_state row, read from the state database.
fn pass_record(state: &Path) -> Option<(Option<i64>, i64)> {
    let conn = Connection::open(state.join("synapse.db")).unwrap();
    conn.query_row("SELECT finished_at, done FROM index_state", [], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })
    .optional()
    .unwrap()
}

#[test]
fn checkout_registered_by_another_process_becomes_ready() {
    let base = scratch("indexed");
    let state = base.join("state");
    let shop = base.join("shop");
    write_file(&shop.join("src/app.ts"), "export const x = 1;\n");
    write_file(&shop.join("README.md"), "# shop\n");
    let service = Service::start(&state);
    assert!(index_status(&service).is_null());
    cli_ok(
        &state,
        &["init", shop.to_str().unwrap(), "--workspace", "main"],
    );
    wait_until("ready", || {
        let index = index_status(&service);
        index["state"] == "ready" && index["files"] == 2
    });
    let listed = cli_ok(&state, &["status", "--json"]);
    let value: Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(value["checkouts"][0]["index"]["state"], "ready");
}

#[test]
fn an_edit_changes_the_snapshot() {
    let base = scratch("edit");
    let state = base.join("state");
    let shop = base.join("shop");
    write_file(&shop.join("README.md"), "# shop\n");
    cli_ok(
        &state,
        &["init", shop.to_str().unwrap(), "--workspace", "main"],
    );
    let service = Service::start(&state);
    wait_until("first ready", || index_status(&service)["state"] == "ready");
    let first = index_status(&service)["snapshot"].clone();
    write_file(&shop.join("notes.txt"), "a new file\n");
    wait_until("new snapshot", || {
        let index = index_status(&service);
        index["state"] == "ready" && index["snapshot"] != first && index["files"] == 2
    });
}

#[test]
fn idle_service_stops_doing_passes() {
    let base = scratch("idle");
    let state = base.join("state");
    let shop = base.join("shop");
    write_file(&shop.join("README.md"), "# shop\n");
    cli_ok(
        &state,
        &["init", shop.to_str().unwrap(), "--workspace", "main"],
    );
    let service = Service::start(&state);
    wait_until("ready", || index_status(&service)["state"] == "ready");
    // Late events from creating the files are fine. Passes that trigger more passes never settle.
    wait_until("three quiet seconds", || {
        let settled = pass_record(&state);
        sleep(Duration::from_secs(3));
        pass_record(&state) == settled
    });
}

// Not checked on Windows, where moving a watched directory may be refused.
#[cfg(unix)]
#[test]
fn a_root_that_returns_is_watched_again() {
    let base = scratch("returns");
    let state = base.join("state");
    let shop = base.join("shop");
    write_file(&shop.join("README.md"), "# shop\n");
    cli_ok(&state, &["init", shop.to_str().unwrap()]);
    let service = Service::start(&state);
    wait_until("ready", || index_status(&service)["state"] == "ready");
    fs::rename(&shop, base.join("away")).unwrap();
    wait_until("failed", || {
        let index = index_status(&service);
        index["state"] == "failed" && index["files"] == 1
    });
    fs::rename(base.join("away"), &shop).unwrap();
    wait_until("ready again", || index_status(&service)["state"] == "ready");
    write_file(&shop.join("notes.txt"), "after the return\n");
    wait_until("the new file", || index_status(&service)["files"] == 2);
}

#[test]
fn rebuild_runs_the_pass_again() {
    let base = scratch("rebuild");
    let state = base.join("state");
    let shop = base.join("shop");
    write_file(&shop.join("README.md"), "# shop\n");
    cli_ok(
        &state,
        &["init", shop.to_str().unwrap(), "--workspace", "main"],
    );
    let service = Service::start(&state);
    wait_until("ready", || index_status(&service)["state"] == "ready");
    let before = pass_record(&state).and_then(|(finished, _)| finished);
    let output = cli_ok(&state, &["rebuild", shop.to_str().unwrap()]);
    assert!(output.contains("rebuild requested"), "{output}");
    wait_until("second pass", || {
        let finished = pass_record(&state).and_then(|(finished, _)| finished);
        finished.is_some() && finished != before && index_status(&service)["state"] == "ready"
    });
}
