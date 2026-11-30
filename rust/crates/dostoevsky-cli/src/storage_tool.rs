//! Mirrors `cmd/dost-storage/main.go`: migrates, verifies and exports existing node directories offline.

use crate::goflag::{FlagSet, Stopped};
use dostoevsky_core::errors::go_io_text;
use dostoevsky_core::node::{config_from_json, Node};
use std::io::Read;
use std::io::Write;
use std::path::Path;

/// Go's `main`: the exit status. `program` is the name the usage text gives the tool, which in Go is the path it
/// was started by.
pub fn run(program: &str, args: &[String], err: &mut dyn Write) -> i32 {
    let mut flags = FlagSet::new(program);
    flags.text("mode", "verify", "verify, prepare-ids, migrate or backup");
    flags.text("data", "", "existing node directory");
    flags.text("config", "", "JSON file with the stored Node, Nodes and Topics");
    flags.text("dest", "", "new destination for migrate or backup");
    match flags.parse(args, err) {
        // Go's command-line flag set exits on an error: 0 when help was asked for, 2 otherwise.
        Err(Stopped::Help) => return 0,
        Err(Stopped::Failed) => return 2,
        Ok(()) => {}
    }
    match work(&flags) {
        Ok(()) => 0,
        Err(message) => {
            let _ = writeln!(err, "{message}");
            1
        }
    }
}

fn path_error(op: &str, path: &Path, e: &std::io::Error) -> String {
    format!("{op} {}: {}", path.display(), go_io_text(e))
}

/// Go's `run`.
fn work(flags: &FlagSet) -> Result<(), String> {
    let (mode, data, config, dest) = (
        flags.get("mode"),
        flags.get("data"),
        flags.get("config"),
        flags.get("dest"),
    );
    let inspection = mode == "verify" || mode == "prepare-ids";
    if data.is_empty()
        || config.is_empty()
        || !flags.rest().is_empty()
        || (!inspection && mode != "migrate" && mode != "backup")
        || inspection != dest.is_empty()
    {
        return Err("supply -mode, -data, -config and a new -dest for migrate or backup".into());
    }
    // Go's `filepath.Join` cleans the path it makes.
    let journal = dostoevsky_core::journal::clean_path(&Path::new(data).join("journal.v1"));
    let info = std::fs::metadata(&journal).map_err(|e| path_error("stat", &journal, &e))?;
    if !info.is_file() || info.len() == 0 {
        return Err("source journal is empty or not a regular file".into());
    }
    // Go's `os.ReadFile`: the file is opened, then read, and each step names itself in its error.
    let mut raw = Vec::new();
    std::fs::File::open(config)
        .map_err(|e| path_error("open", Path::new(config), &e))?
        .read_to_end(&mut raw)
        .map_err(|e| path_error("read", Path::new(config), &e))?;
    let c = config_from_json(&raw).map_err(|e| e.to_string())?;
    let n = Node::open(Path::new(data), &c).map_err(|e| e.to_string())?;
    // Go's `signal.NotifyContext`: an interrupt or a termination signal ends the context, so that the work stops
    // where it looks at the context, what was staged is removed and the node is closed. Go's runtime cannot fail
    // to take a signal; the system call can, and then nothing is begun.
    let watch = match signals::Watch::start() {
        Ok(watch) => watch,
        Err(e) => {
            let _ = n.close();
            return Err(format!("watch for signals: {}", go_io_text(&e)));
        }
    };
    let ctx = watch.context();
    let done = match mode {
        "prepare-ids" => n.prepare_id_filters(&ctx),
        "verify" => n.verify_segments(&ctx),
        "migrate" => n.migrate_segmented(&ctx, Path::new(dest)),
        _ => n.backup(&ctx, Path::new(dest)),
    };
    // Go stops watching before it closes the node.
    drop(watch);
    // Go joins the two errors, one to a line.
    match (done, n.close()) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(e), Ok(())) | (Ok(()), Err(e)) => Err(e.to_string()),
        (Err(a), Err(b)) => Err(format!("{a}\n{b}")),
    }
}

/// Go's `signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)`.
pub mod signals {
    use dostoevsky_core::node::Context;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    pub const SIGINT: i32 = 2;
    pub const SIGTERM: i32 = 15;
    /// What `signal` returns when it could not do what it was asked.
    const SIG_ERR: usize = usize::MAX;

    extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
    }

    /// Set by the handler, which may do nothing else.
    static ARRIVED: AtomicBool = AtomicBool::new(false);

    extern "C" fn arrived(_signum: i32) {
        ARRIVED.store(true, Ordering::SeqCst);
    }

    /// While this lives, the signals it watches end its context instead of the process. Dropping it gives each of
    /// them back what it did before: the default, or nothing if it was ignored, as Go's `stop` does.
    pub struct Watch {
        ctx: Context,
        over: Arc<AtomicBool>,
        /// Each signal with what it did before.
        before: Vec<(i32, usize)>,
    }

    impl Watch {
        /// Watches for an interrupt and a termination signal.
        pub fn start() -> std::io::Result<Watch> {
            Watch::start_on(&[SIGINT, SIGTERM])
        }

        /// Watches for the given signals. If one of them cannot be taken, those already taken are given back and
        /// the system's error is returned.
        pub fn start_on(signals: &[i32]) -> std::io::Result<Watch> {
            let (ctx, cancel) = Context::with_cancel();
            let over = Arc::new(AtomicBool::new(false));
            ARRIVED.store(false, Ordering::SeqCst);
            let mut watch = Watch {
                ctx,
                over: over.clone(),
                before: Vec::new(),
            };
            for &number in signals {
                // SAFETY: `arrived` only stores to an atomic, which a signal handler may do.
                let was = unsafe { signal(number, arrived as extern "C" fn(i32) as usize) };
                if was == SIG_ERR {
                    // Dropping `watch` gives back the ones taken so far.
                    return Err(std::io::Error::last_os_error());
                }
                watch.before.push((number, was));
            }
            std::thread::spawn(move || {
                while !over.load(Ordering::SeqCst) {
                    if ARRIVED.load(Ordering::SeqCst) {
                        cancel.cancel();
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            });
            Ok(watch)
        }

        pub fn context(&self) -> Context {
            self.ctx.clone()
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            self.over.store(true, Ordering::SeqCst);
            for &(number, was) in self.before.iter().rev() {
                // SAFETY: puts back the disposition `signal` reported for this signal.
                unsafe {
                    signal(number, was);
                }
            }
        }
    }
}
