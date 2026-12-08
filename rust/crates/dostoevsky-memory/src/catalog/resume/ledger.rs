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

fn closes_fence(line: &[u8], opening_len: usize) -> bool {
    let indent = line.iter().take_while(|&&byte| byte == b' ').count();
    if indent > 3 {
        return false;
    }
    let run = line[indent..].trim_ascii_end();
    run.len() >= opening_len && run.iter().all(|&byte| byte == b'`')
}

// Decode the contract's flat list of scalar maps. Reject the whole block on a
// malformed row, including when earlier entries were valid.
fn block<'a>(lines: impl Iterator<Item = &'a [u8]>, opening_len: usize) -> Option<Vec<Claim>> {
    let mut claims = Vec::new();
    let mut entry = None;
    let mut item_indent = None;
    for line in lines {
        if closes_fence(line, opening_len) {
            if let Some(fields) = entry {
                finish(fields, &mut claims)?;
            }
            return Some(claims);
        }
        let line = std::str::from_utf8(line).ok()?;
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
        let ticks = row.iter().take_while(|&&b| b == b'`').count();
        if ticks < 3 || row[ticks..].contains(&b'`') {
            continue;
        }
        if row[ticks..].trim_ascii() == b"yaml" && rows.next_if(|row| row.trim_ascii_end() == b"ledger:").is_some() {
            return block(rows, ticks);
        }
        for line in rows.by_ref() {
            if closes_fence(line, ticks) {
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
        assert!(!closes_fence(b"```", 4));
        assert!(!closes_fence(b"````yaml", 3));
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
        assert!(!closes_fence(b"    ```", 3));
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
