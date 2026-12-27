//! abapGit XML of service bindings (`.srvb.xml`) and transparent tables (`.tabl.xml`).

use roxmltree::{Document, Node};

use super::lex::fail;
use super::{base_name, edge, fact, key, lines, object_name};
use crate::graph::Analysis;

/// A service binding. Its name is in METADATA, and each service it contains is bound by name.
pub fn binding(system: &str, path: &str, text: &str) -> Result<Analysis, String> {
    let doc = parse(text)?;
    let srvb = find(doc.root_element(), "SRVB").ok_or_else(|| fail(1, "no SRVB object"))?;
    let name = srvb
        .children()
        .find(|node| node.has_tag_name("METADATA"))
        .and_then(|meta| child_text(meta, "NAME"))
        .map(str::to_string)
        .unwrap_or_else(|| object_name(base_name(path)));
    let binding = key(system, "SRVB", &name);
    let mut out = Analysis::default();
    out.facts.push(fact(
        binding.clone(),
        "service-binding",
        &name,
        1,
        lines(text),
    ));
    for node in srvb
        .descendants()
        .filter(|node| node.has_tag_name("SRVD_REF"))
    {
        let Some(target) = child_text(node, "NAME") else {
            continue;
        };
        let name_node = node.children().find(|child| child.has_tag_name("NAME"));
        let line = name_node.map_or(1, |n| doc.text_pos_at(n.range().start).row);
        out.edges
            .push(edge(&binding, "binds", key(system, "SRVD", target), line));
    }
    Ok(out)
}

/// A transparent table or a structure from its DD02V entry.
pub fn table(system: &str, path: &str, text: &str) -> Result<Analysis, String> {
    let doc = parse(text)?;
    let dd02v = find(doc.root_element(), "DD02V").ok_or_else(|| fail(1, "no DD02V entry"))?;
    let name = child_text(dd02v, "TABNAME")
        .map(str::to_string)
        .unwrap_or_else(|| object_name(base_name(path)));
    let kind = if child_text(dd02v, "TABCLASS") == Some("INTTAB") {
        "structure"
    } else {
        "table"
    };
    let mut out = Analysis::default();
    out.facts.push(fact(
        key(system, "DATA", &name),
        kind,
        &name,
        1,
        lines(text),
    ));
    Ok(out)
}

fn parse(text: &str) -> Result<Document<'_>, String> {
    Document::parse(text).map_err(|error| {
        let pos = error.pos();
        format!("line {}: {error}", pos.row)
    })
}

/// The first element named `name` below `root`, the root included.
fn find<'a, 'input>(root: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    root.descendants()
        .find(|node| node.is_element() && node.has_tag_name(name))
}

/// The trimmed text of the first child element named `name`.
fn child_text<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.children()
        .find(|child| child.has_tag_name(name))
        .and_then(|child| child.text())
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRVB: &str = include_str!("../../../fixtures/shipping/erp/#acme#ui_shipment_o4.srvb.xml");

    #[test]
    fn a_binding_names_its_service_definition_by_line() {
        let analysis = binding("ERP", "erp/#acme#ui_shipment_o4.srvb.xml", SRVB).unwrap();
        assert_eq!(analysis.facts[0].key, "sap:ERP/SRVB//ACME/UI_SHIPMENT_O4");
        assert_eq!(analysis.facts[0].end_line, 40);
        assert_eq!(analysis.edges.len(), 1);
        assert_eq!(analysis.edges[0].kind, "binds");
        assert_eq!(
            analysis.edges[0].target_key,
            "sap:ERP/SRVD//ACME/UI_SHIPMENT"
        );
        assert_eq!(analysis.edges[0].start_line, 29);
    }

    #[test]
    fn a_table_and_a_structure_are_both_data() {
        let table = table(
            "ERP",
            "erp/zshipment.tabl.xml",
            include_str!("../../../fixtures/shipping/erp/zshipment.tabl.xml"),
        )
        .unwrap();
        assert_eq!(table.facts[0].key, "sap:ERP/DATA/ZSHIPMENT");
        assert_eq!(table.facts[0].kind, "table");
        let text = "<abapGit xmlns:asx=\"http://www.sap.com/abapxml\"><asx:abap><asx:values><DD02V><TABNAME>ZS_LINE</TABNAME><TABCLASS>INTTAB</TABCLASS></DD02V></asx:values></asx:abap></abapGit>";
        let structure = table_of(text);
        assert_eq!(structure.facts[0].kind, "structure");
        assert_eq!(structure.facts[0].key, "sap:ERP/DATA/ZS_LINE");
    }

    fn table_of(text: &str) -> Analysis {
        table("ERP", "erp/zs_line.tabl.xml", text).unwrap()
    }

    #[test]
    fn a_name_in_a_namespaced_file_takes_the_name_from_the_file_when_missing() {
        let text = "<abapGit xmlns:asx=\"http://www.sap.com/abapxml\"><asx:abap><asx:values><SRVB><CONTENT/></SRVB></asx:values></asx:abap></abapGit>";
        let analysis = binding("CRM", "crm/(acme)ui_x.srvb.xml", text).unwrap();
        assert_eq!(analysis.facts[0].key, "sap:CRM/SRVB//ACME/UI_X");
    }

    #[test]
    fn broken_xml_names_the_line() {
        let text = "<abapGit xmlns:asx=\"http://www.sap.com/abapxml\">\n<asx:abap>\n</abapGit>\n";
        let error = binding("ERP", "erp/#acme#x.srvb.xml", text).unwrap_err();
        assert!(error.starts_with("line 3:"), "{error}");
    }
}
