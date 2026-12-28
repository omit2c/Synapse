//! Answers from the library, on the `shop` and `shipping` fixtures and on small files written by
//! the tests. Every expected value is worked out by hand from the sources, never from the program.

// Not every helper in the shared fixture module is used by every test file.
#[allow(dead_code)]
mod support;

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use support::Fixture;
use synapse::analyzers;
use synapse::budget::estimate;
use synapse::index::{reconcile, Mode};
use synapse::knowledge;
use synapse::query::{self, Handles};
use synapse::registry::Registry;

const PRINCIPAL: &str = "principal-a";

fn handles() -> Mutex<Handles> {
    Mutex::new(Handles::new(Duration::from_secs(3600), 10_000))
}

fn enc(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

struct Got {
    status: u16,
    body: String,
    json: Value,
}

/// Asks the library the same question the HTTP route asks. `path` is the fixture root unless
/// the route is `expand`.
fn ask_as(
    registry: &Registry,
    root: &Path,
    handles: &Mutex<Handles>,
    principal: &str,
    route: &str,
    params: &[(&str, &str)],
) -> Got {
    let root = root.to_str().unwrap().to_string();
    let mut uri = format!("/api/{route}?");
    for (name, value) in params {
        uri += &format!("{name}={}&", enc(value));
    }
    if route != "expand" && params.iter().all(|(name, _)| *name != "path") {
        uri += &format!("path={}", enc(&root));
    }
    let uri = uri.parse().unwrap();
    let reply = query::answer(registry, handles, principal, &uri);
    let json = serde_json::from_str(&reply.body).unwrap_or(Value::Null);
    if reply.status == 200 {
        estimate_is_in_range(&reply.body);
    }
    Got {
        status: reply.status,
        body: reply.body,
        json,
    }
}

fn ask(fixture: &Fixture, handles: &Mutex<Handles>, route: &str, params: &[(&str, &str)]) -> Got {
    ask_as(
        &fixture.registry,
        &fixture.root,
        handles,
        PRINCIPAL,
        route,
        params,
    )
}

fn ok(fixture: &Fixture, handles: &Mutex<Handles>, route: &str, params: &[(&str, &str)]) -> Value {
    let got = ask(fixture, handles, route, params);
    assert_eq!(got.status, 200, "{route} {params:?}: {}", got.body);
    got.json
}

fn keys(answer: &Value) -> Vec<String> {
    answer["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["key"].as_str().unwrap().to_string())
        .collect()
}

fn o200k(text: &str) -> u64 {
    tiktoken_rs::o200k_base_singleton()
        .encode_ordinary(text)
        .len() as u64
}

/// Every body the suite produces must estimate at least as high as o200k_base and at most twice.
fn estimate_is_in_range(body: &str) {
    if body.len() < 2 || !body.starts_with('{') {
        return;
    }
    let (ours, theirs) = (estimate(body), o200k(body));
    assert!(
        ours >= theirs,
        "estimate {ours} below o200k {theirs}: {body}"
    );
    assert!(
        ours <= 2 * theirs,
        "estimate {ours} above twice o200k {theirs}: {body}"
    );
}

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn find_ranks_exact_names_then_prefixes_then_files_last() {
    let fixture = Fixture::open("shop", "find-rank");
    let handles = handles();
    let answer = ok(
        &fixture,
        &handles,
        "find",
        &[("q", "submitOrder"), ("budget", "4000")],
    );
    assert_eq!(
        keys(&answer),
        [
            "ts:legacy/submitOrder",
            "ts:legacy/submitOrder#submitOrder",
            "ts:orders/submitOrder",
            "ts:orders/submitOrder#submitOrder",
            "ts:web/src/checkout/CheckoutForm.test#test:submitOrder posts the order",
            "legacy/submitOrder.ts",
            "orders/submitOrder.ts",
        ]
    );
    let items = answer["items"].as_array().unwrap();
    assert_eq!(items[3]["at"], "orders/submitOrder.ts:4-6");
    assert_eq!(items[4]["kind"], "test");
    assert_eq!(items[5]["kind"], "file");
    assert!(answer.get("limited").is_none());
}

#[test]
fn two_letters_match_by_prefix_only() {
    let fixture = Fixture::open("shop", "find-short");
    let handles = handles();
    let answer = ok(&fixture, &handles, "find", &[("q", "Or")]);
    assert_eq!(
        keys(&answer),
        [
            "ts:api/client#Order",
            "ts:web/src/checkout/OrderTotal",
            "ts:web/src/checkout/OrderTotal#OrderTotal",
            "web/src/checkout/OrderTotal.tsx",
        ]
    );
}

#[test]
fn explore_from_the_form_follows_calls_with_a_from_chain() {
    let fixture = Fixture::open("shop", "explore-form");
    let handles = handles();
    let answer = ok(
        &fixture,
        &handles,
        "explore",
        &[("q", "ts:web/src/checkout/CheckoutForm#CheckoutForm")],
    );
    assert_eq!(
        keys(&answer),
        [
            "ts:web/src/checkout/CheckoutForm#CheckoutForm",
            "ts:orders/submitOrder#submitOrder",
            "ts:api/client#Order",
            "ts:api/client#client.submit",
            "ts:api/client#client",
            "ts:api/client#post",
        ]
    );
    let items = answer["items"].as_array().unwrap();
    assert_eq!(items[1]["via"], "calls");
    assert_eq!(items[1]["from"], 0);
    assert_eq!(items[1]["seen"], "web/src/checkout/CheckoutForm.tsx:9");
    assert_eq!(items[3]["via"], "calls");
    assert_eq!(items[3]["from"], 1);
    assert_eq!(items[3]["seen"], "orders/submitOrder.ts:5");
    assert_eq!(items[5]["from"], 3);
    assert_eq!(items[5]["at"], "api/client.ts:6-8");
}

#[test]
fn explore_from_the_app_reaches_the_erp_table_and_handler_and_never_crm() {
    let fixture = Fixture::open("shipping", "explore-app");
    let handles = handles();
    let answer = ok(
        &fixture,
        &handles,
        "explore",
        &[("q", "fiori:app/webapp"), ("budget", "20000")],
    );
    assert_eq!(
        keys(&answer),
        [
            "fiori:app/webapp",
            "fiori:app/webapp#model:",
            "fiori:app/webapp#model:I18N",
            "fiori:app/webapp#MAINSERVICE",
            "sap:ERP/SRVB//ACME/UI_SHIPMENT_O4",
            "sap:ERP/SRVD//ACME/UI_SHIPMENT",
            "sap:ERP/SRVD//ACME/UI_SHIPMENT#SHIPMENT",
            "sap:ERP/SRVD//ACME/UI_SHIPMENT#CARRIER",
            "sap:ERP/DATA//ACME/C_SHIPMENT",
            "sap:ERP/BDEF//ACME/C_SHIPMENT#SHIPMENT",
            "sap:ERP/DATA//ACME/R_SHIPMENT",
            "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT",
            "sap:ERP/DATA/ZSHIPMENT",
            "sap:ERP/CLAS//ACME/BP_SHIPMENT",
            "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT~ACCEPTSHIPMENT",
            "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT~RECALCFREIGHT",
            "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT~SETSHIPMENTNUMBER",
            "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT~VALIDATECARRIER",
            "sap:ERP/BDEF//ACME/R_SHIPMENT",
            "sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~ACCEPTSHIPMENT",
            "sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~RECALCFREIGHT",
            "sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~SETSHIPMENTNUMBER",
            "sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~VALIDATECARRIER",
            "sap:ERP/CLAS/ZCL_SHIPMENT_UTIL#CALCULATE",
            "sap:ERP/CLAS//ACME/BP_SHIPMENT#LHC_SHIPMENT=>FREIGHTOF",
        ]
    );
    assert!(keys(&answer).iter().all(|key| !key.contains("CRM")));
}

#[test]
fn explore_reports_unresolved_links_and_gaps_with_the_items_that_bring_them() {
    let fixture = Fixture::open("shipping", "explore-evidence");
    let handles = handles();
    let answer = ok(
        &fixture,
        &handles,
        "explore",
        &[("q", "fiori:app/webapp"), ("budget", "20000")],
    );
    let unresolved = answer["unresolved"].as_array().unwrap();
    let mut found: Vec<(u64, String, String)> = unresolved
        .iter()
        .map(|row| {
            (
                row["from"].as_u64().unwrap(),
                row["via"].as_str().unwrap().to_string(),
                row["to"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    found.sort();
    assert_eq!(
        found,
        [
            (7, "reads".into(), "sap:ERP/DATA/ZI_CARRIER".into()),
            (10, "associates".into(), "sap:ERP/DATA/ZI_CARRIER".into()),
            (10, "reads".into(), "sap:ERP/DATA/ZCARRIER".into()),
            (19, "calls".into(), "sap:ERP/FUNC/Z_SHIPMENT_NOTIFY".into()),
        ]
    );
    let gaps = answer["gaps"].as_array().unwrap();
    assert_eq!(gaps.len(), 2);
    assert_eq!(gaps[0]["from"], 0);
    assert_eq!(gaps[0]["at"], "app/webapp/manifest.json:19");
    assert_eq!(gaps[0]["reason"], "not an SAP OData service path");
    assert_eq!(gaps[1]["from"], 22);
    assert_eq!(
        gaps[1]["at"],
        "erp/#acme#bp_shipment.clas.locals_imp.abap:46"
    );
    assert_eq!(gaps[1]["reason"], "dynamic class name");
}

#[test]
fn impact_of_the_table_reaches_the_app_through_actions_and_services() {
    let fixture = Fixture::open("shipping", "impact-table");
    let handles = handles();
    let answer = ok(
        &fixture,
        &handles,
        "impact",
        &[
            ("q", "sap:ERP/DATA/ZSHIPMENT"),
            ("budget", "20000"),
            ("depth", "12"),
        ],
    );
    assert_eq!(
        keys(&answer),
        [
            "sap:ERP/DATA/ZSHIPMENT",
            "sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~ACCEPTSHIPMENT",
            "sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~RECALCFREIGHT",
            "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT",
            "sap:ERP/DATA//ACME/R_SHIPMENT",
            "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT~ACCEPTSHIPMENT",
            "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT~RECALCFREIGHT",
            "sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~SETSHIPMENTNUMBER",
            "sap:ERP/DATA//ACME/C_SHIPMENT",
            "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT~SETSHIPMENTNUMBER",
            "sap:ERP/SRVD//ACME/UI_SHIPMENT#SHIPMENT",
            "sap:ERP/SRVD//ACME/UI_SHIPMENT",
            "fiori:app/webapp#MAINSERVICE",
            "sap:ERP/SRVB//ACME/UI_SHIPMENT_O4",
            "fiori:app/webapp#model:",
            "fiori:app/webapp",
        ]
    );
    assert!(keys(&answer).iter().all(|key| !key.contains("CRM")));
}

#[test]
fn a_deep_answer_starts_with_the_ends_of_the_chain() {
    let fixture = Fixture::open("shipping", "ends");
    let handles = handles();
    let ends = |route: &str, key: &str, budget: &str| {
        let asked = [("q", key), ("depth", "12"), ("budget", budget)];
        let answer = ok(&fixture, &handles, route, &asked);
        let ends = answer["ends"].as_array().unwrap().clone();
        (answer, ends)
    };
    let kinds = |ends: &[Value]| -> Vec<String> {
        ends.iter()
            .filter_map(|end| Some(end["kind"].as_str()?.to_string()))
            .collect()
    };

    // The budget is too small for the way there, and the binding is named though an app uses it.
    let (answer, up) = ends("impact", "sap:ERP/DATA/ZSHIPMENT", "500");
    assert_eq!(kinds(&up)[..2], ["app", "service-binding"], "{answer}");
    assert!(answer["omitted"]["items"].as_u64() > Some(0), "{answer}");

    let (answer, down) = ends("explore", "fiori:app/webapp", "20000");
    assert!(kinds(&down).contains(&"table".to_string()), "{answer}");
    let outside: Vec<&Value> = down.iter().filter_map(|end| end.get("outside")).collect();
    let unresolved = answer["unresolved"].as_array().unwrap();
    assert!(!outside.is_empty(), "{answer}");
    assert!(unresolved.iter().all(|row| outside.contains(&&row["to"])));

    // One step has no chain.
    let asked = [("q", "sap:ERP/DATA/ZSHIPMENT")];
    assert!(ok(&fixture, &handles, "impact", &asked)["ends"].is_null());
}

#[test]
fn links_that_move_data_leave_out_code_that_only_calls() {
    let fixture = Fixture::open("shipping", "data-links");
    let handles = handles();
    let impact = |more: &[(&str, &str)]| {
        let mut asked = vec![
            ("q", "sap:ERP/DATA/ZSHIPMENT"),
            ("depth", "12"),
            ("budget", "20000"),
        ];
        asked.extend(more);
        ok(&fixture, &handles, "impact", &asked)
    };
    let (all, data) = (impact(&[]), impact(&[("links", "data")]));
    let action = "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT~ACCEPTSHIPMENT";
    assert!(keys(&all).iter().any(|key| key == action));
    // The behavior calls code that reads the table, which is no way for data to the app.
    assert!(keys(&data).iter().all(|key| key != action), "{data}");
    assert!(
        keys(&data).iter().any(|key| key == "fiori:app/webapp"),
        "{data}"
    );
    // No text search: a name does not tell what kind of link it would be.
    assert!(data["mentions"].is_null() && data["omitted"]["mentions"].is_null());

    for (route, value) in [("find", "data"), ("impact", "code")] {
        let asked = [("q", "ZSHIPMENT"), ("links", value)];
        assert_eq!(ask(&fixture, &handles, route, &asked).status, 400);
    }
}

#[test]
fn a_route_runs_from_the_user_to_the_used_and_names_its_weakest_link() {
    let fixture = Fixture::open("shipping", "route");
    let handles = handles();
    let route = |from: &str, to: &str, more: &[(&str, &str)]| {
        let mut asked = vec![("q", from), ("to", to), ("budget", "5000")];
        asked.extend(more);
        ok(&fixture, &handles, "route", &asked)
    };
    let (app, table) = ("fiori:app/webapp", "sap:ERP/DATA/ZSHIPMENT");
    let there = route(app, table, &[]);
    let way = keys(&there);
    assert_eq!(
        (way[0].as_str(), way.last().unwrap().as_str()),
        (app, table)
    );
    for (at, item) in there["items"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .skip(1)
    {
        assert_eq!(item["from"], at - 1);
        assert!(item["via"].is_string() && item["seen"].is_string());
    }
    assert!(
        there["hint"].as_str().unwrap().contains("is confirmed."),
        "{there}"
    );
    // Asked the other way round, it is the same route.
    assert_eq!(keys(&route(table, app, &[])), way);

    // The other system has a table of the same name, and no link leads there.
    let none = route(app, "sap:CRM/DATA/ZSHIPMENT", &[]);
    let hint = none["hint"].as_str().unwrap();
    assert!(
        keys(&none).is_empty() && hint.starts_with("No route between"),
        "{none}"
    );

    let action = "sap:ERP/BDEF//ACME/R_SHIPMENT#SHIPMENT~ACCEPTSHIPMENT";
    assert_eq!(keys(&route(action, table, &[])).len(), 3);
    assert!(keys(&route(action, table, &[("links", "data")])).is_empty());
    let nothing = route(app, "nowhere at all", &[]);
    assert!(nothing["hint"]
        .as_str()
        .unwrap()
        .starts_with("`nowhere at all`"));

    for asked in [vec![("q", app)], vec![("q", app), ("to", "")]] {
        assert_eq!(ask(&fixture, &handles, "route", &asked).status, 400);
    }
}

#[test]
fn a_route_prefers_confirmed_links_over_a_shorter_unclear_way() {
    let fixture = Fixture::open("shop", "route-unclear");
    let file = |path: &str, text: &str| write(&fixture.root, path, text);
    file("amb/a.ts", "export function pick() {\n}\n");
    file("amb/b.ts", "export function pick() {\n}\n");
    file(
        "amb/index.ts",
        "export * from \"./a\";\nexport * from \"./b\";\n",
    );
    file(
        "amb/step.ts",
        "import { pick } from \"./a\";\nexport function step() {\n  pick();\n}\n",
    );
    let run = "import { pick } from \"./index\";\nimport { step } from \"./step\";\nexport function run() {\n  pick();\n  step();\n}\n";
    file("amb/use.ts", run);
    fixture.index();
    let handles = handles();
    let asked = [("q", "ts:amb/use#run"), ("to", "ts:amb/a#pick")];
    let sure = ok(&fixture, &handles, "route", &asked);
    assert_eq!(
        keys(&sure),
        ["ts:amb/use#run", "ts:amb/step#step", "ts:amb/a#pick"]
    );

    file("amb/use.ts", &run.replace("  step();\n", ""));
    fixture.index();
    let unclear = ok(&fixture, &handles, "route", &asked);
    assert_eq!(keys(&unclear), ["ts:amb/use#run", "ts:amb/a#pick"]);
    let hint = unclear["hint"].as_str().unwrap();
    assert!(
        hint.contains("possibly uses") && hint.contains("run to pick"),
        "{hint}"
    );
}

#[test]
fn impact_of_a_class_goes_through_its_members() {
    let fixture = Fixture::open("shipping", "impact-class");
    let handles = handles();
    let answer = ok(
        &fixture,
        &handles,
        "impact",
        &[
            ("q", "sap:ERP/CLAS//ACME/BP_SHIPMENT"),
            ("budget", "20000"),
            ("depth", "12"),
        ],
    );
    let items = answer["items"].as_array().unwrap();
    let position = |key: &str| {
        items
            .iter()
            .position(|item| item["key"] == key)
            .unwrap_or_else(|| {
                panic!(
                    "{key} is not listed in {:?}",
                    items
                        .iter()
                        .map(|item| item["key"].clone())
                        .collect::<Vec<_>>()
                )
            })
    };
    let freight = position("sap:ERP/CLAS//ACME/BP_SHIPMENT#LHC_SHIPMENT=>FREIGHTOF");
    let accept = position("sap:ERP/CLAS//ACME/BP_SHIPMENT#SHIPMENT~ACCEPTSHIPMENT");
    assert!(
        items[freight].get("from").is_none(),
        "a member starts a chain"
    );
    assert_eq!(items[accept]["from"], freight);
    assert_eq!(items[accept]["via"], "calls");
    position("fiori:app/webapp");
}

#[test]
fn a_member_is_listed_only_when_the_walk_reaches_through_it() {
    let fixture = Fixture::open("shop", "impact-members");
    let handles = handles();
    let answer = ok(
        &fixture,
        &handles,
        "impact",
        &[
            ("q", "ts:api/client#client"),
            ("depth", "12"),
            ("budget", "20000"),
        ],
    );
    assert_eq!(
        keys(&answer),
        [
            "ts:api/client#client",
            "ts:orders#client",
            "ts:orders/submitOrder#submitOrder",
            "ts:web/src/checkout/OrderTotal#OrderTotal",
            "ts:web/src/checkout/CheckoutForm.test#test:submitOrder posts the order",
            "ts:web/src/checkout/CheckoutForm#CheckoutForm",
            "ts:web/src/checkout/Gaps#handlers.pay",
        ]
    );
}

/// The `files` or `mentions` of an answer as (path, lines).
fn places(answer: &Value, name: &str) -> Vec<(String, Vec<u64>)> {
    let rows = answer[name].as_array().cloned().unwrap_or_default();
    rows.iter()
        .map(|row| {
            let lines = row["lines"].as_array().unwrap();
            (
                row["path"].as_str().unwrap().to_string(),
                lines.iter().map(|line| line.as_u64().unwrap()).collect(),
            )
        })
        .collect()
}

#[test]
fn impact_lists_every_file_that_uses_a_fact_and_where_only_its_name_stands() {
    let fixture = Fixture::open("shop", "impact-files");
    let _ = fs::remove_file(fixture.root.join("expected.json"));
    // Uses the client under the name that `orders` exports it as.
    write(
        &fixture.root,
        "web/src/pay.ts",
        "import { client } from \"@orders\";\n\nexport function pay(id: string) {\n  client.cancel(id);\n}\n",
    );
    fixture.index();
    let handles = handles();
    let asked = [("q", "ts:api/client#client")];
    let answer = ok(&fixture, &handles, "impact", &asked);
    let place = |path: &str, lines: &[u64]| (path.to_string(), lines.to_vec());
    let files = [
        place("orders/index.ts", &[2]),
        place("orders/submitOrder.ts", &[5]),
        place("web/src/checkout/OrderTotal.tsx", &[4]),
        place("web/src/pay.ts", &[4]),
    ];
    assert_eq!(places(&answer, "files"), files);
    // `import("@api/client")` in Receipt.tsx names the module, not the constant.
    assert!(answer.get("mentions").is_none(), "{answer}");
    let hint = answer["hint"].as_str().unwrap();
    assert!(hint.contains("No other file"), "{hint}");
    assert!(hint.contains("set depth to 2"), "{hint}");
    assert!(answer.get("limited").is_none());

    // A file that no analyzer reads, and one too large to be searched.
    write(&fixture.root, "docs/notes.txt", "one\nask the client\n");
    write(&fixture.root, "docs/large.txt", &"client\n".repeat(400_000));
    fixture.index();
    let answer = ok(&fixture, &handles, "impact", &asked);
    assert_eq!(places(&answer, "files"), files);
    assert_eq!(places(&answer, "mentions"), [place("docs/notes.txt", &[2])]);
    let hint = answer["hint"].as_str().unwrap();
    assert!(hint.contains("Only docs/large.txt could not"), "{hint}");

    // The files come before the details, and what a small budget cuts is counted.
    let small = ok(&fixture, &handles, "impact", &[asked[0], ("budget", "330")]);
    let shown = places(&small, "files").len();
    assert!((1..=4).contains(&shown), "{small}");
    assert_eq!(small["omitted"]["files"], 4 - shown);
    assert_eq!(small["items"].as_array().unwrap().len(), 1);

    // A deeper question gets the same list first.
    let deep = ok(&fixture, &handles, "impact", &[asked[0], ("depth", "2")]);
    assert_eq!(places(&deep, "files"), files);
}

#[test]
fn a_file_that_uses_another_fact_of_the_same_name_is_no_mention() {
    let fixture = Fixture::open("shipping", "impact-other-system");
    let _ = fs::remove_file(fixture.root.join("expected.json"));
    fixture.index();
    let handles = handles();
    let answer = ok(
        &fixture,
        &handles,
        "impact",
        &[("q", "sap:ERP/DATA/ZSHIPMENT")],
    );
    let files = places(&answer, "files");
    let paths: Vec<&str> = files.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "erp/#acme#bp_shipment.clas.locals_imp.abap",
            "erp/#acme#r_shipment.bdef.asbdef",
            "erp/#acme#r_shipment.ddls.asddls",
        ]
    );
    // The CRM view reads the CRM table of that name.
    assert!(answer.get("mentions").is_none(), "{answer}");
}

#[test]
fn a_cycle_ends_the_walk() {
    let fixture = Fixture::open("shop", "cycle");
    write(
        &fixture.root,
        "cycle/loop.ts",
        "export function ping() {\n  pong();\n}\nexport function pong() {\n  ping();\n}\n",
    );
    fixture.index();
    let handles = handles();
    let answer = ok(
        &fixture,
        &handles,
        "explore",
        &[("q", "ts:cycle/loop#ping")],
    );
    assert_eq!(keys(&answer), ["ts:cycle/loop#ping", "ts:cycle/loop#pong"]);
    assert!(answer.get("limited").is_none());
}

#[test]
fn the_depth_cap_stops_the_walk_and_sets_limited() {
    let fixture = Fixture::open("shop", "depth-cap");
    let mut text = String::new();
    for index in 0..14 {
        text += &format!("export function f{index}() {{\n  f{}();\n}}\n", index + 1);
    }
    text += "export function f14() {\n}\n";
    write(&fixture.root, "chain/chain.ts", &text);
    fixture.index();
    let handles = handles();
    let deep = ok(&fixture, &handles, "explore", &[("q", "ts:chain/chain#f0")]);
    assert_eq!(keys(&deep).len(), 13);
    assert_eq!(keys(&deep)[12], "ts:chain/chain#f12");
    assert_eq!(deep["limited"], true);
    let shallow = ok(
        &fixture,
        &handles,
        "explore",
        &[("q", "ts:chain/chain#f0"), ("depth", "3")],
    );
    assert_eq!(keys(&shallow).len(), 4);
    assert_eq!(shallow["limited"], true);
}

#[test]
fn the_fan_out_and_node_caps_set_limited() {
    let fixture = Fixture::open("shop", "caps");
    let mut fan = String::from("export function fan() {\n");
    let mut leaves = String::new();
    for index in 0..60 {
        fan += &format!("  g{index}();\n");
        leaves += &format!("export function g{index}() {{\n}}\n");
    }
    fan += "}\n";
    write(&fixture.root, "caps/fan.ts", &(fan + &leaves));
    // A tree of 10 middles with 50 leaves each: the 500 node cap stops it.
    let mut tree = String::from("export function root() {\n");
    let mut body = String::new();
    for middle in 0..10 {
        tree += &format!("  m{middle}();\n");
        body += &format!("export function m{middle}() {{\n");
        for leaf in 0..50 {
            body += &format!("  t{middle}_{leaf}();\n");
        }
        body += "}\n";
        for leaf in 0..50 {
            body += &format!("export function t{middle}_{leaf}() {{\n}}\n");
        }
    }
    tree += "}\n";
    write(&fixture.root, "caps/tree.ts", &(tree + &body));
    fixture.index();
    let handles = handles();

    let fanned = ok(
        &fixture,
        &handles,
        "explore",
        &[("q", "ts:caps/fan#fan"), ("budget", "20000")],
    );
    assert_eq!(keys(&fanned).len(), 51);
    assert_eq!(fanned["limited"], true);

    let capped = ok(
        &fixture,
        &handles,
        "explore",
        &[("q", "ts:caps/tree#root"), ("budget", "20000")],
    );
    let items = capped["items"].as_array().unwrap().len() as u64;
    let omitted = capped["omitted"]["items"].as_u64().unwrap();
    assert_eq!(items + omitted, 500);
    assert_eq!(capped["limited"], true);
}

#[test]
fn an_edge_with_several_targets_gives_one_ambiguous_item_each() {
    let fixture = Fixture::open("shop", "ambiguous-edge");
    write(&fixture.root, "amb/a.ts", "export function pick() {\n}\n");
    write(&fixture.root, "amb/b.ts", "export function pick() {\n}\n");
    write(
        &fixture.root,
        "amb/index.ts",
        "export * from \"./a\";\nexport * from \"./b\";\n",
    );
    write(
        &fixture.root,
        "amb/use.ts",
        "import { pick } from \"./index\";\nexport function run() {\n  pick();\n}\n",
    );
    fixture.index();
    let handles = handles();
    let answer = ok(&fixture, &handles, "explore", &[("q", "ts:amb/use#run")]);
    let items = answer["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[1]["key"], "ts:amb/a#pick");
    assert_eq!(items[2]["key"], "ts:amb/b#pick");
    for item in &items[1..] {
        assert_eq!(item["ambiguous"], true);
        assert_eq!(item["via"], "calls");
        assert_eq!(item["from"], 0);
    }
}

#[test]
fn a_name_that_names_several_facts_walks_nothing() {
    let fixture = Fixture::open("shop", "ambiguous-name");
    let handles = handles();
    let answer = ok(&fixture, &handles, "explore", &[("q", "submitOrder")]);
    let items = answer["items"].as_array().unwrap();
    // The modules of the same name are left out: the functions in them are what is meant.
    assert_eq!(
        keys(&answer),
        [
            "ts:legacy/submitOrder#submitOrder",
            "ts:orders/submitOrder#submitOrder"
        ]
    );
    for item in items {
        assert_eq!(item["ambiguous"], true);
        assert!(item.get("from").is_none());
    }

    // Each handle names its own fact, also where facts share a range.
    let found = ok(
        &fixture,
        &handles,
        "find",
        &[("q", "submitOrder"), ("budget", "4000")],
    );
    let found = found["items"].as_array().unwrap();
    let issued: HashSet<&str> = found
        .iter()
        .map(|item| item["handle"].as_str().unwrap())
        .collect();
    assert_eq!(issued.len(), found.len());
    for item in found {
        let handle = item["handle"].as_str().unwrap();
        let answer = ok(&fixture, &handles, "impact", &[("q", handle)]);
        assert_eq!(answer["items"][0]["key"], item["key"]);
        assert!(answer["items"][0].get("ambiguous").is_none());
    }
}

#[test]
fn the_path_asked_from_chooses_between_facts_of_one_name() {
    let fixture = Fixture::open("shop", "path-chooses");
    let handles = handles();
    let from = |place: &str| fixture.root.join(place).to_str().unwrap().to_string();
    let hint = |answer: &Value| answer["hint"].as_str().unwrap_or_default().to_string();

    // A folder and a file both choose. The walk still leaves the folder: the callers are in `web`.
    for place in ["orders", "orders/submitOrder.ts"] {
        let asked = [("q", "submitOrder"), ("path", &from(place))];
        let answer = ok(&fixture, &handles, "impact", &asked);
        assert_eq!(keys(&answer)[0], "ts:orders/submitOrder#submitOrder");
        assert!(answer["items"][0].get("ambiguous").is_none());
        assert!(keys(&answer).contains(&"ts:web/src/checkout/CheckoutForm#CheckoutForm".into()));
        assert!(hint(&answer).contains("outside it: 1"), "{answer}");
        let found = ok(&fixture, &handles, "find", &asked);
        assert_eq!(keys(&found)[0], "ts:orders/submitOrder", "{found}");
    }

    // A path that holds none of them chooses nothing, and the answer says how to go on.
    let answer = ok(
        &fixture,
        &handles,
        "impact",
        &[("q", "submitOrder"), ("path", &from("web"))],
    );
    assert_eq!(keys(&answer).len(), 2);
    assert!(hint(&answer).contains("Ask again with the key"), "{answer}");

    // A name found once needs no path and no hint.
    let answer = ok(
        &fixture,
        &handles,
        "explore",
        &[("q", "loadReceipt"), ("path", &from("api"))],
    );
    assert_eq!(keys(&answer), ["ts:web/src/checkout/Receipt#loadReceipt"]);
    assert_eq!(hint(&answer), "");
}

#[test]
fn a_subject_is_found_the_way_people_write_it() {
    let shop = Fixture::open("shop", "written-shop");
    let shipping = Fixture::open("shipping", "written-shipping");
    let handles = handles();
    for (fixture, text, key) in [
        (
            &shop,
            "CheckoutForm#CheckoutForm",
            "ts:web/src/checkout/CheckoutForm#CheckoutForm",
        ),
        (
            &shop,
            "orders/submitOrder.ts::submitOrder",
            "ts:orders/submitOrder#submitOrder",
        ),
        (&shop, "orders/submitOrder.ts", "ts:orders/submitOrder"),
        (
            &shipping,
            "zcl_shipment_util=>calculate",
            "sap:ERP/CLAS/ZCL_SHIPMENT_UTIL#CALCULATE",
        ),
        (
            &shipping,
            "lhc_shipment=>freightof",
            "sap:ERP/CLAS//ACME/BP_SHIPMENT#LHC_SHIPMENT=>FREIGHTOF",
        ),
    ] {
        let answer = ok(fixture, &handles, "impact", &[("q", text)]);
        assert_eq!(keys(&answer)[0], key, "{text}");
        assert!(answer["items"][0].get("ambiguous").is_none(), "{text}");
    }

    // An end that starts inside a word is no match, and nothing found is said, not implied.
    for text in ["Order.ts#submitOrder", "nosuchthing"] {
        for route in ["explore", "impact"] {
            let answer = ok(&shop, &handles, route, &[("q", text)]);
            assert!(keys(&answer).is_empty(), "{answer}");
            assert!(answer["hint"].as_str().unwrap().contains("No fact has"));
        }
    }
    for route in ["find", "context"] {
        let answer = ok(&shop, &handles, route, &[("q", "nosuchthing")]);
        assert!(answer["hint"].is_string(), "{answer}");
    }
}

#[test]
fn a_file_stands_for_what_it_defines() {
    let fixture = Fixture::open("shipping", "file-subject");
    fixture.write("notes.md", "nothing here is read");
    fixture.index();
    let handles = handles();
    // The key of an ABAP object does not have the path in it.
    let view = "erp/#acme#r_shipment.ddls.asddls";
    let answer = ok(&fixture, &handles, "impact", &[("q", view)]);
    assert_eq!(keys(&answer)[0], "sap:ERP/DATA//ACME/R_SHIPMENT");
    assert!(answer["items"][0].get("ambiguous").is_none(), "{answer}");
    assert!(!answer["files"].as_array().unwrap().is_empty(), "{answer}");

    // A file without facts claims no list of uses and no missing route.
    for (route, more) in [
        ("impact", None),
        ("explore", None),
        ("route", Some(("to", view))),
    ] {
        let mut asked = vec![("q", "notes.md")];
        asked.extend(more);
        let answer = ok(&fixture, &handles, route, &asked);
        assert_eq!(keys(&answer), ["notes.md"], "{answer}");
        assert!(answer.get("files").is_none(), "{answer}");
        let hint = answer["hint"].as_str().unwrap();
        assert!(hint.contains("found nothing in this file"), "{answer}");
        assert!(!hint.contains("every direct use"), "{answer}");
    }
}

#[test]
fn a_data_object_wins_over_its_behavior_of_the_same_name() {
    let fixture = Fixture::open("shipping", "data-over-behavior");
    let handles = handles();
    let from = |place: &str| fixture.root.join(place).to_str().unwrap().to_string();
    let asked = |place: &str| {
        let params = [("q", "/acme/r_shipment"), ("path", &from(place))];
        ok(&fixture, &handles, "impact", &params)
    };

    let answer = asked("erp");
    assert_eq!(keys(&answer)[0], "sap:ERP/DATA//ACME/R_SHIPMENT");
    assert!(answer["items"][0].get("ambiguous").is_none(), "{answer}");
    let hint = answer["hint"].as_str().unwrap();
    assert!(hint.contains("also use this name: 1"), "{answer}");

    // The path still chooses the behavior, and nothing chooses between two systems.
    let answer = asked("erp/#acme#r_shipment.bdef.asbdef");
    assert_eq!(keys(&answer)[0], "sap:ERP/BDEF//ACME/R_SHIPMENT");
    let answer = asked(".");
    assert_eq!(keys(&answer).len(), 2, "{answer}");
    assert_eq!(answer["items"][0]["ambiguous"], true);
}

#[test]
fn a_name_that_names_one_fact_is_the_subject() {
    let fixture = Fixture::open("shop", "name-subject");
    let handles = handles();
    let answer = ok(&fixture, &handles, "explore", &[("q", "loadReceipt")]);
    let items = answer["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["key"], "ts:web/src/checkout/Receipt#loadReceipt");
    assert!(items[0].get("ambiguous").is_none());
}

#[test]
fn notes_follow_their_item_and_turn_stale_after_an_edit() {
    let fixture = Fixture::open("shop", "notes");
    let handles = handles();
    let save = knowledge::Save::parse(
        json!({"path": fixture.root, "kind": "note", "body": "retries are not handled here",
               "about": ["ts:api/client#post"], "by": "review"})
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    let reply = knowledge::save(
        &fixture.registry,
        &handles,
        PRINCIPAL,
        &fixture.checkout,
        &save,
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    let params = [("q", "ts:web/src/checkout/CheckoutForm#CheckoutForm")];
    let before = ok(&fixture, &handles, "explore", &params);
    assert_eq!(keys(&before)[5], "ts:api/client#post");
    let notes = before["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["from"], 5);
    assert_eq!(notes[0]["body"], "retries are not handled here");
    assert_eq!(notes[0]["origin"], "review");
    assert!(notes[0].get("stale").is_none());

    fixture.edit(
        "api/client.ts",
        "export interface Order {",
        "// reviewed\nexport interface Order {",
    );
    let after = ok(&fixture, &handles, "explore", &params);
    assert_eq!(after["notes"][0]["stale"], true);
}

#[test]
fn budgets_fit_by_estimate_and_by_o200k_and_keep_every_parent() {
    let fixture = Fixture::open("shipping", "budgets");
    let handles = handles();
    let mut listed_plus_omitted = None;
    for budget in ["150", "500", "1500", "4000", "777"] {
        let got = ask(
            &fixture,
            &handles,
            "explore",
            &[("q", "fiori:app/webapp"), ("budget", budget)],
        );
        assert_eq!(got.status, 200, "budget {budget}: {}", got.body);
        let tokens = got.json["cost"]["tokens"].as_u64().unwrap();
        assert_eq!(
            estimate(&got.body),
            tokens,
            "cost is the estimate of the body"
        );
        assert!(tokens <= budget.parse::<u64>().unwrap());
        assert!(o200k(&got.body) <= budget.parse::<u64>().unwrap());
        let items = got.json["items"].as_array().unwrap();
        for (index, item) in items.iter().enumerate() {
            if let Some(from) = item.get("from") {
                assert!(
                    (from.as_u64().unwrap() as usize) < index,
                    "parent comes first"
                );
            }
        }
        for row in got.json["gaps"].as_array().into_iter().flatten() {
            assert!((row["from"].as_u64().unwrap() as usize) < items.len());
        }
        let total = items.len() as u64 + got.json["omitted"]["items"].as_u64().unwrap();
        assert_eq!(*listed_plus_omitted.get_or_insert(total), total);
    }
    assert_eq!(listed_plus_omitted, Some(25));
}

#[test]
fn a_budget_of_five_is_a_typed_error() {
    let fixture = Fixture::open("shipping", "budget-five");
    let handles = handles();
    let got = ask(
        &fixture,
        &handles,
        "explore",
        &[("q", "fiori:app/webapp"), ("budget", "5")],
    );
    assert_eq!(got.status, 422);
    assert_eq!(got.json["error"], "budget too small");
    assert!(got.json["needed"].as_u64().unwrap() > 5);
    assert_eq!(got.json.as_object().unwrap().len(), 2);
}

#[test]
fn a_second_checkout_with_the_same_names_changes_no_byte() {
    let fixture = Fixture::open("shop", "second-checkout");
    let handles = handles();
    let queries: [(&str, Vec<(&str, &str)>); 4] = [
        ("find", vec![("q", "submitOrder"), ("budget", "150")]),
        (
            "explore",
            vec![
                ("q", "ts:web/src/checkout/CheckoutForm#CheckoutForm"),
                ("budget", "180"),
            ],
        ),
        ("impact", vec![("q", "ts:api/client#client")]),
        ("context", vec![("q", "submit order form")]),
    ];
    let before: Vec<String> = queries
        .iter()
        .map(|(route, params)| ask(&fixture, &handles, route, params).body)
        .collect();

    let copy = fixture.root.parent().unwrap().join("shop-copy");
    let _ = fs::remove_dir_all(&copy);
    copy_dir(&fixture.root, &copy);
    let other = fixture.registry.register(&copy, "other").unwrap();
    reconcile(&fixture.registry, &other, &analyzers::all(), Mode::Quick).unwrap();

    for ((route, params), first) in queries.iter().zip(&before) {
        let again = ask(&fixture, &handles, route, params);
        assert_eq!(&again.body, first, "{route} changed");
    }
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn context_seeds_by_words_and_puts_tests_last() {
    let fixture = Fixture::open("shop", "context");
    let handles = handles();
    let answer = ok(
        &fixture,
        &handles,
        "context",
        &[("q", "submit order form"), ("budget", "20000")],
    );
    let items = answer["items"].as_array().unwrap();
    let seeds: Vec<&str> = items
        .iter()
        .filter(|item| item.get("from").is_none())
        .map(|item| item["key"].as_str().unwrap())
        .collect();
    // Two words before one, then the shorter name. Tests come after everything else.
    assert_eq!(
        seeds,
        [
            "ts:legacy/submitOrder#submitOrder",
            "ts:orders/submitOrder#submitOrder",
            "ts:api/client#Order",
            "ts:api/client#client.submit",
            "ts:web/src/checkout/OrderTotal#OrderTotal",
        ]
    );
    for (seed, _) in seeds.iter().enumerate() {
        let neighbours: Vec<&Value> = items
            .iter()
            .filter(|item| item["from"] == seed as u64)
            .collect();
        let tests: Vec<usize> = neighbours
            .iter()
            .enumerate()
            .filter(|(_, item)| item["key"].as_str().unwrap().contains("#test:"))
            .map(|(index, _)| index)
            .collect();
        if let Some(first) = tests.first() {
            assert_eq!(
                *first,
                neighbours.len() - tests.len(),
                "tests come last among seed {seed}"
            );
        }
    }
}

#[test]
fn an_identifier_the_task_spells_out_is_the_first_seed() {
    let fixture = Fixture::open("shop", "context-spelled");
    let handles = handles();
    let answer = ok(
        &fixture,
        &handles,
        "context",
        &[("q", "submit order fails after loadReceipt")],
    );
    assert_eq!(
        answer["items"][0]["key"],
        "ts:web/src/checkout/Receipt#loadReceipt"
    );
}

#[test]
fn a_gap_and_an_unresolved_link_are_reported_once() {
    let fixture = Fixture::open("shop", "report-once");
    write(
        &fixture.root,
        "once/twice.ts",
        "import { gone } from \"./missing\";\nexport function twice(name: string) {\n  gone();\n  gone();\n  return import(name);\n}\n",
    );
    fixture.index();
    let handles = handles();
    let found = ok(&fixture, &handles, "find", &[("q", "twice")]);
    assert!(found["items"].as_array().unwrap().len() >= 3);
    assert_eq!(found["gaps"].as_array().unwrap().len(), 1);
    let explored = ok(
        &fixture,
        &handles,
        "explore",
        &[("q", "ts:once/twice#twice")],
    );
    let calls: Vec<&Value> = explored["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["via"] == "calls")
        .collect();
    assert_eq!(calls.len(), 1, "{explored}");
    assert_eq!(calls[0]["seen"], "once/twice.ts:3");
}

#[test]
fn a_handle_expands_its_range_and_pages_with_next() {
    let fixture = Fixture::open("shop", "expand");
    let handles = handles();
    let found = ok(&fixture, &handles, "find", &[("q", "submitOrder")]);
    let handle = found["items"][3]["handle"].as_str().unwrap().to_string();
    let expanded = ok(&fixture, &handles, "expand", &[("handle", &handle)]);
    assert_eq!(expanded["at"], "orders/submitOrder.ts:4-6");
    assert_eq!(
        expanded["source"],
        "export async function submitOrder(order: Order): Promise<void> {\n  await client.submit(order);\n}"
    );
    assert!(expanded.get("next").is_none());

    let gaps = ok(&fixture, &handles, "find", &[("q", "Gaps")]);
    let whole = gaps["items"][0]["handle"].as_str().unwrap().to_string();
    let expected = fs::read_to_string(fixture.root.join("web/src/checkout/Gaps.tsx")).unwrap();
    let mut lines = Vec::new();
    let mut next = whole;
    let mut pages = 0;
    loop {
        let page = ok(
            &fixture,
            &handles,
            "expand",
            &[("handle", &next), ("budget", "160")],
        );
        pages += 1;
        assert!(pages < 64, "paging does not end");
        let source = page["source"].as_str().unwrap();
        let first = lines.len() + 1;
        lines.extend(source.split('\n').map(str::to_string));
        assert_eq!(
            page["at"],
            format!("web/src/checkout/Gaps.tsx:{first}-{}", lines.len()),
            "a page names the lines it shows"
        );
        match page["next"].as_str() {
            Some(handle) => next = handle.to_string(),
            None => break,
        }
    }
    assert!(pages >= 2, "a small budget splits the range");
    // A checkout on Windows has CRLF line ends, which an answer does not repeat.
    assert_eq!(lines, expected.lines().collect::<Vec<_>>());
}

#[test]
fn stale_and_prefix_snapshots_are_checked() {
    let fixture = Fixture::open("shop", "snapshot");
    let handles = handles();
    let answer = ok(&fixture, &handles, "find", &[("q", "submitOrder")]);
    let snapshot = answer["snapshot"].as_str().unwrap().to_string();
    assert_eq!(snapshot.len(), 16);
    ok(
        &fixture,
        &handles,
        "find",
        &[("q", "submitOrder"), ("snapshot", &snapshot)],
    );
    ok(
        &fixture,
        &handles,
        "find",
        &[("q", "submitOrder"), ("snapshot", &snapshot[..16])],
    );
    let stale = ask(
        &fixture,
        &handles,
        "find",
        &[("q", "submitOrder"), ("snapshot", "0000000000000000")],
    );
    assert_eq!(stale.status, 409);
    assert_eq!(stale.json["error"], "stale snapshot");
    assert_eq!(stale.json["snapshot"], snapshot);
}

#[test]
fn handles_are_refused_when_unknown_or_from_another_principal() {
    let fixture = Fixture::open("shop", "handle-refusal");
    let handles = handles();
    let found = ok(&fixture, &handles, "find", &[("q", "submitOrder")]);
    let handle = found["items"][3]["handle"].as_str().unwrap().to_string();
    let unknown = ask(&fixture, &handles, "expand", &[("handle", "0123456789ab")]);
    assert_eq!(unknown.status, 410);
    assert_eq!(unknown.json["error"], "unknown or expired handle");
    let other = ask_as(
        &fixture.registry,
        &fixture.root,
        &handles,
        "principal-b",
        "expand",
        &[("handle", &handle)],
    );
    assert_eq!(other.status, 410);
    assert_eq!(
        other.body, unknown.body,
        "another principal looks like an unknown handle"
    );
}

#[test]
fn bad_parameters_are_400_and_unknown_checkouts_404() {
    let fixture = Fixture::open("shop", "params");
    let handles = handles();
    let long = "x".repeat(300);
    let cases: Vec<(&str, Vec<(&str, &str)>)> = vec![
        ("find", vec![]),
        ("find", vec![("q", "")]),
        ("find", vec![("q", long.as_str())]),
        ("find", vec![("q", "submit\0Order")]),
        ("find", vec![("q", "submitOrder"), ("budget", "0")]),
        ("find", vec![("q", "submitOrder"), ("budget", "20001")]),
        ("find", vec![("q", "submitOrder"), ("budget", "lots")]),
        (
            "find",
            vec![("q", "submitOrder"), ("tokenizer", "tiktoken")],
        ),
        ("find", vec![("q", "submitOrder"), ("depth", "3")]),
        ("find", vec![("q", "submitOrder"), ("snapshot", "abc")]),
        ("find", vec![("q", "submitOrder"), ("surprise", "1")]),
        ("explore", vec![("q", "x"), ("depth", "13")]),
        ("explore", vec![("q", "x"), ("depth", "0")]),
        ("expand", vec![("handle", "xyz")]),
        ("expand", vec![("handle", "0123456789ab"), ("q", "x")]),
    ];
    for (route, params) in cases {
        let got = ask(&fixture, &handles, route, &params);
        assert_eq!(got.status, 400, "{route} {params:?}: {}", got.body);
        assert!(got.json["error"].is_string(), "{route}: a reason is given");
    }
    let outside = fixture.root.parent().unwrap().join("nowhere");
    let missing = ask_as(
        &fixture.registry,
        &outside,
        &handles,
        PRINCIPAL,
        "find",
        &[("q", "submitOrder")],
    );
    assert_eq!(missing.status, 404);
    let relative = ask_as(
        &fixture.registry,
        Path::new("relative/dir"),
        &handles,
        PRINCIPAL,
        "find",
        &[("q", "submitOrder")],
    );
    assert_eq!(relative.status, 400);
}

#[test]
fn the_estimate_stays_between_o200k_and_twice_over_the_suite_answers() {
    let fixture = Fixture::open("shipping", "ratio");
    let handles = handles();
    let mut low = f64::MAX;
    let mut high = 0f64;
    let mut seen = 0;
    let questions: [(&str, Vec<(&str, &str)>); 5] = [
        ("find", vec![("q", "ShipmentID")]),
        ("explore", vec![("q", "fiori:app/webapp")]),
        ("impact", vec![("q", "sap:ERP/DATA/ZSHIPMENT")]),
        ("impact", vec![("q", "sap:ERP/CLAS//ACME/BP_SHIPMENT")]),
        ("context", vec![("q", "shipment carrier freight")]),
    ];
    for (route, params) in &questions {
        for budget in ["150", "500", "1500", "4000"] {
            let mut params = params.clone();
            params.push(("budget", budget));
            let got = ask(&fixture, &handles, route, &params);
            if got.status != 200 {
                continue;
            }
            seen += 1;
            let ratio = estimate(&got.body) as f64 / o200k(&got.body) as f64;
            low = low.min(ratio);
            high = high.max(ratio);
        }
    }
    assert!(seen >= 16, "enough answers were measured");
    eprintln!("estimate / o200k_base over {seen} answers: smallest {low:.3}, largest {high:.3}");
    assert!(low >= 1.0 && high <= 2.0);
}
