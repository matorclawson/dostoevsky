//! Runs a single embedded node behind the native wire protocol. See `dostoevsky_cli::server_tool`.

fn main() {
    if dostoevsky_cli::version::print_if_requested("dostoevsky-server") {
        return;
    }
    // Before any thread is started: see `dostoevsky_cli::memory`.
    dostoevsky_cli::memory::settle();
    // Go ends the process with status 2 when any goroutine panics. A thread that panics here would end alone
    // and leave the server running without it.
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        report(panic);
        std::process::exit(2);
    }));
    let mut args = std::env::args_os();
    let program = args.next().unwrap_or_default();
    let args: Vec<std::ffi::OsString> = args.collect();
    std::process::exit(dostoevsky_cli::server_tool::run(
        &program,
        &args,
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    ));
}
