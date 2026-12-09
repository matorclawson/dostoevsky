//! The two offline tools end with Go's statuses and say what Go's say. `scripts/cli_compare.py` runs each next to
//! Go's over a few hundred command lines; this holds the edges that need no store.

#[path = "../../dostoevsky-core/src/testing.rs"]
mod testing;

use dostoevsky_cli::{repair_tool, storage_tool};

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
        "usage: dost-repair -data DIR [-repair [-discard-later-frames] | -upgrade]\n"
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
