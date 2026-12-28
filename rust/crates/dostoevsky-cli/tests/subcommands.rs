//! Each subcommand of `dostoevsky` behaves as the program it replaces.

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
fn a_subcommand_ends_as_the_program_it_replaces_does() {
    testing::limit();
    let one = env!("CARGO_BIN_EXE_dostoevsky");
    let pairs = [
        ("serve", env!("CARGO_BIN_EXE_dostoevsky-server")),
        ("gateway", env!("CARGO_BIN_EXE_dostoevsky-gateway")),
        ("storage", env!("CARGO_BIN_EXE_dost-storage")),
        ("repair", env!("CARGO_BIN_EXE_dost-repair")),
    ];
    for (name, old) in pairs {
        // A flag nobody has: each program says so and starts nothing.
        let was = run(old, &["-no-such-flag"]);
        let is = run(one, &[name, "-no-such-flag"]);
        assert_eq!(is.status.code(), was.status.code(), "{name}");
        assert_ne!(is.status.code(), Some(0), "{name}");
        assert_eq!(is.stdout, was.stdout, "{name}");
        assert!(String::from_utf8_lossy(&is.stderr).contains("no-such-flag"), "{name}");

        let version = run(one, &[name, "--version"]);
        assert!(version.status.success(), "{name}");
        let said = String::from_utf8(version.stdout).unwrap();
        assert!(said.starts_with(&format!("dostoevsky {name} v")), "{said}");
        assert_eq!(run(one, &[name, "version", "extra"]).status.code(), Some(2), "{name}");
    }
}
