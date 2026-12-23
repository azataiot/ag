// The files in a server's data folder beside those its history holds: which
// of them belong in it, and which the server keeps out by a rule of its own.

use super::{Entry, Kind, text_id};
use crate::{Error, Result};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

#[derive(Debug, PartialEq, Eq)]
enum Place {
    Managed,
    // Kept out, by this rule.
    LeftOut(&'static str),
    // No rule says what it is, so a person has to.
    Unknown,
}

#[derive(Debug, Default)]
pub(super) struct Scan {
    // Files of the tree that the folder holds in another version, or not.
    pub differ: Vec<String>,
    // Files that belong in the history and are not in the tree.
    pub added: Vec<(String, Entry)>,
    // The other files, by the rule that keeps them out.
    pub left_out: BTreeMap<&'static str, Vec<String>>,
    pub unknown: Vec<String>,
}

// Compares every file under `root` with a complete tree of the history.
pub(super) fn scan(root: &Path, tree: &BTreeMap<String, Entry>) -> Result<Scan> {
    let mut scan = Scan::default();
    let mut seen = HashSet::new();
    walk(root, "", &mut |path, entry| match tree.get(path) {
        Some(held) => {
            if entry()?.as_ref() != Some(held) {
                scan.differ
                    .push(format!("{path} is not as in the last commit"));
            }
            seen.insert(path.to_string());
            Ok(())
        }
        None => {
            match place(path) {
                Place::LeftOut(rule) => {
                    let paths = scan.left_out.entry(rule).or_default();
                    paths.push(path.to_string());
                }
                Place::Managed => match entry()? {
                    Some(entry) => scan.added.push((path.to_string(), entry)),
                    None => scan.unknown.push(path.to_string()),
                },
                Place::Unknown => scan.unknown.push(path.to_string()),
            }
            Ok(())
        }
    })?;
    for path in tree.keys().filter(|p| !seen.contains(*p)) {
        scan.differ.push(format!(
            "{path} is in the last commit, and not in the folder"
        ));
    }
    Ok(scan)
}

pub(super) fn read(root: &Path, path: &str) -> Result<Vec<u8>> {
    let file = root.join(path);
    let meta = std::fs::symlink_metadata(&file).map_err(|e| Error::io(&file, e))?;
    if meta.file_type().is_symlink() {
        use std::os::unix::ffi::OsStringExt;
        let to = std::fs::read_link(&file).map_err(|e| Error::io(&file, e))?;
        return Ok(to.into_os_string().into_vec());
    }
    std::fs::read(&file).map_err(|e| Error::io(&file, e))
}

// Calls `each` with every path under the root that is no folder, and with a
// way to read what it is: None for a git folder, and for what is neither a
// file nor a link.
fn walk(
    root: &Path,
    folder: &str,
    each: &mut impl FnMut(&str, &dyn Fn() -> Result<Option<Entry>>) -> Result<()>,
) -> Result<()> {
    let dir = root.join(folder);
    let mut entries = std::fs::read_dir(&dir)
        .and_then(|entries| entries.collect::<std::io::Result<Vec<_>>>())
        .map_err(|e| Error::io(&dir, e))?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().into_string().map_err(|name| {
            Error::invalid(format!(
                "{} has a name that is not UTF-8",
                dir.join(name).display()
            ))
        })?;
        let path = match folder {
            "" => name.clone(),
            _ => format!("{folder}/{name}"),
        };
        let meta =
            std::fs::symlink_metadata(entry.path()).map_err(|e| Error::io(&entry.path(), e))?;
        let kind = meta.file_type();
        if kind.is_dir() && name != ".git" {
            walk(root, &path, each)?;
            continue;
        }
        let kind = match () {
            () if kind.is_symlink() => Some(Kind::Link),
            () if kind.is_file() => {
                use std::os::unix::fs::PermissionsExt;
                Some(Kind::File {
                    executable: meta.permissions().mode() & 0o100 != 0,
                })
            }
            () => None,
        };
        each(&path, &|| {
            let Some(kind) = kind else { return Ok(None) };
            let text = text_id(&read(root, &path)?);
            Ok(Some(Entry { kind, text }))
        })?;
    }
    Ok(())
}

// A folder or a file that a replacement writes beside its target: `.x.new`,
// `.x.old`, `.x.new-<tag>`, `.x.old-<tag>`, and what `write_atomic` stages.
fn is_staging(name: &str) -> bool {
    let beside = |mark: &str| {
        name.strip_prefix('.')
            .and_then(|rest| rest.rsplit_once(mark))
            .is_some_and(|(of, tag)| !of.is_empty() && (tag.is_empty() || tag.starts_with('-')))
    };
    name.starts_with(".a3t-pending-") || beside(".new") || beside(".old")
}

// The same rules as the server's own .gitignore, which `Server::init`
// writes, and what no history should hold. Any other ignore rule hid a file
// from git by mistake.
fn place(path: &str) -> Place {
    let parts: Vec<&str> = path.split('/').collect();
    let name = parts[parts.len() - 1];
    if parts.contains(&".git") {
        return Place::LeftOut("a git folder");
    }
    if parts.iter().any(|p| is_staging(p)) {
        return Place::LeftOut("staging of a write");
    }
    let database = [".sqlite", ".sqlite-wal", ".sqlite-shm", ".sqlite-journal"];
    if database.iter().any(|end| name.ends_with(end)) {
        return Place::LeftOut("a database or its side files");
    }
    if name.starts_with('.') && name.ends_with(".lock") {
        return Place::LeftOut("a lock");
    }
    if name == ".DS_Store" {
        return Place::LeftOut("a file of the macOS Finder");
    }
    let of_a_tool = |inside: &[&str]| {
        inside
            .iter()
            .any(|p| [".venv", "__pycache__", "node_modules"].contains(p))
    };
    let markdown = name.ends_with(".md");
    match parts[..] {
        ["config.toml"] => Place::LeftOut("the server's config"),
        ["projects", _, "local", _, ..] => Place::LeftOut("a project's local folder"),
        ["projects", _, "docs", ref inside @ ..] | ["user", "docs", ref inside @ ..]
            if of_a_tool(inside) =>
        {
            Place::LeftOut("a tool's folder in a doc")
        }
        ["projects", _, "memory", _, ..] | ["memory", _, ..] if !markdown => {
            Place::LeftOut("a memory file that is not Markdown")
        }
        ["vault", "global" | "projects", _, ..] => {
            match name.ends_with(".age") || name.ends_with(".deleted") || name == "pin" {
                true => Place::Managed,
                false => Place::Unknown,
            }
        }
        ["projects" | "user" | "skills" | "memory" | "notes", _, ..] => Place::Managed,
        _ => Place::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_path_has_its_place() {
        for managed in [
            "projects/demo/docs/plan/build.log",
            "projects/demo/docs/plan/comments/a.json",
            "projects/demo/AGENTS.md",
            "projects/demo/pages/site/node_modules/x.js",
            "projects/demo/memory/claude/a.md",
            "projects/demo/docs/local/index.md",
            "user/AGENTS.md",
            "skills/review/.builtin",
            "skills/review/uv.lock",
            "memory/claude/a.md",
            "notes/1/todo/index.md",
            "vault/global/api.age",
            "vault/projects/demo/dev/api/3.deleted",
            "vault/projects/demo/dev/api/pin",
        ] {
            assert_eq!(place(managed), Place::Managed, "{managed}");
        }
        for left_out in [
            "server.sqlite",
            "server.sqlite-wal",
            "index.sqlite",
            "config.toml",
            ".a3t-pending-server.sqlite",
            "projects/demo/local/notes.txt",
            "projects/demo/docs/plan/.venv/bin/x",
            "projects/demo/docs/plan/node_modules/x.js",
            "user/docs/plan/__pycache__/x.pyc",
            "projects/demo/memory/claude/state.json",
            "memory/claude/state.sqlite",
            "memory/.memory-rename.lock",
            "skills/.review.old/SKILL.md",
            "skills/.review.new/SKILL.md",
            "projects/demo/pages/.site.new-12-3-0/index.html",
            "projects/demo/docs/plan/.git",
        ] {
            let place = place(left_out);
            assert!(matches!(place, Place::LeftOut(_)), "{left_out}: {place:?}");
        }
        for unknown in [
            "notes.txt",
            "backup/server.txt",
            "vault/global/api.json",
            "vault/other.txt",
            "projects",
        ] {
            assert_eq!(place(unknown), Place::Unknown, "{unknown}");
        }
    }
}
