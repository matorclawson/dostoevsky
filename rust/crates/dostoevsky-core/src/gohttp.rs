//! What a handler and a caller see of HTTP: the part of Go's `net/http` that `peers.go` and
//! `clienthttp/handler.go` are written against. There is no Go file for it. Nothing here opens a socket: the
//! server and the client that do are in `dostoevsky-server`, and a test can stand in for either.

use crate::errors::Result;
use crate::node::Context;

/// Why a request's body could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyError {
    /// It is longer than the limit. Go's `*http.MaxBytesError`.
    TooLarge,
    /// Any other failure of the read.
    Failed,
}

/// A request as a handler reads it. Go's `*http.Request`.
pub trait Request {
    fn method(&self) -> &str;
    /// The path, with its escapes taken out. Go's `r.URL.Path`.
    fn path(&self) -> &str;
    /// What follows the first `?`, as it was sent. Go's `r.URL.RawQuery`.
    fn raw_query(&self) -> &str;
    /// The first value of a header, by a name in any case. Go's `r.Header.Get`.
    fn header(&self, name: &str) -> Option<&[u8]>;
    /// Return a header only when exactly one field with that name was received.
    /// Implementations unable to establish uniqueness must return None.
    fn unique_header(&self, _name: &str) -> Option<&[u8]> {
        None
    }
    /// Whether the request is of HTTP/1.1 or later. Go's `r.ProtoAtLeast(1, 1)`.
    fn at_least_1_1(&self) -> bool {
        true
    }
    /// Ends when the request is given up. Go's `r.Context()`.
    fn context(&self) -> Context;
    /// The whole body, if it is no longer than `limit`. Go's `io.ReadAll(http.MaxBytesReader(w, r.Body, limit))`.
    fn body(&mut self, limit: usize) -> std::result::Result<Vec<u8>, BodyError>;
}

/// Go's `textproto.CanonicalMIMEHeaderKey`: the first letter and every letter after a hyphen in upper case, the
/// other letters in lower case, so `Dostoevsky-ID` is written `Dostoevsky-Id`. A name with a byte that the name
/// of a header cannot hold is left as it is.
pub fn canonical(name: &str) -> String {
    let named = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    if !name.bytes().all(named) {
        return name.to_string();
    }
    let mut out = String::with_capacity(name.len());
    let mut upper = true;
    for c in name.chars() {
        out.push(if upper {
            c.to_ascii_uppercase()
        } else {
            c.to_ascii_lowercase()
        });
        upper = c == '-';
    }
    out
}

/// What a handler answers. Go's calls on an `http.ResponseWriter`, gathered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    /// Names as Go's canonical form writes them, each once, in the order they were set.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn new(status: u16) -> Response {
        Response {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// Go's `w.Header().Set`, which keeps a name in its canonical form whatever the handler wrote.
    pub fn set(&mut self, name: &str, value: impl Into<String>) {
        let value = value.into();
        match self.headers.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
            Some(held) => held.1 = value,
            None => self.headers.push((canonical(name), value)),
        }
    }

    /// Go's `w.Header().Get`.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Go's `http.Error` on a writer that holds these headers: the text and a line feed, as plain text.
    pub fn error(mut self, text: &str, status: u16) -> Response {
        self.headers.retain(|(n, _)| !n.eq_ignore_ascii_case("Content-Length"));
        self.set("Content-Type", "text/plain; charset=utf-8");
        self.set("X-Content-Type-Options", "nosniff");
        self.status = status;
        self.body = format!("{text}\n").into_bytes();
        self
    }

    /// Go's `http.NotFound`.
    pub fn not_found() -> Response {
        Response::new(200).error("404 page not found", 404)
    }
}

/// Go's `http.Handler`.
pub trait Handler: Send + Sync {
    fn serve(&self, r: &mut dyn Request) -> Response;
}

/// What came back from a request a client made: the status and the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answered {
    pub status: u16,
    /// At most the limit the caller gave, and one byte more when the body is longer than that.
    pub body: Vec<u8>,
}

/// The one thing `peers.go` asks of an `*http.Client`: a POST that follows no redirect.
pub trait Client: Send + Sync {
    /// Sends `body` to `url` with these headers and reads up to `limit` + 1 bytes of the answer's body. It ends
    /// with an error when `ctx` does. The body of an answer whose status is not 200 need not be read, and may
    /// be given as empty: the mesh, like Go's, asks for the status first and reads nothing of such an answer.
    fn post(&self, ctx: &Context, url: &str, headers: &[(&str, &str)], body: &[u8], limit: usize) -> Result<Answered>;
}

/// Go's `subtle.ConstantTimeCompare(a, b) == 1`: the time taken does not depend on where two texts of one
/// length differ. Texts of different lengths are told apart at once, as in Go.
pub fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut differ = 0u8;
    for (x, y) in a.iter().zip(b) {
        differ |= std::hint::black_box(x ^ y);
    }
    std::hint::black_box(differ) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_is_plain_text_and_keeps_the_other_headers() {
        let mut r = Response::new(200);
        r.set("Cache-Control", "no-store");
        r.set("Content-Type", "application/octet-stream");
        r.set("content-length", "7");
        let r = r.error("unauthorized", 401);
        assert_eq!(r.status, 401);
        assert_eq!(r.body, b"unauthorized\n");
        assert_eq!(
            r.headers,
            [
                ("Cache-Control".to_string(), "no-store".to_string()),
                ("Content-Type".to_string(), "text/plain; charset=utf-8".to_string()),
                ("X-Content-Type-Options".to_string(), "nosniff".to_string()),
            ]
        );
        assert_eq!(Response::not_found().body, b"404 page not found\n");
    }

    #[test]
    fn bytes_are_the_same_or_not() {
        assert!(same_bytes(b"", b""));
        assert!(same_bytes(b"Bearer abc", b"Bearer abc"));
        assert!(!same_bytes(b"Bearer abc", b"Bearer abd"));
        assert!(!same_bytes(b"Bearer abc", b"Bearer ab"));
    }
}
