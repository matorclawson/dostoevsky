//! Migrates, verifies and exports existing node directories offline. See `dostoevsky_cli::storage_tool`.

fn main() {
    let mut args = std::env::args_os().map(|a| a.to_string_lossy().into_owned());
    let program = args.next().unwrap_or_default();
    let args: Vec<String> = args.collect();
    std::process::exit(dostoevsky_cli::storage_tool::run(
        &program,
        &args,
        &mut std::io::stderr(),
    ));
}
