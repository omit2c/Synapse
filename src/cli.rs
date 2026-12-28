//! The query commands, the handover commands and the MCP adapter are clients of the running
//! service. They send one request over HTTP/1.0 with the local credential and print the body the
//! service answered.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::{auth, service};

const TIMEOUT: Duration = Duration::from_secs(30);

/// Sends a request for `route` with `params` to the running service, with `body` as JSON when
/// there is one. Returns the status and body.
pub fn request(
    state_dir: &Path,
    method: &str,
    route: &str,
    params: &[(&str, String)],
    body: Option<&Value>,
) -> Result<(u16, String), String> {
    let port = service::running_port(state_dir).ok_or("the service is not running")?;
    let token = auth::read_credential(state_dir).map_err(|error| error.to_string())?;
    let query: Vec<String> = params
        .iter()
        .map(|(name, value)| format!("{name}={}", encode(value)))
        .collect();
    let target = if query.is_empty() {
        route.to_string()
    } else {
        format!("{route}?{}", query.join("&"))
    };
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .map_err(|error| format!("cannot reach the service on port {port}: {error}"))?;
    stream
        .set_read_timeout(Some(TIMEOUT))
        .and_then(|()| stream.set_write_timeout(Some(TIMEOUT)))
        .map_err(|error| error.to_string())?;
    let payload = body.map(Value::to_string).unwrap_or_default();
    let mut request = format!(
        "{method} {target} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nAccept: application/json\r\n"
    );
    if body.is_some() {
        request += &format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        );
    }
    request += "\r\n";
    request += &payload;
    stream
        .write_all(request.as_bytes())
        .map_err(|error| error.to_string())?;
    // ponytail: the reply is read to the end, which is correct because HTTP/1.0 closes after the answer. Upgrade path: honour Content-Length if the service ever keeps connections alive.
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|error| error.to_string())?;
    split_response(&raw)
}

fn split_response(raw: &[u8]) -> Result<(u16, String), String> {
    let end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or("the service sent no complete answer")?;
    let head = String::from_utf8_lossy(&raw[..end]);
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or("the service sent a malformed answer")?;
    let body = String::from_utf8_lossy(&raw[end + 4..]).into_owned();
    Ok((status, body))
}

/// Percent-encodes everything but the unreserved characters.
pub fn encode(text: &str) -> String {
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

/// The reason an error answer gives, with the fields that help a caller act on it.
pub fn answer_error(status: u16, body: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return format!("status {status}: {}", body.trim());
    };
    let mut message = value
        .get("error")
        .and_then(|error| error.as_str())
        .unwrap_or("the service refused the request")
        .to_string();
    if let Some(snapshot) = value.get("snapshot").and_then(|field| field.as_str()) {
        message += &format!(" (current snapshot {snapshot})");
    }
    let workspaces: Vec<&str> = array(&value, "workspaces")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    if !workspaces.is_empty() {
        message += &format!(" (name one: {})", workspaces.join(", "));
    }
    if let Some(needed) = value.get("needed").and_then(|field| field.as_u64()) {
        message += &format!(" (needs {needed} tokens)");
    }
    message
}

/// The text form of an answer: one line per item, indented by depth in the chain of `from`.
pub fn render(body: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return format!("{body}\n");
    };
    let mut out = String::new();
    if let Some(source) = value.get("source").and_then(Value::as_str) {
        if let Some(at) = value.get("at").and_then(Value::as_str) {
            out += &format!("{at}\n");
        }
        out += &format!("{source}\n");
        if let Some(next) = value.get("next").and_then(Value::as_str) {
            out += &format!("next {next}\n");
        }
        return out;
    }
    if let Some(state) = value.get("state").and_then(Value::as_str) {
        out += &format!("the index is {state}, so this answer may be incomplete\n");
    }
    if let Some(hint) = value.get("hint").and_then(Value::as_str) {
        out += &format!("hint: {hint}\n");
    }
    for (name, word) in [
        ("ends", "ends at"),
        ("files", "used in"),
        ("mentions", "named in"),
    ] {
        for row in array(&value, name) {
            if row.get("outside").is_some() {
                out += &format!("{word} {} outside the index\n", text_of(row, "outside"));
                continue;
            }
            let lines: Vec<String> = array(row, "lines").iter().map(Value::to_string).collect();
            let more = match row.get("more") {
                Some(more) => format!(" and {more} more"),
                None => String::new(),
            };
            out += &format!(
                "{word} {}:{}{more}\n",
                text_of(row, "path"),
                lines.join(",")
            );
        }
    }
    let mut depths: Vec<usize> = Vec::new();
    for item in array(&value, "items") {
        let depth = item
            .get("from")
            .and_then(Value::as_u64)
            .and_then(|from| depths.get(from as usize))
            .map_or(0, |parent| parent + 1);
        depths.push(depth);
        let text = |name: &str| item.get(name).and_then(Value::as_str).unwrap_or("");
        let via = item
            .get("via")
            .and_then(Value::as_str)
            .map(|via| format!(" via {via}"))
            .unwrap_or_default();
        let mut flags = String::new();
        if item.get("ambiguous").is_some() {
            flags += " ambiguous";
        }
        if item.get("stale").is_some() {
            flags += " stale";
        }
        out += &format!(
            "{}{} {}{}  {}  {}{}\n",
            "  ".repeat(depth),
            text("kind"),
            text("key"),
            via,
            text("at"),
            text("handle"),
            flags
        );
    }
    for row in array(&value, "unresolved") {
        out += &format!(
            "unresolved {} {} at {}\n",
            text_of(row, "via"),
            text_of(row, "to"),
            text_of(row, "seen")
        );
    }
    for row in array(&value, "gaps") {
        out += &format!(
            "gap at {}: {}\n",
            text_of(row, "at"),
            text_of(row, "reason")
        );
    }
    for row in array(&value, "notes") {
        let kind = match row.get("feature") {
            Some(_) => format!("feature {}", text_of(row, "feature")),
            None => "note".to_string(),
        };
        let stale = if row.get("stale").is_some() {
            ", stale"
        } else {
            ""
        };
        out += &format!("{kind} ({}{stale})", text_of(row, "origin"));
        let body = text_of(row, "body");
        if !body.is_empty() {
            out += &format!(": {body}");
        }
        out.push('\n');
    }
    if let Some(omitted) = value.get("omitted") {
        let count = |name: &str| omitted.get(name).and_then(Value::as_u64).unwrap_or(0);
        for name in ["ends", "files", "mentions"] {
            if count(name) > 0 {
                out += &format!("omitted: {} {name}\n", count(name));
            }
        }
        out += &format!(
            "omitted: {} items, {} unresolved, {} gaps, {} notes{}\n",
            count("items"),
            count("unresolved"),
            count("gaps"),
            count("notes"),
            if value.get("limited").is_some() {
                " (limited)"
            } else {
                ""
            }
        );
    }
    out
}

/// The text form of a resume answer: the task line, then each list by name, then what was left out.
pub fn render_resume(body: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return format!("{body}\n");
    };
    let task = value.get("task").cloned().unwrap_or(Value::Null);
    let state = if task.get("closed").is_some() {
        "closed"
    } else {
        "open"
    };
    let saves = text_of(&task, "saves");
    let noun = if saves == "1" { "save" } else { "saves" };
    let mut out = format!(
        "{} ({}, {}, {} {}, last saved by {})\n",
        text_of(&task, "title"),
        text_of(&task, "id"),
        state,
        saves,
        noun,
        text_of(&task, "by")
    );
    if let Some(index) = value.get("state").and_then(Value::as_str) {
        out += &format!("the index is {index}, so this answer may be incomplete\n");
    }
    let plain = |name: &str| -> Vec<String> {
        array(&value, name)
            .iter()
            .map(|item| item.as_str().unwrap_or_default().to_string())
            .collect()
    };
    let by_text = |name: &str| -> Vec<String> {
        array(&value, name)
            .iter()
            .map(|row| format!("{} ({})", text_of(row, "text"), text_of(row, "by")))
            .collect()
    };
    let evidence = array(&value, "evidence")
        .iter()
        .map(evidence_line)
        .collect();
    let changed = array(&value, "changed")
        .iter()
        .map(|row| format!("{}  {}", text_of(row, "path"), text_of(row, "change")))
        .collect();
    let sections = [
        ("pending", plain("pending")),
        ("questions", plain("questions")),
        ("decisions", by_text("decisions")),
        ("evidence", evidence),
        ("done", by_text("done")),
        ("personal", plain("personal")),
        ("changed", changed),
    ];
    for (name, lines) in sections {
        if lines.is_empty() {
            continue;
        }
        out += &format!("{name}:\n");
        for line in lines {
            out += &format!("  {line}\n");
        }
    }
    let omitted: Vec<String> = value
        .get("omitted")
        .and_then(Value::as_object)
        .map(|counts| {
            counts
                .iter()
                .map(|(name, count)| format!("{count} {name}"))
                .collect()
        })
        .unwrap_or_default();
    if !omitted.is_empty() {
        out += &format!("omitted: {}\n", omitted.join(", "));
    }
    out
}

/// The list of records: one line each, with its id, kind, whether it is stale, and its title or
/// text. Control characters in the text print as spaces, so each record stays on one line.
pub fn render_knowledge(body: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return format!("{body}\n");
    };
    let mut out = String::new();
    for row in array(&value, "records") {
        let kind = text_of(row, "kind");
        let state = if row.get("stale").is_some() {
            "stale"
        } else {
            "current"
        };
        out += &format!(
            "{}\t{kind}\t{state}\t{}\n",
            text_of(row, "id"),
            one_line(row)
        );
    }
    out
}

/// What is waiting in the shared folder, with its whole text, and below it the text of this
/// checkout where both have the record. Then the records that are not shared yet, one line each.
pub fn render_review(body: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return format!("{body}\n");
    };
    let mut out = String::new();
    for row in array(&value, "incoming") {
        out += &format!(
            "{}\t{}\t{}\n{}",
            text_of(row, "state"),
            text_of(row, "id"),
            text_of(row, "kind"),
            whole(row, "theirs")
        );
        let mine = array(&value, "records")
            .iter()
            .find(|mine| mine["id"] == row["id"]);
        out += &mine.map_or(String::new(), |mine| whole(mine, "yours"));
    }
    for row in array(&value, "invalid") {
        out += &format!(
            "invalid\t{}\t{}\n",
            text_of(row, "file"),
            text_of(row, "reason")
        );
    }
    for row in array(&value, "records") {
        let shared = text_of(row, "shared");
        if !matches!(shared.as_str(), "private" | "missing" | "changed") {
            continue;
        }
        let blocked = row
            .get("blocked")
            .map(|reason| format!("\tblocked: {}", reason.as_str().unwrap_or_default()))
            .unwrap_or_default();
        out += &format!(
            "{shared}\t{}\t{}\t{}{blocked}\n",
            text_of(row, "id"),
            text_of(row, "kind"),
            one_line(row)
        );
    }
    out
}

/// Everything a person needs to judge a record: its author, title, text and evidence, indented.
fn whole(row: &Value, side: &str) -> String {
    let mut out = format!("  {side}, by {}:\n", text_of(row, "by"));
    let title = text_of(row, "title");
    let body = text_of(row, "body");
    for line in std::iter::once(title.as_str()).chain(body.lines()) {
        if !line.is_empty() {
            out += &format!("    {}\n", line.replace(char::is_control, " "));
        }
    }
    for cite in array(row, "about") {
        out += &format!("    about {}\n", evidence_line(cite));
    }
    out
}

/// The title of a feature or the text of a note, with control characters as spaces.
fn one_line(row: &Value) -> String {
    let text = if text_of(row, "kind") == "feature" {
        text_of(row, "title")
    } else {
        text_of(row, "body")
    };
    text.replace(char::is_control, " ")
}

/// One evidence line: where it is, its key, its handle, and whether it changed or is missing.
fn evidence_line(row: &Value) -> String {
    let mut parts = vec![text_of(row, "at")];
    if row.get("key").is_some() {
        parts.push(text_of(row, "key"));
    }
    if row.get("handle").is_some() {
        parts.push(format!("handle {}", text_of(row, "handle")));
    }
    for flag in ["changed", "missing"] {
        if row.get(flag).is_some() {
            parts.push(flag.to_string());
        }
    }
    parts.join("  ")
}

fn array<'a>(value: &'a Value, name: &str) -> &'a [Value] {
    value
        .get(name)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn text_of(row: &Value, name: &str) -> String {
    match row.get(name) {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}
