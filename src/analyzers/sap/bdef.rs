//! Behavior definitions (`.bdef.asbdef`, `.bdef.abdl`): the root behavior, its entities, their
//! operations, and the classes that handle them.

use super::lex::{self, fail, group_end, Token};
use super::{edge, fact, gap, key, lines};
use crate::graph::Analysis;

/// The header of a behavior definition: its kind, and the class named before the first entity.
struct Header<'a> {
    kind: &'a str,
    class: Option<(u32, String)>,
}

/// One behavior definition: its root, each entity, and what each operation does.
pub fn analyze(system: &str, text: &str) -> Result<Analysis, String> {
    let tokens = lex::cds(text)?;
    let Some(first) = next_behavior(&tokens, 0) else {
        let extends = tokens.iter().find(|token| token.word("extend"));
        return match extends {
            Some(token) => Ok(Analysis {
                gaps: vec![gap(token.line, "behavior extensions are not followed")],
                ..Analysis::default()
            }),
            None => Err(fail(1, "no behavior definition")),
        };
    };
    let header = header_of(&tokens[..first]);
    let root = tokens[first + 3].text.clone();
    let mut out = Analysis::default();
    out.facts.push(fact(
        key(system, "BDEF", &root),
        "behavior",
        &root,
        1,
        lines(text),
    ));
    let mut at = 0;
    while let Some(define) = next_behavior(&tokens, at) {
        at = entity(system, &header, &root, &tokens, define, &mut out)?;
    }
    Ok(out)
}

/// Index of the next `define behavior for NAME`. Other definitions, such as
/// `define authorization context`, are passed over.
fn next_behavior(tokens: &[Token], from: usize) -> Option<usize> {
    tokens[from..]
        .windows(4)
        .position(|w| {
            w[0].word("define") && w[1].word("behavior") && w[2].word("for") && w[3].is_word()
        })
        .map(|offset| from + offset)
}

/// The header before the first `define`: `managed`, `unmanaged`, `projection` or `interface`,
/// and an `implementation in class` that the entities may share.
fn header_of(tokens: &[Token]) -> Header<'_> {
    let kind = tokens
        .iter()
        .find_map(|token| {
            ["managed", "unmanaged", "projection", "interface"]
                .into_iter()
                .find(|kind| token.word(kind))
        })
        .unwrap_or("managed");
    Header {
        kind,
        class: implementation(tokens),
    }
}

/// The class of an `implementation in class NAME` clause, with the line of its keyword.
fn implementation(tokens: &[Token]) -> Option<(u32, String)> {
    tokens.iter().enumerate().find_map(|(at, token)| {
        let clause = token.word("implementation")
            && tokens.get(at + 1).is_some_and(|t| t.word("in"))
            && tokens.get(at + 2).is_some_and(|t| t.word("class"));
        let name = tokens.get(at + 3).filter(|t| t.is_word())?;
        clause.then(|| (token.line, name.text.clone()))
    })
}

/// One `define behavior for NAME [alias ALIAS] { ... }`. Returns the index after its body.
fn entity(
    system: &str,
    header: &Header,
    root: &str,
    tokens: &[Token],
    define: usize,
    out: &mut Analysis,
) -> Result<usize, String> {
    let name = &tokens[define + 3];
    let alias = if tokens.get(define + 4).is_some_and(|t| t.word("alias")) {
        tokens
            .get(define + 5)
            .filter(|token| token.is_word())
            .ok_or_else(|| fail(tokens[define].line, "alias expected"))?
            .text
            .clone()
    } else {
        name.text.clone()
    };
    // ponytail: the header of an entity is read by its keywords only; no clause is checked for order.
    let open = body_start(tokens, define + 4)
        .ok_or_else(|| fail(tokens[define].line, "entity body expected"))?;
    let close =
        group_end(tokens, open).ok_or_else(|| fail(tokens[open].line, "body is not closed"))?;
    let define_line = tokens[define].line;
    let entity = key(system, "BDEF", &format!("{root}#{alias}"));
    out.facts.push(fact(
        entity.clone(),
        "entity-behavior",
        &alias,
        define_line,
        tokens[close - 1].line,
    ));
    out.edges.push(edge(
        &key(system, "DATA", &name.text),
        "behavior",
        entity.clone(),
        define_line,
    ));

    let header_tokens = &tokens[define + 4..open];
    for (at, token) in header_tokens.iter().enumerate() {
        let is_table = header_tokens
            .get(at + 1)
            .is_some_and(|next| next.word("table"));
        if !((token.word("persistent") || token.word("draft")) && is_table) {
            continue;
        }
        if let Some(target) = header_tokens.get(at + 2).filter(|next| next.is_word()) {
            out.edges.push(edge(
                &entity,
                "writes",
                key(system, "DATA", &target.text),
                token.line,
            ));
        }
    }
    let own = implementation(header_tokens);
    let class = match (&own, &header.class) {
        (Some((_, class)), _) => Some(class.clone()),
        (None, Some((line, class))) => {
            out.edges
                .push(edge(&entity, "uses", key(system, "CLAS", class), *line));
            Some(class.clone())
        }
        (None, None) => None,
    };
    if let Some((line, class)) = &own {
        out.edges
            .push(edge(&entity, "uses", key(system, "CLAS", class), *line));
    }

    let mut unmanaged_standard = false;
    let mut needs_class = false;
    let end = close - 1;
    let mut at = open + 1;
    while at < end {
        if tokens[at].punct(";") {
            at += 1;
            continue;
        }
        let start = at;
        let stop = statement_end(tokens, start, end)
            .ok_or_else(|| fail(tokens[start].line, "statement is not closed"))?;
        at = stop;
        let statement = &tokens[start..stop];
        if ["create", "update", "delete"]
            .iter()
            .any(|word| statement[0].word(word))
        {
            unmanaged_standard |= header.kind == "unmanaged";
            continue;
        }
        if statement.first().is_some_and(|t| t.word("use")) {
            if let (Some(action), Some(name)) = (statement.get(1), statement.get(2)) {
                if action.word("action") && name.is_word() {
                    let fact_key = key(system, "BDEF", &format!("{root}#{alias}~{}", name.text));
                    let last = statement.last().map_or(name.line, |t| t.line);
                    out.facts
                        .push(fact(fact_key, "behavior-use", &name.text, name.line, last));
                }
            }
            continue;
        }
        let Some(op) = operation(statement) else {
            continue;
        };
        let op_key = key(system, "BDEF", &format!("{root}#{alias}~{}", op.name));
        let first_line = statement[0].line;
        let last_line = statement.last().map_or(op.line, |t| t.line);
        out.facts.push(fact(
            op_key.clone(),
            op.kind,
            &op.name,
            first_line,
            last_line,
        ));
        out.edges
            .push(edge(&entity, "defines", op_key.clone(), op.line));
        if op.handled && matches!(header.kind, "managed" | "unmanaged") {
            match &class {
                Some(class) => out.edges.push(edge(
                    &op_key,
                    "handled-by",
                    key(system, "CLAS", &format!("{class}#{alias}~{}", op.name)),
                    op.line,
                )),
                None => needs_class = true,
            }
        }
    }
    if unmanaged_standard {
        out.gaps.push(gap(
            define_line,
            "create, update and delete of an unmanaged entity are not followed",
        ));
    }
    if needs_class {
        out.gaps.push(gap(
            define_line,
            "no implementation class for this entity; add one with implementation in class",
        ));
    }
    Ok(close)
}

/// Index of the `{` that opens the entity body, skipping bracketed parts of the header.
fn body_start(tokens: &[Token], mut at: usize) -> Option<usize> {
    loop {
        let token = tokens.get(at)?;
        if token.punct("{") {
            return Some(at);
        }
        if token.punct("(") || token.punct("[") {
            at = group_end(tokens, at)?;
        } else {
            at += 1;
        }
    }
}

/// Index just after the statement that starts at `at`: through `;`, or through a `{ }` block.
fn statement_end(tokens: &[Token], mut at: usize, end: usize) -> Option<usize> {
    while at < end {
        let token = &tokens[at];
        if token.punct(";") {
            return Some(at + 1);
        }
        if token.punct("(") || token.punct("[") {
            at = group_end(tokens, at)?;
        } else if token.punct("{") {
            return group_end(tokens, at);
        } else {
            at += 1;
        }
    }
    Some(end)
}

struct Operation {
    kind: &'static str,
    name: String,
    line: u32,
    handled: bool,
}

/// The operation a statement declares, if it declares one that a class can handle.
fn operation(statement: &[Token]) -> Option<Operation> {
    let mut at = 0;
    let (mut draft, mut determine, mut action) = (false, false, false);
    while let Some(token) = statement.get(at) {
        if token.word("draft") {
            draft = true;
        } else if token.word("determine") {
            determine = true;
        } else if token.word("action") {
            action = true;
        } else if !["internal", "static", "default", "factory", "repeatable"]
            .iter()
            .any(|word| token.word(word))
        {
            break;
        }
        at += 1;
    }
    let kind = if action {
        "action"
    } else if statement.get(at).is_some_and(|t| t.word("determination")) {
        at += 1;
        "determination"
    } else if statement.get(at).is_some_and(|t| t.word("validation")) {
        at += 1;
        "validation"
    } else if statement.get(at).is_some_and(|t| t.word("function")) {
        at += 1;
        "function"
    } else {
        return None;
    };
    if statement.get(at).is_some_and(|t| t.punct("(")) {
        at = group_end(statement, at).unwrap_or(statement.len());
    }
    let name = statement.get(at).filter(|t| t.is_word())?;
    let handled = match kind {
        "action" if determine => false,
        "action" if draft => statement.iter().any(|t| t.word("additional")),
        _ => true,
    };
    Some(Operation {
        kind,
        name: name.text.clone(),
        line: name.line,
        handled,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const R_BDEF: &str =
        include_str!("../../../fixtures/shipping/erp/#acme#r_shipment.bdef.asbdef");
    const C_BDEF: &str =
        include_str!("../../../fixtures/shipping/erp/#acme#c_shipment.bdef.asbdef");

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

    fn fact_of<'a>(analysis: &'a Analysis, key: &str) -> &'a crate::graph::Fact {
        analysis.facts.iter().find(|fact| fact.key == key).unwrap()
    }

    #[test]
    fn a_managed_entity_defines_handles_and_writes() {
        let analysis = analyze("ERP", R_BDEF).unwrap();
        let entity = "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT";
        let accept = fact_of(
            &analysis,
            "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT~ACCEPTSHIPMENT",
        );
        assert_eq!((accept.kind.as_str(), accept.start_line), ("action", 16));
        assert_eq!(
            fact_of(
                &analysis,
                "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT~RECALCFREIGHT"
            )
            .kind,
            "action"
        );
        assert_eq!(
            fact_of(
                &analysis,
                "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT~SETSHIPMENTNUMBER"
            )
            .kind,
            "determination"
        );
        assert_eq!(
            fact_of(
                &analysis,
                "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT~VALIDATECARRIER"
            )
            .kind,
            "validation"
        );
        let found = edges(&analysis);
        assert!(found.contains(&(
            "sap:ERP/DATA//ACME/R_SHIPMENT".into(),
            "behavior".into(),
            entity.into(),
            4
        )));
        assert!(found.contains(&(
            entity.into(),
            "uses".into(),
            "sap:ERP/CLAS//ACME/BP_SHIPMENT".into(),
            5
        )));
        assert!(found.contains(&(
            entity.into(),
            "writes".into(),
            "sap:ERP/DATA/ZSHIPMENT".into(),
            6
        )));
        assert!(found.contains(&(
            entity.into(),
            "defines".into(),
            format!("{entity}~RECALCFREIGHT"),
            17
        )));
        assert!(found.contains(&(
            format!("{entity}~ACCEPTSHIPMENT"),
            "handled-by".into(),
            "sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~ACCEPTSHIPMENT".into(),
            16
        )));
        assert!(analysis.gaps.is_empty());
    }

    #[test]
    fn a_projection_has_behavior_uses_and_no_handlers() {
        let analysis = analyze("ERP", C_BDEF).unwrap();
        let fact = fact_of(
            &analysis,
            "sap:ERP/BDEF//ACME/C_SHIPMENT#SHIPMENT~ACCEPTSHIPMENT",
        );
        assert_eq!(
            (fact.kind.as_str(), fact.start_line, fact.end_line),
            ("behavior-use", 10, 10)
        );
        assert_eq!(
            fact_of(&analysis, "sap:ERP/BDEF//ACME/C_SHIPMENT#SHIPMENT").start_line,
            4
        );
        assert!(edges(&analysis).iter().all(|edge| edge.1 != "handled-by"));
        assert!(analysis.gaps.is_empty());
    }

    #[test]
    fn draft_and_determine_actions_are_not_handled_unless_additional() {
        let text = "managed;\ndefine behavior for /acme/r_x alias X\nimplementation in class /acme/bp_x unique\n{\n\
                    draft action Edit;\ndraft action Activate with additional implementation;\n\
                    determine action Validate { validation v on save; }\n}\n";
        let analysis = analyze("ERP", text).unwrap();
        let handled: Vec<String> = edges(&analysis)
            .into_iter()
            .filter(|e| e.1 == "handled-by")
            .map(|e| e.2)
            .collect();
        assert_eq!(handled, ["sap:ERP/CLAS//ACME/BP_X#X~ACTIVATE".to_string()]);
    }

    #[test]
    fn an_entity_without_a_class_is_a_gap_and_unmanaged_standard_operations_are_one() {
        let text = "unmanaged;\ndefine behavior for /acme/r_y alias Y\n{\n  create;\n  update;\n  action doIt;\n}\n";
        let analysis = analyze("ERP", text).unwrap();
        let reasons: Vec<(u32, &str)> = analysis
            .gaps
            .iter()
            .map(|gap| (gap.start_line, gap.reason.as_str()))
            .collect();
        assert_eq!(reasons.len(), 2);
        assert_eq!(reasons[0].0, 2);
        assert_eq!(reasons[1].0, 2);
    }

    #[test]
    fn several_entities_share_the_root_and_each_has_its_own_class_need() {
        let text = "managed;\ndefine behavior for /acme/r_one alias One\nimplementation in class /acme/bp_one unique\n{\n  action go;\n}\n\
                    define behavior for /acme/r_two alias Two\n{\n  action run;\n}\n";
        let analysis = analyze("ERP", text).unwrap();
        assert!(analysis
            .facts
            .iter()
            .any(|f| f.key == "sap:ERP/BDEF//ACME/R_ONE" && f.kind == "behavior"));
        assert_eq!(
            fact_of(&analysis, "sap:ERP/BDEF//ACME/R_ONE#ONE").kind,
            "entity-behavior"
        );
        assert_eq!(
            fact_of(&analysis, "sap:ERP/BDEF//ACME/R_ONE#TWO").start_line,
            7
        );
        let found = edges(&analysis);
        assert!(found.contains(&(
            "sap:ERP/DATA//ACME/R_TWO".into(),
            "behavior".into(),
            "sap:ERP/BDEF//ACME/R_ONE#TWO".into(),
            7
        )));
        assert!(found.contains(&(
            "sap:ERP/BDEF//ACME/R_ONE#ONE~GO".into(),
            "handled-by".into(),
            "sap:ERP/CLAS//ACME/BP_ONE#ONE~GO".into(),
            5
        )));
        let gaps: Vec<(u32, &str)> = analysis
            .gaps
            .iter()
            .map(|g| (g.start_line, g.reason.as_str()))
            .collect();
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].0, 7);
    }

    #[test]
    fn a_header_class_serves_every_entity_that_names_none() {
        let text = "managed implementation in class /acme/bp_z unique;\ndefine behavior for /acme/r_z alias Z\n{\n  action go;\n}\n";
        let analysis = analyze("ERP", text).unwrap();
        assert!(analysis
            .edges
            .iter()
            .any(|edge| edge.kind == "handled-by"
                && edge.target_key == "sap:ERP/CLAS//ACME/BP_Z#Z~GO"));
        assert!(analysis.gaps.is_empty());
    }

    #[test]
    fn an_unclosed_body_is_an_error_with_its_line() {
        let error = analyze(
            "ERP",
            "managed;\ndefine behavior for /acme/r_q alias Q\n{\n  action go;\n",
        )
        .unwrap_err();
        assert_eq!(error, "line 3: body is not closed");
    }

    #[test]
    fn an_extension_is_a_gap_and_not_an_error() {
        for text in [
            "extension using interface zi implementation in class zbp unique;\nextend behavior for T { action a; }",
            "extension for projection;\nextend behavior for T { use action a; }",
        ] {
            let analysis = analyze("ERP", text).unwrap();
            assert!(analysis.facts.is_empty());
            assert_eq!(analysis.gaps.len(), 1);
        }
    }

    #[test]
    fn other_definitions_before_the_first_behavior_are_skipped() {
        let text = "managed implementation in class zbp unique;\ndefine own authorization context { 'X'; }\ndefine behavior for zr alias T\npersistent table zt\n{\n  static default factory action make [1];\n  create ( precheck );\n}";
        let analysis = analyze("ERP", text).unwrap();
        fact_of(&analysis, "sap:ERP/BDEF/ZR#T~MAKE");
        assert!(edges(&analysis)
            .iter()
            .any(|e| e.1 == "handled-by" && e.2 == "sap:ERP/CLAS/ZBP#T~MAKE"));
    }

    #[test]
    fn unmanaged_standard_operations_with_options_are_a_gap() {
        let text = "unmanaged implementation in class zbp unique;\ndefine behavior for zr alias T\n{\n  create ( features : global );\n}";
        assert_eq!(analyze("ERP", text).unwrap().gaps.len(), 1);
    }
}
