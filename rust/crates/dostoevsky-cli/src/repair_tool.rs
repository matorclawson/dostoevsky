//! Mirrors `cmd/dost-repair/main.go`: inspects a data directory and, only when asked, repairs a damaged journal.
//!
//! ```text
//! dostoevsky repair -data DIR                                inspect; changes nothing
//! dostoevsky repair -data DIR -repair                        copy the bytes after the last good frame aside, then truncate
//! dostoevsky repair -data DIR -repair -discard-later-frames  also when good frames follow the damage (they are lost)
//! dostoevsky repair -data DIR -upgrade                       upgrade a journal written by 0.2.x (one way)
//! ```
//!
//! Run it on the host that holds DIR, as the user that owns it, with the application stopped. It needs no root.
//! Inspecting also needs write permission on DIR (it takes the same lock as opening).
//! Exit status: 0 every frame verifies (or the journal was repaired), 1 damaged and not repaired, 2 it could not be
//! examined.

use crate::goflag::FlagSet;
use dostoevsky_core::errors::Kind;
use dostoevsky_core::journal::{DAMAGE_NONE, DAMAGE_TORN_TAIL};
use dostoevsky_core::repair::{inspect_journal, repair_journal, RepairOptions};
use dostoevsky_core::upgrade::upgrade_journal;
use std::ffi::OsString;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// Go's `run`: the exit status, with everything said written to `out` and `err`.
/// A line of text that ends with a path, written with the path's own bytes, as Go writes a string.
fn line_with_path(to: &mut dyn Write, text: &str, path: &Path) {
    let mut line = text.as_bytes().to_vec();
    line.extend_from_slice(path.as_os_str().as_bytes());
    line.push(b'\n');
    let _ = to.write_all(&line);
}

pub fn run(args: &[OsString], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut flags = FlagSet::new(std::ffi::OsStr::new("dostoevsky repair"));
    flags.text("data", "", "the data directory (required)");
    flags.bool(
        "repair",
        "truncate after the last good frame, keeping a copy of what is removed",
    );
    flags.bool(
        "discard-later-frames",
        "with -repair: truncate although good frames follow the damage",
    );
    flags.bool(
        "upgrade",
        "upgrade a journal written by 0.2.x, keeping a copy; one way. Back up the directory first",
    );
    if flags.parse(args, err).is_err() {
        return 2;
    }
    let (repair, discard, upgrade) = (
        flags.is_set("repair"),
        flags.is_set("discard-later-frames"),
        flags.is_set("upgrade"),
    );
    let dir = flags.get("data");
    if dir.is_empty() || !flags.rest().is_empty() || (discard && !repair) || (upgrade && repair) {
        let _ = writeln!(
            err,
            "usage: dostoevsky repair -data DIR [-repair [-discard-later-frames] | -upgrade]"
        );
        return 2;
    }
    let dir = Path::new(dir);
    if upgrade {
        let (kept, outcome) = upgrade_journal(dir);
        match (outcome, kept) {
            (Err(e), Some(kept)) => {
                let mut line = format!("dostoevsky repair: {e}\nthe journal as it was is in ").into_bytes();
                line.extend_from_slice(kept.as_os_str().as_bytes());
                line.extend_from_slice(b"; inspect the directory before opening it\n");
                let _ = err.write_all(&line);
                return 2;
            }
            (Err(e), None) => {
                let _ = writeln!(err, "dostoevsky repair: {e}");
                return 2;
            }
            (Ok(()), None) => {
                let _ = writeln!(out, "no upgrade needed");
            }
            (Ok(()), Some(kept)) => {
                line_with_path(
                    out,
                    "upgraded: 0.2.x can no longer open this directory; the journal as it was is in ",
                    &kept,
                );
            }
        }
        return 0;
    }
    let (report, outcome) = if repair {
        let options = RepairOptions {
            discard_later_frames: discard,
        };
        repair_journal(dir, options)
    } else {
        inspect_journal(dir)
    };
    let (later, not_repairable) = match &outcome {
        Err(e) => (e.is(Kind::LaterFrames), e.is(Kind::NotRepairable)),
        Ok(()) => (false, false),
    };
    if let Err(e) = &outcome {
        if let Some(kept) = &report.quarantine {
            let mut line =
                format!("dostoevsky repair: failed after the copy: {e}\nthe removed bytes are kept in ").into_bytes();
            line.extend_from_slice(kept.as_os_str().as_bytes());
            line.extend_from_slice(b"; inspect again before opening\n");
            let _ = err.write_all(&line);
            return 2;
        }
        if !later && !not_repairable {
            let _ = writeln!(err, "dostoevsky repair: {e}");
            return 2;
        }
    }
    let damage = if report.damage == DAMAGE_NONE {
        "none"
    } else {
        report.damage
    };
    let _ = writeln!(
        out,
        "damage={damage} bytes={} good_bytes={} good_frames={} later_good_frames={}",
        report.size, report.good_bytes, report.frames, report.later_frames
    );
    let said = if report.damage == DAMAGE_NONE {
        let _ = writeln!(
            out,
            "every frame verifies; the journal was not replayed, so this does not promise that it opens"
        );
        return 0;
    } else if let Some(kept) = &report.quarantine {
        let text = format!("repaired: removed {} bytes, kept in ", report.size - report.good_bytes);
        line_with_path(out, &text, kept);
        return 0;
    } else if later {
        "not repaired: good frames follow the damage and truncating would discard them; restore a backup, or add \
         -discard-later-frames to lose them"
    } else if not_repairable {
        "not repaired: the frame is intact but its content is not understood; truncating is not the answer"
    } else if report.damage == DAMAGE_TORN_TAIL && report.later_frames == 0 {
        "an incomplete final frame: opening the directory removes it by itself"
    } else {
        "not changed: add -repair to remove the bytes after the last good frame (a copy is kept)"
    };
    let _ = writeln!(out, "{said}");
    1
}
