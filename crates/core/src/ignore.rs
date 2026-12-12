use crate::{Error, Home, Result, git};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

// Anchored to the repo root: a bare `a3t` would also hide `projects/a3t/`
// inside the store, and `a3t/` would not match the link, which is a file.
pub const GLOBAL_ENTRY: &str = "/a3t";

pub fn ensure_global_entry() -> Result<PathBuf> {
    let path = excludes_file()?;
    ensure_lines(&path, &[GLOBAL_ENTRY], false)?;
    Ok(path)
}

// A clone's own .gitignore must not be a symlink, because a3t would write
// through it. The user's global ignore file may be one, which is their choice.
pub fn ensure_lines(path: &Path, wanted: &[&str], refuse_symlink: bool) -> Result<bool> {
    if refuse_symlink && std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(Error::new(format!(
            "{} is a symlink: ag will not write through it",
            path.display()
        )));
    }
    let existing = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(Error::new(format!("cannot read {}: {e}", path.display()))),
    };
    let missing: Vec<&str> = wanted
        .iter()
        .copied()
        .filter(|w| !existing.lines().any(|l| l.trim() == *w))
        .collect();
    if missing.is_empty() {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    if !existing.is_empty() && !existing.ends_with('\n') {
        file.write_all(b"\n")?;
    }
    for line in missing {
        writeln!(file, "{line}")?;
    }
    Ok(true)
}

// The user's own ignore file, kept in the store so that one edit reaches every
// machine. It has no dot in its name: git would apply a `.gitignore` in the
// store to the store's own paths.
pub fn store_file(home: &Home) -> PathBuf {
    home.root.join("user").join("gitignore")
}

fn rules_of(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
}

// Points git's global ignore at the file in the store. The first machine
// gives its own file to the store. A later machine stops when it holds a
// rule that the store lacks, unless `drop` says to lose it.
// None when git reads the store file already.
pub fn use_store_file(home: &Home, drop: bool) -> Result<Option<PathBuf>> {
    let stored = store_file(home);
    let current = excludes_file()?;
    if current == stored {
        return Ok(None);
    }
    let local = match std::fs::read_to_string(&current) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(Error::new(format!(
                "cannot read {}: {e}",
                current.display()
            )));
        }
    };
    match std::fs::read_to_string(&stored) {
        Ok(shared) => {
            let missing: Vec<&str> = rules_of(&local)
                .filter(|rule| !rules_of(&shared).any(|s| s == *rule))
                .collect();
            if !missing.is_empty() && !drop {
                return Err(Error::new(format!(
                    "{} holds rules that {} lacks:\n  {}\nAdd them to the store file, or pass --drop to lose them on this machine",
                    current.display(),
                    stored.display(),
                    missing.join("\n  ")
                )));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = stored.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&stored, &local)?;
        }
        Err(e) => return Err(Error::new(format!("cannot read {}: {e}", stored.display()))),
    }
    let done = Command::new("git")
        .args(["config", "--global", "core.excludesFile"])
        .arg(&stored)
        .status()?;
    if !done.success() {
        return Err(Error::new("git config --global core.excludesFile failed"));
    }
    Ok(Some(stored))
}

// Git reads $XDG_CONFIG_HOME/git/ignore, else ~/.config/git/ignore, when
// core.excludesfile is unset, so a3t writes there instead of changing git config.
pub fn excludes_file() -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| Error::new("HOME is not set"))?;
    let out = Command::new("git")
        .args(["config", "--global", "--get", "core.excludesfile"])
        .output()?;
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !raw.is_empty() {
        return Ok(match raw.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(raw),
        });
    }
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    Ok(config.join("git").join("ignore"))
}

// Git reads exclude lines as globs, so special characters are escaped to
// match only the literal path.
pub(crate) fn escape_glob(path: &str) -> String {
    path.chars()
        .flat_map(|c| {
            let escape = matches!(c, '*' | '?' | '[' | ']' | '\\' | '!' | '#');
            escape.then_some('\\').into_iter().chain(std::iter::once(c))
        })
        .collect()
}

fn repo_exclude_file(repo: &Path) -> Result<PathBuf> {
    let path = git::run(repo, &["rev-parse", "--git-path", "info/exclude"])?;
    let path = PathBuf::from(path.trim());
    Ok(if path.is_absolute() {
        path
    } else {
        repo.join(path)
    })
}

// Exclude lines are anchored at the top of the git checkout, so a project in
// a subfolder needs its path in front.
fn repo_exclude_prefix(repo: &Path) -> Result<String> {
    let top = git::run(repo, &["rev-parse", "--show-toplevel"])?;
    let prefix = repo
        .canonicalize()?
        .strip_prefix(Path::new(top.trim()).canonicalize()?)
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    Ok(if prefix.is_empty() {
        String::new()
    } else {
        format!("/{}", escape_glob(&prefix))
    })
}

fn repo_exclude_line(repo: &Path, rel: &str) -> Result<String> {
    Ok(format!(
        "{}/{}",
        repo_exclude_prefix(repo)?,
        escape_glob(rel)
    ))
}

// Preserves raw bytes in info/exclude: git allows any bytes in a pattern.
pub(crate) fn add_repo_exclude(repo: &Path, rel: &str) -> Result<()> {
    let exclude = repo_exclude_file(repo)?;
    if std::fs::symlink_metadata(&exclude).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(Error::new(format!(
            "{} is a symlink: ag will not write through it",
            exclude.display()
        )));
    }
    let line = repo_exclude_line(repo, rel)?;
    let old = match std::fs::read(&exclude) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(Error::io(&exclude, e)),
    };
    if old
        .split(|b| *b == b'\n')
        .any(|l| l.strip_suffix(b"\r").unwrap_or(l) == line.as_bytes())
    {
        return Ok(());
    }
    let mut add = Vec::new();
    if !old.is_empty() && !old.ends_with(b"\n") {
        add.push(b'\n');
    }
    add.extend_from_slice(line.as_bytes());
    add.push(b'\n');
    if let Some(parent) = exclude.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&exclude)?
        .write_all(&add)?;
    Ok(())
}

pub(crate) fn remove_repo_exclude(repo: &Path, rel: &str) -> Result<()> {
    let exclude = repo_exclude_file(repo)?;
    if std::fs::symlink_metadata(&exclude).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(Error::new(format!(
            "{} is a symlink: ag will not write through it",
            exclude.display()
        )));
    }
    let line = repo_exclude_line(repo, rel)?;
    let old = match std::fs::read(&exclude) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(Error::io(&exclude, e)),
    };
    let mut changed = false;
    let mut out = Vec::with_capacity(old.len());
    for chunk in old.split_inclusive(|b| *b == b'\n') {
        let stripped = chunk
            .strip_suffix(b"\n")
            .unwrap_or(chunk)
            .strip_suffix(b"\r")
            .unwrap_or(chunk.strip_suffix(b"\n").unwrap_or(chunk));
        if stripped == line.as_bytes() {
            changed = true;
        } else {
            out.extend_from_slice(chunk);
        }
    }
    if changed {
        crate::fs_util::write_atomic(&exclude, &out, None, true)?;
    }
    Ok(())
}
