// The memory that agents keep as markdown: `memory/` for the user and
// `projects/<name>/memory/` for a project, as a store lays them out. The ag
// server reads and writes these memory files for an agent that has no store, so
// an agent on one machine reads what an agent on another wrote.

use crate::docs::{Base, Scope, check_part, revision};
use crate::{Error, Home, Result};
use std::path::{Path, PathBuf};

// A memory file is read whole, so one large file cannot fill an answer.
const MAX_FILE: u64 = 256 * 1024;
const MAX_CODEX_FILE: u64 = 2 * 1024 * 1024;
// A control byte can take six JSON bytes, plus the envelope around the file.
pub const CODEX_FILE_BODY_LIMIT: u64 = 6 * MAX_CODEX_FILE + 1024;
pub(crate) const MAX_FILES: usize = 500;
const MAX_DEPTH: usize = 6;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MemoryFile {
    // The memory file's path inside the memory folder, with `/` between parts.
    pub path: String,
    pub revision: String,
    pub text: String,
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct MemoryFiles {
    // Named `notes` on the wire, so older clients and servers still read it.
    #[serde(rename = "notes")]
    pub files: Vec<MemoryFile>,
    // Memory files left out, with why: too large, unreadable, or past the limit.
    #[serde(default)]
    pub skipped: Vec<String>,
}

#[derive(Debug)]
pub struct Written {
    // The memory file on disk, for the history.
    pub file: PathBuf,
    pub created: bool,
    pub changed: bool,
    pub revision: String,
}

pub fn large_codex_file(path: &str) -> bool {
    matches!(
        path.strip_prefix("codex/").and_then(|p| p.split_once('/')),
        Some((machine, "MEMORY.md" | "raw_memories.md")) if check_part(machine).is_ok()
    )
}

pub(crate) fn file_limit(scope: Scope, path: &str) -> u64 {
    if matches!(scope, Scope::User) && large_codex_file(path) {
        MAX_CODEX_FILE
    } else {
        MAX_FILE
    }
}

fn memory_dir(home: &Home, scope: Scope) -> Result<PathBuf> {
    match scope {
        Scope::Project(project) => {
            check_part(project)?;
            let dir = home.project(project);
            if !crate::docs::real_dir(&dir)? {
                return Err(Error::not_found(format!("no project {project}")));
            }
            Ok(dir.join("memory"))
        }
        Scope::User => Ok(home.root.join("memory")),
    }
}

// A memory file's path: markdown, in folders whose names a doc could have.
pub(crate) fn file_path(path: &str) -> Result<Vec<&str>> {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() > MAX_DEPTH {
        return Err(Error::invalid(format!(
            "{path:?} is too deep: at most {MAX_DEPTH} parts"
        )));
    }
    for part in &parts {
        check_part(part).map_err(|_| {
            Error::invalid(format!(
                "{path:?} is not a memory file path: use parts of letters, digits, . _ and -, joined by /"
            ))
        })?;
    }
    if !path.ends_with(".md") {
        return Err(Error::invalid(format!(
            "{path:?} is not markdown: end it with .md"
        )));
    }
    Ok(parts)
}

// The name of a copy that ag up to 0.25 made when two machines changed one
// memory file: `plan.conflict-<who>-20261221T120000000Z.md`.
pub(crate) fn is_conflict_copy(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    name.strip_suffix("Z.md")
        .and_then(|name| name.rsplit_once(".conflict-"))
        .and_then(|(_, tail)| tail.rsplit_once('-'))
        .and_then(|(_, stamp)| stamp.split_once('T'))
        .is_some_and(|(day, time)| day.len() == 8 && digits(day) && digits(time))
}

pub fn list(home: &Home, scope: Scope) -> Result<MemoryFiles> {
    let root = memory_dir(home, scope)?;
    let mut found = MemoryFiles::default();
    if !crate::docs::real_dir(&root)? {
        return Ok(found);
    }
    walk(scope, &root, &root, 0, &mut found)?;
    found.files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(found)
}

fn walk(scope: Scope, root: &Path, dir: &Path, depth: usize, out: &mut MemoryFiles) -> Result<()> {
    let shown = |path: &Path| {
        path.strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/")
    };
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| Error::io(dir, e))?
        .collect::<std::io::Result<_>>()
        .map_err(|e| Error::io(dir, e))?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let kind = entry.file_type().map_err(|e| Error::io(&path, e))?;
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            if depth + 1 < MAX_DEPTH {
                walk(scope, root, &path, depth + 1, out)?;
            }
            continue;
        }
        if !kind.is_file() || !name.ends_with(".md") {
            continue;
        }
        let relative = shown(&path);
        if out.files.len() >= MAX_FILES {
            out.skipped
                .push(format!("{}: past {MAX_FILES} memory files", relative));
            continue;
        }
        let limit = file_limit(scope, &relative);
        match entry.metadata() {
            Ok(m) if m.len() > limit => {
                out.skipped
                    .push(format!("{}: larger than {} KiB", relative, limit / 1024));
                continue;
            }
            Err(_) => {
                out.skipped.push(format!("{}: unreadable", relative));
                continue;
            }
            _ => {}
        }
        match std::fs::read_to_string(&path) {
            Ok(text) => out.files.push(MemoryFile {
                path: relative,
                revision: revision(&text),
                text,
            }),
            Err(_) => out.skipped.push(format!("{}: unreadable", relative)),
        }
    }
    Ok(())
}

pub fn read(home: &Home, scope: Scope, path: &str) -> Result<MemoryFile> {
    let parts = file_path(path)?;
    let file = resolve(&memory_dir(home, scope)?, &parts)?;
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::not_found(format!("no memory file {path}")));
        }
        Err(e) => return Err(Error::io(&file, e)),
    };
    Ok(MemoryFile {
        path: path.to_string(),
        revision: revision(&text),
        text,
    })
}

// A memory file on disk, refusing a symlink anywhere on the way, so a write
// never lands outside the memory folder.
fn resolve(root: &Path, parts: &[&str]) -> Result<PathBuf> {
    let mut at = root.to_path_buf();
    if crate::docs::is_link(&at) {
        return Err(Error::permission(format!(
            "{} is a symlink, which the server does not write through",
            at.display()
        )));
    }
    for part in parts {
        at.push(part);
        if crate::docs::is_link(&at) {
            return Err(Error::permission(format!(
                "{} is a symlink, which the server does not write through",
                at.display()
            )));
        }
    }
    Ok(at)
}

pub fn put(home: &Home, scope: Scope, path: &str, text: &str, base: Base) -> Result<Written> {
    let parts = file_path(path)?;
    let limit = file_limit(scope, path);
    if text.len() as u64 > limit {
        return Err(Error::invalid(format!(
            "a memory file holds at most {} KiB",
            limit / 1024
        )));
    }
    let file = resolve(&memory_dir(home, scope)?, &parts)?;
    let current = match std::fs::read_to_string(&file) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(Error::io(&file, e)),
    };
    if current.is_none() && is_conflict_copy(path) {
        return Err(Error::invalid(format!(
            "{path} is a conflict copy of an older ag, which the server no longer takes: update ag on this machine"
        )));
    }
    let new_revision = revision(text);
    match (&current, base) {
        (None, Base::Revision(_)) => {
            return Err(Error::conflict(format!(
                "{path} is not there any more: read it again"
            )));
        }
        (Some(_), Base::New) => {
            return Err(Error::conflict(format!("{path} is there already")));
        }
        (Some(current), Base::Revision(want)) if revision(current) != want => {
            return Err(Error::conflict(format!(
                "{path} changed since you read it: read it again"
            )));
        }
        (Some(current), _) if current == text => {
            return Ok(Written {
                file,
                created: false,
                changed: false,
                revision: new_revision,
            });
        }
        _ => {}
    }
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
    }
    crate::fs_util::write_atomic(&file, text.as_bytes(), None, true)?;
    Ok(Written {
        file,
        created: current.is_none(),
        changed: true,
        revision: new_revision,
    })
}

// Deletes a memory file at the revision its deleter read, when the last commit
// of the server's git history holds that text.
pub fn remove(home: &Home, scope: Scope, path: &str, base: Base) -> Result<PathBuf> {
    let parts = file_path(path)?;
    let Base::Revision(want) = base else {
        return Err(Error::invalid(format!(
            "deleting {path} needs the revision you read as its base"
        )));
    };
    let current = read(home, scope, path)?;
    if current.revision != want {
        return Err(Error::conflict(format!(
            "{path} changed since you read it: read it again"
        )));
    }
    let recorded = crate::git::blob(&home.root, "HEAD", &relative(home, scope, path)?)?;
    if recorded.as_deref() != Some(current.text.as_bytes()) {
        return Err(Error::conflict(format!(
            "{path} was not deleted: the server's git history does not hold its text"
        )));
    }
    let file = resolve(&memory_dir(home, scope)?, &parts)?;
    std::fs::remove_file(&file).map_err(|e| Error::io(&file, e))?;
    Ok(file)
}

// A memory file's path from the store's root, as git names it.
fn relative(home: &Home, scope: Scope, path: &str) -> Result<String> {
    let parts = file_path(path)?;
    let file = memory_dir(home, scope)?.join(parts.join("/"));
    Ok(file
        .strip_prefix(&home.root)
        .map_err(|e| Error::new(e.to_string()))?
        .to_string_lossy()
        .replace('\\', "/"))
}

// Who changed a memory file and when, the newest first, from the git history that
// an ag server keeps of its writes.
pub fn history(
    home: &Home,
    scope: Scope,
    path: &str,
    limit: usize,
) -> Result<Vec<crate::hub::Change>> {
    let file = relative(home, scope, path)?;
    if !crate::git::head_exists(&home.root)? {
        return Ok(Vec::new());
    }
    let count = format!("-{}", limit.clamp(1, 500));
    let out = crate::git::run_offline(
        &home.root,
        &[
            "log",
            &count,
            "--format=%H%x1f%ct%x1f%an%x1f%s",
            "--",
            &file,
        ],
    )?;
    Ok(out
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('\u{1f}');
            Some(crate::hub::Change {
                commit: parts.next()?.to_string(),
                at: parts.next()?.parse().ok()?,
                author: parts.next()?.to_string(),
                subject: parts.next().unwrap_or_default().to_string(),
            })
        })
        .collect())
}

// A memory file as it was at a commit of its history.
pub fn read_at(home: &Home, scope: Scope, path: &str, commit: &str) -> Result<MemoryFile> {
    let ok = (7..=64).contains(&commit.len()) && commit.bytes().all(|b| b.is_ascii_hexdigit());
    if !ok {
        return Err(Error::invalid(format!("{commit:?} is not a commit")));
    }
    let file = relative(home, scope, path)?;
    let bytes = crate::git::blob(&home.root, commit, &file)
        .map_err(|_| Error::not_found(format!("no commit {commit} in the history")))?
        .ok_or_else(|| {
            Error::not_found(format!("the memory file {path} was not there at {commit}"))
        })?;
    let text = String::from_utf8(bytes)
        .map_err(|_| Error::invalid(format!("{path} at {commit} is not text")))?;
    Ok(MemoryFile {
        path: path.to_string(),
        revision: revision(&text),
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> (tempfile::TempDir, Home) {
        let tmp = tempfile::tempdir().unwrap();
        let home = Home {
            root: tmp.path().to_path_buf(),
        };
        std::fs::create_dir_all(home.project("demo")).unwrap();
        (tmp, home)
    }

    #[test]
    fn a_memory_file_is_written_once_per_revision_and_listed() {
        let (_tmp, home) = home();
        let scope = Scope::Project("demo");
        let first = put(&home, scope, "claude/plan.md", "Ship Friday.\n", Base::New).unwrap();
        assert!(first.created && first.changed);
        assert!(put(&home, scope, "claude/plan.md", "x\n", Base::New).is_err());
        let stale = put(&home, scope, "claude/plan.md", "x\n", Base::Revision("abc"));
        assert_eq!(stale.unwrap_err().kind(), crate::ErrorKind::Conflict);
        let second = put(
            &home,
            scope,
            "claude/plan.md",
            "Ship the 18th.\n",
            Base::Revision(&first.revision),
        )
        .unwrap();
        assert!(!second.created && second.changed);
        std::fs::write(home.project("demo").join("memory/claude/state.db"), "x").unwrap();
        let listed = list(&home, scope).unwrap();
        assert_eq!(listed.files.len(), 1);
        assert_eq!(listed.files[0].path, "claude/plan.md");
        assert_eq!(listed.files[0].text, "Ship the 18th.\n");
        assert_eq!(
            read(&home, scope, "claude/plan.md").unwrap().revision,
            second.revision
        );
    }

    #[test]
    fn only_two_user_files_per_codex_machine_can_exceed_256_kib() {
        let (_tmp, home) = home();
        let large = "a".repeat(2 * 1024 * 1024);
        let too_large = format!("{large}x");
        for path in ["codex/one/MEMORY.md", "codex/two/raw_memories.md"] {
            assert!(put(&home, Scope::User, path, &too_large, Base::New).is_err());
            put(&home, Scope::User, path, &large, Base::New).unwrap();
            assert!(put(&home, Scope::Project("demo"), path, &large, Base::New).is_err());
        }
        let normal = &large[..256 * 1024];
        for path in [
            "codex/one/memory_summary.md",
            "codex/three/memory.md",
            "codex/one/notes/MEMORY.md",
            "codex/MEMORY.md",
            "grok/one/raw_memories.md",
        ] {
            let over = &large[..normal.len() + 1];
            assert!(
                put(&home, Scope::User, path, over, Base::New).is_err(),
                "{path}"
            );
        }
        put(&home, Scope::User, "plan.md", normal, Base::New).unwrap();
        std::fs::write(
            home.root.join("memory/codex/one/raw_memories.md"),
            too_large,
        )
        .unwrap();
        let listed = list(&home, Scope::User).unwrap();
        assert_eq!(listed.files.len(), 3);
        assert_eq!(
            listed.skipped,
            ["codex/one/raw_memories.md: larger than 2048 KiB"]
        );
    }

    #[test]
    fn a_memory_file_stays_markdown_inside_its_memory_folder() {
        let (_tmp, home) = home();
        for bad in [
            "../x.md",
            "a/../../x.md",
            ".hidden.md",
            "plan.txt",
            "/abs.md",
            "a//b.md",
        ] {
            assert!(
                put(&home, Scope::User, bad, "x", Base::Any).is_err(),
                "{bad}"
            );
        }
        assert!(put(&home, Scope::Project("nope"), "a.md", "x", Base::Any).is_err());
        #[cfg(unix)]
        {
            let outside = home.root.join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::create_dir_all(home.root.join("memory")).unwrap();
            std::os::unix::fs::symlink(&outside, home.root.join("memory/linked")).unwrap();
            let refused = put(&home, Scope::User, "linked/x.md", "x", Base::Any);
            assert_eq!(refused.unwrap_err().kind(), crate::ErrorKind::Permission);
            assert!(!outside.join("x.md").exists());
            assert!(list(&home, Scope::User).unwrap().files.is_empty());
        }
    }

    #[test]
    fn a_new_conflict_copy_is_refused_and_an_old_one_is_kept() {
        let (_tmp, home) = home();
        let scope = Scope::Project("demo");
        let copy = "claude/plan.conflict-dev-20261221T120000000Z.md";
        let refused = put(&home, scope, copy, "One.\n", Base::New).unwrap_err();
        assert_eq!(refused.kind(), crate::ErrorKind::Invalid);
        assert_eq!(
            put(&home, scope, copy, "One.\n", Base::Any)
                .unwrap_err()
                .kind(),
            crate::ErrorKind::Invalid
        );

        let file = home.project("demo").join("memory").join(copy);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "One.\n").unwrap();
        let held = read(&home, scope, copy).unwrap();
        assert_eq!(list(&home, scope).unwrap().files.len(), 1);
        put(&home, scope, copy, "Two.\n", Base::Revision(&held.revision)).unwrap();

        for plain in [
            "plan.conflict-notes.md",
            "plan.conflict-dev-2026.md",
            "conflict-dev-20261221T120000000Z.md",
        ] {
            put(&home, scope, plain, "One.\n", Base::New).unwrap();
        }
    }

    #[test]
    fn a_memory_file_is_removed_only_against_its_revision() {
        let (_tmp, home) = home();
        let scope = Scope::Project("demo");
        let written = put(&home, scope, "plan.md", "One.\n", Base::New).unwrap();
        record(&home, &written.file);
        let kind = |base| remove(&home, scope, "plan.md", base).unwrap_err().kind();
        assert_eq!(kind(Base::Any), crate::ErrorKind::Invalid);
        assert_eq!(kind(Base::New), crate::ErrorKind::Invalid);
        assert_eq!(kind(Base::Revision("x")), crate::ErrorKind::Conflict);
        assert!(remove(&home, scope, "../x.md", Base::Revision("x")).is_err());
        let held = Base::Revision(&written.revision);
        assert_eq!(remove(&home, scope, "plan.md", held).unwrap(), written.file);
        assert!(!written.file.exists());
        assert_eq!(kind(held), crate::ErrorKind::NotFound);
    }

    // Commits one file, also where this machine's own git ignores it.
    fn record(home: &Home, file: &Path) {
        let file = file.to_string_lossy();
        crate::git::run(&home.root, &["init", "--quiet"]).unwrap();
        crate::git::run(&home.root, &["add", "--force", &file]).unwrap();
        crate::server::history::commit(&home.root, &crate::server::history::Author::Server, "x")
            .unwrap()
            .unwrap();
    }

    #[test]
    fn a_text_the_history_does_not_hold_is_not_removed() {
        let (_tmp, home) = home();
        let scope = Scope::Project("demo");
        let refused = |written: &Written, text: &str| {
            let held = Base::Revision(&written.revision);
            let refused = remove(&home, scope, "plan.md", held).unwrap_err();
            assert_eq!(refused.kind(), crate::ErrorKind::Conflict);
            assert_eq!(std::fs::read_to_string(&written.file).unwrap(), text);
        };
        // No history at all, then one that holds an earlier text.
        let first = put(&home, scope, "plan.md", "One.\n", Base::New).unwrap();
        refused(&first, "One.\n");
        record(&home, &first.file);
        let second = put(&home, scope, "plan.md", "Two.\n", Base::Any).unwrap();
        refused(&second, "Two.\n");
        record(&home, &second.file);
        remove(&home, scope, "plan.md", Base::Revision(&second.revision)).unwrap();
        assert!(!second.file.exists());
    }

    #[test]
    fn a_memory_file_has_a_history_and_old_versions_from_git() {
        let (tmp, home) = home();
        let root = home.root.clone();
        let scope = Scope::Project("demo");
        crate::git::run(&root, &["init", "--quiet"]).unwrap();
        // A repo with no commit yet has an empty history.
        assert!(history(&home, scope, "plan.md", 10).unwrap().is_empty());
        crate::server::Server { home: home.clone() }.init().unwrap();
        // A global gitignore can name a memory file. The server's own ignore
        // rules must still keep it in the history.
        let excludes = tmp.path().join(".git/excludes");
        std::fs::write(&excludes, "plan.md\n").unwrap();
        crate::git::run(
            &root,
            &["config", "core.excludesFile", excludes.to_str().unwrap()],
        )
        .unwrap();
        assert!(history(&home, scope, "plan.md", 10).unwrap().is_empty());
        let commit = |subject: &str| {
            crate::server::history::commit(&root, &crate::server::history::Author::Server, subject)
                .unwrap()
                .unwrap()
        };
        put(&home, scope, "plan.md", "One.\n", Base::New).unwrap();
        let first = commit("memory.create plan");
        put(&home, scope, "plan.md", "Two.\n", Base::Any).unwrap();
        commit("memory.write plan");
        let changes = history(&home, scope, "plan.md", 10).unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].subject, "memory.write plan");
        assert_eq!(changes[1].commit, first);
        assert_eq!(changes[0].author, "ag server");
        assert_eq!(
            read_at(&home, scope, "plan.md", &first).unwrap().text,
            "One.\n"
        );
        assert_eq!(
            read_at(&home, scope, "other.md", &first)
                .unwrap_err()
                .kind(),
            crate::ErrorKind::NotFound
        );
        assert_eq!(
            read_at(&home, scope, "plan.md", "nope").unwrap_err().kind(),
            crate::ErrorKind::Invalid
        );
        assert!(history(&home, scope, "../x.md", 10).is_err());
    }
}
