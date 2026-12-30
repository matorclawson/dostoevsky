//! The `serve`, `gateway`, `storage` and `repair` subcommands of `dostoevsky`.

#[path = "../test-support/core_testing.rs"]
mod testing;

use std::process::{Command, Output, Stdio};

fn run(program: &str, args: &[&str]) -> Output {
    Command::new(program)
        .args(args)
        .env_remove("DOSTOEVSKY_TOKEN")
        .stdin(Stdio::null())
        .output()
        .expect("run")
}

#[test]
fn a_subcommand_refuses_what_it_does_not_know_and_says_its_version() {
    testing::limit();
    let one = env!("CARGO_BIN_EXE_dostoevsky");
    for name in ["serve", "gateway", "storage", "repair"] {
        // A flag nobody has: the subcommand says so and starts nothing.
        let refused = run(one, &[name, "-no-such-flag"]);
        assert_eq!(refused.status.code(), Some(2), "{name}");
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("no-such-flag"),
            "{name}"
        );

        let version = run(one, &[name, "--version"]);
        assert!(version.status.success(), "{name}");
        let said = String::from_utf8(version.stdout).unwrap();
        assert!(said.starts_with(&format!("dostoevsky {name} v")), "{said}");
        assert_eq!(run(one, &[name, "version", "extra"]).status.code(), Some(2), "{name}");
    }
}
