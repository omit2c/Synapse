use synapse::{locate, Evidence, Scope};

fn evidence(checkout: &str, file: &str, line: u32) -> Evidence {
    Evidence {
        checkout: checkout.into(),
        snapshot: "s1".into(),
        symbol: "submit".into(),
        file: file.into(),
        line,
    }
}

fn scope() -> Scope {
    Scope {
        checkout: "shop-main".into(),
        current: "s1".into(),
    }
}

#[test]
fn isolates_worktrees() {
    let own = evidence("shop-main", "web/order.ts", 7);
    let sibling = evidence("shop-fix", "private/order.ts", 7);
    let rows = [sibling, own];
    assert_eq!(locate(&scope(), None, "submit", &rows), Ok(vec![&rows[1]]));
    assert_eq!(locate(&scope(), None, "unknown", &rows), Ok(vec![]));
}

#[test]
fn rejects_stale_request_even_without_matches() {
    assert_eq!(
        locate(&scope(), Some("old"), "unknown", &[]),
        Err(synapse::LookupError::StaleSnapshot)
    );
}

#[test]
fn hides_old_locations_even_without_a_revision_hint() {
    let mut old = evidence("shop-main", "removed.ts", 12);
    old.snapshot = "old".into();
    let rows = [old, evidence("shop-main", "current.ts", 8)];
    for hint in [None, Some("s1")] {
        assert_eq!(locate(&scope(), hint, "submit", &rows), Ok(vec![&rows[1]]));
    }
}

#[test]
fn sorts_by_path_then_line_and_removes_duplicate_locations() {
    let rows = [
        evidence("shop-main", "b.ts", 7),
        evidence("shop-main", "a.ts", 11),
        evidence("shop-main", "a.ts", 7),
        evidence("shop-main", "a.ts", 7),
    ];
    let hits = locate(&scope(), None, "submit", &rows).unwrap();
    assert_eq!(hits, vec![&rows[2], &rows[1], &rows[0]]);
}
