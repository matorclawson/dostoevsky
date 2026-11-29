//! The in-memory indexes against the Go engine's own results (`rust/testdata/index-misc-go.txt`).

use dostoevsky_core::admission::IndexFrequency;
use dostoevsky_core::location_index::{Location, LocationIndex};

fn list(field: &str) -> Vec<&str> {
    let inner = field.trim_start_matches('[').trim_end_matches(']');
    if inner.is_empty() {
        Vec::new()
    } else {
        inner.split(',').collect()
    }
}

fn rows(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter(|l| !l.starts_with('#'))
}

/// A field written in hex between dashes.
fn unhex(field: &str) -> Vec<u8> {
    let digits = field.trim_matches('-');
    (0..digits.len() / 2)
        .map(|i| u8::from_str_radix(&digits[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

#[test]
fn the_admission_sketch_and_the_location_index_match_go() {
    let mut saturated = 0;
    let (mut sketches, mut indexes, mut locations) = (0, 0, 0);
    for line in include_str!("../../../testdata/index-misc-go.txt")
        .lines()
        .filter(|l| !l.starts_with('#'))
    {
        let f: Vec<&str> = line.split(' ').collect();
        match f[0] {
            "FREQ" => {
                let mut sketch = IndexFrequency::default();
                for id in list(f[1]) {
                    sketch.observe(id.parse().unwrap());
                }
                for score in list(f[2]) {
                    let (id, want) = score.split_once('=').unwrap();
                    assert_eq!(sketch.score(id.parse().unwrap()).to_string(), want, "id {id}");
                    saturated += usize::from(want == "255");
                }
                sketches += 1;
            }
            "LOC" => {
                let mut index = LocationIndex::default();
                for entry in list(f[1]) {
                    let (at, size) = entry.split_once(':').unwrap();
                    index.append(Location {
                        at: at.parse().unwrap(),
                        size: size.parse().unwrap(),
                    });
                }
                let want = list(f[2]);
                assert_eq!(index.count() as usize, want.len());
                for (i, entry) in want.iter().enumerate() {
                    let loc = index.location(i as i64);
                    assert_eq!(format!("{}:{}", loc.at, loc.size), *entry, "entry {i}");
                    locations += 1;
                }
                indexes += 1;
            }
            other => panic!("unknown row {other}"),
        }
    }
    assert!(
        sketches == 62 && saturated >= 4 && indexes == 30 && locations > 1000,
        "{sketches} sketches, {saturated} scores at the counter's limit, {indexes} indexes, {locations} locations"
    );
}

mod log_state {
    use super::{rows, unhex};
    use dostoevsky_core::logstate::{LogError, LogKind, LogState, Partition};
    use dostoevsky_core::replay::{ReplayError, Replayer};
    use dostoevsky_format::checkpoint3::{append_checkpoint3, read_checkpoint3, CheckpointError};
    use dostoevsky_format::frame3::{Commit3, Frame3Error};
    use std::collections::BTreeMap;

    fn x(b: &[u8]) -> String {
        format!("-{}-", b.iter().map(|b| format!("{b:02x}")).collect::<String>())
    }

    fn log_kind(e: &LogError) -> &'static str {
        match e.kind {
            LogKind::UndefinedPartition => "undefined",
            LogKind::Offset => "offset",
            LogKind::Conflict => "conflict",
            LogKind::Lagging => "lagging",
            LogKind::Invalid => "invalid",
            LogKind::Plain => "plain",
        }
    }

    /// The sentinels Go's error wraps, in the order the Go writer lists them.
    fn kinds(e: &ReplayError) -> String {
        match e {
            ReplayError::Frame(Frame3Error::Short) => "short".into(),
            ReplayError::Frame(Frame3Error::Header) => "header".into(),
            ReplayError::Frame(Frame3Error::Checksum) => "checksum".into(),
            ReplayError::Frame(Frame3Error::Invalid(_)) => "frame".into(),
            ReplayError::Frame(Frame3Error::Limit) | ReplayError::Checkpoint(CheckpointError::Limit) => "limit".into(),
            ReplayError::Checkpoint(CheckpointError::Torn(_)) => "torn".into(),
            ReplayError::Checkpoint(CheckpointError::Invalid(_)) => "cp".into(),
            ReplayError::Log(e) => log_kind(e).into(),
            ReplayError::Disagrees(e) if e.kind == LogKind::Plain => "cp".into(),
            ReplayError::Disagrees(e) => format!("cp+{}", log_kind(e)),
        }
    }

    fn outcome<T, E: Into<ReplayError>>(r: Result<T, E>) -> (String, String, Option<T>) {
        match r {
            Ok(v) => ("ok".into(), "--".into(), Some(v)),
            Err(e) => {
                let e = e.into();
                (kinds(&e), x(e.to_string().as_bytes()), None)
            }
        }
    }

    #[test]
    fn the_log_state_and_the_replayer_match_go() {
        let mut states: BTreeMap<&str, (LogState, Replayer)> = BTreeMap::new();
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        let (mut walks, mut panics) = (0, 0);
        for line in rows(include_str!("../../../testdata/logstate-go.txt")) {
            if line == "NEW" {
                walks += 1;
                states.clear();
                states.insert("a", Default::default());
                states.insert("b", Default::default());
                continue;
            }
            let f: Vec<&str> = line.split(' ').collect();
            let other = if f[0] == "a" { "b" } else { "a" };
            let theirs = states[other].0.clone();
            let (st, replayer) = states.get_mut(f[0]).unwrap();
            let n = |i: usize| f[i].parse::<u64>().unwrap();
            let before = st.clone();
            let got = match f[1] {
                "D" => {
                    let p = Partition {
                        topic: unhex(f[3]),
                        number: f[4].parse().unwrap(),
                    };
                    let (kinds, message, _) = outcome(st.define(n(2) as u32, p));
                    format!("{} -> {kinds} {message}", f[..5].join(" "))
                }
                "E" => {
                    let p = Partition {
                        topic: unhex(f[2]),
                        number: f[3].parse().unwrap(),
                    };
                    let (kinds, message, made) = outcome(st.ensure(p));
                    // With an error Go still returns an ID and "created", which mean nothing; they are not compared.
                    let (pid, created) = made.map_or((f[7].to_string(), f[8].to_string()), |(pid, created)| {
                        (pid.to_string(), created.to_string())
                    });
                    format!("{} -> {kinds} {message} {pid} {created}", f[..4].join(" "))
                }
                "R" => {
                    let (kinds, message, _) = outcome(st.apply_record(n(2) as u32, n(3)));
                    format!("{} -> {kinds} {message}", f[..4].join(" "))
                }
                "C" => {
                    let (group, state) = (unhex(f[3]), unhex(f[7]));
                    let c = Commit3 {
                        partition: n(2) as u32,
                        group: &group,
                        next: n(4),
                        expected: (f[5] == "true").then(|| n(6)),
                        state: &state,
                    };
                    let (kinds, message, _) = outcome(st.apply_commit(&c));
                    format!("{} -> {kinds} {message}", f[..8].join(" "))
                }
                "T" => {
                    let floors: BTreeMap<u32, i64> = f[2]
                        .split(',')
                        .map(|pair| pair.split_once('=').unwrap())
                        .map(|(pid, floor)| (pid.parse().unwrap(), floor.parse().unwrap()))
                        .collect();
                    let (kinds, mut message, _) = outcome(st.retain(&floors));
                    if kinds == "lagging" {
                        message = "--".into(); // Go names whichever lagging group its map order reaches
                    }
                    format!("{} -> {kinds} {message}", f[..3].join(" "))
                }
                "G" => {
                    st.set_config(&unhex(f[2]));
                    line.to_string()
                }
                "N" => {
                    let mut stream = Vec::new();
                    append_checkpoint3(&mut stream, &st.snapshot(n(2), n(3))).unwrap();
                    format!("{} -> {}", f[..4].join(" "), x(&stream))
                }
                "L" => {
                    let stream = unhex(f[2]);
                    let loaded = match read_checkpoint3(&stream) {
                        Ok((cp, _)) => st.load(&cp).map_err(ReplayError::from),
                        Err(e) => Err(e.into()),
                    };
                    let (kinds, message, _) = outcome(loaded);
                    format!("{} -> {kinds} {message}", f[..3].join(" "))
                }
                "X" => format!("{} X -> {}", f[0], if st.equal(&theirs).is_ok() { "ok" } else { "err" }),
                "F" => {
                    let follows = st.checkpoint_follows(&theirs);
                    // Where Go panics, this engine reports an error.
                    panics += usize::from(f[3] == "panic");
                    let verdict = match (follows.is_ok(), f[3]) {
                        (true, _) => "ok",
                        (false, "panic") => "panic",
                        (false, _) => "err",
                    };
                    format!("{} F -> {verdict}", f[0])
                }
                "Q" => format!("{} Q -> {} {}", f[0], x(st.to_string().as_bytes()), st.is_empty()),
                "S" => {
                    let next: Vec<String> = st
                        .start_next()
                        .iter()
                        .map(|(pid, next)| format!("{pid}={next}"))
                        .collect();
                    format!("{} S [{}]", f[0], next.join(","))
                }
                "W" => {
                    replayer.want_segment = (f[2] != "-").then(|| n(2));
                    line.to_string()
                }
                "P" => {
                    let body = unhex(f[3]);
                    let (mut kinds, mut message, _) = outcome(replayer.frame(st, n(2) as u8, &body));
                    if kinds.starts_with("cp") && message.contains(&x(b"disagrees with the frames before it")[1..60]) {
                        // Which disagreement Go reports depends on its map order, and one of them makes it panic,
                        // so the row says only that the checkpoint disagrees.
                        (kinds, message) = ("disagrees".into(), "--".into());
                    }
                    format!(
                        "{} -> {kinds} {message} {} {} {}",
                        f[..4].join(" "),
                        replayer.checkpoints,
                        replayer.fences,
                        replayer.in_checkpoint()
                    )
                }
                other => panic!("unknown step {other}"),
            };
            // Go's texts hold a topic's bytes as they are. This engine's texts are strings, so a topic that is not
            // UTF-8 shows the replacement character there; the Go text is read the same way before comparing.
            let mut want: Vec<String> = f.iter().map(|w| w.to_string()).collect();
            let text_at = match (f[1], f.iter().position(|w| *w == "->")) {
                ("Q", Some(arrow)) => Some(arrow + 1),
                ("D" | "E" | "R" | "C" | "T" | "L" | "P", Some(arrow)) => Some(arrow + 2),
                _ => None,
            };
            if let Some(at) = text_at.filter(|at| want[*at] != "--") {
                want[at] = x(String::from_utf8_lossy(&unhex(&want[at])).as_bytes());
            }
            assert_eq!(got, want.join(" "), "{line}");
            let failed =
                f.iter().position(|w| *w == "->").is_some_and(|at| f[at + 1] != "ok") && "DERCTLP".contains(f[1]);
            if failed {
                assert_eq!(*st, before, "a step that fails leaves the state as it was: {line}");
            }
            let verdict = f.iter().position(|w| *w == "->").map_or("", |at| f[at + 1]);
            *counts
                .entry(format!("{} {}", f[1], if "NQ".contains(f[1]) { "" } else { verdict }))
                .or_default() += 1;
        }
        assert_eq!(walks, 120);
        for (kind, least) in [
            ("D ok", 150),
            ("D invalid", 500),
            ("E ok", 350),
            ("E plain", 50),
            ("R ok", 1100),
            ("R offset", 200),
            ("R undefined", 300),
            ("C ok", 280),
            ("C conflict", 500),
            ("C undefined", 190),
            ("T ok", 250),
            ("T invalid", 90),
            ("T lagging", 60),
            ("T undefined", 130),
            ("L ok", 200),
            ("L invalid", 150),
            ("L cp", 50),
            ("X ok", 35),
            ("X err", 350),
            ("F ok", 35),
            ("F err", 350),
            ("P ok", 2400),
            ("P cp", 1100),
            ("P disagrees", 100),
            ("P frame", 190),
            ("P conflict", 60),
            ("P offset", 40),
            ("P undefined", 100),
            ("P invalid", 200),
            ("N ", 800),
            ("Q ", 1200),
        ] {
            assert!(counts.get(kind).copied().unwrap_or(0) >= least, "{kind}: {counts:?}");
        }
        assert!(panics >= 3, "the rows hold the case where Go panics");
    }
}

#[test]
fn journal_entries_read_and_write_as_in_go() {
    use dostoevsky_core::entry::Entry;
    let (mut written, mut refused, mut unwritable, mut zoned) = (0, 0, 0, 0);
    for line in rows(include_str!("../../../testdata/journal-entries-go.txt")) {
        let f: Vec<&str> = line.split(' ').collect();
        let payload = unhex(f[0]);
        let got = match Entry::unmarshal(&payload) {
            Err(_) => {
                refused += 1;
                "err".to_string()
            }
            Ok(e) => match e.marshal() {
                Err(_) => {
                    unwritable += 1;
                    "ok marshalerr".to_string()
                }
                Ok(out) => {
                    written += 1;
                    // What was written reads back as the same entry and is written the same again.
                    let again = Entry::unmarshal(&out).unwrap();
                    assert_eq!(
                        again.marshal().as_deref(),
                        Ok(&out[..]),
                        "{}",
                        String::from_utf8_lossy(&payload)
                    );
                    format!("ok -{}-", out.iter().map(|b| format!("{b:02x}")).collect::<String>())
                }
            },
        };
        // A time whose year in UTC is outside 0 to 9999 keeps its zone in both engines, and is written back with
        // it, byte for byte.
        if f.len() == 4 && f[1] == "ok" && f[2] == "zoned" {
            assert_eq!(got, format!("ok {}", f[3]), "{}", String::from_utf8_lossy(&payload));
            let kept = String::from_utf8(unhex(f[3])).unwrap();
            assert!(!kept.contains("Z\""), "the output keeps a zone: {kept}");
            assert_ne!(Entry::unmarshal(&payload).unwrap().record.unwrap().zone, 0);
            zoned += 1;
            continue;
        }
        if let Ok(Some(r)) = Entry::unmarshal(&payload).map(|e| e.record) {
            assert_eq!(
                r.zone,
                0,
                "any other time is held in UTC: {}",
                String::from_utf8_lossy(&payload)
            );
        }
        assert_eq!(got, f[1..].join(" "), "{}", String::from_utf8_lossy(&payload));
    }
    assert!(
        written > 2000 && refused > 3000 && zoned >= 12,
        "{written} written, {refused} refused, {zoned} whose time keeps its zone, {unwritable} that neither can write"
    );
}
