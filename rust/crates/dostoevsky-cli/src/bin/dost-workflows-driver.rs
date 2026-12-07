//! Drives the workflow store for the workflow contract cases. See `dostoevsky_cli::workflows_driver`.

fn main() {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    if let Err(e) = dostoevsky_cli::workflows_driver::serve(&mut stdin.lock(), &mut stdout.lock()) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
