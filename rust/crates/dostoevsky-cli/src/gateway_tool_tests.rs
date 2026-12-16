//! Go's `cmd/dostoevsky-gateway/main_test.go`, and the texts of what the command refuses.

use super::*;
use crate::server_tool::tests::not_listening;

#[test]
fn check_listen_refuses_plaintext_off_loopback() {
    crate::testing::limit();
    for addr in ["127.0.0.1:8787", "[::1]:8787", "localhost:8787", "127.5.5.5:1"] {
        check_listen(addr.as_bytes(), false).unwrap_or_else(|e| panic!("{addr} refused: {e}"));
    }
    for addr in [
        ":8787",
        "0.0.0.0:8787",
        "[::]:8787",
        "10.0.0.5:8787",
        "example.com:8787",
        "gateway.internal:80",
    ] {
        assert!(
            check_listen(addr.as_bytes(), false).is_err(),
            "{addr} accepted in plaintext"
        );
        check_listen(addr.as_bytes(), true).unwrap_or_else(|e| panic!("{addr} refused with TLS: {e}"));
    }
    assert!(
        check_listen(b"no-port", false).is_err(),
        "an address without a port was accepted"
    );
}

#[test]
fn check_listen_says_what_go_says() {
    crate::testing::limit();
    assert_eq!(
        check_listen(b"no-port", false).unwrap_err(),
        r#"listen address "no-port": address no-port: missing port in address"#
    );
    assert_eq!(
        check_listen(b"", true).unwrap_err(),
        r#"listen address "": missing port in address"#
    );
    assert_eq!(
        check_listen(b"0.0.0.0:8787", false).unwrap_err(),
        "refusing to serve the whole-store token in plaintext on \"0.0.0.0:8787\": use a loopback address or set \
         -tls-cert and -tls-key"
    );
    for (addr, why) in [
        ("a:b:c", "too many colons in address"),
        ("[::1", "missing ']' in address"),
        ("[::1]", "missing port in address"),
        ("[::1]x:1", "missing port in address"),
        ("[::1]:2:1", "too many colons in address"),
        ("[[::1]:1", "unexpected '[' in address"),
        ("a]:1", "unexpected ']' in address"),
        ("a[:1", "unexpected '[' in address"),
    ] {
        assert_eq!(
            split_host_port(addr.as_bytes()).unwrap_err(),
            format!("address {addr}: {why}"),
            "{addr}"
        );
    }
    assert_eq!(split_host_port(b"[::1]:80").unwrap(), (&b"::1"[..], &b"80"[..]));
    assert_eq!(split_host_port(b"host:").unwrap(), (&b"host"[..], &b""[..]));
    assert_eq!(split_host_port(b":80").unwrap(), (&b""[..], &b"80"[..]));
    // An IPv4 address written as IPv6 is taken for what it is.
    check_listen(b"[::ffff:127.0.0.1]:1", false).unwrap();
    assert!(check_listen(b"[::ffff:10.0.0.1]:1", false).is_err());
    // A name is not looked up, and only this spelling is the machine itself.
    assert!(check_listen(b"LOCALHOST:1", false).is_err());
}

#[test]
fn new_token_is_long_random_and_unique() {
    crate::testing::limit();
    let (a, b) = (new_token().unwrap(), new_token().unwrap());
    assert_eq!(a.len(), 43, "{a}");
    assert!(
        a.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
        "{a}"
    );
    let standard: String = a
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            c => c,
        })
        .chain(['='])
        .collect();
    let raw = dostoevsky_format::base64::decode(&standard).unwrap_or_else(|| panic!("token {a}"));
    assert_eq!(raw.len(), 32);
    assert_ne!(a, b, "two tokens were identical");
}

#[test]
fn the_bound_address_is_checked_not_only_the_flag() {
    crate::testing::limit();
    for addr in ["127.0.0.1:0", "localhost:0", "[::1]:0"] {
        match listen(addr, false) {
            Ok(ln) => assert!(is_loopback(ln.local_addr().unwrap().ip()), "{addr} bound to {ln:?}"),
            Err(e) if e.contains("operation not permitted") => {
                not_listening(&std::io::Error::new(std::io::ErrorKind::PermissionDenied, e));
            }
            // IPv6 may not be there.
            Err(e) => eprintln!("{addr}: {e}"),
        }
    }
    for a in ["0.0.0.0:1", "[::]:1", "10.0.0.5:1"] {
        let a = Bound::Tcp(a.parse().unwrap());
        assert!(check_bound(&a, false).is_err(), "{a:?} accepted without TLS");
        check_bound(&a, true).unwrap();
    }
    assert!(check_bound(&Bound::Unix, false).is_err());
    check_bound(&Bound::Unix, true).unwrap();
    check_bound(&Bound::Tcp("127.9.9.9:1".parse().unwrap()), false).unwrap();
    assert_eq!(
        check_bound(&Bound::Tcp("[::]:1".parse().unwrap()), false).unwrap_err(),
        "refusing to serve the whole-store token in plaintext: the listener is bound to [::]:1, which is not loopback"
    );
}

fn ran(args: &[&str]) -> (i32, String, String) {
    let args: Vec<OsString> = args.iter().map(OsString::from).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let status = run(OsStr::new("dostoevsky-gateway"), &args, &mut out, &mut err);
    (status, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

/// What is refused before the token is looked at, which a test cannot set for itself alone.
#[test]
fn the_command_refuses_before_it_opens_anything() {
    crate::testing::limit();
    let (status, out, err) = ran(&["-gen-token"]);
    assert_eq!((status, out.len(), err.as_str()), (0, 44, ""), "{out}");
    assert!(out.ends_with('\n'));

    for (args, said) in [
        (&["-tls-cert", "c"][..], "set both -tls-cert and -tls-key, or neither"),
        (&["-tls-key=k"][..], "set both -tls-cert and -tls-key, or neither"),
        (
            &["-listen", "nowhere"][..],
            r#"listen address "nowhere": address nowhere: missing port in address"#,
        ),
        (
            &["-listen", ":8787"][..],
            "refusing to serve the whole-store token in plaintext on \":8787\": use a loopback address or set \
             -tls-cert and -tls-key",
        ),
    ] {
        let (status, out, err) = ran(args);
        assert_eq!((status, out.as_str()), (1, ""), "{args:?}");
        // After the time of day, which is 19 characters and a space.
        assert_eq!(&err[20..], format!("{said}\n"), "{args:?}");
    }
    let (status, _, err) = ran(&["-partitions", "x"]);
    assert_eq!(status, 2);
    assert!(
        err.starts_with("invalid value \"x\" for flag -partitions: parse error\n"),
        "{err}"
    );
    assert_eq!(ran(&["-h"]).0, 0);
}
