use super::crypto::{self, Payload};
use super::store::{self, Kind};
use super::{keys, run_dir_prefix};
use crate::{Error, Home, Result};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use signal_hook::consts::{SIGCHLD, SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::Command;

// With keep_existing, a name that the caller's environment already holds
// keeps the caller's value, as python-dotenv does with override=False.
fn caller_keeps(keep_existing: bool, name: &str) -> bool {
    keep_existing && std::env::var_os(name).is_some()
}

pub fn explain(
    home: &Home,
    project: &str,
    env: Option<&str>,
    globals: &[String],
    keep_existing: bool,
) -> Result<Vec<String>> {
    let resolution = store::resolve(home, project, env, globals)?;
    let now = super::expiry::now();
    let mut lines: Vec<String> = resolution
        .items
        .into_iter()
        .map(|r| {
            // A name the shell keeps uses the shell's value, whose expiry
            // the vault does not know.
            let kept = caller_keeps(keep_existing, &r.name);
            let layer = if kept { "shell".to_string() } else { r.layer };
            let until = super::expiry::read_sidecar(&r.path)
                .filter(|_| !kept)
                .map(|at| format!("  {}", super::expiry::describe(at, now)))
                .unwrap_or_default();
            format!("{}  {layer}  {:?}{until}", r.name, r.kind)
        })
        .collect();
    for name in resolution.hidden {
        if caller_keeps(keep_existing, &name) {
            lines.push(format!("{name}  shell  {:?}", Kind::Deleted));
        }
    }
    Ok(lines)
}

// One text secret, decrypted for a3t's own use. It is never printed.
pub fn value(home: &Home, project: &str, globals: &[String], name: &str) -> Result<Option<String>> {
    let resolution = store::resolve(home, project, None, globals)?;
    let Some(item) = resolution.items.iter().find(|i| i.name == name) else {
        return Ok(None);
    };
    let identity = keys::load_identity()?;
    match crypto::open(&identity, &std::fs::read(&item.path)?)? {
        Payload::Value(bytes) => std::str::from_utf8(&bytes)
            .map(|v| Some(v.trim().to_string()))
            .map_err(|_| Error::new(format!("{name} is not text"))),
        Payload::File { .. } => Err(Error::new(format!(
            "{name} is a file secret, ag needs text"
        ))),
    }
}

pub fn run(
    home: &Home,
    project: &str,
    env: Option<&str>,
    globals: &[String],
    keep_existing: bool,
    command: &[String],
) -> Result<i32> {
    let (program, args) = command
        .split_first()
        .ok_or_else(|| Error::new("no command given after --"))?;
    sweep_stale();
    let resolution = store::resolve(home, project, env, globals)?;
    // A value past its expiry still goes to the command: the date only
    // informs, so a note on stderr says which ones to renew.
    let now = super::expiry::now();
    for item in &resolution.items {
        if caller_keeps(keep_existing, &item.name) {
            continue;
        }
        if let Some(line) = super::expiry::read_sidecar(&item.path)
            .and_then(|at| super::expiry::note(&item.name, &item.layer, at, now))
        {
            eprintln!("note: {line}");
        }
    }
    let mut files: Option<FileSecrets> = None;
    let mut cmd = Command::new(program);
    cmd.args(args);
    for name in &resolution.hidden {
        if !caller_keeps(keep_existing, name) {
            cmd.env_remove(name);
        }
    }
    // Drop the decrypted age identity before exec or supervising a child.
    {
        let identity = keys::load_identity()?;
        for item in &resolution.items {
            if caller_keeps(keep_existing, &item.name) {
                continue;
            }
            match crypto::open(&identity, &std::fs::read(&item.path)?)? {
                Payload::Value(bytes) => {
                    let text = std::str::from_utf8(&bytes).map_err(|_| {
                        Error::new(format!("{} is not text: set it with --file", item.name))
                    })?;
                    cmd.env(&item.name, text);
                }
                Payload::File { name, bytes } => {
                    let files = match &files {
                        Some(files) => files,
                        None => files.insert(FileSecrets::create()?),
                    };
                    let path = files.temp.write(&item.name, &name, &bytes)?;
                    cmd.env(&item.name, path);
                }
            }
            debug_assert!(item.kind != Kind::Deleted);
        }
    }
    let cannot_run = |e: std::io::Error| Error::new(format!("cannot run {program}: {e}"));
    match files {
        // With nothing to remove afterwards, the command takes the place of
        // az, so each signal and the exit status are its own.
        None => Err(cannot_run(cmd.exec())),
        Some(files) => files.supervise(cmd).map_err(cannot_run),
    }
}

// The folder of decrypted file secrets, and the signals that ag must outlive
// to remove it.
struct FileSecrets {
    temp: TempDir,
    signals: Signals,
}

impl FileSecrets {
    // The handlers come first: from the first plain byte on disk, no signal
    // can end ag before it removes the folder.
    fn create() -> Result<FileSecrets> {
        let signals = Signals::new([SIGTERM, SIGINT, SIGHUP, SIGCHLD])?;
        let temp = TempDir::create()?;
        Ok(FileSecrets { temp, signals })
    }

    // Runs the command as a child, passes each signal on to it, and returns
    // its exit code, or 128 plus the signal that ended it, as a shell does.
    fn supervise(mut self, mut cmd: Command) -> std::io::Result<i32> {
        if let Some(signal) = self.signals.pending().find(|s| *s != SIGCHLD) {
            return Ok(128 + signal);
        }
        let mut child = cmd.spawn()?;
        // Release the Command (and its plaintext secret env map) before waiting.
        drop(cmd);
        let pid = Pid::from_raw(libc::pid_t::try_from(child.id()).map_err(std::io::Error::other)?);
        for signal in self.signals.forever() {
            if signal == SIGCHLD {
                // The only wait is here, so a signal never goes to a pid that
                // was already reaped.
                if let Some(status) = child.try_wait()? {
                    return Ok(status
                        .code()
                        .or_else(|| status.signal().map(|s| 128 + s))
                        .unwrap_or(1));
                }
            } else if let Ok(signal) = Signal::try_from(signal) {
                let _ = kill(pid, signal);
            }
        }
        Err(std::io::Error::other("the signal stream ended"))
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn create() -> Result<TempDir> {
        Self::create_in(&std::env::temp_dir())
    }

    fn create_in(parent: &Path) -> Result<TempDir> {
        let dir = parent.join(format!(
            "{}{}",
            run_dir_prefix(),
            crate::fs_util::unique_tag()
        ));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(TempDir(dir))
    }

    // One folder per item keeps the original file name, so a tool that checks
    // the extension still accepts it.
    fn write(&self, item: &str, file_name: &str, bytes: &[u8]) -> Result<PathBuf> {
        let safe = Path::new(file_name)
            .file_name()
            .ok_or_else(|| Error::new("file secret has no name"))?;
        let folder = self.0.join(item);
        std::fs::create_dir(&folder)?;
        let path = folder.join(safe);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        std::io::Write::write_all(&mut file, bytes)?;
        Ok(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// A run that crashed or was killed leaves its folder behind. Remove every
// folder whose process is gone.
fn sweep_stale() {
    sweep_stale_in(&std::env::temp_dir());
}

fn sweep_stale_in(parent: &Path) {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(pid) = name
            .strip_prefix(run_dir_prefix())
            .and_then(|rest| rest.split('-').next())
            .and_then(|p| p.parse::<u32>().ok())
        else {
            continue;
        };
        let alive = process_alive(pid);
        if !alive {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

fn process_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return true;
    };
    // SAFETY: kill(pid, 0) sends no signal and only checks process existence.
    let rc = unsafe { libc::kill(pid, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(test)]
mod tests {
    use super::{TempDir, run_dir_prefix, sweep_stale_in};

    #[test]
    fn run_dirs_are_unique_and_sweep_removes_dead_dirs_not_symlinks() {
        let root =
            std::env::temp_dir().join(format!("a3t-run-test-{}", crate::fs_util::unique_tag()));
        std::fs::create_dir_all(&root).unwrap();

        let first = TempDir::create_in(&root).unwrap();
        let second = TempDir::create_in(&root).unwrap();
        assert_ne!(first.0, second.0);
        assert!(first.0.is_dir() && second.0.is_dir());

        let legacy_dead = root.join(format!("{}999999", run_dir_prefix()));
        let tagged_dead = root.join(format!("{}999999-123-0", run_dir_prefix()));
        let outside = root.join("keep-outside");
        let symlink_dead = root.join(format!("{}999999-link", run_dir_prefix()));
        std::fs::create_dir(&legacy_dead).unwrap();
        std::fs::create_dir(&tagged_dead).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, &symlink_dead).unwrap();

        sweep_stale_in(&root);
        assert!(!legacy_dead.exists());
        assert!(!tagged_dead.exists());
        assert!(outside.is_dir());
        assert!(std::fs::symlink_metadata(&symlink_dead).is_ok());
        assert!(first.0.is_dir() && second.0.is_dir());

        drop(first);
        drop(second);
        let _ = std::fs::remove_dir_all(&root);
    }
}
