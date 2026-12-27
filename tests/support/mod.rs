//! Checks an analyzer against a fixture and its hand-written `expected.json`:
//!
//! - `facts`: `[key, kind, "path:start-end"]`, each present exactly once.
//! - `edges`: `{source: [[kind, target, "path:line"], ...]}`, the complete list for each source
//!   named. A target written `?key` must stay unresolved.
//! - `impact`: `{key: [source, ...]}`, the complete set of sources that reach a key.
//! - `gaps`: `["path:line", "part of the reason"]`, complete for each file named.
//! - `clean`: paths that must report no gap.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use synapse::analyzers;
use synapse::index::{reconcile, Mode};
use synapse::registry::{Checkout, Registry};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Expected {
    facts: Vec<(String, String, String)>,
    edges: BTreeMap<String, Vec<(String, String, String)>>,
    impact: BTreeMap<String, BTreeSet<String>>,
    gaps: Vec<(String, String)>,
    clean: Vec<String>,
}

pub struct Fixture {
    pub root: PathBuf,
    pub registry: Registry,
    pub checkout: Checkout,
    source: PathBuf,
}

impl Fixture {
    /// Copies `fixtures/NAME` to a scratch checkout and indexes it with the shipped analyzers.
    pub fn open(name: &str, test: &str) -> Fixture {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join(name);
        let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("{name}-{test}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join(name);
        copy(&source, &root);
        fs::remove_file(root.join("expected.json")).unwrap();
        let registry = Registry::open(&base.join("state")).unwrap();
        let checkout = registry.register(&root, "main").unwrap();
        let fixture = Fixture {
            root,
            registry,
            checkout,
            source,
        };
        fixture.index();
        fixture
    }

    pub fn index(&self) {
        reconcile(
            &self.registry,
            &self.checkout,
            &analyzers::all(),
            Mode::Quick,
        )
        .unwrap();
    }

    pub fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// Replaces text that must occur exactly once in a file, then indexes.
    pub fn edit(&self, path: &str, from: &str, to: &str) {
        let text = fs::read_to_string(self.root.join(path)).unwrap();
        assert_eq!(text.matches(from).count(), 1, "{from:?} in {path}");
        self.write(path, &text.replace(from, to));
        self.index();
    }

    /// Edges of `source` as `(kind, target, "path:line")`. Unresolved targets start with `?`.
    pub fn edges(&self, source: &str) -> BTreeSet<(String, String, String)> {
        let mut out = BTreeSet::new();
        for link in self
            .registry
            .edges_from(&self.checkout.id, source)
            .unwrap()
        {
            let at = format!("{}:{}", link.path, link.edge.start_line);
            let targets = match link.targets.is_empty() {
                true => vec![format!("?{}", link.edge.target_key)],
                false => link.targets,
            };
            for target in targets {
                out.insert((link.edge.kind.clone(), target, at.clone()));
            }
        }
        out
    }

    /// Keys with an edge that reaches `key`.
    pub fn impact(&self, key: &str) -> BTreeSet<String> {
        self.registry
            .edges_to(&self.checkout.id, key)
            .unwrap()
            .into_iter()
            .map(|link| link.edge.source_key)
            .collect()
    }

    /// Gaps of a file as `(line, reason)`.
    pub fn gaps(&self, path: &str) -> Vec<(u32, String)> {
        self.registry
            .gaps(&self.checkout.id, path)
            .unwrap()
            .into_iter()
            .map(|gap| (gap.start_line, gap.reason))
            .collect()
    }

    pub fn assert_expected(&self) {
        let text = fs::read_to_string(self.source.join("expected.json")).unwrap();
        let expected: Expected = serde_json::from_str(&text).unwrap();
        let status = self
            .registry
            .index_status(&self.checkout.id)
            .unwrap()
            .unwrap();
        assert_eq!((status.state.as_str(), &status.errors), ("ready", &vec![]));

        for (key, kind, at) in &expected.facts {
            let (path, lines) = at.rsplit_once(':').unwrap();
            let found: Vec<_> = self
                .registry
                .facts(&self.checkout.id, path)
                .unwrap()
                .into_iter()
                .filter(|fact| fact.key == *key && fact.kind == *kind)
                .map(|fact| format!("{}-{}", fact.start_line, fact.end_line))
                .collect();
            assert_eq!(found, [lines], "{kind} {key} in {path}");
        }
        for (source, edges) in expected.edges {
            let edges: BTreeSet<_> = edges.into_iter().collect();
            assert_eq!(self.edges(&source), edges, "edges of {source}");
        }
        for (key, sources) in expected.impact {
            assert_eq!(self.impact(&key), sources, "impact of {key}");
        }
        let mut by_file: BTreeMap<String, Vec<(u32, String)>> = BTreeMap::new();
        for (at, reason) in expected.gaps {
            let (path, line) = at.rsplit_once(':').unwrap();
            let gap = (line.parse().unwrap(), reason);
            by_file.entry(path.into()).or_default().push(gap);
        }
        for path in expected.clean {
            assert!(!by_file.contains_key(&path), "{path} is listed twice");
            assert_ne!(self.registry.facts(&self.checkout.id, &path).unwrap(), []);
            by_file.insert(path, Vec::new());
        }
        for (path, gaps) in by_file {
            let found = self.gaps(&path);
            let matches = found.len() == gaps.len()
                && found
                    .iter()
                    .zip(&gaps)
                    .all(|(found, gap)| found.0 == gap.0 && found.1.contains(&gap.1));
            assert!(matches, "gaps of {path}: found {found:?}, expected {gaps:?}");
        }
    }
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}
