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
        let (on, none): (std::ffi::c_ulong, std::ffi::c_ulong) = (1, 0);
        // SAFETY: a C library call with integer arguments only; it changes a flag of this process's memory map
        // and touches no memory of the program.
        if unsafe { prctl(PR_SET_THP_DISABLE, on, none, none, none) } != 0 {
            return Some(false);
        }
    }
    huge_pages_are_off()
}

/// Whether transparent huge pages are off for this process, as the system itself reports it. It asks and
/// changes nothing. `None` where there is no such switch.
fn huge_pages_are_off() -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        let none: std::ffi::c_ulong = 0;
        // SAFETY: a C library call with integer arguments only; it reads a flag of this process's memory map.
        Some(unsafe { prctl(PR_GET_THP_DISABLE, none, none, none, none) } == 1)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
extern "C" {
    fn prctl(option: i32, ...) -> i32;
}
#[cfg(target_os = "linux")]
const PR_SET_THP_DISABLE: i32 = 41;
#[cfg(target_os = "linux")]
const PR_GET_THP_DISABLE: i32 = 42;

#[cfg(test)]
mod tests {
    /// On Linux the system says after `settle` that huge pages are off for the process, in the call's own answer
    /// and in what it shows of the process; a second call changes nothing. Elsewhere there is nothing to turn
    /// off. Nothing here but `settle` asks the system to change anything: with a `settle` that did nothing the
    /// system would say they are on.
    #[test]
    fn the_system_says_huge_pages_are_off_after_settling() {
        crate::testing::limit();
        super::settle();
        #[cfg(target_os = "linux")]
        {
            for _ in 0..2 {
                assert_eq!(super::huge_pages_are_off(), Some(true));
                let status = std::fs::read_to_string("/proc/self/status").unwrap();
                // The line is there since Linux 5.0.
                if let Some(line) = status.lines().find(|line| line.starts_with("THP_enabled:")) {
                    assert!(line.ends_with('0'), "{line}");
                }
                super::settle();
            }
        }
        #[cfg(not(target_os = "linux"))]
        assert_eq!(super::huge_pages_are_off(), None);
    }
}
