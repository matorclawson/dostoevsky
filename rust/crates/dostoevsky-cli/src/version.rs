//! Version identity for command-line entry points.
//!
//! Release builders must set DOST_RELEASE_COMMIT to the exact reviewed commit;
//! release validation must reject the explicit development fallback.
use std::ffi::OsStr;

pub fn print_if_requested(name: &str) -> bool {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    print_for(name, &args)
}

/// `print_if_requested` for arguments that do not start at the program name, as a subcommand's do not.
pub fn print_for(name: &str, args: &[std::ffi::OsString]) -> bool {
    let mut args = args.iter().map(std::ffi::OsString::as_os_str);
    let requested = matches!(args.next(), Some(arg) if arg == OsStr::new("--version") || arg == OsStr::new("version"));
    if !requested {
        return false;
    }
    if args.next().is_some() {
        eprintln!("version accepts no additional arguments");
        std::process::exit(2);
    }
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        other => other,
    };
    let commit = option_env!("DOST_RELEASE_COMMIT")
        .filter(|value| {
            value.len() == 40
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .unwrap_or("unknown");
    println!("{} v{} ({}, {}/{})", name, env!("CARGO_PKG_VERSION"), commit, os, arch);
    true
}
