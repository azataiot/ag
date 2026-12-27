mod attach;
mod fold;
mod frontmatter;
mod hidden;
mod history;
mod mail_questions;
mod picture;
mod put;
mod questions;
mod render;
mod route;
mod status;
#[cfg(test)]
mod tests;

pub use attach::{ATTACH_LIMIT, AttachFile, Attached, AttachedFile, attach, check_file_path};
pub use fold::{flat_docs, fold_with};
pub(crate) use frontmatter::{FINISHED, FINISHED_DISPOSITIONS, FINISHED_WORK};
pub use frontmatter::{body, frontmatter, is_finished, review_subject, same_value};
pub use hidden::{
    HiddenLine, all_lines, hidden_in_doc, hidden_in_file, hidden_in_source, shows_nothing,
};
pub(crate) use history::take_turn;
pub use history::{
    COMMIT_PREFIX, History, MIGRATION_TRAILER, blob, changed_at, commit_times, doc_folder_key,
    history, read_blob, revision_text,
};
pub use mail_questions::{
    ANSWERS_FENCE, AnswerSheet, MailAnswer, answer_body, answers_from_form, answers_in,
    check_answers, mail_questions,
};
pub use picture::is_picture;
pub use put::{Base, Put, put, revision};
pub use questions::{
    ParsedQuestions, QuestionBlock, QuestionOption, document_questions, next_question,
    render_questions_into_html,
};
pub use render::{
    CachedLinks, Heading, LinkIdentity, MarkdownLinkCache, MermaidBlock, RenderedDoc,
    mermaid_blocks, render, render_diff_block, render_mail, render_mail_questions, render_markdown,
    render_rich, render_start,
};
pub use route::Route;
pub use status::{
    Approval, BEFORE_DECISION, DISPOSITION, Field, LASTING_TYPES, Migration, OLD_STATUS, STATUSES,
    TYPES, WORK, check as check_status, check_reopen, is_status, is_work, migrate,
    migrated as migrated_status, migrated_type, set as set_state, set_field, with_state,
};

use crate::{Error, Home, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Doc {
    pub name: String,
    pub path: PathBuf,
    pub meta: BTreeMap<String, String>,
}

// What a folder holds, and every entry in it that could not be read. An
// entry that cannot be read but is surely one, such as a doc file, is still
// listed. A folder the server may not enter is not, since nobody can say
// what it holds.
#[derive(Debug)]
pub struct Listed<T> {
    pub items: Vec<T>,
    pub unreadable: Vec<String>,
}

impl<T> Default for Listed<T> {
    fn default() -> Self {
        Listed {
            items: Vec::new(),
            unreadable: Vec::new(),
        }
    }
}

impl Doc {
    pub fn title(&self) -> String {
        self.meta
            .get("title")
            .cloned()
            .unwrap_or_else(|| self.name.clone())
    }

    // The folder of the doc: its index.md, its comments, its hand-off
    // records and its other files.
    pub fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(&self.path)
    }

    pub fn comments_dir(&self) -> PathBuf {
        self.dir().join(COMMENTS)
    }

    pub fn provenance_dir(&self) -> PathBuf {
        self.dir().join(PROVENANCE)
    }
}

pub const INDEX: &str = "index.md";

/// The path segment under a doc page that serves the files of its folder.
/// The other segments there are actions, such as `send` and `diff`.
pub const FILES: &str = "files";
const COMMENTS: &str = "comments";
const PROVENANCE: &str = "provenance";

// a3t owns these names in a doc folder. Each other name is free.
pub fn is_reserved(name: &str) -> bool {
    [INDEX, COMMENTS, PROVENANCE]
        .iter()
        .any(|r| name.eq_ignore_ascii_case(r))
}

// Project and doc names reach the file system, so each one must be a single
// plain path part: letters, digits, `.`, `_` and `-`, not starting with `.`.
pub fn check_part(part: &str) -> Result<()> {
    let ok = !part.is_empty()
        && !part.starts_with('.')
        && part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if ok {
        Ok(())
    } else {
        Err(Error::not_found(format!("{part:?} is not a valid name")))
    }
}

// On a case-insensitive file system, `Run` and `run` are one file. A new
// name that differs from an existing one only in case is refused.
pub(crate) fn case_twin<'a>(name: &str, existing: impl IntoIterator<Item = &'a str>) -> Result<()> {
    match existing
        .into_iter()
        .find(|e| *e != name && e.eq_ignore_ascii_case(name))
    {
        Some(e) => Err(Error::new(format!(
            "{name:?} differs from {e:?} only in case"
        ))),
        None => Ok(()),
    }
}

// Each part of the path must be a plain name, and no folder or file on the
// way may be a symlink, so a request never leaves `dir`.
pub(crate) fn file_in(dir: &Path, rel: &str) -> Result<PathBuf> {
    let mut path = dir.to_path_buf();
    for part in rel.split('/') {
        check_part(part)?;
        path.push(part);
        if is_link(&path) {
            return Err(Error::not_found(format!("{rel} is a symlink")));
        }
    }
    if !path.is_file() {
        return Err(Error::not_found(format!("no file {rel:?}")));
    }
    Ok(path)
}

const IMAGE_TYPES: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "svg"];

pub fn is_image(rel: &str) -> bool {
    rel.rsplit_once('.')
        .is_some_and(|(_, ext)| IMAGE_TYPES.contains(&ext.to_ascii_lowercase().as_str()))
}

// A doc serves each file of its folder. Its own text, its comments and its
// hand-off records are read only through the doc page.
pub fn asset(doc: &Doc, rel: &str) -> Result<PathBuf> {
    if rel.split('/').next().is_none_or(is_reserved)
        || rel.split('/').any(|part| TOOL_FOLDERS.contains(&part))
    {
        return Err(Error::not_found(format!(
            "doc {} has no file {rel:?}",
            doc.name
        )));
    }
    file_in(doc.dir(), rel)
}

/// The hash that an approval of one file of a doc is for: of `index.md` its
/// review subject, so a new status or work keeps the approval, and of any
/// other file all its bytes.
pub fn file_hash(doc: &Doc, rel: &str) -> Result<String> {
    if rel == INDEX {
        return Ok(review_subject(&read(doc)?));
    }
    let path = asset(doc, rel)?;
    let bytes = std::fs::read(&path).map_err(|e| Error::io(&path, e))?;
    Ok(bytes_hash(&bytes))
}

/// The hash of a file other than `index.md`, for a caller that has its bytes.
pub fn bytes_hash(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// Tool folders that a doc can hold, such as the virtual environment of a
// uv project. The store never tracks them.
pub const TOOL_FOLDERS: [&str; 3] = [".venv", "__pycache__", "node_modules"];
pub const STORE_IGNORES: [&str; 6] = [
    "/projects/*/docs/**/.venv/",
    "/projects/*/docs/**/__pycache__/",
    "/projects/*/docs/**/node_modules/",
    "/user/docs/**/.venv/",
    "/user/docs/**/__pycache__/",
    "/user/docs/**/node_modules/",
];

// The files of a doc beside its index.md, as paths in its folder. Reserved
// names, hidden entries, tool folders and symlinks are left out, as a
// request for them is refused.
pub fn files(doc: &Doc) -> Result<Vec<String>> {
    fn go(dir: &Path, prefix: &str, out: &mut Vec<String>) -> Result<()> {
        for entry in std::fs::read_dir(dir).map_err(|e| Error::io(dir, e))? {
            let entry = entry.map_err(|e| Error::io(dir, e))?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if check_part(&name).is_err()
                || TOOL_FOLDERS.contains(&name.as_str())
                || prefix.is_empty() && is_reserved(&name)
            {
                continue;
            }
            let kind = entry.file_type().map_err(|e| Error::io(dir, e))?;
            let rel = format!("{prefix}{name}");
            if kind.is_dir() {
                go(&entry.path(), &format!("{rel}/"), out)?;
            } else if kind.is_file() {
                out.push(rel);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    go(doc.dir(), "", &mut out)?;
    out.sort();
    Ok(out)
}

// Every name in a folder, so a case check also sees the entries that a list
// could not read.
pub(crate) fn entry_names(dir: &Path) -> Result<Vec<String>> {
    let read = |e: std::io::Error| Error::new(format!("{}: {e}", dir.display()));
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(read(e)),
    };
    entries
        .map(|e| {
            e.map(|e| e.file_name().to_string_lossy().into_owned())
                .map_err(read)
        })
        .collect()
}

// A file system that ignores case finds `PLAN.md` for `plan.md`, but git
// knows only the spelling on disk, so the doc path takes that one. A name
// that two entries share apart from case stays as asked.
fn stored_spelling(dir: &Path, path: &Path) -> PathBuf {
    let Ok(rel) = path.strip_prefix(dir) else {
        return path.to_path_buf();
    };
    let mut out = dir.to_path_buf();
    for part in rel.components() {
        let wanted = part.as_os_str().to_string_lossy().to_string();
        let names = entry_names(&out).unwrap_or_default();
        let stored = if names.contains(&wanted) {
            wanted
        } else {
            let mut hits = names
                .into_iter()
                .filter(|n| n.eq_ignore_ascii_case(&wanted));
            match (hits.next(), hits.next()) {
                (Some(one), None) => one,
                _ => wanted,
            }
        };
        out.push(stored);
    }
    out
}

// The project folder of a doc in the URL can differ in case from the one
// on disk as well, so the spelling starts at the store root.
pub(crate) fn stored_path(home: &Home, path: &Path) -> PathBuf {
    stored_spelling(&home.root, path)
}

// The project folder and the doc name as stored on disk, since a name that
// was asked can differ from them in case.
pub fn stored_names(home: &Home, doc: &Doc) -> (Option<String>, String) {
    let own = doc.path.parent();
    let name = own
        .and_then(|p| p.file_name())
        .map_or_else(|| doc.name.clone(), |n| n.to_string_lossy().into_owned());
    let project = own
        .and_then(|p| p.strip_prefix(home.projects()).ok())
        .and_then(|rel| rel.components().next())
        .map(|c| c.as_os_str().to_string_lossy().into_owned());
    (project, name)
}

// Write to a new file beside the target, then rename, so a failed write
// leaves the old file whole.
pub(crate) fn write_atomic(path: &Path, text: &str) -> Result<()> {
    crate::fs_util::write_atomic(path, text.as_bytes(), None, true)
}

// The web view refuses a symlink it finds under the store. The check and
// the read are separate calls, so this holds against links that sync or a
// user leave in place, not against a writer that swaps a folder in between.
pub(crate) fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

// Only a path that is not there counts as absent. A folder the server may
// not enter is an error, so a list never looks empty when it is unread.
pub(crate) fn real_dir(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err(Error::not_found(format!(
            "{} is a symlink, which the web view does not follow",
            path.display()
        ))),
        Ok(m) => Ok(m.is_dir()),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(false)
        }
        Err(e) => Err(Error::io(path, e)),
    }
}

fn project_folders(home: &Home) -> Result<Vec<String>> {
    if !real_dir(&home.projects())? {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(home.projects())? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            out.push(entry.file_name().to_string_lossy().to_string());
        }
    }
    out.sort();
    Ok(out)
}

pub fn projects(home: &Home) -> Result<Vec<String>> {
    let mut out = project_folders(home)?;
    out.retain(|n| check_part(n).is_ok());
    Ok(out)
}

// Project folders whose names cannot be a single plain path part, so no
// page can address them.
pub fn unservable_projects(home: &Home) -> Result<Vec<String>> {
    let mut out = project_folders(home)?;
    out.retain(|n| check_part(n).is_err());
    Ok(out)
}

// The folder of one kind (docs, sheets, pages) in a project, refused when
// the project or any folder on the way is a symlink.
pub(crate) fn kind_dir(home: &Home, project: &str, kind: &str) -> Result<PathBuf> {
    check_part(project)?;
    if !real_dir(&home.projects())? || !real_dir(&home.project(project))? {
        return Err(Error::not_found(format!("no project {project:?}")));
    }
    Ok(home.project(project).join(kind))
}

// Docs belong to one project, or to the user when they span projects. The
// user scope has the same layout as a project folder.
#[derive(Debug, Clone, Copy)]
pub enum Scope<'a> {
    Project(&'a str),
    User,
}

impl Scope<'_> {
    pub(crate) fn label(&self) -> String {
        match self {
            Scope::Project(name) => name.to_string(),
            Scope::User => "your user scope".to_string(),
        }
    }

    pub fn web_path(&self) -> String {
        match self {
            Scope::Project(name) => format!("/p/{name}/docs"),
            Scope::User => "/u/docs".to_string(),
        }
    }
}

pub(crate) fn docs_dir(home: &Home, scope: Scope) -> Result<PathBuf> {
    match scope {
        Scope::Project(project) => kind_dir(home, project, "docs"),
        Scope::User => {
            if std::fs::symlink_metadata(home.user()).is_err() {
                return Ok(home.user().join("docs"));
            }
            let dir = home.user().join("docs");
            let not_folder = |path: &Path| {
                std::fs::symlink_metadata(path)
                    .is_ok_and(|m| !m.is_dir() && !m.file_type().is_symlink())
            };
            if !real_dir(&home.user())? || not_folder(&dir) {
                let bad = if not_folder(&dir) { dir } else { home.user() };
                return Err(Error::new(format!("{} is not a folder", bad.display())));
            }
            Ok(home.user().join("docs"))
        }
    }
}

/// The docs folder of a project, or the error that says why it has none.
pub fn docs_dir_of(home: &Home, project: &str) -> Result<PathBuf> {
    docs_dir(home, Scope::Project(project))
}

pub fn docs(home: &Home, scope: Scope) -> Result<Listed<Doc>> {
    let files = doc_files(home, scope)?;
    let mut unreadable: Vec<String> = files
        .unreadable
        .iter()
        .map(|(path, why)| format!("{}: {why}", path.display()))
        .collect();
    let mut out = Vec::new();
    for DocFile { name, path, .. } in files.items {
        let meta = match std::fs::read_to_string(&path) {
            Ok(text) => frontmatter(&text),
            Err(e) => {
                unreadable.push(format!("{}: {e}", path.display()));
                BTreeMap::new()
            }
        };
        out.push(Doc { name, path, meta });
    }
    unreadable.sort();
    Ok(Listed {
        items: out,
        unreadable,
    })
}

pub(crate) struct DocFile {
    pub name: String,
    pub path: PathBuf,
    pub stat: std::fs::Metadata,
}

// The docs of a folder, and the doc folders in it that could not be looked
// into, with why.
#[derive(Default)]
pub(crate) struct DocFiles {
    pub items: Vec<DocFile>,
    pub unreadable: Vec<(PathBuf, String)>,
}

// The docs of a scope by name and file, without reading any of them.
pub(crate) fn doc_files(home: &Home, scope: Scope) -> Result<DocFiles> {
    let dir = docs_dir(home, scope)?;
    if !real_dir(&dir)? {
        return Ok(DocFiles::default());
    }
    let mut out = Vec::new();
    let mut unreadable = Vec::new();
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        let Ok(file) = entry.file_name().into_string() else {
            continue;
        };
        let kind = entry.file_type()?;
        let path = entry.path();
        // A folder is a doc when it holds a plain `index.md`. One the server
        // may not enter is reported, never taken for a plain folder.
        if !kind.is_dir() || check_part(&file).is_err() {
            continue;
        }
        let index = path.join(INDEX);
        let stat = match std::fs::symlink_metadata(&index) {
            Ok(m) if m.is_file() => m,
            Ok(_) => continue,
            Err(e) if absent(&e) => continue,
            Err(e) => {
                unreadable.push((path, e.to_string()));
                continue;
            }
        };
        out.push(DocFile {
            name: file,
            path: index,
            stat,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    unreadable.sort();
    Ok(DocFiles {
        items: out,
        unreadable,
    })
}

// AGENTS.md is a scope's rules, which agents look for among the docs. A
// doc of that name that is not there points to where the rules are.
pub fn names_rules(name: &str) -> bool {
    name.eq_ignore_ascii_case("AGENTS") || name.eq_ignore_ascii_case("AGENTS.md")
}

// A failed doc lookup by the name of the rules, with the way to the rules.
pub fn rules_not_doc(name: &str, e: Error) -> Error {
    if !names_rules(name)
        || e.kind() != crate::ErrorKind::NotFound
        || e.to_string().contains("the rules, not a doc")
    {
        return e;
    }
    Error::not_found(format!(
        "{e}: AGENTS.md is the rules, not a doc. Read them with `ag rules get` or the read_rules tool, and write them with `ag rules put` or the write_rules tool"
    ))
}

pub fn find(home: &Home, scope: Scope, name: &str) -> Result<Doc> {
    find_read(home, scope, name).map(|found| found.doc)
}

// A doc with the text its fields come from, and its file as it was just
// before that read.
pub(crate) struct Found {
    pub doc: Doc,
    pub text: String,
    pub stat: std::fs::Metadata,
}

pub(crate) fn find_read(home: &Home, scope: Scope, name: &str) -> Result<Found> {
    check_part(name)?;
    let dir = docs_dir(home, scope)?;
    let label = scope.label();
    if !real_dir(&dir)? {
        return Err(Error::not_found(format!("{label} has no doc {name:?}")));
    }
    let missing = || Error::not_found(format!("{label} has no doc {name:?}"));
    let folder = dir.join(name);
    let index = folder.join(INDEX);
    let stat = |path: &Path| match std::fs::symlink_metadata(path) {
        Ok(m) => Ok(m),
        Err(e) if absent(&e) => Err(missing()),
        Err(e) => Err(Error::io(path, e)),
    };
    if !stat(&folder)?.is_dir() {
        return Err(missing());
    }
    let stat = stat(&index)?;
    if !stat.is_file() {
        return Err(missing());
    }
    let path = stored_path(home, &index);
    let text = std::fs::read_to_string(&path).map_err(|e| Error::io(&path, e))?;
    let doc = Doc {
        name: name.to_string(),
        path,
        meta: frontmatter(&text),
    };
    Ok(Found { doc, text, stat })
}

fn absent(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

// `projects: [alpha, beta]` or `projects: alpha` in a user doc. As in YAML,
// ` #` starts a comment.
pub fn linked_projects(doc: &Doc) -> Vec<String> {
    list_field(doc, "projects")
}

/// The datasets that the `data:` field of a doc names.
pub fn datasets(doc: &Doc) -> Vec<String> {
    list_field(doc, "data")
}

fn list_field(doc: &Doc, key: &str) -> Vec<String> {
    doc.meta
        .get(key)
        .map(|v| v.split(" #").next().unwrap_or(""))
        .map(|v| v.trim().trim_start_matches('[').trim_end_matches(']'))
        .unwrap_or("")
        .split(',')
        .map(|p| p.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

pub fn read(doc: &Doc) -> Result<String> {
    read_file(&doc.path)
}

pub(crate) fn read_file(path: &Path) -> Result<String> {
    if is_link(path) {
        return Err(Error::new("the doc is a symlink"));
    }
    Ok(std::fs::read_to_string(path)?)
}

fn slugify(text: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let slug = slug.trim_end_matches('-').to_string();
    if slug.is_empty() {
        "section".to_string()
    } else {
        slug
    }
}
