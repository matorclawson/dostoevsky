//! Migrates, verifies and exports existing node directories offline. See `dostoevsky_cli::storage_tool`.

fn main() {
    if dostoevsky_cli::version::print_if_requested("dost-storage") {
        return;
    }
    // The arguments stay the bytes they were given: a directory is the one that was named.
    let mut args = std::env::args_os();
    let program = args.next().unwrap_or_default();
    let args: Vec<std::ffi::OsString> = args.collect();
    std::process::exit(dostoevsky_cli::storage_tool::run(
        &program,
        &args,
        &mut std::io::stderr(),
    ));
}
