//! Mirrors `upgrade.go`. Row 8 of the port, apart from the check the node makes when it opens a legacy journal:
//! whether the journal was written by 0.2.x alone, and the error that says so. `UpgradeJournal` is not ported yet.

use crate::errors::{Error, Kind};
use crate::journal::{valid_header, FRAME_HEADER, MAX_FRAME, SIGNATURE};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::FileExt;
use std::path::Path;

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
             up the directory by copying it, then run: dost-repair -data {dir} -upgrade"
        ),
    )
}
