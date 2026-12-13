//! Standalone sizing example: measure only opening an existing memory store.
use std::{env, path::Path, process, time::Instant};

fn main() {
    if let Err(error) = run() {
        eprintln!("reopen probe: {error}");
        process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args_os().collect();
    if args.len() != 2 {
        return Err("expected exactly one existing store path".into());
    }
    let start = Instant::now();
    let node = dostoevsky_memory::open_existing(Path::new(&args[1]))?
        .ok_or("store is uninitialized")?;
    let open_ns = start.elapsed().as_nanos();
    node.close()?;
    println!("{{\"open_ns\":{open_ns},\"closed\":true}}");
    Ok(())
}
