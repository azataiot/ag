// A person's notes: markdown they write for themselves, kept on the ag
// server under `notes/<person id>/<name>/index.md`. Unlike the user scope,
// which every person on a server shares, a person's notes are theirs alone:
// no other person and no admin reads them through ag.
//
// A note's name is its folder's name. Renaming a note leaves a small
// `renamed` file in the old folder that holds the new name, so the old name
// keeps working as an alias. Every write is a commit of the server's
// history, so `history`, `read_at` and `restore` reach old versions, also of
// a removed note.

pub mod diff;
pub mod index;
pub mod refs;

use crate::docs::{Base, is_link, revision};
use crate::{Error, Home, Result};
use std::path::{Path, PathBuf};

/// A note is read whole, so one large note cannot fill an answer.
pub const MAX_NOTE: usize = 256 * 1024;
const MAX_NAME: usize = 60;
const MAX_TAG: usize = 40;
const TEXT: &str = "index.md";
const ALIAS: &str = "renamed";
// Renames leave one hop, but a folder changed by hand could chain them.
const MAX_HOPS: usize = 8;

/// The frontmatter a note may have. Every key is optional.
pub const KEYS: [&str; 5] = ["title", "source", "source_author", "tags", "projects"];

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Meta {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_author: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Note {
    pub name: String,
    pub revision: String,
    pub text: String,
    #[serde(flatten)]
    pub meta: Meta,
}

#[derive(Debug)]
pub struct Written {
    // The note's name: the one asked for, or the note an alias leads to.
    pub name: String,
    pub file: PathBuf,
    pub created: bool,
    pub changed: bool,
    pub revision: String,
}

/// Who changed a note and when, the newest first.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Change {
    pub commit: String,
    pub at: i64,
    pub author: String,
    pub subject: String,
    // The note's name at that commit, which differs before a rename.
    pub name: String,
}

/// Checks a note's name: 1 to 60 lowercase letters of any script, digits
/// and hyphens, not starting or ending with a hyphen.
pub fn check_name(name: &str) -> Result<()> {
    if is_word(name, MAX_NAME) {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "{name:?} is not a note name: use 1 to {MAX_NAME} lowercase letters, digits and hyphens, such as standup-ideas"
        )))
    }
}

/// Whether a word is a valid note name, as `check_name` checks it.
pub fn is_name(name: &str) -> bool {
    is_word(name, MAX_NAME)
}

fn is_word(word: &str, max: usize) -> bool {
    let count = word.chars().count();
    (1..=max).contains(&count)
        && !word.starts_with('-')
        && !word.ends_with('-')
        && word
            .chars()
            .all(|c| c == '-' || c.is_numeric() || (c.is_alphabetic() && c.to_lowercase().eq([c])))
}

/// The frontmatter of a note's text, checked: only the keys in `KEYS`.
pub fn meta(text: &str) -> Result<Meta> {
    let fields = crate::docs::frontmatter(text);
    for key in fields.keys() {
        if matches!(key.as_str(), "status" | "work") {
            return Err(Error::invalid(format!(
                "a note has no {key}: that is for docs. Take `{key}:` out of its frontmatter"
            )));
        }
        if !KEYS.contains(&key.as_str()) {
            return Err(Error::invalid(format!(
                "a note's frontmatter takes {}; `{key}` is not one of them",
                KEYS.join(", ")
            )));
        }
    }
    let field = |key: &str| fields.get(key).cloned().unwrap_or_default();
    let tags = list(&field("tags"));
    for tag in &tags {
        if !is_word(tag, MAX_TAG) {
            return Err(Error::invalid(format!(
                "{tag:?} is not a tag: use 1 to {MAX_TAG} lowercase letters, digits and hyphens"
            )));
        }
    }
    let projects = list(&field("projects"));
    for project in &projects {
        crate::docs::check_part(project)
            .map_err(|_| Error::invalid(format!("{project:?} is not a project name")))?;
    }
    Ok(Meta {
        title: field("title"),
        source: field("source"),
        source_author: field("source_author"),
        tags,
        projects,
    })
}

// A list field as frontmatter keeps it: `a, b`, `[a, b]` or one item a line.
fn list(value: &str) -> Vec<String> {
    let mut items: Vec<String> = value
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|p| p.trim().trim_matches(['"', '\'']).trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    items.dedup();
    items
}

/// Frontmatter that holds a note's fields, or nothing when every field is
/// empty. A value keeps to one line, as frontmatter reads it.
pub fn frontmatter_of(meta: &Meta) -> String {
    let mut lines = Vec::new();
    let mut field = |key: &str, value: &str| {
        let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
        if !value.is_empty() {
            lines.push(format!("{key}: {value}"));
        }
    };
    field("title", &meta.title);
    field("source", &meta.source);
    field("source_author", &meta.source_author);
    field("tags", &meta.tags.join(", "));
    field("projects", &meta.projects.join(", "));
    if lines.is_empty() {
        String::new()
    } else {
        format!("---\n{}\n---\n", lines.join("\n"))
    }
}

/// Checks a note's whole text before it is written: its size, its
/// frontmatter, and that it holds nothing shaped like a credential.
pub fn check_text(text: &str) -> Result<Meta> {
    if text.len() > MAX_NOTE {
        return Err(Error::invalid(format!(
            "a note holds at most {} KiB",
            MAX_NOTE / 1024
        )));
    }
    let lines = crate::screen::lines(text);
    if !lines.is_empty() {
        let shown: Vec<String> = lines.iter().map(|n| n.to_string()).collect();
        return Err(Error::invalid(format!(
            "the note holds credential-shaped text on line {}: notes keep no secrets, so take it out",
            shown.join(", ")
        )));
    }
    meta(text)
}

/// The folder of a person's notes.
pub fn dir(home: &Home, owner: i64) -> PathBuf {
    home.root.join("notes").join(owner.to_string())
}

// The folders on the way to a note, none of which may be a symlink, so a
// write never lands outside the person's notes.
fn refuse_links(home: &Home, owner: i64, name: Option<&str>) -> Result<()> {
    let mut at = home.root.join("notes");
    let mut steps = vec![at.clone()];
    at.push(owner.to_string());
    steps.push(at.clone());
    if let Some(name) = name {
        at.push(name);
        steps.push(at.clone());
        steps.push(at.join(TEXT));
        steps.push(at.join(ALIAS));
    }
    for step in steps {
        if is_link(&step) {
            return Err(Error::permission(format!(
                "{} is a symlink, which the server does not write through",
                step.display()
            )));
        }
    }
    Ok(())
}

fn alias_of(home: &Home, owner: i64, name: &str) -> Option<String> {
    let text = std::fs::read_to_string(dir(home, owner).join(name).join(ALIAS)).ok()?;
    let to = text.trim().to_string();
    is_word(&to, MAX_NAME).then_some(to)
}

fn is_note(home: &Home, owner: i64, name: &str) -> bool {
    dir(home, owner).join(name).join(TEXT).is_file()
}

/// The note a name stands for: itself, or the note an alias leads to.
pub fn resolve(home: &Home, owner: i64, name: &str) -> Result<String> {
    check_name(name)?;
    let mut at = name.to_string();
    for _ in 0..MAX_HOPS {
        if is_note(home, owner, &at) {
            return Ok(at);
        }
        match alias_of(home, owner, &at) {
            Some(next) => at = next,
            None => break,
        }
    }
    Ok(at)
}

fn file(home: &Home, owner: i64, name: &str) -> PathBuf {
    dir(home, owner).join(name).join(TEXT)
}

pub fn read(home: &Home, owner: i64, name: &str) -> Result<Note> {
    let name = resolve(home, owner, name)?;
    refuse_links(home, owner, Some(&name))?;
    let path = file(home, owner, &name);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(missing(home, owner, &name));
        }
        Err(e) => return Err(Error::io(&path, e)),
    };
    Ok(note_of(name, text))
}

fn note_of(name: String, text: String) -> Note {
    Note {
        meta: meta(&text).unwrap_or_default(),
        revision: revision(&text),
        name,
        text,
    }
}

// Why a note is not there: never written, or removed and kept in history.
fn missing(home: &Home, owner: i64, name: &str) -> Error {
    let removed = history(home, owner, name, 1).is_ok_and(|h| !h.is_empty());
    if removed {
        Error::not_found(format!(
            "the note {name} was removed: `ag note history {name}` lists its versions, and `ag note restore {name} --at <commit>` brings one back"
        ))
    } else {
        Error::not_found(format!("no note {name}"))
    }
}

/// Writes a note whole. `Base::New` creates it, and takes an alias's name
/// over; a revision writes over that revision only.
pub fn put(home: &Home, owner: i64, name: &str, text: &str, base: Base) -> Result<Written> {
    check_name(name)?;
    check_text(text)?;
    let target = match base {
        Base::New => {
            if is_note(home, owner, name) {
                return Err(Error::conflict(format!("the note {name} is there already")));
            }
            name.to_string()
        }
        _ => resolve(home, owner, name)?,
    };
    refuse_links(home, owner, Some(&target))?;
    let path = file(home, owner, &target);
    let current = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(Error::io(&path, e)),
    };
    let new_revision = revision(text);
    match (&current, base) {
        (None, Base::Revision(_)) => {
            return Err(Error::conflict(format!(
                "the note {target} is not there any more: read it again"
            )));
        }
        (Some(current), Base::Revision(want)) if revision(current) != want => {
            return Err(Error::conflict(format!(
                "the note {target} changed since you read it: read it again"
            )));
        }
        (Some(current), _) if current == text => {
            return Ok(Written {
                name: target,
                file: path,
                created: false,
                changed: false,
                revision: new_revision,
            });
        }
        _ => {}
    }
    let folder = dir(home, owner).join(&target);
    std::fs::create_dir_all(&folder).map_err(|e| Error::io(&folder, e))?;
    // A note written where an alias was takes the name over.
    let alias = folder.join(ALIAS);
    if alias.exists() {
        std::fs::remove_file(&alias).map_err(|e| Error::io(&alias, e))?;
    }
    crate::fs_util::write_atomic(&path, text.as_bytes(), None, true)?;
    Ok(Written {
        name: target,
        file: path,
        created: current.is_none(),
        changed: true,
        revision: new_revision,
    })
}

#[derive(Debug)]
pub struct Renamed {
    pub from: String,
    pub to: String,
    // The person's notes folder, which the history records whole.
    pub folder: PathBuf,
}

/// Renames a note. The old name stays as an alias of the new one, and
/// other aliases of the note follow it.
pub fn rename(home: &Home, owner: i64, from: &str, to: &str) -> Result<Renamed> {
    check_name(to)?;
    let from = resolve(home, owner, from)?;
    refuse_links(home, owner, Some(&from))?;
    refuse_links(home, owner, Some(to))?;
    if !is_note(home, owner, &from) {
        return Err(missing(home, owner, &from));
    }
    if from == to {
        return Err(Error::invalid(format!("the note is called {to} already")));
    }
    if is_note(home, owner, to) {
        return Err(Error::conflict(format!("the note {to} is there already")));
    }
    let root = dir(home, owner);
    let old = root.join(&from);
    let new = root.join(to);
    if new.exists() {
        // An alias's folder: the note takes its name over.
        std::fs::remove_dir_all(&new).map_err(|e| Error::io(&new, e))?;
    }
    std::fs::rename(&old, &new).map_err(|e| Error::io(&old, e))?;
    std::fs::create_dir_all(&old).map_err(|e| Error::io(&old, e))?;
    crate::fs_util::write_atomic(&old.join(ALIAS), format!("{to}\n").as_bytes(), None, true)?;
    point_aliases(home, owner, &from, to)?;
    Ok(Renamed {
        from,
        to: to.to_string(),
        folder: root,
    })
}

// Aliases that led to `from` lead to `to` now.
fn point_aliases(home: &Home, owner: i64, from: &str, to: &str) -> Result<()> {
    let root = dir(home, owner);
    let Ok(entries) = std::fs::read_dir(&root) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name == from || is_link(&entry.path()) {
            continue;
        }
        if alias_of(home, owner, &name).as_deref() == Some(from) {
            let alias = entry.path().join(ALIAS);
            crate::fs_util::write_atomic(&alias, format!("{to}\n").as_bytes(), None, true)?;
        }
    }
    Ok(())
}

/// Removes a note. Its versions stay in the history, so `restore` brings it
/// back. A revision, when given, must be the note's current one.
pub fn remove(home: &Home, owner: i64, name: &str, base: Option<&str>) -> Result<Written> {
    let target = resolve(home, owner, name)?;
    refuse_links(home, owner, Some(&target))?;
    let path = file(home, owner, &target);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(missing(home, owner, &target));
        }
        Err(e) => return Err(Error::io(&path, e)),
    };
    if let Some(want) = base
        && revision(&text) != want
    {
        return Err(Error::conflict(format!(
            "the note {target} changed since you read it: read it again"
        )));
    }
    let folder = dir(home, owner).join(&target);
    std::fs::remove_dir_all(&folder).map_err(|e| Error::io(&folder, e))?;
    Ok(Written {
        name: target,
        file: path,
        created: false,
        changed: true,
        revision: revision(&text),
    })
}

/// The people who have a notes folder on the server, by id, in order.
pub fn owners(home: &Home) -> Result<Vec<i64>> {
    let root = home.root.join("notes");
    if !crate::docs::real_dir(&root)? {
        return Ok(Vec::new());
    }
    let mut owners: Vec<i64> = std::fs::read_dir(&root)
        .map_err(|e| Error::io(&root, e))?
        .flatten()
        .filter(|e| !is_link(&e.path()))
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .collect();
    owners.sort();
    Ok(owners)
}

/// The names of a person's notes, read from their folders, sorted.
pub fn names(home: &Home, owner: i64) -> Result<Vec<String>> {
    let root = dir(home, owner);
    if !crate::docs::real_dir(&root)? {
        return Ok(Vec::new());
    }
    let mut names: Vec<String> = std::fs::read_dir(&root)
        .map_err(|e| Error::io(&root, e))?
        .flatten()
        .filter(|e| !is_link(&e.path()))
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| is_word(name, MAX_NAME) && is_note(home, owner, name))
        .collect();
    names.sort();
    Ok(names)
}

// A note's file from the server's root, as git names it.
fn relative(owner: i64, name: &str) -> String {
    format!("notes/{owner}/{name}/{TEXT}")
}

fn name_in(path: &str) -> Option<String> {
    let mut parts = path.rsplit('/');
    (parts.next()? == TEXT).then_some(())?;
    parts.next().map(str::to_string)
}

/// Who changed a note and when, the newest first, through renames, from the
/// git history the ag server keeps of its writes.
pub fn history(home: &Home, owner: i64, name: &str, limit: usize) -> Result<Vec<Change>> {
    let name = resolve(home, owner, name)?;
    if !crate::git::head_exists(&home.root)? {
        return Ok(Vec::new());
    }
    let count = format!("-{}", limit.clamp(1, 500));
    let out = crate::git::run_offline(
        &home.root,
        &[
            "log",
            &count,
            "--follow",
            "--no-show-signature",
            "--format=%x1e%H%x1f%ct%x1f%an%x1f%s",
            "--name-only",
            "--",
            &relative(owner, &name),
        ],
    )?;
    Ok(out
        .split('\u{1e}')
        .filter_map(|record| {
            let mut lines = record.lines().filter(|l| !l.trim().is_empty());
            let mut parts = lines.next()?.split('\u{1f}');
            let commit = parts.next()?.to_string();
            let at = parts.next()?.parse().ok()?;
            let author = parts.next()?.to_string();
            let subject = parts.next().unwrap_or_default().to_string();
            let name = lines
                .filter_map(name_in)
                .next()
                .unwrap_or_else(|| name.clone());
            Some(Change {
                commit,
                at,
                author,
                subject,
                name,
            })
        })
        .collect())
}

fn check_commit(commit: &str) -> Result<()> {
    let ok = (7..=64).contains(&commit.len()) && commit.bytes().all(|b| b.is_ascii_hexdigit());
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(format!("{commit:?} is not a commit")))
    }
}

/// A note as it was at a commit of its history, under the name it had then.
pub fn read_at(home: &Home, owner: i64, name: &str, commit: &str) -> Result<Note> {
    check_commit(commit)?;
    let current = resolve(home, owner, name)?;
    let then = history(home, owner, &current, 500)?
        .into_iter()
        .find(|c| c.commit.starts_with(commit) || commit.starts_with(&c.commit))
        .map(|c| c.name)
        .unwrap_or_else(|| current.clone());
    let bytes = crate::git::blob(&home.root, commit, &relative(owner, &then))
        .map_err(|_| Error::not_found(format!("no commit {commit} in the history")))?
        .ok_or_else(|| Error::not_found(format!("the note {current} was not there at {commit}")))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| Error::invalid(format!("the note {current} at {commit} is not text")))?;
    Ok(note_of(current, text))
}

/// Writes a note's text from a commit of its history back as its current
/// text, also for a removed note.
pub fn restore(home: &Home, owner: i64, name: &str, commit: &str) -> Result<Written> {
    let old = read_at(home, owner, name, commit)?;
    put(home, owner, &old.name, &old.text, Base::Any)
}

// Where a path inside the server's folder is a person's note: the owner
// and the note's name.
pub fn owner_of(home: &Home, path: &Path) -> Option<(i64, String)> {
    let rel = path.strip_prefix(&home.root).ok()?;
    let mut parts = rel.components().map(|c| c.as_os_str().to_string_lossy());
    (parts.next()? == "notes").then_some(())?;
    let owner = parts.next()?.parse().ok()?;
    let name = parts.next()?.to_string();
    Some((owner, name))
}

#[cfg(test)]
mod tests;
