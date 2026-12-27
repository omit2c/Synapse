//! SAP analyzer. It follows a Fiori app through its OData service, CDS views, behavior definitions
//! and ABAP handlers to the tables they read, offline. A name is linked only inside its own SAP
//! system, so a target that cannot be placed in one is left unresolved, with a gap where the file
//! says why. See `docs/analyzers/sap.md`.

mod abap;
mod bdef;
mod cds;
mod json;
mod lex;
mod manifest;
mod xml;

use sha2::{Digest, Sha256};

use crate::graph::{hex, Analysis, Edge, Fact, Gap};
use crate::index::Analyzer;

const CONFIG_FILE: &str = ".synapse-sap.json";
const ABAPGIT_FILE: &str = ".abapgit.xml";
const NO_SYSTEM: &str =
    "no SAP system is configured for this file; add its folder under systems in .synapse-sap.json";
const APP_NO_SYSTEM: &str =
    "no SAP system is configured for this app; add it under apps in .synapse-sap.json";

/// What a file is, by its name. The first analyzer that accepts a path owns it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    SrvbXml,
    SrvbJson,
    Service,
    Cds,
    Bdef,
    TableXml,
    TableDdic,
    Abap,
    Manifest,
    Config,
}

fn source_of(path: &str) -> Option<Source> {
    let name = file_name(path).to_lowercase();
    if name == CONFIG_FILE {
        return Some(Source::Config);
    }
    if name == "manifest.json" {
        return Some(Source::Manifest);
    }
    const SUFFIXES: [(&str, Source); 13] = [
        (".srvb.xml", Source::SrvbXml),
        (".srvb.json", Source::SrvbJson),
        (".srvd.srvdsrv", Source::Service),
        (".srvd.acds", Source::Service),
        (".ddls.asddls", Source::Cds),
        (".ddls.acds", Source::Cds),
        (".bdef.asbdef", Source::Bdef),
        (".bdef.abdl", Source::Bdef),
        (".tabl.xml", Source::TableXml),
        (".tabl.ddic", Source::TableDdic),
        (".clas.abap", Source::Abap),
        (".clas.locals_imp.abap", Source::Abap),
        (".clas.locals_def.abap", Source::Abap),
    ];
    SUFFIXES
        .iter()
        .find(|(suffix, _)| name.ends_with(suffix))
        .map(|(_, source)| *source)
}

/// Which system a file belongs to, from the configuration files of the checkout.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Config {
    /// Folder and system from `systems` and `apps`. Each folder is listed once, first file wins.
    mapped: Vec<(String, String)>,
    /// Folders that hold an `.abapgit.xml`. Their system is the folder itself, or `.` at the root.
    abapgit: Vec<String>,
}

impl Config {
    fn from_files(files: &[(String, Vec<u8>)]) -> Config {
        let mut config = Config::default();
        for (path, bytes) in files {
            let folder = folder_of(path);
            if file_name(path) == ABAPGIT_FILE {
                if !config.abapgit.iter().any(|known| known == folder) {
                    config.abapgit.push(folder.to_string());
                }
                continue;
            }
            // A file that does not parse or has the wrong shape configures nothing.
            let Ok(text) = std::str::from_utf8(bytes) else {
                continue;
            };
            let Ok(root) = json::parse(text.trim_start_matches('\u{feff}')) else {
                continue;
            };
            for member in root.get("systems").map_or(&[][..], |value| value.members()) {
                for item in member.value.items() {
                    if let Some(entry) = item.as_str() {
                        config.add(folder, entry, &member.key);
                    }
                }
            }
            for member in root.get("apps").map_or(&[][..], |value| value.members()) {
                if let Some(system) = member.value.as_str() {
                    config.add(folder, &member.key, system);
                }
            }
        }
        config
    }

    fn add(&mut self, base: &str, entry: &str, system: &str) {
        let Some(folder) = join(base, entry) else {
            return;
        };
        if !self.mapped.iter().any(|(known, _)| *known == folder) {
            self.mapped.push((folder, system.to_string()));
        }
    }

    /// The system named for a path by the longest configured folder that holds it.
    fn mapped_system(&self, path: &str) -> Option<&str> {
        self.mapped
            .iter()
            .filter(|(folder, _)| holds(folder, path))
            .max_by_key(|(folder, _)| folder.len())
            .map(|(_, system)| system.as_str())
    }

    /// The system of an object: the configured folders first, then the nearest `.abapgit.xml`.
    fn system(&self, path: &str) -> Option<String> {
        if let Some(system) = self.mapped_system(path) {
            return Some(system.to_string());
        }
        self.abapgit
            .iter()
            .filter(|folder| holds(folder, path))
            .max_by_key(|folder| folder.len())
            .map(|folder| {
                if folder.is_empty() {
                    ".".into()
                } else {
                    folder.clone()
                }
            })
    }
}

/// True when `folder` is the root or an ancestor of `path`.
fn holds(folder: &str, path: &str) -> bool {
    folder.is_empty()
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// `base` joined with `entry`, both `/`-separated. None when the result leaves the checkout.
fn join(base: &str, entry: &str) -> Option<String> {
    let entry = entry.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for part in base.split('/').chain(entry.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

pub struct Sap {
    config: Config,
    stamp: String,
}

impl Default for Sap {
    fn default() -> Self {
        Sap {
            config: Config::default(),
            stamp: "sap-1".into(),
        }
    }
}

impl Analyzer for Sap {
    fn stamp(&self) -> String {
        self.stamp.clone()
    }

    fn accepts(&self, path: &str) -> bool {
        source_of(path).is_some()
    }

    fn analyze(&self, path: &str, source: &[u8]) -> Result<Analysis, String> {
        let source_kind = source_of(path).ok_or_else(|| "not an SAP file".to_string())?;
        let text = decode(source)?;
        match source_kind {
            Source::Config => {
                json::parse(text)?;
                Ok(Analysis::default())
            }
            Source::Manifest => manifest::app(path, text, self.config.system(path).as_deref()),
            _ => {
                let (system, configured) = match self.config.system(path) {
                    Some(system) => (system, true),
                    // Never `?` alone, which is what an unlinked app names.
                    None => (format!("?./{}", folder_of(path)), false),
                };
                let mut analysis = match source_kind {
                    Source::SrvbXml => xml::binding(&system, path, text)?,
                    Source::SrvbJson => manifest::binding(&system, path, text)?,
                    Source::Service => cds::service(&system, text)?,
                    Source::Cds => cds::ddls(&system, text)?,
                    Source::Bdef => bdef::analyze(&system, text)?,
                    Source::TableXml => xml::table(&system, path, text)?,
                    Source::TableDdic => cds::ddic(&system, text)?,
                    Source::Abap => abap::analyze(&system, path, text)?,
                    Source::Manifest | Source::Config => unreachable!("handled above"),
                };
                if !configured {
                    analysis.gaps.push(gap(1, NO_SYSTEM));
                }
                Ok(analysis)
            }
        }
    }

    fn configures(&self, path: &str) -> bool {
        matches!(file_name(path), CONFIG_FILE | ABAPGIT_FILE)
    }

    fn configure(&self, files: &[(String, Vec<u8>)], _paths: &[&str]) -> Option<Box<dyn Analyzer>> {
        if files.is_empty() {
            return None;
        }
        let config = Config::from_files(files);
        // The stamp covers what the files configure, so an unrelated change reanalyzes nothing.
        let stamp = format!("sap-1+{}", hex(&Sha256::digest(format!("{config:?}"))));
        Some(Box::new(Sap { config, stamp }))
    }
}

fn decode(source: &[u8]) -> Result<&str, String> {
    let text = std::str::from_utf8(source).map_err(|error| {
        let line = source[..error.valid_up_to()]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count()
            + 1;
        format!("line {line}: not UTF-8")
    })?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(text))
}

/// The last path segment.
fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The folder of a path, empty at the root.
fn folder_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// The file name up to its first period: the object's name in its file.
fn base_name(path: &str) -> &str {
    let name = file_name(path);
    name.split('.').next().unwrap_or(name)
}

/// `/NS/NAME` for a base name written as `#ns#name` (abapGit) or `(ns)name` (ABAP File Formats).
fn object_name(base: &str) -> String {
    if let Some((ns, name)) = base.strip_prefix('#').and_then(|rest| rest.split_once('#')) {
        return format!("/{ns}/{name}");
    }
    if let Some((ns, name)) = base.strip_prefix('(').and_then(|rest| rest.split_once(')')) {
        return format!("/{ns}/{name}");
    }
    base.to_string()
}

/// `sap:SYSTEM/TYPE/NAME`. Names compare without case, so the name is uppercase in the key.
fn key(system: &str, kind: &str, name: &str) -> String {
    format!("sap:{system}/{kind}/{}", name.to_uppercase())
}

/// Lines of a file, as a whole-file range ends.
fn lines(text: &str) -> u32 {
    text.lines().count().max(1) as u32
}

fn fact(key: String, kind: &str, name: &str, start: u32, end: u32) -> Fact {
    Fact {
        key,
        kind: kind.into(),
        name: name.into(),
        start_line: start,
        end_line: end,
    }
}

fn edge(source: &str, kind: &str, target: String, line: u32) -> Edge {
    Edge {
        source_key: source.into(),
        kind: kind.into(),
        target_key: target,
        start_line: line,
        end_line: line,
    }
}

fn gap(line: u32, reason: &str) -> Gap {
    Gap {
        start_line: line,
        end_line: line,
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn analyze(path: &str, text: &str) -> Analysis {
        Sap::default().analyze(path, text.as_bytes()).unwrap()
    }

    fn configured(files: &[(&str, &str)]) -> Box<dyn Analyzer> {
        let files: Vec<(String, Vec<u8>)> = files
            .iter()
            .map(|(path, text)| (path.to_string(), text.as_bytes().to_vec()))
            .collect();
        Sap::default().configure(&files, &[]).unwrap()
    }

    #[test]
    fn object_names_from_both_layouts() {
        assert_eq!(object_name("#acme#r_shipment"), "/acme/r_shipment");
        assert_eq!(object_name("(acme)r_shipment"), "/acme/r_shipment");
        assert_eq!(object_name("zshipment"), "zshipment");
        assert_eq!(
            key("ERP", "DATA", "/acme/r_shipment"),
            "sap:ERP/DATA//ACME/R_SHIPMENT"
        );
    }

    #[test]
    fn a_namespaced_object_gets_the_same_key_in_both_layouts() {
        let source = "define root view entity /acme/r_shipment as select from zshipment {\n key id as Id\n}\n";
        let keys = |analysis: Analysis| -> Vec<String> {
            analysis
                .facts
                .into_iter()
                .map(|fact| fact.key)
                .filter(|key| key.contains("R_SHIPMENT"))
                .collect()
        };
        let abapgit = configured(&[(".synapse-sap.json", r#"{"systems": {"ERP": ["erp"]}}"#)]);
        let erp = abapgit
            .analyze("erp/#acme#r_shipment.ddls.asddls", source.as_bytes())
            .unwrap();
        let aff = abapgit
            .analyze("erp/(acme)r_shipment.ddls.acds", source.as_bytes())
            .unwrap();
        assert_eq!(keys(erp), ["sap:ERP/DATA//ACME/R_SHIPMENT"]);
        assert_eq!(keys(aff), ["sap:ERP/DATA//ACME/R_SHIPMENT"]);
    }

    #[test]
    fn a_folder_is_matched_by_components_not_text() {
        let config = Config::from_files(&[(
            ".synapse-sap.json".into(),
            br#"{"systems": {"ERP": ["erp"]}}"#.to_vec(),
        )]);
        assert_eq!(config.system("erp/a.ddls.asddls").as_deref(), Some("ERP"));
        assert_eq!(config.system("erpx/a.ddls.asddls"), None);
    }

    #[test]
    fn the_longest_folder_wins_and_apps_map_to_systems() {
        let config = Config::from_files(&[(
            ".synapse-sap.json".into(),
            br#"{"systems": {"ERP": ["erp"], "CRM": ["erp/crm"]}, "apps": {"app": "ERP"}}"#
                .to_vec(),
        )]);
        assert_eq!(config.system("erp/crm/x.ddls.acds").as_deref(), Some("CRM"));
        assert_eq!(config.system("erp/x.ddls.acds").as_deref(), Some("ERP"));
        assert_eq!(
            config.mapped_system("app/webapp/manifest.json"),
            Some("ERP")
        );
    }

    #[test]
    fn a_nested_configuration_is_relative_to_its_folder() {
        let config = Config::from_files(&[(
            "team/.synapse-sap.json".into(),
            br#"{"systems": {"ERP": ["erp"]}}"#.to_vec(),
        )]);
        assert_eq!(
            config.system("team/erp/x.ddls.acds").as_deref(),
            Some("ERP")
        );
        assert_eq!(config.system("erp/x.ddls.acds"), None);
    }

    #[test]
    fn the_nearest_abapgit_folder_names_the_system_without_configuration() {
        let config = Config::from_files(&[("erp/.abapgit.xml".into(), b"<abapGit/>".to_vec())]);
        assert_eq!(config.system("erp/src/x.clas.abap").as_deref(), Some("erp"));
        assert_eq!(config.system("other/x.clas.abap"), None);
    }

    #[test]
    fn an_object_outside_any_system_reports_a_gap() {
        let analysis = analyze(
            "loose/x.ddls.asddls",
            "define view entity X as select from y {}",
        );
        assert_eq!(analysis.gaps.len(), 1);
        assert_eq!(analysis.gaps[0].start_line, 1);
        assert!(analysis.gaps[0].reason.contains("no SAP system"));
    }

    #[test]
    fn a_malformed_configuration_fails_as_a_file_and_configures_nothing() {
        let error = Sap::default()
            .analyze(".synapse-sap.json", b"{\n\"systems\": }")
            .unwrap_err();
        assert_eq!(error, "line 2: expected a value");
        let configuration = configured(&[(".synapse-sap.json", "{ nope")]);
        assert_eq!(
            configuration.stamp(),
            configured(&[(".synapse-sap.json", "{ nope")]).stamp()
        );
    }

    #[test]
    fn a_changed_configuration_changes_the_stamp() {
        let before = configured(&[(".synapse-sap.json", r#"{"systems": {"ERP": ["erp"]}}"#)]);
        let after = configured(&[(".synapse-sap.json", r#"{"systems": {"ERP": ["other"]}}"#)]);
        assert_ne!(before.stamp(), after.stamp());
        assert_eq!(Sap::default().stamp(), "sap-1");
    }

    #[test]
    fn crlf_and_a_byte_order_mark_do_not_move_lines() {
        let text = "\u{feff}define view entity A as select from b {\r\n key c\r\n}\r\n";
        let analysis = analyze("erp/#x#a.ddls.asddls", text);
        let fact = analysis
            .facts
            .iter()
            .find(|fact| fact.kind == "cds-view")
            .unwrap();
        assert_eq!((fact.start_line, fact.end_line), (1, 3));
    }

    #[test]
    fn an_unlinked_app_never_reaches_an_object_in_the_checkout_root() {
        let manifest = r#"{"sap.app": {"dataSources": {"m": {"uri": "/sap/opu/odata/sap/ZB/"}}}}"#;
        let app = analyze("app/manifest.json", manifest);
        let binding = analyze("zb.srvb.json", r#"{"services": []}"#);
        assert_ne!(app.edges[0].target_key, binding.facts[0].key);
    }

    #[test]
    fn an_app_inside_a_system_folder_belongs_to_it() {
        let abapgit = configured(&[("erp/.abapgit.xml", "<abapGit/>")]);
        let manifest = r#"{"sap.app": {"dataSources": {"m": {"uri": "/sap/opu/odata/sap/ZB/"}}}}"#;
        let app = abapgit
            .analyze("erp/app/manifest.json", manifest.as_bytes())
            .unwrap();
        assert_eq!(app.edges[0].target_key, "sap:erp/SRVB/ZB");
    }

    #[test]
    fn a_folder_outside_the_checkout_configures_nothing() {
        let config = Config::from_files(&[(
            ".synapse-sap.json".into(),
            br#"{"systems": {"ERP": ["../erp"]}}"#.to_vec(),
        )]);
        assert_eq!(config.system("erp/x.ddls.acds"), None);
    }

    #[test]
    fn unrelated_changes_in_a_configuration_keep_the_stamp() {
        let one = configured(&[("erp/.abapgit.xml", "<abapGit/>")]);
        let two = configured(&[("erp/.abapgit.xml", "<abapGit> </abapGit>")]);
        assert_eq!(one.stamp(), two.stamp());
    }
}
