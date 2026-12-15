#[path = "../test-support/core_testing.rs"]
mod testing;

use std::process::Command;

#[test]
fn binaries_report_build_identity_without_starting_services() {
    testing::limit();
    let bins = [
        ("dostoevsky", env!("CARGO_BIN_EXE_dostoevsky")),
        ("dostoevsky-server", env!("CARGO_BIN_EXE_dostoevsky-server")),
        ("dostoevsky-gateway", env!("CARGO_BIN_EXE_dostoevsky-gateway")),
        ("dost-storage", env!("CARGO_BIN_EXE_dost-storage")),
        ("dost-repair", env!("CARGO_BIN_EXE_dost-repair")),
    ];
    let commit = option_env!("DOST_RELEASE_COMMIT").unwrap_or("unknown");
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        other => other,
    };
    for (name, path) in bins {
        let expected = format!(
            "{} v{} ({}, {}/{})\n",
            name,
            env!("CARGO_PKG_VERSION"),
            commit,
            os,
            arch
        );
        for arg in ["--version", "version"] {
            let output = Command::new(path).arg(arg).output().expect("run version");
            assert!(output.status.success(), "{name} {arg} failed");
            assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
            assert!(output.stderr.is_empty());
            let bad = Command::new(path)
                .arg(arg)
                .arg("unexpected")
                .stdin(std::process::Stdio::null())
                .output()
                .expect("run malformed version");
            assert_eq!(bad.status.code(), Some(2), "{name} {arg} extra argument");
            assert!(bad.stdout.is_empty());
        }
    }
}
