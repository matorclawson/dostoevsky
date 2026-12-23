//! HTML for a future authenticated owner upgrade flow.
//!
//! Rendering does not authenticate a caller or validate a CSRF token. The
//! enclosing server must enforce owner authorization, origin and CSRF checks on
//! both display and POST, bind the offer to the session, and invoke a confined
//! helper only after independently validating the release and confirmation.

use crate::upgrade_target::StableVersion;

fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Render an explicit upgrade confirmation for a stable, strictly newer tag.
/// The token must be generated and checked by the host's session authority,
/// encoded as 43 unpadded base64url characters (32 random bytes).
/// Returns `None` for invalid inputs, unavailable CSRF state or no upgrade.
pub fn confirmation_form(current: &str, offered: &str, csrf: &str) -> Option<String> {
    let current_version = StableVersion::from_tag(current)?;
    let offered_version = StableVersion::from_tag(offered)?;
    if !offered_version.is_newer_than(current_version)
        || csrf.len() != 43
        || !csrf
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        || !matches!(
            csrf.as_bytes()[42],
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
    Some(format!(
        "<form method=\"post\" action=\"/settings/upgrade\">\
         <input type=\"hidden\" name=\"csrf\" value=\"{}\">\
         <input type=\"hidden\" name=\"version\" value=\"{}\">\
         <p>Current version: {}</p><p>Available version: {}</p>\
         <label><input type=\"checkbox\" name=\"confirm\" value=\"yes\" required> Confirm upgrade</label>\
         <button type=\"submit\">Upgrade to {}</button></form>",
        escape_html(csrf),
        escape_html(offered),
        escape_html(current),
        escape_html(offered),
        escape_html(offered)
    ))
}

#[cfg(test)]
mod tests {
    use super::confirmation_form;

    #[test]
    fn renders_post_confirmation_and_base64url_token() {
        crate::testing::limit();
        let token = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopA";
        let html = confirmation_form("v0.5.0", "v0.6.0", token).unwrap();
        assert!(html.contains("method=\"post\" action=\"/settings/upgrade\""));
        assert!(html.contains(&format!("name=\"csrf\" value=\"{token}\"")));
        assert!(html.contains("name=\"version\" value=\"v0.6.0\""));
        assert!(html.contains("Current version: v0.5.0"));
        assert!(html.contains("name=\"confirm\" value=\"yes\" required"));
        assert!(html.contains("Upgrade to v0.6.0"));
        let hyphen_token = "-BCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopA";
        assert!(confirmation_form("v0.5.0", "v0.6.0", hyphen_token).is_some());
        let underscore_token = "_BCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopA";
        assert!(confirmation_form("v0.5.0", "v0.6.0", underscore_token).is_some());
    }

    #[test]
    fn refuses_unsafe_or_unavailable_offers() {
        crate::testing::limit();
        let token = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopA";
        for (current, offered, csrf) in [
            ("v0.6.0", "v0.6.0", token),
            ("v0.7.0", "v0.6.0", token),
            ("bad", "v0.6.0", token),
            ("v0.5.0", "v0.6.0\" onclick=\"x", token),
            ("v0.5.0", "v0.6.0", ""),
            ("v0.5.0", "v0.6.0", "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnop!"),
            ("v0.5.0", "v0.6.0", "!BCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopA"),
            ("v0.5.0", "v0.6.0", "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopAA"),
            ("v0.5.0", "v0.6.0", "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopB"),
        ] {
            assert!(confirmation_form(current, offered, csrf).is_none());
        }
    }
}
