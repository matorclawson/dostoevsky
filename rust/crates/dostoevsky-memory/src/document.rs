//! Byte-preserving Markdown frontmatter boundaries, without schema validation.
use dostoevsky_core::errors::{Error, Kind, Result};
use std::ops::Range;

/// A borrowed document. The original bytes remain the authoritative representation.
pub struct Document<'a> {
    bytes: &'a [u8],
    frontmatter: Range<usize>,
    body: Range<usize>,
}

impl<'a> Document<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        std::str::from_utf8(bytes).map_err(|_| Error::new(Kind::Invalid, "document must be UTF-8"))?;
        let start = if bytes.starts_with(b"---\r\n") {
            5
        } else if bytes.starts_with(b"---\n") {
            4
        } else {
            return Err(Error::new(Kind::Invalid, "missing opening frontmatter delimiter"));
        };
        let mut pos = start;
        while pos < bytes.len() {
            let end = bytes[pos..].iter().position(|&b| b == b'\n').map(|n| pos + n);
            let line_end = end.unwrap_or(bytes.len());
            let line = &bytes[pos..line_end];
            if line == b"---" || line == b"---\r" && end.is_some() {
                let body_start = end.map_or(line_end, |n| n + 1);
                return Ok(Self {
                    bytes,
                    frontmatter: start..pos,
                    body: body_start..bytes.len(),
                });
            }
            match end {
                Some(n) => pos = n + 1,
                None => break,
            }
        }
        Err(Error::new(Kind::Invalid, "missing closing frontmatter delimiter"))
    }

    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }
    pub fn frontmatter(&self) -> &'a [u8] {
        &self.bytes[self.frontmatter.clone()]
    }
    pub fn body(&self) -> &'a [u8] {
        &self.bytes[self.body.clone()]
    }
}

#[cfg(test)]
mod tests {
    use super::Document;

    #[test]
    fn retains_exact_bytes_and_unknown_frontmatter() {
        let bytes = b"---\nknown: yes\nunknown: [one, two]\n---\nbody without newline";
        let doc = Document::parse(bytes).unwrap();
        assert_eq!(doc.bytes(), bytes);
        assert_eq!(doc.frontmatter(), b"known: yes\nunknown: [one, two]\n");
        assert_eq!(doc.body(), b"body without newline");
    }

    #[test]
    fn retains_crlf_and_empty_body() {
        let bytes = b"---\r\nother: value\r\n---\r\n";
        let doc = Document::parse(bytes).unwrap();
        assert_eq!(doc.bytes(), bytes);
        assert_eq!(doc.frontmatter(), b"other: value\r\n");
        assert_eq!(doc.body(), b"");
        assert!(Document::parse(b"---\n---").is_ok());
    }

    #[test]
    fn refuses_invalid_envelopes() {
        for bytes in [
            &b"text\n---\n"[..],
            b"---\nmissing\n",
            b"---\n---x\n",
            b"---\n\xff\n---\n",
            b"---\n---\r",
        ] {
            assert!(Document::parse(bytes).is_err());
        }
    }
}
