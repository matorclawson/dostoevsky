//! Mirrors `cmd/dostoevsky-server/main.go`: a single embedded node behind the native wire protocol
//! (`docs/wire-v1.md`). Row 11 of the port.
//!
//! The token in `DOSTOEVSKY_TOKEN` grants access to the whole store, so the server listens on loopback by
//! default and refuses any other address. Go's server serves other addresses with TLS; this one has no TLS yet,
//! and refuses `-tls-cert` and `-tls-key`.

use crate::goflag::{FlagSet, Stopped};
use dostoevsky_core::errors::{go_io_text, named};
use dostoevsky_core::journal::{clean_path, join};
use dostoevsky_core::node::{config_from_json, Node};
use dostoevsky_server::server::{Config, Error as ServeError, Server};
use dostoevsky_server::sock::Listener;
use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata};
use std::io::Write;
use std::net::TcpListener;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

pub(crate) mod sys {
    use std::ffi::{c_int, c_void};
    use std::sync::atomic::{AtomicI32, Ordering};

    extern "C" {
        pub fn geteuid() -> u32;
        pub fn flock(fd: c_int, operation: c_int) -> c_int;
        /// The handler is a function's address, as the other tool of this crate declares it.
        fn signal(signum: c_int, handler: usize) -> usize;
        fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
        fn time(into: *mut i64) -> i64;
        fn localtime_r(time: *const i64, into: *mut Tm) -> *mut Tm;
    }
    pub const LOCK_EX: c_int = 2;
    pub const LOCK_NB: c_int = 4;
    const SIGINT: c_int = 2;
    const SIGTERM: c_int = 15;

    /// `O_NOFOLLOW`, where its number is known. Elsewhere the path is looked at before it is opened.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub const NO_FOLLOW: Option<c_int> = Some(0o400000);
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    pub const NO_FOLLOW: Option<c_int> = Some(0o100000);
    #[cfg(target_os = "macos")]
    pub const NO_FOLLOW: Option<c_int> = Some(0x0100);
    #[cfg(not(any(
        all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")),
        target_os = "macos"
    )))]
    pub const NO_FOLLOW: Option<c_int> = None;

    /// The system's `struct tm`: nine numbers, and then what differs between systems and is not read here.
    #[repr(C)]
    pub struct Tm {
        pub second: c_int,
        pub minute: c_int,
        pub hour: c_int,
        pub day: c_int,
        pub month: c_int,
        pub year: c_int,
        _rest: [c_int; 3],
        _beyond: [u64; 4],
    }

    /// The time of day here, as Go's `log` prints it: `2006/01/02 15:04:05`.
    pub fn stamp() -> String {
        let mut tm = Tm {
            second: 0,
            minute: 0,
            hour: 0,
            day: 0,
            month: 0,
            year: 0,
            _rest: [0; 3],
            _beyond: [0; 4],
        };
        // SAFETY: `time` is given no place to write, and `localtime_r` writes one `struct tm` into `tm`, which
        // is at least as large as the system's on every system this builds for.
        let filled = unsafe {
            let now = time(std::ptr::null_mut());
            localtime_r(&now, &mut tm)
        };
        if filled.is_null() {
            return String::new();
        }
        let (year, month) = (tm.year + 1900, tm.month + 1);
        format!(
            "{year:04}/{month:02}/{:02} {:02}:{:02}:{:02}",
            tm.day, tm.hour, tm.minute, tm.second
        )
    }

    /// Where a signal's handler writes: one end of a pair of sockets.
    static TOLD: AtomicI32 = AtomicI32::new(-1);

    extern "C" fn told(_: c_int) {
        let fd = TOLD.load(Ordering::SeqCst);
        // SAFETY: `write` may be called from a signal's handler, and one byte that lives across the call is
        // given to it. The descriptor stays open for the life of the process.
        let _ = unsafe { write(fd, [0u8].as_ptr().cast(), 1) };
    }

    /// Has an interrupt or a request to end write one byte to `fd`. Go's `signal.Notify`.
    pub fn tell(fd: c_int) {
        TOLD.store(fd, Ordering::SeqCst);
        // SAFETY: the handler does nothing but one `write`, and both numbers are signals.
        unsafe {
            let handler = told as extern "C" fn(c_int) as usize;
            signal(SIGINT, handler);
            signal(SIGTERM, handler);
        }
    }
}

fn text(bytes: &OsStr) -> String {
    String::from_utf8_lossy(bytes.as_bytes()).into_owned()
}

/// Go's `main`: the exit status. An error is written as Go's `log.Fatal` writes it, after the time of day.
pub fn run(program: &OsStr, args: &[OsString], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut flags = FlagSet::new(program);
    flags.text(
        "listen",
        "127.0.0.1:8788",
        "TCP listen address; non-loopback requires -tls-cert and -tls-key",
    );
    flags.text("unix", "", "listen on this unix socket path instead of TCP");
    flags.text("data", ".dev/server-data", "journal directory");
    flags.int(
        "partitions",
        1,
        "partitions per dynamic topic; fixed for directory lifetime",
    );
    flags.text("tls-cert", "", "TLS certificate file (PEM)");
    flags.text("tls-key", "", "TLS private key file (PEM)");
    flags.int("journal-cap", 0, "maximum journal bytes (zero is unlimited)");
    flags.int(
        "read-tasks",
        0,
        "maximum server-wide read and position tasks (zero selects the default)",
    );
    flags.bool("segmented", "create a segmented store in a new directory");
    match flags.parse(args, err) {
        // Go's command-line flag set exits on an error: 0 when help was asked for, 2 otherwise.
        Err(Stopped::Help) => return 0,
        Err(Stopped::Failed) => return 2,
        Ok(()) => {}
    }
    match work(&flags, out) {
        Ok(()) => 0,
        Err(message) => {
            let _ = err.write_all(format!("{} {message}\n", sys::stamp()).as_bytes());
            1
        }
    }
}

/// Go's `run`.
fn work(flags: &FlagSet, out: &mut dyn Write) -> Result<(), String> {
    let (journal_cap, read_tasks) = (flags.get_int("journal-cap"), flags.get_int("read-tasks"));
    if journal_cap < 0 || read_tasks < 0 {
        return Err("limits must be non-negative".into());
    }
    let (cert, key) = (flags.get("tls-cert"), flags.get("tls-key"));
    if cert.is_empty() != key.is_empty() {
        return Err("set both -tls-cert and -tls-key, or neither".into());
    }
    let cfg = Config {
        max_read_tasks: read_tasks as usize,
        token: std::env::var_os("DOSTOEVSKY_TOKEN").unwrap_or_default().into_vec(),
        ..Default::default()
    };
    if cfg.token.len() < 16 {
        return Err("set DOSTOEVSKY_TOKEN to at least 16 bytes; make one with: dostoevsky-gateway -gen-token".into());
    }
    if !cert.is_empty() {
        return Err(
            "this server has no TLS yet: -tls-cert and -tls-key are refused, and it serves loopback \
                    and unix sockets only"
                .into(),
        );
    }
    let parts = flags.get_int("partitions");
    let config =
        config_from_json(format!(r#"{{"Node":"local","Nodes":["local"],"Topics":{{"*":{parts}}}}}"#).as_bytes())
            .map_err(|e| e.to_string())?;
    let dir = Path::new(flags.get("data"));
    let opened = if flags.is_set("segmented") {
        Node::open_segmented(dir, &config)
    } else {
        Node::open(dir, &config)
    };
    let node = opened.map_err(|e| e.to_string())?;
    // Go's deferred calls: the server is closed before the node, however this returns.
    let served = serve(flags, cfg, journal_cap, &node, out);
    let _ = node.close();
    served
}

/// The part of Go's `run` after the node is open.
fn serve(
    flags: &FlagSet,
    cfg: Config,
    journal_cap: i64,
    node: &std::sync::Arc<Node>,
    out: &mut dyn Write,
) -> Result<(), String> {
    node.set_journal_cap(journal_cap).map_err(|e| e.to_string())?;
    let srv = Server::new(std::sync::Arc::new(node.clone()), cfg).map_err(|e| e.to_string())?;
    let unix = flags.get("unix");
    let (listener, bound, held) = if unix.is_empty() {
        let listener = listen_tcp(&text(flags.get("listen"))).inspect_err(|_| srv.close())?;
        let bound = listener
            .local_addr()
            .map_or_else(|_| text(flags.get("listen")), |a| a.to_string());
        (Listener::Tcp(listener), bound, None)
    } else {
        let held = listen_unix(Path::new(unix)).inspect_err(|_| srv.close())?;
        let listener = held.listener.try_clone().map_err(|e| {
            srv.close();
            go_io_text(&e)
        })?;
        (Listener::Unix(listener), text(held.path.as_os_str()), Some(held))
    };
    // What ends the wait: the serving stops, or a signal comes.
    let (ended, wait) = mpsc::channel::<Option<ServeError>>();
    let told = UnixStream::pair().map_err(|e| {
        srv.close();
        go_io_text(&e)
    })?;
    {
        use std::os::fd::IntoRawFd;
        // The end the handler writes to stays open for the life of the process.
        sys::tell(told.1.into_raw_fd());
        let (ended, mut told) = (ended.clone(), told.0);
        std::thread::spawn(move || {
            use std::io::Read;
            if matches!(told.read(&mut [0u8; 1]), Ok(1)) {
                let _ = ended.send(None);
            }
        });
    }
    // Serve checks the address actually bound and refuses plaintext off this machine.
    let serving = {
        let srv = srv.clone();
        std::thread::spawn(move || {
            let _ = ended.send(Some(srv.serve(listener)));
        })
    };
    let _ = out.write_all(format!("listening {bound} (tls=false)\n").as_bytes());
    let _ = out.flush();
    let outcome = match wait.recv() {
        Ok(Some(e)) => Err(e.to_string()),
        _ => Ok(()),
    };
    srv.close();
    let _ = serving.join();
    // Go's listener removes its socket when it is closed, while the path is still locked.
    drop(held);
    outcome
}

/// Go's `net.Listen("tcp", addr)`, for the addresses Go's takes that the standard library does not: a port with
/// no host is every address of this machine, and so is a port at `0.0.0.0`, which Go listens to in both
/// families where the machine has both, and names `[::]`.
pub(crate) fn listen_tcp(addr: &str) -> Result<TcpListener, String> {
    let every = match addr.rsplit_once(':') {
        Some((host, port)) if host.is_empty() || host == "0.0.0.0" => Some(port),
        _ => None,
    };
    let tried = match every {
        Some(port) => {
            TcpListener::bind(format!("[::]:{port}")).or_else(|_| TcpListener::bind(format!("0.0.0.0:{port}")))
        }
        None => TcpListener::bind(addr),
    };
    tried.map_err(|e| format!("listen tcp {addr}: {}", go_io_text(&e)))
}

fn owned_by_us(info: &Metadata) -> bool {
    // SAFETY: the call takes nothing and cannot fail.
    info.uid() == unsafe { sys::geteuid() }
}

/// A unix listener that holds the lock of its socket path until it is dropped, when the socket is removed
/// first, while the path is still locked. Go's `unixListener`.
#[derive(Debug)]
pub struct UnixHeld {
    pub listener: UnixListener,
    pub path: PathBuf,
    /// Whether the socket is removed when this is dropped. Go's `SetUnlinkOnClose`.
    pub unlink: bool,
    _lock: File,
}

impl Drop for UnixHeld {
    fn drop(&mut self) {
        if self.unlink {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn shown(path: &Path) -> String {
    path.display().to_string()
}

/// Takes the lock that says who owns the socket path. The file stays: removing it would let two servers lock
/// different files. Go's `lockPath`.
fn lock_path(path: &Path) -> Result<File, String> {
    let mut name = path.as_os_str().to_os_string();
    name.push(".lock");
    let name = PathBuf::from(name);
    let mut options = std::fs::OpenOptions::new();
    options.create(true).read(true).write(true).mode(0o600);
    match sys::NO_FOLLOW {
        Some(flag) => {
            options.custom_flags(flag);
        }
        None => {
            if std::fs::symlink_metadata(&name).is_ok_and(|info| info.file_type().is_symlink()) {
                return Err(format!("open {}: too many levels of symbolic links", shown(&name)));
            }
        }
    }
    let file = options.open(&name).map_err(|e| named("open", &name, e).to_string())?;
    use std::os::fd::AsRawFd;
    // SAFETY: the descriptor is the open file's, which lives across the call.
    if unsafe { sys::flock(file.as_raw_fd(), sys::LOCK_EX | sys::LOCK_NB) } != 0 {
        let why = go_io_text(&std::io::Error::last_os_error());
        return Err(format!("another server holds the socket path {}: {why}", shown(path)));
    }
    Ok(file)
}

fn lstat(path: &Path) -> Result<Metadata, String> {
    std::fs::symlink_metadata(path).map_err(|e| named("lstat", path, e).to_string())
}

/// Go's `filepath.Dir`.
fn dir_of(path: &Path) -> PathBuf {
    let bytes = path.as_os_str().as_bytes();
    let cut = bytes.iter().rposition(|&c| c == b'/').map_or(0, |at| at + 1);
    clean_path(Path::new(OsStr::from_bytes(&bytes[..cut])))
}

/// Resolves the existing directory `dir` one component at a time and returns the path with no symbolic link
/// left in it. Every directory passed through, including those a link leads through, and `dir` itself, must
/// belong to root or to this user and must not be writable by group or others unless it is sticky (as `/tmp`
/// is); every link followed must belong to root or to this user. Clients send the token to the socket below it,
/// so no other user may be able to move or redirect it. Go's `trustedDir`.
fn trusted_dir(dir: &Path) -> Result<PathBuf, String> {
    let mut dir = dir.as_os_str().as_bytes().to_vec();
    if dir.first() != Some(&b'/') {
        let wd = std::env::current_dir().map_err(|e| format!("getwd: {}", go_io_text(&e)))?;
        dir = [wd.as_os_str().as_bytes(), &b"/"[..], &dir[..]].concat();
    }
    let check = |p: &Path, info: &Metadata| -> Result<(), String> {
        if info.uid() != 0 && !owned_by_us(info) {
            return Err(format!("socket path: {} belongs to another user", shown(p)));
        }
        if info.is_dir() && info.mode() & 0o022 != 0 && info.mode() & 0o1000 == 0 {
            return Err(format!(
                "socket path: {} is writable by other users and is not sticky",
                shown(p)
            ));
        }
        Ok(())
    };
    let root = Path::new("/");
    check(root, &lstat(root)?)?;
    // Not cleaned first: ".." after a link means the parent of the link's target.
    let mut at = root.to_path_buf();
    // The names still to pass, the next one last.
    let mut rest: Vec<Vec<u8>> = dir.split(|&c| c == b'/').rev().map(<[u8]>::to_vec).collect();
    let mut links = 0;
    while let Some(name) = rest.pop() {
        match name.as_slice() {
            b"" | b"." => continue,
            b".." => {
                at = dir_of(&at);
                continue;
            }
            _ => {}
        }
        let next = join(&at, OsStr::from_bytes(&name));
        let info = lstat(&next)?;
        check(&next, &info)?;
        if info.file_type().is_symlink() {
            links += 1;
            if links > 40 {
                return Err(format!("socket path: too many symbolic links at {}", shown(&next)));
            }
            let target = std::fs::read_link(&next).map_err(|e| named("readlink", &next, e).to_string())?;
            let target = target.as_os_str().as_bytes();
            if target.first() == Some(&b'/') {
                at = root.to_path_buf();
            }
            rest.extend(target.split(|&c| c == b'/').rev().map(<[u8]>::to_vec));
            continue;
        }
        if !info.is_dir() {
            return Err(format!("socket path: {} is not a directory", shown(&next)));
        }
        at = next;
    }
    Ok(at)
}

/// Go's `filepath.Split`: the path up to and with its last separator, and what follows it.
fn split(path: &[u8]) -> (&[u8], &[u8]) {
    let cut = path.iter().rposition(|&c| c == b'/').map_or(0, |at| at + 1);
    path.split_at(cut)
}

fn trim_separators(mut path: &[u8]) -> &[u8] {
    while let [head @ .., b'/'] = path {
        path = head;
    }
    path
}

/// Creates the socket at `path` inside a directory only this user can enter. A socket this user left behind is
/// removed only under the path's lock and when nothing answers on it. Go's `listenUnix`.
pub fn listen_unix(path: &Path) -> Result<UnixHeld, String> {
    // The directory above the socket's own is resolved and checked before anything is created, and the socket
    // is bound at the resolved path.
    let (given, name) = split(path.as_os_str().as_bytes());
    let mut given = trim_separators(given);
    if given.is_empty() {
        given = b".";
    }
    let (mut above, mut own) = split(given);
    if above.is_empty() {
        above = b".";
    }
    // A bare socket name lives in the working directory, which is then checked itself.
    if given == b"." {
        above = b".";
        own = b"";
    }
    if (own.is_empty() && given != b".") || own == b"." || own == b".." || name.is_empty() {
        return Err(format!(
            "socket path {} must name a socket inside its own directory",
            shown(path)
        ));
    }
    let parent = trusted_dir(Path::new(OsStr::from_bytes(above)))?;
    let dir = join(&parent, OsStr::from_bytes(own));
    let path = join(&dir, OsStr::from_bytes(name));
    {
        use std::os::unix::fs::DirBuilderExt;
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(named("mkdir", &dir, e).to_string()),
            _ => {}
        }
    }
    let info = lstat(&dir)?;
    if !info.is_dir() || info.mode() & 0o077 != 0 || !owned_by_us(&info) {
        return Err(format!(
            "socket directory {} must be a directory of this user with mode 0700, not a link",
            shown(&dir)
        ));
    }
    let lock = lock_path(&path)?;
    let listener = bind_unix(&path)?;
    Ok(UnixHeld {
        listener,
        path,
        unlink: true,
        _lock: lock,
    })
}

/// Called with the path's lock held. Go's `bindUnix`.
fn bind_unix(path: &Path) -> Result<UnixListener, String> {
    match std::fs::symlink_metadata(path) {
        Ok(info) => {
            if !info.file_type().is_socket() || !owned_by_us(&info) {
                return Err(format!(
                    "refusing to start: {} exists and is not a socket of this user",
                    shown(path)
                ));
            }
            // A listener that did not take the lock may still be serving it.
            match UnixStream::connect(path) {
                Ok(_) => return Err(format!("refusing to start: {} is in use", shown(path))),
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {}
                Err(e) => {
                    let why = go_io_text(&e);
                    return Err(format!(
                        "refusing to replace {}: dial unix {}: connect: {why}",
                        shown(path),
                        shown(path)
                    ));
                }
            }
            std::fs::remove_file(path).map_err(|e| named("remove", path, e).to_string())?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(named("lstat", path, e).to_string()),
    }
    let listener =
        UnixListener::bind(path).map_err(|e| format!("listen unix {}: bind: {}", shown(path), go_io_text(&e)))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| named("chmod", path, e).to_string())?;
    Ok(listener)
}

#[cfg(test)]
#[path = "server_tool_tests.rs"]
pub(crate) mod tests;
