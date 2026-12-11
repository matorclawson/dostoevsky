#[path = "../../../tests/support/temp_dir.rs"]
mod temp_dir;
#[path = "../../dostoevsky-core/src/testing.rs"]
mod testing;
use dostoevsky_format::sha256;
use dostoevsky_memory::{current, ids, open, Current};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use temp_dir::TempDir;

fn call(store: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dostoevsky"))
        .arg("mem")
        .args(args)
        .arg("--store")
        .arg(store)
        .output()
        .unwrap()
}

fn ok(store: &Path, args: &[&str]) -> String {
    let output = call(store, args);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn domain_selects_a_store_under_the_product_root() {
    testing::limit();
    let scratch = TempDir::new("domain-store");
    let root = scratch.0.join("root");
    let input = scratch.0.join("input");
    fs::write(&input, b"x").unwrap();
    let hash = sha256::hex(&sha256::digest(b"x"));
    let id = format!("a/b/c/d/{hash}");
    let command = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_dostoevsky"));
        cmd.env_remove("DOSTOEVSKY_MEM_DIR")
            .env_remove("DOSTOEVSKY_MEM_DOMAIN")
            .env("ZEO_ROOT", &root);
        cmd.current_dir(&scratch.0);
        cmd.args([
            "mem",
            "put",
            &id,
            &hash,
            input.to_str().unwrap(),
            "--order",
            "1",
            "--repo-path",
            "a.md",
        ]);
        cmd
    };
    let put = |flags: &[&str], domain: Option<&str>| {
        let mut cmd = command();
        if let Some(name) = domain {
            cmd.env("DOSTOEVSKY_MEM_DOMAIN", name);
        }
        cmd.args(flags).output().unwrap()
    };
    assert_eq!(put(&[], None).status.code(), Some(64));
    assert_eq!(put(&[], Some("")).status.code(), Some(64));
    assert_eq!(
        command()
            .env("ZEO_ROOT", "relative")
            .args(["--domain", "mail"])
            .output()
            .unwrap()
            .status
            .code(),
        Some(64)
    );
    assert!(!scratch.0.join("relative").exists());
    for bad in ["", ".", "..", "a/b", "/path", "two words"] {
        assert_eq!(put(&["--domain", bad], Some("valid")).status.code(), Some(2));
    }
    assert!(!root.try_exists().unwrap());
    assert!(put(&["--domain", "org.A_b-2"], Some("ignored")).status.success());
    assert!(put(&[], Some("mail")).status.success());
    assert!(root.join("state/dostoevsky-memory/org.A_b-2/journal.v1").is_file());
    assert!(root.join("state/dostoevsky-memory/mail/journal.v1").is_file());
    assert!(!root.join("state/dostoevsky-memory/ignored").exists());
    let direct = scratch.0.join("explicit");
    assert_eq!(
        put(&["--domain", "..", "--store", direct.to_str().unwrap()], None)
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        command()
            .env("DOSTOEVSKY_MEM_DIR", &direct)
            .args(["--domain", "mail"])
            .output()
            .unwrap()
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        put(&["--store", direct.to_str().unwrap()], Some("mail")).status.code(),
        Some(2)
    );
    assert!(!direct.try_exists().unwrap());
    assert!(put(&["--store", direct.to_str().unwrap()], Some("")).status.success());
}

#[test]
fn reconcile_reports_the_committed_snapshot_and_recognizes_a_record_without_its_file() {
    testing::limit();
    use dostoevsky_format::gojson::{encode_line, parse, Value};
    let dir = TempDir::new("reconcile-recorded");
    let store = dir.0.join("store");
    let file = dir.0.join("input");
    let manifest = dir.0.join("manifest.jsonl");
    fs::write(&file, b"one").unwrap();
    let hash = sha256::hex(&sha256::digest(b"one"));
    let id = format!("project/editor/PLAN-1/a/{hash}");
    let row = Value::Object(vec![
        ("id".into(), Value::text(&id)),
        ("order".into(), Value::int(1)),
        ("sha256".into(), Value::text(&hash)),
        ("repo_path".into(), Value::text("a.md")),
        ("file".into(), Value::text(file.to_str().unwrap())),
    ]);
    fs::write(&manifest, encode_line(&row)).unwrap();
    let check = |expected_recorded| {
        let raw = ok(&store, &["reconcile", "--manifest", manifest.to_str().unwrap()]);
        let report = parse(raw.as_bytes()).unwrap();
        let Value::Object(fields) = &report else {
            panic!("expected report object")
        };
        let field = |name| &fields.iter().find(|(k, _)| k == name).unwrap().1;
        assert_eq!(field("snapshot"), &Value::text(ok(&store, &["snapshot"]).trim()));
        assert_eq!(field("recorded"), &Value::int(expected_recorded));
        assert_eq!(field("refused"), &Value::Array(vec![]));
    };
    check(0);
    let snapshot = ok(&store, &["snapshot"]);
    ok(
        &store,
        &[
            "put",
            &id,
            &hash,
            file.to_str().unwrap(),
            "--order",
            "1",
            "--repo-path",
            "a.md",
        ],
    );
    fs::remove_file(file).unwrap();
    check(1);
    assert_eq!(ok(&store, &["snapshot"]), snapshot);
}

#[test]
fn snapshot_hashes_stored_bytes_and_ignores_redelivery() {
    testing::limit();
    let dir = TempDir::new("snapshot-token");
    let store = dir.0.join("store");
    open(&store).unwrap().close().unwrap();
    assert_eq!(ok(&store, &["snapshot"]), format!("0:{}\n", "0".repeat(64)));
    let file = dir.0.join("input");
    let bytes = b"binary\0data";
    fs::write(&file, bytes).unwrap();
    let hash = sha256::hex(&sha256::digest(bytes));
    let id = format!("project/editor/PLAN-1/a/{hash}");
    for _ in 0..2 {
        ok(
            &store,
            &[
                "put",
                &id,
                &hash,
                file.to_str().unwrap(),
                "--order",
                "1",
                "--repo-path",
                "notes/a",
            ],
        );
        assert_eq!(
            ok(&store, &["snapshot"]),
            "1:13c27a9553214397137f286b8dfbeabb032a269dabc9bd6453583eeda1b20c84\n"
        );
    }
}

#[test]
fn put_validates_inputs_before_opening_the_store() {
    testing::limit();
    let scratch = TempDir::new("put-before-open");
    let absent = scratch.0.join("absent");
    let empty = scratch.0.join("empty");
    let held = scratch.0.join("held");
    fs::create_dir(&empty).unwrap();
    let node = open(&held).unwrap();
    let file = scratch.0.join("source");
    let large = scratch.0.join("large");
    let missing = scratch.0.join("missing");
    fs::write(&file, b"A").unwrap();
    fs::write(&large, vec![0; 1_000_001]).unwrap();
    let hash = sha256::hex(&sha256::digest(b"A"));
    let wrong = "0".repeat(64);
    let id = format!("project/editor/PLAN-1/a/{hash}");
    let wrong_id = format!("project/editor/PLAN-1/a/{wrong}");
    for store in [&absent, &empty, &held] {
        for (producer, digest, input, repo) in [
            (&id, &wrong, &file, "note.md"),
            (&wrong_id, &wrong, &file, "note.md"),
            (&id, &hash, &file, "/note.md"),
            (&id, &hash, &file, "../note.md"),
            (&id, &hash, &missing, "note.md"),
            (&id, &hash, &large, "note.md"),
        ] {
            let args = [
                "put",
                producer,
                digest,
                input.to_str().unwrap(),
                "--order",
                "1",
                "--repo-path",
                repo,
            ];
            let output = call(store, &args);
            assert_eq!(output.status.code(), Some(2), "{args:?} on {store:?}");
            assert!(output.stdout.is_empty());
            assert!(!absent.try_exists().unwrap());
            assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
        }
    }
    assert!(ids(&node, "").unwrap().is_empty());
    node.close().unwrap();
}

#[test]
fn read_commands_require_an_initialized_store() {
    testing::limit();
    let scratch = TempDir::new("read-existing");
    let absent = scratch.0.join("absent");
    let empty = scratch.0.join("empty");
    let unrelated = scratch.0.join("unrelated");
    fs::create_dir(&empty).unwrap();
    fs::create_dir(&unrelated).unwrap();
    fs::write(unrelated.join("notes"), b"original").unwrap();
    let producer = format!("project/editor/PLAN-1/a/{}/1", "0".repeat(64));
    for store in [&absent, &empty, &unrelated] {
        for args in [
            &["ids"][..],
            &["get", &producer],
            &["chain", "project/editor/PLAN-1"],
            &["current", "project/editor/PLAN-1"],
            &["keys", "--prefix", "project"],
        ] {
            let output = call(store, args);
            assert_eq!(output.status.code(), Some(2), "{args:?}");
            assert!(output.stdout.is_empty());
            assert_eq!(
                output.stderr,
                format!("store not found: {}\n", store.display()).as_bytes()
            );
            assert!(!absent.try_exists().unwrap());
            assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
            assert_eq!(fs::read_dir(&unrelated).unwrap().count(), 1);
            assert_eq!(fs::read(unrelated.join("notes")).unwrap(), b"original");
        }
    }
}

#[test]
fn retry_restart_and_divergent_versions() {
    testing::limit();
    let scratch = TempDir::new("memory-command");
    let dir = &scratch.0;
    let store = dir.join("store");
    let hashes = [b"A", b"B"].map(|bytes| sha256::hex(&sha256::digest(bytes)));
    let key = "project/editor/PLAN-1";
    let ids_by_content = hashes.each_ref().map(|hash| format!("{key}/b/{hash}"));
    let file = dir.join("source");
    let put = |index: usize, order: &str| {
        fs::write(&file, [b'A' + index as u8]).unwrap();
        ok(
            &store,
            &[
                "put",
                &ids_by_content[index],
                &hashes[index],
                file.to_str().unwrap(),
                "--order",
                order,
                "--repo-path",
                "docs/memory.md",
            ],
        );
    };
    put(0, "1");
    put(1, "2");
    put(0, "2");
    put(0, "1");
    {
        let node = open(&store).unwrap();
        let rows = ids(&node, "").unwrap();
        assert_eq!(rows.len(), 3);
        let record = node
            .read(
                &Default::default(),
                &dostoevsky_core::node::Partition::new("memory", 0),
                0,
                false,
            )
            .unwrap();
        assert_eq!(record.key, key);
        assert_eq!(
            dostoevsky_memory::stored_content(record.value.get().unwrap()),
            Some(("docs/memory.md", b"A".as_slice()))
        );
        assert!(matches!(current(&rows, key), Current::Ambiguous(tied) if tied.len() == 2));
        node.close().unwrap();
    }
    put(0, "10");
    put(1, "2");
    {
        let node = open(&store).unwrap();
        let rows = ids(&node, "").unwrap();
        assert!(matches!(current(&rows, key), Current::One(v) if v.order == 10 && v.id == ids_by_content[0]));
        node.close().unwrap();
    }
    let mut pairs = [
        (&ids_by_content[0], 1, &hashes[0]),
        (&ids_by_content[0], 2, &hashes[0]),
        (&ids_by_content[0], 10, &hashes[0]),
        (&ids_by_content[1], 2, &hashes[1]),
    ];
    pairs.sort();
    let expected = pairs
        .iter()
        .map(|(id, order, hash)| format!(r#"{{"id":"{id}","order":{order},"sha256":"{hash}"}}"#))
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(ok(&store, &["ids", "--prefix", "project/"]), format!("[{expected}]\n"));
    assert_eq!(ok(&store, &["ids", "--prefix", "other/"]), "[]\n");
    // File still contains B. The claimed digest of A must fail even on a retry.
    let result = call(
        &store,
        &[
            "put",
            &ids_by_content[0],
            &hashes[0],
            file.to_str().unwrap(),
            "--order",
            "1",
            "--repo-path",
            "docs/memory.md",
        ],
    );
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("invalid"));
    let mismatch = call(
        &store,
        &[
            "put",
            &ids_by_content[0],
            &hashes[1],
            file.to_str().unwrap(),
            "--order",
            "11",
            "--repo-path",
            "docs/memory.md",
        ],
    );
    assert_eq!(mismatch.status.code(), Some(2));
    assert_eq!(ok(&store, &["ids"]), format!("[{expected}]\n"));
}

#[test]
fn rejects_non_relative_repo_paths_without_publishing() {
    testing::limit();
    let scratch = TempDir::new("memory-repo-path");
    let dir = &scratch.0;
    let store = dir.join("store");
    let file = dir.join("source");
    let bytes = b"version\0with binary data";
    fs::write(&file, bytes).unwrap();
    let hash = sha256::hex(&sha256::digest(bytes));
    let key = "mail/agent/abc123";
    let id = format!("{key}/a/{hash}");
    let put = |path: &str| {
        call(
            &store,
            &[
                "put",
                &id,
                &hash,
                file.to_str().unwrap(),
                "--order",
                "1",
                "--repo-path",
                path,
            ],
        )
    };
    for path in [
        "",
        "/root.md",
        "../escape.md",
        "docs/./note.md",
        "docs//note.md",
        "docs/",
    ] {
        let output = put(path);
        assert_eq!(output.status.code(), Some(2), "path {path:?}");
        assert!(output.stdout.is_empty());
    }
    assert!(!store.try_exists().unwrap());
    assert!(put("docs/first version.md").status.success());
    let conflict = put("docs/second version.md");
    assert_eq!(conflict.status.code(), Some(4));
    assert_eq!(
        String::from_utf8(conflict.stderr).unwrap(),
        format!("conflict: {id}/1 stored with another repository path\n")
    );
    let producer = format!("{id}/1");
    let get = call(&store, &["get", &producer, "--show-path"]);
    assert!(get.status.success());
    assert_eq!(get.stdout.as_slice(), bytes);
    assert_eq!(get.stderr.as_slice(), b"docs/first version.md\n");
    let missing = call(&store, &["get", &format!("{id}/2")]);
    assert_eq!(missing.status.code(), Some(5));
    assert!(missing.stdout.is_empty());
    let row = format!(r#"{{"id":"{id}","order":1,"sha256":"{hash}","repo_path":"docs/first version.md"}}"#);
    assert_eq!(ok(&store, &["chain", key]), format!("[{row}]\n"));
    assert_eq!(ok(&store, &["current", key]), format!("{row}\n"));
    for invalid_key in ["a/b", "a/b/c/d", "a//c", "a/./c", "a/b/..", "a/b/ç"] {
        for command in ["chain", "current"] {
            let output = call(&store, &[command, invalid_key]);
            assert_eq!(output.status.code(), Some(2), "{command} {invalid_key}");
            assert!(output.stdout.is_empty());
        }
    }
    let node = open(&store).unwrap();
    for args in [
        &["get", "bad"][..],
        &["chain", "a/.."],
        &["current", "a/b"],
        &["keys", "--prefix", "a//b"],
        &[
            "put",
            "bad",
            &hash,
            file.to_str().unwrap(),
            "--order",
            "1",
            "--repo-path",
            "doc.md",
        ],
    ] {
        let output = call(&store, args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty());
    }
    let held = call(&store, &["ids"]);
    assert_eq!(held.status.code(), Some(3));
    assert!(held.stdout.is_empty());
    let record = node
        .read(
            &Default::default(),
            &dostoevsky_core::node::Partition::new("memory", 0),
            0,
            false,
        )
        .unwrap();
    assert_eq!(
        dostoevsky_memory::stored_content(record.value.get().unwrap()),
        Some(("docs/first version.md", bytes.as_slice()))
    );
    node.close().unwrap();
}

#[test]
fn bounds_dedupe_and_component_prefixes() {
    testing::limit();
    let scratch = TempDir::new("memory-bounds");
    let store = scratch.0.join("store");
    let path = scratch.0.join("source");
    let submit = |id: &str, digest: &str, order: &str| {
        call(
            &store,
            &[
                "put",
                id,
                digest,
                path.to_str().unwrap(),
                "--order",
                order,
                "--repo-path",
                "doc.md",
            ],
        )
    };
    let big = vec![b'x'; 1_000_001];
    fs::write(&path, &big).unwrap();
    let hash = sha256::hex(&sha256::digest(&big));
    assert_eq!(submit(&format!("a/b/c/d/{hash}"), &hash, "1").status.code(), Some(2));
    let allowed = &big[..1_000_000];
    fs::write(&path, allowed).unwrap();
    let hash = sha256::hex(&sha256::digest(allowed));
    let id = format!("a/b/C-1/d.1_a/{hash}");
    for order in ["0", "9007199254740992", "18446744073709551615"] {
        assert_eq!(submit(&id, &hash, order).status.code(), Some(2));
    }
    for stem in [
        "./b/c/d",
        "a/../c/d",
        "a/b/c/d!",
        "a/b/ç/d",
        "a//c/d",
        "a/b/c",
        "a/b/c/d/e",
    ] {
        assert_eq!(submit(&format!("{stem}/{hash}"), &hash, "1").status.code(), Some(2));
    }
    assert!(!store.try_exists().unwrap());
    let boundary_id = format!("{}/b/c/d/{hash}", "p".repeat(183));
    assert_eq!(format!("{boundary_id}/10").len(), 257);
    assert_eq!(submit(&boundary_id, &hash, "10").status.code(), Some(2));
    assert!(!store.try_exists().unwrap());
    assert_eq!(format!("{boundary_id}/9").len(), 256);
    assert!(submit(&boundary_id, &hash, "9").status.success());
    for _ in 0..2 {
        assert!(submit(&id, &hash, "1").status.success());
    }
    let list = || ok(&store, &["ids", "--prefix", "a/b"]);
    assert_eq!(list().matches("\"order\"").count(), 1);
    assert!(submit(&id, &hash, "9007199254740991").status.success());
    assert!(submit(&format!("a/bc/C-1/d/{hash}"), &hash, "1").status.success());
    assert_eq!(list().matches("\"order\"").count(), 2);
    assert_eq!(ok(&store, &["ids", "--prefix", &id]), list());
    fs::remove_file(&path).unwrap();
    assert_eq!(submit(&id, &hash, "2").status.code(), Some(2));
    fs::create_dir(&path).unwrap();
    assert_eq!(submit(&id, &hash, "2").status.code(), Some(2));
    let missing = Command::new(env!("CARGO_BIN_EXE_dostoevsky"))
        .current_dir(&scratch.0)
        .env_remove("DOSTOEVSKY_MEM_DIR")
        .env_remove("ZEO_ROOT")
        .env_remove("DOSTOEVSKY_MEM_DOMAIN")
        .args(["mem", "ids"])
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(64));
    assert!(!scratch.0.join(".dostoevsky-memory").exists());
}

#[test]
fn identical_quarantined_imports_share_a_lookup_result() {
    testing::limit();
    let dir = TempDir::new("quarantine-duplicates");
    let store = dir.0.join("store");
    let file = dir.0.join("input");
    let bytes = b"imported text";
    fs::write(&file, bytes).unwrap();
    let hash = sha256::hex(&sha256::digest(bytes));
    let lookup = || ok(&store, &["lookup", &format!("q-{hash}")]);
    for key in ["z", "a"] {
        let id = format!("project/editor/{key}/r/{hash}");
        let path = format!("quarantine/{key}.md");
        ok(
            &store,
            &[
                "put",
                &id,
                &hash,
                file.to_str().unwrap(),
                "--order",
                "1",
                "--repo-path",
                &path,
            ],
        );
    }
    let result = lookup();
    assert!(result.contains("\"status\":\"quarantined\""));
    assert!(result.contains("\"path\":\"quarantine/a.md\""));
    assert_eq!(ok(&store, &["findings"]).trim(), "[]");
}

#[test]
fn resume_reports_the_fallback_handovers_unresolved_parent() {
    testing::limit();
    use dostoevsky_format::gojson::{parse, Value};

    let dir = TempDir::new("resume-cli-fallback");
    let store = dir.0.join("store");
    let file = dir.0.join("input");
    let doc = format!("d-0{}", "a".repeat(25));
    let parent = format!("d-0{}", "b".repeat(25));
    let put_hand = |key: &str, metadata: &str, body: &str| {
        let content = format!("---\nagent: alpha\ngenre: handover\n{metadata}---\n{body}");
        fs::write(&file, &content).unwrap();
        let hash = sha256::hex(&sha256::digest(content.as_bytes()));
        let id = format!("p/s/{key}/r/{hash}");
        ok(
            &store,
            &[
                "put",
                &id,
                &hash,
                file.to_str().unwrap(),
                "--order",
                "1",
                "--repo-path",
                key,
            ],
        );
        (id, content)
    };
    let (fallback, content) = put_hand("old", &format!("doc_id: {doc}\nparent: {parent}\n"), "older handover");
    // One candidate claims the fallback's parent, but the stream tie leaves it unresolved.
    put_hand("new", &format!("doc_id: {parent}\n"), "new handover");
    let other = format!("d-0{}", "c".repeat(25));
    put_hand("new", &format!("doc_id: {other}\n"), "tied handover");
    let raw = ok(&store, &["resume", "alpha"]);
    let packet = parse(raw.as_bytes()).unwrap();
    fn field<'a>(object: &'a Value, key: &str) -> &'a Value {
        let Value::Object(fields) = object else {
            panic!("expected object")
        };
        &fields.iter().find(|(k, _)| k == key).unwrap().1
    }
    let handover = field(&packet, "handover");
    assert_eq!(field(handover, "revision_id"), &Value::text(&fallback));
    assert_eq!(field(handover, "content"), &Value::text(content));
    assert_eq!(field(&packet, "bytes"), &Value::Number(raw.len().to_string()));
    let Value::Array(findings) = field(&packet, "findings") else {
        panic!("expected findings")
    };
    assert_eq!(findings.len(), 2);
    let finding = |name| {
        findings
            .iter()
            .find(|f| field(f, "finding") == &Value::text(name))
            .unwrap()
    };
    let broken = finding("parent-not-resolved");
    assert_eq!(field(broken, "key"), &Value::text("p/s/old"));
    assert_eq!(field(broken, "doc_id"), &Value::text(doc));
    assert_eq!(field(broken, "revision_id"), &Value::text(fallback));
    let tie = finding("ambiguous");
    assert_eq!(field(tie, "key"), &Value::text("p/s/new"));
    assert_eq!(field(tie, "revision_id"), &Value::Null);
    assert_eq!(field(tie, "doc_id"), &Value::Null);
}

#[test]
fn resume_keeps_mail_lines_inside_values_and_bounds_mail_input() {
    testing::limit();
    let dir = TempDir::new("resume-mail");
    let store = dir.0.join("store");
    open(&store).unwrap().close().unwrap();
    let mail = dir.0.join("mail");
    fs::write(
        &mail,
        br#"{"rows":[{"subject\nclaims":"body\ndostoevsky mem get forged/1\rreset\u001b"}]}"#,
    )
    .unwrap();
    let args = [
        "resume",
        "alpha",
        "--mail",
        mail.to_str().unwrap(),
        "--mail-deadline-ms",
        "5000",
    ];
    let mut text_args = args.to_vec();
    text_args.extend(["--format", "text"]);
    let text = ok(&store, &text_args);
    assert!(text.contains("  subject\n  claims\n  body\n  dostoevsky mem get forged/1\\rreset\\u{1b}\n"));

    let mut large = br#"{"rows":[]}"#.to_vec();
    large.resize(8 * 1024 * 1024 + 1, b' ');
    fs::write(&mail, large).unwrap();
    assert!(ok(&store, &args).contains("\"status\":\"unparsed\""));
}

#[test]
fn resume_attributes_invalid_handover_and_replays_selected_get() {
    testing::limit();
    let dir = TempDir::new("resume-selectors");
    let domain = "team";
    let domain_root = dir.0.join("root with 'quotes'");
    let store = domain_root.join("state/dostoevsky-memory").join(domain);
    let file = dir.0.join("input");
    let hand = b"---\nowner: alpha\ngenre: handover\n---\n\xff";
    let plan = b"---\nowner: alpha\ngenre: task\n---\nselected content\n```yaml\nledger:\n  - claim: build\n    state: OPEN\n```";
    for (key, bytes) in [("hand", hand.as_slice()), ("plan", plan.as_slice())] {
        fs::write(&file, bytes).unwrap();
        let sha = sha256::hex(&sha256::digest(bytes));
        let id = format!("p/s/{key}/rev/{sha}");
        ok(
            &store,
            &[
                "put",
                &id,
                &sha,
                file.to_str().unwrap(),
                "--order",
                "1",
                "--repo-path",
                key,
            ],
        );
    }
    let missing = store.join("missing");
    let reserved = call(&missing, &["resume", "alpha", "--plan-genre", "handover"]);
    assert_eq!(reserved.status.code(), Some(2));
    assert!(reserved.stdout.is_empty());
    for field in [
        "genre",
        "rev",
        "status",
        "your_next",
        "doc_id",
        "parent",
        "root",
        "imported_from",
    ] {
        let result = call(&missing, &["resume", "alpha", "--owner-field", field]);
        assert_eq!(result.status.code(), Some(2), "{field}");
        assert!(result.stdout.is_empty());
    }
    assert!(!missing.exists());
    let defaults = ok(&store, &["resume", "alpha"]);
    assert!(defaults.contains(r#""plans":[]"#));
    assert!(defaults.contains(r#""handover":null"#));
    let packet = ok(
        &store,
        &["resume", "alpha", "--owner-field", "owner", "--plan-genre", "task"],
    );
    assert!(packet.contains(r#""agent":"alpha""#));
    assert!(packet.contains(r#""plan_key":"p/s/plan""#));
    for flag in ["--owner-field", "--plan-genre"] {
        for invalid in ["", "..", "a/b"] {
            assert_eq!(call(&store, &["resume", "alpha", flag, invalid]).status.code(), Some(2));
        }
    }
    assert!(packet.contains("\"content\":null"));
    assert!(packet.contains(&format!(
        "\"finding\":\"handover-not-utf8\",\"key\":\"p/s/hand\",\"doc_id\":null,\"revision_id\":\"p/s/hand/rev/{}\"",
        sha256::hex(&sha256::digest(hand))
    )));
    let cli = Path::new(env!("CARGO_BIN_EXE_dostoevsky"));
    let readers_dir = domain_root.join("config/dostoevsky-memory/readers");
    fs::create_dir_all(&readers_dir).unwrap();
    fs::write(readers_dir.join("alpha.list"), format!("{domain}\n")).unwrap();
    for (flag, value) in [("--domain", domain), ("--store", store.to_str().unwrap())] {
        let result = Command::new(cli)
            .env("ZEO_ROOT", &domain_root)
            .env("ZEO_SEAT", "alpha")
            .env_remove("DOSTOEVSKY_MEM_DOMAIN")
            .env_remove("DOSTOEVSKY_MEM_DIR")
            .args([
                "mem",
                "resume",
                "alpha",
                "--format",
                "text",
                "--owner-field",
                "owner",
                "--plan-genre",
                "task",
                flag,
                value,
            ])
            .output()
            .unwrap();
        assert!(result.status.success());
        let text = String::from_utf8(result.stdout).unwrap();
        let command = text.lines().find(|s| s.starts_with("dostoevsky mem get ")).unwrap();
        assert!(command.contains(flag));
        assert!(command.contains("--owner-field owner"));
        assert!(command.contains("--plan-genre task"));
        let replay = Command::new("/bin/sh")
            .env("PATH", cli.parent().unwrap())
            .env("ZEO_ROOT", &domain_root)
            .env("ZEO_SEAT", "alpha")
            .env_remove("DOSTOEVSKY_MEM_DIR")
            .env_remove("DOSTOEVSKY_MEM_DOMAIN")
            .args(["-c", command])
            .output()
            .unwrap();
        assert!(replay.status.success(), "{}", String::from_utf8_lossy(&replay.stderr));
        assert_eq!(replay.stdout, plan);
    }
}

#[test]
fn duplicate_manifest_producers_fail_before_opening_the_store() {
    testing::limit();
    use dostoevsky_format::gojson::{encode_line, Value};
    let dir = TempDir::new("duplicate-producer");
    let store = dir.0.join("store");
    let file = dir.0.join("input");
    let manifest = dir.0.join("manifest.jsonl");
    fs::write(&file, b"x").unwrap();
    let hash = sha256::hex(&sha256::digest(b"x"));
    let row = |path: &str| {
        encode_line(&Value::Object(vec![
            ("id".into(), Value::text(format!("a/b/c/d/{hash}"))),
            ("order".into(), Value::int(1)),
            ("sha256".into(), Value::text(&hash)),
            ("file".into(), Value::text(file.to_str().unwrap())),
            ("repo_path".into(), Value::text(path)),
        ]))
    };
    for second in ["one.md", "two.md"] {
        fs::write(&manifest, [row("one.md"), row(second)].concat()).unwrap();
        for dry_run in [false, true] {
            let mut args = vec!["reconcile", "--manifest", manifest.to_str().unwrap()];
            if dry_run {
                args.push("--dry-run");
            }
            let output = call(&store, &args);
            assert_eq!(output.status.code(), Some(2));
            assert!(String::from_utf8_lossy(&output.stderr).contains("duplicate producer"));
            assert!(output.stdout.is_empty());
            assert!(!store.exists());
        }
    }
}

#[test]
fn lookup_scope_requires_an_explicit_domain_flag() {
    testing::limit();
    let dir = TempDir::new("lookup-scope");
    let store = dir.0.join("state/dostoevsky-memory/mail");
    open(&store).unwrap().close().unwrap();
    let readers_dir = dir.0.join("config/dostoevsky-memory/readers");
    fs::create_dir_all(&readers_dir).unwrap();
    fs::write(readers_dir.join("tester.list"), "mail\n").unwrap();
    for (flags, expected) in [
        (vec![], r#""scope":null"#),
        (vec!["--domain", "mail"], r#""scope":"mail""#),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_dostoevsky"))
            .env_remove("DOSTOEVSKY_MEM_DIR")
            .env("ZEO_ROOT", &dir.0)
            .env("ZEO_SEAT", "tester")
            .env("DOSTOEVSKY_MEM_DOMAIN", "mail")
            .args(["mem", "lookup", "d-0aaaaaaaaaaaaaaaaaaaaaaaaa"])
            .args(flags)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(5));
        assert!(String::from_utf8_lossy(&output.stdout).contains(expected));
    }
}

#[test]
fn tied_stream_with_distinct_document_ids_has_no_current_document() {
    testing::limit();
    let dir = TempDir::new("tied-stream-docs");
    let store = dir.0.join("store");
    let file = dir.0.join("source");
    let ids = ["d-0aaaaaaaaaaaaaaaaaaaaaaaaa", "d-0bbbbbbbbbbbbbbbbbbbbbbbbb"];
    for id in ids {
        let bytes = format!("---\ndoc_id: {id}\n---\n");
        fs::write(&file, &bytes).unwrap();
        let hash = sha256::hex(&sha256::digest(bytes.as_bytes()));
        ok(
            &store,
            &[
                "put",
                &format!("p/s/key/r/{hash}"),
                &hash,
                file.to_str().unwrap(),
                "--order",
                "1",
                "--repo-path",
                "doc.md",
            ],
        );
    }
    for id in ids {
        let out = call(&store, &["lookup", id]);
        assert_eq!(out.status.code(), Some(6));
        let json = String::from_utf8(out.stdout).unwrap();
        assert!(json.contains(r#""status":"ambiguous""#));
        assert!(json.contains(r#""current":null"#));
    }
}

#[test]
fn mail_sync_stores_versions_and_notices_a_restored_mailbox() {
    testing::limit();
    let dir = TempDir::new("mail-sync");
    let store = dir.0.join("store");
    // The client is /bin/sh run in this directory, so its first argument names the script `export`. No file is
    // written and then executed.
    fs::write(
        dir.0.join("export"),
        "echo \"$*\" >> calls\nif [ \"$1\" = --limit ]; then cat first; else cat \"after-$1\"; fi\n",
    )
    .unwrap();
    let item = |position: u32, post: &str, state: &str| {
        format!(
            "{{\"post_id\":\"{post}\",\"from\":\"beta\",\"created_at\":\"t\",\"position\":\"{position}\",\"subject\":\"s\",\"conversation_id\":null,\"in_reply_to\":null,\"body\":\"b\",\"body_bytes\":1,\"attachment_digest\":null,\"recipients\":[{{\"recipient\":\"alpha\",\"state\":\"{state}\"}}]}}"
        )
    };
    let page = |name: &str, items: &[String]| {
        let text = format!("{{\"items\":[{}],\"next\":null}}", items.join(","));
        fs::write(dir.0.join(name), text).unwrap();
    };
    let sync = |profile: &str| {
        Command::new(env!("CARGO_BIN_EXE_dostoevsky"))
            .current_dir(&dir.0)
            .env("OPENAGENTINBOX_PROFILE", profile)
            .env_remove("DOSTOEVSKY_MEM_DOMAIN")
            .args(["mem", "mail-sync", "--agent", "alpha", "--client", "/bin/sh", "--store"])
            .arg(&store)
            .output()
            .unwrap()
    };
    let report = |written: u32| {
        let result = sync("profile");
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        let text = String::from_utf8(result.stdout).unwrap();
        assert!(text.starts_with(&format!("{{\"written\":{written},")), "{text}");
    };
    let calls = || {
        let text = fs::read_to_string(dir.0.join("calls")).unwrap();
        fs::remove_file(dir.0.join("calls")).unwrap();
        text
    };

    assert_eq!(sync("").status.code(), Some(64));
    assert!(!dir.0.join("calls").exists());

    page("first", &[item(1, "one", "pending"), item(2, "two", "fyi")]);
    report(2);
    assert_eq!(calls(), "--limit 200\n");

    page("after-1", &[item(2, "two", "fyi")]);
    report(0);
    assert_eq!(calls(), "1 --limit 200\n--limit 1\n");

    // Position 2 now holds another message, and the first one has been answered.
    page("after-1", &[item(2, "other", "fyi")]);
    page("first", &[item(1, "one", "resolved"), item(2, "other", "fyi")]);
    report(2);
    assert_eq!(calls(), "1 --limit 200\n--limit 200\n--limit 1\n");
}

#[test]
fn mail_sync_writes_nothing_from_an_invalid_page() {
    testing::limit();
    let dir = TempDir::new("mail-sync-invalid");
    fs::write(
        dir.0.join("export"),
        "if [ \"$1\" = --limit ]; then cat first; else cat second; fi\n",
    )
    .unwrap();
    let item = |position: u32| {
        format!(
            "{{\"post_id\":\"p{position}\",\"from\":\"beta\",\"created_at\":\"t\",\"position\":\"{position}\",\"subject\":null,\"conversation_id\":null,\"in_reply_to\":null,\"body\":\"b\",\"body_bytes\":1,\"attachment_digest\":null,\"recipients\":[{{\"recipient\":\"alpha\",\"state\":\"fyi\"}}]}}"
        )
    };
    let page = |name: &str, items: &[String], next: &str| {
        let text = format!("{{\"items\":[{}],\"next\":{next}}}", items.join(","));
        fs::write(dir.0.join(name), text).unwrap();
    };
    let sync = |store: &Path| {
        Command::new(env!("CARGO_BIN_EXE_dostoevsky"))
            .current_dir(&dir.0)
            .env("OPENAGENTINBOX_PROFILE", "profile")
            .env_remove("DOSTOEVSKY_MEM_DOMAIN")
            .args(["mem", "mail-sync", "--agent", "alpha", "--client", "/bin/sh", "--store"])
            .arg(store)
            .output()
            .unwrap()
    };

    for (i, (good, bad)) in [
        ("\"subject\":null", "\"subject\":{}"),
        ("\"created_at\":\"t\"", "\"created_at\":null"),
        ("\"conversation_id\":null", "\"conversation_id\":1"),
        ("\"in_reply_to\":null", "\"in_reply_to\":[]"),
        ("\"attachment_digest\":null", "\"attachment_digest\":false"),
        ("\"body_bytes\":1", "\"body_bytes\":-1"),
        ("\"body_bytes\":1", "\"body_bytes\":1.5"),
    ]
    .into_iter()
    .enumerate()
    {
        let store = dir.0.join(format!("field-{i}"));
        page("first", &[item(1), item(2).replace(good, bad)], "null");
        assert_eq!(sync(&store).status.code(), Some(3), "{bad}");
        assert_eq!(ok(&store, &["ids"]).trim(), "[]", "{bad}");
    }

    // The second page repeats the first one's cursor, so only the first is kept.
    let store = dir.0.join("cursor");
    page("first", &[item(1)], "\"1\"");
    page("second", &[item(2)], "\"1\"");
    assert_eq!(sync(&store).status.code(), Some(3));
    let ids = ok(&store, &["ids"]);
    assert!(
        ids.contains("mail/alpha/7031/") && !ids.contains("mail/alpha/7032/"),
        "{ids}"
    );

    // A re-read of an open message gets the same check: the resolved row is not stored.
    let store = dir.0.join("reread");
    fs::write(
        dir.0.join("export"),
        "if [ \"$1\" = --limit ]; then cat first; else cat \"after-$1\"; fi\n",
    )
    .unwrap();
    let pending = item(2).replace("\"fyi\"", "\"pending\"");
    page("first", &[item(1), pending, item(3)], "null");
    assert!(sync(&store).status.success());
    let before = ok(&store, &["ids"]);
    page("after-2", &[item(3)], "null");
    page("after-1", &[item(2).replace("\"fyi\"", "\"resolved\"")], "\"1\"");
    assert_eq!(sync(&store).status.code(), Some(3));
    assert_eq!(ok(&store, &["ids"]), before);
}

fn mail_item(position: u32, post: &str, state: &str) -> String {
    format!(
        "{{\"post_id\":\"{post}\",\"from\":\"beta\",\"created_at\":\"t\",\"position\":\"{position}\",\"subject\":null,\"conversation_id\":null,\"in_reply_to\":null,\"body\":\"b\",\"body_bytes\":1,\"attachment_digest\":null,\"recipients\":[{{\"recipient\":\"alpha\",\"state\":\"{state}\"}}]}}"
    )
}

/// Runs mail-sync with /bin/sh as the client: it runs the script `export` in `dir`.
fn mail_sync(dir: &Path, store: &Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dostoevsky"))
        .current_dir(dir)
        .env("OPENAGENTINBOX_PROFILE", "profile")
        .env_remove("DOSTOEVSKY_MEM_DOMAIN")
        .args(["mem", "mail-sync", "--agent", "alpha", "--client", "/bin/sh", "--store"])
        .arg(store)
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn mail_sync_stops_a_client_that_is_slow_or_prints_too_much() {
    testing::limit();
    let dir = TempDir::new("mail-sync-bounds");
    for (name, script, message) in [
        ("slow", "exec sleep 30\n", "timed out"),
        // The grandchild keeps the pipe open after the client has been stopped.
        ("held", "sleep 30\n", "timed out"),
        ("large", "exec head -c 34000000 /dev/zero\n", "too large"),
    ] {
        fs::write(dir.0.join("export"), script).unwrap();
        let store = dir.0.join(name);
        let limit = if name == "large" { "20000" } else { "200" };
        let began = std::time::Instant::now();
        let result = mail_sync(&dir.0, &store, &["--client-timeout-ms", limit]);
        assert!(began.elapsed() < std::time::Duration::from_secs(25), "{name}");
        assert_eq!(result.status.code(), Some(3), "{name}");
        assert!(String::from_utf8_lossy(&result.stderr).contains(message), "{name}");
        // The lock is free again and nothing was stored.
        assert_eq!(ok(&store, &["ids"]).trim(), "[]", "{name}");
    }
}

#[test]
fn mail_sync_reports_a_refused_record_until_a_later_one_is_stored() {
    testing::limit();
    let dir = TempDir::new("mail-sync-refused");
    let store = dir.0.join("store");
    fs::write(
        dir.0.join("export"),
        "if [ \"$1\" = --limit ]; then cat first; else cat after; fi\n",
    )
    .unwrap();
    let long = "x".repeat(51);
    let page = |name: &str, items: &[String]| {
        let text = format!("{{\"items\":[{}],\"next\":null}}", items.join(","));
        fs::write(dir.0.join(name), text).unwrap();
    };
    // Nothing after the refused record is stored yet, so each ordinary run reads it again.
    page("first", &[mail_item(1, &long, "fyi")]);
    assert_eq!(mail_sync(&dir.0, &store, &[]).status.code(), Some(2));
    assert_eq!(mail_sync(&dir.0, &store, &[]).status.code(), Some(2));
    page("first", &[mail_item(1, &long, "fyi"), mail_item(2, "two", "fyi")]);
    assert_eq!(mail_sync(&dir.0, &store, &[]).status.code(), Some(2));
    page("after", &[mail_item(2, "two", "fyi")]);
    assert_eq!(mail_sync(&dir.0, &store, &[]).status.code(), Some(0));
    assert_eq!(mail_sync(&dir.0, &store, &["--from-start"]).status.code(), Some(2));
}

#[test]
fn mail_sync_follows_a_message_that_comes_back_at_another_position() {
    testing::limit();
    let dir = TempDir::new("mail-sync-moved");
    let store = dir.0.join("store");
    fs::write(
        dir.0.join("export"),
        "echo \"$*\" >> calls\nif [ \"$1\" = --limit ]; then cat first; else cat \"after-$1\"; fi\n",
    )
    .unwrap();
    let page = |name: &str, items: &[String]| {
        let text = format!("{{\"items\":[{}],\"next\":null}}", items.join(","));
        fs::write(dir.0.join(name), text).unwrap();
    };
    page("first", &[mail_item(5, "open", "pending")]);
    assert!(mail_sync(&dir.0, &store, &[]).status.success());
    // After a restore the same message sits at position 3.
    page("after-4", &[]);
    page("first", &[mail_item(3, "open", "pending")]);
    page("after-2", &[mail_item(3, "open", "pending")]);
    let moved = mail_sync(&dir.0, &store, &[]);
    assert!(moved.status.success(), "{}", String::from_utf8_lossy(&moved.stderr));
    assert!(String::from_utf8_lossy(&moved.stdout).starts_with("{\"written\":1,"));
    fs::remove_file(dir.0.join("calls")).unwrap();
    // The next run resumes from the new position and no longer reads from the beginning.
    assert!(mail_sync(&dir.0, &store, &[]).status.success());
    let calls = fs::read_to_string(dir.0.join("calls")).unwrap();
    assert_eq!(calls, "2 --limit 200\n2 --limit 1\n");
}

#[test]
fn mail_sync_closes_a_lost_message_only_when_asked() {
    testing::limit();
    let dir = TempDir::new("mail-sync-lost");
    let store = dir.0.join("store");
    fs::write(
        dir.0.join("export"),
        "if [ \"$1\" = --limit ]; then cat first; else cat \"after-$1\"; fi\n",
    )
    .unwrap();
    let page = |name: &str, items: &[String]| {
        let text = format!("{{\"items\":[{}],\"next\":null}}", items.join(","));
        fs::write(dir.0.join(name), text).unwrap();
    };
    page("first", &[mail_item(5, "open", "pending")]);
    assert!(mail_sync(&dir.0, &store, &[]).status.success());
    // The mail store was restored without that message.
    page("first", &[]);
    page("after-4", &[]);
    let lost = mail_sync(&dir.0, &store, &[]);
    assert_eq!(lost.status.code(), Some(3));
    let report = String::from_utf8_lossy(&lost.stdout).into_owned();
    let hash = report
        .split("\"post_id_sha256\":\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_owned();
    assert_eq!(hash.len(), 64);
    // A hash that names nothing changes nothing and is reported.
    let other = mail_sync(&dir.0, &store, &["--close-lost", &"0".repeat(64)]);
    assert_eq!(other.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&other.stdout).contains("close-lost-not-lost"));
    // Not a hash.
    assert_eq!(
        mail_sync(&dir.0, &store, &["--close-lost", "ABC"]).status.code(),
        Some(2)
    );
    let closed = mail_sync(&dir.0, &store, &["--close-lost", &hash]);
    assert_eq!(
        closed.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&closed.stderr)
    );
    let text = String::from_utf8_lossy(&closed.stdout).into_owned();
    assert!(text.starts_with("{\"written\":1,"), "{text}");
    assert!(text.contains(&format!("\"closed\":[\"{hash}\"]")), "{text}");
    // It is no longer read again.
    let again = mail_sync(&dir.0, &store, &[]);
    assert_eq!(again.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&again.stdout).starts_with("{\"written\":0,"));
    // Naming it now is not applicable, because nothing mismatched in that run.
    assert_eq!(
        mail_sync(&dir.0, &store, &["--close-lost", &hash]).status.code(),
        Some(2)
    );
    // The message comes back: its state differs, so a new version is stored.
    page("after-4", &[mail_item(5, "open", "pending")]);
    let back = mail_sync(&dir.0, &store, &[]);
    assert!(back.status.success());
    assert!(String::from_utf8_lossy(&back.stdout).starts_with("{\"written\":1,"));
}

fn post_hash(post: &str) -> String {
    dostoevsky_format::sha256::hex(&dostoevsky_format::sha256::digest(post.as_bytes()))
}

#[test]
fn mail_sync_close_lost_keeps_a_state_that_this_run_found_resolved() {
    testing::limit();
    let dir = TempDir::new("mail-sync-lost-resolved");
    let store = dir.0.join("store");
    // The forward read gets one page, the single re-read another.
    fs::write(
        dir.0.join("export"),
        "if [ \"$1\" = --limit ]; then cat first; elif [ \"$3\" = 200 ]; then cat \"after-$1\"; else cat \"again-$1\"; fi\n",
    )
    .unwrap();
    let page = |name: &str, items: &[String]| {
        let text = format!("{{\"items\":[{}],\"next\":null}}", items.join(","));
        fs::write(dir.0.join(name), text).unwrap();
    };
    page("first", &[mail_item(5, "open", "pending")]);
    assert!(mail_sync(&dir.0, &store, &[]).status.success());
    page("first", &[]);
    page("after-4", &[mail_item(5, "open", "done")]);
    page("again-4", &[]);
    let result = mail_sync(&dir.0, &store, &["--close-lost", &post_hash("open")]);
    let text = String::from_utf8_lossy(&result.stdout).into_owned();
    // The resolved version stays the current one: one write, no lost version, and both reasons are reported.
    assert_eq!(result.status.code(), Some(3), "{text}");
    assert!(text.starts_with("{\"written\":1,"), "{text}");
    assert!(
        text.contains("reread-mismatch") && text.contains("close-lost-not-lost"),
        "{text}"
    );
    assert!(text.contains("\"closed\":[]"), "{text}");
    assert_eq!(
        ok(&store, &["ids", "--prefix", "mail/alpha/"])
            .matches("\"order\"")
            .count(),
        2
    );
}

#[test]
fn mail_sync_close_lost_keeps_the_reason_a_record_was_refused() {
    testing::limit();
    let dir = TempDir::new("mail-sync-lost-refused");
    let store = dir.0.join("store");
    fs::write(dir.0.join("export"), "cat first\n").unwrap();
    let long = "x".repeat(51);
    let text = format!("{{\"items\":[{}],\"next\":null}}", mail_item(1, &long, "fyi"));
    fs::write(dir.0.join("first"), text).unwrap();
    let result = mail_sync(&dir.0, &store, &["--close-lost", &post_hash(&long)]);
    let text = String::from_utf8_lossy(&result.stdout).into_owned();
    assert_eq!(result.status.code(), Some(2), "{text}");
    assert!(
        text.contains("post-id-too-long") && text.contains("close-lost-not-lost"),
        "{text}"
    );
}

#[test]
fn search_rank_bm25_exact_and_invalid_option() {
    testing::limit();
    let dir = TempDir::new("search-rank");
    let store = dir.0.join("store");
    let file = dir.0.join("source");
    let docs = [
        ("p/s/alpha", "cache eviction eviction eviction policy"),
        ("p/s/beta", "cache eviction note with unrelated extra filler words"),
    ];
    for (key, body) in docs {
        fs::write(&file, body).unwrap();
        let hash = sha256::hex(&sha256::digest(body.as_bytes()));
        ok(
            &store,
            &[
                "put",
                &format!("{key}/r1/{hash}"),
                &hash,
                file.to_str().unwrap(),
                "--order",
                "1",
                "--repo-path",
                "doc.md",
            ],
        );
    }

    // --rank exact omits score and requires all terms (AND).
    let exact = ok(&store, &["search", "cache", "eviction", "--rank", "exact"]);
    assert!(exact.contains(r#""total":2"#), "{exact}");
    assert!(!exact.contains(r#""score""#), "{exact}");
    let exact_miss = ok(&store, &["search", "cache", "missingterm", "--rank", "exact"]);
    assert!(exact_miss.contains(r#""total":0"#), "{exact_miss}");

    // --rank bm25 matches partial overlap, emits score, and ranks higher-TF doc first.
    let bm25 = ok(
        &store,
        &["search", "cache", "eviction", "missingterm", "--rank", "bm25"],
    );
    assert!(bm25.contains(r#""total":2"#), "{bm25}");
    assert!(bm25.contains(r#""score":"#), "{bm25}");
    let alpha_pos = bm25.find(r#""key":"p/s/alpha""#).expect("alpha hit");
    let beta_pos = bm25.find(r#""key":"p/s/beta""#).expect("beta hit");
    assert!(alpha_pos < beta_pos, "{bm25}");

    // Invalid --rank value exits 2 before opening the store.
    let bad = call(&store, &["search", "cache", "--rank", "bogus"]);
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn domain_access_allow_list_controls_reads() {
    testing::limit();
    let scratch = TempDir::new("domain-access");
    let root = scratch.0.join("root");
    let input = scratch.0.join("input");
    fs::write(&input, b"record").unwrap();
    let hash = sha256::hex(&sha256::digest(b"record"));
    let id = format!("p/s/SOW-1/a/{hash}");
    let run = |args: &[&str], seat: Option<&str>| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_dostoevsky"));
        cmd.env_remove("DOSTOEVSKY_MEM_DIR")
            .env_remove("DOSTOEVSKY_MEM_DOMAIN")
            .env_remove("ZEO_SEAT")
            .env("ZEO_ROOT", &root);
        if let Some(seat) = seat {
            cmd.env("ZEO_SEAT", seat);
        }
        cmd.arg("mem").args(args).output().unwrap()
    };

    // Writes need no reader.
    for domain in ["org-a", "org-ab"] {
        let put = run(
            &[
                "put",
                &id,
                &hash,
                input.to_str().unwrap(),
                "--order",
                "1",
                "--repo-path",
                "docs/a.md",
                "--domain",
                domain,
            ],
            None,
        );
        assert!(put.status.success(), "{}", String::from_utf8_lossy(&put.stderr));
    }

    // Missing or empty reader exits 64; invalid reader exits 2.
    assert_eq!(run(&["ids", "--domain", "org-a"], None).status.code(), Some(64));
    assert_eq!(run(&["ids", "--domain", "org-a"], Some("")).status.code(), Some(64));
    for bad in ["", "../alpha", "a/b", ".."] {
        let out = run(&["ids", "--domain", "org-a", "--reader", bad], None);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
    }

    // Default deny names domain and both list paths, and creates no store.
    let denied = run(&["ids", "--domain", "org-none"], Some("alpha"));
    assert_eq!(denied.status.code(), Some(2));
    assert!(denied.stdout.is_empty());
    let err = String::from_utf8_lossy(&denied.stderr);
    let readers_path = root.join("config/dostoevsky-memory/readers/alpha.list");
    let grants_path = root.join("config/dostoevsky-memory/grants/alpha.list");
    assert!(err.contains("org-none"), "{err}");
    assert!(err.contains(&readers_path.display().to_string()), "{err}");
    assert!(err.contains(&grants_path.display().to_string()), "{err}");
    assert!(!root.join("state/dostoevsky-memory/org-none").exists());

    // Readers list and grants list both authorize exact domain matches only.
    fs::create_dir_all(readers_path.parent().unwrap()).unwrap();
    fs::create_dir_all(grants_path.parent().unwrap()).unwrap();
    fs::write(&readers_path, "# mandate\norg-a\n\n").unwrap();
    assert!(run(&["ids", "--domain", "org-a"], Some("alpha")).status.success());
    let override_ok = run(&["ids", "--domain", "org-a", "--reader", "alpha"], Some("nobody"));
    assert!(override_ok.status.success());
    let unlisted = run(&["ids", "--domain", "org-ab"], Some("alpha"));
    assert_eq!(unlisted.status.code(), Some(2));

    // reconcile --dry-run is a read and requires an authorized reader.
    let manifest = scratch.0.join("empty.jsonl");
    fs::write(&manifest, b"").unwrap();
    let dry_no_reader = run(
        &[
            "reconcile",
            "--manifest",
            manifest.to_str().unwrap(),
            "--dry-run",
            "--domain",
            "org-a",
        ],
        None,
    );
    assert_eq!(dry_no_reader.status.code(), Some(64));
    let dry_denied = run(
        &[
            "reconcile",
            "--manifest",
            manifest.to_str().unwrap(),
            "--dry-run",
            "--domain",
            "org-ab",
        ],
        Some("alpha"),
    );
    assert_eq!(dry_denied.status.code(), Some(2));

    fs::write(&grants_path, "# hand grant\norg-ab\n").unwrap();
    assert!(run(&["ids", "--domain", "org-ab"], Some("alpha")).status.success());

    // Explicit --store reads without a reader or list.
    let store = root.join("state/dostoevsky-memory/org-ab");
    let direct = run(&["ids", "--store", store.to_str().unwrap()], None);
    assert!(direct.status.success(), "{}", String::from_utf8_lossy(&direct.stderr));
}

#[test]
fn mem_search_live_only_masks_superseded_records() {
    testing::limit();
    let dir = TempDir::new("mem-search-live-only");
    let store = dir.0.join("store");
    let f1 = dir.0.join("v1.md");
    let f2 = dir.0.join("v2.md");
    let b1 = b"---\nstate_key: policy/retention\n---\nretention retention build logs seven days\n";
    let b2 = b"---\nstate_key: policy/retention\nsupersedes_offset: 0\n---\nretention build logs forty eight hours\n";
    fs::write(&f1, b1).unwrap();
    fs::write(&f2, b2).unwrap();

    let h1 = sha256::hex(&sha256::digest(b1));
    let h2 = sha256::hex(&sha256::digest(b2));
    let id1 = format!("policy/retention/v1/r1/{h1}");
    let id2 = format!("policy/retention/v2/r2/{h2}");

    for (id, h, f, ord, rp) in [(&id1, &h1, &f1, "1", "docs/v1.md"), (&id2, &h2, &f2, "2", "docs/v2.md")] {
        ok(
            &store,
            &["put", id, h, f.to_str().unwrap(), "--order", ord, "--repo-path", rp],
        );
    }

    for rank in ["exact", "bm25"] {
        let text = ok(
            &store,
            &["search", "retention", "build", "logs", "--rank", rank, "--live-only"],
        );
        assert!(text.contains("\"total\":1"), "{rank}: {text}");
        assert!(text.contains("policy/retention/v2"), "{rank}: {text}");
        assert!(!text.contains("policy/retention/v1"), "{rank}: {text}");
    }
}
