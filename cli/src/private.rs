//! Files that hold a cell's memory (snapshots, bundles, module files):
//! whatever the cell knew is in them, so only their owner reads them.

use crate::keys;
use std::fs;
use std::io::Write;
use std::path::Path;

/// Writes `bytes` to `path` for its owner alone, in place of what was
/// there, all at once: a new file of mode 0600 under a random name beside
/// it, renamed once whole and removed on a failure. No name is shared with
/// another write under way, and no link is followed: one at `path` is
/// replaced.
pub fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    write_with(path, |file| file.write_all(bytes))
}

/// [`write`] of what `fill` puts in the file.
pub fn write_with(
    path: &Path,
    fill: impl FnOnce(&mut fs::File) -> std::io::Result<()>,
) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let at = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
    // Renaming over a device would take it away.
    if fs::metadata(path).is_ok_and(|m| !m.is_file()) {
        return Err(format!(
            "cannot write {}: not a regular file",
            path.display()
        ));
    }
    let id = u64::from_le_bytes(keys::random()?);
    let tmp = path.with_file_name(format!(".rhizo-{id:016x}.partial"));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(at)?;
    fill(&mut file)
        .and_then(|()| fs::rename(&tmp, path))
        .map_err(|e| {
            let _ = fs::remove_file(&tmp);
            at(e)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rhizo-private-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let names = fs::read_dir(dir).unwrap();
        let mut names: Vec<_> = names
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// Two saves at once to names that differ only in their extension each
    /// hold their own cell, and leave nothing else: the second runs whole
    /// while the first is half written.
    #[test]
    fn writes_at_once_keep_their_own_bytes() {
        let dir = temp("at-once");
        let (one, two) = (dir.join("agent.1"), dir.join("agent.2"));
        let first = write_with(&one, |file| {
            file.write_all(b"cell ")?;
            assert_eq!(write(&two, b"cell 2, longer"), Ok(()));
            file.write_all(b"1")
        });
        assert_eq!(fs::read(&two).unwrap(), b"cell 2, longer");
        assert_eq!(first, Ok(()));
        assert_eq!(fs::read(&one).unwrap(), b"cell 1");
        assert_eq!(names(&dir), ["agent.1", "agent.2"]);
        let _ = fs::remove_dir_all(&dir);
    }

    /// The file is its owner's alone, even in place of one others read; a
    /// link there is replaced, not followed; a failure leaves nothing.
    #[test]
    fn written_files_are_their_owners_alone() {
        let dir = temp("owner");
        let mode = |p: &Path| fs::symlink_metadata(p).unwrap().permissions().mode();
        let open = dir.join("open.rhz");
        fs::write(&open, b"old").unwrap();
        fs::set_permissions(&open, fs::Permissions::from_mode(0o644)).unwrap();
        write(&open, b"new").unwrap();
        assert_eq!(fs::read(&open).unwrap(), b"new");
        assert_eq!(mode(&open) & 0o777, 0o600);

        let (link, other) = (dir.join("link.rhz"), dir.join("other"));
        fs::write(&other, b"other").unwrap();
        symlink(&other, &link).unwrap();
        write(&link, b"cell").unwrap();
        assert_eq!(fs::read(&other).unwrap(), b"other");
        assert_eq!(fs::read(&link).unwrap(), b"cell");
        assert!(fs::symlink_metadata(&link).unwrap().is_file());

        let full = |_: &mut fs::File| Err(std::io::ErrorKind::StorageFull.into());
        assert!(write_with(&open, full).is_err());
        assert_eq!(fs::read(&open).unwrap(), b"new");
        assert!(write(&dir.join("n".repeat(300)), b"cell").is_err());
        fs::create_dir(dir.join("dir")).unwrap();
        assert!(write(&dir.join("dir"), b"cell").is_err());
        assert_eq!(names(&dir), ["dir", "link.rhz", "open.rhz", "other"]);
        let _ = fs::remove_dir_all(&dir);
    }
}
