#[path = "../test-support/temp_dir.rs"]
mod temp_dir;
use dostoevsky_core::errors::Kind;
use dostoevsky_format::sha256;
use dostoevsky_memory::{open, put, snapshot, visit_snapshot, SnapshotPin};
use temp_dir::TempDir;

#[test]
fn pins_read_only_the_matching_prefix() {
    let dir = TempDir::new("snapshot-prefix");
    let node = open(&dir.0.join("store")).unwrap();
    let empty = snapshot(&node).unwrap();
    let file = dir.0.join("source");
    std::fs::write(&file, b"A").unwrap();
    let hash = sha256::hex(&sha256::digest(b"A"));
    let id = format!("p/s/key/r/{hash}");
    put(&node, &id, &hash, &file, 1, "a").unwrap();
    let first = snapshot(&node).unwrap();
    put(&node, &id, &hash, &file, 2, "b").unwrap();
    for (token, count) in [(&empty, 0), (&first, 1)] {
        let mut visited = 0;
        let pin = SnapshotPin::parse(token).unwrap();
        assert_eq!(
            visit_snapshot(&node, Some(&pin), |_, _, _, _| visited += 1).unwrap(),
            *token
        );
        assert_eq!(visited, count);
    }
    let wrong = format!("1:{}", "0".repeat(64));
    let ahead = format!("3:{}", "0".repeat(64));
    let check = |token| visit_snapshot(&node, Some(&SnapshotPin::parse(token).unwrap()), |_, _, _, _| {});
    assert!(check(&wrong).unwrap_err().is(Kind::Invalid));
    assert_eq!(check(&ahead).unwrap_err().message(), "snapshot not reached");
    for bad in [
        "1",
        "1:",
        &format!("01:{hash}"),
        &format!("+1:{hash}"),
        &format!("1:{}", "A".repeat(64)),
    ] {
        assert!(SnapshotPin::parse(bad).is_err());
    }
    node.close().unwrap();
}

#[test]
fn catalog_selects_highest_order_per_key_at_the_verified_pin() {
    use dostoevsky_memory::catalog_view;
    let dir = TempDir::new("catalog-view");
    let node = open(&dir.0.join("store")).unwrap();
    let file = dir.0.join("source");
    let add = |key: &str, rev: &str, order, bytes: &[u8]| {
        std::fs::write(&file, bytes).unwrap();
        let hash = sha256::hex(&sha256::digest(bytes));
        let id = format!("p/s/{key}/{rev}/{hash}");
        put(&node, &id, &hash, &file, order, rev).unwrap();
    };
    add("first", "b", 4, b"B");
    add("other", "x", 1, b"X");
    add("first", "a", 4, b"A");
    add("first", "old", 2, b"obsolete");
    let tied = snapshot(&node).unwrap();
    add("first", "new", 5, b"new");
    let project = |path: &str, bytes: &[u8]| (path.to_owned(), bytes.to_owned());
    let before = catalog_view(&node, Some(&SnapshotPin::parse(&tied).unwrap()), project).unwrap();
    assert_eq!(before.snapshot, tied);
    let rows = &before.streams["p/s/first"];
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].1, project("a", b"A"));
    assert_eq!(rows[1].1, project("b", b"B"));
    let after = catalog_view(&node, None, project).unwrap();
    assert_eq!(after.snapshot, snapshot(&node).unwrap());
    assert_eq!(after.streams["p/s/first"].len(), 1);
    assert_eq!(after.streams["p/s/first"][0].1, project("new", b"new"));
    assert_eq!(after.streams["p/s/other"][0].1, project("x", b"X"));
    let wrong = format!("4:{}", "0".repeat(64));
    assert!(catalog_view(&node, Some(&SnapshotPin::parse(&wrong).unwrap()), project)
        .unwrap_err()
        .is(Kind::Invalid));
    node.close().unwrap();
}

#[test]
fn resume_uses_the_last_stored_current_handover_for_the_agent() {
    use dostoevsky_memory::catalog::resume::latest_handover;
    let dir = TempDir::new("resume-handover");
    let node = open(&dir.0.join("store")).unwrap();
    let file = dir.0.join("source");
    let add = |key, order, owner, body| {
        let bytes = format!("---\nagent: '{owner}' # owner\ngenre: handover\n---\n{body}");
        std::fs::write(&file, &bytes).unwrap();
        let hash = sha256::hex(&sha256::digest(bytes.as_bytes()));
        let id = format!("p/s/{key}/r/{hash}");
        put(&node, &id, &hash, &file, order, key).unwrap();
        bytes.into_bytes()
    };
    let first = add("z", 9, "alpha", "first");
    let pin = snapshot(&node).unwrap();
    let second = add("a", 1, "alpha", "second");
    add("z", 2, "alpha", "late lower order");
    let latest = || latest_handover(&node, None, "alpha").unwrap().1;
    assert_eq!(latest().unwrap().content, second);
    add("a", 1, "beta", "tie");
    let fallback = dostoevsky_memory::catalog::resume::records(&node, None, "alpha").unwrap();
    assert_eq!(fallback.handover.unwrap().content, first);
    assert_eq!(fallback.findings.len(), 1);
    assert_eq!(fallback.findings[0].finding, "ambiguous");
    assert_eq!(fallback.findings[0].key.as_deref(), Some("p/s/a"));
    assert_eq!(fallback.findings[0].revision_id, None);
    assert_eq!(fallback.findings[0].doc_id, None);
    add("z", 10, "beta", "new owner");
    assert!(latest().is_none());
    let (token, historical) = latest_handover(&node, Some(&SnapshotPin::parse(&pin).unwrap()), "alpha").unwrap();
    assert_eq!(token, pin);
    assert_eq!(historical.unwrap().content, first);
    node.close().unwrap();
}

#[test]
fn resume_walks_roots_then_appends_unresolved_plans_in_key_order() {
    use dostoevsky_memory::catalog::resume::records;
    let dir = TempDir::new("resume-walk");
    let node = open(&dir.0.join("store")).unwrap();
    let file = dir.0.join("source");
    let add = |key, owner, id, parent: Option<char>| {
        let doc = |c: char| format!("d-0{}", c.to_string().repeat(25));
        let mut text = format!("---\nagent: {owner}\ngenre: plan\ndoc_id: {}\n", doc(id));
        if let Some(p) = parent {
            text.push_str(&format!("parent: {}\n", doc(p)));
        }
        text.push_str("rev: b\nstatus: REVIEW\nyour_next: 'read #1'\n---\nprivate");
        std::fs::write(&file, &text).unwrap();
        let hash = sha256::hex(&sha256::digest(text.as_bytes()));
        put(&node, &format!("p/s/{key}/r/{hash}"), &hash, &file, 1, key).unwrap();
    };
    add("foreign", "beta", 'f', Some('x'));
    add("g", "alpha", 'g', Some('f'));
    add("b", "alpha", 'b', Some('g'));
    add("a", "alpha", 'a', Some('b'));
    add("c", "alpha", 'c', Some('g'));
    add("h", "alpha", 'h', None);
    add("0", "alpha", 'z', Some('x'));
    add("1", "alpha", 'y', Some('v'));
    add("foreign-cycle", "beta", 'v', Some('y'));
    add("tie", "alpha", 't', None);
    add("tie", "beta", 'w', None);
    add("2", "alpha", 'm', Some('t'));
    let packet = records(&node, None, "alpha").unwrap();
    let keys: Vec<_> = packet.plans.iter().map(|s| s.key.as_str()).collect();
    assert_eq!(
        keys,
        ["p/s/1", "p/s/g", "p/s/b", "p/s/a", "p/s/c", "p/s/h", "p/s/0", "p/s/2"]
    );
    let broken: Vec<_> = packet
        .findings
        .iter()
        .filter(|f| f.finding == "parent-not-resolved")
        .collect();
    assert_eq!(broken.len(), 2);
    for (finding, key) in broken.iter().zip(["p/s/0", "p/s/2"]) {
        let plan = packet.plans.iter().find(|s| s.key == key).unwrap();
        assert_eq!(finding.key.as_ref(), Some(&plan.key));
        assert_eq!(finding.doc_id, plan.doc_id);
        assert_eq!(finding.revision_id.as_ref(), Some(&plan.version.id));
    }
    let graph_keys = |kind| {
        packet
            .findings
            .iter()
            .filter(|f| f.finding == kind)
            .map(|f| {
                let plan = packet
                    .plans
                    .iter()
                    .find(|plan| Some(&plan.key) == f.key.as_ref())
                    .unwrap();
                assert_eq!(f.doc_id, plan.doc_id);
                assert_eq!(f.revision_id.as_ref(), Some(&plan.version.id));
                plan.key.as_str()
            })
            .collect::<std::collections::BTreeSet<_>>()
    };
    assert_eq!(graph_keys("cycle"), ["p/s/1"].into());
    assert_eq!(graph_keys("unreachable"), ["p/s/g", "p/s/b", "p/s/a", "p/s/c"].into());
    assert_eq!(packet.plans[0].fields.your_next, "read #1");
    assert!(packet
        .findings
        .iter()
        .any(|f| f.finding == "ambiguous" && f.key.as_deref() == Some("p/s/tie")));
    assert!(packet
        .findings
        .iter()
        .any(|f| f.finding == "no-handover" && f.key.is_none()));
    node.close().unwrap();
}

#[test]
fn resume_keeps_a_plan_without_a_canonical_id_and_names_its_current_revision() {
    use dostoevsky_memory::catalog::resume::records;
    let dir = TempDir::new("resume-no-doc-id");
    let node = open(&dir.0.join("store")).unwrap();
    let file = dir.0.join("source");
    let add = |order, owner, field| {
        let text = format!("---\nagent: {owner}\ngenre: plan\n{field}---\n");
        std::fs::write(&file, &text).unwrap();
        let hash = sha256::hex(&sha256::digest(text.as_bytes()));
        let id = format!("p/s/plan/r/{hash}");
        put(&node, &id, &hash, &file, order, "plan.md").unwrap();
        id
    };
    for (order, field) in [(1, ""), (2, "doc_id: invalid\n")] {
        let id = add(order, "alpha", field);
        let packet = records(&node, None, "alpha").unwrap();
        assert_eq!(packet.plans.len(), 1);
        assert_eq!(packet.plans[0].version.id, id);
        let findings: Vec<_> = packet.findings.iter().filter(|f| f.finding == "no-doc-id").collect();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].key.as_deref(), Some("p/s/plan"));
        assert_eq!(findings[0].revision_id.as_deref(), Some(id.as_str()));
        assert_eq!(findings[0].doc_id, None);
    }
    add(3, "beta", "");
    let packet = records(&node, None, "alpha").unwrap();
    assert!(packet.plans.is_empty());
    assert!(packet.findings.iter().all(|f| f.finding != "no-doc-id"));
    node.close().unwrap();
}

#[test]
fn resume_claims_and_parse_findings_follow_the_current_plan_at_the_pin() {
    use dostoevsky_memory::catalog::resume::records;
    let dir = TempDir::new("resume-ledger");
    let node = open(&dir.0.join("store")).unwrap();
    let file = dir.0.join("source");
    let add = |order, ledger| {
        let text = format!("---\nagent: alpha\ngenre: plan\n---\n```yaml\nledger:\n{ledger}\n```\n");
        std::fs::write(&file, &text).unwrap();
        let hash = sha256::hex(&sha256::digest(text.as_bytes()));
        let id = format!("p/s/plan/r/{hash}");
        put(&node, &id, &hash, &file, order, "plan.md").unwrap();
        id
    };
    add(1, "  - claim: first\n    state: OPEN");
    let token = snapshot(&node).unwrap();
    let bad = add(2, "  - claim: bad\n    state: [open]");
    let packet = records(&node, None, "alpha").unwrap();
    assert!(packet.plans[0].fields.claims.is_empty());
    let finding = packet.findings.iter().find(|f| f.finding == "ledger-unparsed").unwrap();
    assert_eq!(finding.key.as_deref(), Some("p/s/plan"));
    assert_eq!(finding.revision_id.as_deref(), Some(bad.as_str()));
    add(3, "  - claim: first\n    state: CLOSED");
    let packet = records(&node, None, "alpha").unwrap();
    assert!(packet.plans[0].fields.claims.is_empty());
    assert!(packet.findings.iter().all(|f| f.finding != "ledger-unparsed"));
    let old = records(&node, Some(&SnapshotPin::parse(&token).unwrap()), "alpha").unwrap();
    assert_eq!(old.plans[0].fields.claims[0].claim, "first");
    node.close().unwrap();
}

#[test]
fn resume_walks_empty_parent_plans_as_roots() {
    use dostoevsky_memory::catalog::resume::records;

    let dir = TempDir::new("resume-empty-parent");
    let node = open(&dir.0.join("store")).unwrap();
    let file = dir.0.join("source");
    let root = "d-0aaaaaaaaaaaaaaaaaaaaaaaaa";
    let add = |key, genre, id, order, metadata: &str| {
        let text = format!("---\nagent: alpha\ngenre: {genre}\ndoc_id: {id}\n{metadata}---\n");
        std::fs::write(&file, &text).unwrap();
        let hash = sha256::hex(&sha256::digest(text.as_bytes()));
        put(&node, &format!("p/s/{key}/r/{hash}"), &hash, &file, order, key).unwrap();
    };
    let link = format!("parent: {root}\n");
    add("a-child", "plan", "d-0bbbbbbbbbbbbbbbbbbbbbbbbb", 1, &link);
    add("handover", "handover", "d-0ccccccccccccccccccccccccc", 1, &link);
    for (order, parent) in [(1, ""), (2, "parent:\n"), (3, "parent: \"\"\n")] {
        add("z-root", "plan", root, order, &format!("root: true\n{parent}"));
        let packet = records(&node, None, "alpha").unwrap();
        let keys: Vec<_> = packet.plans.iter().map(|plan| plan.key.as_str()).collect();
        assert_eq!(keys, ["p/s/z-root", "p/s/a-child"], "{parent:?}");
        assert_eq!(packet.plans[0].fields.parent, None);
        assert!(packet.findings.is_empty(), "{:?}", packet.findings);
    }
    node.close().unwrap();
}

#[test]
fn pinned_ties_and_current_winner_survive_reopen_and_lower_order() {
    use dostoevsky_memory::catalog_view;
    let dir = TempDir::new("catalog-reopen");
    let store = dir.0.join("store");
    let file = dir.0.join("source");
    let node = open(&store).unwrap();
    let add = |node: &std::sync::Arc<dostoevsky_core::node::Node>, rev: &str, order, bytes: &[u8]| {
        std::fs::write(&file, bytes).unwrap();
        let hash = sha256::hex(&sha256::digest(bytes));
        put(node, &format!("p/s/key/{rev}/{hash}"), &hash, &file, order, rev).unwrap();
    };
    add(&node, "a", 4, b"A");
    add(&node, "b", 4, b"B");
    let pinned = snapshot(&node).unwrap();
    add(&node, "new", 5, b"new");
    let head = snapshot(&node).unwrap();
    node.close().unwrap();
    let reopened = open(&store).unwrap();
    let project = |path: &str, bytes: &[u8]| (path.to_owned(), bytes.to_owned());
    let old = catalog_view(&reopened, Some(&SnapshotPin::parse(&pinned).unwrap()), project).unwrap();
    assert_eq!(old.snapshot, pinned);
    assert_eq!(old.streams["p/s/key"].iter().map(|row| row.1.clone()).collect::<Vec<_>>(), vec![project("a", b"A"), project("b", b"B")]);
    let current = catalog_view(&reopened, None, project).unwrap();
    assert_eq!(current.snapshot, head);
    assert_eq!(current.streams["p/s/key"].iter().map(|row| row.1.clone()).collect::<Vec<_>>(), vec![project("new", b"new")]);
    add(&reopened, "late", 2, b"late");
    let after = catalog_view(&reopened, None, project).unwrap();
    assert_eq!(after.streams["p/s/key"].iter().map(|row| row.1.clone()).collect::<Vec<_>>(), vec![project("new", b"new")]);
    let old_again = catalog_view(&reopened, Some(&SnapshotPin::parse(&pinned).unwrap()), project).unwrap();
    assert_eq!(old_again.snapshot, pinned);
    assert_eq!(old_again.streams["p/s/key"].iter().map(|row| row.1.clone()).collect::<Vec<_>>(), vec![project("a", b"A"), project("b", b"B")]);
    reopened.close().unwrap();
}

#[test]
fn acceptance_snapshot_buffer_releases_records_only_for_verified_pin() {
    use dostoevsky_core::node::Node;
    fn verified_rows(node: &Node, token: &str) -> Result<Vec<Vec<u8>>, String> {
        let pin = SnapshotPin::parse(token).map_err(|e| e.to_string())?;
        let mut provisional = Vec::new();
        visit_snapshot(node, Some(&pin), |_, _, _, bytes| provisional.push(bytes.to_vec()))
            .map_err(|e| e.to_string())?;
        Ok(provisional)
    }
    let dir = TempDir::new("acceptance-buffer");
    let node = open(&dir.0.join("store")).unwrap();
    let file = dir.0.join("source");
    std::fs::write(&file, b"A").unwrap();
    let hash = sha256::hex(&sha256::digest(b"A"));
    put(&node, &format!("p/s/key/r/{hash}"), &hash, &file, 1, "a").unwrap();
    let valid = snapshot(&node).unwrap();
    let wrong_hash = format!("1:{}", "0".repeat(64));
    let future = format!("2:{}", "0".repeat(64));
    let mut observed_callbacks = 0;
    assert!(visit_snapshot(&node, Some(&SnapshotPin::parse(&wrong_hash).unwrap()), |_, _, _, _| observed_callbacks += 1).is_err());
    assert_eq!(observed_callbacks, 1, "the low-level callback is provisional");
    assert!(verified_rows(&node, &wrong_hash).is_err());
    assert!(verified_rows(&node, &future).is_err());
    assert_eq!(verified_rows(&node, &valid).unwrap(), vec![b"A".to_vec()]);
    std::fs::write(&file, b"B").unwrap();
    let later_hash = sha256::hex(&sha256::digest(b"B"));
    put(&node, &format!("p/s/key/r/{later_hash}"), &later_hash, &file, 2, "b").unwrap();
    assert_eq!(verified_rows(&node, &valid).unwrap(), vec![b"A".to_vec()]);
    node.close().unwrap();
    let reopened = open(&dir.0.join("store")).unwrap();
    assert!(verified_rows(&reopened, &wrong_hash).is_err());
    assert!(verified_rows(&reopened, &future).is_err());
    assert_eq!(verified_rows(&reopened, &valid).unwrap(), vec![b"A".to_vec()]);
    reopened.close().unwrap();
}
