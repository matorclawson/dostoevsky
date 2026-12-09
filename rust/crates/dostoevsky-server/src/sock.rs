//! The sockets the server listens on and talks over: TCP and unix, blocking, with the deadlines Go's `net.Conn`
//! has. No Go file is mirrored; `wireserver` uses `net.Listener` and `net.Conn` where this is used.
//!
//! Go sets a deadline, an instant, on a connection. The system has a time-out for each call. A read or a write
//! here is given its deadline and asks the system for what is left until then.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::{Duration, Instant};

/// A connection.
#[derive(Debug)]
pub enum Sock {
    Tcp(TcpStream),
    Unix(UnixStream),
}

/// Whether a read or a write ended because its time was up.
pub fn timed_out(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
}

/// What setting a time-out gave, where a refusal that the system gives for a connection whose other side has
/// gone is no error: macOS refuses the option then (`EINVAL`), and a read or a write of such a connection
/// returns at once, with what is still to be read, the end, or the refusal of the write.
fn set(gave: io::Result<()>) -> io::Result<()> {
    match gave {
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => Ok(()),
        gave => gave,
    }
}

fn late() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "i/o timeout")
}

impl Sock {
    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        match self {
            Sock::Tcp(s) => s.shutdown(how),
            Sock::Unix(s) => s.shutdown(how),
        }
    }

    fn set_read_timeout(&self, after: Duration) -> io::Result<()> {
        set(match self {
            Sock::Tcp(s) => s.set_read_timeout(Some(after)),
            Sock::Unix(s) => s.set_read_timeout(Some(after)),
        })
    }

    fn set_write_timeout(&self, after: Duration) -> io::Result<()> {
        set(match self {
            Sock::Tcp(s) => s.set_write_timeout(Some(after)),
            Sock::Unix(s) => s.set_write_timeout(Some(after)),
        })
    }

    fn read_some(&self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Sock::Tcp(s) => (&*s).read(buf),
            Sock::Unix(s) => (&*s).read(buf),
        }
    }

    fn write_some(&self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Sock::Tcp(s) => (&*s).write(buf),
            Sock::Unix(s) => (&*s).write(buf),
        }
    }

    /// Reads what is there, waiting for it no longer than `wait`. Nothing read means the other side has closed.
    /// An error for which [`timed_out`] holds means the wait is over and nothing was read.
    pub fn read_within(&self, buf: &mut [u8], wait: Duration) -> io::Result<usize> {
        if wait.is_zero() {
            return Err(late());
        }
        // The wait is the system's `poll`, whose time is kept by a clock of its own. The time-out of the socket
        // alone was seen not to end a read on macOS when another holder shut the socket down meanwhile: beside
        // other tests, a read with two seconds had not ended after thirty. After the wait the read finds bytes,
        // the end or an error at once; the socket's time-out stays as a second limit.
        //
        // One wait for all of it, kept by the monotonic clock: what the `poll` used up is not given again to the
        // read, and a read that a signal interrupted goes on with what is left, not with the whole wait.
        let begun = Instant::now();
        if !sys::readable_within(self.descriptor(), wait)? {
            return Err(late());
        }
        loop {
            let left = wait.saturating_sub(begun.elapsed());
            if left.is_zero() {
                return Err(late());
            }
            self.set_read_timeout(left)?;
            match self.read_some(buf) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                gave => return gave,
            }
        }
    }

    fn descriptor(&self) -> RawFd {
        match self {
            Sock::Tcp(s) => s.as_raw_fd(),
            Sock::Unix(s) => s.as_raw_fd(),
        }
    }

    /// Fills `buf` by `deadline`.
    pub fn read_full_by(&self, buf: &mut [u8], deadline: Instant) -> io::Result<()> {
        let mut filled = 0;
        while filled < buf.len() {
            match self.read_within(&mut buf[filled..], deadline.saturating_duration_since(Instant::now()))? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => filled += n,
            }
        }
        Ok(())
    }

    /// Writes all of `buf` by `deadline`.
    pub fn write_all_by(&self, mut buf: &[u8], deadline: Instant) -> io::Result<()> {
        while !buf.is_empty() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(late());
            }
            self.set_write_timeout(left)?;
            match self.write_some(buf) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => buf = &buf[n..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// On TCP, has the system throw unsent output away when the connection is closed. Go's `SetLinger(0)`. On a
    /// unix socket it does nothing, as Go does nothing there.
    pub fn discard_unsent(&self) {
        if let Sock::Tcp(s) = self {
            sys::linger_zero(s.as_raw_fd());
        }
    }
}

/// What a listener is bound to.
#[derive(Debug, Clone)]
pub enum Bound {
    Tcp(SocketAddr),
    Unix,
}

impl Bound {
    /// Whether the address stays on this machine. Go's `plaintextAllowed`.
    pub fn stays_here(&self) -> bool {
        match self {
            Bound::Unix => true,
            Bound::Tcp(SocketAddr::V4(a)) => a.ip().is_loopback(),
            // Go's `IP.IsLoopback` takes an IPv4 address written as IPv6 for what it is.
            Bound::Tcp(SocketAddr::V6(a)) => a
                .ip()
                .to_ipv4_mapped()
                .map_or(a.ip().is_loopback(), |v4| v4.is_loopback()),
        }
    }
}

/// A socket that is listened on.
#[derive(Debug)]
pub enum Listener {
    Tcp(TcpListener),
    Unix(UnixListener),
}

/// What [`Listener::accept_or`] gave.
#[derive(Debug)]
pub enum Accepted {
    Sock(Sock),
    /// The stop was given.
    Stopped,
}

impl Listener {
    pub fn bound(&self) -> io::Result<Bound> {
        match self {
            Listener::Tcp(l) => l.local_addr().map(Bound::Tcp),
            Listener::Unix(_) => Ok(Bound::Unix),
        }
    }

    fn fd(&self) -> RawFd {
        match self {
            Listener::Tcp(l) => l.as_raw_fd(),
            Listener::Unix(l) => l.as_raw_fd(),
        }
    }

    /// Makes `accept` return at once when nobody is there, so that [`Listener::accept_or`] can wait for a
    /// connection and for the stop together.
    pub fn prepare(&self) -> io::Result<()> {
        match self {
            Listener::Tcp(l) => l.set_nonblocking(true),
            Listener::Unix(l) => l.set_nonblocking(true),
        }
    }

    fn accept_now(&self) -> io::Result<Sock> {
        // A connection taken from a listener that does not block may not block either on some systems.
        match self {
            Listener::Tcp(l) => {
                let (s, _) = l.accept()?;
                s.set_nonblocking(false)?;
                Ok(Sock::Tcp(s))
            }
            Listener::Unix(l) => {
                let (s, _) = l.accept()?;
                s.set_nonblocking(false)?;
                Ok(Sock::Unix(s))
            }
        }
    }

    /// Waits for a connection, or for `stop` to be readable or closed by its other end. Go closes the listener
    /// from another goroutine to end `Accept`; a thread that waits in the system's `accept` is not woken by that
    /// on every system.
    pub fn accept_or(&self, stop: &UnixStream) -> io::Result<Accepted> {
        loop {
            if sys::wait_for_either(self.fd(), stop.as_raw_fd())? {
                return Ok(Accepted::Stopped);
            }
            match self.accept_now() {
                Ok(sock) => return Ok(Accepted::Sock(sock)),
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod sys {
    use std::ffi::{c_int, c_short, c_void};
    use std::io;
    use std::os::fd::RawFd;

    /// The system's `struct pollfd`, the same on both systems.
    #[repr(C)]
    struct PollFd {
        fd: c_int,
        events: c_short,
        revents: c_short,
    }
    const POLLIN: c_short = 1;

    /// The system's `struct linger`.
    #[repr(C)]
    struct Linger {
        on: c_int,
        seconds: c_int,
    }
    #[cfg(target_os = "linux")]
    const SOL_SOCKET: c_int = 1;
    #[cfg(target_os = "linux")]
    const SO_LINGER: c_int = 13;
    #[cfg(target_os = "macos")]
    const SOL_SOCKET: c_int = 0xffff;
    #[cfg(target_os = "macos")]
    const SO_LINGER: c_int = 0x0080;

    #[cfg(target_os = "linux")]
    type Count = std::ffi::c_ulong;
    #[cfg(target_os = "macos")]
    type Count = std::ffi::c_uint;

    extern "C" {
        fn poll(fds: *mut PollFd, count: Count, timeout: c_int) -> c_int;
        fn setsockopt(fd: c_int, level: c_int, name: c_int, value: *const c_void, size: u32) -> c_int;
    }

    /// Waits until a read of `fd` would not wait: there are bytes, the end, or an error to report. False when
    /// `wait` passed first.
    pub(super) fn readable_within(fd: RawFd, wait: std::time::Duration) -> io::Result<bool> {
        let until = std::time::Instant::now() + wait;
        let mut fds = [PollFd {
            fd,
            events: POLLIN,
            revents: 0,
        }];
        loop {
            let left = until.saturating_duration_since(std::time::Instant::now());
            // Rounded up, so that the wait is never shorter than asked; at most the largest number `poll` takes.
            let ms = left.as_millis() + u128::from(!left.subsec_nanos().is_multiple_of(1_000_000));
            let ms = c_int::try_from(ms).unwrap_or(c_int::MAX);
            // SAFETY: `fds` is one entry that lives across the call, and the caller holds the socket the
            // descriptor belongs to.
            let ready = unsafe { poll(fds.as_mut_ptr(), 1, ms) };
            if ready > 0 {
                return Ok(true);
            }
            if ready == 0 {
                if std::time::Instant::now() >= until {
                    return Ok(false);
                }
            } else {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
        }
    }

    /// Waits until `listener` has a connection or `stop` has something to say. True when it is the stop.
    pub(super) fn wait_for_either(listener: RawFd, stop: RawFd) -> io::Result<bool> {
        let mut fds = [
            PollFd {
                fd: listener,
                events: POLLIN,
                revents: 0,
            },
            PollFd {
                fd: stop,
                events: POLLIN,
                revents: 0,
            },
        ];
        loop {
            // SAFETY: `fds` is two entries that live across the call, and both descriptors are open: the
            // caller holds what they belong to.
            let ready = unsafe { poll(fds.as_mut_ptr(), 2, -1) };
            if ready >= 0 {
                return Ok(fds[1].revents != 0);
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
    }

    pub(super) fn linger_zero(fd: RawFd) {
        let value = Linger { on: 1, seconds: 0 };
        // SAFETY: `value` lives across the call and its size is the one given; the descriptor is the caller's
        // open socket. Go does nothing with the result either.
        let _ = unsafe {
            setsockopt(
                fd,
                SOL_SOCKET,
                SO_LINGER,
                std::ptr::addr_of!(value).cast(),
                std::mem::size_of::<Linger>() as u32,
            )
        };
    }
}

/// Elsewhere the listener is asked every few milliseconds, and unsent output is left to the system.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod sys {
    use std::io::{self, Read};
    use std::os::fd::{BorrowedFd, RawFd};

    pub(super) fn wait_for_either(_listener: RawFd, stop: RawFd) -> io::Result<bool> {
        std::thread::sleep(std::time::Duration::from_millis(5));
        // SAFETY: the caller holds the stream the descriptor belongs to across the call.
        let stop = unsafe { BorrowedFd::borrow_raw(stop) };
        let mut stream = std::os::unix::net::UnixStream::from(stop.try_clone_to_owned()?);
        stream.set_nonblocking(true)?;
        match stream.read(&mut [0]) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(false),
            _ => Ok(true),
        }
    }

    pub(super) fn linger_zero(_fd: RawFd) {}

    /// The socket's own time-out is the only limit here.
    pub(super) fn readable_within(_fd: RawFd, _wait: std::time::Duration) -> io::Result<bool> {
        Ok(true)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn pair() -> (Sock, Sock) {
        let (a, b) = UnixStream::pair().unwrap();
        (Sock::Unix(a), Sock::Unix(b))
    }

    #[test]
    fn a_read_ends_at_its_deadline_and_a_later_one_still_reads() {
        crate::testing::limit();
        let (a, b) = pair();
        let begun = Instant::now();
        let e = a
            .read_full_by(&mut [0; 4], begun + Duration::from_millis(40))
            .unwrap_err();
        assert!(timed_out(&e), "{e}");
        assert!(begun.elapsed() >= Duration::from_millis(40));
        assert!(timed_out(&a.read_within(&mut [0; 4], Duration::ZERO).unwrap_err()));
        b.write_all_by(b"abcd", Instant::now() + Duration::from_secs(5))
            .unwrap();
        let mut got = [0; 4];
        a.read_full_by(&mut got, Instant::now() + Duration::from_secs(5))
            .unwrap();
        assert_eq!(&got, b"abcd");
        // What the other side wrote before it went is still read, and then the end.
        b.write_all_by(b"last", Instant::now() + Duration::from_secs(5))
            .unwrap();
        drop(b);
        a.read_full_by(&mut got, Instant::now() + Duration::from_secs(5))
            .unwrap();
        assert_eq!(&got, b"last");
        let e = a
            .read_full_by(&mut got, Instant::now() + Duration::from_secs(5))
            .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn a_write_nobody_reads_ends_at_its_deadline() {
        crate::testing::limit();
        let (a, _b) = pair();
        let begun = Instant::now();
        let e = a
            .write_all_by(&vec![0; 64 << 20], begun + Duration::from_millis(60))
            .unwrap_err();
        assert!(timed_out(&e), "{e}");
        assert!(begun.elapsed() >= Duration::from_millis(60));
    }

    /// Called by a test that could not listen. A sandbox may refuse every listener, and then the test has nothing to
    /// say: the line goes to standard error past the harness's capture, so that the run's log shows what did not
    /// run, on a line of its own. Where `DOSTOEVSKY_LISTENERS_REQUIRED` is set, a test that cannot listen fails.
    pub(crate) fn not_listening(e: &std::io::Error) {
        let thread = std::thread::current();
        let test = thread.name().unwrap_or("a test");
        if std::env::var_os("DOSTOEVSKY_LISTENERS_REQUIRED").is_some() {
            panic!("{test}: no listener here, and one is required: {e}");
        }
        let _ = write!(std::io::stderr().lock(), "\nNOT RUN, no listener here: {test}: {e}\n");
    }

    #[test]
    fn a_listener_gives_a_connection_and_then_the_stop() {
        crate::testing::limit();
        // A sandbox may refuse every listener; then this has nothing to say.
        let listener = match TcpListener::bind("127.0.0.1:0") {
            Ok(listener) => Listener::Tcp(listener),
            Err(e) => return not_listening(&e),
        };
        listener.prepare().unwrap();
        let Bound::Tcp(addr) = listener.bound().unwrap() else {
            panic!("not TCP")
        };
        assert!(listener.bound().unwrap().stays_here());
        let (stop, stopper) = UnixStream::pair().unwrap();
        let client = TcpStream::connect(addr).unwrap();
        let Accepted::Sock(sock) = listener.accept_or(&stop).unwrap() else {
            panic!("stopped")
        };
        (&client).write_all(b"x").unwrap();
        let mut got = [0];
        sock.read_full_by(&mut got, Instant::now() + Duration::from_secs(5))
            .unwrap();
        assert_eq!(&got, b"x");
        sock.discard_unsent();
        let waiting = std::thread::spawn(move || matches!(listener.accept_or(&stop), Ok(Accepted::Stopped)));
        std::thread::sleep(Duration::from_millis(20));
        drop(stopper);
        assert!(waiting.join().unwrap());
    }

    #[test]
    fn only_addresses_of_this_machine_stay_here() {
        crate::testing::limit();
        let stays = |text: &str| Bound::Tcp(text.parse().unwrap()).stays_here();
        assert!(stays("127.0.0.1:1"));
        assert!(stays("127.9.9.9:1"));
        assert!(stays("[::1]:1"));
        assert!(stays("[::ffff:127.0.0.1]:1"));
        assert!(!stays("0.0.0.0:1"));
        assert!(!stays("192.0.2.1:1"));
        assert!(!stays("[::]:1"));
        assert!(!stays("[2001:db8::1]:1"));
        assert!(Bound::Unix.stays_here());
    }
}
