//! The directory that is synced is the one the files were made in: after a symbolic link, `link/../store` is
//! `store` to `journal::join` and `other/store` to the system. Here `other/store` is not there, so opening the
//! spelled path fails. Go's `sync_path_test.go`, for what is private.

use crate::journal::sync_path;
use crate::repair::copy_durably;
use crate::segmented_node::clear_abandoned_init;
use std::fs::File;
use std::path::{Path, PathBuf};

/// Makes a directory that was not there, so that what is removed at the end is this test's own. In it, `link`
/// points at `other/sub`, and `store` is where `link/../store` is cleaned to.
fn layout(stem: &str) -> (PathBuf, PathBuf) {
    for number in 0.. {
        let top = std::env::temp_dir().join(format!("dostoevsky-{stem}-{}-{number}", std::process::id()));
        match std::fs::create_dir(&top) {
            Ok(()) => {
                std::fs::create_dir_all(top.join("other/sub")).unwrap();
                std::fs::create_dir(top.join("store")).unwrap();
                std::os::unix::fs::symlink("other/sub", top.join("link")).unwrap();
                let spelled = top.join("link/../store");
                return (top, spelled);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", top.display()),
        }
    }
    unreachable!()
}

#[test]
fn the_copy_of_removed_bytes_syncs_the_directory_it_was_made_in() {
    let _turn = crate::seam::test_turn();
    let (top, spelled) = layout("sync-copy");
    std::fs::write(top.join("store/source"), b"removed bytes").unwrap();
    let source = File::open(top.join("store/source")).unwrap();
    copy_durably(&spelled, &top.join("store/copy"), &source, 0, 13).unwrap();
    assert_eq!(std::fs::read(top.join("store/copy")).unwrap(), b"removed bytes");
    assert!(!top.join("other/store").exists());
    std::fs::remove_dir_all(&top).unwrap();
}

#[test]
fn clearing_an_abandoned_start_syncs_the_data_directory() {
    let _turn = crate::seam::test_turn();
    let (top, spelled) = layout("sync-clear");
    std::fs::create_dir(top.join("store/segments")).unwrap();
    let marker = File::create(top.join("store/journal.v1")).unwrap();
    clear_abandoned_init(&marker, &spelled, &top.join("store/segments")).unwrap();
    assert!(!top.join("store/segments").exists());
    assert!(!top.join("other/store").exists());
    std::fs::remove_dir_all(&top).unwrap();
}

#[test]
fn the_empty_path_stays_empty() {
    assert!(sync_path(Path::new("")).as_os_str().is_empty());
    assert_eq!(sync_path(Path::new("link/../store")), Path::new("store"));
}
