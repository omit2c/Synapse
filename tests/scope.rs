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
