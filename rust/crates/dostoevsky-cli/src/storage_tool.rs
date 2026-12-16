//! Mirrors `cmd/dost-storage/main.go`: migrates, verifies and exports existing node directories offline.

use crate::goflag::{FlagSet, Stopped};
use dostoevsky_core::errors::go_io_text;
use dostoevsky_core::node::{config_from_json, Node};
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// Go's `main`: the exit status. `program` is the name the usage text gives the tool, which in Go is the path it
/// was started by.
pub fn run(program: &OsStr, args: &[OsString], err: &mut dyn Write) -> i32 {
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
        Err(mut message) => {
            message.push(b'\n');
            let _ = err.write_all(&message);
            1
        }
    }
}

/// Go's `*fs.PathError` as it prints: the operation, the path with its own bytes, and the reason.
fn path_error(op: &str, path: &Path, e: &std::io::Error) -> Vec<u8> {
    let mut text = format!("{op} ").into_bytes();
    text.extend_from_slice(path.as_os_str().as_bytes());
    text.extend_from_slice(format!(": {}", go_io_text(e)).as_bytes());
    text
}

/// Go's `run`. The error is what Go prints, as bytes: a path in it is the bytes that were given.
fn work(flags: &FlagSet) -> Result<(), Vec<u8>> {
    let (mode, data, config, dest) = (
        flags.get("mode"),
        Path::new(flags.get("data")),
        Path::new(flags.get("config")),
        Path::new(flags.get("dest")),
    );
    let empty = |path: &Path| path.as_os_str().is_empty();
    let undo = mode == "undo-migrate-format";
    if mode == "migrate-format" || undo {
        // Not in Go's tool, which has no version 4: makes a segmented store a version 4 store where it lies, or
        // takes back a migration that did not finish. It opens no node, so it wants no -config; it says nothing
        // when it is done or finds nothing to do.
        if empty(data) || !empty(dest) || !flags.rest().is_empty() {
            let usage = "supply -mode migrate-format or undo-migrate-format and -data, and no -dest";
            return Err(usage.as_bytes().to_vec());
        }
        let done = match undo {
            true => dostoevsky_core::segmented_node::undo_migrate_format(data),
            false => dostoevsky_core::segmented_node::migrate_format(data),
        };
        return match done {
            Ok(_) => Ok(()),
            Err(e) => Err(e.to_string().into_bytes()),
        };
    }
    let inspection = mode == "verify" || mode == "prepare-ids";
    if empty(data)
        || empty(config)
        || !flags.rest().is_empty()
        || (!inspection && mode != "migrate" && mode != "backup")
        || inspection != empty(dest)
    {
        return Err(b"supply -mode, -data, -config and a new -dest for migrate or backup".to_vec());
    }
    // Go's `filepath.Join` cleans the path it makes.
    let journal = dostoevsky_core::journal::join(data, "journal.v1");
    let info = std::fs::metadata(&journal).map_err(|e| path_error("stat", &journal, &e))?;
    if !info.is_file() || info.len() == 0 {
        return Err(b"source journal is empty or not a regular file".to_vec());
    }
    // Go's `os.ReadFile`: the file is opened, then read, and each step names itself in its error.
    let mut raw = Vec::new();
    std::fs::File::open(config)
        .map_err(|e| path_error("open", config, &e))?
        .read_to_end(&mut raw)
        .map_err(|e| path_error("read", config, &e))?;
    let said = |e: dostoevsky_core::errors::Error| e.to_string().into_bytes();
    let c = config_from_json(&raw).map_err(said)?;
    let n = Node::open(data, &c).map_err(said)?;
    // Go's `signal.NotifyContext`: an interrupt or a termination signal ends the context, so that the work stops
    // where it looks at the context, what was staged is removed and the node is closed. Go's runtime cannot fail
    // to take a signal; the system call can, and then nothing is begun.
    let watch = match signals::Watch::start() {
        Ok(watch) => watch,
        Err(e) => {
            let _ = n.close();
            return Err(format!("watch for signals: {}", go_io_text(&e)).into_bytes());
        }
    };
    let ctx = watch.context();
    let done = if mode == "prepare-ids" {
        n.prepare_id_filters(&ctx)
    } else if mode == "verify" {
        n.verify_segments(&ctx)
    } else if mode == "migrate" {
        n.migrate_segmented(&ctx, dest)
    } else {
        n.backup(&ctx, dest)
    };
    // Go stops watching before it closes the node.
    drop(watch);
    // Go joins the two errors, one to a line.
    match (done, n.close()) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(e), Ok(())) | (Ok(()), Err(e)) => Err(said(e)),
        (Err(a), Err(b)) => Err(format!("{a}\n{b}").into_bytes()),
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
