//! Replays `rust/testdata/repair-go.txt`: journal files whole and damaged, and what Go's inspection, repair and
//! upgrade make of each. Rust must report the same and leave the same bytes, in the journal and beside it.

use dostoevsky_core::errors::{Error, Kind};
use dostoevsky_core::repair::{inspect_journal, repair_journal, JournalReport, RepairOptions};
use dostoevsky_core::seam;
use dostoevsky_core::upgrade::upgrade_journal;
use std::path::{Path, PathBuf};

fn unhex(field: &str) -> Vec<u8> {
    let hex = field
        .strip_prefix('-')
        .and_then(|f| f.strip_suffix('-'))
        .expect("a hex field");
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
        .collect()
}

fn verdict(outcome: &Result<(), Error>) -> &'static str {
    match outcome {
        Ok(()) => "ok",
        Err(e) if e.is(Kind::SegmentedJournal) => "segmented",
        Err(e) if e.is(Kind::LaterFrames) => "later_frames",
        Err(e) if e.is(Kind::NotRepairable) => "not_repairable",
        Err(_) => "other",
    }
}

fn report(r: &JournalReport) -> String {
    let damage = if r.damage.is_empty() { "none" } else { r.damage };
    format!("{} {} {} {damage} {}", r.size, r.good_bytes, r.frames, r.later_frames)
}

/// A new directory holding the journal, made by this test alone.
fn store(row: usize, journal: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dostoevsky-repair-row-{row}-{}", std::process::id()));
    std::fs::create_dir(&dir).expect("a directory nothing else has");
    std::fs::write(dir.join("journal.v1"), journal).unwrap();
    dir
}

/// The contents of the one file beside the journal whose name begins with `prefix`, as the rows write it.
fn beside(dir: &Path, prefix: &str) -> Option<Vec<u8>> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_str().unwrap().starts_with(prefix))
        .collect();
    assert!(found.len() <= 1, "{found:?}");
    found.pop().map(|p| std::fs::read(p).unwrap())
}

#[test]
fn inspection_repair_and_upgrade_match_go() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/repair-go.txt");
    let text = std::fs::read_to_string(path).unwrap();
    seam::fix(1_800_000_000_000_000_000, 1_000, 7);
    let (mut inspected, mut repaired, mut upgraded, mut cut, mut marked) = (0, 0, 0, 0, 0);
    for (row, line) in text.lines().filter(|l| !l.starts_with('#')).enumerate() {
        let f: Vec<&str> = line.split(' ').collect();
        let journal = unhex(f[1]);
        let dir = store(row, &journal);
        let file = dir.join("journal.v1");
        match f[0] {
            "I" => {
                let (r, outcome) = inspect_journal(&dir);
                assert_eq!(
                    format!("{} {}", verdict(&outcome), report(&r)),
                    f[2..].join(" "),
                    "row {row}"
                );
                assert_eq!(
                    std::fs::read(&file).unwrap(),
                    journal,
                    "row {row}: inspection changes nothing"
                );
                inspected += 1;
            }
            "R" => {
                let options = RepairOptions {
                    discard_later_frames: f[2] == "true",
                };
                let (r, outcome) = repair_journal(&dir, options);
                assert_eq!(
                    format!("{} {}", verdict(&outcome), report(&r)),
                    f[3..9].join(" "),
                    "row {row}"
                );
                let after = std::fs::read(&file).unwrap();
                assert!(after == unhex(f[9]), "row {row}: the journal after the repair");
                let removed = beside(&dir, "journal.v1.damaged-");
                assert_eq!(removed.is_some(), r.quarantine.is_some(), "row {row}");
                match f[10] {
                    "--" => assert!(removed.is_none(), "row {row}: Go kept no removed bytes"),
                    kept => {
                        let removed = removed.unwrap_or_else(|| panic!("row {row}: Go kept the removed bytes"));
                        assert!(removed == unhex(kept), "row {row}: the removed bytes");
                        // Nothing is lost: what stayed and what was removed are the journal as it was.
                        assert_eq!([after.clone(), removed].concat(), journal, "row {row}");
                        cut += 1;
                    }
                }
                repaired += 1;
            }
            "U" => {
                let (saved, outcome) = upgrade_journal(&dir);
                assert_eq!(
                    format!("{} {}", verdict(&outcome), saved.is_some()),
                    f[2..4].join(" "),
                    "row {row}"
                );
                let after = std::fs::read(&file).unwrap();
                assert!(after == unhex(f[4]), "row {row}: the journal after the upgrade");
                let copy = beside(&dir, "journal.v1.pre-upgrade-");
                match f[5] {
                    "--" => assert!(copy.is_none(), "row {row}: Go made no copy"),
                    kept => {
                        assert!(copy.as_deref() == Some(&unhex(kept)[..]), "row {row}: the copy");
                        assert_eq!(copy.unwrap(), journal, "row {row}: the copy is the journal as it was");
                        marked += usize::from(after.len() > journal.len());
                    }
                }
                upgraded += 1;
            }
            other => panic!("row {row}: {other}"),
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
    seam::restore();
    println!(
        "{inspected} inspections, {repaired} repairs of which {cut} cut the journal, {upgraded} upgrades of which \
         {marked} wrote the marker"
    );
    assert!(inspected >= 461 && repaired >= 922 && upgraded >= 461 && cut >= 200 && marked >= 5);
}
