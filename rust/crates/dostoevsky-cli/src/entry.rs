//! The entry points of the server, gateway, storage and repair tools. Each is reached as a subcommand of
//! `dostoevsky` and, until the old names are removed, as a program of its own.

use std::ffi::{OsStr, OsString};

/// Go ends the process with status 2 when any goroutine panics. A thread that panics here would end alone and
/// leave the server running without it.
fn end_on_any_panic() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        report(panic);
        std::process::exit(2);
    }));
}

/// A single embedded node behind the native wire protocol.
pub fn serve(program: &OsStr, args: &[OsString]) -> i32 {
    // Before any thread is started: see `crate::memory`.
    crate::memory::settle();
    end_on_any_panic();
    crate::server_tool::run(program, args, &mut std::io::stdout(), &mut std::io::stderr())
}

/// A single embedded node with the public client API.
pub fn gateway(program: &OsStr, args: &[OsString]) -> i32 {
    end_on_any_panic();
    crate::gateway_tool::run(program, args, &mut std::io::stdout(), &mut std::io::stderr())
}

/// Offline migration, verification and export of node directories.
pub fn storage(program: &OsStr, args: &[OsString]) -> i32 {
    crate::storage_tool::run(program, args, &mut std::io::stderr())
}

/// Inspection and, only when asked, repair of a data directory.
pub fn repair(args: &[OsString]) -> i32 {
    crate::repair_tool::run(args, &mut std::io::stdout(), &mut std::io::stderr())
}

/// Runs `args` as one of these subcommands of `dostoevsky`, or returns `None` when the first is not one.
pub fn subcommand(args: &[OsString]) -> Option<i32> {
    let (name, rest) = args.split_first()?;
    let name = name.to_str()?;
    if !matches!(name, "serve" | "gateway" | "storage" | "repair") {
        return None;
    }
    let program = OsString::from(format!("dostoevsky {name}"));
    if crate::version::print_for(&program.to_string_lossy(), rest) {
        return Some(0);
    }
    Some(match name {
        "serve" => serve(&program, rest),
        "gateway" => gateway(&program, rest),
        "storage" => storage(&program, rest),
        _ => repair(rest),
    })
}
