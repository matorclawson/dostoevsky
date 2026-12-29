//! Mirrors `upgrade.go`.
//!
//! A journal written only by 0.2.x (frames signed `DOST0001`) is not opened as it is: this version would have to
//! mark it, after which 0.2.x refuses it. That step is one way, so it is taken only when asked.

use crate::entry::Entry;
use crate::errors::{Error, Kind, Result};
use crate::journal::join;
use crate::journal::{valid_header, DAMAGE_NONE, DAMAGE_TORN_TAIL, FRAME_HEADER, MAX_FRAME, SIGNATURE};
use crate::node::{from_io, from_journal};
use crate::repair::{copy_durably, inspect, open_for_repair};
use crate::seam;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

/// Whether the journal holds frames and none of them has the current signature, or holds only an interrupted
/// first write that does not say which version made it. Go's `legacyOnly`.
pub(crate) fn legacy_only(file: &File) -> io::Result<bool> {
    let size = file.metadata()?.len() as i64;
    let mut whole = file.try_clone()?;
    whole.seek(SeekFrom::Start(0))?;
    let mut r = BufReader::with_capacity(32 << 10, whole.take(size as u64));
    let (mut at, mut frames) = (0i64, 0usize);
    while at + FRAME_HEADER as i64 <= size {
        let mut h = [0u8; FRAME_HEADER];
        r.read_exact(&mut h)?;
        if !valid_header(&h) {
            return Ok(false);
        }
        let n = u32::from_be_bytes(h[8..12].try_into().expect("four bytes")) as usize;
        if n == 0 || n > MAX_FRAME {
            return Ok(false);
        }
        if at + (FRAME_HEADER + n) as i64 > size {
            break; // an incomplete frame counts for nothing, whatever its signature
        }
        if &h[..8] == SIGNATURE {
            return Ok(false);
        }
        io::copy(&mut (&mut r).take(n as u64), &mut io::sink())?;
        at += (FRAME_HEADER + n) as i64;
        frames += 1;
    }
    if frames > 0 || size == 0 {
        return Ok(frames > 0);
    }
    // Only an interrupted first write. A current version's begins with its whole signature; anything less does
    // not say which version wrote it.
    let mut first = [0u8; 8];
    if size < first.len() as i64 {
        return Ok(true);
    }
    file.read_exact_at(&mut first, 0)?;
    Ok(&first != SIGNATURE)
}

/// Go's `upgradeRequired`.
pub(crate) fn upgrade_required(dir: &Path) -> Error {
    let dir = dir.display();
    Error::new(
        Kind::UpgradeRequired,
        format!(
            "journal upgrade required: {dir} was written by 0.2.x (or holds only an interrupted first write, which \
             does not say), and upgrading is one way (0.2.x cannot open it afterwards). Stop the application, back \
             up the directory by copying it, then run: dostoevsky repair -data {dir} -upgrade"
        ),
    )
}

/// Marks a journal written by 0.2.x as upgraded, after which opening accepts it and 0.2.x refuses it. It first
/// copies the journal to a new file beside it and returns that file's name, also when a later step fails; keep
/// your own backup as well. The copy is as large as the journal, so the directory needs that much free space; it
/// may be deleted once the upgraded directory has been opened and checked and there is no going back. A journal
/// that needs no upgrade is left alone and no name is returned. A damaged journal is refused: repair it first. The
/// directory must not be open. Go's `UpgradeJournal`.
pub fn upgrade_journal(dir: &Path) -> (Option<PathBuf>, Result<()>) {
    let mut j = match open_for_repair(dir) {
        Ok(j) => j,
        Err(e) => return (None, Err(e)),
    };
    // Damage first: a header that cannot be read must not pass for "no upgrade needed".
    let (r, inspected) = inspect(j.file());
    if let Err(e) = inspected {
        return (None, Err(e));
    }
    if r.damage != DAMAGE_NONE && (r.damage != DAMAGE_TORN_TAIL || r.later_frames > 0) {
        let why = format!(
            "the journal is damaged ({} at {}): repair it before upgrading",
            r.damage, r.good_bytes
        );
        return (None, Err(Error::other(why)));
    }
    match legacy_only(j.file()) {
        Err(e) => return (None, Err(from_io(e))),
        Ok(false) => return (None, Ok(())),
        Ok(true) => {}
    }
    let name = join(dir, format!("journal.v1.pre-upgrade-{}", seam::now_nanos()));
    if let Err(e) = copy_durably(dir, &name, j.file(), 0, r.size) {
        let why = format!("journal left unchanged, the copy before upgrading failed: {e}");
        return (None, Err(Error::other(why)));
    }
    if let Err(e) = j.recover(None, &mut |_, _| Ok(())) {
        let e = from_journal(e);
        let why = format!(
            "upgrade stopped while reading the journal, after the copy: {}",
            e.message()
        );
        return (Some(name), Err(e.with_message(why)));
    }
    if j.end() == 0 {
        // There was only an interrupted first write: the journal is empty now and opens as new.
        return (Some(name), Ok(()));
    }
    let fence = Entry {
        fence: 1,
        ..Default::default()
    };
    if let Err(e) = j.append(&fence) {
        let e = from_journal(e);
        let why = format!(
            "upgrade stopped while writing the marker, after the copy: {}",
            e.message()
        );
        return (Some(name), Err(e.with_message(why)));
    }
    (Some(name), Ok(()))
}
