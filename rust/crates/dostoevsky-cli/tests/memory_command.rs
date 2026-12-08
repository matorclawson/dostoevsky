#[path = "../../../tests/support/temp_dir.rs"]
mod temp_dir;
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
    use dostoevsky_format::gojson::{encode_line, parse, Value};
    let dir = TempDir::new("reconcile-recorded");
    let store = dir.0.join("store");
    let file = dir.0.join("input");
    let manifest = dir.0.join("manifest.jsonl");
    fs::write(&file, b"one").unwrap();
    let hash = sha256::hex(&sha256::digest(b"one"));
    let id = format!("project/editor/SOW-1/a/{hash}");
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
    let dir = TempDir::new("snapshot-token");
    let store = dir.0.join("store");
    open(&store).unwrap().close().unwrap();
    assert_eq!(ok(&store, &["snapshot"]), format!("0:{}\n", "0".repeat(64)));
    let file = dir.0.join("input");
    let bytes = b"binary\0data";
    fs::write(&file, bytes).unwrap();
    let hash = sha256::hex(&sha256::digest(bytes));
    let id = format!("project/editor/SOW-1/a/{hash}");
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
            "1:cc395bb98ddd971785767d2f71922ca6f286f8d7349b6e7942ba4e4e96db0443\n"
        );
    }
}

#[test]
fn put_validates_inputs_before_opening_the_store() {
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
    let id = format!("project/editor/SOW-1/a/{hash}");
    let wrong_id = format!("project/editor/SOW-1/a/{wrong}");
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
    let scratch = TempDir::new("read-existing");
    let absent = scratch.0.join("absent");
    let empty = scratch.0.join("empty");
    let unrelated = scratch.0.join("unrelated");
    fs::create_dir(&empty).unwrap();
    fs::create_dir(&unrelated).unwrap();
    fs::write(unrelated.join("notes"), b"original").unwrap();
    let producer = format!("project/editor/SOW-1/a/{}/1", "0".repeat(64));
    for store in [&absent, &empty, &unrelated] {
        for args in [
            &["ids"][..],
            &["get", &producer],
            &["chain", "project/editor/SOW-1"],
            &["current", "project/editor/SOW-1"],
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
    let scratch = TempDir::new("memory-command");
    let dir = &scratch.0;
    let store = dir.join("store");
    let hashes = [b"A", b"B"].map(|bytes| sha256::hex(&sha256::digest(bytes)));
    let key = "project/editor/SOW-1";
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
    let scratch = TempDir::new("memory-repo-path");
    let dir = &scratch.0;
    let store = dir.join("store");
    let file = dir.join("source");
    let bytes = b"version\0with binary data";
    fs::write(&file, bytes).unwrap();
    let hash = sha256::hex(&sha256::digest(bytes));
    let key = "mail/seat/abc123";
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
fn duplicate_manifest_producers_fail_before_opening_the_store() {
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
    let dir = TempDir::new("lookup-scope");
    let store = dir.0.join("state/dostoevsky-memory/mail");
    open(&store).unwrap().close().unwrap();
    for (flags, expected) in [
        (vec![], r#""scope":null"#),
        (vec!["--domain", "mail"], r#""scope":"mail""#),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_dostoevsky"))
            .env_remove("DOSTOEVSKY_MEM_DIR")
            .env("ZEO_ROOT", &dir.0)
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
