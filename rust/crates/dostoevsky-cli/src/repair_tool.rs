//! Mirrors `cmd/dost-repair/main.go`: inspects a data directory and, only when asked, repairs a damaged journal.
//!
//! ```text
//! dost-repair -data DIR                                inspect; changes nothing
//! dost-repair -data DIR -repair                        copy the bytes after the last good frame aside, then truncate
//! dost-repair -data DIR -repair -discard-later-frames  also when good frames follow the damage (they are lost)
//! dost-repair -data DIR -upgrade                       upgrade a journal written by 0.2.x (one way)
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
use std::io::Write;
use std::path::Path;

/// Go's `run`: the exit status, with everything said written to `out` and `err`.
pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut flags = FlagSet::new("dost-repair");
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
            "usage: dost-repair -data DIR [-repair [-discard-later-frames] | -upgrade]"
        );
        return 2;
    }
    let dir = Path::new(dir);
    if upgrade {
        let (kept, outcome) = upgrade_journal(dir);
        match (outcome, kept) {
            (Err(e), Some(kept)) => {
                let _ = writeln!(
                    err,
                    "dost-repair: {e}\nthe journal as it was is in {}; inspect the directory before opening it",
                    kept.display()
                );
                return 2;
            }
            (Err(e), None) => {
                let _ = writeln!(err, "dost-repair: {e}");
                return 2;
            }
            (Ok(()), None) => {
                let _ = writeln!(out, "no upgrade needed");
            }
            (Ok(()), Some(kept)) => {
                let _ = writeln!(
                    out,
                    "upgraded: 0.2.x can no longer open this directory; the journal as it was is in {}",
                    kept.display()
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
            let _ = writeln!(
                err,
                "dost-repair: failed after the copy: {e}\nthe removed bytes are kept in {}; inspect again before opening",
                kept.display()
            );
            return 2;
        }
        if !later && !not_repairable {
            let _ = writeln!(err, "dost-repair: {e}");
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
        let _ = writeln!(
            out,
            "repaired: removed {} bytes, kept in {}",
            report.size - report.good_bytes,
            kept.display()
        );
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
