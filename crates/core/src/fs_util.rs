use crate::{Error, Result};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TAG_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn unique_tag() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        TAG_SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

// Writes to a fresh sibling created with O_EXCL, fsyncs, and renames into
// place so no partial write or symlink target is ever left behind.
pub(crate) fn write_atomic(
    path: &Path,
    bytes: &[u8],
    mode: Option<u32>,
    refuse_symlink: bool,
) -> Result<()> {
    if refuse_symlink && std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(Error::new(format!("{} is a symlink", path.display())));
    }
    stage(path, bytes, mode)?.publish()
}

/// New text for `path`, written and synced in a sibling file. `publish`
/// renames it into place. A staged file that is never published is removed.
pub(crate) struct Staged {
    tmp: PathBuf,
    path: PathBuf,
    done: bool,
}

pub(crate) fn stage(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<Staged> {
    let copied = match mode {
        Some(_) => None,
        None => match std::fs::symlink_metadata(path) {
            Ok(m) if m.file_type().is_file() => Some((m.permissions().mode() & 0o777, m.gid())),
            Ok(_) => None,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(Error::io(path, e)),
        },
    };
    let target_mode = mode.or_else(|| copied.map(|(m, _)| m));
    let tmp = path.with_file_name(format!(".a3t-pending-{}", unique_tag()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    if copied.is_some() {
        // Start owner-only before matching the original group and mode.
        opts.mode(0o600);
    } else if let Some(m) = mode {
        opts.mode(m);
    }
    let mut file = opts.open(&tmp).map_err(|e| Error::io(&tmp, e))?;
    let staged = Staged {
        tmp,
        path: path.to_path_buf(),
        done: false,
    };
    if let Some((copied_mode, orig_gid)) = copied
        && (copied_mode & 0o070) != 0
    {
        let staged_gid = file.metadata().map_err(|e| Error::io(path, e))?.gid();
        if staged_gid != orig_gid {
            // SAFETY: file holds a valid open descriptor; uid_t::MAX leaves owner unchanged.
            let rc = unsafe { libc::fchown(file.as_raw_fd(), libc::uid_t::MAX, orig_gid) };
            if rc != 0 {
                return Err(Error::io(path, std::io::Error::last_os_error()));
            }
        }
    }
    file.write_all(bytes)
        .and_then(|()| match target_mode {
            Some(m) => file.set_permissions(std::fs::Permissions::from_mode(m)),
            None => Ok(()),
        })
        .and_then(|()| file.sync_all())
        .map_err(|e| Error::io(path, e))?;
    Ok(staged)
}

impl Staged {
    pub(crate) fn publish(mut self) -> Result<()> {
        std::fs::rename(&self.tmp, &self.path).map_err(|e| Error::io(&self.path, e))?;
        self.done = true;
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.tmp);
        }
    }
}

/// Puts each of two files in the other's place in one step. An error means that
/// neither moved, such as on a filesystem that cannot do it.
pub(crate) fn swap(a: &Path, b: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let flag = libc::RENAME_SWAP;
    #[cfg(target_os = "linux")]
    let flag = libc::RENAME_EXCHANGE;
    rename_with(a, b, flag)
}

/// Renames a file or link, and fails when anything has the new name already.
pub(crate) fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let flag = libc::RENAME_EXCL;
    #[cfg(target_os = "linux")]
    let flag = libc::RENAME_NOREPLACE;
    rename_with(from, to, flag)
}

fn rename_with(a: &Path, b: &Path, flag: libc::c_uint) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let [a, b] = [a, b].map(|p| std::ffi::CString::new(p.as_os_str().as_bytes()));
    let (a, b) = (a?, b?);
    // SAFETY: both paths are NUL-terminated strings that outlive the call.
    #[cfg(target_os = "macos")]
    let rc = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), flag) };
    // SAFETY: as above; AT_FDCWD resolves them as any other path.
    #[cfg(target_os = "linux")]
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            flag,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

// Whether a path that was not found lies behind a link whose target is
// missing, such as a folder on a disk that is not mounted. What it holds is
// then not known, rather than gone.
pub(crate) fn leads_nowhere(path: &Path) -> bool {
    path.ancestors()
        .find_map(|p| Some((p, std::fs::symlink_metadata(p).ok()?)))
        .is_some_and(|(p, meta)| meta.file_type().is_symlink() && !p.exists())
}

// The text of a file, or None when there is no such file.
pub(crate) fn read_if_there(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !leads_nowhere(path) => Ok(None),
        Err(e) => Err(Error::new(format!("cannot read {}: {e}", path.display()))),
    }
}

pub(crate) fn ensure_private_dir(dir: &Path) -> Result<()> {
    let normalized: PathBuf = dir.components().collect();
    if std::fs::symlink_metadata(&normalized).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(Error::new(format!("{} is a symlink", dir.display())));
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&normalized)
        .map_err(|e| Error::io(dir, e))?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(&normalized)
        .map_err(|e| {
            if e.raw_os_error() == Some(libc::ELOOP) {
                Error::new(format!("{} is a symlink", dir.display()))
            } else {
                Error::io(dir, e)
            }
        })?;
    file.set_permissions(std::fs::Permissions::from_mode(0o700))
        .map_err(|e| Error::io(dir, e))?;
    Ok(())
}

pub(crate) fn replace_dir_atomic(staging: &Path, target: &Path, backup: &Path) -> Result<()> {
    if std::fs::symlink_metadata(backup).is_ok() {
        return Err(Error::new(format!(
            "backup slot {} already exists",
            backup.display()
        )));
    }
    let not_placed = |e| Error::new(format!("cannot put {} in place: {e}", target.display()));
    let old_meta = std::fs::symlink_metadata(target).ok();
    let had_old = old_meta.is_some();
    let old_is_dir = old_meta.is_some_and(|m| m.file_type().is_dir());
    if had_old {
        // One step, so a stop at any point leaves the target there. Only a
        // filesystem that cannot do it gets the two renames below.
        match swap(staging, target) {
            Ok(()) => {
                discard_old(staging, old_is_dir);
                return Ok(());
            }
            Err(e) if cannot_swap(&e) => {}
            Err(e) => return Err(not_placed(e)),
        }
        std::fs::rename(target, backup)
            .map_err(|e| Error::new(format!("cannot move {} aside: {e}", target.display())))?;
    } else if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
    }
    if let Err(e) = std::fs::rename(staging, target) {
        let msg = not_placed(e).to_string();
        if had_old && let Err(back) = std::fs::rename(backup, target) {
            return Err(Error::new(format!(
                "{msg}. The earlier folder could not be restored ({back}): it is at {}",
                backup.display()
            )));
        }
        return Err(Error::new(msg));
    }
    if had_old {
        discard_old(backup, old_is_dir);
    }
    Ok(())
}

fn cannot_swap(e: &std::io::Error) -> bool {
    [libc::ENOTSUP, libc::EINVAL, libc::ENOSYS]
        .iter()
        .any(|code| e.raw_os_error() == Some(*code))
}

fn discard_old(path: &Path, is_dir: bool) {
    let _ = if is_dir {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
}

pub(crate) fn create_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_file_name(format!(".a3t-pending-{}", unique_tag()));
    let mut file = std::fs::File::create_new(&tmp)?;
    let publish = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| std::fs::hard_link(&tmp, path));
    let cleanup = std::fs::remove_file(&tmp);
    publish.and(cleanup)
}

#[cfg(test)]
mod tests {
    use super::{ensure_private_dir, replace_dir_atomic, swap, unique_tag, write_atomic};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn write_atomic_preserves_existing_file_mode_when_mode_is_none() {
        let root = std::env::temp_dir().join(format!("a3t-write-mode-{}", unique_tag()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("secret.txt");
        std::fs::write(&file, b"before").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();

        let staged = super::stage(&file, b"after", None).unwrap();
        assert!(
            staged
                .tmp
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(".a3t-pending-")),
            "staged temp file must match STORE_IGNORES: {}",
            staged.tmp.display()
        );
        staged.publish().unwrap();
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "existing mode must be preserved");
        assert_eq!(std::fs::read(&file).unwrap(), b"after");

        // Non-NotFound metadata errors (e.g. ENOTDIR) must propagate instead of falling back.
        let not_a_dir_child = file.join("child");
        assert!(write_atomic(&not_a_dir_child, b"x", None, true).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn swap_moves_both_files_or_neither() {
        let tmp = tempfile::tempdir().unwrap();
        let [a, b, none] = ["a", "b", "none"].map(|n| tmp.path().join(n));
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        swap(&a, &b).unwrap();
        assert_eq!(std::fs::read(&a).unwrap(), b"b");
        assert_eq!(std::fs::read(&b).unwrap(), b"a");
        let missing = swap(&a, &none).unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(std::fs::read(&a).unwrap(), b"b");
        assert!(!none.exists());
    }

    #[test]
    fn a_folder_is_there_at_every_moment_of_its_replacement() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("target");
        // A look that began on the old folder misses when that folder is
        // removed before it ends. Nobody can remove these, so a miss is a gap.
        let kept = |dir: &std::path::Path| {
            std::fs::create_dir_all(dir.join("kept/file")).unwrap();
            let mode = std::fs::Permissions::from_mode(0o500);
            std::fs::set_permissions(dir.join("kept"), mode).unwrap();
        };
        kept(&target);
        let done = AtomicBool::new(false);
        let gone = std::thread::scope(|scope| {
            let watch = scope.spawn(|| {
                let mut gone = 0;
                while !done.load(Ordering::Relaxed) {
                    gone += usize::from(!target.exists());
                }
                gone
            });
            for round in 0..500 {
                let [staging, backup] =
                    ["staging", "backup"].map(|name| tmp.path().join(format!("{name}-{round}")));
                kept(&staging);
                replace_dir_atomic(&staging, &target, &backup).unwrap();
            }
            done.store(true, Ordering::Relaxed);
            watch.join().unwrap()
        });
        for dir in std::fs::read_dir(tmp.path()).unwrap() {
            let mode = std::fs::Permissions::from_mode(0o700);
            std::fs::set_permissions(dir.unwrap().path().join("kept"), mode).unwrap();
        }
        assert_eq!(gone, 0);
    }

    #[test]
    fn replace_dir_atomic_swaps_restores_and_handles_file_targets() {
        let root = std::env::temp_dir().join(format!("a3t-replace-dir-{}", unique_tag()));
        let target = root.join("target");
        let staging = root.join("staging");
        let backup = root.join("backup");

        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("old.txt"), "old").unwrap();
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("new.txt"), "new").unwrap();

        // Refuse if backup slot already exists.
        std::fs::create_dir_all(&backup).unwrap();
        let err = replace_dir_atomic(&staging, &target, &backup).unwrap_err();
        assert!(err.to_string().contains("already exists"), "got: {err}");
        assert_eq!(
            std::fs::read_to_string(target.join("old.txt")).unwrap(),
            "old"
        );
        std::fs::remove_dir_all(&backup).unwrap();

        replace_dir_atomic(&staging, &target, &backup).unwrap();
        assert_eq!(
            std::fs::read_to_string(target.join("new.txt")).unwrap(),
            "new"
        );
        assert!(!target.join("old.txt").exists());
        assert!(!backup.exists());

        // Missing staging triggers rollback and restores target.
        let missing = root.join("missing-staging");
        let err = replace_dir_atomic(&missing, &target, &backup).unwrap_err();
        assert!(err.to_string().contains("cannot put"), "got: {err}");
        assert_eq!(
            std::fs::read_to_string(target.join("new.txt")).unwrap(),
            "new"
        );
        assert!(!backup.exists());

        // Replacing a regular file cleans up the file backup without leaving it behind.
        let file_target = root.join("was-file");
        let file_staging = root.join("dir-staging");
        let file_backup = root.join("file-backup");
        std::fs::write(&file_target, "plain").unwrap();
        std::fs::create_dir_all(&file_staging).unwrap();
        std::fs::write(file_staging.join("index.html"), "<p>hi</p>").unwrap();
        replace_dir_atomic(&file_staging, &file_target, &file_backup).unwrap();
        assert!(file_target.is_dir());
        assert!(!file_backup.exists());

        // Create a brand-new target when none existed before.
        let fresh_target = root.join("nested/fresh");
        let fresh_staging = root.join("fresh-staging");
        let fresh_backup = root.join("fresh-backup");
        std::fs::create_dir_all(&fresh_staging).unwrap();
        std::fs::write(fresh_staging.join("ok.txt"), "ok").unwrap();
        replace_dir_atomic(&fresh_staging, &fresh_target, &fresh_backup).unwrap();
        assert_eq!(
            std::fs::read_to_string(fresh_target.join("ok.txt")).unwrap(),
            "ok"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ensure_private_dir_refuses_symlink_and_preserves_target_mode() {
        let root = std::env::temp_dir().join(format!("a3t-fs-util-test-{}", unique_tag()));
        let target = root.join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();

        let link = root.join("config-link");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let err = ensure_private_dir(&link).unwrap_err();
        assert!(err.to_string().contains("symlink"), "got: {err}");
        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o755,
            "symlink target permissions must stay unchanged"
        );

        let link_with_slash = std::path::PathBuf::from(format!("{}/", link.display()));
        let err = ensure_private_dir(&link_with_slash).unwrap_err();
        assert!(err.to_string().contains("symlink"), "got: {err}");
        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);

        let _ = std::fs::remove_dir_all(&root);
    }
}
