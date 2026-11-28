//! The legacy journal against the Go engine's own results (`rust/testdata/journal-go.txt`, written by
//! `writeJournalVectors` in `rust/testdata/internal_vectors_test.go.txt`): frames, recovery on files whole and
//! damaged, and the two scans recovery leans on.

use dostoevsky_core::entry::Entry;
use dostoevsky_core::journal::{
    append_encoded_frame, encode_frame, frame_at, later_frames, open_journal, JournalError, Location,
};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn unhex(field: &str) -> Vec<u8> {
    let digits = field.trim_matches('-');
    (0..digits.len() / 2)
        .map(|i| u8::from_str_radix(&digits[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn x(b: &[u8]) -> String {
    format!("-{}-", b.iter().map(|b| format!("{b:02x}")).collect::<String>())
}

/// A file given as hex, or as `zeros:N+hex`.
fn file_of(spec: &str) -> Vec<u8> {
    match spec.strip_prefix("zeros:") {
        None => unhex(spec),
        Some(rest) => {
            let (zeros, tail) = rest.split_once('+').unwrap();
            let mut file = vec![0u8; zeros.parse().unwrap()];
            file.extend(unhex(tail));
            file
        }
    }
}

/// A new directory for one journal, under a directory of this test run.
struct Scratch {
    top: PathBuf,
    made: usize,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let top = std::env::temp_dir().join(format!("dostoevsky-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(&top).unwrap();
        Scratch { top, made: 0 }
    }

    fn store(&mut self, journal: &[u8]) -> PathBuf {
        self.made += 1;
        let dir = self.top.join(self.made.to_string());
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("journal.v1"), journal).unwrap();
        dir
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.top);
    }
}

fn written(e: &Entry) -> String {
    x(&e.marshal().unwrap())
}

#[test]
fn the_journal_matches_go() {
    let mut scratch = Scratch::new("journal-vectors");
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let (mut torn, mut refused_to_cut, mut failed_calls, mut scanned, mut decoded) = (0, 0, 0, 0, 0);
    for line in include_str!("../../../testdata/journal-go.txt")
        .lines()
        .filter(|l| !l.starts_with('#'))
    {
        let f: Vec<&str> = line.split(' ').collect();
        let got = match f[0] {
            "A" => {
                let e = Entry::unmarshal(&unhex(f[1])).unwrap();
                let (limit, prefix): (usize, usize) = (f[2].parse().unwrap(), f[3].parse().unwrap());
                let mut dst = vec![b'p'; prefix];
                let tail = match append_encoded_frame(&mut dst, &e, limit) {
                    Ok(()) => {
                        if limit >= (4 << 20) + 20 {
                            assert_eq!(encode_frame(&e).unwrap(), dst[prefix..]);
                        }
                        x(&dst[prefix..])
                    }
                    Err(JournalError::Limit) => {
                        assert_eq!(dst, vec![b'p'; prefix], "a refusal leaves the destination as it was");
                        "limit".into()
                    }
                    Err(e) => panic!("{e}"),
                };
                format!("{} -> {tail}", f[..4].join(" "))
            }
            "J" => {
                let (chunk, scan, fail): (usize, bool, i64) =
                    (f[1].parse().unwrap(), f[2] == "true", f[3].parse().unwrap());
                let file = unhex(f[4]);
                let dir = scratch.store(&file);
                let mut journal = open_journal(&dir).unwrap();
                journal.set_replay_chunk(chunk);
                let calls = std::cell::RefCell::new(Vec::<String>::new());
                let locations = std::cell::RefCell::new(Vec::<Location>::new());
                let call = |text: String, loc: Location| -> Result<(), String> {
                    if calls.borrow().len() as i64 == fail {
                        calls.borrow_mut().push("X".into());
                        return Err("boom".into());
                    }
                    calls.borrow_mut().push(text);
                    locations.borrow_mut().push(loc);
                    Ok(())
                };
                let mut record = |r: dostoevsky_format::recordscan::Scanned<'_>, loc: Location| {
                    call(
                        format!(
                            "R:{}:{}:{}:{}:{}:{}",
                            x(r.topic.as_bytes()),
                            r.number,
                            r.offset,
                            x(r.id.as_bytes()),
                            loc.at,
                            loc.size
                        ),
                        loc,
                    )
                };
                let mut apply =
                    |e: Entry, loc: Location| call(format!("E:{}:{}:{}", written(&e), loc.at, loc.size), loc);
                let outcome = match scan {
                    true => journal.recover(Some(&mut record), &mut apply),
                    false => journal.recover(None, &mut apply),
                };
                let size = std::fs::metadata(dir.join("journal.v1")).unwrap().len();
                let calls = calls.into_inner();
                scanned += calls.iter().filter(|c| c.starts_with("R:")).count();
                decoded += calls.iter().filter(|c| c.starts_with("E:")).count();
                let head = f[..5].join(" ");
                match outcome {
                    Ok(()) => {
                        torn += usize::from(journal.torn().bytes > 0);
                        let reads: Vec<String> = locations
                            .borrow()
                            .iter()
                            .map(|loc| written(&journal.read(*loc).unwrap()))
                            .collect();
                        format!(
                            "{head} -> ok {} {} {} {} {size} [{}] [{}]",
                            journal.end(),
                            journal.fenced(),
                            journal.torn().at,
                            journal.torn().bytes,
                            calls.join(","),
                            reads.join(",")
                        )
                    }
                    Err(e) => {
                        assert_eq!(
                            size as usize,
                            file.len(),
                            "a journal that is refused is left as it was: {line}"
                        );
                        refused_to_cut += usize::from(e.to_string().contains("not truncating"));
                        failed_calls += usize::from(matches!(e, JournalError::Replay { .. }));
                        // Go's text ends in its JSON decoder's own words there; the row is cut after the prefix.
                        let message = match &e {
                            JournalError::Entry { at, .. } => format!("frame at {at}: "),
                            other => other.to_string(),
                        };
                        format!(
                            "{head} -> err {} {} {size} [{}]",
                            x(message.as_bytes()),
                            journal.end(),
                            calls.join(",")
                        )
                    }
                }
            }
            "F" | "L" => {
                let file = file_of(f[1]);
                let dir = scratch.store(&file);
                let handle = std::fs::File::open(dir.join("journal.v1")).unwrap();
                let (off, size): (i64, i64) = (f[2].parse().unwrap(), file.len() as i64);
                if f[0] == "F" {
                    let (total, damage) = frame_at(&handle, off, size).unwrap();
                    format!("F {} {off} -> {total} {}", f[1], x(damage.as_bytes()))
                } else {
                    format!("L {} {off} -> {}", f[1], later_frames(&handle, off, size).unwrap())
                }
            }
            "T" => {
                // A first frame cut short, with frames that verify far behind it.
                let mut file = encode_frame(&Entry {
                    fence: 1,
                    ..Default::default()
                })
                .unwrap()[..25]
                    .to_vec();
                file.extend(file_of(f[1]));
                let dir = scratch.store(&file);
                let mut journal = open_journal(&dir).unwrap();
                let outcome = journal.recover(None, &mut |_, _| Ok(()));
                let message = outcome.map_or_else(|e| x(e.to_string().as_bytes()), |()| "--".into());
                assert_eq!(
                    std::fs::metadata(dir.join("journal.v1")).unwrap().len() as usize,
                    file.len()
                );
                format!("T {} -> {message} {}", f[1], journal.end())
            }
            other => panic!("unknown row {other}"),
        };
        assert!(
            got == line,
            "Go:   {}\nRust: {}",
            &line[..line.len().min(700)],
            &got[..got.len().min(700)]
        );
        let verdict = f.iter().position(|w| *w == "->").map_or("", |at| f[at + 1]);
        let kind = if f[0] == "J" {
            format!("J {verdict}")
        } else {
            f[0].to_string()
        };
        *counts.entry(kind).or_default() += 1;
    }
    for (kind, least) in [
        ("A", 150),
        ("J ok", 150),
        ("J err", 150),
        ("F", 400),
        ("L", 400),
        ("T", 4),
    ] {
        assert!(counts.get(kind).copied().unwrap_or(0) >= least, "{kind}: {counts:?}");
    }
    assert!(
        torn >= 50 && refused_to_cut >= 4 && failed_calls >= 20 && scanned > 250 && decoded > 600,
        "{torn} torn tails cut, {refused_to_cut} refusals to cut, {failed_calls} failed calls, {scanned} records \
         scanned, {decoded} entries decoded"
    );
}
