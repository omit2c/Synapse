use std::fmt::Display;
use std::fs::{self, OpenOptions, TryLockError};
use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::extract::{Query, Request, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::Response;
use axum::Router;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::assets;
use crate::auth;
use crate::exchange;
use crate::graph;
use crate::knowledge;
use crate::memory;
use crate::query::{self, Handles};
use crate::registry::{Checkout, RegisterError, Registry, ResolveError};
use crate::watch;

const LOCK_FILE: &str = "service.lock";
const INFO_FILE: &str = "service.json";
const SESSION_COOKIE: &str = "synapse_session";
const BODY_LIMIT: usize = 64 * 1024;
const UNAUTHORIZED: &str = "unauthorized\n";
const FORBIDDEN: &str = "forbidden\n";
const NOT_FOUND: &str = "not found\n";
const NO_INTERFACE: &str =
    "Synapse local service\nThis build has no web interface. See docs/explorer.md.\n";
/// Pages load nothing from elsewhere and run no inline script.
const CONTENT_POLICY: &str = "default-src 'self'; img-src 'self' data: blob:; object-src 'none'; \
     base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const INTERNAL: &str = "internal error\n";
const HANDLE_TTL: Duration = Duration::from_secs(60 * 60);
const HANDLE_LIMIT: usize = 10_000;
/// Save and resume wait this long for the indexer to bring the checkout up to date.
const REFRESH_WAIT: Duration = Duration::from_secs(10);

#[derive(Serialize, Deserialize)]
struct ServiceInfo {
    port: u16,
}

pub struct AppState {
    registry: Registry,
    port: u16,
    handles: Mutex<Handles>,
    indexer: Sender<watch::Message>,
}

/// The port of a running service, or None. Trusted only while its lock is held.
pub fn running_port(state_dir: &Path) -> Option<u16> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .open(state_dir.join(LOCK_FILE))
        .ok()?;
    match lock.try_lock() {
        Err(TryLockError::WouldBlock) => read_port(state_dir),
        _ => None,
    }
}

fn read_port(state_dir: &Path) -> Option<u16> {
    let text = fs::read_to_string(state_dir.join(INFO_FILE)).ok()?;
    serde_json::from_str::<ServiceInfo>(&text)
        .ok()
        .map(|info| info.port)
}

/// Runs the service until SIGINT, SIGTERM or Ctrl-C. A second instance on the same state directory fails.
pub fn run(state_dir: &Path, port: u16) -> Result<(), String> {
    let registry = Registry::open(state_dir).map_err(|error| error.to_string())?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(state_dir.join(LOCK_FILE))
        .map_err(|error| error.to_string())?;
    // `status` probes this lock for an instant, so only a lasting hold means another service.
    let mut attempt = lock.try_lock();
    for _ in 0..10 {
        if !matches!(attempt, Err(TryLockError::WouldBlock)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        attempt = lock.try_lock();
    }
    match attempt {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(match read_port(state_dir) {
                Some(port) => format!("already running at http://127.0.0.1:{port}"),
                None => "already running".to_string(),
            })
        }
        Err(TryLockError::Error(error)) => return Err(error.to_string()),
    }
    auth::ensure_credential(state_dir).map_err(|error| error.to_string())?;
    let indexer = watch::spawn(state_dir.to_path_buf());
    let runtime = tokio::runtime::Runtime::new().map_err(|error| error.to_string())?;
    runtime.block_on(serve(registry, port, indexer))
}

async fn serve(
    registry: Registry,
    port: u16,
    indexer: Sender<watch::Message>,
) -> Result<(), String> {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|error| format!("cannot listen on 127.0.0.1:{port}: {error}"))?;
    let bound = listener
        .local_addr()
        .map_err(|error| error.to_string())?
        .port();
    let info_path = registry.state_dir().join(INFO_FILE);
    let info =
        serde_json::to_string(&ServiceInfo { port: bound }).map_err(|error| error.to_string())?;
    fs::write(&info_path, info).map_err(|error| error.to_string())?;
    println!("synapse listening on http://127.0.0.1:{bound}");

    let app = Router::new()
        .fallback(handle)
        .with_state(Arc::new(AppState {
            registry,
            port: bound,
            handles: Mutex::new(Handles::new(HANDLE_TTL, HANDLE_LIMIT)),
            indexer,
        }));
    let result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await;
    let _ = fs::remove_file(&info_path);
    result.map_err(|error| error.to_string())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut terminate = signal(SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(windows)]
    {
        let mut ctrl_break = tokio::signal::windows::ctrl_break().expect("Ctrl-Break handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = ctrl_break.recv() => {}
        }
    }
}

// ponytail: registry calls block the async runtime while they hold the connection mutex. Fine for one local user; upgrade with spawn_blocking or a pool.
async fn handle(State(app): State<Arc<AppState>>, request: Request) -> Response {
    let mut response = respond(&app, request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_POLICY),
    );
    response
}

async fn respond(app: &AppState, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let loopback = format!("127.0.0.1:{}", app.port);
    let localhost = format!("localhost:{}", app.port);
    if host != loopback && host != localhost {
        return text(StatusCode::FORBIDDEN, FORBIDDEN);
    }
    if let Some(origin) = headers.get(header::ORIGIN) {
        if origin.to_str().ok() != Some(format!("http://{host}").as_str()) {
            return text(StatusCode::FORBIDDEN, FORBIDDEN);
        }
    }

    let path = parts.uri.path();
    // The principal scopes query handles. It is derived here and never read from the request.
    let mut principal = String::new();
    if path == "/api" || path.starts_with("/api/") {
        let token = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "));
        if token.is_some_and(|token| auth::bearer_matches(app.registry.state_dir(), token)) {
            principal = principal_of("bearer", token.unwrap_or_default());
        } else {
            let session = session_cookie(headers);
            let valid = match session {
                Some(token) => match app.registry.session_is_valid(token) {
                    Ok(valid) => valid,
                    Err(error) => return internal(error),
                },
                None => false,
            };
            if !valid {
                return text(StatusCode::UNAUTHORIZED, UNAUTHORIZED);
            }
            let read_only = parts.method == Method::GET || parts.method == Method::HEAD;
            if !read_only && !headers.contains_key(header::ORIGIN) {
                return text(StatusCode::FORBIDDEN, FORBIDDEN);
            }
            principal = principal_of("session", session.unwrap_or_default());
        }
    }
    route(app, &parts, body, &principal).await
}

/// A digest of the credential or session that authenticated the request. Resetting either
/// changes it, so the handles it made stop working.
fn principal_of(kind: &str, token: &str) -> String {
    graph::hex(&Sha256::digest(format!("{kind}\0{token}")))
}

async fn route(app: &AppState, parts: &Parts, body: Body, principal: &str) -> Response {
    if parts.method == Method::GET && query::is_route(parts.uri.path()) {
        return reply(query::answer(
            &app.registry,
            &app.handles,
            principal,
            &parts.uri,
        ));
    }
    if parts.method == Method::GET && parts.uri.path() == "/api/resume" {
        return resume(app, principal, &parts.uri).await;
    }
    if parts.method == Method::POST && parts.uri.path() == "/api/save" {
        return save(app, principal, body).await;
    }
    if parts.method == Method::GET && parts.uri.path() == "/api/knowledge" {
        return knowledge_list(app, principal, &parts.uri).await;
    }
    if parts.method == Method::POST && parts.uri.path() == "/api/knowledge/save" {
        return knowledge_save(app, principal, body).await;
    }
    if parts.method == Method::POST && parts.uri.path() == "/api/knowledge/forget" {
        return knowledge_forget(app, body).await;
    }
    if parts.method == Method::POST && parts.uri.path() == "/api/knowledge/export" {
        return exchange_write(app, body, exchange::export).await;
    }
    if parts.method == Method::POST && parts.uri.path() == "/api/knowledge/import" {
        return exchange_write(app, body, exchange::import).await;
    }
    if parts.method == Method::POST && parts.uri.path() == "/api/knowledge/keep" {
        return exchange_write(app, body, exchange::keep).await;
    }
    let Ok(Query(query)) = Query::<Params>::try_from_uri(&parts.uri) else {
        return reason(StatusCode::BAD_REQUEST, "invalid query string");
    };
    match (&parts.method, parts.uri.path()) {
        (&Method::GET, "/login") => login(app, query),
        (&Method::GET, "/api/status") => status(app),
        (&Method::POST, "/api/checkouts") => register(app, body).await,
        (&Method::GET, "/api/resolve") => resolve(app, query),
        (&Method::GET, path) => match assets::get(path) {
            Some((kind, bytes)) => Response::builder()
                .header(header::CONTENT_TYPE, kind)
                .body(Body::from(bytes))
                .expect("valid response"),
            None if path == "/" => text(StatusCode::OK, NO_INTERFACE),
            None => text(StatusCode::NOT_FOUND, NOT_FOUND),
        },
        _ => text(StatusCode::NOT_FOUND, NOT_FOUND),
    }
}

#[derive(Deserialize)]
struct Params {
    code: Option<String>,
    path: Option<String>,
    workspace: Option<String>,
}

fn login(app: &AppState, query: Params) -> Response {
    let Some(code) = query.code else {
        return text(StatusCode::UNAUTHORIZED, UNAUTHORIZED);
    };
    match app.registry.redeem_login_code(&code) {
        Ok(Some(session)) => Response::builder()
            .status(StatusCode::SEE_OTHER)
            .header(header::LOCATION, "/")
            .header(
                header::SET_COOKIE,
                format!(
                    "{SESSION_COOKIE}={session}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
                    auth::SESSION_SECONDS
                ),
            )
            .body(Body::empty())
            .expect("valid response"),
        Ok(None) => text(StatusCode::UNAUTHORIZED, UNAUTHORIZED),
        Err(error) => internal(error),
    }
}

fn status(app: &AppState) -> Response {
    let checkouts = match app.registry.list() {
        Ok(checkouts) => checkouts,
        Err(error) => return internal(error),
    };
    let mut rows = Vec::with_capacity(checkouts.len());
    for checkout in checkouts {
        match app.registry.index_status(&checkout.id) {
            Ok(index) => {
                let mut row = json!(checkout);
                row["index"] = json!(index);
                rows.push(row);
            }
            Err(error) => return internal(error),
        }
    }
    json_response(
        StatusCode::OK,
        json!({"version": env!("CARGO_PKG_VERSION"), "checkouts": rows}),
    )
}

#[derive(Deserialize)]
struct NewCheckout {
    root: String,
    workspace: String,
}

async fn register(app: &AppState, body: Body) -> Response {
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return reason(StatusCode::BAD_REQUEST, "request body is too large");
    };
    let Ok(new) = serde_json::from_slice::<NewCheckout>(&bytes) else {
        return reason(
            StatusCode::BAD_REQUEST,
            "expected JSON with root and workspace",
        );
    };
    match app.registry.register(Path::new(&new.root), &new.workspace) {
        Ok(checkout) => json_response(StatusCode::OK, json!(checkout)),
        Err(RegisterError::Io(error)) => internal(error),
        Err(RegisterError::Db(error)) => internal(error),
        Err(other) => reason(StatusCode::BAD_REQUEST, &other.to_string()),
    }
}

/// An answer from the query or handover code, as a JSON response.
fn reply(answer: query::Reply) -> Response {
    Response::builder()
        .status(StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(answer.body))
        .expect("valid response")
}

/// The checkout of `path`, once the indexer has brought it up to date. The wait is bounded, so a
/// busy indexer answers late rather than never.
async fn fresh(
    app: &AppState,
    path: &str,
    workspace: Option<&str>,
) -> Result<Checkout, query::Reply> {
    let checkout = app
        .registry
        .resolve(Path::new(path), workspace)
        .map_err(query::resolve_error)?;
    let (done, waiting) = oneshot::channel();
    let request = watch::Message::Refresh {
        checkout: checkout.id.clone(),
        done,
    };
    if app.indexer.send(request).is_ok() {
        let _ = timeout(REFRESH_WAIT, waiting).await;
    }
    Ok(checkout)
}

/// Runs a write on the checkout of `path` once it is fresh. A write that finds the index busy gets
/// one more try, for a pass that another client or the watcher started in between.
async fn fresh_write(
    app: &AppState,
    path: &str,
    workspace: Option<&str>,
    write: impl Fn(&Checkout) -> query::Reply,
) -> query::Reply {
    let mut saved = query::reason(503, "the index is not ready, try again");
    for _ in 0..2 {
        let checkout = match fresh(app, path, workspace).await {
            Ok(checkout) => checkout,
            Err(refusal) => return refusal,
        };
        saved = write(&checkout);
        if saved.status != 503 {
            break;
        }
    }
    saved
}

async fn save(app: &AppState, principal: &str, body: Body) -> Response {
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return reply(query::reason(400, "request body is too large"));
    };
    let request = match memory::Save::parse(&bytes) {
        Ok(request) => request,
        Err(refusal) => return reply(refusal),
    };
    reply(
        fresh_write(
            app,
            &request.path,
            request.workspace.as_deref(),
            |checkout| memory::save(&app.registry, &app.handles, principal, checkout, &request),
        )
        .await,
    )
}

async fn knowledge_save(app: &AppState, principal: &str, body: Body) -> Response {
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return reply(query::reason(400, "request body is too large"));
    };
    let request = match knowledge::Save::parse(&bytes) {
        Ok(request) => request,
        Err(refusal) => return reply(refusal),
    };
    reply(
        fresh_write(
            app,
            &request.path,
            request.workspace.as_deref(),
            |checkout| knowledge::save(&app.registry, &app.handles, principal, checkout, &request),
        )
        .await,
    )
}

async fn knowledge_forget(app: &AppState, body: Body) -> Response {
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return reply(query::reason(400, "request body is too large"));
    };
    let request = match knowledge::Forget::parse(&bytes) {
        Ok(request) => request,
        Err(refusal) => return reply(refusal),
    };
    reply(
        fresh_write(
            app,
            &request.path,
            request.workspace.as_deref(),
            |checkout| knowledge::forget(&app.registry, checkout, &request.id),
        )
        .await,
    )
}

/// A write over picked records of the shared folder: export, import or keep.
async fn exchange_write(
    app: &AppState,
    body: Body,
    write: fn(&Registry, &Checkout, &exchange::Batch) -> query::Reply,
) -> Response {
    // 1000 records with their revisions take twice the usual limit.
    let Ok(bytes) = to_bytes(body, 4 * BODY_LIMIT).await else {
        return reply(query::reason(400, "request body is too large"));
    };
    let batch = match exchange::Batch::parse(&bytes) {
        Ok(batch) => batch,
        Err(refusal) => return reply(refusal),
    };
    reply(
        fresh_write(app, &batch.path, batch.workspace.as_deref(), |checkout| {
            write(&app.registry, checkout, &batch)
        })
        .await,
    )
}

async fn knowledge_list(app: &AppState, principal: &str, uri: &Uri) -> Response {
    let listing = match knowledge::Listing::parse(uri) {
        Ok(listing) => listing,
        Err(refusal) => return reply(refusal),
    };
    let checkout = match fresh(app, &listing.path, listing.workspace.as_deref()).await {
        Ok(checkout) => checkout,
        Err(refusal) => return reply(refusal),
    };
    reply(knowledge::list(
        &app.registry,
        &app.handles,
        principal,
        &checkout,
    ))
}

async fn resume(app: &AppState, principal: &str, uri: &Uri) -> Response {
    let request = match memory::Resume::parse(uri) {
        Ok(request) => request,
        Err(refusal) => return reply(refusal),
    };
    let checkout = match fresh(app, &request.path, request.workspace.as_deref()).await {
        Ok(checkout) => checkout,
        Err(refusal) => return reply(refusal),
    };
    reply(memory::resume(
        &app.registry,
        &app.handles,
        principal,
        &checkout,
        &request,
    ))
}

fn resolve(app: &AppState, query: Params) -> Response {
    let Some(path) = query.path.filter(|path| Path::new(path).is_absolute()) else {
        return reason(StatusCode::BAD_REQUEST, "path must be an absolute path");
    };
    match app
        .registry
        .resolve(Path::new(&path), query.workspace.as_deref())
    {
        Ok(checkout) => json_response(StatusCode::OK, json!(checkout)),
        Err(ResolveError::NotRegistered) => reason(StatusCode::NOT_FOUND, "not registered"),
        Err(ResolveError::Ambiguous(workspaces)) => json_response(
            StatusCode::CONFLICT,
            json!({"error": "registered in several workspaces", "workspaces": workspaces}),
        ),
        Err(ResolveError::Escapes) => reason(StatusCode::FORBIDDEN, "path leaves its checkout"),
        Err(ResolveError::Io(error)) => internal(error),
        Err(ResolveError::Db(error)) => internal(error),
    }
}

fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| pair.trim().strip_prefix("synapse_session="))
}

fn text(status: StatusCode, body: &'static str) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from(body))
        .expect("valid response")
}

fn json_response(status: StatusCode, value: serde_json::Value) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(value.to_string()))
        .expect("valid response")
}

fn reason(status: StatusCode, message: &str) -> Response {
    json_response(status, json!({ "error": message }))
}

fn internal(error: impl Display) -> Response {
    eprintln!("synapse: {error}");
    text(StatusCode::INTERNAL_SERVER_ERROR, INTERNAL)
}
