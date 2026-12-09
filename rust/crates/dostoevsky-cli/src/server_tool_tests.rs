//! Go's `cmd/dostoevsky-server/main_test.go` and `ancestry_test.go`.

use super::*;
use std::os::unix::fs::symlink;

/// A unix socket path is limited to about 100 bytes, so the test directory is kept short. Go's `shortDir`.
/// It is made in `/tmp`, or in the directory `DOSTOEVSKY_TEST_SHORT_DIR` names: a run whose sandbox denies
/// `/tmp` names a short one it may write to.
struct ShortDir(PathBuf);

fn short_dir() -> ShortDir {
    let base = match std::env::var_os("DOSTOEVSKY_TEST_SHORT_DIR") {
        Some(named) => PathBuf::from(named),
        None => PathBuf::from("/tmp"),
    };
    for number in 0.. {
        let dir = base.join(format!("ds{}-{number}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return ShortDir(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", dir.display()),
        }
    }
    unreachable!()
}

impl Drop for ShortDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn mkdir(path: &Path, mode: u32) {
    std::fs::create_dir(path).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn mode_of(path: &Path) -> u32 {
    std::fs::symlink_metadata(path).unwrap().mode() & 0o777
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

/// Whether this process may bind a unix socket at all: a sandbox may refuse it, and then these tests have
/// nothing to say about listening.
fn may_listen(base: &Path) -> bool {
    match UnixListener::bind(base.join("probe")) {
        Ok(_) => std::fs::remove_file(base.join("probe")).is_ok(),
        Err(e) => {
            not_listening(&e);
            false
        }
    }
}

#[test]
fn a_unix_socket_is_private() {
    crate::testing::limit();
    let base = short_dir();
    if !may_listen(&base.0) {
        return;
    }
    let path = base.0.join("run").join("s");
    let held = listen_unix(&path).unwrap();
    // The path is the resolved one, which on some systems is not the one given: `/tmp` may be a link.
    assert_eq!(mode_of(&dir_of(&held.path)), 0o700);
    assert_eq!(mode_of(&held.path), 0o600);
    let resolved = held.path.clone();
    drop(held);
    assert!(
        std::fs::symlink_metadata(&resolved).is_err(),
        "the socket is removed when the listener goes"
    );
}

#[test]
fn unix_socket_refusals() {
    crate::testing::limit();
    let base = short_dir();
    let open = base.0.join("open");
    mkdir(&open, 0o755);
    let private = base.0.join("private");
    mkdir(&private, 0o700);
    let link = base.0.join("link");
    symlink(&private, &link).unwrap();
    let file = private.join("file");
    std::fs::write(&file, b"keep").unwrap();
    let pointer = private.join("pointer");
    symlink(&file, &pointer).unwrap();
    for path in [open.join("s"), link.join("s"), file.clone(), pointer] {
        assert!(listen_unix(&path).is_err(), "{} accepted", path.display());
    }
    assert_eq!(std::fs::read(&file).unwrap(), b"keep");
    for path in ["", "/", "dir/", "../s"] {
        let said = listen_unix(Path::new(path)).unwrap_err();
        assert!(
            said.contains("must name a socket inside its own directory"),
            "{path:?}: {said}"
        );
    }
}

#[test]
fn a_stale_socket_of_ours_is_replaced() {
    crate::testing::limit();
    let base = short_dir();
    if !may_listen(&base.0) {
        return;
    }
    let path = base.0.join("run").join("s");
    let mut first = listen_unix(&path).unwrap();
    // Leave the file behind, as a killed process would.
    first.unlink = false;
    let resolved = first.path.clone();
    drop(first);
    assert!(std::fs::symlink_metadata(&resolved).unwrap().file_type().is_socket());
    drop(listen_unix(&path).unwrap());
}

#[test]
fn a_live_socket_is_not_displaced() {
    crate::testing::limit();
    let base = short_dir();
    if !may_listen(&base.0) {
        return;
    }
    let path = base.0.join("run").join("s");
    let first = listen_unix(&path).unwrap();
    let said = listen_unix(&path).unwrap_err();
    assert!(said.contains("another server holds the socket path"), "{said}");
    UnixStream::connect(&first.path).expect("the first listener was disturbed");

    // A listener that holds no lock is not displaced either.
    let other = dir_of(&first.path).join("o");
    let _foreign = UnixListener::bind(&other).unwrap();
    let said = listen_unix(&other).unwrap_err();
    assert!(said.contains("is in use"), "{said}");
}

#[test]
fn a_unix_socket_refuses_a_writable_ancestor() {
    crate::testing::limit();
    let base = short_dir();
    let shared = base.0.join("shared");
    mkdir(&shared, 0o777);
    let path = shared.join("run").join("s");
    let said = listen_unix(&path).unwrap_err();
    assert!(said.contains("is writable by other users and is not sticky"), "{said}");
    // The same layout under a sticky directory is accepted: others cannot move our entry.
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o1777)).unwrap();
    if may_listen(&base.0) {
        drop(listen_unix(&path).unwrap());
    }
}

#[test]
fn a_unix_socket_refuses_a_link_through_a_writable_directory() {
    crate::testing::limit();
    let base = short_dir();
    let (shared, safe) = (base.0.join("shared"), base.0.join("safe"));
    for dir in [shared.clone(), shared.join("t"), safe.clone()] {
        mkdir(&dir, 0o700);
    }
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o777)).unwrap();
    // safe/link leads through shared, where another user could replace t.
    symlink(shared.join("t"), safe.join("link")).unwrap();
    let said = listen_unix(&safe.join("link").join("run").join("s")).unwrap_err();
    assert!(said.contains("is writable by other users and is not sticky"), "{said}");
    let made = std::fs::symlink_metadata(shared.join("t").join("run"));
    assert!(made.is_err(), "a directory was created before the path was refused");
}

#[test]
fn a_path_is_split_and_resolved_as_go_does() {
    crate::testing::limit();
    assert_eq!(split(b"/a/b/s"), (&b"/a/b/"[..], &b"s"[..]));
    assert_eq!(split(b"s"), (&b""[..], &b"s"[..]));
    assert_eq!(dir_of(Path::new("/a/b")), Path::new("/a"));
    assert_eq!(dir_of(Path::new("/a")), Path::new("/"));
    assert_eq!(dir_of(Path::new("/")), Path::new("/"));
    let base = short_dir();
    mkdir(&base.0.join("d"), 0o700);
    symlink("d", base.0.join("l")).unwrap();
    let resolved = trusted_dir(&base.0.join("l").join(".").join("..").join("d")).unwrap();
    assert_eq!(resolved.file_name().unwrap(), "d");
    assert!(!resolved.to_string_lossy().contains("/l"), "{}", resolved.display());
    let missing = trusted_dir(&base.0.join("none")).unwrap_err();
    assert!(
        missing.starts_with("lstat ") && missing.ends_with("no such file or directory"),
        "{missing}"
    );
}

/// The command refuses what Go's refuses before it opens anything, with Go's words and status.
#[test]
fn the_command_refuses_before_it_opens_a_store() {
    crate::testing::limit();
    let run_with = |args: &[&str]| {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let status = run(OsStr::new("dostoevsky-server"), &args, &mut out, &mut err);
        (status, String::from_utf8(err).unwrap())
    };
    let (status, said) = run_with(&["-journal-cap", "-1"]);
    assert!(
        status == 1 && said.ends_with(" limits must be non-negative\n"),
        "{status} {said}"
    );
    // The time of day comes first, as Go's log writes it.
    let stamp = said.as_bytes();
    assert!(
        stamp[4] == b'/' && stamp[7] == b'/' && stamp[10] == b' ' && stamp[13] == b':',
        "{said}"
    );
    let (status, said) = run_with(&["-tls-cert", "c"]);
    assert!(
        status == 1 && said.ends_with(" set both -tls-cert and -tls-key, or neither\n"),
        "{said}"
    );
    let (status, said) = run_with(&["-partitions", "x"]);
    assert!(
        status == 2 && said.starts_with("invalid value \"x\" for flag -partitions: parse error\n"),
        "{said}"
    );
    let (status, said) = run_with(&["-h"]);
    assert!(
        status == 0 && said.contains("  -segmented\n    \tcreate a segmented store in a new directory\n"),
        "{said}"
    );
    assert!(said.contains("  -listen string\n    \tTCP listen address; non-loopback requires -tls-cert and -tls-key (default \"127.0.0.1:8788\")\n"), "{said}");
}
