//! Fiori app manifests (`sap.app`, `sap.ui5.models`) and the JSON bindings of ABAP File Formats.

use super::json::{self, Value};
use super::{base_name, edge, fact, gap, key, lines, object_name, APP_NO_SYSTEM};
use crate::graph::Analysis;

/// The app of a manifest at `path`. `system` is the one its folder is linked to, if any.
pub fn app(path: &str, text: &str, system: Option<&str>) -> Result<Analysis, String> {
    let root = json::parse(text)?;
    let mut out = Analysis::default();
    let Some(app) = root.get("sap.app") else {
        return Ok(out);
    };
    let folder = match path.rsplit_once('/') {
        Some((folder, _)) => folder.to_string(),
        None => ".".to_string(),
    };
    let app_key = format!("fiori:{folder}");
    let name = app
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or(&folder)
        .to_string();
    out.facts
        .push(fact(app_key.clone(), "app", &name, 1, lines(text)));
    let source_key = |name: &str| format!("fiori:{folder}#{}", name.to_uppercase());

    for member in app.get("dataSources").map_or(&[][..], Value::members) {
        let source = source_key(&member.key);
        out.facts.push(fact(
            source.clone(),
            "data-source",
            &member.key,
            member.line,
            member.value.end,
        ));
        let kind = member
            .value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("OData");
        if kind != "OData" {
            continue;
        }
        let Some(address) = member.value.get("uri") else {
            out.gaps
                .push(gap(member.line, "OData data source has no address"));
            continue;
        };
        let Some(targets) = address.as_str().and_then(odata_targets) else {
            out.gaps
                .push(gap(address.line, "not an SAP OData service path"));
            continue;
        };
        let system = match system {
            Some(system) => system.to_string(),
            None => {
                out.gaps.push(gap(address.line, APP_NO_SYSTEM));
                "?".to_string()
            }
        };
        for (kind, object) in targets {
            out.edges.push(edge(
                &source,
                "consumes",
                key(&system, kind, &object),
                address.line,
            ));
        }
    }

    for member in root
        .get("sap.ui5")
        .and_then(|ui| ui.get("models"))
        .map_or(&[][..], Value::members)
    {
        let model = format!("fiori:{folder}#model:{}", member.key.to_uppercase());
        out.facts.push(fact(
            model.clone(),
            "model",
            &member.key,
            member.line,
            member.value.end,
        ));
        out.edges
            .push(edge(&app_key, "uses", model.clone(), member.line));
        if let Some(data_source) = member.value.get("dataSource") {
            if let Some(name) = data_source.as_str() {
                out.edges
                    .push(edge(&model, "uses", source_key(name), data_source.line));
            }
        }
    }
    Ok(out)
}

/// The `(kind, object)` pairs an OData address names, or None for an address that is not an SAP
/// service path. V4: `/sap/opu/odata4/NS/BINDING/srvd/NS/SERVICE/VERSION/` names the binding and
/// the service definition. V2: `/sap/opu/odata/NS/NAME/` names the binding. `sap` means no namespace.
// ponytail: a V2 address names only the binding; its service definition is not read from the address. Upgrade: read the V2 metadata.
fn odata_targets(address: &str) -> Option<Vec<(&'static str, String)>> {
    let path = address.split(['?', '#']).next()?;
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    match parts.as_slice() {
        ["sap", "opu", "odata4", ns, name, "srvd" | "srvd_a2x", srvd_ns, srvd, _version] => {
            Some(vec![
                ("SRVB", object(ns, name)),
                ("SRVD", object(srvd_ns, srvd)),
            ])
        }
        ["sap", "opu", "odata", ns, name] => {
            // `NAME;v=2` asks for a version of the same service.
            let name = name.split(';').next().unwrap_or(name);
            Some(vec![("SRVB", object(ns, name))])
        }
        _ => None,
    }
}

fn object(ns: &str, name: &str) -> String {
    if ns.eq_ignore_ascii_case("sap") {
        name.to_string()
    } else {
        format!("/{ns}/{name}")
    }
}

/// The binding in ABAP File Formats: its name comes from the file, and each service version
/// binds the service definition it names.
pub fn binding(system: &str, path: &str, text: &str) -> Result<Analysis, String> {
    let root = json::parse(text)?;
    let name = object_name(base_name(path));
    let binding = key(system, "SRVB", &name);
    let mut out = Analysis::default();
    out.facts.push(fact(
        binding.clone(),
        "service-binding",
        &name,
        1,
        lines(text),
    ));
    for service in root.get("services").map_or(&[][..], Value::items) {
        for version in service.get("versions").map_or(&[][..], Value::items) {
            let Some(definition) = version.get("serviceDefinition") else {
                continue;
            };
            let Some(name) = definition.as_str() else {
                continue;
            };
            out.edges.push(edge(
                &binding,
                "binds",
                key(system, "SRVD", name.trim()),
                definition.line,
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"{
  "sap.app": {
    "id": "acme.shipment",
    "dataSources": {
      "mainService": { "uri": "/sap/opu/odata4/acme/ui_shipment_o4/srvd/acme/ui_shipment/0001/" },
      "legacy": { "uri": "/sap/opu/odata/acme/ZSHIP/", "type": "OData" },
      "feed": { "uri": "/other/", "type": "OData" },
      "json": { "uri": "https://feeds.example.invalid/x.json", "type": "JSON" }
    }
  },
  "sap.ui5": { "models": { "": { "dataSource": "mainService" }, "i18n": {} } }
}"#;

    #[test]
    fn v4_and_v2_addresses_name_their_objects() {
        assert_eq!(
            odata_targets("/sap/opu/odata4/acme/ui_shipment_o4/srvd/acme/ui_shipment/0001/"),
            Some(vec![
                ("SRVB", "/acme/ui_shipment_o4".into()),
                ("SRVD", "/acme/ui_shipment".into())
            ])
        );
        assert_eq!(
            odata_targets("/sap/opu/odata4/sap/zui_ship_o4/srvd/sap/zui_ship/0001/"),
            Some(vec![
                ("SRVB", "zui_ship_o4".into()),
                ("SRVD", "zui_ship".into())
            ])
        );
        assert_eq!(
            odata_targets("/sap/opu/odata/acme/ZSHIP/"),
            Some(vec![("SRVB", "/acme/ZSHIP".into())])
        );
        assert_eq!(odata_targets("/odata/shipments/"), None);
        assert_eq!(odata_targets("/sap/opu/odata4/acme/ui/srvd/acme/ui/"), None);
    }

    #[test]
    fn data_sources_models_and_their_lines() {
        let analysis = app("app/webapp/manifest.json", MANIFEST, Some("ERP")).unwrap();
        let edges: Vec<_> = analysis
            .edges
            .iter()
            .map(|edge| {
                (
                    edge.source_key.as_str(),
                    edge.kind.as_str(),
                    edge.target_key.as_str(),
                    edge.start_line,
                )
            })
            .collect();
        assert!(edges.contains(&(
            "fiori:app/webapp#MAINSERVICE",
            "consumes",
            "sap:ERP/SRVB//ACME/UI_SHIPMENT_O4",
            5
        )));
        assert!(edges.contains(&(
            "fiori:app/webapp#MAINSERVICE",
            "consumes",
            "sap:ERP/SRVD//ACME/UI_SHIPMENT",
            5
        )));
        assert!(edges.contains(&(
            "fiori:app/webapp#LEGACY",
            "consumes",
            "sap:ERP/SRVB//ACME/ZSHIP",
            6
        )));
        assert!(edges.contains(&("fiori:app/webapp", "uses", "fiori:app/webapp#model:", 11)));
        assert!(edges.contains(&(
            "fiori:app/webapp#model:",
            "uses",
            "fiori:app/webapp#MAINSERVICE",
            11
        )));
        let gaps: Vec<_> = analysis
            .gaps
            .iter()
            .map(|gap| (gap.start_line, gap.reason.as_str()))
            .collect();
        assert_eq!(gaps, [(7, "not an SAP OData service path")]);
        assert!(analysis
            .facts
            .iter()
            .any(|fact| fact.key == "fiori:app/webapp#model:I18N" && fact.kind == "model"));
        assert!(analysis
            .facts
            .iter()
            .any(|fact| fact.name == "json" && fact.kind == "data-source"));
    }

    #[test]
    fn an_unlinked_app_targets_no_system_and_says_how_to_link_it() {
        let analysis = app("app/webapp/manifest.json", MANIFEST, None).unwrap();
        assert!(analysis
            .edges
            .iter()
            .any(|edge| edge.target_key == "sap:?/SRVB//ACME/UI_SHIPMENT_O4"));
        assert_eq!(
            analysis
                .gaps
                .iter()
                .filter(|gap| gap.reason == APP_NO_SYSTEM)
                .count(),
            2
        );
    }

    #[test]
    fn a_manifest_without_sap_app_yields_nothing() {
        let analysis = app("ui/manifest.json", r#"{"_version": "1.0"}"#, None).unwrap();
        assert!(analysis.facts.is_empty() && analysis.edges.is_empty() && analysis.gaps.is_empty());
    }

    #[test]
    fn a_binding_in_file_formats_binds_its_definition_by_line() {
        let text = "{\n \"services\": [\n  {\n   \"versions\": [\n    {\n     \"serviceDefinition\": \"/acme/ui_ship\"\n    }\n   ]\n  }\n ]\n}";
        let analysis = binding("CRM", "crm/(acme)ui_shipment_o4.srvb.json", text).unwrap();
        assert_eq!(analysis.facts[0].key, "sap:CRM/SRVB//ACME/UI_SHIPMENT_O4");
        assert_eq!(analysis.edges[0].target_key, "sap:CRM/SRVD//ACME/UI_SHIP");
        assert_eq!(analysis.edges[0].start_line, 6);
    }

    #[test]
    fn broken_json_is_an_error_with_its_line() {
        assert_eq!(
            app("app/manifest.json", "{\n\"sap.app\": [}", None).unwrap_err(),
            "line 2: expected a value"
        );
    }

    #[test]
    fn addresses_with_a_query_a_version_or_a_web_api_binding() {
        assert_eq!(
            odata_targets("/sap/opu/odata4/sap/zapi_o4/srvd_a2x/sap/zapi/0001/?sap-client=100"),
            Some(vec![("SRVB", "zapi_o4".into()), ("SRVD", "zapi".into())])
        );
        assert_eq!(
            odata_targets("/sap/opu/odata/sap/ZUI_X;v=2/"),
            Some(vec![("SRVB", "ZUI_X".into())])
        );
    }
}
