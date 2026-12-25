//! The mimium standard library, embedded in the plugin and written to `~/.mimium/lib` on first use.
//! build.rs fetches it from mimium-rs.

use include_dir::{include_dir, Dir};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static STDLIB_DIR: Dir<'_> = include_dir!("$OUT_DIR/mimium-lib");

/// Writes the library to `lib_dir` unless that folder already has content.
/// Returns whether it was written.
pub(crate) fn install_if_missing(lib_dir: &Path) -> io::Result<bool> {
    if has_content(lib_dir)? {
        return Ok(false);
    }

    let parent = lib_dir
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "library path has no parent"))?;
    fs::create_dir_all(parent)?;

    // Several plugin instances or hosts may start at once: write aside, then rename, so that nobody
    // sees a partly written library.
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let staging = parent.join(format!(
        ".lib-staging-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));

    let result = write_and_publish(&staging, lib_dir);
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
        // Another instance may have been faster.
        if has_content(lib_dir).unwrap_or(false) {
            return Ok(false);
        }
    }
    result.map(|()| true)
}

fn write_and_publish(staging: &Path, lib_dir: &Path) -> io::Result<()> {
    fs::create_dir_all(staging)?;
    STDLIB_DIR.extract(staging)?;
    // Windows does not rename onto an existing folder. remove_dir only removes an empty one.
    match fs::remove_dir(lib_dir) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    fs::rename(staging, lib_dir)
}

fn has_content(dir: &Path) -> io::Result<bool> {
    match fs::read_dir(dir) {
        Ok(mut entries) => Ok(entries.next().is_some()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("mimium-stdlib-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn writes_library_when_missing_or_empty() {
        let root = TempDir::new("missing");
        let lib = root.0.join("home/.mimium/lib");
        assert!(install_if_missing(&lib).unwrap());
        assert!(lib.join("core.mmm").is_file());
        assert!(!install_if_missing(&lib).unwrap());

        let empty = root.0.join("empty/lib");
        fs::create_dir_all(&empty).unwrap();
        assert!(install_if_missing(&empty).unwrap());
        assert!(empty.join("core.mmm").is_file());
        // No staging folder is left behind.
        assert_eq!(fs::read_dir(root.0.join("empty")).unwrap().count(), 1);
    }

    #[test]
    fn keeps_existing_library() {
        let root = TempDir::new("existing");
        let lib = root.0.join("lib");
        fs::create_dir_all(&lib).unwrap();
        fs::write(lib.join("mine.mmm"), "// mine").unwrap();
        assert!(!install_if_missing(&lib).unwrap());
        assert_eq!(fs::read_dir(&lib).unwrap().count(), 1);
    }

    #[test]
    fn concurrent_installs_leave_one_complete_library() {
        let root = TempDir::new("concurrent");
        let lib = root.0.join("lib");
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let lib = lib.clone();
                std::thread::spawn(move || install_if_missing(&lib).unwrap())
            })
            .collect();
        let written = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .filter(|written| *written)
            .count();
        assert_eq!(written, 1);
        assert_eq!(
            fs::read_dir(&lib).unwrap().count(),
            STDLIB_DIR.entries().len()
        );
        assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
    }
}
