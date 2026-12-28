//! The map behind the web interface, on the two fixtures.

#[allow(dead_code)]
mod support;

use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use support::Fixture;
use synapse::query::{self, Handles};

fn handles() -> Mutex<Handles> {
    Mutex::new(Handles::new(Duration::from_secs(3600), 100))
}

fn get(fixture: &Fixture, handles: &Mutex<Handles>, route: &str, rest: &str) -> (u16, Value) {
    let root = fixture.root.to_str().unwrap();
    let root: String = root.bytes().map(|byte| format!("%{byte:02X}")).collect();
    let path = match route {
        "expand" => String::new(),
        _ => format!("path={root}&"),
    };
    let uri = format!("/api/{route}?{path}{rest}").parse().unwrap();
    let reply = query::answer(&fixture.registry, handles, "principal", &uri);
    (reply.status, serde_json::from_str(&reply.body).unwrap())
}

fn map(fixture: &Fixture, within: &str) -> Value {
    let (status, body) = get(fixture, &handles(), "map", &format!("within={within}"));
    assert_eq!(status, 200, "{body}");
    body
}

fn ids(map: &Value) -> Vec<&str> {
    let groups = map["groups"].as_array().unwrap();
    groups
        .iter()
        .map(|group| group["id"].as_str().unwrap())
        .collect()
}

#[test]
fn the_landscape_lists_folders_and_what_depends_on_what() {
    let fixture = Fixture::open("shop", "map-landscape");
    let map = map(&fixture, "");
    // `web` and `web/src` only hold one folder. The two JSON files hold no facts.
    assert_eq!(ids(&map), ["api", "legacy", "orders", "web/src/checkout"]);
    assert_eq!(map["omitted"]["groups"], 0);
    assert_eq!(map["outside"], json!([]));
    assert_eq!(map["groups"][3]["gaps"], 5);
    let ends: Vec<_> = map["links"]
        .as_array()
        .unwrap()
        .iter()
        .map(|link| (link["from"].as_u64().unwrap(), link["to"].as_u64().unwrap()))
        .collect();
    assert_eq!(ends, [(2, 0), (3, 0), (3, 2)]);
}

#[test]
fn a_folder_shows_its_files_and_the_neighbours_they_use() {
    let fixture = Fixture::open("shop", "map-folder");
    let map = map(&fixture, "web");
    assert_eq!(map["within"], "web/src/checkout");
    assert_eq!(map["outside"], json!(["api", "orders"]));
    let form = ids(&map)
        .iter()
        .position(|id| *id == "web/src/checkout/CheckoutForm.tsx")
        .unwrap();
    let orders = ids(&map).len() + 1;
    let links = map["links"].as_array().unwrap();
    assert!(links.iter().any(|link| link["from"] == form
        && link["to"] == orders
        && link.get("possible").is_none()));
}

#[test]
fn a_file_shows_its_facts_with_handles_that_open() {
    let fixture = Fixture::open("shop", "map-file");
    let handles = handles();
    let (status, map) = get(&fixture, &handles, "map", "within=orders/submitOrder.ts");
    assert_eq!(status, 200);
    let items = map["items"].as_array().unwrap();
    assert_eq!(items[1]["key"], "ts:orders/submitOrder#submitOrder");
    assert_eq!(items[1]["at"], "orders/submitOrder.ts:4-6");
    // The barrel beside it and the client use it or are used by it.
    assert_eq!(map["outside"], json!(["api", "orders/index.ts", "web"]));
    let handle = items[1]["handle"].as_str().unwrap();
    let (status, source) = get(&fixture, &handles, "expand", &format!("handle={handle}"));
    assert_eq!(status, 200);
    assert_eq!(source["at"], "orders/submitOrder.ts:4-6");
}

#[test]
fn a_link_with_several_targets_is_only_possible() {
    let fixture = Fixture::open("shop", "map-possible");
    fixture.write("amb/one/a.ts", "export function pick() {}\n");
    fixture.write("amb/two/b.ts", "export function pick() {}\n");
    fixture.write(
        "amb/index.ts",
        "export * from \"./one/a\";\nexport * from \"./two/b\";\n",
    );
    fixture.write(
        "amb/use.ts",
        "import { pick } from \"./index\";\nexport const run = () => pick();\n",
    );
    fixture.index();
    let map = map(&fixture, "amb");
    assert_eq!(
        ids(&map),
        ["amb/index.ts", "amb/one", "amb/two", "amb/use.ts"]
    );
    let links = map["links"].as_array().unwrap();
    let from_use: Vec<_> = links.iter().filter(|link| link["from"] == 3).collect();
    assert_eq!(
        from_use,
        [
            &json!({"from": 3, "to": 0, "count": 1}),
            &json!({"from": 3, "to": 1, "count": 1, "possible": true}),
            &json!({"from": 3, "to": 2, "count": 1, "possible": true}),
        ]
    );
}

#[test]
fn sap_systems_stay_apart() {
    let fixture = Fixture::open("shipping", "map-sap");
    let map = map(&fixture, "");
    assert_eq!(ids(&map), ["app/webapp", "crm", "erp"]);
    assert_eq!(
        map["links"],
        json!([{"from": 0, "to": 2, "count": 2, "data": true}])
    );
}

#[test]
fn wrong_requests_are_refused() {
    let fixture = Fixture::open("shop", "map-errors");
    let handles = handles();
    for (rest, status) in [
        ("within=nowhere", 404),
        ("within=..", 404),
        ("within=web&depth=2", 400),
        ("q=x", 400),
        ("surprise=1", 400),
    ] {
        let (got, body) = get(&fixture, &handles, "map", rest);
        assert_eq!(got, status, "{rest}: {body}");
        assert!(body["error"].is_string());
    }
    let (status, _) = get(&fixture, &handles, "find", "q=x&within=web");
    assert_eq!(status, 400);
}

#[test]
fn a_map_can_show_only_the_links_that_move_data() {
    let fixture = Fixture::open("shipping", "map-data");
    let links = |rest: &str| {
        let (status, body) = get(&fixture, &handles(), "map", &format!("within=erp{rest}"));
        assert_eq!(status, 200, "{body}");
        body["links"].as_array().unwrap().clone()
    };
    let (all, data) = (links(""), links("&links=data"));
    assert!(!data.is_empty() && data.len() < all.len());
    assert!(data.iter().all(|link| link["data"] == true));
    let moving = all.iter().filter(|link| link["data"] == true).count();
    assert_eq!(moving, data.len());
}
