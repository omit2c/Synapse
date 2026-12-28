//! TypeScript and TSX analysis. Targets are lexical: they come from this file and the nearest
//! `tsconfig.json`, and the graph decides whether they exist. See `docs/analyzers/react.md`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::Value;
use sha2::{Digest, Sha256};
use tree_sitter::{Language, Node, Parser};
use tree_sitter_typescript::{LANGUAGE_TSX, LANGUAGE_TYPESCRIPT};

use crate::graph::{hex, Analysis, Edge, Fact, Gap};
use crate::index::Analyzer;

const STAMP: &str = "typescript/2";
const PACKAGE: &str = "package.json";

/// Deepest syntax tree that is analyzed. The walk recurses, so this bounds its stack.
const MAX_DEPTH: u32 = 1000;

// Names that are never bound in a file and need no gap when called: language, browser, Node and
// test globals.
const GLOBALS: &[&str] = &[
    "Array",
    "ArrayBuffer",
    "BigInt",
    "BigInt64Array",
    "BigUint64Array",
    "Boolean",
    "DataView",
    "Date",
    "Error",
    "EvalError",
    "Float32Array",
    "Float64Array",
    "Function",
    "Int16Array",
    "Int32Array",
    "Int8Array",
    "Intl",
    "JSON",
    "Map",
    "Math",
    "Number",
    "Object",
    "Promise",
    "Proxy",
    "RangeError",
    "ReferenceError",
    "Reflect",
    "RegExp",
    "Set",
    "SharedArrayBuffer",
    "String",
    "Symbol",
    "SyntaxError",
    "TypeError",
    "URIError",
    "Uint16Array",
    "Uint32Array",
    "Uint8Array",
    "Uint8ClampedArray",
    "WeakMap",
    "WeakRef",
    "WeakSet",
    "AggregateError",
    "FinalizationRegistry",
    "decodeURI",
    "decodeURIComponent",
    "encodeURI",
    "encodeURIComponent",
    "eval",
    "isFinite",
    "isNaN",
    "parseFloat",
    "parseInt",
    "AbortController",
    "Audio",
    "Blob",
    "BroadcastChannel",
    "ClipboardItem",
    "CustomEvent",
    "DOMException",
    "DOMMatrix",
    "DOMParser",
    "DOMPoint",
    "DOMRect",
    "DragEvent",
    "Event",
    "EventSource",
    "EventTarget",
    "File",
    "FileReader",
    "FocusEvent",
    "FontFace",
    "FormData",
    "Headers",
    "Image",
    "ImageData",
    "InputEvent",
    "IntersectionObserver",
    "KeyboardEvent",
    "MessageChannel",
    "MouseEvent",
    "MutationObserver",
    "Notification",
    "OffscreenCanvas",
    "Option",
    "Path2D",
    "PerformanceObserver",
    "PointerEvent",
    "ReadableStream",
    "Request",
    "ResizeObserver",
    "Response",
    "SharedWorker",
    "TextDecoder",
    "TextEncoder",
    "TouchEvent",
    "TransformStream",
    "URL",
    "URLSearchParams",
    "WebSocket",
    "WheelEvent",
    "Worker",
    "WritableStream",
    "XMLHttpRequest",
    "XMLSerializer",
    "addEventListener",
    "alert",
    "atob",
    "btoa",
    "cancelAnimationFrame",
    "cancelIdleCallback",
    "clearInterval",
    "clearTimeout",
    "confirm",
    "console",
    "createImageBitmap",
    "dispatchEvent",
    "document",
    "fetch",
    "getComputedStyle",
    "getSelection",
    "localStorage",
    "matchMedia",
    "postMessage",
    "prompt",
    "queueMicrotask",
    "removeEventListener",
    "reportError",
    "requestAnimationFrame",
    "requestIdleCallback",
    "scrollBy",
    "scrollTo",
    "sessionStorage",
    "setInterval",
    "setTimeout",
    "structuredClone",
    "window",
    "Buffer",
    "__dirname",
    "clearImmediate",
    "exports",
    "module",
    "process",
    "require",
    "setImmediate",
    "after",
    "afterAll",
    "afterEach",
    "assert",
    "before",
    "beforeAll",
    "beforeEach",
    "context",
    "describe",
    "expect",
    "fdescribe",
    "fit",
    "it",
    "jest",
    "suite",
    "test",
    "vi",
    "xdescribe",
    "xit",
];

// Extensions of files that are never code. An import of one gives no edge and no gap.
const ASSET_EXTS: &[&str] = &[
    "css", "scss", "sass", "less", "svg", "png", "jpg", "jpeg", "gif", "webp", "avif", "ico",
    "json", "html", "md", "txt", "woff", "woff2", "ttf", "otf", "eot", "wasm", "mp4", "mp3",
    "webm",
];

/// Reads TypeScript and TSX. [`Analyzer::configure`] sets what it knows of the project.
#[derive(Default)]
pub struct TypeScript {
    /// The settings of each tsconfig.json directory. None for one that cannot be read: its aliases
    /// are unknown.
    configs: BTreeMap<String, Option<Settings>>,
    /// The packages of this checkout by name. None for a name that several package.json have.
    packages: BTreeMap<String, Option<Package>>,
}

/// A package.json of this checkout.
#[derive(Debug, PartialEq)]
struct Package {
    dir: String,
    /// Each exported subpath, such as `.` or `./*`, with its source file relative to the checkout,
    /// or the reason why that is not clear.
    entries: Vec<(String, Result<String, &'static str>)>,
    /// True without `exports`: other subpaths are then files in the package.
    open: bool,
}

/// The settings of a tsconfig.json that this analyzer uses: `baseUrl` and `paths`.
#[derive(Debug, Clone, PartialEq)]
struct Settings {
    /// `baseUrl`, relative to the checkout, if set.
    base: Option<String>,
    /// Each pattern with its first target, relative to the checkout. None when it leaves it.
    // ponytail: a pattern with several targets uses the first only, as the graph's resolution
    // does. Upgrade path: try each target in order and report a gap when none exists.
    paths: Vec<(String, Option<String>)>,
}

struct Raw {
    base_url: Option<String>,
    paths: Option<Vec<(String, Vec<String>)>>,
    extends: Option<String>,
}

impl Analyzer for TypeScript {
    fn stamp(&self) -> String {
        // Hashed because it is stored with every file.
        let project = format!("{:?} {:?}", self.configs, self.packages);
        format!("{STAMP} {}", hex(&Sha256::digest(project)))
    }

    fn accepts(&self, path: &str) -> bool {
        [".ts", ".tsx", ".mts", ".cts"]
            .iter()
            .any(|ext| path.ends_with(ext))
    }

    fn analyze(&self, path: &str, source: &[u8]) -> Result<Analysis, String> {
        let language: Language = if path.ends_with(".tsx") {
            LANGUAGE_TSX.into()
        } else {
            LANGUAGE_TYPESCRIPT.into()
        };
        // A byte order mark is not code. Stripping it leaves every line number the same.
        let text = source.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(source);
        let mut parser = Parser::new();
        parser
            .set_language(&language)
            .map_err(|error| error.to_string())?;
        let mut tree = parser.parse(text, None).ok_or("parser produced no tree")?;
        if too_deep(tree.root_node()) {
            return Err(format!("nested deeper than {MAX_DEPTH} levels"));
        }
        let mut text = std::borrow::Cow::from(text);
        if tree.root_node().has_error() {
            if let Some(masked) = mask_unread(&text) {
                if let Some(retry) = parser.parse(&masked, None) {
                    if !retry.root_node().has_error() {
                        tree = retry;
                        text = masked.into();
                    }
                }
            }
        }
        if let Some(bad) = first_error(tree.root_node()) {
            return Err(format!(
                "syntax error at line {}",
                bad.start_position().row + 1
            ));
        }
        let module = module_key(path);
        let mut walk = Walk {
            ts: self,
            src: &text,
            file: path,
            module: module.clone(),
            scopes: vec![HashMap::new()],
            owners: vec![module],
            classes: Vec::new(),
            out: Analysis::default(),
        };
        walk.program(tree.root_node(), source);
        Ok(walk.out)
    }

    fn configures(&self, path: &str) -> bool {
        let name = basename(path);
        name == PACKAGE || (name.starts_with("tsconfig") && name.ends_with(".json"))
    }

    fn configure(&self, files: &[(String, Vec<u8>)], paths: &[&str]) -> Option<Box<dyn Analyzer>> {
        let modules: BTreeSet<String> = paths
            .iter()
            .filter(|path| self.accepts(path))
            .map(|path| module_key(path))
            .collect();
        let mut packages = BTreeMap::new();
        for (path, bytes) in files.iter().filter(|(path, _)| basename(path) == PACKAGE) {
            if let Some((name, package)) = package(parent_dir(path), bytes, &modules) {
                packages
                    .entry(name)
                    .and_modify(|known| *known = None)
                    .or_insert(Some(package));
            }
        }
        let raw: BTreeMap<String, Option<Raw>> = files
            .iter()
            .filter(|(path, _)| basename(path) != PACKAGE)
            .map(|(path, bytes)| (path.clone(), parse_raw(bytes)))
            .collect();
        let configs = raw
            .keys()
            // The others, such as tsconfig.base.json, only matter where one extends them.
            .filter(|path| basename(path) == "tsconfig.json")
            .map(|path| (parent_dir(path).to_string(), resolve(path, &raw, 0)))
            .collect();
        Some(Box::new(TypeScript { configs, packages }))
    }
}

impl TypeScript {
    /// Settings of the nearest tsconfig.json at or above `file`. None when there is none.
    fn settings_for(&self, file: &str) -> Option<&Option<Settings>> {
        let mut dir = parent_dir(file);
        loop {
            if let Some(settings) = self.configs.get(dir) {
                return Some(settings);
            }
            if dir.is_empty() {
                return None;
            }
            dir = parent_dir(dir);
        }
    }

    /// The target of a specifier that names a package: of this checkout, else an external one.
    fn package_target(&self, spec: &str) -> Option<Target> {
        let slash = if spec.starts_with('@') { 1 } else { 0 };
        let (name, rest) = match spec.match_indices('/').nth(slash) {
            Some((at, _)) => spec.split_at(at),
            None => (spec, ""),
        };
        let Some(package) = self.packages.get(name) else {
            return Some(Target::Package(format!("npm:{spec}")));
        };
        if is_asset(rest) {
            return None;
        }
        let unclear = |why: String| Some(Target::Unclear(why));
        let Some(package) = package else {
            return unclear(format!(
                "is unclear: several package.json have the name `{name}`"
            ));
        };
        let file = format!("{}/{PACKAGE}", package.dir);
        let file = file.trim_start_matches('/');
        match best_pattern(&package.entries, &format!(".{rest}")) {
            Some((Ok(path), captured)) => match normalize("", &path.replace('*', &captured)) {
                Some(path) => module_target(&path),
                None => Some(Target::Outside),
            },
            Some((Err(why), _)) => unclear(format!("is unclear: {file} {why}")),
            None if package.open => module_target(&normalize(&package.dir, &rest[1..])?),
            None => unclear(format!("is not among the exports of {file}")),
        }
    }
}

/// The value of the pattern that fits `spec`, and what its `*` stands for. The longest prefix
/// wins, and an exact pattern beats any wildcard.
fn best_pattern<'a, T>(patterns: &'a [(String, T)], spec: &str) -> Option<(&'a T, String)> {
    let mut best: Option<(usize, String, &T)> = None;
    for (pattern, value) in patterns {
        let (rank, captured) = match pattern.split_once('*') {
            Some((head, tail)) => {
                if spec.len() < head.len() + tail.len()
                    || !spec.starts_with(head)
                    || !spec.ends_with(tail)
                {
                    continue;
                }
                let captured = &spec[head.len()..spec.len() - tail.len()];
                (head.len(), captured.to_string())
            }
            None if pattern.as_str() == spec => (usize::MAX, String::new()),
            None => continue,
        };
        if best.as_ref().is_none_or(|(current, _, _)| rank > *current) {
            best = Some((rank, captured, value));
        }
    }
    best.map(|(_, captured, value)| (value, captured))
}

/// The name of a package.json and what it says about source files. None without a name.
fn package(dir: &str, bytes: &[u8], modules: &BTreeSet<String>) -> Option<(String, Package)> {
    let json: Value = serde_json::from_slice(bytes).ok()?;
    let name = json.get("name")?.as_str()?.to_string();
    let entry = |targets: &[&str]| source_of(dir, targets, modules);
    let entries = match json.get("exports") {
        // Without `exports`, the package has one entry and its other files are open.
        None | Some(Value::Null) => {
            let mut targets: Vec<&str> = ["source", "types", "typings", "module", "main"]
                .iter()
                .filter_map(|field| json.get(field)?.as_str())
                .collect();
            if targets.is_empty() {
                targets.push("index");
            }
            vec![(".".to_string(), entry(&targets))]
        }
        Some(Value::Object(map)) if map.keys().any(|key| key.starts_with('.')) => map
            .iter()
            .map(|(subpath, value)| (subpath.clone(), entry(&leaves(value))))
            .collect(),
        Some(value) => vec![(".".to_string(), entry(&leaves(value)))],
    };
    let package = Package {
        dir: dir.to_string(),
        open: json.get("exports").is_none_or(Value::is_null),
        entries,
    };
    Some((name, package))
}

/// Every path in a target of `exports`, whatever its condition.
fn leaves(value: &Value) -> Vec<&str> {
    match value {
        Value::String(path) => vec![path],
        Value::Array(list) => list.iter().flat_map(leaves).collect(),
        Value::Object(map) => map.values().flat_map(leaves).collect(),
        _ => Vec::new(),
    }
}

/// The one of `targets` that is a source file, relative to the checkout. The others are usually
/// build output. A `.d.ts` file only counts when there is no other.
// ponytail: build output is not mapped back to its source, so a package that names only `dist` is a gap. Upgrade path: `outDir` and `rootDir` of its tsconfig.json.
fn source_of(
    dir: &str,
    targets: &[&str],
    modules: &BTreeSet<String>,
) -> Result<String, &'static str> {
    let exists = |target: &String| match target.split_once('*') {
        Some((head, _)) => {
            let head = format!("ts:{head}");
            let next = modules.range(head.clone()..).next();
            next.is_some_and(|module| module.starts_with(&head))
        }
        None => modules.contains(&module_key(target)),
    };
    let mut found: Vec<String> = targets
        .iter()
        .filter_map(|target| normalize(dir, target))
        .filter(exists)
        .collect();
    if found.iter().any(|target| !target.ends_with(".d.ts")) {
        found.retain(|target| !target.ends_with(".d.ts"));
    }
    found.sort_by_key(|target| module_key(target));
    found.dedup_by_key(|target| module_key(target));
    match found.len() {
        0 => Err("names no TypeScript file of this checkout for it"),
        1 => Ok(found.remove(0)),
        _ => Err("names several source files for it"),
    }
}

impl Settings {
    /// None when no pattern matches. Some(None) when the matching target leaves the checkout.
    fn alias(&self, spec: &str) -> Option<Option<String>> {
        let (target, captured) = best_pattern(&self.paths, spec)?;
        Some(
            target
                .as_ref()
                .and_then(|target| normalize("", &target.replacen('*', &captured, 1))),
        )
    }
}

/// Parsed as JSON after removing comments and trailing commas.
fn parse_raw(bytes: &[u8]) -> Option<Raw> {
    let text = std::str::from_utf8(bytes).ok()?;
    let value: serde_json::Value = serde_json::from_str(&strip_jsonc(text)).ok()?;
    let options = value.get("compilerOptions");
    let base_url = options
        .and_then(|o| o.get("baseUrl"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let paths = match options.and_then(|o| o.get("paths")) {
        None => None,
        Some(paths) => Some(
            paths
                .as_object()?
                .iter()
                .map(|(pattern, targets)| {
                    let targets = targets
                        .as_array()
                        .map(|list| {
                            list.iter()
                                .filter_map(|t| t.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    (pattern.clone(), targets)
                })
                .collect(),
        ),
    };
    let extends = value
        .get("extends")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    Some(Raw {
        base_url,
        paths,
        extends,
    })
}

/// Resolves a tsconfig.json with its relative `extends` chain. None when it cannot be read.
fn resolve(path: &str, raw: &BTreeMap<String, Option<Raw>>, depth: u32) -> Option<Settings> {
    if depth > 16 {
        return None;
    }
    let own = raw.get(path)?.as_ref()?;
    let dir = parent_dir(path);
    // ponytail: `extends` of a package and an array are ignored, so their paths are not seen.
    // Upgrade path: resolve package configs from node_modules.
    let parent = match own.extends.as_deref() {
        Some(ext) if ext.starts_with("./") || ext.starts_with("../") => {
            let base = normalize(dir, ext)?;
            let file = [base.clone(), format!("{base}.json")]
                .into_iter()
                .find(|candidate| raw.contains_key(candidate))?;
            Some(resolve(&file, raw, depth + 1)?)
        }
        _ => None,
    };
    let base = match own.base_url.as_deref() {
        Some(base_url) => Some(normalize(dir, base_url)?),
        None => parent.as_ref().and_then(|p| p.base.clone()),
    };
    let anchor = base.clone().unwrap_or_else(|| dir.to_string());
    let paths = match &own.paths {
        Some(list) => list
            .iter()
            .filter_map(|(pattern, targets)| {
                let first = targets.first()?;
                Some((pattern.clone(), normalize(&anchor, first)))
            })
            .collect(),
        None => parent.map(|p| p.paths).unwrap_or_default(),
    };
    Some(Settings { base, paths })
}

/// Removes `//` and `/* */` comments and commas before `}` or `]`, outside strings.
fn strip_jsonc(text: &str) -> String {
    let mut plain = String::new();
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    let mut escaped = false;
    while let Some(c) = chars.next() {
        if quoted {
            plain.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = false;
            }
        } else if c == '"' {
            quoted = true;
            plain.push(c);
        } else if c == '/' && chars.peek() == Some(&'/') {
            for next in chars.by_ref() {
                if next == '\n' {
                    plain.push('\n');
                    break;
                }
            }
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            let mut prev = ' ';
            for next in chars.by_ref() {
                if prev == '*' && next == '/' {
                    break;
                }
                prev = next;
            }
            plain.push(' ');
        } else {
            plain.push(c);
        }
    }

    let chars: Vec<char> = plain.chars().collect();
    let mut out = String::with_capacity(plain.len());
    let mut quoted = false;
    let mut escaped = false;
    for (index, &c) in chars.iter().enumerate() {
        if quoted {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = false;
            }
            continue;
        }
        if c == '"' {
            quoted = true;
        }
        if c == ',' {
            let next = chars[index + 1..].iter().find(|n| !n.is_whitespace());
            if matches!(next, Some('}' | ']')) {
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// Joins `rel` onto `base` (both checkout-relative, `/` separated). None if it leaves the checkout.
fn normalize(base: &str, rel: &str) -> Option<String> {
    if rel.starts_with('/') {
        return None;
    }
    let mut parts: Vec<&str> = base.split('/').filter(|part| !part.is_empty()).collect();
    for part in rel.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

fn parent_dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The file name without its last extension.
fn stem(path: &str) -> String {
    let name = basename(path);
    name.rsplit_once('.')
        .map_or(name, |(stem, _)| stem)
        .to_string()
}

fn is_test_path(path: &str) -> bool {
    let name = basename(path);
    name.contains(".test.")
        || name.contains(".spec.")
        || path.split('/').any(|part| part == "__tests__")
}

/// The path without a code extension. `.d.ts` counts as one.
fn strip_code_ext(path: &str) -> &str {
    for ext in [
        ".d.ts", ".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs",
    ] {
        if let Some(stem) = path.strip_suffix(ext) {
            return stem;
        }
    }
    path
}

/// The key of a module from its checkout-relative path: `ts:` plus the path without the code
/// extension and without a trailing `/index`. A root index file is `ts:.`.
fn module_key(path: &str) -> String {
    let id = strip_code_ext(path);
    let id = if id == "index" {
        ""
    } else {
        id.strip_suffix("/index").unwrap_or(id)
    };
    if id.is_empty() {
        "ts:.".to_string()
    } else {
        format!("ts:{id}")
    }
}

fn is_asset(path: &str) -> bool {
    basename(path)
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ASSET_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
}

fn is_uppercase(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_uppercase)
}

fn kids(node: Node<'_>) -> Vec<Node<'_>> {
    node.children(&mut node.walk()).collect()
}

/// The source with what the grammar rejects though it is valid replaced at the same length, or
/// None when there is none of it. Used only when the result has no error left.
// ponytail: tree-sitter-typescript 0.23.2 cannot read an import type as a type argument or before
// `[]`, some type arguments before a template, and `&` or `<!--` in a JSX string. The types that
// are masked give no link. Upgrade path: drop this once the grammar reads them.
fn mask_unread(src: &[u8]) -> Option<Vec<u8>> {
    let mut out = src.to_vec();
    let mut at = 0;
    while at < src.len() {
        let rest = &src[at..];
        let (length, with) = if let Some(length) = import_type(rest) {
            (length, "any")
        } else if let Some(length) = type_arguments(rest) {
            (length, "")
        } else if rest.starts_with(b"<!--") {
            (4, "")
        } else if rest[0] == b'&' && rest.get(1).is_some_and(u8::is_ascii_alphanumeric) {
            (1, "")
        } else {
            at += 1;
            continue;
        };
        for byte in &mut out[at..at + length] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
        out[at..at + with.len()].copy_from_slice(with.as_bytes());
        at += length;
    }
    (out != src).then_some(out)
}

/// The length of the type arguments that `src` starts with, when a template follows them. It looks
/// at most 4096 bytes ahead, so a long file with many `<` stays fast.
fn type_arguments(src: &[u8]) -> Option<usize> {
    if src[0] != b'<' {
        return None;
    }
    let mut depth = 0;
    for (at, byte) in src.iter().enumerate().take(4096) {
        match byte {
            b'<' => depth += 1,
            b'>' if src[at - 1] != b'=' => depth -= 1,
            b'`' => return None,
            _ => {}
        }
        if depth == 0 {
            return (src.get(at + 1) == Some(&b'`')).then_some(at + 1);
        }
    }
    None
}

/// The length of the import type that `src` starts with: `typeof import("x")` or `import("x").Type`,
/// with the names after it. A lower case name after a bare `import("x")` is a call, such as `then`.
fn import_type(src: &[u8]) -> Option<usize> {
    let of_value = src.starts_with(b"typeof import(");
    if !of_value && !src.starts_with(b"import(") {
        return None;
    }
    let mut end = src.iter().position(|byte| *byte == b')')? + 1;
    let names = end;
    while src.get(end) == Some(&b'.') {
        let word = |byte: &&u8| byte.is_ascii_alphanumeric() || **byte == b'_' || **byte == b'$';
        end += 1 + src[end + 1..].iter().take_while(word).count();
    }
    let is_type = src.get(names + 1).is_some_and(u8::is_ascii_uppercase) && end > names;
    (of_value || is_type).then_some(end)
}

/// Whether a tree is deeper than [`MAX_DEPTH`], found without recursion.
fn too_deep(root: Node<'_>) -> bool {
    let mut cursor = root.walk();
    loop {
        if cursor.depth() > MAX_DEPTH {
            return true;
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return false;
            }
        }
    }
}

fn text<'s>(src: &'s [u8], node: Node<'_>) -> &'s str {
    node.utf8_text(src).unwrap_or("")
}

/// First and last line of a node, counted from 1.
fn lines(node: Node<'_>) -> (u32, u32) {
    (
        node.start_position().row as u32 + 1,
        node.end_position().row as u32 + 1,
    )
}

/// The text of a string literal, or of a template without substitutions.
fn literal(src: &[u8], node: Node<'_>) -> Option<String> {
    match node.kind() {
        "string" => unquoted(text(src, node)),
        "template_string"
            if !kids(node)
                .iter()
                .any(|kid| kid.kind() == "template_substitution") =>
        {
            unquoted(text(src, node))
        }
        _ => None,
    }
}

fn unquoted(text: &str) -> Option<String> {
    Some(text.get(1..text.len() - 1)?.to_string())
}

fn simple_name(src: &[u8], node: Node<'_>) -> Option<String> {
    match node.kind() {
        "property_identifier" | "identifier" => Some(text(src, node).to_string()),
        "string" => literal(src, node),
        _ => None,
    }
}

fn name_of(src: &[u8], decl: Node<'_>) -> Option<String> {
    decl.child_by_field_name("name")
        .map(|name| text(src, name).to_string())
}

fn is_function(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "arrow_function" | "function_expression" | "generator_function"
    )
}

/// The function a value is, directly or through `memo(...)` and `forwardRef(...)`.
fn wrapped_function<'t>(src: &[u8], value: Node<'t>) -> Option<Node<'t>> {
    if is_function(value) {
        return Some(value);
    }
    if value.kind() != "call_expression" {
        return None;
    }
    let callee = value.child_by_field_name("function")?;
    let wrapper = match callee.kind() {
        "identifier" => matches!(text(src, callee), "memo" | "forwardRef"),
        "member_expression" => {
            let object = callee.child_by_field_name("object")?;
            let property = callee.child_by_field_name("property")?;
            text(src, object) == "React" && matches!(text(src, property), "memo" | "forwardRef")
        }
        _ => false,
    };
    if !wrapper {
        return None;
    }
    let first = value.child_by_field_name("arguments")?.named_child(0)?;
    is_function(first).then_some(first)
}

fn has_jsx(node: Node<'_>) -> bool {
    matches!(node.kind(), "jsx_element" | "jsx_self_closing_element")
        || kids(node).into_iter().any(has_jsx)
}

/// Names bound by a binding pattern. Default values and computed keys are not names.
fn pattern_names(src: &[u8], node: Node<'_>, out: &mut Vec<String>) {
    match node.kind() {
        "identifier" | "shorthand_property_identifier_pattern" => {
            out.push(text(src, node).to_string());
        }
        "pair_pattern" => {
            if let Some(value) = node.child_by_field_name("value") {
                pattern_names(src, value, out);
            }
        }
        "object_assignment_pattern" | "assignment_pattern" => {
            if let Some(left) = node.child_by_field_name("left") {
                pattern_names(src, left, out);
            }
        }
        "required_parameter" | "optional_parameter" => {
            if let Some(pattern) = node
                .child_by_field_name("pattern")
                .or_else(|| node.child_by_field_name("name"))
            {
                pattern_names(src, pattern, out);
            }
        }
        "rest_pattern" | "array_pattern" | "object_pattern" => {
            for kid in kids(node) {
                pattern_names(src, kid, out);
            }
        }
        _ => {}
    }
}

/// `test` or `it`, as a global or imported from a package such as vitest.
fn is_test_function(name: &str, binding: &Option<Binding>) -> bool {
    matches!(name, "test" | "it") && matches!(binding, None | Some(Binding::Opaque))
}

fn is_function_like(kind: &str) -> bool {
    matches!(
        kind,
        "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "generator_function"
            | "arrow_function"
            | "function_signature"
            | "method_definition"
            | "method_signature"
            | "abstract_method_signature"
    )
}

/// Names of `var` declarations below `node`, not counting nested functions.
fn collect_vars(src: &[u8], node: Node<'_>, out: &mut Vec<String>) {
    if is_function_like(node.kind()) {
        return;
    }
    match node.kind() {
        "variable_declaration" => {
            for declarator in kids(node) {
                if let Some(name) = declarator.child_by_field_name("name") {
                    pattern_names(src, name, out);
                }
            }
        }
        "for_in_statement"
            if node
                .child_by_field_name("kind")
                .is_some_and(|k| text(src, k) == "var") =>
        {
            if let Some(left) = node.child_by_field_name("left") {
                pattern_names(src, left, out);
            }
        }
        _ => {}
    }
    for kid in kids(node) {
        collect_vars(src, kid, out);
    }
}

/// Names of `infer` types below `node`.
fn collect_infers(src: &[u8], node: Node<'_>, out: &mut Vec<String>) {
    if node.kind() == "infer_type" {
        if let Some(name) = kids(node)
            .into_iter()
            .find(|k| k.kind() == "type_identifier")
        {
            out.push(text(src, name).to_string());
        }
    }
    for kid in kids(node) {
        collect_infers(src, kid, out);
    }
}

/// The first ERROR or MISSING node, when the tree has any.
fn first_error(node: Node<'_>) -> Option<Node<'_>> {
    if node.is_error() || node.is_missing() {
        return Some(node);
    }
    if !node.has_error() {
        return None;
    }
    kids(node).into_iter().find_map(first_error)
}

enum Target {
    /// A module of this checkout, by `ts:` key.
    Module(String),
    /// A package from outside this checkout, by `npm:` key.
    Package(String),
    /// A relative or alias path that leaves the checkout.
    Outside,
    /// An alias or a package of this checkout whose file is not clear, with the reason.
    Unclear(String),
}

#[derive(Clone)]
enum Binding {
    /// A local name, such as a parameter or a nested declaration. It gives no edge.
    Local,
    /// A top-level definition or a named import, by key.
    Key(String),
    /// `import * as name`, by module key.
    Namespace(String),
    /// A package, an unreadable import or an import from outside the checkout. No edges.
    Opaque,
}

impl Binding {
    /// The key an export of this name leads to, if it is in this checkout.
    fn key(self) -> Option<String> {
        match self {
            Binding::Key(key) | Binding::Namespace(key) => Some(key),
            Binding::Local | Binding::Opaque => None,
        }
    }
}

enum Item {
    Named(String),
    Default,
    Namespace,
}

struct Walk<'a> {
    ts: &'a TypeScript,
    src: &'a [u8],
    file: &'a str,
    module: String,
    scopes: Vec<HashMap<String, Binding>>,
    /// Keys of the enclosing facts. The last one is the source of an edge.
    owners: Vec<String>,
    /// Keys of the enclosing classes, for `this.member()`. None for a class that is not a fact.
    classes: Vec<Option<String>>,
    out: Analysis,
}

impl Walk<'_> {
    fn program(&mut self, root: Node<'_>, original: &[u8]) {
        let statements = kids(root);
        // Nested `var`s bind as locals; top-level declarations bind after, so they win.
        let mut vars = Vec::new();
        for statement in &statements {
            collect_vars(self.src, *statement, &mut vars);
        }
        for name in vars {
            self.scopes[0].insert(name, Binding::Local);
        }
        for statement in &statements {
            self.bind_top(*statement);
        }
        let lines = String::from_utf8_lossy(original).lines().count().max(1) as u32;
        self.out.facts.push(Fact {
            key: self.module.clone(),
            kind: if is_test_path(self.file) {
                "test-module"
            } else {
                "module"
            }
            .into(),
            name: stem(self.file),
            start_line: 1,
            end_line: lines,
        });
        for statement in statements {
            self.top_statement(statement);
        }
    }

    fn key(&self, name: &str) -> String {
        format!("{}#{name}", self.module)
    }

    fn bind_top(&mut self, statement: Node<'_>) {
        match statement.kind() {
            "import_statement" => self.bind_import(statement),
            "import_alias" => {
                if let Some(id) = kids(statement)
                    .into_iter()
                    .find(|k| k.kind() == "identifier")
                {
                    let name = text(self.src, id).to_string();
                    self.scopes[0].insert(name, Binding::Opaque);
                }
            }
            "export_statement" => {
                if let Some(decl) = statement.child_by_field_name("declaration") {
                    self.bind_decl(decl);
                }
            }
            _ => self.bind_decl(statement),
        }
    }

    fn bind_decl(&mut self, decl: Node<'_>) {
        match decl.kind() {
            "ambient_declaration" => {
                for kid in kids(decl) {
                    self.bind_decl(kid);
                }
            }
            "function_declaration"
            | "generator_function_declaration"
            | "function_signature"
            | "class_declaration"
            | "abstract_class_declaration"
            | "interface_declaration"
            | "type_alias_declaration"
            | "enum_declaration" => {
                if let Some(name) = name_of(self.src, decl) {
                    self.bind_key(name);
                }
            }
            "lexical_declaration" | "variable_declaration" => {
                let mut names = Vec::new();
                for declarator in kids(decl) {
                    if declarator.kind() == "variable_declarator" {
                        if let Some(name) = declarator.child_by_field_name("name") {
                            pattern_names(self.src, name, &mut names);
                        }
                    }
                }
                for name in names {
                    self.bind_key(name);
                }
            }
            _ => {}
        }
    }

    fn bind_key(&mut self, name: String) {
        let key = self.key(&name);
        self.scopes[0].insert(name, Binding::Key(key));
    }

    fn bind_import(&mut self, statement: Node<'_>) {
        let module = import_source(self.src, statement)
            .and_then(|spec| self.target(&spec))
            .and_then(|target| match target {
                Target::Module(key) => Some(key),
                _ => None,
            });
        for (name, item) in import_items(self.src, statement) {
            let binding = match (&module, item) {
                (Some(key), Item::Named(member)) => Binding::Key(format!("{key}#{member}")),
                (Some(key), Item::Default) => Binding::Key(format!("{key}#default")),
                (Some(key), Item::Namespace) => Binding::Namespace(key.clone()),
                _ => Binding::Opaque,
            };
            self.scopes[0].insert(name, binding);
        }
    }

    fn top_statement(&mut self, statement: Node<'_>) {
        match statement.kind() {
            "import_statement" => {
                if let Some(spec) = import_source(self.src, statement) {
                    self.import_edge(statement, &spec);
                }
            }
            "import_alias" | "hash_bang_line" => {}
            "export_statement" => self.export(statement),
            _ => self.top_decl(statement, statement),
        }
    }

    fn top_decl(&mut self, decl: Node<'_>, range: Node<'_>) {
        match decl.kind() {
            "ambient_declaration" => {
                for kid in kids(decl) {
                    self.top_decl(kid, range);
                }
            }
            "function_declaration" | "generator_function_declaration" | "function_signature" => {
                let name = name_of(self.src, decl).unwrap_or_else(|| "default".into());
                let key = self.key(&name);
                let kind = if is_uppercase(&name) && has_jsx(decl) {
                    "component"
                } else {
                    "function"
                };
                self.fact(&key, kind, &name, range);
                self.owners.push(key);
                self.function_like(decl);
                self.owners.pop();
            }
            "class_declaration" | "abstract_class_declaration" => {
                let name = name_of(self.src, decl).unwrap_or_else(|| "default".into());
                let key = self.key(&name);
                self.fact(&key, "class", &name, range);
                self.class_like(decl, Some(key));
            }
            "lexical_declaration" | "variable_declaration" => {
                for declarator in kids(decl) {
                    if declarator.kind() == "variable_declarator" {
                        self.declarator(declarator, range);
                    }
                }
            }
            "interface_declaration" | "type_alias_declaration" | "enum_declaration" => {
                let (kind, name) = match decl.kind() {
                    "interface_declaration" => ("interface", name_of(self.src, decl)),
                    "type_alias_declaration" => ("type", name_of(self.src, decl)),
                    _ => ("enum", name_of(self.src, decl)),
                };
                if let Some(name) = name {
                    let key = self.key(&name);
                    self.fact(&key, kind, &name, range);
                    self.owners.push(key);
                    self.type_scoped(decl);
                    self.owners.pop();
                }
            }
            _ => self.visit(decl),
        }
    }

    fn declarator(&mut self, declarator: Node<'_>, range: Node<'_>) {
        let name = declarator.child_by_field_name("name");
        let value = declarator.child_by_field_name("value");
        let annotation = declarator.child_by_field_name("type");
        match name.filter(|n| n.kind() == "identifier") {
            Some(name) => {
                let name = text(self.src, name).to_string();
                let key = self.key(&name);
                if let Some(annotation) = annotation {
                    self.owners.push(key.clone());
                    self.visit(annotation);
                    self.owners.pop();
                }
                let function = value.and_then(|value| wrapped_function(self.src, value));
                if let (Some(function), Some(value)) = (function, value) {
                    let kind = if is_uppercase(&name) && has_jsx(function) {
                        "component"
                    } else {
                        "function"
                    };
                    self.fact(&key, kind, &name, range);
                    self.owners.push(key);
                    self.visit(value);
                    self.owners.pop();
                } else if let Some(object) = value.filter(|v| v.kind() == "object") {
                    self.fact(&key, "constant", &name, range);
                    self.owners.push(key.clone());
                    self.object_members(object, &key);
                    self.owners.pop();
                } else {
                    self.fact(&key, "constant", &name, range);
                    self.owners.push(key);
                    if let Some(value) = value {
                        self.visit(value);
                    }
                    self.owners.pop();
                }
            }
            None => {
                if let Some(name) = name {
                    let mut names = Vec::new();
                    pattern_names(self.src, name, &mut names);
                    for name in names {
                        let key = self.key(&name);
                        self.fact(&key, "constant", &name, range);
                    }
                }
                for part in [annotation, value].into_iter().flatten() {
                    self.visit(part);
                }
            }
        }
        if let Some(name) = name {
            self.pattern_expressions(name);
        }
    }

    /// Facts and edges of the function-valued and other members of a top-level object literal.
    fn object_members(&mut self, object: Node<'_>, key: &str) {
        for member in kids(object) {
            match member.kind() {
                "method_definition" => match member
                    .child_by_field_name("name")
                    .and_then(|name| simple_name(self.src, name))
                {
                    Some(name) => {
                        let member_key = format!("{key}.{name}");
                        self.fact(&member_key, "method", &name, member);
                        self.owners.push(member_key);
                        self.function_like(member);
                        self.owners.pop();
                    }
                    None => self.visit(member),
                },
                "pair" => {
                    let name = member
                        .child_by_field_name("key")
                        .and_then(|name| simple_name(self.src, name));
                    match (name, member.child_by_field_name("value")) {
                        (Some(name), Some(value)) if is_function(value) => {
                            let member_key = format!("{key}.{name}");
                            self.fact(&member_key, "method", &name, member);
                            self.owners.push(member_key);
                            self.visit(value);
                            self.owners.pop();
                        }
                        _ => self.visit(member),
                    }
                }
                _ => self.visit(member),
            }
        }
    }

    fn class_like(&mut self, node: Node<'_>, key: Option<String>) {
        self.scopes.push(HashMap::new());
        self.bind_type_params(node);
        if node.kind() == "class" {
            if let Some(name) = name_of(self.src, node) {
                self.bind_local(name);
            }
        }
        let owner = key.clone().unwrap_or_else(|| self.owner());
        self.owners.push(owner);
        self.classes.push(key.clone());
        for part in kids(node) {
            match part.kind() {
                "class_body" => {
                    for member in kids(part) {
                        self.class_member(member, key.as_deref());
                    }
                }
                // The class name is a declaration, not a use.
                "identifier" | "type_identifier" => {}
                _ => self.visit(part),
            }
        }
        self.classes.pop();
        self.owners.pop();
        self.scopes.pop();
    }

    fn class_member(&mut self, member: Node<'_>, class: Option<&str>) {
        match (member.kind(), class) {
            ("method_definition", Some(class)) => {
                match member
                    .child_by_field_name("name")
                    .and_then(|name| simple_name(self.src, name))
                {
                    Some(name) => {
                        let key = format!("{class}.{name}");
                        self.fact(&key, "method", &name, member);
                        self.owners.push(key);
                        self.function_like(member);
                        self.owners.pop();
                    }
                    None => self.function_like(member),
                }
            }
            ("public_field_definition", Some(class)) => {
                let name = member
                    .child_by_field_name("name")
                    .and_then(|name| simple_name(self.src, name));
                match (name, member.child_by_field_name("value")) {
                    (Some(name), Some(value)) if is_function(value) => {
                        let key = format!("{class}.{name}");
                        self.fact(&key, "method", &name, member);
                        self.owners.push(key);
                        self.visit(value);
                        self.owners.pop();
                    }
                    _ => self.visit(member),
                }
            }
            _ => self.visit(member),
        }
    }

    fn export(&mut self, statement: Node<'_>) {
        let is_default = kids(statement).iter().any(|kid| kid.kind() == "default");
        // Decorators written before `export` run at module level.
        for kid in kids(statement) {
            if kid.kind() == "decorator" {
                self.visit(kid);
            }
        }
        if let Some(decl) = statement.child_by_field_name("declaration") {
            let name = name_of(self.src, decl);
            self.top_decl(decl, statement);
            if let (true, Some(name)) = (is_default, name) {
                let target = self.key(&name);
                self.export_to("default", statement, statement, Some(target));
            }
        } else if is_default {
            let Some(value) = statement.child_by_field_name("value") else {
                return;
            };
            if value.kind() == "identifier" {
                if let Some(binding) = self.lookup(text(self.src, value)) {
                    // ponytail: `export default ...` re-exports as the key of the default name only; an import of that default is not followed to the named export. Upgrade path: map default keys to the named key in the graph.
                    self.export_to("default", statement, statement, binding.key());
                }
            } else {
                self.anonymous_default(statement, value);
            }
        } else if let Some(spec) = export_source(self.src, statement) {
            self.import_edge(statement, &spec);
            let module = match self.target(&spec) {
                Some(Target::Module(key)) => Some(key),
                _ => None,
            };
            let clause = kids(statement)
                .into_iter()
                .find(|kid| kid.kind() == "export_clause");
            match clause {
                Some(clause) => {
                    for specifier in kids(clause) {
                        if specifier.kind() != "export_specifier" {
                            continue;
                        }
                        let (name, alias) = specifier_names(self.src, specifier);
                        let exported = alias.unwrap_or_else(|| name.clone());
                        let target = module.as_ref().map(|key| format!("{key}#{name}"));
                        self.export_to(&exported, statement, specifier, target);
                    }
                }
                None => {
                    // ponytail: `export * as ns from` is not followed, so `ns.member` has no edge. Upgrade path: a namespace export key that forwards every name of its module.
                    let has_namespace = kids(statement)
                        .iter()
                        .any(|kid| kid.kind() == "namespace_export");
                    if let (false, Some(key)) = (has_namespace, module) {
                        self.edge_from(self.module.clone(), "forwards", key, statement);
                    }
                }
            }
        } else if let Some(clause) = kids(statement)
            .into_iter()
            .find(|kid| kid.kind() == "export_clause")
        {
            for specifier in kids(clause) {
                if specifier.kind() != "export_specifier" {
                    continue;
                }
                let (local, alias) = specifier_names(self.src, specifier);
                if let Some(binding) = self.lookup(&local) {
                    let target = binding.key();
                    // A local definition already has its own fact. Only a rename adds an export.
                    let own = target.as_ref() == Some(&self.key(&local));
                    if alias.is_some() || !own {
                        let exported = alias.unwrap_or(local);
                        self.export_to(&exported, statement, specifier, target);
                    }
                }
            }
        }
    }

    /// An exported name, with an edge to what it stands for when that is in this checkout.
    fn export_to(&mut self, exported: &str, range: Node<'_>, at: Node<'_>, target: Option<String>) {
        let key = self.key(exported);
        self.fact(&key, "export", exported, range);
        if let Some(target) = target {
            self.edge_from(key, "exports", target, at);
        }
    }

    fn anonymous_default(&mut self, statement: Node<'_>, value: Node<'_>) {
        let key = self.key("default");
        match value.kind() {
            "arrow_function" | "function_expression" => {
                self.fact(&key, "function", "default", statement);
                self.owners.push(key);
                self.function_like(value);
                self.owners.pop();
            }
            "class" => {
                self.fact(&key, "class", "default", statement);
                self.class_like(value, Some(key));
            }
            "object" => {
                self.fact(&key, "constant", "default", statement);
                self.owners.push(key.clone());
                self.object_members(value, &key);
                self.owners.pop();
            }
            _ => {
                self.fact(&key, "constant", "default", statement);
                self.owners.push(key);
                self.visit(value);
                self.owners.pop();
            }
        }
    }

    /// One `imports` edge from the module to `spec`, or a gap when it leaves the checkout.
    fn import_edge(&mut self, at: Node<'_>, spec: &str) {
        match self.target(spec) {
            None => {}
            Some(Target::Module(key) | Target::Package(key)) => {
                let source = self.module.clone();
                self.edge_from(source, "imports", key, at);
            }
            Some(Target::Outside) => {
                self.gap(at, format!("import of `{spec}` leaves the checkout"));
            }
            Some(Target::Unclear(why)) => {
                self.gap(at, format!("import of `{spec}` {why}"));
            }
        }
    }

    /// Where a specifier points, or None for a file that is never code.
    fn target(&self, spec: &str) -> Option<Target> {
        if spec.starts_with("./") || spec.starts_with("../") || spec == "." || spec == ".." {
            if is_asset(spec) {
                return None;
            }
            return Some(match normalize(parent_dir(self.file), spec) {
                Some(path) => module_target(&path)?,
                None => Target::Outside,
            });
        }
        match self.ts.settings_for(self.file) {
            None => self.ts.package_target(spec),
            Some(None) => Some(Target::Unclear(
                "needs tsconfig.json, which cannot be read".to_string(),
            )),
            Some(Some(settings)) => match settings.alias(spec) {
                None => self.ts.package_target(spec),
                Some(None) => Some(Target::Outside),
                Some(Some(path)) => module_target(&path),
            },
        }
    }

    fn function_like(&mut self, node: Node<'_>) {
        self.scopes.push(HashMap::new());
        self.bind_type_params(node);
        if matches!(node.kind(), "function_expression" | "generator_function") {
            if let Some(name) = name_of(self.src, node) {
                self.bind_local(name);
            }
        }
        if let Some(params) = node.child_by_field_name("parameters") {
            for param in kids(params) {
                let mut names = Vec::new();
                pattern_names(self.src, param, &mut names);
                for name in names {
                    self.bind_local(name);
                }
            }
        }
        if let Some(parameter) = node.child_by_field_name("parameter") {
            let mut names = Vec::new();
            pattern_names(self.src, parameter, &mut names);
            for name in names {
                self.bind_local(name);
            }
        }
        if let Some(body) = node.child_by_field_name("body") {
            if body.kind() == "statement_block" {
                self.declare_block(&kids(body));
                let mut vars = Vec::new();
                for statement in kids(body) {
                    collect_vars(self.src, statement, &mut vars);
                }
                for name in vars {
                    self.bind_local(name);
                }
            }
        }
        // Parameters and type parameters are bound above, so a visit to their names finds locals.
        if let Some(type_params) = node.child_by_field_name("type_parameters") {
            self.visit(type_params);
        }
        if let Some(params) = node.child_by_field_name("parameters") {
            self.visit(params);
        }
        if let Some(parameter) = node.child_by_field_name("parameter") {
            self.visit(parameter);
        }
        if let Some(return_type) = node.child_by_field_name("return_type") {
            self.visit(return_type);
        }
        if let Some(body) = node.child_by_field_name("body") {
            if body.kind() == "statement_block" {
                for statement in kids(body) {
                    self.visit(statement);
                }
            } else {
                self.visit(body);
            }
        }
        self.scopes.pop();
    }

    /// Declares the lexical names of a block, which are visible in all of it.
    fn declare_block(&mut self, statements: &[Node<'_>]) {
        for statement in statements {
            // A namespace body can export its declarations.
            let statement = statement
                .child_by_field_name("declaration")
                .unwrap_or(*statement);
            match statement.kind() {
                "lexical_declaration" => {
                    for declarator in kids(statement) {
                        if declarator.kind() == "variable_declarator" {
                            let mut names = Vec::new();
                            if let Some(name) = declarator.child_by_field_name("name") {
                                pattern_names(self.src, name, &mut names);
                            }
                            for name in names {
                                self.bind_local(name);
                            }
                        }
                    }
                }
                "function_declaration"
                | "generator_function_declaration"
                | "function_signature"
                | "class_declaration"
                | "abstract_class_declaration"
                | "interface_declaration"
                | "type_alias_declaration"
                | "enum_declaration" => {
                    if let Some(name) = name_of(self.src, statement) {
                        self.bind_local(name);
                    }
                }
                _ => {}
            }
        }
    }

    fn bind_local(&mut self, name: String) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, Binding::Local);
        }
    }

    fn bind_type_params(&mut self, node: Node<'_>) {
        if let Some(params) = node.child_by_field_name("type_parameters") {
            for param in kids(params) {
                if let Some(name) = name_of(self.src, param) {
                    self.bind_local(name);
                }
            }
        }
    }

    /// Interface, type alias and enum bodies, with their type parameters in scope.
    fn type_scoped(&mut self, node: Node<'_>) {
        self.scopes.push(HashMap::new());
        self.bind_type_params(node);
        let name = node.child_by_field_name("name").map(|n| n.id());
        for kid in kids(node) {
            if Some(kid.id()) != name {
                self.visit(kid);
            }
        }
        self.scopes.pop();
    }

    fn visit(&mut self, node: Node<'_>) {
        match node.kind() {
            "identifier" | "shorthand_property_identifier" | "type_identifier" => {
                self.reference(node);
            }
            "statement_block" => {
                self.scopes.push(HashMap::new());
                self.declare_block(&kids(node));
                for kid in kids(node) {
                    self.visit(kid);
                }
                self.scopes.pop();
            }
            "variable_declarator" => {
                if let Some(name) = node.child_by_field_name("name") {
                    self.pattern_expressions(name);
                }
                for part in ["type", "value"] {
                    if let Some(part) = node.child_by_field_name(part) {
                        self.visit(part);
                    }
                }
            }
            // Each of these has a `this` of its own.
            "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "generator_function"
            | "method_definition" => {
                self.classes.push(None);
                self.function_like(node);
                self.classes.pop();
            }
            "arrow_function"
            | "function_signature"
            | "method_signature"
            | "abstract_method_signature"
            | "function_type"
            | "constructor_type"
            | "call_signature"
            | "construct_signature" => self.function_like(node),
            "class_declaration" | "abstract_class_declaration" | "class" => {
                self.class_like(node, None);
            }
            // The names in `[start: number, end: number]` are labels.
            "tuple_type" => {
                for kid in kids(node) {
                    match kid.child_by_field_name("type") {
                        Some(member) => self.visit(member),
                        None => self.visit(kid),
                    }
                }
            }
            "call_expression" => self.call(node, false),
            "new_expression" => self.call(node, true),
            "member_expression" => self.member(node),
            "nested_type_identifier" => self.nested_type(node),
            "jsx_self_closing_element" | "jsx_opening_element" => self.jsx(node),
            "jsx_closing_element" | "jsx_namespace_name" => {}
            "catch_clause" => {
                self.scopes.push(HashMap::new());
                if let Some(param) = node.child_by_field_name("parameter") {
                    let mut names = Vec::new();
                    pattern_names(self.src, param, &mut names);
                    for name in names {
                        self.bind_local(name);
                    }
                }
                for kid in kids(node) {
                    self.visit(kid);
                }
                self.scopes.pop();
            }
            "for_statement" => {
                self.scopes.push(HashMap::new());
                if let Some(init) = node.child_by_field_name("initializer") {
                    if init.kind() == "lexical_declaration" {
                        self.declare_block(&[init]);
                    }
                }
                for kid in kids(node) {
                    self.visit(kid);
                }
                self.scopes.pop();
            }
            "for_in_statement" => {
                self.scopes.push(HashMap::new());
                let left = node.child_by_field_name("left");
                let declares = node.child_by_field_name("kind").is_some();
                for kid in kids(node) {
                    let is_left = left.is_some_and(|l| l.id() == kid.id());
                    if declares && is_left {
                        let mut names = Vec::new();
                        pattern_names(self.src, kid, &mut names);
                        for name in names {
                            self.bind_local(name);
                        }
                        self.pattern_expressions(kid);
                    } else {
                        self.visit(kid);
                    }
                }
                self.scopes.pop();
            }
            "switch_body" => {
                self.scopes.push(HashMap::new());
                let statements: Vec<Node<'_>> = kids(node).into_iter().flat_map(kids).collect();
                self.declare_block(&statements);
                for kid in kids(node) {
                    self.visit(kid);
                }
                self.scopes.pop();
            }
            "conditional_type" => {
                self.scopes.push(HashMap::new());
                let mut names = Vec::new();
                collect_infers(self.src, node, &mut names);
                for name in names {
                    self.bind_local(name);
                }
                for kid in kids(node) {
                    self.visit(kid);
                }
                self.scopes.pop();
            }
            "index_signature" => {
                // `key` in `[key: string]` and `K` in `[K in keyof T]` are local.
                self.scopes.push(HashMap::new());
                for kid in kids(node) {
                    if kid.kind() == "identifier" {
                        self.bind_local(text(self.src, kid).to_string());
                    } else if kid.kind() == "mapped_type_clause" {
                        if let Some(name) = name_of(self.src, kid) {
                            self.bind_local(name);
                        }
                    }
                }
                for kid in kids(node) {
                    self.visit(kid);
                }
                self.scopes.pop();
            }
            "interface_declaration"
            | "type_alias_declaration"
            | "enum_declaration"
            | "internal_module" => {
                self.type_scoped(node);
            }
            _ => {
                for kid in kids(node) {
                    self.visit(kid);
                }
            }
        }
    }

    /// Visits the names a pattern declares, as far as they hold defaults and computed keys.
    fn pattern_expressions(&mut self, node: Node<'_>) {
        match node.kind() {
            "object_assignment_pattern" | "assignment_pattern" => {
                if let Some(left) = node.child_by_field_name("left") {
                    self.pattern_expressions(left);
                }
                if let Some(right) = node.child_by_field_name("right") {
                    self.visit(right);
                }
            }
            "pair_pattern" => {
                if let Some(key) = node.child_by_field_name("key") {
                    if key.kind() == "computed_property_name" {
                        self.visit(key);
                    }
                }
                if let Some(value) = node.child_by_field_name("value") {
                    self.pattern_expressions(value);
                }
            }
            "object_pattern" | "array_pattern" | "rest_pattern" => {
                for kid in kids(node) {
                    self.pattern_expressions(kid);
                }
            }
            _ => {}
        }
    }

    // ponytail: types and values share one namespace, so a type named like an import hides it. That loses an edge; it never points one at the wrong key. Upgrade path: separate type and value scopes.
    fn lookup(&self, name: &str) -> Option<Binding> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).cloned())
    }

    fn owner(&self) -> String {
        self.owners
            .last()
            .cloned()
            .unwrap_or_else(|| self.module.clone())
    }

    /// A use of a bound name, as a reference to what it stands for.
    fn reference(&mut self, node: Node<'_>) {
        let name = text(self.src, node);
        if let Some(Binding::Key(key) | Binding::Namespace(key)) = self.lookup(name) {
            self.edge("references", key, node);
        }
    }

    fn nested_type(&mut self, node: Node<'_>) {
        let module = node.child_by_field_name("module");
        let name = node.child_by_field_name("name");
        if let (Some(module), Some(name)) = (module, name) {
            if module.kind() == "identifier" {
                if let Some(Binding::Namespace(key)) = self.lookup(text(self.src, module)) {
                    let target = format!("{key}#{}", text(self.src, name));
                    self.edge("references", target, node);
                }
            }
        }
    }

    fn member(&mut self, node: Node<'_>) {
        let object = node.child_by_field_name("object");
        let property = node.child_by_field_name("property");
        match object {
            Some(object) if object.kind() == "identifier" => {
                let name = property.map(|p| text(self.src, p)).unwrap_or_default();
                match self.lookup(text(self.src, object)) {
                    Some(Binding::Namespace(key)) => {
                        self.edge("references", format!("{key}#{name}"), node);
                    }
                    _ => self.reference(object),
                }
            }
            Some(object) => self.visit(object),
            None => {}
        }
    }

    fn call(&mut self, node: Node<'_>, new: bool) {
        let callee = node.child_by_field_name(if new { "constructor" } else { "function" });
        let Some(callee) = callee else {
            for kid in kids(node) {
                self.visit(kid);
            }
            return;
        };
        match callee.kind() {
            "import" => self.dynamic_import(node, "import(expr)"),
            "identifier" => {
                let name = text(self.src, callee).to_string();
                let binding = self.lookup(&name);
                let unbound = binding.is_none();
                if !new && name == "require" && unbound {
                    self.dynamic_import(node, "require(expr)");
                } else if !new && is_test_function(&name, &binding) {
                    if let Some(title) = node
                        .child_by_field_name("arguments")
                        .and_then(|args| args.named_child(0))
                        .and_then(|arg| literal(self.src, arg))
                    {
                        self.test_fact(node, &title);
                        return;
                    }
                    self.call_name(node, &name);
                } else {
                    self.call_name(node, &name);
                }
            }
            "member_expression" => match self.test_variant_title(node, callee) {
                Some(title) => self.test_fact(node, &title),
                None => self.call_member(node, callee),
            },
            "subscript_expression" => {
                if let Some(object) = callee.child_by_field_name("object") {
                    if object.kind() == "identifier" {
                        let name = text(self.src, object).to_string();
                        if matches!(
                            self.lookup(&name),
                            Some(Binding::Key(_) | Binding::Namespace(_))
                        ) {
                            self.gap(node, format!("computed call on bound name `{name}`"));
                        }
                    }
                }
                self.visit(callee);
            }
            _ => self.visit(callee),
        }
        for kid in kids(node) {
            if kid.id() != callee.id() {
                self.visit(kid);
            }
        }
    }

    /// The literal title of `test.only(...)`, `it.skip(...)` and their kin.
    fn test_variant_title(&self, node: Node<'_>, callee: Node<'_>) -> Option<String> {
        let object = callee.child_by_field_name("object")?;
        let property = callee.child_by_field_name("property")?;
        let name = text(self.src, object);
        let variant = text(self.src, property);
        if !is_test_function(name, &self.lookup(name)) || !matches!(variant, "only" | "skip") {
            return None;
        }
        node.child_by_field_name("arguments")?
            .named_child(0)
            .and_then(|arg| literal(self.src, arg))
    }

    fn dynamic_import(&mut self, node: Node<'_>, what: &str) {
        let spec = node
            .child_by_field_name("arguments")
            .and_then(|args| args.named_child(0))
            .and_then(|arg| literal(self.src, arg));
        match spec {
            Some(spec) => self.import_edge(node, &spec),
            None => self.gap(node, format!("{what} with a computed specifier")),
        }
    }

    fn test_fact(&mut self, node: Node<'_>, title: &str) {
        let key = format!("{}#test:{title}", self.module);
        self.fact(&key, "test", title, node);
        self.owners.push(key);
        for kid in kids(node) {
            if kid.kind() == "arguments" {
                self.visit(kid);
            }
        }
        self.owners.pop();
    }

    fn call_name(&mut self, node: Node<'_>, name: &str) {
        match self.lookup(name) {
            Some(Binding::Key(key)) => self.edge("calls", key, node),
            Some(_) => {}
            None if GLOBALS.contains(&name) => {}
            None => self.gap(node, format!("call of `{name}` is bound nowhere")),
        }
    }

    fn call_member(&mut self, node: Node<'_>, callee: Node<'_>) {
        let object = callee.child_by_field_name("object");
        let name = callee
            .child_by_field_name("property")
            .map(|p| text(self.src, p).to_string())
            .unwrap_or_default();
        match object {
            Some(object) if object.kind() == "identifier" => {
                match self.lookup(text(self.src, object)) {
                    Some(Binding::Namespace(key)) => {
                        self.edge("calls", format!("{key}#{name}"), node);
                    }
                    Some(Binding::Key(key)) => {
                        self.edge("references", key.clone(), object);
                        self.edge("calls", format!("{key}.{name}"), node);
                    }
                    _ => {}
                }
            }
            Some(object) if object.kind() == "this" => {
                if let Some(Some(class)) = self.classes.last().cloned() {
                    self.edge("calls", format!("{class}.{name}"), node);
                }
            }
            Some(object) => self.visit(object),
            None => {}
        }
    }

    fn jsx(&mut self, node: Node<'_>) {
        let name = node.child_by_field_name("name");
        if let Some(name) = name {
            match name.kind() {
                "identifier" => {
                    let component = text(self.src, name).to_string();
                    if is_uppercase(&component) {
                        match self.lookup(&component) {
                            Some(Binding::Key(key)) => self.edge("renders", key, node),
                            Some(_) => {}
                            None if GLOBALS.contains(&component.as_str()) => {}
                            None => {
                                self.gap(node, format!("component `{component}` is bound nowhere"))
                            }
                        }
                    }
                }
                "member_expression" => {
                    let object = name.child_by_field_name("object");
                    let property = name.child_by_field_name("property");
                    if let (Some(object), Some(property)) = (object, property) {
                        if object.kind() == "identifier" {
                            let member = text(self.src, property).to_string();
                            match self.lookup(text(self.src, object)) {
                                Some(Binding::Namespace(key)) => {
                                    self.edge("renders", format!("{key}#{member}"), node);
                                }
                                Some(Binding::Key(key)) => {
                                    self.edge("references", key.clone(), object);
                                    self.edge("renders", format!("{key}.{member}"), node);
                                }
                                _ => {}
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        for kid in kids(node) {
            if name.is_none_or(|n| n.id() != kid.id()) {
                self.visit(kid);
            }
        }
    }

    fn edge(&mut self, kind: &str, target: String, at: Node<'_>) {
        let source = self.owner();
        self.edge_from(source, kind, target, at);
    }

    fn edge_from(&mut self, source: String, kind: &str, target: String, at: Node<'_>) {
        let (start_line, end_line) = lines(at);
        self.out.edges.push(Edge {
            source_key: source,
            kind: kind.into(),
            target_key: target,
            start_line,
            end_line,
        });
    }

    fn gap(&mut self, at: Node<'_>, reason: String) {
        let (start_line, end_line) = lines(at);
        self.out.gaps.push(Gap {
            start_line,
            end_line,
            reason,
        });
    }

    fn fact(&mut self, key: &str, kind: &str, name: &str, range: Node<'_>) {
        let (start_line, end_line) = lines(range);
        // Overloads directly after each other are one definition.
        if let Some(last) = self.out.facts.last_mut() {
            if last.key == key && last.kind == kind {
                last.end_line = end_line;
                return;
            }
        }
        self.out.facts.push(Fact {
            key: key.into(),
            kind: kind.into(),
            name: name.into(),
            start_line,
            end_line,
        });
    }
}

/// `module` for a path that is a module of this checkout, else `None` for an asset.
fn module_target(path: &str) -> Option<Target> {
    if is_asset(path) {
        return None;
    }
    Some(Target::Module(module_key(strip_code_ext(path))))
}

/// The source specifier of an import, including `import x = require("y")`.
fn import_source(src: &[u8], statement: Node<'_>) -> Option<String> {
    let source = statement.child_by_field_name("source").or_else(|| {
        kids(statement)
            .into_iter()
            .find(|kid| kid.kind() == "import_require_clause")?
            .child_by_field_name("source")
    });
    source.and_then(|node| literal(src, node))
}

fn export_source(src: &[u8], statement: Node<'_>) -> Option<String> {
    statement
        .child_by_field_name("source")
        .and_then(|node| literal(src, node))
}

/// Local name and alias (`exported` name) of an export specifier.
fn specifier_names(src: &[u8], specifier: Node<'_>) -> (String, Option<String>) {
    let alias = specifier
        .child_by_field_name("alias")
        .map(|alias| text(src, alias).to_string());
    (name_of(src, specifier).unwrap_or_default(), alias)
}

/// The bindings an import statement creates, with the item each one names.
fn import_items(src: &[u8], statement: Node<'_>) -> Vec<(String, Item)> {
    let mut items = Vec::new();
    for kid in kids(statement) {
        match kid.kind() {
            "import_clause" => {
                for part in kids(kid) {
                    match part.kind() {
                        "identifier" => items.push((text(src, part).to_string(), Item::Default)),
                        "named_imports" => {
                            for spec in kids(part) {
                                if spec.kind() != "import_specifier" {
                                    continue;
                                }
                                let member = spec
                                    .child_by_field_name("name")
                                    .map(|n| text(src, n).to_string())
                                    .unwrap_or_default();
                                let local = spec
                                    .child_by_field_name("alias")
                                    .map_or_else(|| member.clone(), |a| text(src, a).to_string());
                                items.push((local, Item::Named(member)));
                            }
                        }
                        "namespace_import" => {
                            for id in kids(part) {
                                if id.kind() == "identifier" {
                                    items.push((text(src, id).to_string(), Item::Namespace));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            "import_require_clause" => {
                for id in kids(kid) {
                    if id.kind() == "identifier" {
                        items.push((text(src, id).to_string(), Item::Namespace));
                    }
                }
            }
            _ => {}
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(path: &str, source: &str) -> Analysis {
        TypeScript::default()
            .analyze(path, source.as_bytes())
            .unwrap()
    }

    /// Edges as `kind source -> target @line`, sorted.
    fn edges(analysis: &Analysis) -> Vec<String> {
        let mut out: Vec<String> = analysis
            .edges
            .iter()
            .map(|e| {
                format!(
                    "{} {} -> {} @{}",
                    e.kind, e.source_key, e.target_key, e.start_line
                )
            })
            .collect();
        out.sort();
        out
    }

    /// Gaps as `line: reason`.
    fn gaps(analysis: &Analysis) -> Vec<String> {
        analysis
            .gaps
            .iter()
            .map(|g| format!("{}: {}", g.start_line, g.reason))
            .collect()
    }

    /// Facts as `key kind start-end`.
    fn facts(analysis: &Analysis) -> Vec<String> {
        analysis
            .facts
            .iter()
            .map(|f| format!("{} {} {}-{}", f.key, f.kind, f.start_line, f.end_line))
            .collect()
    }

    fn with_tsconfig(files: &[(&str, &str)]) -> Box<dyn Analyzer> {
        let files: Vec<(String, Vec<u8>)> = files
            .iter()
            .map(|(path, text)| ((*path).to_string(), text.as_bytes().to_vec()))
            .collect();
        TypeScript::default().configure(&files, &[]).unwrap()
    }

    #[test]
    fn scoping_follows_the_nearest_binding() {
        let source = "\
import { send } from \"./send\";
export function a(send: () => void) { send(); }
export function b({ send = fallback }: { send?: () => void }) { send(); }
export function c() { { const send = 1; send; } send(); }
export function d(list: number[]) { for (const send of list) { send(); } }
export function e() { try {} catch (send) { send(); } }
export function f() { send(); function send() {} }
export function g() { const h = () => { const send = 2; send(); }; send(); }
export function k(x: boolean) { if (x) { var send = 3; } send(); }
";
        let analysis = run("m.ts", source);
        assert_eq!(
            edges(&analysis),
            [
                "calls ts:m#c -> ts:send#send @4",
                "calls ts:m#g -> ts:send#send @8",
                "imports ts:m -> ts:send @1",
            ]
        );
    }

    #[test]
    fn export_forms_create_exports_and_forwards() {
        let source = "\
import { client } from \"./api\";
export { client as api2 };
export { client };
export default client;
export { type client /* c */ as default2 } from \"./api\";
export * from \"./api\";
export * as ns from \"./api\";
export { readFile } from \"node:fs\";
export function local() {}
";
        let analysis = run("m.ts", source);
        assert_eq!(
            edges(&analysis),
            [
                "exports ts:m#api2 -> ts:api#client @2",
                "exports ts:m#client -> ts:api#client @3",
                "exports ts:m#default -> ts:api#client @4",
                "exports ts:m#default2 -> ts:api#client @5",
                "forwards ts:m -> ts:api @6",
                "imports ts:m -> npm:node:fs @8",
                "imports ts:m -> ts:api @1",
                "imports ts:m -> ts:api @5",
                "imports ts:m -> ts:api @6",
                "imports ts:m -> ts:api @7",
            ]
        );
        assert!(facts(&analysis).contains(&"ts:m#local function 9-9".to_string()));
        assert!(facts(&analysis).contains(&"ts:m#readFile export 8-8".to_string()));
    }

    #[test]
    fn member_calls_follow_namespaces_and_this() {
        let source = "\
import * as api from \"./api\";
import { client } from \"./client\";
export class Shop {
  total() { return this.sum(); }
  sum() { return api.submit(1) + client.cancel(); }
}
";
        let analysis = run("m.ts", source);
        assert_eq!(
            edges(&analysis),
            [
                "calls ts:m#Shop.sum -> ts:api#submit @5",
                "calls ts:m#Shop.sum -> ts:client#client.cancel @5",
                "calls ts:m#Shop.total -> ts:m#Shop.sum @4",
                "imports ts:m -> ts:api @1",
                "imports ts:m -> ts:client @2",
                "references ts:m#Shop.sum -> ts:client#client @5",
            ]
        );
    }

    #[test]
    fn generics_and_satisfies_bind_type_parameters() {
        let source = "\
import type { Order } from \"./api\";
import { make } from \"./make\";
export function wrap<T extends Order>(value: T): T { return value; }
export const pick = <Order>(x: Order) => x;
export const built = make({ id: 1 }) satisfies Order;
";
        let analysis = run("m.ts", source);
        assert_eq!(
            edges(&analysis),
            [
                "calls ts:m#built -> ts:make#make @5",
                "imports ts:m -> ts:api @1",
                "imports ts:m -> ts:make @2",
                "references ts:m#built -> ts:api#Order @5",
                "references ts:m#wrap -> ts:api#Order @3",
            ]
        );
    }

    #[test]
    fn decorators_are_calls_of_their_bindings() {
        let source = "\
import { Component, Input } from \"./ui\";
@Component({ selector: \"x\" })
export class Panel {
  @Input() label = \"\";
}
";
        let analysis = run("m.ts", source);
        assert_eq!(
            edges(&analysis),
            [
                "calls ts:m -> ts:ui#Component @2",
                "calls ts:m#Panel -> ts:ui#Input @4",
                "imports ts:m -> ts:ui @1",
            ]
        );
    }

    #[test]
    fn declaration_files_and_index_files_have_their_own_keys() {
        assert_eq!(module_key("types/x.d.ts"), "ts:types/x");
        assert_eq!(module_key("index.ts"), "ts:.");
        assert_eq!(module_key("web/index.tsx"), "ts:web");
        let analysis = run("types/x.d.ts", "export interface Props {}\n");
        assert_eq!(
            facts(&analysis),
            ["ts:types/x module 1-1", "ts:types/x#Props interface 1-1"]
        );
    }

    #[test]
    fn crlf_and_bom_keep_lines() {
        let source =
            "\u{feff}import { a } from \"./a\";\r\n\r\nexport function f() {\r\n  a();\r\n}\r\n";
        let analysis = run("m.ts", source);
        assert_eq!(
            edges(&analysis),
            ["calls ts:m#f -> ts:a#a @4", "imports ts:m -> ts:a @1"]
        );
        assert!(facts(&analysis).contains(&"ts:m#f function 3-5".to_string()));
    }

    #[test]
    fn non_ascii_before_a_definition_counts_lines_not_bytes() {
        let source = "const label = \"café 日本\"; // ä\nexport function f() {\n  return 1;\n}\n";
        let analysis = run("m.ts", source);
        assert!(facts(&analysis).contains(&"ts:m#f function 2-4".to_string()));
    }

    #[test]
    fn syntax_error_names_the_first_bad_line() {
        let error = TypeScript::default()
            .analyze("m.ts", b"export function f() {\n  return (1;\n}\n")
            .unwrap_err();
        assert!(error.starts_with("syntax error at line 2"), "{error}");
    }

    #[test]
    fn valid_code_the_grammar_rejects_is_still_read() {
        for line in [
            "const a = await load<typeof import(\"./x\")>();",
            "let b: typeof import(\"./x\").b;\nconst c = load<typeof import(\"./x\")>();",
            "type D = { d?: readonly import(\"./x\").Kind[] };",
            "const e = await db.$queryRaw<{ id: number }[]>`SELECT ${1}`;",
            "const f = <img src=\"https://example.com/?q=80&w=26&fit=crop\" />;",
            "const g = <Raw html=\"<!--[if mso | IE]></td><![endif]-->\" />;",
        ] {
            let source = format!("{line}\nexport function after() {{\n  return 1;\n}}\n");
            let analysis = TypeScript::default().analyze("m.tsx", source.as_bytes());
            let analysis = analysis.unwrap_or_else(|error| panic!("{line}: {error}"));
            let at = line.lines().count() + 1;
            let after = format!("ts:m#after function {at}-{}", at + 2);
            assert!(facts(&analysis).contains(&after), "{line}");
        }
    }

    #[test]
    fn unclosed_call_argument_is_a_syntax_error() {
        let source = "export async function f() {\n  await send({ id: \"cart\", total ;\n}\n";
        let error = TypeScript::default()
            .analyze("m.tsx", source.as_bytes())
            .unwrap_err();
        assert!(error.starts_with("syntax error at line 2"), "{error}");
    }

    #[test]
    fn tsconfig_paths_take_the_longest_prefix_and_comments_do_not_matter() {
        let config = r#"{
            // aliases
            "compilerOptions": {
                "baseUrl": ".",
                "paths": {
                    "@app/*": ["src/*"],
                    "@app/ui/*": ["ui/*"],
                    "@exact": ["src/exact.ts"],
                },
            },
        }"#;
        let analyzer = with_tsconfig(&[("tsconfig.json", config)]);
        let source = "\
import a from \"@app/ui/button\";
import b from \"@app/core\";
import c from \"@exact\";
import d from \"@other\";
";
        let analysis = analyzer.analyze("web/x.ts", source.as_bytes()).unwrap();
        assert_eq!(
            edges(&analysis),
            [
                "imports ts:web/x -> npm:@other @4",
                "imports ts:web/x -> ts:src/core @2",
                "imports ts:web/x -> ts:src/exact @3",
                "imports ts:web/x -> ts:ui/button @1",
            ]
        );
    }

    #[test]
    fn extends_inherits_paths_relative_to_the_base_file() {
        let analyzer = with_tsconfig(&[
            ("tsconfig.json", r#"{ "extends": "./configs/base.json" }"#),
            (
                "configs/base.json",
                r#"{ "compilerOptions": { "baseUrl": ".", "paths": { "@lib/*": ["lib/*"] } } }"#,
            ),
        ]);
        let analysis = analyzer
            .analyze("web/x.ts", b"import l from \"@lib/x\";\n")
            .unwrap();
        assert_eq!(
            edges(&analysis),
            ["imports ts:web/x -> ts:configs/lib/x @1"]
        );
    }

    #[test]
    fn a_package_of_the_checkout_leads_to_its_source_file() {
        let files = [
            (
                "packages/price/package.json",
                r#"{ "name": "@shop/price", "exports": {
                    ".": { "source": "./src/index.ts", "types": "./dist/index.d.ts", "default": "./dist/index.js" },
                    "./*": { "source": "./src/*.js", "default": "./dist/*.js" },
                    "./tax/*": { "default": "./dist/tax/*.js" },
                    "./both": { "import": "./src/a.ts", "require": "./src/b.ts" },
                    "./hidden": null
                } }"#,
            ),
            (
                "packages/plain/package.json",
                r#"{ "name": "plain", "main": "lib/main.js", "types": "./types.d.ts" }"#,
            ),
            ("packages/bare/package.json", r#"{ "name": "bare" }"#),
            (
                "packages/built/package.json",
                r#"{ "name": "built", "main": "./dist/index.js" }"#,
            ),
            (
                "packages/sugar/package.json",
                r#"{ "name": "sugar", "exports": ["./main.ts"] }"#,
            ),
            ("one/package.json", r#"{ "name": "twice" }"#),
            ("two/package.json", r#"{ "name": "twice" }"#),
            ("broken/package.json", "{ nope"),
        ];
        let files: Vec<(String, Vec<u8>)> = files
            .iter()
            .map(|(path, text)| (path.to_string(), text.as_bytes().to_vec()))
            .collect();
        let paths = [
            "packages/bare/index.tsx",
            "packages/plain/lib/main.ts",
            "packages/plain/types.d.ts",
            "packages/price/src/a.ts",
            "packages/price/src/b.ts",
            "packages/price/src/index.ts",
            "packages/sugar/main.ts",
        ];
        let analyzer = TypeScript::default().configure(&files, &paths).unwrap();
        let source = "\
import { total } from \"@shop/price\";
import \"@shop/price/round\";
import \"@shop/price/tax/rate\";
import \"@shop/price/both\";
import \"@shop/price/hidden\";
import \"@shop/price/theme.css\";
import \"plain\";
import \"plain/lib/extra\";
import \"bare\";
import \"built\";
import \"sugar\";
import \"sugar/other\";
import \"twice\";
import \"@shop/other\";
import \"react/jsx-runtime\";
export const sum = () => total();
";
        let analysis = analyzer.analyze("web/x.ts", source.as_bytes()).unwrap();
        assert_eq!(
            edges(&analysis),
            [
                "calls ts:web/x#sum -> ts:packages/price/src#total @16",
                "imports ts:web/x -> npm:@shop/other @14",
                "imports ts:web/x -> npm:react/jsx-runtime @15",
                "imports ts:web/x -> ts:packages/bare @9",
                "imports ts:web/x -> ts:packages/plain/lib/extra @8",
                "imports ts:web/x -> ts:packages/plain/lib/main @7",
                "imports ts:web/x -> ts:packages/price/src @1",
                "imports ts:web/x -> ts:packages/price/src/round @2",
                "imports ts:web/x -> ts:packages/sugar/main @11",
            ]
        );
        let none = "names no TypeScript file of this checkout for it";
        let price = "is unclear: packages/price/package.json";
        assert_eq!(
            gaps(&analysis),
            [
                format!("3: import of `@shop/price/tax/rate` {price} {none}"),
                format!("4: import of `@shop/price/both` {price} names several source files for it"),
                format!("5: import of `@shop/price/hidden` {price} {none}"),
                format!("10: import of `built` is unclear: packages/built/package.json {none}"),
                "12: import of `sugar/other` is not among the exports of packages/sugar/package.json".into(),
                "13: import of `twice` is unclear: several package.json have the name `twice`".into(),
            ]
        );
    }

    #[test]
    fn unreadable_tsconfig_gaps_its_aliases_instead_of_guessing() {
        let analyzer = with_tsconfig(&[("tsconfig.json", "{ bad json")]);
        let analysis = analyzer
            .analyze(
                "web/x.ts",
                b"import y from \"@x/y\";\nimport z from \"./z\";\n",
            )
            .unwrap();
        assert_eq!(
            gaps(&analysis),
            ["1: import of `@x/y` needs tsconfig.json, which cannot be read"]
        );
        assert_eq!(edges(&analysis), ["imports ts:web/x -> ts:web/z @2"]);
    }

    #[test]
    fn computed_specifiers_are_gaps_and_literal_requires_are_imports() {
        let source = "\
export const load = (name: string) => import(name);
const fs = require(\"node:fs\");
";
        let analysis = run("m.ts", source);
        assert_eq!(
            gaps(&analysis),
            ["1: import(expr) with a computed specifier"]
        );
        assert_eq!(edges(&analysis), ["imports ts:m -> npm:node:fs @2"]);
    }

    #[test]
    fn leaving_the_checkout_is_a_gap_and_assets_are_not_code() {
        let source =
            "import \"../../outside/secret\";\nimport \"./logo.svg\";\nimport \"./form.css\";\n";
        let analysis = run("a.ts", source);
        assert_eq!(
            gaps(&analysis),
            ["1: import of `../../outside/secret` leaves the checkout"]
        );
        assert!(analysis.edges.is_empty());
    }

    #[test]
    fn tests_are_facts_with_literal_titles_including_only_and_skip() {
        let source = "\
import { submitOrder } from \"./orders\";
test(\"plain\", () => { submitOrder(); });
it.only(\"focused\", () => {});
const name = \"x\";
test(name, () => {});
";
        let analysis = run("m.ts", source);
        assert_eq!(
            facts(&analysis)
                .into_iter()
                .filter(|fact| fact.contains(" test "))
                .collect::<Vec<_>>(),
            ["ts:m#test:plain test 2-2", "ts:m#test:focused test 3-3"]
        );
        assert_eq!(
            edges(&analysis),
            [
                "calls ts:m#test:plain -> ts:orders#submitOrder @2",
                "imports ts:m -> ts:orders @1",
                "references ts:m -> ts:m#name @5",
            ]
        );
    }

    #[test]
    fn jsx_renders_components_and_names_missing_ones() {
        let source = "\
import { Button } from \"./ui\";
const handle = () => {};
export function App() { return <Button onClick={handle}><Missing /></Button>; }
";
        let analysis = run("app.tsx", source);
        assert_eq!(
            edges(&analysis),
            [
                "imports ts:app -> ts:ui @1",
                "references ts:app#App -> ts:app#handle @3",
                "renders ts:app#App -> ts:ui#Button @3",
            ]
        );
        assert_eq!(gaps(&analysis), ["3: component `Missing` is bound nowhere"]);
    }

    #[test]
    fn names_declared_in_types_and_namespaces_shadow_imports() {
        let source = "\
import { send, Order } from \"./api\";
export function a(send: string): void;
export function a(send: string) {}
export type Pair = [send: string, order: Order];
export function b() { type Order = string; let x: Order; }
namespace N { export function send() {} send(); }
export type Keys = { [Order in \"a\"]: Order };
export const c = class send { d() { send(); } };
";
        assert_eq!(
            edges(&run("m.ts", source)),
            [
                "imports ts:m -> ts:api @1",
                "references ts:m#Pair -> ts:api#Order @4",
            ]
        );
    }

    #[test]
    fn variable_types_are_uses() {
        let source = "\
import type { Props } from \"./api\";
export const a: Props = {};
export function f() { const b: Props = a; }
";
        assert_eq!(
            edges(&run("m.ts", source)),
            [
                "imports ts:m -> ts:api @1",
                "references ts:m#a -> ts:api#Props @2",
                "references ts:m#f -> ts:api#Props @3",
                "references ts:m#f -> ts:m#a @3",
            ]
        );
    }

    #[test]
    fn this_is_the_class_only_where_it_is_the_class() {
        let source = "\
export class A {
  go() {
    [1].map(() => this.yes());
    [1].map(function () { this.no(); });
    return { m() { this.no(); } };
  }
}
";
        assert_eq!(
            edges(&run("m.ts", source)),
            ["calls ts:m#A.go -> ts:m#A.yes @3"]
        );
    }

    #[test]
    fn declared_names_are_definitions() {
        let source = "\
export declare function f(id: string): void;
export declare const v: number;
declare class C { m(): void; }
f(\"x\");
";
        let analysis = run("types/api.d.ts", source);
        assert_eq!(
            facts(&analysis),
            [
                "ts:types/api module 1-4",
                "ts:types/api#f function 1-1",
                "ts:types/api#v constant 2-2",
                "ts:types/api#C class 3-3",
            ]
        );
        assert_eq!(
            edges(&analysis),
            ["calls ts:types/api -> ts:types/api#f @4"]
        );
        assert!(analysis.gaps.is_empty());
    }

    #[test]
    fn overloads_are_one_definition() {
        let source = "\
export function f(a: string): void;
export function f(a: number): void;
export function f(a: unknown) {}
";
        assert_eq!(
            facts(&run("m.ts", source)),
            ["ts:m module 1-3", "ts:m#f function 1-3"]
        );
    }

    #[test]
    fn a_test_function_imported_from_a_package_still_makes_tests() {
        let source = "\
import { it, test } from \"vitest\";
import { f } from \"./f\";
it(\"says 'hi'\", () => { f(); });
test.only(\"b\", () => {});
";
        let analysis = run("m.test.ts", source);
        assert!(facts(&analysis).contains(&"ts:m.test#test:says 'hi' test 3-3".to_string()));
        assert!(facts(&analysis).contains(&"ts:m.test#test:b test 4-4".to_string()));
        assert!(
            edges(&analysis).contains(&"calls ts:m.test#test:says 'hi' -> ts:f#f @3".to_string())
        );
    }

    #[test]
    fn a_shared_tsconfig_base_is_a_configuration_file() {
        let analyzer = TypeScript::default();
        assert!(analyzer.configures("tsconfig.base.json"));
        assert!(analyzer.configures("web/tsconfig.json"));
        assert!(analyzer.configures("web/package.json"));
        assert!(!analyzer.configures("web/package-lock.json"));
        // Only tsconfig.json applies to a directory by itself.
        let analyzer = with_tsconfig(&[(
            "tsconfig.base.json",
            r#"{ "compilerOptions": { "paths": { "@a": ["a.ts"] } } }"#,
        )]);
        let analysis = analyzer
            .analyze("x.ts", b"import a from \"@a\";\n")
            .unwrap();
        assert_eq!(edges(&analysis), ["imports ts:x -> npm:@a @1"]);
    }

    #[test]
    fn module_extensions_and_import_require_are_read() {
        let source = "import api = require(\"./api.cjs\");\napi.send();\n";
        assert_eq!(
            edges(&run("a/__tests__/m.mts", source)),
            [
                "calls ts:a/__tests__/m -> ts:a/__tests__/api#send @2",
                "imports ts:a/__tests__/m -> ts:a/__tests__/api @1",
            ]
        );
        assert_eq!(
            facts(&run("a/__tests__/m.cts", "")),
            ["ts:a/__tests__/m test-module 1-1"]
        );
    }

    #[test]
    fn a_call_with_an_import_type_argument_is_read() {
        let source = "\
import { f } from \"./f\";
vi.mock(\"./x\", async (original) => {
  const actual = await original<
    typeof import(\"./x\")
  >();
  return { ...actual, f: f() };
});
";
        assert_eq!(
            edges(&run("m.ts", source)),
            ["calls ts:m -> ts:f#f @6", "imports ts:m -> ts:f @1"]
        );
    }
}
