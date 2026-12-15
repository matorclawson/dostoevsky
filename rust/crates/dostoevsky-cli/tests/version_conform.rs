#[path = "../test-support/core_testing.rs"]
mod testing;

use std::process::{Command, Stdio};

#[test]
fn conform_version_and_malformed_invocations_exit_without_protocol() {
    testing::limit();
    let path = env!("CARGO_BIN_EXE_dost-conform");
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
    let expected = format!(
        "dost-conform v{} ({}, {}/{})\n",
        env!("CARGO_PKG_VERSION"),
        commit,
        os,
        arch
    );
    for arg in ["--version", "version"] {
        let output = Command::new(path).arg(arg).stdin(Stdio::null()).output().unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
        assert!(output.stderr.is_empty());
        let bad = Command::new(path)
            .args([arg, "unexpected"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(bad.status.code(), Some(2));
        assert!(bad.stdout.is_empty());
    }
}
