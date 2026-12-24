use super::Doc;
use crate::{Error, Home, Result};
use std::path::{Path, PathBuf};

// The subject that a store's sync gave its commits, with the machine's name
// after it. Old stores still hold such commits, and a doc's history names
// the machine that first wrote it from them.
pub const COMMIT_PREFIX: &str = "az: sync from ";

/// The trailer of a commit that only brought docs into a new form.
pub const MIGRATION_TRAILER: &str = "Migration";

// A fold, `ag server fold` or a server write, takes turns on one clone,
// since two runs at once race on the index.
const LOCK_FILE: &str = "a3t-sync.lock";

// The lock goes when the file closes, also when the run fails or is killed.
// A folder that is no git clone needs no turn.
pub(crate) fn take_turn(root: &Path) -> Result<Option<std::fs::File>> {
    if !root.join(".git").exists() {
        return Ok(None);
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(git_dir(root)?.join(LOCK_FILE))?;
    file.lock()?;
    Ok(Some(file))
}

// .git is a folder in a plain clone and a file in a linked worktree or a
// clone with a separate git folder, so git names the real folder.
fn git_dir(repo: &Path) -> Result<PathBuf> {
    let dir = crate::git::run_offline(repo, &["rev-parse", "--absolute-git-dir"])?;
    Ok(PathBuf::from(dir.trim_end_matches('\n')))
}

pub fn read_blob(home: &Home, blob: &str) -> Result<String> {
    let ok = (blob.len() == 40 || blob.len() == 64) && blob.bytes().all(|b| b.is_ascii_hexdigit());
    if !ok {
        return Err(Error::new(format!("{blob:?} is not a git blob hash")));
    }
    crate::git::run_offline(&home.root, &["cat-file", "blob", blob])
}

// The id git gives the doc's bytes, so a review round names the exact text
// it was sent on.
pub fn blob(home: &Home, doc: &Doc) -> Result<String> {
    let path = doc.path.to_string_lossy();
    Ok(
        crate::git::run_offline(&home.root, &["hash-object", "--", &path])?
            .trim()
            .to_string(),
    )
}

// The id git gives the doc's bytes as they are on disk, with no filter, so
// a hand-off record compares the same way on every machine. A filter, such
// as the clean filter of LFS, can write into .git, and no read may write.
pub fn content_id(home: &Home, doc: &Doc) -> Result<String> {
    let path = doc.path.to_string_lossy();
    Ok(
        crate::git::run_offline(&home.root, &["hash-object", "--no-filters", "--", &path])?
            .trim()
            .to_string(),
    )
}

// No a3t code writes `updated_at`, so the frontmatter cannot say when a doc
// changed. One `git log` gives the max commit time of every doc folder in the
// served trees. `--cc` keeps the paths a merge changed against both sides, and
// `--no-renames` credits the folder a renamed file left. A migration changes
// how a doc is written and not what it says, so it is no change of the doc.
pub fn commit_times(home: &Home) -> Result<std::collections::HashMap<String, i64>> {
    let mut times = std::collections::HashMap::new();
    if !crate::git::head_exists(&home.root)? {
        return Ok(times);
    }
    let out = crate::git::run_offline(
        &home.root,
        &[
            "-c",
            "core.quotePath=false",
            "log",
            "-z",
            "--cc",
            "--no-renames",
            &format!(
                "--format=%x01%ct %(trailers:key={MIGRATION_TRAILER},valueonly,separator=%x2C)"
            ),
            "--name-only",
            "--",
            "projects",
            "user",
        ],
    )?;
    let mut current = Some(0);
    let mut after_header = false;
    for field in out.split('\0') {
        if let Some(stamp) = field.strip_prefix('\u{1}') {
            let (at, migration) = stamp.trim().split_once(' ').unwrap_or((stamp.trim(), ""));
            current = migration.is_empty().then(|| at.parse().unwrap_or(0));
            after_header = true;
            continue;
        }
        // git puts a newline between a commit's header and its first path.
        let path = match after_header {
            true => field.strip_prefix('\n').unwrap_or(field),
            false => field,
        };
        after_header = false;
        if let (Some(folder), Some(current)) = (doc_folder_key(path), current) {
            times
                .entry(folder.to_string())
                .and_modify(|existing: &mut i64| *existing = (*existing).max(current))
                .or_insert(current);
        }
    }
    Ok(times)
}

pub fn doc_folder_key(path: &str) -> Option<&str> {
    if let Some(rest) = path.strip_prefix("user/docs/") {
        let name_end = rest.find('/').unwrap_or(rest.len());
        return (name_end > 0).then(|| &path[.."user/docs/".len() + name_end]);
    }
    if let Some(rest) = path.strip_prefix("projects/") {
        let proj_end = rest.find('/')?;
        if proj_end == 0 {
            return None;
        }
        let after_docs = rest[proj_end + 1..].strip_prefix("docs/")?;
        let name_end = after_docs.find('/').unwrap_or(after_docs.len());
        if name_end == 0 {
            return None;
        }
        let total = "projects/".len() + proj_end + 1 + "docs/".len() + name_end;
        return Some(&path[..total]);
    }
    None
}

#[derive(Debug, Default)]
pub struct History {
    pub commits: Vec<(String, i64)>,
    pub revisions: usize,
    pub first_at: Option<i64>,
    pub first_machine: Option<String>,
}

// The commits that changed the doc file. The first one names the machine
// that synced it, when a3t made that commit. No rename search, also not
// from `log.follow`: it reads file contents, which a clone without them
// cannot give offline. A doc that moved counts from the move. No signature
// lines, also not from `log.showSignature`: each would count as a revision.
pub fn history(home: &Home, doc: &Doc) -> Result<History> {
    if !crate::git::head_exists(&home.root)? {
        return Ok(History::default());
    }
    let rel = doc
        .path
        .strip_prefix(&home.root)
        .map_err(|_| Error::new(format!("{} is not in the store", doc.path.display())))?
        .to_string_lossy()
        .to_string();
    let out = crate::git::run_offline(
        &home.root,
        &[
            "log",
            "--no-follow",
            "--no-show-signature",
            "--format=%H %ct %s",
            "--",
            &rel,
        ],
    )?;
    let lines: Vec<&str> = out.lines().filter(|l| !l.is_empty()).collect();
    let commits = lines
        .iter()
        .filter_map(|line| {
            let mut fields = line.splitn(3, ' ');
            Some((fields.next()?.to_string(), fields.next()?.parse().ok()?))
        })
        .collect();
    let first = lines
        .last()
        .and_then(|l| l.split_once(' '))
        .and_then(|(_, rest)| rest.split_once(' '));
    Ok(History {
        commits,
        revisions: lines.len(),
        first_at: first.and_then(|(t, _)| t.parse().ok()),
        first_machine: first
            .and_then(|(_, subject)| subject.strip_prefix(COMMIT_PREFIX))
            .map(str::to_string),
    })
}

pub fn revision_text(home: &Home, doc: &Doc, revision: &str) -> Result<String> {
    if !history(home, doc)?
        .commits
        .iter()
        .any(|(id, _)| id == revision)
    {
        return Err(Error::invalid(
            "no revision of this document matches that commit",
        ));
    }
    let rel = doc
        .path
        .strip_prefix(&home.root)
        .map_err(|_| Error::invalid("document outside the store"))?;
    crate::git::run_offline(
        &home.root,
        &["cat-file", "blob", &format!("{revision}:{}", rel.display())],
    )
}

// A doc changes when its file, its folder or its comments change. A doc
// with no commit yet falls back to its file time.
pub fn changed_at(home: &Home, doc: &Doc, times: &std::collections::HashMap<String, i64>) -> i64 {
    let own = doc
        .dir()
        .strip_prefix(&home.root)
        .map(|r| r.to_string_lossy().to_string())
        .unwrap_or_default();
    let committed = (!own.is_empty())
        .then(|| times.get(&own).copied())
        .flatten();
    committed.unwrap_or_else(|| {
        std::fs::metadata(&doc.path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    })
}
