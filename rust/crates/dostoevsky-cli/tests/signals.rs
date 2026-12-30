//! Signals in `dostoevsky storage`. The test is alone in this file so that it has a process of its own: the dispositions
//! of signals belong to the process.

#[path = "../test-support/core_testing.rs"]
mod testing;

use dostoevsky_cli::storage_tool::signals::{Watch, SIGINT, SIGTERM};

const SIG_DFL: usize = 0;
const SIG_IGN: usize = 1;
const SIGKILL: i32 = 9;

extern "C" {
    fn getpid() -> i32;
    fn kill(pid: i32, signal: i32) -> i32;
    fn signal(signum: i32, handler: usize) -> usize;
}

/// What the signal does now. Asking changes it, so it is put back.
fn disposition(number: i32) -> usize {
    // SAFETY: sets a disposition and puts back the one that was there.
    unsafe {
        let was = signal(number, SIG_DFL);
        signal(number, was);
        was
    }
}

#[test]
fn a_signal_ends_the_context_and_what_was_there_before_comes_back() {
    testing::limit();
    // The process ignores the termination signal, as one started under `nohup` ignores a hangup, and does the
    // default on an interrupt. Both are set: a run started in the background comes with the interrupt ignored.
    // SAFETY: sets two dispositions of this process, which is this test alone.
    unsafe {
        signal(SIGINT, SIG_DFL);
        signal(SIGTERM, SIG_IGN);
    }
    assert_eq!((disposition(SIGINT), disposition(SIGTERM)), (SIG_DFL, SIG_IGN));

    let watch = Watch::start().unwrap();
    let ctx = watch.context();
    assert!(ctx.err().is_ok());
    assert!(
        disposition(SIGINT) > SIG_IGN && disposition(SIGTERM) > SIG_IGN,
        "both are handled"
    );
    // SAFETY: sends this process a signal it is watching for.
    assert_eq!(unsafe { kill(getpid(), SIGTERM) }, 0);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while ctx.err().is_ok() {
        assert!(std::time::Instant::now() < until, "the signal did not end the context");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(ctx.err().unwrap_err().to_string(), "context canceled");
    drop(watch);
    // Not the default for both: what each did before.
    assert_eq!((disposition(SIGINT), disposition(SIGTERM)), (SIG_DFL, SIG_IGN));

    // A signal that cannot be taken: the error is reported, and the one taken before it is given back.
    let failed = Watch::start_on(&[SIGTERM, SIGKILL]);
    assert_eq!(failed.err().map(|e| e.kind()), Some(std::io::ErrorKind::InvalidInput));
    assert_eq!((disposition(SIGINT), disposition(SIGTERM)), (SIG_DFL, SIG_IGN));
}
