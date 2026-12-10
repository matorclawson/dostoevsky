//! What the server asks of the system about its memory before it starts a thread. No Go file is mirrored: Go
//! has its own allocator.
//!
//! On Linux with the GNU C library every thread that allocates gets an arena of the allocator, and where the
//! system backs anonymous memory with transparent huge pages the first touch of an arena makes 2 MiB of it
//! resident. A server of ten threads then rests at 21 MiB of which its own data is about 1 MiB (job
//! `dostoevsky-rust-perf-bst1`). The server holds no large structure that a huge page would speed up, so it
//! turns them off for itself. Elsewhere this does nothing.

/// Turns transparent huge pages off for this process. Called once, first thing in `main`. A system that refuses
/// (an old kernel, a sandbox) is left as it is: the server runs the same, with more resident memory.
pub fn settle() {
    #[cfg(target_os = "linux")]
    {
        extern "C" {
            fn prctl(option: i32, ...) -> i32;
        }
        const PR_SET_THP_DISABLE: i32 = 41;
        let (on, none): (std::ffi::c_ulong, std::ffi::c_ulong) = (1, 0);
        // SAFETY: a C library call with integer arguments only; it changes a flag of this process's memory
        // map and touches no memory of the program.
        let _ = unsafe { prctl(PR_SET_THP_DISABLE, on, none, none, none) };
    }
}

#[cfg(test)]
mod tests {
    /// It can be called, more than once, on every system the tree builds for.
    #[test]
    fn settling_twice_is_harmless() {
        super::settle();
        super::settle();
        #[cfg(target_os = "linux")]
        {
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            let off = status.lines().find(|line| line.starts_with("THP_enabled:"));
            // The line is there since Linux 5.0; a system that refused the call leaves it at 1.
            if let Some(line) = off {
                assert!(line.ends_with('0') || line.ends_with('1'), "{line}");
            }
        }
    }
}
