//! The shipping fixture is a fictional SAP estate: `erp/` in abapGit layout and `crm/` in ABAP File
//! Formats layout, both with the same object names, and an app that reaches ERP through `apps`.

mod support;

use std::fs;

use support::Fixture;

const HANDLER_FILE: &str = "erp/#acme#bp_shipment.clas.locals_imp.abap";
const HANDLED_BY: &str = "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT~ACCEPTSHIPMENT";
const HANDLER: &str = "sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~ACCEPTSHIPMENT";
const ENTITY_READ: &str = "sap:ERP/DATA//ACME/R_SHIPMENT";
const TABLE: &str = "sap:ERP/DATA/ZSHIPMENT";
const TABLE_FILE: &str = "erp/zshipment.tabl.xml";
const MAIN_SERVICE: &str = "fiori:app/webapp#MAINSERVICE";
const MANIFEST: &str = "app/webapp/manifest.json";
const BINDING_FILE: &str = "erp/#acme#ui_shipment_o4.srvb.xml";

fn edge(kind: &str, target: &str, at: &str) -> (String, String, String) {
    (kind.into(), target.into(), at.into())
}

#[test]
fn shipping_fixture_matches_hand_written_expectations() {
    let fixture = Fixture::open("shipping", "expected");
    fixture.assert_expected();
}

#[test]
fn deleting_the_handler_leaves_the_action_unresolved_though_crm_has_one() {
    let fixture = Fixture::open("shipping", "handler-delete");
    fs::remove_file(fixture.root.join(HANDLER_FILE)).unwrap();
    fixture.index();

    let expected = [edge(
        "handled-by",
        &format!("?{HANDLER}"),
        "erp/#acme#r_shipment.bdef.asbdef:16",
    )]
    .into_iter()
    .collect();
    assert_eq!(fixture.edges(HANDLED_BY), expected);
}

#[test]
fn deleting_the_table_leaves_its_readers_unresolved_though_crm_has_one() {
    let fixture = Fixture::open("shipping", "table-delete");
    fs::remove_file(fixture.root.join(TABLE_FILE)).unwrap();
    fixture.index();

    let reads = fixture.edges(ENTITY_READ);
    assert!(
        reads.contains(&edge(
            "reads",
            &format!("?{TABLE}"),
            "erp/#acme#r_shipment.ddls.asddls:5"
        )),
        "{reads:?}"
    );
    assert!(reads.iter().all(|(_, target, _)| !target.contains("CRM")));
}

#[test]
fn removing_the_apps_entry_leaves_the_service_target_unresolved_with_gaps() {
    let fixture = Fixture::open("shipping", "apps-removed");
    fs::write(
        fixture.root.join(".synapse-sap.json"),
        r#"{"systems": {"ERP": ["erp"], "CRM": ["crm"]}}"#,
    )
    .unwrap();
    fixture.index();

    let expected = [
        edge(
            "consumes",
            "?sap:?/SRVB//ACME/UI_SHIPMENT_O4",
            "app/webapp/manifest.json:8",
        ),
        edge(
            "consumes",
            "?sap:?/SRVD//ACME/UI_SHIPMENT",
            "app/webapp/manifest.json:8",
        ),
    ]
    .into_iter()
    .collect();
    assert_eq!(fixture.edges(MAIN_SERVICE), expected);

    let lines: Vec<u32> = fixture.gaps(MANIFEST).iter().map(|gap| gap.0).collect();
    assert_eq!(lines, [8, 15, 19]);
}

#[test]
fn without_configuration_erp_still_links_within_itself() {
    let fixture = Fixture::open("shipping", "no-config");
    fs::remove_file(fixture.root.join(".synapse-sap.json")).unwrap();
    fixture.index();

    // Without `.synapse-sap.json` the abapGit folder names the system: `erp`, lower case.
    let expected = [edge(
        "handled-by",
        "sap:erp/CLAS//ACME/BP_SHIPMENT#SHIPMENT~ACCEPTSHIPMENT",
        "erp/#acme#r_shipment.bdef.asbdef:16",
    )]
    .into_iter()
    .collect();
    assert_eq!(
        fixture.edges("sap:erp/BDEF//ACME/R_SHIPMENT#SHIPMENT~ACCEPTSHIPMENT"),
        expected
    );
    let reads: Vec<_> = fixture
        .edges("sap:erp/DATA//ACME/R_SHIPMENT")
        .into_iter()
        .filter(|(kind, _, _)| kind == "reads")
        .collect();
    assert!(reads.contains(&edge(
        "reads",
        "sap:erp/DATA/ZSHIPMENT",
        "erp/#acme#r_shipment.ddls.asddls:5"
    )));
}

#[test]
fn broken_xml_keeps_the_old_facts_as_stale_and_counts_the_file_failed() {
    let fixture = Fixture::open("shipping", "broken-xml");
    fixture.edit(BINDING_FILE, "</SRVB>", "");

    let status = fixture
        .registry
        .index_status(&fixture.checkout.id)
        .unwrap()
        .unwrap();
    // A failed analysis marks its file stale and counts it as failed; the pass itself is not failed (docs/local.md).
    assert_eq!(status.state, "ready");
    assert_eq!((status.stale, status.failed), (1, 1));
    assert!(status.errors.iter().any(|error| error.path == BINDING_FILE));

    let facts = fixture
        .registry
        .facts(&fixture.checkout.id, BINDING_FILE)
        .unwrap();
    assert!(facts
        .iter()
        .any(|fact| fact.key == "sap:ERP/SRVB//ACME/UI_SHIPMENT_O4"
            && fact.kind == "service-binding"));
}

#[test]
fn endless_nesting_in_xml_is_a_file_error_and_not_a_crash() {
    let fixture = Fixture::open("shipping", "nesting");
    fixture.write(BINDING_FILE, &"<a>".repeat(300_000));
    fixture.index();
    let status = fixture
        .registry
        .index_status(&fixture.checkout.id)
        .unwrap()
        .unwrap();
    assert_eq!((status.state.as_str(), status.failed), ("ready", 1));
}
