//! Inspects a data directory and, only when asked, repairs a damaged journal. See `dostoevsky_cli::repair_tool`.

fn main() {
    if dostoevsky_cli::version::print_if_requested("dost-repair") {
        return;
    }
    // The arguments stay the bytes they were given: a directory is the one that was named.
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let status = dostoevsky_cli::repair_tool::run(&args, &mut std::io::stdout(), &mut std::io::stderr());
    std::process::exit(status);
}
