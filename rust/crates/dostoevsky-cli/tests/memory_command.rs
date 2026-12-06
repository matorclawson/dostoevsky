use dostoevsky_format::sha256;
use dostoevsky_memory::{current, ids, open, Current};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn call(store: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dostoevsky"))

        .arg("mem")
        .args(args).arg("--store").arg(store)
        .output()
        .unwrap()
}

fn ok(store: &Path, args: &[&str]) -> String {
    let output = call(store, args);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn retry_restart_and_divergent_versions() {
    let dir = std::env::temp_dir().join(format!("memory-command-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let store = dir.join("store");
    assert_eq!(ok(&store, &["ids"]), "[]\n");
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
                order, "--repo-path", "docs/memory.md",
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
        let record = node.read(&Default::default(), &dostoevsky_core::node::Partition::new("memory", 0), 0, false).unwrap();
        assert_eq!(record.key, key);
        assert_eq!(dostoevsky_memory::stored_content(record.value.get().unwrap()), Some(("docs/memory.md", b"A".as_slice())));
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
            "1", "--repo-path", "docs/memory.md",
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
            "11", "--repo-path", "docs/memory.md",
        ],
    );
    assert_eq!(mismatch.status.code(), Some(2));
    assert_eq!(ok(&store, &["ids"]), format!("[{expected}]\n"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rejects_non_relative_repo_paths_without_publishing() {
    let dir = std::env::temp_dir().join(format!("memory-repo-path-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let store = dir.join("store");
    let file = dir.join("source");
    let bytes = b"version\0with binary data";
    fs::write(&file, bytes).unwrap();
    let hash = sha256::hex(&sha256::digest(bytes));
    let id = format!("project/editor/SOW-2/a/{hash}");
    let put = |path: &str| {
        call(&store, &["put", &id, &hash, file.to_str().unwrap(), "--order", "1", "--repo-path", path])
    };
    for path in ["", "/root.md", "../escape.md", "docs/./note.md", "docs//note.md", "docs/"] {
        let output = put(path);
        assert_eq!(output.status.code(), Some(2), "path {path:?}");
        assert!(output.stdout.is_empty());
    }
    assert_eq!(ok(&store, &["ids"]), "[]\n");
    assert!(put("docs/first version.md").status.success());
    let node = open(&store).unwrap();
    let record = node.read(&Default::default(), &dostoevsky_core::node::Partition::new("memory", 0), 0, false).unwrap();
    assert_eq!(dostoevsky_memory::stored_content(record.value.get().unwrap()), Some(("docs/first version.md", bytes.as_slice())));
    node.close().unwrap();
    fs::remove_dir_all(dir).unwrap();
}
