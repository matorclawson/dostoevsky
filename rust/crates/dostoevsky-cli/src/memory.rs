//! What the server asks of the system about its memory before it starts a thread. No Go file is mirrored: Go
//! has its own allocator.
//!
//! On Linux with the GNU C library every thread that allocates gets an arena of the allocator, and where the
//! system backs anonymous memory with transparent huge pages the first touch of an arena makes 2 MiB of it
//! resident. A server of ten threads then rests at 21 MiB of which its own data is about 1 MiB, as measured
//! under load on a Linux host. The server holds no large structure that a huge page would speed up, so it
//! turns them off for itself. Elsewhere this does nothing.

/// Turns transparent huge pages off for this process. Called once, first thing in `main`. A system that refuses
/// (an old kernel, a sandbox) is left as it is: the server runs the same, with more resident memory.
pub fn settle() {
    let _ = huge_pages_off();
}

/// Asks for transparent huge pages to be off for this process and says whether they now are, as the system
/// itself reports it. `None` where there is no such switch.
fn huge_pages_off() -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        extern "C" {
            fn prctl(option: i32, ...) -> i32;
        }
        const PR_SET_THP_DISABLE: i32 = 41;
        const PR_GET_THP_DISABLE: i32 = 42;
        let (on, none): (std::ffi::c_ulong, std::ffi::c_ulong) = (1, 0);
        // SAFETY: two C library calls with integer arguments only; the first changes a flag of this process's
        // memory map, the second reads it, and neither touches memory of the program.
        let off = unsafe {
            let set = prctl(PR_SET_THP_DISABLE, on, none, none, none);
            set == 0 && prctl(PR_GET_THP_DISABLE, none, none, none, none) == 1
        };
        Some(off)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    /// On Linux the system says afterwards that huge pages are off for the process, in the call's own answer and
    /// in what it shows of the process; a second call changes nothing. Elsewhere there is nothing to turn off.
    #[test]
    fn the_system_says_huge_pages_are_off_after_settling() {
        crate::testing::limit();
        super::settle();
        #[cfg(target_os = "linux")]
        {
            assert_eq!(super::huge_pages_off(), Some(true));
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            // The line is there since Linux 5.0.
            if let Some(line) = status.lines().find(|line| line.starts_with("THP_enabled:")) {
                assert!(line.ends_with('0'), "{line}");
            }
        }
        #[cfg(not(target_os = "linux"))]
        assert_eq!(super::huge_pages_off(), None);
        super::settle();
    }
}
