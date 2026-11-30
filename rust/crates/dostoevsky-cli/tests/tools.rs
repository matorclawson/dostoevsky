//! The two offline tools end with Go's statuses and say what Go's say. `scripts/cli_compare.py` runs each next to
//! Go's over a few hundred command lines; this holds the edges that need no store.

use dostoevsky_cli::{repair_tool, storage_tool};

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

#[test]
fn the_repair_tool_asks_for_a_directory_and_ends_with_two() {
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
    let mut err = Vec::new();
    assert_eq!(storage_tool::run("tool", &words(&["-h"]), &mut err), 0);
    assert!(String::from_utf8(err)
        .unwrap()
        .starts_with("Usage of tool:\n  -config string\n"));

    let mut err = Vec::new();
    assert_eq!(storage_tool::run("tool", &words(&["-mode"]), &mut err), 2);
    assert!(String::from_utf8(err)
        .unwrap()
        .starts_with("flag needs an argument: -mode\nUsage of tool:\n"));

    let mut err = Vec::new();
    assert_eq!(storage_tool::run("tool", &[], &mut err), 1);
    assert_eq!(
        String::from_utf8(err).unwrap(),
        "supply -mode, -data, -config and a new -dest for migrate or backup\n"
    );
}

extern "C" {
    fn getpid() -> i32;
    fn kill(pid: i32, signal: i32) -> i32;
}

#[test]
fn a_termination_signal_ends_the_storage_tool_s_context_and_not_the_process() {
    let watch = storage_tool::signals::Watch::start();
    let ctx = watch.context();
    assert!(ctx.err().is_ok());
    // SAFETY: sends this process a signal it is watching for.
    assert_eq!(unsafe { kill(getpid(), 15) }, 0);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while ctx.err().is_ok() {
        assert!(std::time::Instant::now() < until, "the signal did not end the context");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(ctx.err().unwrap_err().to_string(), "context canceled");
}
