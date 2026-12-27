//! Follows the fictional shop feature from a form to its API client, against `fixtures/shop`.

mod support;

use std::collections::BTreeSet;
use std::fs;

use rusqlite::Connection;
use support::Fixture;
use synapse::analyzers;
use synapse::index::{reconcile, Mode};

const FORM: &str = "web/src/checkout/CheckoutForm.tsx";
const FORM_SOURCE: &str = "ts:web/src/checkout/CheckoutForm#CheckoutForm";
const SUBMIT: &str = "ts:orders/submitOrder#submitOrder";
const UNRELATED: &str = "ts:legacy/submitOrder#submitOrder";

fn calls(target: &str, line: u32) -> BTreeSet<(String, String, String)> {
    BTreeSet::from([(
        "calls".to_string(),
        target.to_string(),
        format!("{FORM}:{line}"),
    )])
}

#[test]
fn form_reaches_the_client_through_a_renamed_import() {
    let fixture = Fixture::open("shop", "expected");
    fixture.assert_expected();
}

#[test]
fn removing_the_import_turns_the_call_into_a_gap() {
    let fixture = Fixture::open("shop", "removed-import");
    fixture.edit(
        FORM,
        r#"import { submitOrder as send } from "@orders";"#,
        "",
    );
    assert!(fixture.edges(FORM_SOURCE).is_empty());
    assert_eq!(
        fixture.gaps(FORM),
        [(9, "call of `send` is bound nowhere".to_string())]
    );
    assert!(!fixture.impact(SUBMIT).contains(FORM_SOURCE));
}

#[test]
fn deleting_the_module_leaves_the_edge_unresolved_and_does_not_reach_the_unrelated_name() {
    let fixture = Fixture::open("shop", "deleted-module");
    fs::remove_file(fixture.root.join("orders/submitOrder.ts")).unwrap();
    fixture.index();
    assert_eq!(
        fixture.edges(FORM_SOURCE),
        BTreeSet::from([(
            "calls".to_string(),
            "?ts:orders#submitOrder".to_string(),
            format!("{FORM}:9"),
        )])
    );
    assert!(fixture.impact(UNRELATED).is_empty());
}

#[test]
fn syntax_error_keeps_the_old_path_as_stale_and_recovers() {
    let fixture = Fixture::open("shop", "syntax");
    let original = fs::read_to_string(fixture.root.join(FORM)).unwrap();
    let broken = original.replace(
        r#"await send({ id: "cart", total });"#,
        r#"await send({ id: "cart", total ;"#,
    );
    assert_ne!(broken, original);
    fixture.write(FORM, &broken);
    fixture.index();

    // A rejected analysis is a file error, not a failed pass: the checkout stays ready.
    let status = fixture
        .registry
        .index_status(&fixture.checkout.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        (status.state.as_str(), status.failed, status.stale),
        ("ready", 1, 1)
    );
    assert_eq!(status.errors[0].path, FORM);
    assert!(
        status.errors[0].error.contains("syntax error at line 9"),
        "{:?}",
        status.errors
    );
    assert_eq!(fixture.edges(FORM_SOURCE), calls(SUBMIT, 9));

    fixture.write(FORM, &original);
    fixture.index();
    let status = fixture
        .registry
        .index_status(&fixture.checkout.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        (status.state.as_str(), status.failed, status.stale),
        ("ready", 0, 0)
    );
    assert_eq!(fixture.edges(FORM_SOURCE), calls(SUBMIT, 9));
}

#[test]
fn changing_the_tsconfig_alias_moves_the_edge() {
    let fixture = Fixture::open("shop", "alias");
    fixture.edit(
        "tsconfig.json",
        r#""@orders": ["orders/index.ts"]"#,
        r#""@orders": ["legacy/submitOrder.ts"]"#,
    );
    assert_eq!(fixture.edges(FORM_SOURCE), calls(UNRELATED, 9),);
    assert!(fixture.impact(UNRELATED).contains(FORM_SOURCE));
    assert!(!fixture.impact(SUBMIT).contains(FORM_SOURCE));
}

#[test]
fn a_package_of_the_checkout_is_followed_once_its_source_file_exists() {
    let fixture = Fixture::open("shop", "package");
    fixture.write(
        "packages/price/package.json",
        r#"{ "name": "@shop/price", "version": "1.0.0", "exports": "./src/index.ts" }"#,
    );
    fixture.write(
        "web/src/total.ts",
        "import { total } from \"@shop/price\";\nexport const sum = () => total();\n",
    );
    fixture.index();
    let source = "ts:web/src/total#sum";
    assert!(fixture.edges(source).is_empty());
    assert_eq!(fixture.gaps("web/src/total.ts").len(), 1);

    // The importing file is unchanged, but what it imports is clear now, also through a barrel.
    fixture.write(
        "packages/price/src/index.ts",
        "export * from \"./total\";\n",
    );
    fixture.write(
        "packages/price/src/total.ts",
        "export function total() {\n  return 1;\n}\n",
    );
    fixture.index();
    assert!(fixture.gaps("web/src/total.ts").is_empty());
    assert!(fixture
        .impact("ts:packages/price/src/total#total")
        .contains(source));
}

#[test]
fn comment_only_tsconfig_change_reanalyzes_nothing() {
    let fixture = Fixture::open("shop", "comment");
    let state = fixture.root.parent().unwrap().join("state/synapse.db");
    let db = Connection::open(state).unwrap();
    db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    db.execute_batch(
        "CREATE TRIGGER no_tsx_writes BEFORE UPDATE OF indexed_at, digest ON file \
         WHEN new.path LIKE '%.tsx' BEGIN SELECT RAISE(ABORT, 'unexpected write'); END;",
    )
    .unwrap();
    fixture.edit(
        "tsconfig.json",
        "Settings for the fictional shop fixture.",
        "Settings for the fictional shop, edited.",
    );
    // Full mode compares every stamp and digest, so a changed stamp would write and fail.
    reconcile(
        &fixture.registry,
        &fixture.checkout,
        &analyzers::all(),
        Mode::Full,
    )
    .unwrap();
    let status = fixture
        .registry
        .index_status(&fixture.checkout.id)
        .unwrap()
        .unwrap();
    assert_eq!(status.state, "ready");
}

#[test]
fn deep_nesting_is_analyzed_up_to_a_limit_and_never_overflows_the_stack() {
    let fixture = Fixture::open("shop", "nesting");
    // Tree levels per repetition, as each shape uses the stack differently.
    for (open, close, levels) in [
        ("1 + ", "", 1),
        ("() => ", "", 1),
        ("f(", ")", 2),
        ("class { a = ", "}", 3),
        ("function () { return ", "}", 3),
    ] {
        for (depth, failed) in [(990, 0), (100_000, 1)] {
            let count = depth / levels;
            let source = format!(
                "export const a = {}1{};\n",
                open.repeat(count),
                close.repeat(count)
            );
            fixture.write("web/src/deep.ts", &source);
            fixture.index();
            let status = fixture
                .registry
                .index_status(&fixture.checkout.id)
                .unwrap()
                .unwrap();
            assert_eq!(status.failed, failed, "{open} {:?}", status.errors);
        }
    }
}
