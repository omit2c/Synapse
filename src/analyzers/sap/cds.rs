//! CDS data definitions (`.ddls`), service definitions (`.srvd`) and DDIC tables (`.ddic`).

use super::lex::{self, fail, group_end, Token};
use super::{edge, fact, gap, key};
use crate::graph::Analysis;

/// Words between `define` and the view name that are not the name.
const DEFINE_WORDS: &[&str] = &[
    "root",
    "transient",
    "view",
    "entity",
    "abstract",
    "custom",
    "table",
    "function",
];

/// A data definition: its SQL view annotation, its view, and what the view reads or projects.
// ponytail: only the first definition of a file is read, since a file holds one. Upgrade: loop over them.
pub fn ddls(system: &str, text: &str) -> Result<Analysis, String> {
    let tokens = lex::cds(text)?;
    let mut out = Analysis::default();
    sql_views(system, &tokens, &mut out);
    let mut start = 0;
    while tokens.get(start).is_some_and(|token| token.punct("@")) {
        start = skip_annotation(&tokens, start);
    }
    let Some(first) = tokens.get(start) else {
        return Ok(out);
    };
    if first.word("extend") || first.word("annotate") {
        out.gaps.push(gap(
            first.line,
            "extend and annotate of CDS are not followed",
        ));
        return Ok(out);
    }
    // `define` may be left out.
    let mut at = start + usize::from(first.word("define"));
    let named = at;
    let mut entity = false;
    while let Some(token) = tokens
        .get(at)
        .filter(|token| DEFINE_WORDS.iter().any(|word| token.word(word)))
    {
        entity |= token.word("abstract") || token.word("custom");
        at += 1;
    }
    if at == named {
        out.gaps
            .push(gap(first.line, "this kind of CDS definition is not read"));
        return Ok(out);
    }
    let name = tokens
        .get(at)
        .filter(|token| token.is_word())
        .ok_or_else(|| fail(first.line, "view name expected"))?;
    let view = key(system, "DATA", &name.text);
    relations(system, &view, &tokens, at + 1, &mut out)?;
    let kind = if entity { "cds-entity" } else { "cds-view" };
    out.facts.push(fact(
        view,
        kind,
        &name.text,
        first.line,
        tokens.last().map_or(first.line, |token| token.line),
    ));
    Ok(out)
}

/// A service definition: each `expose` is an exposure of the service, and it reads its entity.
pub fn service(system: &str, text: &str) -> Result<Analysis, String> {
    let tokens = lex::cds(text)?;
    if let Some(extend) = tokens.iter().find(|token| token.word("extend")) {
        return Ok(Analysis {
            gaps: vec![gap(extend.line, "service extensions are not followed")],
            ..Analysis::default()
        });
    }
    let define = definition(&tokens, "service")?;
    let name = &tokens[define + 2];
    let open = define + 3;
    let close = body(&tokens, open)?;
    let service = key(system, "SRVD", &name.text);
    let mut out = Analysis::default();
    out.facts.push(fact(
        service.clone(),
        "service",
        &name.text,
        tokens[define].line,
        tokens[close - 1].line,
    ));
    for at in open..close {
        if !tokens[at].word("expose") {
            continue;
        }
        let target = tokens
            .get(at + 1)
            .filter(|token| token.is_word())
            .ok_or_else(|| fail(tokens[at].line, "entity name expected after expose"))?;
        // ponytail: without `as`, the alias is the last segment of the name. Upgrade: follow the SAP default alias rules.
        let alias = match (tokens.get(at + 2), tokens.get(at + 3)) {
            (Some(as_word), Some(alias)) if as_word.word("as") && alias.is_word() => {
                alias.text.clone()
            }
            _ => target
                .text
                .rsplit('/')
                .next()
                .unwrap_or(&target.text)
                .to_string(),
        };
        let exposure = format!("{service}#{}", alias.to_uppercase());
        let end = tokens[at..close]
            .iter()
            .find(|token| token.punct(";"))
            .map_or(tokens[at].line, |semi| semi.line);
        out.facts.push(fact(
            exposure.clone(),
            "exposure",
            &alias,
            tokens[at].line,
            end,
        ));
        out.edges
            .push(edge(&service, "exposes", exposure.clone(), tokens[at].line));
        out.edges.push(edge(
            &exposure,
            "reads",
            key(system, "DATA", &target.text),
            target.line,
        ));
    }
    Ok(out)
}

/// A DDIC table or structure.
pub fn ddic(system: &str, text: &str) -> Result<Analysis, String> {
    let tokens = lex::cds(text)?;
    let define = tokens
        .iter()
        .position(|token| token.word("define"))
        .ok_or_else(|| fail(1, "no table or structure definition"))?;
    let kind = match tokens.get(define + 1) {
        Some(token) if token.word("table") => "table",
        Some(token) if token.word("structure") => "structure",
        _ => {
            return Err(fail(
                tokens[define].line,
                "table or structure expected after define",
            ))
        }
    };
    let name = tokens
        .get(define + 2)
        .filter(|token| token.is_word())
        .ok_or_else(|| fail(tokens[define].line, "name expected"))?;
    let open = tokens[define + 2..]
        .iter()
        .position(|token| token.punct("{"))
        .map(|offset| define + 2 + offset)
        .ok_or_else(|| fail(name.line, "body expected"))?;
    let close = body(&tokens, open)?;
    let mut out = Analysis::default();
    out.facts.push(fact(
        key(system, "DATA", &name.text),
        kind,
        &name.text,
        tokens[define].line,
        tokens[close - 1].line,
    ));
    Ok(out)
}

/// `define <word> NAME`: the index of `define`.
fn definition(tokens: &[Token], word: &str) -> Result<usize, String> {
    let define = tokens
        .iter()
        .position(|token| token.word("define"))
        .ok_or_else(|| fail(1, &format!("no {word} definition")))?;
    if !tokens.get(define + 1).is_some_and(|token| token.word(word)) {
        return Err(fail(
            tokens[define].line,
            &format!("{word} expected after define"),
        ));
    }
    if !tokens.get(define + 2).is_some_and(|token| token.is_word()) {
        return Err(fail(tokens[define].line, "name expected"));
    }
    Ok(define)
}

/// Index just after the body that opens at `open`.
fn body(tokens: &[Token], open: usize) -> Result<usize, String> {
    if !tokens.get(open).is_some_and(|token| token.punct("{")) {
        return Err(fail(
            tokens.get(open).map_or(1, |token| token.line),
            "{ expected",
        ));
    }
    group_end(tokens, open).ok_or_else(|| fail(tokens[open].line, "body is not closed"))
}

/// Walks a data definition from `at` to its end and records what it reads, projects and
/// associates. Sources stand outside the `{ }` element lists, one per branch of a union;
/// associations and redirects may stand inside them.
fn relations(
    system: &str,
    source: &str,
    tokens: &[Token],
    mut at: usize,
    out: &mut Analysis,
) -> Result<(), String> {
    let mut open: Vec<u32> = Vec::new();
    let mut bodies = 0;
    while let Some(token) = tokens.get(at) {
        if token.punct("@") {
            at = skip_annotation(tokens, at);
            continue;
        }
        if token.punct("{") {
            open.push(token.line);
            bodies += 1;
        } else if token.punct("}") {
            open.pop();
        }
        let is = |offset: usize, word: &str| tokens.get(at + offset).is_some_and(|t| t.word(word));
        let mut link = |kind: &str, object: &str, mut from: usize| {
            // A joined source may stand in parentheses.
            while tokens.get(from).is_some_and(|t| t.punct("(")) {
                from += 1;
            }
            if let Some(target) = tokens.get(from).filter(|t| t.is_word()) {
                out.edges.push(edge(
                    source,
                    kind,
                    key(system, object, &target.text),
                    target.line,
                ));
            }
        };
        if token.word("association") || token.word("composition") {
            let mut after = at + 1;
            if tokens.get(after).is_some_and(|next| next.punct("[")) {
                after = group_end(tokens, after)
                    .ok_or_else(|| fail(token.line, "bracket is not closed"))?;
            }
            if tokens
                .get(after)
                .is_some_and(|next| next.word("to") || next.word("of"))
            {
                link("associates", "DATA", skip_words(tokens, after));
            }
        } else if token.word("redirected") && is(1, "to") {
            link("associates", "DATA", skip_words(tokens, at + 1));
        } else if open.is_empty() {
            if token.word("from") || token.word("join") {
                link("reads", "DATA", at + 1);
            } else if token.word("projection") && is(1, "on") {
                link("projects", "DATA", at + 2);
            } else if token.word("implemented") && is(1, "by") && is(2, "method") {
                // The method of a table function, `class=>method`.
                if let (Some(class), Some(method)) = (tokens.get(at + 3), tokens.get(at + 6)) {
                    out.edges.push(edge(
                        source,
                        "handled-by",
                        key(system, "CLAS", &format!("{}#{}", class.text, method.text)),
                        class.line,
                    ));
                }
            }
        }
        at += 1;
    }
    if let Some(line) = open.first() {
        return Err(fail(*line, "body is not closed"));
    }
    if bodies == 0 {
        return Err(fail(
            tokens.last().map_or(1, |token| token.line),
            "definition has no body",
        ));
    }
    Ok(())
}

/// Skips the words that may sit between an association and its target, such as `to parent`,
/// `of exact one to many` and `to composition child`.
fn skip_words(tokens: &[Token], mut at: usize) -> usize {
    while tokens.get(at).is_some_and(|token| {
        [
            "to",
            "of",
            "exact",
            "one",
            "many",
            "parent",
            "child",
            "composition",
        ]
        .iter()
        .any(|word| token.word(word))
    }) {
        at += 1;
    }
    at
}

/// Index after an annotation starting at the `@` at `at`: `@name`, then an optional `: value`.
fn skip_annotation(tokens: &[Token], at: usize) -> usize {
    // `@<` annotates the element before it.
    let mut next = at + 1 + usize::from(tokens.get(at + 1).is_some_and(|token| token.punct("<")));
    if tokens.get(next).is_some_and(|token| token.is_word()) {
        next += 1;
    }
    if !tokens.get(next).is_some_and(|token| token.punct(":")) {
        return next;
    }
    next += 1;
    match tokens.get(next) {
        Some(token) if token.punct("{") || token.punct("(") || token.punct("[") => {
            group_end(tokens, next).unwrap_or(tokens.len())
        }
        // `#VALUE` is one enumeration value.
        Some(token) if token.punct("#") => next + 2,
        Some(_) => next + 1,
        None => next,
    }
}

/// `@AbapCatalog.sqlViewName: 'NAME'` names the SQL view of a data definition.
fn sql_views(system: &str, tokens: &[Token], out: &mut Analysis) {
    for (at, token) in tokens.iter().enumerate() {
        let is_annotation = token.punct("@")
            && tokens
                .get(at + 1)
                .is_some_and(|next| next.word("AbapCatalog.sqlViewName"))
            && tokens.get(at + 2).is_some_and(|next| next.punct(":"));
        if !is_annotation {
            continue;
        }
        if let Some(view) = tokens
            .get(at + 3)
            .filter(|value| value.kind == lex::Kind::Str)
        {
            out.facts.push(fact(
                key(system, "DATA", &view.text),
                "sql-view",
                &view.text,
                token.line,
                token.line,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R_VIEW: &str =
        include_str!("../../../fixtures/shipping/erp/#acme#r_shipment.ddls.asddls");
    const C_VIEW: &str =
        include_str!("../../../fixtures/shipping/erp/#acme#c_shipment.ddls.asddls");
    const SERVICE: &str =
        include_str!("../../../fixtures/shipping/erp/#acme#ui_shipment.srvd.srvdsrv");
    const TABLE: &str = include_str!("../../../fixtures/shipping/crm/(acme)zshipment.tabl.ddic");

    fn edges(analysis: &Analysis) -> Vec<(String, String, String, u32)> {
        analysis
            .edges
            .iter()
            .map(|edge| {
                (
                    edge.source_key.clone(),
                    edge.kind.clone(),
                    edge.target_key.clone(),
                    edge.start_line,
                )
            })
            .collect()
    }

    #[test]
    fn a_view_reads_its_tables_and_associates_its_targets() {
        let analysis = ddls("ERP", R_VIEW).unwrap();
        let view = "sap:ERP/DATA//ACME/R_SHIPMENT";
        assert!(analysis.facts.iter().any(|f| f.key == view
            && f.kind == "cds-view"
            && f.start_line == 4
            && f.end_line == 14));
        assert!(analysis
            .facts
            .iter()
            .any(|f| f.key == "sap:ERP/DATA/ZRSHIPMENT"
                && f.kind == "sql-view"
                && f.start_line == 1));
        let found = edges(&analysis);
        assert!(found.contains(&(
            view.into(),
            "reads".into(),
            "sap:ERP/DATA/ZSHIPMENT".into(),
            5
        )));
        assert!(found.contains(&(
            view.into(),
            "reads".into(),
            "sap:ERP/DATA/ZCARRIER".into(),
            6
        )));
        assert!(found.contains(&(
            view.into(),
            "associates".into(),
            "sap:ERP/DATA/ZI_CARRIER".into(),
            7
        )));
        assert!(analysis.gaps.is_empty());
    }

    #[test]
    fn a_projection_projects_its_source() {
        let analysis = ddls("ERP", C_VIEW).unwrap();
        assert_eq!(analysis.facts[0].end_line, 13);
        assert_eq!(
            edges(&analysis),
            [(
                "sap:ERP/DATA//ACME/C_SHIPMENT".into(),
                "projects".into(),
                "sap:ERP/DATA//ACME/R_SHIPMENT".into(),
                7
            )]
        );
    }

    #[test]
    fn an_abstract_entity_is_an_entity() {
        let analysis = ddls(
            "ERP",
            "define abstract entity /acme/a_one {\n  key id : abap.char(4);\n}\n",
        )
        .unwrap();
        assert_eq!(analysis.facts[0].kind, "cds-entity");
    }

    #[test]
    fn compositions_and_redirects_are_associations() {
        let text = "define view entity /acme/v_two as select from zt\n\
                    composition [0..*] of /acme/v_child as _Child\n\
                    association [1..1] to parent /acme/v_root as _Root on $projection.id = _Root.id\n\
                    association to /acme/v_other redirected to parent /acme/v_redirect as _Other\n{\n  id\n}\n";
        let analysis = ddls("ERP", text).unwrap();
        assert_eq!(analysis.facts[0].kind, "cds-view");
        let found = edges(&analysis);
        assert!(found.contains(&(
            "sap:ERP/DATA//ACME/V_TWO".into(),
            "associates".into(),
            "sap:ERP/DATA//ACME/V_CHILD".into(),
            2
        )));
        assert!(found.contains(&(
            "sap:ERP/DATA//ACME/V_TWO".into(),
            "associates".into(),
            "sap:ERP/DATA//ACME/V_ROOT".into(),
            3
        )));
        assert!(found.contains(&(
            "sap:ERP/DATA//ACME/V_TWO".into(),
            "associates".into(),
            "sap:ERP/DATA//ACME/V_REDIRECT".into(),
            4
        )));
    }

    #[test]
    fn comments_strings_and_annotation_values_hide_code() {
        let text = "/* from fake */ @Foo: { from: 'x' }\n@Bar: 'join zz'\ndefine view entity /acme/v_c as select from zt // join zy\n{\n  from\n}\n";
        let analysis = ddls("ERP", text).unwrap();
        assert_eq!(
            edges(&analysis),
            [(
                "sap:ERP/DATA//ACME/V_C".into(),
                "reads".into(),
                "sap:ERP/DATA/ZT".into(),
                3
            )]
        );
    }

    #[test]
    fn a_service_extension_is_a_gap() {
        let analysis = service("ERP", "extend service zs with { expose zc as C; }").unwrap();
        assert!(analysis.facts.is_empty());
        assert_eq!(analysis.gaps.len(), 1);
    }

    #[test]
    fn a_service_exposes_and_reads_each_entity() {
        let analysis = service("ERP", SERVICE).unwrap();
        assert_eq!(analysis.facts[0].key, "sap:ERP/SRVD//ACME/UI_SHIPMENT");
        assert_eq!(
            (analysis.facts[0].start_line, analysis.facts[0].end_line),
            (2, 5)
        );
        let found = edges(&analysis);
        assert!(found.contains(&(
            "sap:ERP/SRVD//ACME/UI_SHIPMENT".into(),
            "exposes".into(),
            "sap:ERP/SRVD//ACME/UI_SHIPMENT#SHIPMENT".into(),
            3
        )));
        assert!(found.contains(&(
            "sap:ERP/SRVD//ACME/UI_SHIPMENT#CARRIER".into(),
            "reads".into(),
            "sap:ERP/DATA/ZI_CARRIER".into(),
            4
        )));
        let exposure = analysis
            .facts
            .iter()
            .find(|f| f.key.ends_with("#SHIPMENT"))
            .unwrap();
        assert_eq!((exposure.start_line, exposure.end_line), (3, 3));
    }

    #[test]
    fn a_ddic_table_spans_from_its_define() {
        let analysis = ddic("CRM", TABLE).unwrap();
        assert_eq!(analysis.facts[0].key, "sap:CRM/DATA/ZSHIPMENT");
        assert_eq!(
            (analysis.facts[0].start_line, analysis.facts[0].end_line),
            (3, 7)
        );
    }

    #[test]
    fn an_unclosed_body_is_an_error_with_its_line() {
        let error = ddls(
            "ERP",
            "define view entity /acme/v_x as select from zt\n{\n  id\n",
        )
        .unwrap_err();
        assert_eq!(error, "line 2: body is not closed");
    }

    /// `(kind, target after the system, line)` of each edge.
    fn targets(text: &str) -> Vec<(String, String, u32)> {
        ddls("ERP", text)
            .unwrap()
            .edges
            .into_iter()
            .map(|e| {
                (
                    e.kind,
                    e.target_key.replace("sap:ERP/DATA/", ""),
                    e.start_line,
                )
            })
            .collect()
    }

    fn hit(kind: &str, target: &str, line: u32) -> (String, String, u32) {
        (kind.into(), target.into(), line)
    }

    #[test]
    fn the_body_and_later_branches_are_read() {
        let text = "define view entity A as projection on B {\n  key id,\n  _C : redirected to composition child C,\n  _P : redirected to parent P,\n  @UI: { hidden: true } _Q : redirected to Q\n}";
        assert_eq!(
            targets(text),
            [
                hit("projects", "B", 1),
                hit("associates", "C", 3),
                hit("associates", "P", 4),
                hit("associates", "Q", 5),
            ]
        );
        let text = "define view entity U as select from t1 { x }\nunion all select from t2 { x }\nwhere x = 1";
        assert_eq!(
            targets(text),
            [hit("reads", "T1", 1), hit("reads", "T2", 2)]
        );
        assert_eq!(ddls("ERP", text).unwrap().facts[0].end_line, 3);
    }

    #[test]
    fn associations_in_every_notation() {
        let text = "define custom entity E {\n  key id : abap.int4;\n  _a : association [0..1] to parent A on 1 = 1;\n  _b : composition of exact one to many B;\n  _c : association of many to one C on 1 = 1;\n}";
        assert_eq!(
            targets(text),
            [
                hit("associates", "A", 3),
                hit("associates", "B", 4),
                hit("associates", "C", 5),
            ]
        );
    }

    #[test]
    fn define_is_optional_and_other_forms_keep_their_names() {
        for (text, kind) in [
            ("view entity X as select from t { a }", "cds-view"),
            ("define view X as select from t { a }", "cds-view"),
            (
                "define transient view entity X as projection on t { a }",
                "cds-view",
            ),
            (
                "define table function X returns { a : b; } implemented by method zcl_x=>get;",
                "cds-view",
            ),
            ("define root abstract entity X { a : b; }", "cds-entity"),
        ] {
            let facts = ddls("ERP", text).unwrap().facts;
            assert_eq!(
                (facts[0].name.as_str(), facts[0].kind.as_str()),
                ("X", kind),
                "{text}"
            );
        }
        let function =
            "define table function X returns { a : b; }\nimplemented by method zcl_x=>get;";
        assert_eq!(
            ddls("ERP", function).unwrap().edges[0].target_key,
            "sap:ERP/CLAS/ZCL_X#GET"
        );
    }

    #[test]
    fn a_form_that_is_not_read_is_a_gap() {
        for text in [
            "define type X : abap.int4;",
            "extend view entity X with { a }",
            "annotate view X with { }",
        ] {
            let analysis = ddls("ERP", text).unwrap();
            assert!(analysis.facts.is_empty(), "{text}");
            assert_eq!(analysis.gaps.len(), 1, "{text}");
        }
    }

    #[test]
    fn dashes_and_escaped_quotes() {
        let text = "@EndUserText.label: 'Agent\\'s'\ndefine view entity A as select from t -- the agent's\n{ a }";
        assert_eq!(targets(text), [hit("reads", "T", 2)]);
    }
}
