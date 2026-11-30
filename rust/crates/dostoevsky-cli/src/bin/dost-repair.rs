//! Inspects a data directory and, only when asked, repairs a damaged journal. See `dostoevsky_cli::repair_tool`.

fn main() {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let status = dostoevsky_cli::repair_tool::run(&args, &mut std::io::stdout(), &mut std::io::stderr());
    std::process::exit(status);
}
