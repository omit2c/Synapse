//! CDS data definitions (`.ddls`), service definitions (`.srvd`) and DDIC tables (`.ddic`).

use super::lex::{self, fail, group_end, Token};
use super::{edge, fact, gap, key};
use crate::graph::Analysis;

/// Words between `define` and the view name that are not the name.
const DEFINE_WORDS: &[&str] = &[
    "root", "view", "entity", "abstract", "custom", "table", "function",
];

/// A data definition: its SQL view annotation, its view, and what the view reads or projects.
// ponytail: only the first `define` of a file is read, since a file holds one view. Upgrade: loop over every `define`.
pub fn ddls(system: &str, text: &str) -> Result<Analysis, String> {
    let tokens = lex::cds(text)?;
    let mut out = Analysis::default();
    sql_views(system, &tokens, &mut out);
    for (at, token) in tokens.iter().enumerate() {
        let extends = token.word("extend") || token.word("annotate");
        if extends && tokens.get(at + 1).is_some_and(|next| next.is_word()) {
            out.gaps.push(gap(
                token.line,
                "extend and annotate of CDS are not followed",
            ));
        }
    }
    let Some(define) = tokens.iter().position(|token| token.word("define")) else {
        return Ok(out);
    };
    let mut at = define + 1;
    let mut entity = false;
    while let Some(token) = tokens
        .get(at)
        .filter(|token| DEFINE_WORDS.iter().any(|word| token.word(word)))
    {
        entity |= token.word("abstract") || token.word("custom");
        at += 1;
    }
    let name = tokens
        .get(at)
        .filter(|token| token.is_word())
        .ok_or_else(|| fail(tokens[define].line, "view name expected"))?;
    let open = header(
        system,
        &key(system, "DATA", &name.text),
        &tokens,
        at + 1,
        &mut out,
    )?;
    let close =
        group_end(&tokens, open).ok_or_else(|| fail(tokens[open].line, "body is not closed"))?;
    let kind = if entity { "cds-entity" } else { "cds-view" };
    out.facts.push(fact(
        key(system, "DATA", &name.text),
        kind,
        &name.text,
        tokens[define].line,
        tokens[close - 1].line,
    ));
    Ok(out)
}

/// A service definition: each `expose` is an exposure of the service, and it reads its entity.
pub fn service(system: &str, text: &str) -> Result<Analysis, String> {
    let tokens = lex::cds(text)?;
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

/// Walks the header of a data definition from `at` to its body and records what it reads,
/// projects, associates and redirects. Returns the index of the body's `{`.
fn header(
    system: &str,
    source: &str,
    tokens: &[Token],
    mut at: usize,
    out: &mut Analysis,
) -> Result<usize, String> {
    while let Some(token) = tokens.get(at) {
        if token.punct("@") {
            at = skip_annotation(tokens, at);
            continue;
        }
        if token.punct("(") || token.punct("[") {
            at = group_end(tokens, at).ok_or_else(|| fail(token.line, "bracket is not closed"))?;
            continue;
        }
        if token.punct("{") {
            return Ok(at);
        }
        let target = |from: usize| {
            tokens
                .get(from)
                .filter(|next| next.is_word())
                .map(|next| (next.line, next.text.clone()))
        };
        if token.word("from") || token.word("join") {
            if let Some((line, name)) = target(at + 1) {
                out.edges
                    .push(edge(source, "reads", key(system, "DATA", &name), line));
            }
        } else if token.word("projection") && tokens.get(at + 1).is_some_and(|next| next.word("on"))
        {
            if let Some((line, name)) = target(at + 2) {
                out.edges
                    .push(edge(source, "projects", key(system, "DATA", &name), line));
            }
        } else if token.word("association") || token.word("composition") {
            let mut after = at + 1;
            if tokens.get(after).is_some_and(|next| next.punct("[")) {
                after = group_end(tokens, after)
                    .ok_or_else(|| fail(token.line, "bracket is not closed"))?;
            }
            if tokens
                .get(after)
                .is_some_and(|next| next.word("to") || next.word("of"))
            {
                if let Some((_, name)) = target(skip_words(tokens, after + 1)) {
                    out.edges.push(edge(
                        source,
                        "associates",
                        key(system, "DATA", &name),
                        token.line,
                    ));
                }
            }
        } else if token.word("redirected") && tokens.get(at + 1).is_some_and(|next| next.word("to"))
        {
            if let Some((_, name)) = target(skip_words(tokens, at + 2)) {
                out.edges.push(edge(
                    source,
                    "redirected to",
                    key(system, "DATA", &name),
                    token.line,
                ));
            }
        }
        at += 1;
    }
    Err(fail(
        tokens.last().map_or(1, |token| token.line),
        "definition has no body",
    ))
}

/// Skips the words that may sit between `to` and the target: `parent`, `child`, `composition`.
fn skip_words(tokens: &[Token], mut at: usize) -> usize {
    while tokens.get(at).is_some_and(|token| {
        ["parent", "child", "composition"]
            .iter()
            .any(|word| token.word(word))
    }) {
        at += 1;
    }
    at
}

/// Index after an annotation starting at the `@` at `at`: `@name`, then an optional `: value`.
fn skip_annotation(tokens: &[Token], at: usize) -> usize {
    let mut next = at + 1;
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
    fn compositions_and_redirects_are_associations_and_redirected_edges() {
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
            "redirected to".into(),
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
    fn extend_and_annotate_are_gaps() {
        let analysis = ddls(
            "ERP",
            "extend view entity zv with x {\n}\nannotate view zv with { }\n",
        )
        .unwrap();
        let gaps: Vec<u32> = analysis.gaps.iter().map(|gap| gap.start_line).collect();
        assert_eq!(gaps, [1, 3]);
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
}
