//! The two offline tools end with Go's statuses and say what Go's say. `scripts/cli_compare.py` runs each next to
//! Go's over a few hundred command lines; this holds the edges that need no store.

#[path = "../test-support/core_testing.rs"]
mod testing;

use dostoevsky_cli::{repair_tool, storage_tool};
use dostoevsky_core::node::{Config, Context, Message, Node};
use dostoevsky_format::gobind::Slice;

fn words(args: &[&str]) -> Vec<std::ffi::OsString> {
    args.iter().map(std::ffi::OsString::from).collect()
}

fn tool() -> &'static std::ffi::OsStr {
    std::ffi::OsStr::new("tool")
}

#[test]
fn the_repair_tool_asks_for_a_directory_and_ends_with_two() {
    testing::limit();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(repair_tool::run(&[], &mut out, &mut err), 2);
    assert!(out.is_empty());
    assert_eq!(
        String::from_utf8(err).unwrap(),
        "usage: dostoevsky repair -data DIR [-repair [-discard-later-frames] | -upgrade]\n"
    );
}

#[test]
fn the_storage_tool_ends_with_nought_for_help_two_for_a_flag_and_one_otherwise() {
    testing::limit();
    let mut err = Vec::new();
    assert_eq!(storage_tool::run(tool(), &words(&["-h"]), &mut err), 0);
    assert!(String::from_utf8(err)
        .unwrap()
        .starts_with("Usage of tool:\n  -config string\n"));

    let mut err = Vec::new();
    assert_eq!(storage_tool::run(tool(), &words(&["-mode"]), &mut err), 2);
    assert!(String::from_utf8(err)
        .unwrap()
        .starts_with("flag needs an argument: -mode\nUsage of tool:\n"));

    let mut err = Vec::new();
    assert_eq!(storage_tool::run(tool(), &[], &mut err), 1);
    assert_eq!(
        String::from_utf8(err).unwrap(),
        "supply -mode, -data, -config and a new -dest for migrate or backup\n"
    );
}

/// Not in Go's tool: `-mode migrate-format` makes a segmented store a version 4 store where it lies, says nothing
/// when it is done, and finds nothing to do the second time.
#[test]
fn the_storage_tool_makes_a_segmented_store_a_version_4_store() {
    testing::limit();
    let top = std::env::temp_dir().join(format!("dostoevsky-tool-format-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    let dir = top.join("store");
    let data = dir.to_str().unwrap();
    let run = |args: &[&str]| {
        let mut err = Vec::new();
        let status = storage_tool::run(tool(), &words(args), &mut err);
        (status, String::from_utf8(err).unwrap())
    };
    let (status, said) = run(&["-mode", "migrate-format", "-data", data]);
    assert!(
        status == 1 && said.starts_with("no store to migrate: stat "),
        "{status} {said}"
    );
    assert!(!top.exists(), "a directory that holds no store is not made");
    let usage = "supply -mode migrate-format or undo-migrate-format and -data, and no -dest\n";
    let refused = run(&["-mode", "migrate-format", "-data", data, "-dest", "x"]);
    assert_eq!(refused, (1, usage.to_string()));

    let mut nodes = Slice::default();
    nodes.set(vec!["a".to_string()]);
    let config = Config {
        node: "a".into(),
        nodes,
        topics: Some(vec![("events".to_string(), 1)]),
    };
    let ctx = Context::background();
    let message = |value: &str| Message {
        key: String::new(),
        value: Some(value.as_bytes().to_vec()),
        id: String::new(),
    };
    let n = Node::open_segmented(&dir, &config).unwrap();
    assert_eq!(n.publish(&ctx, "events", message("before")).unwrap().offset, 0);
    // While a node has the store open the tool is refused by the store's lock.
    assert_eq!(run(&["-mode", "migrate-format", "-data", data]).0, 1);
    n.close().unwrap();

    assert_eq!(run(&["-mode", "migrate-format", "-data", data]), (0, String::new()));
    assert_eq!(std::fs::read(dir.join("segments").join("FORMAT")).unwrap().len(), 16);
    let segment = dir.join("segments").join("seg-0000000000000001.log");
    let size = std::fs::metadata(&segment).unwrap().len();
    assert!(size > (8 << 20), "the active segment has its full length: {size}");
    let n = Node::open_segmented(&dir, &config).unwrap();
    assert_eq!(n.publish(&ctx, "events", message("after")).unwrap().offset, 1);
    n.close().unwrap();
    assert_eq!(std::fs::metadata(&segment).unwrap().len(), size);
    assert_eq!(run(&["-mode", "migrate-format", "-data", data]), (0, String::new()));
    // A finished migration is not taken back.
    let (status, said) = run(&["-mode", "undo-migrate-format", "-data", data]);
    assert!(
        status == 1 && said.contains("a finished migration is not taken back"),
        "{said}"
    );
    assert_eq!(std::fs::metadata(&segment).unwrap().len(), size);
    std::fs::remove_dir_all(&top).unwrap();
}
