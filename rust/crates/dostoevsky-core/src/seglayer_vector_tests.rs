//! The segment layer against the Go engine's own results (`rust/testdata/seglayer-go.txt`, written by
//! `writeSegLayerVectors` in `rust/testdata/internal_vectors_test.go.txt`): segment names and headers, the scan of
//! one segment file whole and damaged, and whole lives of a segment log, step by step, down to the bytes of every
//! file in its directory.
//!
//! The named points are one per process, so this is the only test in the file.

use crate::seam;
use crate::seglayer::{
    check_seg_header, last_frame_of, open_seg_log_as, parse_ident_name, parse_seg_name, scan_segment_core, seg_name,
    MarkWhen, SegError, SegLog, REPLAY_CHUNK,
};
use crate::segmented_node::{abandoned_first_init, check_segment_range, partial_marker, range_bytes, SEGMENT_MARKER};
use dostoevsky_format::checkpoint3::read_checkpoint3;
use dostoevsky_format::crc32c;
use dostoevsky_format::frame3::{parse_record3, read_frame3, F3_RECORD};
use dostoevsky_format::segindex::{encode_seg_index, IdxFooterInfo, SegIndex};
use dostoevsky_format::{idfilter::filter_name, segindex::idx_name};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

fn unhex(field: &str) -> Vec<u8> {
    let digits = field.trim_matches('-');
    (0..digits.len() / 2)
        .map(|i| u8::from_str_radix(&digits[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn x(b: &[u8]) -> String {
    format!("-{}-", b.iter().map(|b| format!("{b:02x}")).collect::<String>())
}

/// "ok", or "err" and the text, cut where Go's text depends on its map order.
fn text(e: &SegError) -> String {
    let mut message = e.to_string();
    let words = "disagrees with the frames before it";
    if let Some(at) = message.find(words) {
        message.truncate(at + words.len());
    }
    format!("err {}", x(message.as_bytes()))
}

/// Every file of the directory, its size and checksum, but for the identity hints: Go writes none, and each records
/// the inode and time of its segment file, which no two runs share (`parse_ident_name` names them, and
/// `an_identity_hint_is_named_by_one_pattern_alone` in seglayer_tests.rs says what it matches).
fn listing(dir: &Path) -> String {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|name| parse_ident_name(name).is_none())
        .collect();
    names.sort();
    let files: Vec<String> = names
        .iter()
        .map(|name| {
            let b = std::fs::read(dir.join(name)).unwrap();
            format!("{name}:{}:{:08x}", b.len(), crc32c::checksum(&b))
        })
        .collect();
    files.join(",")
}

struct Life {
    dir: PathBuf,
    log: Option<SegLog>,
    filters: bool,
    admission: bool,
}

impl Life {
    fn open(&mut self) -> Result<(), SegError> {
        // Go writes version 3, and the files are compared byte for byte: never the environment's choice.
        self.log = None; // the old log's descriptors close first
        let mut log = open_seg_log_as(&self.dir, false, MarkWhen::default())?;
        if self.filters {
            log.enable_id_filters();
        }
        if self.admission {
            log.enable_index_admission();
        }
        self.log = Some(log);
        Ok(())
    }
}

#[test]
fn the_segment_layer_matches_go() {
    let _turn = crate::seam::test_turn();
    let top = std::env::temp_dir().join(format!("dostoevsky-seglayer-vectors-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    std::fs::create_dir_all(&top).unwrap();
    let mut made = 0;
    let mut new_dir = || {
        made += 1;
        let dir = top.join(made.to_string());
        std::fs::create_dir(&dir).unwrap();
        dir
    };
    let mut life: Option<Life> = None;
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let (mut rebuilt, mut found_ids) = (0, 0);
    // Every row where Rust's line is not Go's, with its number, so that one run shows all of them.
    let mut differing: Vec<String> = Vec::new();
    // Segments whose index the vector removed (`rmidx`) or damaged (`badidx`) in the log's directory, and not yet seen
    // whole again in a `files` line: Rust, which does not load an index to learn first offsets, may still lack them.
    // `damaged` holds the checksum text of the damaged file (as a `files` line prints it), empty for a removed one.
    let mut removed: BTreeSet<u64> = BTreeSet::new();
    let mut damaged: BTreeMap<u64, String> = BTreeMap::new();
    for (row, line) in include_str!("../../../testdata/seglayer-go.txt")
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.starts_with('#'))
    {
        let f: Vec<&str> = line.split(' ').collect();
        let n = |i: usize| f[i].parse::<u64>().unwrap();
        let got = match f[0] {
            "N" => {
                let name = String::from_utf8(unhex(f[1])).unwrap();
                let parsed = parse_seg_name(&name);
                format!("N {} -> {} {}", f[1], parsed.unwrap_or(0), parsed.is_some())
            }
            "H" => {
                let verdict = check_seg_header(&unhex(f[1])).map_or_else(|why| x(why.as_bytes()), |()| "--".into());
                format!("H {} -> {verdict}", f[1])
            }
            "LF" => match last_frame_of(&unhex(f[2]), n(1) as i64) {
                Ok((pos, crc)) => format!("LF {} {} -> {pos} {crc}", f[1], f[2]),
                Err(_) => format!("LF {} {} -> short", f[1], f[2]),
            },
            "S" => {
                let (id, may_truncate, chunk) = (n(1), f[2] == "true", n(3) as usize);
                let dir = new_dir();
                let path = dir.join(format!("seg-{id:016x}.log"));
                std::fs::write(&path, unhex(f[4])).unwrap();
                REPLAY_CHUNK.store(chunk, Ordering::Relaxed);
                let idx = std::cell::RefCell::new(SegIndex::new(BTreeMap::new()));
                let mut records = Vec::new();
                let scanned = scan_segment_core(
                    &dir,
                    id,
                    may_truncate,
                    Some(&mut |rec, at, size| {
                        idx.borrow_mut().observe(rec, at);
                        records.push(format!("{at}:{size}:{}:{}", rec.partition, rec.offset));
                        Ok(())
                    }),
                    Some(&mut |st| idx.borrow_mut().start_next = st.start_next()),
                );
                REPLAY_CHUNK.store(1 << 20, Ordering::Relaxed);
                let size = std::fs::metadata(&path).unwrap().len();
                let head = f[..5].join(" ");
                match scanned {
                    Err(e) => format!("{head} -> {} {size}", text(&e)),
                    Ok((seg, st)) => {
                        let footer = IdxFooterInfo {
                            segment: id,
                            size: seg.end() as u64,
                            last_pos: seg.last_frame().0 as u64,
                            last_crc: seg.last_frame().1,
                        };
                        format!(
                            "{head} -> ok {} {} {} {} {} {} {size} {} [{}] {}",
                            seg.data_start(),
                            seg.end(),
                            seg.torn().at,
                            seg.torn().bytes,
                            seg.last_frame().0,
                            seg.last_frame().1,
                            x(st.to_string().as_bytes()),
                            records.join(","),
                            x(&encode_seg_index(&idx.borrow(), footer))
                        )
                    }
                }
            }
            "MARK" => format!("MARK {}", x(SEGMENT_MARKER.as_bytes())),
            "RB" => format!("RB {} {} -> {}", f[1], f[2], x(&range_bytes(n(1), n(2)))),
            "PM" => {
                let dir = new_dir();
                if f[2] == "true" {
                    std::fs::create_dir(dir.join("segments")).unwrap();
                }
                format!("PM {} {} -> {}", f[1], f[2], partial_marker(&dir, &unhex(f[1])))
            }
            "CR" => {
                let dir = new_dir();
                if f[1] != "none" {
                    std::fs::write(dir.join("RANGE"), unhex(f[1])).unwrap();
                }
                let at = f.iter().position(|w| *w == "->").unwrap();
                for id in f[2..at].join(" ").trim_matches(['[', ']']).split_whitespace() {
                    std::fs::write(dir.join(seg_name(id.parse().unwrap())), b"").unwrap();
                }
                let verdict = match check_segment_range(&dir) {
                    Ok(()) => "ok".to_string(),
                    Err(e) => {
                        // The system's own words follow these; Go's and Rust's differ.
                        let mut message = e.to_string();
                        for cut in ["segment range: ", "required segment unavailable: "] {
                            if let Some(i) = message.find(cut) {
                                message.truncate(i + cut.len());
                            }
                        }
                        format!("err {}", x(message.as_bytes()))
                    }
                };
                format!("{} -> {verdict}", f[..at].join(" "))
            }
            "AF" => {
                let dir = new_dir();
                for file in f[1].split(',').filter(|file| !file.is_empty()) {
                    let (name, data) = file.split_once('=').unwrap();
                    if data == "dir" {
                        std::fs::create_dir(dir.join(name)).unwrap();
                    } else {
                        std::fs::write(dir.join(name), unhex(data)).unwrap();
                    }
                }
                format!("AF {} -> {}", f[1], abandoned_first_init(&dir).unwrap())
            }
            "LOG" => {
                let mut new = Life {
                    dir: new_dir(),
                    log: None,
                    filters: f[1] == "true",
                    admission: f[2] == "true",
                };
                new.open().unwrap();
                life = Some(new);
                removed.clear();
                damaged.clear();
                line.to_string()
            }
            step => {
                let life = life.as_mut().expect("a LOG row comes first");
                let dir = life.dir.clone();
                if step == "reopen" {
                    match life.open() {
                        Err(e) => format!("reopen -> {}", text(&e)),
                        Ok(()) => {
                            let log = life.log.as_ref().unwrap();
                            let active = log.active().unwrap();
                            let ids: Vec<String> = log.ids().iter().map(u64::to_string).collect();
                            format!(
                                "reopen -> ok [{}] {} {} {} {}",
                                ids.join(" "),
                                active.id(),
                                active.end(),
                                active.torn().bytes,
                                x(log.state().to_string().as_bytes())
                            )
                        }
                    }
                } else if step == "files" {
                    format!("files -> {}", listing(&dir))
                } else if step == "arm" {
                    seam::arm(f[1], false, f[2].parse().unwrap()).unwrap();
                    line.to_string()
                } else if step == "disarm" {
                    format!("disarm -> {}", seam::disarm())
                } else if step == "rmidx" || step == "rmbloom" {
                    let name = if step == "rmidx" {
                        idx_name(n(1))
                    } else {
                        filter_name(n(1))
                    };
                    let took = std::fs::remove_file(dir.join(name)).is_ok();
                    if step == "rmidx" && took {
                        removed.insert(n(1));
                        damaged.insert(n(1), String::new());
                    }
                    line.to_string()
                } else if step == "badidx" {
                    let path = dir.join(idx_name(n(1)));
                    // Rust reads a sealed segment's first offsets from its hint, so it may not have loaded (and so not
                    // rebuilt) an index that the vector removed earlier: then there is no file to damage. That is
                    // accepted for a segment whose index an earlier `rmidx` removed, and for no other.
                    match std::fs::read(&path) {
                        Ok(mut b) => {
                            let middle = b.len() / 2;
                            b[middle] ^= 0x20;
                            let crc = format!("{:08x}", crc32c::checksum(&b));
                            std::fs::write(&path, b).unwrap();
                            removed.remove(&n(1));
                            damaged.insert(n(1), crc);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound && removed.contains(&n(1)) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            differing.push(format!(
                                "row {}: badidx {} with no index and no earlier rmidx",
                                row + 1,
                                n(1)
                            ));
                        }
                        Err(e) => panic!("badidx: {e}"),
                    }
                    line.to_string()
                } else {
                    let log = life.log.as_mut().expect("the log is open");
                    match step {
                        "start" | "roll" => {
                            let (cp, _) = read_checkpoint3(&unhex(f[1])).unwrap();
                            let done = if step == "start" { log.start(&cp) } else { log.roll(&cp) };
                            format!(
                                "{step} {} -> {}",
                                f[1],
                                done.map_or_else(|e| text(&e), |()| "ok".into())
                            )
                        }
                        "append" => {
                            let frames = unhex(f[1]);
                            let base = log.active().unwrap().end();
                            match log.append(&frames) {
                                Err(e) => format!("append {} -> {}", f[1], text(&e)),
                                Ok(()) => {
                                    let mut at = 0;
                                    while at < frames.len() {
                                        let (typ, body, size) = read_frame3(&frames[at..]).unwrap();
                                        if typ == F3_RECORD {
                                            log.observe(&parse_record3(body).unwrap(), base + at as i64);
                                        }
                                        at += size;
                                    }
                                    let active = log.active().unwrap();
                                    format!(
                                        "append {} -> ok {} {} {}",
                                        f[1],
                                        active.end(),
                                        active.last_frame().0,
                                        active.last_frame().1
                                    )
                                }
                            }
                        }
                        "locate" => match log.locate(n(1) as u32, n(2)) {
                            Ok((id, pos)) => format!("locate {} {} -> {id} {pos}", f[1], f[2]),
                            Err(e) => format!("locate {} {} -> {}", f[1], f[2], text(&e)),
                        },
                        "read" => match log.read_record(n(1) as u32, n(2)) {
                            Ok(r) => format!(
                                "read {} {} -> {} {} {} {} {} {}",
                                f[1],
                                f[2],
                                r.partition,
                                r.offset,
                                r.time,
                                x(&r.key),
                                x(&r.id),
                                x(&r.value)
                            ),
                            Err(e) => format!("read {} {} -> {}", f[1], f[2], text(&e)),
                        },
                        "find" => {
                            let stop = f[4] == "true";
                            let mut found = Vec::new();
                            log.find_ids(n(1) as u32, &unhex(f[2]), n(3) as usize, &mut |seg, off, _, _| {
                                found.push(format!("{seg}:{off}"));
                                stop
                            })
                            .unwrap();
                            found_ids += found.len();
                            rebuilt = rebuilt.max(log.counters().2);
                            format!(
                                "{} -> [{}] {} {} {}",
                                f[..5].join(" "),
                                found.join(","),
                                log.counters().0,
                                log.counters().1,
                                log.counters().2
                            )
                        }
                        "retire" => {
                            log.retire(n(1));
                            line.to_string()
                        }
                        "pin" => format!("pin {} -> {}", f[1], log.pin(n(1))),
                        "unpin" => {
                            log.unpin(n(1));
                            line.to_string()
                        }
                        "prepare" => {
                            format!(
                                "prepare -> {}",
                                log.prepare_id_filters(&mut || true)
                                    .map_or_else(|e| text(&e), |_| "ok".into())
                            )
                        }
                        other => panic!("unknown step {other}"),
                    }
                }
            }
        };
        if !same_as_go_but_lazier(line, &got, &mut removed, &mut damaged) {
            differing.push(format!("row {}: {}", row + 1, how_they_differ(line, &got)));
        }
        let verdict = f.iter().position(|w| *w == "->").map_or("", |at| f[at + 1]);
        let kind = match (f[0], verdict) {
            ("S" | "append" | "roll" | "reopen" | "read" | "locate", "err") => format!("{} err", f[0]),
            _ => f[0].to_string(),
        };
        *counts.entry(kind).or_default() += 1;
    }
    drop(life);
    let _ = std::fs::remove_dir_all(&top);
    assert!(
        differing.is_empty(),
        "{} rows differ; the first thirty:\n{}",
        differing.len(),
        differing.iter().take(30).cloned().collect::<Vec<_>>().join("\n")
    );
    for (kind, least) in [
        ("N", 25),
        ("H", 40),
        ("LF", 60),
        ("S", 90),
        ("S err", 90),
        ("LOG", 70),
        ("append", 1000),
        ("append err", 100),
        ("roll", 300),
        ("reopen", 200),
        ("reopen err", 10),
        ("read", 120),
        ("read err", 100),
        ("locate", 120),
        ("locate err", 90),
        ("find", 400),
        ("retire", 100),
        ("prepare", 100),
        ("files", 200),
        ("rmidx", 30),
        ("badidx", 15),
        ("rmbloom", 25),
        ("pin", 50),
    ] {
        assert!(counts.get(kind).copied().unwrap_or(0) >= least, "{kind}: {counts:?}");
    }
    assert!(
        rebuilt >= 2 && found_ids > 200,
        "{rebuilt} indexes rebuilt in one life, {found_ids} IDs found"
    );
}

/// Whether Rust's line is Go's. Rust reads a sealed segment's first offsets from the segment's identity hint where Go
/// loads the segment's index, so it is lazier about indexes, and two things follow that this accepts and no more:
/// a `find` line ends with three counters (ID probes, index loads, rebuilds), and its loads may be fewer, never more,
/// while its rebuilds may differ either way (a damaged or removed index that Go met early is met later or not at all);
/// and in a `files` line the `.idx` entry of a segment in `damaged` (the vector removed or damaged its index, and no
/// `files` line has shown a different file since) may be missing or still the damaged file in Rust, and is whatever
/// Go rebuilt, when the segment's log is in the line. A `.idx`
/// entry of any other segment, one of a segment whose log is gone, and every other part of the line must be equal.
/// Every other line must be equal. A `files` line, equal or not, shows which segments have their index again: they leave
/// `damaged`, and those Rust lists leave `removed`.
fn same_as_go_but_lazier(
    go: &str,
    rust: &str,
    removed: &mut BTreeSet<u64>,
    damaged: &mut BTreeMap<u64, String>,
) -> bool {
    let (g, r): (Vec<&str>, Vec<&str>) = (go.split(' ').collect(), rust.split(' ').collect());
    match g.first() {
        Some(&"files") => files_lines_agree(go, rust, removed, damaged),
        _ if go == rust => true,
        Some(&"find") if g.len() == r.len() && g.len() >= 4 => {
            let n = g.len();
            let loads = |w: &[&str]| w[n - 2].parse::<u64>();
            let rebuilds = |w: &[&str]| w[n - 1].parse::<u64>();
            g[..n - 2] == r[..n - 2]
                && rebuilds(&g).is_ok()
                && rebuilds(&r).is_ok()
                && matches!((loads(&g), loads(&r)), (Ok(a), Ok(b)) if b <= a)
        }
        _ => false,
    }
}

/// The `files` half of the comparison above: everything but the `.idx` entries equal, and each `.idx` entry equal
/// unless its segment is in `damaged` and its log is in both lines.
fn files_lines_agree(
    go: &str,
    rust: &str,
    removed: &mut BTreeSet<u64>,
    damaged: &mut BTreeMap<u64, String>,
) -> bool {
    if entries_but_indexes(go) != entries_but_indexes(rust) {
        return false;
    }
    let (go_idx, rust_idx) = (index_entries(go), index_entries(rust));
    let names: BTreeSet<&str> = go_idx.keys().chain(rust_idx.keys()).copied().collect();
    let (mut whole, mut listed) = (Vec::new(), Vec::new());
    for name in names {
        let Some(id) = segment_of(name) else { return false };
        let damage = damaged.get(&id);
        let still = |entry: Option<&&str>| match (entry, damage) {
            (Some(e), Some(crc)) => !crc.is_empty() && e.ends_with(&format!(":{crc}")),
            _ => false,
        };
        if go_idx.get(name) == rust_idx.get(name) {
            // The same on both sides: whole again, unless it is the damaged file that both still have.
            if !still(rust_idx.get(name)) {
                whole.push(id);
            }
        } else {
            // Rust still lacks the index, or still has the damaged file; Go's is whatever it rebuilt.
            let log = format!("seg-{id:016x}.log:");
            let rust_as_damaged = rust_idx.get(name).is_none() || still(rust_idx.get(name));
            if damage.is_none() || !rust_as_damaged || !go.contains(&log) || !rust.contains(&log) {
                return false;
            }
        }
        if rust_idx.contains_key(name) {
            listed.push(id);
        }
    }
    for id in whole {
        damaged.remove(&id);
    }
    for id in listed {
        removed.remove(&id);
    }
    true
}

/// The words of a `files` line (its entries are separated by commas) without the `.idx` entries.
fn entries_but_indexes(line: &str) -> Vec<&str> {
    line.split([' ', ',']).filter(|w| !w.contains(".idx:")).collect()
}

/// The `.idx` entries of a `files` line, by file name.
fn index_entries(line: &str) -> BTreeMap<&str, &str> {
    let mut found = BTreeMap::new();
    for word in line.split([' ', ',']) {
        if !word.contains(".idx:") {
            continue;
        }
        if let Some((name, _)) = word.split_once(':') {
            found.insert(name, word);
        }
    }
    found
}

/// The segment a `seg-<16 hex digits>.idx` name is of.
fn segment_of(name: &str) -> Option<u64> {
    u64::from_str_radix(name.strip_prefix("seg-")?.strip_suffix(".idx")?, 16).ok()
}

/// What differs between two lines, short: for `files` lines the entries only one of them has, for the rest the lines.
fn how_they_differ(go: &str, rust: &str) -> String {
    if go.starts_with("files ") && rust.starts_with("files ") {
        let g: Vec<&str> = go.split([' ', ',']).collect();
        let r: Vec<&str> = rust.split([' ', ',']).collect();
        let only_go: Vec<&&str> = g.iter().filter(|e| !r.contains(e)).collect();
        let only_rust: Vec<&&str> = r.iter().filter(|e| !g.contains(e)).collect();
        return format!("files, not in Rust: {only_go:?}, not in Go: {only_rust:?}");
    }
    format!(
        "Go:   {}\nRust: {}",
        &go[..go.len().min(300)],
        &rust[..rust.len().min(300)]
    )
}
