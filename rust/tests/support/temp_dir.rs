use std::{fs, io, path::PathBuf};

/// Atomically claim a fresh directory; only remove the directory this test created.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(label: &str) -> Self {
        let root = match std::env::var_os("ZEO_ROOT")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            Some(root) => root.join("tmp"),
            None => std::env::current_exe()
                .expect("test executable")
                .parent()
                .expect("cargo test output directory")
                .join("test-tmp"),
        };
        fs::create_dir_all(&root).expect("create test scratch root");
        for sequence in 0u64.. {
            let path = root.join(format!("dostoevsky-{label}-{}-{sequence}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("could not create {}: {error}", path.display()),
            }
        }
        unreachable!()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
