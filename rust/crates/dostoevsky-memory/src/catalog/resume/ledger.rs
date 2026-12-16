use super::super::scalar;
use std::collections::BTreeMap;

#[derive(Debug, PartialEq, Eq)]
pub struct Claim {
    pub claim: String,
    pub state: String,
    pub fields: BTreeMap<String, String>,
}

fn finish(mut fields: BTreeMap<String, String>, claims: &mut Vec<Claim>) -> Option<()> {
    let claim = fields.remove("claim")?;
    let state = fields.remove("state")?;
    if !matches!(state.as_str(), "SHIPPED" | "CLOSED" | "WITHDRAWN" | "SUPERSEDED") {
        claims.push(Claim { claim, state, fields });
    }
    Some(())
}

fn leading_spaces(line: &[u8]) -> usize {
    line.iter().take_while(|&&byte| byte == b' ').count()
}

fn strip_indent(line: &[u8], indent: usize) -> &[u8] {
    &line[leading_spaces(line).min(indent)..]
}

fn closes_fence(line: &[u8], marker: u8, opening_len: usize) -> bool {
    let indent = leading_spaces(line);
    if indent > 3 {
        return false;
    }
    let run = line[indent..].trim_ascii_end();
    run.len() >= opening_len && run.iter().all(|&byte| byte == marker)
}

// Decode the contract's flat list of scalar maps. Reject the whole block on a
// malformed row, including when earlier entries were valid.
fn block<'a>(
    lines: impl Iterator<Item = &'a [u8]>,
    marker: u8,
    opening_len: usize,
    opening_indent: usize,
) -> Option<Vec<Claim>> {
    let mut claims = Vec::new();
    let mut entry = None;
    let mut item_indent = None;
    for line in lines {
        if closes_fence(line, marker, opening_len) {
            if let Some(fields) = entry {
                finish(fields, &mut claims)?;
            }
            return Some(claims);
        }
        let line = std::str::from_utf8(strip_indent(line, opening_indent)).ok()?;
        let content = line.trim_start_matches(' ');
        if content.is_empty() || content.starts_with('#') {
            continue;
        }
        let indent = line.len() - content.len();
        let pair = if let Some(pair) = content.strip_prefix("- ") {
            if *item_indent.get_or_insert(indent) != indent {
                return None;
            }
            if let Some(fields) = entry.replace(BTreeMap::new()) {
                finish(fields, &mut claims)?;
            }
            pair
        } else {
            if indent != item_indent? + 2 {
                return None;
            }
            content
        };
        let (key, raw) = pair.split_once(':')?;
        if key.is_empty() || key.trim() != key || !raw.starts_with(char::is_whitespace) {
            return None;
        }
        let raw = raw.trim();
        let value = scalar(raw);
        if raw.is_empty()
            || raw.starts_with(['#', '[', '{', '|', '>', '*', '&', '!'])
            || (raw.starts_with(['\'', '"']) && value == raw)
            || (!raw.starts_with(['\'', '"']) && value.contains(": "))
        {
            return None;
        }
        if entry.as_mut()?.insert(key.into(), value.into()).is_some() {
            return None;
        }
    }
    None
}

// Only a fenced yaml block beginning with ledger: contributes claims.
pub(super) fn read(bytes: &[u8]) -> Option<Vec<Claim>> {
    let mut rows = bytes
        .split(|&byte| byte == b'\n')
        .map(|row| row.strip_suffix(b"\r").unwrap_or(row))
        .peekable();
    while let Some(row) = rows.next() {
        let indent = leading_spaces(row);
        let Some(&marker @ (b'`' | b'~')) = row.get(indent) else {
            continue;
        };
        if indent > 3 {
            continue;
        }
        let fence = &row[indent..];
        let len = fence.iter().take_while(|&&byte| byte == marker).count();
        let info = &fence[len..];
        if len < 3 || (marker == b'`' && info.contains(&marker)) {
            continue;
        }
        if info.trim_ascii() == b"yaml"
            && rows
                .next_if(|row| strip_indent(row, indent).trim_ascii_end() == b"ledger:")
                .is_some()
        {
            return block(rows, marker, len, indent);
        }
        for line in rows.by_ref() {
            if closes_fence(line, marker, len) {
                break;
            }
        }
    }
    Some(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_ledger_and_filters_exact_closed_states() {
        let data = b"````text\n```yaml\nledger:\n  - claim: fake\n```\n````\n```yaml\r\nledger:\r\n  - claim: done\n    state: SHIPPED # merged\n  - state: shipped\n    claim: live\n    gate: 'run # 4' # keep quoted hash\n```";
        let claims = read(data).unwrap();
        assert_eq!(claims.len(), 1);
        assert_eq!(claims[0].claim, "live");
        assert_eq!(claims[0].fields["gate"], "run # 4");
    }

    #[test]
    fn longer_fences_close_skipped_blocks_and_ledgers() {
        let data = b"```text\nignored\n````\n````yaml\nledger:\n  - claim: live\n    state: OPEN\n`````  \n";
        assert_eq!(read(data).unwrap()[0].claim, "live");
        assert!(!closes_fence(b"```", b'`', 4));
        assert!(!closes_fence(b"````yaml", b'`', 3));
    }

    #[test]
    fn inline_backticks_do_not_hide_a_following_ledger() {
        let input = b"```text```\n```yaml\nledger:\n  - claim: visible\n    state: OPEN\n```";
        assert_eq!(read(input).unwrap()[0].claim, "visible");
    }

    #[test]
    fn skipped_fences_can_close_with_up_to_three_leading_spaces() {
        for indent in [" ", "  ", "   "] {
            let input =
                format!("```text\nexample\n{indent}```\n```yaml\nledger:\n  - claim: visible\n    state: OPEN\n```");
            assert_eq!(read(input.as_bytes()).unwrap()[0].claim, "visible");
        }
        assert!(!closes_fence(b"    ```", b'`', 3));
    }

    #[test]
    fn indented_ledgers_remove_up_to_the_opening_indent() {
        for marker in ["```", "~~~"] {
            for indent in [" ", "  ", "   "] {
                let data =
                    format!("{indent}{marker}yaml\n{indent}ledger:\n- claim: live\n{indent}  state: OPEN\n{marker}");
                assert_eq!(read(data.as_bytes()).unwrap()[0].claim, "live");
            }
        }
    }

    #[test]
    fn indented_examples_hide_their_contents_but_leave_the_next_ledger_visible() {
        for (outer, inner) in [("```", "~~~"), ("~~~", "```")] {
            for indent in [" ", "  ", "   "] {
                let data = format!("{indent}{outer}text\n{inner}yaml\nledger:\n- claim: hidden\n  state: OPEN\n{inner}\n{outer}\n{inner}yaml\nledger:\n- claim: live\n  state: OPEN\n{inner}");
                assert_eq!(read(data.as_bytes()).unwrap()[0].claim, "live");
            }
            let data = format!("    {outer}text\n{inner}yaml\nledger:\n- claim: live\n  state: OPEN\n{inner}");
            assert_eq!(read(data.as_bytes()).unwrap()[0].claim, "live");
        }
    }

    #[test]
    fn rejects_whole_malformed_ledger() {
        for bad in [
            "    nested:\n      deeper: x\n```",
            "    gate: [a, b]\n```",
            "    state: duplicate\n```",
            "",
        ] {
            let data =
                format!("```yaml\nledger:\n  - claim: good\n    state: OPEN\n  - claim: bad\n    state: OPEN\n{bad}");
            assert_eq!(read(data.as_bytes()), None);
        }
    }
}
