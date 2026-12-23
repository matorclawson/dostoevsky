//! Strict extraction of a future owner session cookie.
//!
//! Extraction does not authenticate a session. The caller must use an
//! independently provisioned owner authority, validate session lifecycle,
//! origin and CSRF, and bind any operation to that authority.

use dostoevsky_core::gohttp::Request;

const SESSION_NAME: &[u8] = b"__Host-dostoevsky-owner";

/// Extract one canonical 32-byte base64url session identifier from one
/// Cookie field. Multiple Cookie fields are refused by `unique_header`.
/// Unknown well-formed cookies are ignored; malformed or repeated owner
/// cookies are refused. This function never establishes owner identity.
pub fn owner_session_cookie(request: &dyn Request) -> Option<&[u8]> {
    let header = request.unique_header("cookie")?;
    if header.len() > 4096 || header.is_empty() {
        return None;
    }
    let mut session = None;
    for (index, item) in header.split(|&b| b == b';').enumerate() {
        // A single separating SP is allowed after a semicolon, never tabs or
        // whitespace around the name/value themselves.
        let item = if index > 0 {
            item.strip_prefix(b" ").unwrap_or(item)
        } else {
            item
        };
        let equal = item.iter().position(|&b| b == b'=')?;
        let (name, value) = (&item[..equal], &item[equal + 1..]);
        if name.is_empty()
            || !name
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(b))
        {
            return None;
        }
        // Reject quoted, control, whitespace and non-ASCII values: no alternate
        // encoding of the security cookie can be interpreted by another parser.
        if !value
            .iter()
            .all(|b| matches!(*b, 0x21 | 0x23..=0x2b | 0x2d..=0x3a | 0x3c..=0x5b | 0x5d..=0x7e))
        {
            return None;
        }
        if name == SESSION_NAME {
            if session.is_some()
                || value.len() != 43
                || !value
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
                || !matches!(
                    value[42],
                    b'A' | b'E'
                        | b'I'
                        | b'M'
                        | b'Q'
                        | b'U'
                        | b'Y'
                        | b'c'
                        | b'g'
                        | b'k'
                        | b'o'
                        | b's'
                        | b'w'
                        | b'0'
                        | b'4'
                        | b'8'
                )
            {
                return None;
            }
            session = Some(value);
        }
    }
    session
}

#[cfg(test)]
mod tests {
    use super::*;
    use dostoevsky_core::gohttp::BodyError;
    use dostoevsky_core::node::Context;

    struct Fake<'a>(Option<&'a [u8]>);
    impl Request for Fake<'_> {
        fn method(&self) -> &str {
            "POST"
        }
        fn path(&self) -> &str {
            "/"
        }
        fn raw_query(&self) -> &str {
            ""
        }
        fn header(&self, _: &str) -> Option<&[u8]> {
            self.0
        }
        fn unique_header(&self, name: &str) -> Option<&[u8]> {
            if name == "cookie" {
                self.0
            } else {
                None
            }
        }
        fn context(&self) -> Context {
            Context::background()
        }
        fn body(&mut self, _: usize) -> Result<Vec<u8>, BodyError> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn extracts_only_one_canonical_owner_cookie() {
        crate::testing::limit();
        let token = "_BCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopA";
        let good = format!("theme=dark; __Host-dostoevsky-owner={token}; other=x");
        assert_eq!(
            owner_session_cookie(&Fake(Some(good.as_bytes()))),
            Some(token.as_bytes())
        );
        let duplicate = format!("__Host-dostoevsky-owner={token}; __Host-dostoevsky-owner={token}");
        assert_eq!(owner_session_cookie(&Fake(Some(duplicate.as_bytes()))), None);
        for bad in [
            "theme=dark",
            "__Host-dostoevsky-owner=short",
            "__Host-dostoevsky-owner=ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopB",
            "__Host-dostoevsky-owner=ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopA; broken",
            "__Host-dostoevsky-owner=ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopA; x=\"quoted\"",
            "other=x;\t__Host-dostoevsky-owner=ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopA",
            "other=x;  __Host-dostoevsky-owner=ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopA",
        ] {
            assert_eq!(owner_session_cookie(&Fake(Some(bad.as_bytes()))), None, "{bad}");
        }
        assert_eq!(owner_session_cookie(&Fake(None)), None);
    }

    #[test]
    fn real_http_parser_refuses_ambiguous_cookie_syntax() {
        crate::testing::limit();
        use dostoevsky_core::gohttp::{Handler, Response};
        use dostoevsky_server::http::{HttpServer, Times};
        use dostoevsky_server::sock::Sock;
        use std::io::{Read, Write};
        use std::os::unix::net::UnixStream;
        use std::sync::Arc;
        use std::time::Duration;

        struct Check;
        impl Handler for Check {
            fn serve(&self, request: &mut dyn Request) -> Response {
                let mut response = Response::new(200);
                response.body = if owner_session_cookie(request).is_some() {
                    b"yes".to_vec()
                } else {
                    b"no".to_vec()
                };
                response
            }
        }
        let timeout = Duration::from_secs(5);
        let times = Times {
            read_header: timeout,
            read: timeout,
            write: timeout,
            idle: timeout,
        };
        let server = HttpServer::new(Arc::new(Check), times, Context::background());
        let cookie = "__Host-dostoevsky-owner=ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopA";
        for (headers, expected) in [
            (format!("Cookie: {cookie}\r\n"), "yes"),
            (format!("Cookie: {cookie}\r\nCookie: {cookie}\r\n"), "no"),
            (format!("Cookie: {cookie}\r\n \t\r\n"), "no"),
            (format!("Cookie: \t{cookie}\r\n"), "no"),
            (format!("Cookie: {cookie}; {cookie}\r\n"), "no"),
        ] {
            let (mut client, peer) = UnixStream::pair().unwrap();
            client.set_read_timeout(Some(timeout)).unwrap();
            server.accept(Sock::Unix(peer));
            write!(
                client,
                "GET / HTTP/1.1\r\nHost: h\r\n{headers}Connection: close\r\n\r\n"
            )
            .unwrap();
            let mut result = String::new();
            client.read_to_string(&mut result).unwrap();
            assert_eq!(result.split("\r\n\r\n").nth(1), Some(expected), "{headers:?}");
        }
        assert!(server.shutdown(timeout));
    }
}
