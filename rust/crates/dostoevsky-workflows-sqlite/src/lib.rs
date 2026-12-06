//! The SQLite file of the Go workflow engine, read for its migration. Both directions of a migration must show that
//! every record arrived: one hash for each, as `contracts/v1/workflows/README.md` defines it.

use std::fmt;
use std::path::Path;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};

/// One row of one table.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Record {
    pub table: String,
    /// In lowercase hex.
    pub sha256: String,
}

#[derive(Debug)]
pub enum Error {
    Sqlite(rusqlite::Error),
    /// The engine writes no floating-point column, and the hash defines no form for one.
    Real {
        table: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Sqlite(e) => write!(f, "{e}"),
            Error::Real { table } => write!(f, "table {table} holds a floating-point value"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Error {
        Error::Sqlite(e)
    }
}

/// A storage class letter, the length as 8 bytes, big endian, and the bytes.
fn field(hash: &mut Sha256, class: u8, bytes: &[u8]) {
    hash.update([class]);
    hash.update((bytes.len() as u64).to_be_bytes());
    hash.update(bytes);
}

/// Every record of the file at `path`, sorted, all read from one state of it. The file must exist; nothing in it is
/// changed.
pub fn records(path: &Path) -> Result<Vec<Record>, Error> {
    // Not read-only: a closed write-ahead-log database may have no shared-memory file, which some SQLite builds then
    // refuse to open that way. Without SQLITE_OPEN_CREATE a missing file stays missing.
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(path, flags)?;
    db.execute_batch("PRAGMA query_only=ON; BEGIN")?;
    let tables = db
        .prepare("SELECT name FROM sqlite_master WHERE type='table'")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::new();
    for table in tables {
        let mut statement = db.prepare(&format!("SELECT * FROM \"{}\"", table.replace('"', "\"\"")))?;
        let columns = statement.column_count();
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let mut hash = Sha256::new();
            field(&mut hash, b't', table.as_bytes());
            for i in 0..columns {
                match row.get_ref(i)? {
                    ValueRef::Null => field(&mut hash, b'n', b""),
                    ValueRef::Integer(n) => field(&mut hash, b'i', n.to_string().as_bytes()),
                    ValueRef::Text(bytes) => field(&mut hash, b't', bytes),
                    ValueRef::Blob(bytes) => field(&mut hash, b'b', bytes),
                    ValueRef::Real(_) => return Err(Error::Real { table }),
                }
            }
            let sha256 = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
            out.push(Record {
                table: table.clone(),
                sha256,
            });
        }
    }
    out.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct File(PathBuf);

    impl File {
        fn new(name: &str, sql: &str) -> File {
            let path = std::env::temp_dir().join(format!("workflows-sqlite-{}-{name}", std::process::id()));
            let file = File(path);
            file.remove();
            Connection::open(&file.0).unwrap().execute_batch(sql).unwrap();
            file
        }

        fn remove(&self) {
            for suffix in ["", "-wal", "-shm"] {
                let mut path = self.0.clone().into_os_string();
                path.push(suffix);
                let _ = std::fs::remove_file(path);
            }
        }
    }

    impl Drop for File {
        fn drop(&mut self) {
            self.remove();
        }
    }

    #[test]
    fn a_record_hashes_the_table_and_each_column_with_its_class() {
        let file = File::new(
            "one",
            "CREATE TABLE t(a,b,c,d); INSERT INTO t VALUES(CAST(x'ff31' AS TEXT),-7,x'',NULL)",
        );
        let mut bytes = Vec::new();
        for (class, value) in [
            (b't', &b"t"[..]),
            (b't', b"\xff1"),
            (b'i', b"-7"),
            (b'b', b""),
            (b'n', b""),
        ] {
            bytes.push(class);
            bytes.extend((value.len() as u64).to_be_bytes());
            bytes.extend(value);
        }
        let want: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            records(&file.0).unwrap(),
            [Record {
                table: "t".into(),
                sha256: want
            }]
        );
    }

    #[test]
    fn the_storage_class_is_part_of_the_record() {
        let mut seen = Vec::new();
        for (number, value) in ["'1'", "1", "x'31'", "NULL", "''"].iter().enumerate() {
            let sql = format!("CREATE TABLE t(a); INSERT INTO t VALUES({value})");
            seen.push(
                records(&File::new(&format!("class{number}"), &sql).0)
                    .unwrap()
                    .remove(0)
                    .sha256,
            );
        }
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 5);
    }

    #[test]
    fn a_floating_point_value_and_a_missing_file_are_refused() {
        let file = File::new("real", "CREATE TABLE t(a); INSERT INTO t VALUES(1.5)");
        assert!(matches!(records(&file.0), Err(Error::Real { .. })));
        let missing = file.0.with_extension("absent");
        assert!(records(&missing).is_err());
        assert!(!missing.exists());
    }
}
