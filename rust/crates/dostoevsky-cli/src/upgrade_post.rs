//! Strict form decoding for a future owner-upgrade endpoint.
//!
//! This parser is not an authentication, CSRF, origin, session or release
//! verifier. The caller must enforce those boundaries before invoking a helper.

/// Parsed fields are untrusted until compared against the live owner session
/// and independently authenticated release offer.
#[derive(Debug, PartialEq, Eq)]
pub struct UpgradePost {
    pub csrf: String,
    pub version: String,
}

fn decode(input: &[u8]) -> Option<String> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        match input[i] {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = |v: u8| match v {
                    b'0'..=b'9' => Some(v - b'0'),
                    b'a'..=b'f' => Some(v - b'a' + 10),
                    b'A'..=b'F' => Some(v - b'A' + 10),
                    _ => None,
                };
                let hi = hex(*input.get(i + 1)?)?;
                let lo = hex(*input.get(i + 2)?)?;
                out.push((hi << 4) | lo);
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8(out).ok()
}

/// Decode exactly one each of `csrf`, `version` and `confirm=yes`.
/// Duplicate, unknown, malformed, oversized and non-UTF-8 fields are refused.
pub fn parse_upgrade_post(body: &[u8]) -> Option<UpgradePost> {
    if body.is_empty() || body.len() > 2048 {
        return None;
    }
    let (mut csrf, mut version, mut confirm) = (None, None, None);
    for item in body.split(|&b| b == b'&') {
        let position = item.iter().position(|&b| b == b'=')?;
        let name = decode(&item[..position])?;
        let value = decode(&item[position + 1..])?;
        let slot = match name.as_str() {
            "csrf" => &mut csrf,
            "version" => &mut version,
            "confirm" => &mut confirm,
            _ => return None,
        };
        if slot.replace(value).is_some() {
            return None;
        }
    }
    if confirm.as_deref() != Some("yes") {
        return None;
    }
    Some(UpgradePost {
        csrf: csrf?,
        version: version?,
    })
}

#[cfg(test)]
mod tests {
    use super::{parse_upgrade_post, UpgradePost};

    #[test]
    fn accepts_browser_form_encoding() {
        crate::testing::limit();
        assert_eq!(
            parse_upgrade_post(b"csrf=abc_1&version=v0.6.0&confirm=yes"),
            Some(UpgradePost {
                csrf: "abc_1".into(),
                version: "v0.6.0".into()
            })
        );
        assert_eq!(
            parse_upgrade_post(b"csrf=a%2Bb&version=v0.6.0&confirm=yes")
                .unwrap()
                .csrf,
            "a+b"
        );
        assert_eq!(
            parse_upgrade_post(b"csrf=a+b%2bc&version=v0.6.0&confirm=yes")
                .unwrap()
                .csrf,
            "a b+c"
        );
    }

    #[test]
    fn rejects_ambiguous_or_malformed_forms() {
        crate::testing::limit();
        for body in [
            b"csrf=a&csrf=b&version=v1&confirm=yes".as_slice(),
            b"csrf=a&version=v1&confirm=yes&extra=x",
            b"csrf=a&version=v1&confirm=no",
            b"csrf=a&version=v1",
            b"version=v1&confirm=yes",
            b"csrf=a&confirm=yes",
            b"csrf=%zz&version=v1&confirm=yes",
            b"csrf=%ff&version=v1&confirm=yes",
            b"csrf=a&version=v1&confirm=yes&",
            b"csrf=a&version=v1&confirm=yes&%63srf=x",
        ] {
            assert!(parse_upgrade_post(body).is_none());
        }
        let mut boundary = b"version=v1&confirm=yes&csrf=".to_vec();
        boundary.extend(std::iter::repeat_n(b'x', 2048 - boundary.len()));
        assert!(parse_upgrade_post(&boundary).is_some());
        boundary.push(b'x');
        assert!(parse_upgrade_post(&boundary).is_none());
    }
}
