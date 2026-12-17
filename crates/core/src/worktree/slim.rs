// Slimming a kept worktree: delete its ignored build and dependency folders
// (target, node_modules and the like) and keep its code, its changes and
// its git state. A pinned worktree is left alone, and so is a folder that
// `.worktreeinclude` copies in. Only paths that git ignores are touched,
// and links are never followed.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::Error;
use super::git::{git, ignored_directories, run};

// The folders slim deletes when nothing else is configured. `dist` and
// `build` are left out on purpose: some projects keep hand-made files there.
pub const DEFAULT_DIRS: &[&str] = &[
    "target",
    "node_modules",
    ".turbo",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".parcel-cache",
    ".pnpm-store",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".gradle",
];

// Marker files in the worktree's own git folder, so that they go away with
// the worktree and never show in its checkout.
const PINNED: &str = "ag-pinned";
const SLIMMED: &str = "ag-slimmed";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    // Relative to the worktree.
    pub path: PathBuf,
    pub bytes: u64,
}

// Which folders to take: a pattern with a `/` is a path from the worktree
// root, any other pattern is a folder name matched at any depth.
pub struct Rules<'a> {
    pub dirs: &'a [String],
    pub exclude: &'a [String],
    // Relative paths that must stay, such as the files that the include
    // file copies in. A folder that holds one of them is kept whole.
    pub keep: &'a [PathBuf],
}

pub fn candidates(worktree: &Path, rules: &Rules) -> Result<Vec<Entry>, Error> {
    let mut entries = Vec::new();
    for path in ignored_directories(worktree)? {
        if !rules.dirs.iter().any(|pattern| matches(&path, pattern))
            || rules.exclude.iter().any(|pattern| matches(&path, pattern))
            || path == Path::new(crate::init::LINK_NAME)
            || path == Path::new(crate::init::LEGACY_LINK_NAME)
            || rules
                .keep
                .iter()
                .any(|keep| keep.starts_with(&path) || path.starts_with(keep))
        {
            continue;
        }
        let full = worktree.join(&path);
        let Ok(metadata) = full.symlink_metadata() else {
            continue;
        };
        if !metadata.is_dir() {
            continue;
        }
        entries.push(Entry {
            bytes: disk_usage(&full),
            path,
        });
    }
    Ok(entries)
}

// Deletes the entries and marks the worktree as slimmed. An entry that has
// turned into a link since it was found is skipped, never followed.
pub fn delete(worktree: &Path, entries: &[Entry]) -> Result<(), Error> {
    for entry in entries {
        let full = worktree.join(&entry.path);
        match full.symlink_metadata() {
            Ok(metadata) if metadata.is_dir() => std::fs::remove_dir_all(&full)?,
            _ => continue,
        }
    }
    if !entries.is_empty() {
        std::fs::write(git_dir(worktree)?.join(SLIMMED), b"")?;
    }
    Ok(())
}

fn matches(path: &Path, pattern: &str) -> bool {
    let pattern = pattern.trim_matches('/');
    if pattern.is_empty() {
        return false;
    }
    if pattern.contains('/') {
        path == Path::new(pattern)
    } else {
        path.file_name().is_some_and(|name| name == pattern)
    }
}

// The space a folder takes on disk, links counted as themselves.
pub fn disk_usage(path: &Path) -> u64 {
    let Ok(metadata) = path.symlink_metadata() else {
        return 0;
    };
    let own = size_on_disk(&metadata);
    if !metadata.is_dir() {
        return own;
    }
    let Ok(children) = std::fs::read_dir(path) else {
        return own;
    };
    own + children
        .filter_map(Result::ok)
        .map(|child| disk_usage(&child.path()))
        .sum::<u64>()
}

#[cfg(unix)]
fn size_on_disk(metadata: &std::fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::blocks(metadata) * 512
}

#[cfg(not(unix))]
fn size_on_disk(metadata: &std::fs::Metadata) -> u64 {
    metadata.len()
}

pub fn git_dir(worktree: &Path) -> Result<PathBuf, Error> {
    let stdout = run(git(worktree).args(["rev-parse", "--absolute-git-dir"]))?;
    Ok(PathBuf::from(String::from_utf8_lossy(&stdout).trim()))
}

// The git folder that a repository's worktrees share, the same for each.
pub fn common_dir(worktree: &Path) -> Result<PathBuf, Error> {
    let stdout =
        run(git(worktree).args(["rev-parse", "--path-format=absolute", "--git-common-dir"]))?;
    Ok(PathBuf::from(String::from_utf8_lossy(&stdout).trim()))
}

pub fn pinned(worktree: &Path) -> bool {
    git_dir(worktree).is_ok_and(|dir| dir.join(PINNED).is_file())
}

pub fn set_pinned(worktree: &Path, pinned: bool) -> Result<(), Error> {
    let marker = git_dir(worktree)?.join(PINNED);
    if pinned {
        std::fs::write(marker, b"")?;
    } else if let Err(error) = std::fs::remove_file(marker)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(error.into());
    }
    Ok(())
}

pub fn slimmed(worktree: &Path) -> bool {
    git_dir(worktree).is_ok_and(|dir| dir.join(SLIMMED).is_file())
}

pub fn clear_slimmed(worktree: &Path) -> Result<(), Error> {
    match std::fs::remove_file(git_dir(worktree)?.join(SLIMMED)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

// When git last saw work in the worktree: a commit, a checkout, a staged
// change or a status that refreshed the index. Edits git has not seen yet
// do not count.
pub fn last_active(worktree: &Path) -> Result<SystemTime, Error> {
    let dir = git_dir(worktree)?;
    ["index", "HEAD", "logs/HEAD"]
        .iter()
        .filter_map(|name| dir.join(name).metadata().ok()?.modified().ok())
        .max()
        .ok_or_else(|| Error::Git(format!("no git activity found in {}", dir.display())))
}

// The files a project's lockfiles say how to restore, and the command that
// restores each, run from the worktree root.
pub fn warm_commands(worktree: &Path) -> Vec<Vec<&'static str>> {
    const BY_LOCKFILE: &[(&str, &[&str])] = &[
        ("pnpm-lock.yaml", &["pnpm", "install", "--frozen-lockfile"]),
        ("bun.lock", &["bun", "install", "--frozen-lockfile"]),
        ("bun.lockb", &["bun", "install", "--frozen-lockfile"]),
        ("yarn.lock", &["yarn", "install"]),
        ("package-lock.json", &["npm", "ci"]),
        ("Cargo.lock", &["cargo", "fetch"]),
        ("uv.lock", &["uv", "sync", "--frozen"]),
    ];
    let mut seen = BTreeSet::new();
    BY_LOCKFILE
        .iter()
        .filter(|(file, _)| worktree.join(file).is_file())
        // One JavaScript installer is enough when a project has two lockfiles.
        .filter(|(_, command)| {
            let javascript = matches!(command[0], "pnpm" | "bun" | "yarn" | "npm");
            seen.insert(if javascript { "javascript" } else { command[0] })
        })
        .map(|(_, command)| command.to_vec())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_matches_at_any_depth_and_a_path_only_at_the_root() {
        assert!(matches(Path::new("target"), "target"));
        assert!(matches(Path::new("web/node_modules"), "node_modules"));
        assert!(!matches(Path::new("web/node_modules"), "modules"));
        assert!(matches(Path::new("web/dist"), "web/dist"));
        assert!(matches(Path::new("web/dist"), "/web/dist/"));
        assert!(!matches(Path::new("app/web/dist"), "web/dist"));
        assert!(!matches(Path::new("target"), ""));
    }

    #[test]
    fn warm_runs_one_javascript_installer_and_each_other_tool() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["pnpm-lock.yaml", "package-lock.json", "Cargo.lock"] {
            std::fs::write(dir.path().join(file), "").unwrap();
        }
        assert_eq!(
            warm_commands(dir.path()),
            [
                vec!["pnpm", "install", "--frozen-lockfile"],
                vec!["cargo", "fetch"]
            ]
        );
    }

    #[test]
    fn a_folder_with_no_lockfile_has_nothing_to_warm() {
        let dir = tempfile::tempdir().unwrap();
        assert!(warm_commands(dir.path()).is_empty());
    }
}
