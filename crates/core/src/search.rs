use crate::docs::{self, Doc, Scope};
use crate::{Error, Home, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, UNIX_EPOCH};

mod list;
mod revisions;
pub use list::{Catalog, Count, Cursor, ListFilter, Listing, Page, Pick, Status, Unread, place};
pub use revisions::history;

// The index is derived from the doc files and never enters git, so a schema
// change only drops it and builds it again.
const INDEX: &str = "index.sqlite";
const SCHEMA: i64 = 12;
const MARK_OPEN: char = '\u{1}';
const MARK_CLOSE: char = '\u{2}';

#[derive(Debug)]
pub struct Hit {
    pub project: Option<String>,
    pub name: String,
    pub title: String,
    pub kind: String,
    pub status: String,
    pub work: String,
    pub disposition: String,
    pub url: String,
    pub snippet: Vec<Segment>,
    /// The doc's tags, as its `tags:` line names them.
    pub tags: Vec<String>,
}

#[derive(Debug)]
pub struct Segment {
    pub text: String,
    pub matched: bool,
}

impl Hit {
    pub fn place(&self) -> String {
        format!(
            "{}/{}",
            self.project.as_deref().unwrap_or("user"),
            self.name
        )
    }
}

/// Which hits a search keeps. The default leaves finished docs out.
#[derive(Debug, Default, Clone)]
pub struct Filter {
    pub kind: Option<String>,
    pub all: bool,
    /// Projects whose docs a search leaves out: an ag server's projects
    /// that the person searching may not read.
    pub hidden: HashSet<String>,
    /// Tags every hit carries, as well as each `#tag` in the search text.
    pub tags: Vec<String>,
}

impl Filter {
    pub fn everything() -> Filter {
        Filter {
            all: true,
            ..Filter::default()
        }
    }

    fn keeps(&self, hit: &Hit) -> bool {
        let same = |want: &Option<String>, value: &str| {
            want.as_deref().is_none_or(|w| docs::same_value(w, value))
        };
        let shown = hit
            .project
            .as_deref()
            .is_none_or(|p| !self.hidden.contains(p));
        shown
            && self.tags.iter().all(|t| hit.tags.contains(t))
            && same(&self.kind, &hit.kind)
            && (self.all || !docs::is_finished(&hit.status, &hit.work, &hit.disposition))
    }
}

// The filter runs on the ranked rows, so the limit counts only kept hits.
// Ranking reads only the index, but a snippet reads the doc's whole body,
// so snippets are made for the kept hits alone and never for every match.
pub fn search(home: &Home, text: &str, limit: usize, filter: &Filter) -> Result<Vec<Hit>> {
    if doc_query(text, &filter.tags).is_none() {
        return Ok(Vec::new());
    }
    let mut db = open(home)?;
    refresh(home, &mut db)?;
    query(&db, text, limit, filter)
}

/// A search that trusts the index: no walk of the doc folders first. An ag
/// server keeps its index current as it writes, so it searches this way
/// once [`rebuild`] has run at its start.
pub fn search_indexed(home: &Home, text: &str, limit: usize, filter: &Filter) -> Result<Vec<Hit>> {
    if doc_query(text, &filter.tags).is_none() {
        return Ok(Vec::new());
    }
    let db = open(home)?;
    query(&db, text, limit, filter)
}

/// A search of a store that ag never writes, such as an old store that the
/// legacy reader mounts: its index is the file `index`, kept outside that
/// store, and is brought up to date from the store's files first.
pub fn search_outside(
    home: &Home,
    index: &std::path::Path,
    text: &str,
    limit: usize,
    filter: &Filter,
) -> Result<Vec<Hit>> {
    if doc_query(text, &filter.tags).is_none() {
        return Ok(Vec::new());
    }
    let folder = index
        .parent()
        .ok_or_else(|| Error::new(format!("{} has no folder", index.display())))?;
    std::fs::create_dir_all(folder)?;
    let file = std::fs::canonicalize(folder)?.join(
        index
            .file_name()
            .ok_or_else(|| Error::new(format!("{} has no file name", index.display())))?,
    );
    let mut db = open_file(&file)?;
    refresh(home, &mut db)?;
    query(&db, text, limit, filter)
}

fn query(db: &Connection, text: &str, limit: usize, filter: &Filter) -> Result<Vec<Hit>> {
    let (_, mut tags) = query_tags(text);
    tags.extend(filter.tags.iter().cloned());
    let Some(query) = doc_query(text, &filter.tags) else {
        return Ok(Vec::new());
    };
    // Rank on row ids alone, so a word in every doc sorts small numbers and
    // reads no stored row; only the rows that are kept are read after.
    let ranked: Vec<i64> = {
        let mut ranked = db
            .prepare(
                "SELECT rowid FROM docs WHERE docs MATCH ?1 \
                 ORDER BY bm25(docs, 0.0, 0.0, 4.0, 10.0, 2.0, 2.0, 1.0, 2.0, 0.0, 0.0, 6.0)",
            )
            .map_err(db_error)?;
        ranked
            .query_map(params![query], |row| row.get::<_, i64>(0))
            .map_err(db_error)?
            .collect::<std::result::Result<_, _>>()
            .map_err(db_error)?
    };
    let mut fields = db
        .prepare(
            "SELECT project, name, title, kind, status, disposition, work, tags \
             FROM docs WHERE rowid = ?1",
        )
        .map_err(db_error)?;
    let mut kept = Vec::new();
    for rowid in ranked {
        if kept.len() == limit {
            break;
        }
        let Some((project, name, title, kind, status, disposition, work, doc_tags)) = fields
            .query_row(params![rowid], |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                ))
            })
            .optional()
            .map_err(db_error)?
        else {
            continue;
        };
        let scope = match &project {
            Some(p) => Scope::Project(p),
            None => Scope::User,
        };
        let hit = Hit {
            url: format!("{}/{name}", scope.web_path()),
            project,
            name,
            title,
            kind,
            status,
            work,
            disposition,
            snippet: Vec::new(),
            tags: doc_tags.split_whitespace().map(str::to_string).collect(),
        };
        if filter.keeps(&hit) && tags.iter().all(|t| hit.tags.contains(t)) {
            kept.push((rowid, hit));
        }
    }
    let mut snippet = db
        .prepare(
            "SELECT snippet(docs, 6, char(1), char(2), '…', 16) \
             FROM docs WHERE docs MATCH ?1 AND rowid = ?2",
        )
        .map_err(db_error)?;
    let mut hits = Vec::with_capacity(kept.len());
    for (rowid, mut hit) in kept {
        let text: Option<String> = snippet
            .query_row(params![query, rowid], |row| row.get(0))
            .optional()
            .map_err(db_error)?;
        hit.snippet = segments(&text.unwrap_or_default());
        hits.push(hit);
    }
    Ok(hits)
}

/// The words of a search and the tags it names: each `#name` that is a tag
/// name, made into one, in the order typed. Anything else stays a word.
pub fn query_tags(text: &str) -> (String, Vec<String>) {
    let mut words = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    for part in text.split_whitespace() {
        match part.strip_prefix('#').map(crate::tags::normalize) {
            Some(Ok(tag)) => {
                if !tags.contains(&tag) {
                    tags.push(tag);
                }
            }
            _ => words.push(part),
        }
    }
    (words.join(" "), tags)
}

// The FTS5 query of a doc search: each word typed, and each tag, named in
// the text or by the filter, as a phrase of the tags column. The tags
// column is only where to look: a hit's tags are matched exactly after.
fn doc_query(text: &str, tags: &[String]) -> Option<String> {
    let (words, mut named) = query_tags(text);
    named.extend(tags.iter().cloned());
    let mut parts: Vec<String> = fts_query(&words).into_iter().collect();
    for tag in &named {
        let tokens: Vec<&str> = tag
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        if !tokens.is_empty() {
            parts.push(format!("tags : \"{}\"", tokens.join(" ")));
        }
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

// Each word the user typed must appear, as a word or the start of one. Only
// letters and digits reach FTS5, so no input can change the query's syntax.
pub(crate) fn fts_query(text: &str) -> Option<String> {
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{w}\"*"))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

pub(crate) fn segments(snippet: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut matched = false;
    let mut text = String::new();
    for c in snippet.chars() {
        if c == MARK_OPEN || c == MARK_CLOSE {
            if !text.is_empty() {
                out.push(Segment {
                    text: std::mem::take(&mut text),
                    matched,
                });
            }
            matched = c == MARK_OPEN;
        } else {
            text.push(c);
        }
    }
    if !text.is_empty() {
        out.push(Segment { text, matched });
    }
    out
}

pub(crate) fn db_error(e: rusqlite::Error) -> Error {
    Error::new(format!("search index: {e}"))
}

fn is_busy(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
    )
}

// `PRAGMA journal_mode = WAL` upgrades a shared lock to exclusive outside a
// transaction, so concurrent cold opens can hit immediate SQLITE_BUSY without
// invoking `busy_timeout`. Retry until the mode settles.
fn enable_wal(db: &Connection) -> Result<()> {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        match db.query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0)) {
            Ok(mode) if mode.eq_ignore_ascii_case("wal") => break,
            Ok(_) => {}
            Err(e) if is_busy(&e) && std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(15));
                continue;
            }
            Err(e) => return Err(db_error(e)),
        }
        match db.query_row("PRAGMA journal_mode = WAL", [], |row| {
            row.get::<_, String>(0)
        }) {
            Ok(_) => break,
            Err(e) if is_busy(&e) && std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => return Err(db_error(e)),
        }
    }
    db.execute_batch("PRAGMA synchronous = NORMAL;")
        .map_err(db_error)
}

// Every write takes the write lock when it begins. A read that turns into a
// write later fails at once when another search holds the lock, and the
// busy timeout does not cover that case. A symlink in place of the index
// could point the schema reset at another database, so SQLite refuses one.
// SQLite refuses a symlink anywhere in the path, so the root is resolved
// first: on macOS the temporary folders sit under the /var symlink. The
// prefix indexes for one to three letters keep a short query typed into the
// search box from walking every term in the index.
pub(crate) fn open(home: &Home) -> Result<Connection> {
    open_file(&std::fs::canonicalize(&home.root)?.join(INDEX))
}

fn open_file(path: &std::path::Path) -> Result<Connection> {
    let flags = OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let mut db = Connection::open_with_flags(path, flags).map_err(db_error)?;
    db.busy_timeout(Duration::from_secs(15)).map_err(db_error)?;
    enable_wal(&db)?;
    let version: i64 = db
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(db_error)?;
    if version != SCHEMA {
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let version: i64 = tx
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(db_error)?;
        if version != SCHEMA {
            tx.execute_batch(&format!(
                "DROP TABLE IF EXISTS docs;
                 DROP TABLE IF EXISTS files;
                 DROP TABLE IF EXISTS doc_rows;
                 DROP TABLE IF EXISTS catalog_state;
                 DROP TABLE IF EXISTS doc_tags;
                 DROP TABLE IF EXISTS doc_unread;
                 DROP TABLE IF EXISTS doc_revisions;
                 CREATE VIRTUAL TABLE docs USING fts5(
                     path UNINDEXED, project UNINDEXED, name, title, kind, status, body,
                     projects, disposition UNINDEXED, work UNINDEXED, tags,
                     tokenize = 'unicode61 remove_diacritics 2',
                     prefix = '1 2 3'
                 );
                 CREATE TABLE files (
                     path TEXT PRIMARY KEY,
                     mtime INTEGER,
                     ctime INTEGER,
                     size INTEGER,
                     doc_rowid INTEGER
                 );
                 CREATE TABLE doc_rows (
                     folder TEXT PRIMARY KEY,
                     project TEXT,
                     name TEXT NOT NULL,
                     title TEXT NOT NULL,
                     kind TEXT NOT NULL,
                     status TEXT NOT NULL,
                     disposition TEXT NOT NULL,
                     work TEXT NOT NULL,
                     projects TEXT NOT NULL,
                     open INTEGER NOT NULL,
                     waiting INTEGER NOT NULL,
                     asked INTEGER NOT NULL,
                     unanswered INTEGER NOT NULL,
                     changed_at INTEGER NOT NULL,
                     revision TEXT NOT NULL,
                     place TEXT NOT NULL,
                     tags TEXT NOT NULL
                 );
                 CREATE TABLE doc_tags (
                     folder TEXT NOT NULL,
                     project TEXT,
                     tag TEXT NOT NULL,
                     PRIMARY KEY (folder, tag)
                 );
                 CREATE TABLE doc_unread (
                     folder TEXT PRIMARY KEY,
                     project TEXT,
                     why TEXT NOT NULL
                 );
                 CREATE INDEX doc_tags_tag ON doc_tags(tag, project);
                 CREATE INDEX doc_rows_newest ON doc_rows(changed_at DESC, place);
                 CREATE INDEX doc_rows_project ON doc_rows(project, changed_at DESC, place);
                 CREATE INDEX doc_rows_needs ON doc_rows(changed_at)
                     WHERE status = 'awaiting_approval' OR waiting > 0;
                 CREATE TABLE catalog_state (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE doc_revisions (
                     path TEXT NOT NULL,
                     seq INTEGER NOT NULL,
                     commit_id TEXT NOT NULL,
                     at INTEGER NOT NULL,
                     subject TEXT NOT NULL,
                     PRIMARY KEY (path, seq)
                 ) WITHOUT ROWID;
                 PRAGMA user_version = {SCHEMA};"
            ))
            .map_err(db_error)?;
        }
        tx.commit().map_err(db_error)?;
    }
    Ok(db)
}

type FileStamp = (i64, i64, i64);

// A doc folder, or a whole docs folder, that could not be read in full.
struct Lost {
    folder: String,
    project: Option<String>,
    why: String,
}

impl Lost {
    fn of(
        home: &Home,
        project: Option<String>,
        folder: &std::path::Path,
        why: &dyn std::fmt::Display,
    ) -> Lost {
        Lost {
            folder: under_root(home, folder),
            project,
            why: format!("{}: {why}", folder.display()),
        }
    }
}

fn scope_dir(home: &Home, scope: Scope) -> std::path::PathBuf {
    match scope {
        Scope::Project(p) => home.project(p).join("docs"),
        Scope::User => home.user().join("docs"),
    }
}

fn under_root(home: &Home, path: &std::path::Path) -> String {
    path.strip_prefix(&home.root)
        .unwrap_or(path)
        .to_string_lossy()
        .to_string()
}

struct Current {
    project: Option<String>,
    name: String,
    path: std::path::PathBuf,
    stamp: FileStamp,
}

struct IndexedEntry {
    stamp: FileStamp,
    doc_rowid: Option<i64>,
}

fn file_stamp(meta: &std::fs::Metadata) -> FileStamp {
    use std::os::unix::fs::MetadataExt;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0);
    let ctime = meta
        .ctime()
        .saturating_mul(1_000_000_000)
        .saturating_add(meta.ctime_nsec());
    (mtime, ctime, meta.len() as i64)
}

// In seconds since the epoch, for a doc that no commit dates.
fn changed_on_disk(stamp: FileStamp) -> i64 {
    stamp.0 / 1_000_000_000
}

// The docs by the path of their file, each with its stamp as the listing saw
// it. Nothing after this looks at a file again but the one read of its text.
struct Scan {
    docs: HashMap<String, Current>,
    // The doc folders that cannot be looked into and the docs folders that
    // cannot be listed, whose docs are left out.
    lost: Vec<Lost>,
    // Why the first of those docs folders cannot be listed.
    unlisted: Option<Error>,
}

fn scan_current(home: &Home) -> Result<Scan> {
    let mut scan = Scan {
        docs: HashMap::new(),
        lost: Vec::new(),
        unlisted: None,
    };
    let mut scopes: Vec<Option<String>> = vec![None];
    scopes.extend(docs::projects(home)?.into_iter().map(Some));
    for project in scopes {
        let scope = match &project {
            Some(p) => Scope::Project(p),
            None => Scope::User,
        };
        let files = match docs::doc_files(home, scope) {
            Ok(files) => files,
            Err(e) => {
                let dir = scope_dir(home, scope);
                scan.lost.push(Lost::of(home, project.clone(), &dir, &e));
                scan.unlisted.get_or_insert(e);
                continue;
            }
        };
        for (path, why) in &files.unreadable {
            scan.lost.push(Lost::of(home, project.clone(), path, why));
        }
        for file in files.items {
            let doc = Current {
                project: project.clone(),
                name: file.name,
                stamp: file_stamp(&file.stat),
                path: file.path,
            };
            scan.docs.insert(under_root(home, &doc.path), doc);
        }
    }
    Ok(scan)
}

fn read_indexed(conn: &Connection) -> Result<HashMap<String, IndexedEntry>> {
    let mut statement = conn
        .prepare("SELECT path, mtime, ctime, size, doc_rowid FROM files")
        .map_err(db_error)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                IndexedEntry {
                    stamp: (row.get(1)?, row.get(2)?, row.get(3)?),
                    doc_rowid: row.get(4)?,
                },
            ))
        })
        .map_err(db_error)?;
    rows.collect::<rusqlite::Result<_>>().map_err(db_error)
}

fn up_to_date(
    current: &HashMap<String, Current>,
    indexed: &HashMap<String, IndexedEntry>,
    kept: &HashSet<String>,
) -> bool {
    let same = |(path, doc): (&String, &Current)| {
        indexed
            .get(path.as_str())
            .is_some_and(|e| e.stamp == doc.stamp)
    };
    current.iter().all(same)
        && indexed
            .keys()
            .all(|path| current.contains_key(path) || within(kept, path))
}

// The docs of a store that a search is to cover, and the doc folders among
// them that cannot be looked into. A docs folder that cannot be listed is an
// error.
fn scan_whole(home: &Home) -> Result<(HashMap<String, Current>, HashSet<String>)> {
    let scan = scan_current(home)?;
    match scan.unlisted {
        Some(e) => Err(e),
        None => Ok((scan.docs, scan.lost.into_iter().map(|l| l.folder).collect())),
    }
}

// A doc is read again only when its size or change time differs from the
// index, so a search after a pull sees every changed doc and reads no other.
// A clean check skips the write lock altogether; when anything differs, the
// scan runs again under the write lock so a concurrent writer is never lost.
fn refresh(home: &Home, db: &mut Connection) -> Result<()> {
    let (current, kept) = scan_whole(home)?;
    if up_to_date(&current, &read_indexed(db)?, &kept) {
        return Ok(());
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error)?;
    let (current, kept) = scan_whole(home)?;
    let indexed = read_indexed(&tx)?;
    forget_gone(&tx, &indexed, &current, &kept)?;
    for (path, doc) in &current {
        let old = indexed.get(path);
        if old.is_some_and(|e| e.stamp == doc.stamp) {
            continue;
        }
        match std::fs::read_to_string(&doc.path) {
            Ok(text) => put_text(&tx, path, doc, old, Some(&text))?,
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                put_text(&tx, path, doc, old, None)?
            }
            // Its old stamp stays too, so the next search reads it again.
            Err(_) => {}
        }
    }
    tx.commit().map_err(db_error)
}

// Whether `path` is one of these folders or inside one.
fn within(folders: &HashSet<String>, path: &str) -> bool {
    std::path::Path::new(path)
        .ancestors()
        .any(|p| p.to_str().is_some_and(|p| folders.contains(p)))
}

// Takes out the search text of the docs that are gone. What is known of the
// docs in the `kept` folders stays, since they cannot be read now.
fn forget_gone(
    tx: &rusqlite::Transaction,
    indexed: &HashMap<String, IndexedEntry>,
    current: &HashMap<String, Current>,
    kept: &HashSet<String>,
) -> Result<()> {
    for (path, entry) in indexed {
        if !current.contains_key(path) && !within(kept, path) {
            forget(tx, path, entry.doc_rowid)?;
        }
    }
    Ok(())
}

// Puts a doc's text in the search index in place of the `old` one. A file
// that holds no text has only its stamp there.
fn put_text(
    tx: &rusqlite::Transaction,
    path: &str,
    doc: &Current,
    old: Option<&IndexedEntry>,
    text: Option<&str>,
) -> Result<()> {
    if let Some(old) = old {
        forget(tx, path, old.doc_rowid)?;
    }
    let doc_rowid = text
        .map(|text| insert_text(tx, path, doc.project.as_deref(), &doc.name, &doc.path, text))
        .transpose()?;
    tx.execute(
        "INSERT INTO files (path, mtime, ctime, size, doc_rowid) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![path, doc.stamp.0, doc.stamp.1, doc.stamp.2, doc_rowid],
    )
    .map_err(db_error)?;
    Ok(())
}

// One doc's row in the full-text table, from its text.
fn insert_text(
    tx: &rusqlite::Transaction,
    path: &str,
    project: Option<&str>,
    name: &str,
    file: &std::path::Path,
    text: &str,
) -> Result<i64> {
    let meta = docs::frontmatter(text);
    let parsed = Doc {
        name: name.to_string(),
        path: file.to_path_buf(),
        meta: meta.clone(),
    };
    let title = parsed.title();
    let mut projects = docs::linked_projects(&parsed);
    projects.extend(project.map(str::to_string));
    let field = |k: &str| {
        meta.get(k)
            .map(|v| v.trim().to_string())
            .unwrap_or_default()
    };
    tx.execute(
        "INSERT INTO docs (path, project, name, title, kind, status, body, projects, disposition, \
         work, tags) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            path,
            project,
            name,
            title,
            field("type"),
            field("status"),
            docs::body(text),
            projects.join(" "),
            field("disposition"),
            field("work"),
            tags_of(text).join(" ")
        ],
    )
    .map_err(db_error)?;
    Ok(tx.last_insert_rowid())
}

// A doc's tags as its text names them, each made into a tag name; one that
// cannot be a tag is left out.
fn tags_of(text: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for tag in crate::tags::doc_tags(text) {
        if let Ok(tag) = crate::tags::normalize(&tag)
            && !tags.contains(&tag)
        {
            tags.push(tag);
        }
    }
    tags
}

fn forget(tx: &rusqlite::Transaction, path: &str, doc_rowid: Option<i64>) -> Result<()> {
    if let Some(rowid) = doc_rowid {
        tx.execute("DELETE FROM docs WHERE rowid = ?1", [rowid])
            .map_err(db_error)?;
    }
    tx.execute("DELETE FROM files WHERE path = ?1", [path])
        .map_err(db_error)?;
    Ok(())
}

// The catalog: one row per doc, kept in the same database as the index,
// so an ag server lists its docs without reading them. It is derived from
// the doc folders and their history like the rest of the index, and a
// write updates a doc's row and its search row in one transaction.

/// One doc as the catalog holds it: what the inbox, the project pages and
/// the doc list show, read without opening the doc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocRow {
    pub project: Option<String>,
    pub name: String,
    pub title: String,
    pub kind: String,
    pub status: String,
    /// Where the work the doc describes stands: a value of `docs::WORK`.
    pub work: String,
    pub disposition: String,
    /// The projects a user doc names in its `projects:` field.
    pub projects: Vec<String>,
    /// Comment threads still open, and those waiting on the owner.
    pub open: usize,
    pub waiting: usize,
    /// The questions its text asks, and those with no answer yet.
    pub asked: usize,
    pub unanswered: usize,
    /// Seconds since the epoch: the last commit that touched the doc's
    /// folder, or the time of the write that the server indexed.
    pub changed_at: i64,
    /// The SHA-256 of the doc's text, as a write names it.
    pub revision: String,
    /// The tags its `tags:` line names.
    pub tags: Vec<String>,
}

impl DocRow {
    pub fn is_finished(&self) -> bool {
        docs::is_finished(&self.status, &self.work, &self.disposition)
    }

    pub fn url(&self) -> String {
        match &self.project {
            Some(p) => format!("/p/{p}/docs/{}", self.name),
            None => format!("/u/docs/{}", self.name),
        }
    }

    /// Where the doc sits in a list that runs newest first.
    pub fn cursor(&self) -> Cursor {
        Cursor::of(self.project.as_deref(), &self.name, self.changed_at)
    }

    fn place(&self) -> String {
        place(self.project.as_deref(), &self.name)
    }
}

/// What a rebuild found: how many docs it listed, and what it could not read.
#[derive(Debug, Default)]
pub struct Rebuilt {
    pub docs: usize,
    pub unreadable: Vec<String>,
}

const READY: &str = "ready";

/// Walks every doc once: brings the search index up to date and writes
/// every catalog row again. An ag server runs it at its start and on
/// `ag server reindex`, for files changed by hand. Of what it cannot read it
/// keeps the rows it has, and marks them so a list can say that it may be
/// incomplete.
pub fn rebuild(home: &Home) -> Result<Rebuilt> {
    rebuild_with(home, docs::read_file)
}

/// A rebuild that reads the text of each doc with `read`: once, after every
/// doc is listed.
//
// The docs are read under the write lock. A write changes the files and the
// history first and then indexes, so one that this misses comes after it.
pub fn rebuild_with(
    home: &Home,
    mut read: impl FnMut(&std::path::Path) -> Result<String>,
) -> Result<Rebuilt> {
    let unread_history = revisions::update(home).err();
    let mut db = open(home)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error)?;
    let started = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let mut out = Rebuilt::default();
    if let Some(e) = unread_history {
        out.unreadable
            .push(format!("the revisions of the docs: {e}"));
    }
    let times = match docs::commit_times(home) {
        Ok(times) => times,
        Err(e) => {
            out.unreadable.push(format!(
                "the history, so change times come from the files: {e}"
            ));
            HashMap::new()
        }
    };
    let Scan {
        docs: current,
        mut lost,
        ..
    } = scan_current(home)?;
    let mut kept: HashSet<String> = lost.iter().map(|l| l.folder.clone()).collect();
    let known = known_folders(&tx)?;
    let indexed = read_indexed(&tx)?;
    forget_gone(&tx, &indexed, &current, &kept)?;
    let mut rows = Vec::new();
    for (path, file) in &current {
        let folder = under_root(home, file.path.parent().unwrap_or(&file.path));
        let mut unread = Vec::new();
        let text = match read(&file.path) {
            Ok(text) => {
                let old = indexed.get(path);
                if old.is_none_or(|e| e.stamp != file.stamp || e.doc_rowid.is_none()) {
                    put_text(&tx, path, file, old, Some(&text))?;
                }
                Some(text)
            }
            Err(e) => {
                unread.push(format!("{}: {e}", file.path.display()));
                None
            }
        };
        if text.is_none() && known.contains(&folder) {
            kept.insert(folder.clone());
        } else {
            let doc = Doc {
                name: file.name.clone(),
                path: file.path.clone(),
                meta: docs::frontmatter(text.as_deref().unwrap_or_default()),
            };
            let at = times.get(&folder).copied();
            let at = at.unwrap_or_else(|| changed_on_disk(file.stamp));
            let row = row_of(file.project.clone(), &doc, text.as_deref(), at, &mut unread);
            rows.push((folder.clone(), row));
        }
        if !unread.is_empty() {
            lost.push(Lost {
                folder,
                project: file.project.clone(),
                why: unread.join("; "),
            });
        }
    }
    lost.sort_by(|a, b| a.folder.cmp(&b.folder));
    out.unreadable.extend(lost.iter().map(|l| l.why.clone()));
    for folder in known.iter().filter(|f| !within(&kept, f)) {
        for table in ["doc_rows", "doc_tags"] {
            tx.prepare_cached(&format!("DELETE FROM {table} WHERE folder = ?1"))
                .and_then(|mut s| s.execute([folder]))
                .map_err(db_error)?;
        }
    }
    tx.execute("DELETE FROM doc_unread", []).map_err(db_error)?;
    for (folder, row) in &rows {
        put_row(&tx, folder, row)?;
    }
    for lost in &lost {
        put_unread(&tx, lost)?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO catalog_state (key, value) VALUES ('catalog', ?1), \
         ('built_at', ?2)",
        [READY, &started.to_string()],
    )
    .map_err(db_error)?;
    tx.commit().map_err(db_error)?;
    out.docs = rows.len();
    Ok(out)
}

// The folders that have a row.
fn known_folders(tx: &rusqlite::Transaction) -> Result<HashSet<String>> {
    let mut statement = tx
        .prepare("SELECT folder FROM doc_rows")
        .map_err(db_error)?;
    let folders = statement
        .query_map([], |row| row.get(0))
        .map_err(db_error)?;
    folders.collect::<rusqlite::Result<_>>().map_err(db_error)
}

/// After a write under the data folder: when `path` is inside a doc's
/// folder (its text, comments or files), that doc's search row and catalog
/// row are made again, with the change time of now. A doc that is gone
/// loses both. One that cannot be read in full is kept in the catalog as
/// such until a later write or a rebuild reads it. Returns false for a path
/// that is in no doc.
pub fn index_written(home: &Home, path: &std::path::Path) -> Result<bool> {
    let Some((folder, project, name)) = written_doc(home, path) else {
        return Ok(false);
    };
    let now = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    index_doc(home, project.as_deref(), &name, &folder, now)?;
    Ok(true)
}

/// The doc whose folder holds `path`: its folder under the root, its
/// project and its name.
pub fn written_doc(
    home: &Home,
    path: &std::path::Path,
) -> Option<(String, Option<String>, String)> {
    let folder = docs::doc_folder_key(&under_root(home, path))?.to_string();
    let (project, name) = split_folder(&folder)?;
    Some((folder, project, name))
}

fn index_doc(home: &Home, project: Option<&str>, name: &str, folder: &str, at: i64) -> Result<()> {
    let scope = match project {
        Some(p) => Scope::Project(p),
        None => Scope::User,
    };
    let mut db = open(home)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error)?;
    // Read under the lock, so the last to index a doc has its last text.
    let found = match docs::find_read(home, scope, name) {
        Ok(found) => Some(found),
        Err(e) if e.kind() == crate::ErrorKind::NotFound => None,
        // Its row stays as it was, which may no longer be so.
        Err(e) => {
            let lost = Lost {
                folder: folder.to_string(),
                project: project.map(str::to_string),
                why: e.to_string(),
            };
            put_unread(&tx, &lost)?;
            return tx.commit().map_err(db_error);
        }
    };
    let mut folders = vec![folder.to_string()];
    if let Some(found) = &found {
        let stored = folder_of(home, &found.doc);
        if !folders.contains(&stored) {
            folders.push(stored);
        }
    }
    for folder in &folders {
        let file = format!("{folder}/{}", docs::INDEX);
        let rowid: Option<Option<i64>> = tx
            .query_row(
                "SELECT doc_rowid FROM files WHERE path = ?1",
                [&file],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if let Some(rowid) = rowid {
            forget(&tx, &file, rowid)?;
        }
        tx.execute("DELETE FROM doc_rows WHERE folder = ?1", [folder])
            .map_err(db_error)?;
        tx.execute("DELETE FROM doc_tags WHERE folder = ?1", [folder])
            .map_err(db_error)?;
        tx.execute("DELETE FROM doc_unread WHERE folder = ?1", [folder])
            .map_err(db_error)?;
    }
    if let Some(docs::Found { doc, text, stat }) = found {
        let folder = folder_of(home, &doc);
        let file = format!("{folder}/{}", docs::INDEX);
        let (project, _) = docs::stored_names(home, &doc);
        let current = Current {
            project: project.clone(),
            name: doc.name.clone(),
            path: doc.path.clone(),
            stamp: file_stamp(&stat),
        };
        put_text(&tx, &file, &current, None, Some(&text))?;
        let mut unread = Vec::new();
        let row = row_of(project, &doc, Some(&text), at, &mut unread);
        put_row(&tx, &folder, &row)?;
        if !unread.is_empty() {
            let lost = Lost {
                folder,
                project: row.project,
                why: unread.join("; "),
            };
            put_unread(&tx, &lost)?;
        }
    }
    tx.commit().map_err(db_error)
}

/// Whether a rebuild has filled the catalog since the index was made.
pub fn is_built(home: &Home) -> Result<bool> {
    let db = open(home)?;
    let value: Option<String> = db
        .query_row(
            "SELECT value FROM catalog_state WHERE key = 'catalog'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_error)?;
    Ok(value.as_deref() == Some(READY))
}

/// Every catalog row, of every project and of the user docs.
pub fn all_rows(home: &Home) -> Result<Vec<DocRow>> {
    let db = open(home)?;
    select_rows(&db, "", [])
}

/// One doc's catalog row, if the catalog has it.
pub fn row(home: &Home, scope: Scope, name: &str) -> Result<Option<DocRow>> {
    let db = open(home)?;
    let (sql, project) = match scope {
        Scope::Project(p) => ("WHERE project = ?1 AND name = ?2", Some(p)),
        Scope::User => ("WHERE project IS NULL AND ?1 IS NULL AND name = ?2", None),
    };
    Ok(select_rows(&db, sql, params![project, name])?
        .into_iter()
        .next())
}

/// The row of one doc of a project made from its files, for a doc that was
/// put there by hand and that the catalog does not have yet, under its name
/// as stored, which a disk may also open in another case.
pub fn read_row(home: &Home, project: &str, name: &str) -> Result<DocRow> {
    let docs::Found { doc, text, stat } = docs::find_read(home, Scope::Project(project), name)?;
    let at = changed_on_disk(file_stamp(&stat));
    let mut unread = Vec::new();
    let project = Some(project.to_string());
    let mut row = row_of(project, &doc, Some(&text), at, &mut unread);
    row.name = docs::stored_names(home, &doc).1;
    match unread.is_empty() {
        true => Ok(row),
        false => Err(Error::new(unread.join("; "))),
    }
}

fn select_rows(db: &Connection, filter: &str, args: impl rusqlite::Params) -> Result<Vec<DocRow>> {
    let mut statement = db
        .prepare(&format!(
            "SELECT {ROW_COLUMNS} FROM doc_rows {filter} ORDER BY changed_at DESC, name"
        ))
        .map_err(db_error)?;
    let rows = statement.query_map(args, doc_row).map_err(db_error)?;
    rows.collect::<rusqlite::Result<_>>().map_err(db_error)
}

const ROW_COLUMNS: &str = "project, name, title, kind, status, disposition, projects, open, \
     waiting, changed_at, revision, work, tags, asked, unanswered";

// One catalog row, from a query that selects `ROW_COLUMNS` first.
fn doc_row(row: &rusqlite::Row) -> rusqlite::Result<DocRow> {
    let projects: String = row.get(6)?;
    Ok(DocRow {
        project: row.get(0)?,
        name: row.get(1)?,
        title: row.get(2)?,
        kind: row.get(3)?,
        status: row.get(4)?,
        disposition: row.get(5)?,
        projects: projects
            .split('\n')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect(),
        open: row.get::<_, i64>(7)? as usize,
        waiting: row.get::<_, i64>(8)? as usize,
        asked: row.get::<_, i64>(13)? as usize,
        unanswered: row.get::<_, i64>(14)? as usize,
        changed_at: row.get(9)?,
        revision: row.get(10)?,
        work: row.get(11)?,
        tags: row
            .get::<_, String>(12)?
            .split_whitespace()
            .map(str::to_string)
            .collect(),
    })
}

fn put_unread(tx: &rusqlite::Transaction, lost: &Lost) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO doc_unread (folder, project, why) VALUES (?1, ?2, ?3)",
        params![lost.folder, lost.project, lost.why],
    )
    .map_err(db_error)?;
    Ok(())
}

fn put_row(tx: &rusqlite::Transaction, folder: &str, row: &DocRow) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO doc_rows (folder, project, name, title, kind, status, \
         disposition, projects, open, waiting, changed_at, revision, place, work, tags, \
         asked, unanswered) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![
            folder,
            row.project,
            row.name,
            row.title,
            row.kind,
            row.status,
            row.disposition,
            row.projects.join("\n"),
            row.open as i64,
            row.waiting as i64,
            row.changed_at,
            row.revision,
            row.place(),
            row.work,
            row.tags.join(" "),
            row.asked as i64,
            row.unanswered as i64
        ],
    )
    .map_err(db_error)?;
    tx.execute("DELETE FROM doc_tags WHERE folder = ?1", [folder])
        .map_err(db_error)?;
    for tag in &row.tags {
        tx.execute(
            "INSERT OR IGNORE INTO doc_tags (folder, project, tag) VALUES (?1, ?2, ?3)",
            params![folder, row.project, tag],
        )
        .map_err(db_error)?;
    }
    Ok(())
}

/// How many docs carry each tag, by project: `None` for the user docs.
pub fn tag_counts(home: &Home) -> Result<Vec<(Option<String>, String, usize)>> {
    let db = open(home)?;
    let mut statement = db
        .prepare("SELECT project, tag, count(*) FROM doc_tags GROUP BY project, tag")
        .map_err(db_error)?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? as usize))
        })
        .map_err(db_error)?;
    rows.collect::<rusqlite::Result<_>>().map_err(db_error)
}

// A doc's row from its `text`, or from its name alone when nobody could read
// it, which leaves the revision empty.
fn row_of(
    project: Option<String>,
    doc: &Doc,
    text: Option<&str>,
    at: i64,
    unread: &mut Vec<String>,
) -> DocRow {
    let field = |k: &str| {
        doc.meta
            .get(k)
            .map(|v| v.trim().to_string())
            .unwrap_or_default()
    };
    let (revision, tags, questions) = match text {
        Some(text) => (
            docs::revision(text),
            tags_of(text),
            docs::document_questions(text).blocks,
        ),
        None => Default::default(),
    };
    let (open, waiting, unanswered) = match crate::comments::load(&doc.comments_dir()) {
        Ok(loaded) => {
            unread.extend(loaded.unreadable);
            (
                loaded.threads.iter().filter(|t| t.is_open()).count(),
                loaded.threads.iter().filter(|t| t.waits_on_owner()).count(),
                questions
                    .iter()
                    .filter(|q| !loaded.questions.iter().any(|a| a.question == q.key))
                    .count(),
            )
        }
        Err(e) => {
            unread.push(format!("comments of {}: {e}", doc.name));
            (0, 0, questions.len())
        }
    };
    DocRow {
        project,
        name: doc.name.clone(),
        title: doc.title(),
        kind: field("type"),
        status: field("status"),
        work: field("work"),
        disposition: field("disposition"),
        projects: docs::linked_projects(doc),
        open,
        waiting,
        asked: questions.len(),
        unanswered,
        changed_at: at,
        revision,
        tags,
    }
}

fn folder_of(home: &Home, doc: &Doc) -> String {
    under_root(home, doc.dir())
}

// "projects/<p>/docs/<name>" or "user/docs/<name>".
fn split_folder(folder: &str) -> Option<(Option<String>, String)> {
    if let Some(name) = folder.strip_prefix("user/docs/") {
        return Some((None, name.to_string()));
    }
    let rest = folder.strip_prefix("projects/")?;
    let (project, rest) = rest.split_once('/')?;
    let name = rest.strip_prefix("docs/")?;
    Some((Some(project.to_string()), name.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_letters_and_digits_reach_the_query() {
        assert_eq!(fts_query("zeb"), Some("\"zeb\"*".to_string()));
        assert_eq!(
            fts_query("a\" OR (NEAR*"),
            Some("\"a\"* \"OR\"* \"NEAR\"*".to_string())
        );
        assert_eq!(fts_query(" -* "), None);
    }

    #[test]
    fn a_snippet_splits_into_marked_and_plain_text() {
        let parts = segments("the \u{1}zebra\u{2} crossing");
        let shown: Vec<(&str, bool)> = parts.iter().map(|s| (s.text.as_str(), s.matched)).collect();
        assert_eq!(
            shown,
            vec![("the ", false), ("zebra", true), (" crossing", false)]
        );
    }

    #[test]
    fn open_enables_wal_and_tracks_unreadable_stamps_and_rowid_deletes() {
        let root = std::env::temp_dir().join(format!(
            "a3t-search-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let good = root.join("projects/alpha/docs/good/index.md");
        let bad = root.join("projects/alpha/docs/bad/index.md");
        std::fs::create_dir_all(good.parent().unwrap()).unwrap();
        std::fs::create_dir_all(bad.parent().unwrap()).unwrap();
        std::fs::write(&good, "# Good\n\nThe zebra runs.\n").unwrap();
        std::fs::write(&bad, [0xff, 0xfe, 0x00]).unwrap();
        let home = Home { root: root.clone() };

        let hits = search(&home, "zebra", 10, &Filter::everything()).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "good");

        let db = open(&home).unwrap();
        let journal: String = db
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_eq!(journal.to_ascii_lowercase(), "wal");

        let (current, kept) = scan_whole(&home).unwrap();
        let indexed = read_indexed(&db).unwrap();
        assert!(
            up_to_date(&current, &indexed, &kept),
            "unreadable doc stamp must be recorded so subsequent searches skip re-indexing"
        );
        let bad_entry = indexed
            .get("projects/alpha/docs/bad/index.md")
            .expect("bad doc recorded in files");
        assert!(bad_entry.doc_rowid.is_none());
        let good_entry = indexed
            .get("projects/alpha/docs/good/index.md")
            .expect("good doc recorded in files");
        assert!(good_entry.doc_rowid.is_some());
        drop(db);

        std::fs::write(&bad, "# Fixed\n\nThe giraffe arrives.\n").unwrap();
        std::fs::write(&good, "# Good\n\nThe lion replaces it.\n").unwrap();
        assert!(
            search(&home, "zebra", 10, &Filter::everything())
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            search(&home, "lion", 10, &Filter::everything())
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            search(&home, "giraffe", 10, &Filter::everything())
                .unwrap()
                .len(),
            1
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_catalog_follows_writes_and_a_rebuild_finds_hand_edits() {
        let root = std::env::temp_dir().join(format!(
            "a3t-search-catalog-{}",
            crate::fs_util::unique_tag()
        ));
        let plan = root.join("projects/alpha/docs/plan/index.md");
        std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
        std::fs::write(
            &plan,
            "---\ntitle: Plan\ntype: plan\n---\n\nThe zebra runs.\n",
        )
        .unwrap();
        let home = Home { root: root.clone() };
        assert!(!is_built(&home).unwrap());

        let rebuilt = rebuild(&home).unwrap();
        assert_eq!(rebuilt.docs, 1);
        assert!(is_built(&home).unwrap());
        let catalog = Catalog::open(&home).unwrap();
        let rows = catalog.scope_rows(Scope::Project("alpha")).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "plan");
        assert_eq!(rows[0].title, "Plan");
        assert_eq!(rows[0].kind, "plan");
        assert!(!rows[0].revision.is_empty());
        assert_eq!(
            search_indexed(&home, "zebra", 10, &Filter::everything())
                .unwrap()
                .len(),
            1
        );

        let notes = root.join("projects/alpha/docs/notes/index.md");
        std::fs::create_dir_all(notes.parent().unwrap()).unwrap();
        std::fs::write(&notes, "# Notes\n\nThe giraffe arrives.\n").unwrap();
        std::fs::write(&plan, "---\ntitle: Plan two\n---\n\nThe lion stays.\n").unwrap();
        assert!(
            search_indexed(&home, "giraffe", 10, &Filter::everything())
                .unwrap()
                .is_empty(),
            "a search on the server reads only the index"
        );
        assert!(index_written(&home, &notes).unwrap());
        assert!(index_written(&home, &plan).unwrap());
        let found = |word: &str| {
            search_indexed(&home, word, 10, &Filter::everything())
                .unwrap()
                .len()
        };
        assert_eq!(found("giraffe"), 1);
        assert_eq!(found("lion"), 1);
        assert_eq!(found("zebra"), 0);
        let titles: Vec<String> = all_rows(&home)
            .unwrap()
            .into_iter()
            .map(|r| r.title)
            .collect();
        assert!(titles.contains(&"Plan two".to_string()), "{titles:?}");
        assert!(titles.contains(&"notes".to_string()), "{titles:?}");

        std::fs::remove_dir_all(notes.parent().unwrap()).unwrap();
        assert!(index_written(&home, &notes).unwrap());
        assert_eq!(found("giraffe"), 0);
        assert!(
            row(&home, Scope::Project("alpha"), "notes")
                .unwrap()
                .is_none()
        );

        std::fs::write(&plan, "---\ntitle: Plan\n---\n\nThe heron waits.\n").unwrap();
        assert_eq!(found("heron"), 0);
        rebuild(&home).unwrap();
        assert_eq!(found("heron"), 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_catalog_counts_the_questions_a_doc_asks_and_those_without_an_answer() {
        let root = std::env::temp_dir().join(format!(
            "a3t-search-questions-{}",
            crate::fs_util::unique_tag()
        ));
        let plan = root.join("projects/alpha/docs/plan/index.md");
        std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
        let ask = |key: &str| {
            format!(":::question mode=single key={key}\nWhich one?\n- [ ] A\n- [ ] B\n:::\n\n")
        };
        std::fs::write(&plan, format!("# Plan\n\n{}{}", ask("one"), ask("two"))).unwrap();
        let home = Home { root: root.clone() };
        rebuild(&home).unwrap();
        let counts = || {
            let row = Catalog::open(&home).unwrap().doc("alpha", "plan").unwrap();
            row.map(|r| (r.asked, r.unanswered))
        };
        assert_eq!(counts(), Some((2, 2)));

        let doc = docs::find(&home, Scope::Project("alpha"), "plan").unwrap();
        crate::comments::answer_question(&doc.comments_dir(), "one", "Ana", vec!["A".into()], "")
            .unwrap();
        assert!(index_written(&home, &doc.comments_dir()).unwrap());
        assert_eq!(counts(), Some((2, 1)));

        std::fs::write(&plan, "# Plan\n\nNo question.\n").unwrap();
        assert!(index_written(&home, &plan).unwrap());
        assert_eq!(counts(), Some((0, 0)));
        assert!(
            Catalog::open(&home)
                .unwrap()
                .doc("alpha", "gone")
                .unwrap()
                .is_none()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    // An index of the version before the question counts, filled, as a
    // server that updates has it.
    #[test]
    fn a_filled_index_of_version_10_gains_the_counts_and_keeps_no_old_row() {
        let root = std::env::temp_dir().join(format!(
            "a3t-search-upgrade-{}",
            crate::fs_util::unique_tag()
        ));
        let docs = root.join("projects/alpha/docs");
        let ask = |key: &str| {
            format!(":::question mode=single key={key}\nWhich one?\n- [ ] A\n- [ ] B\n:::\n\n")
        };
        std::fs::create_dir_all(docs.join("plan")).unwrap();
        let text = format!("# Plan\n\n{}{}", ask("one"), ask("two"));
        std::fs::write(docs.join("plan/index.md"), &text).unwrap();
        crate::comments::answer_question(
            &docs.join("plan/comments"),
            "one",
            "Ana",
            vec!["A".into()],
            "",
        )
        .unwrap();
        let old = Connection::open(root.join(INDEX)).unwrap();
        old.execute_batch(
            "CREATE VIRTUAL TABLE docs USING fts5(
                 path UNINDEXED, project UNINDEXED, name, title, kind, status, body,
                 projects, disposition UNINDEXED, work UNINDEXED, tags,
                 tokenize = 'unicode61 remove_diacritics 2', prefix = '1 2 3'
             );
             CREATE TABLE files (path TEXT PRIMARY KEY, mtime INTEGER, ctime INTEGER,
                 size INTEGER, doc_rowid INTEGER);
             CREATE TABLE doc_rows (folder TEXT PRIMARY KEY, project TEXT, name TEXT NOT NULL,
                 title TEXT NOT NULL, kind TEXT NOT NULL, status TEXT NOT NULL,
                 disposition TEXT NOT NULL, work TEXT NOT NULL, projects TEXT NOT NULL,
                 open INTEGER NOT NULL, waiting INTEGER NOT NULL, changed_at INTEGER NOT NULL,
                 revision TEXT NOT NULL, place TEXT NOT NULL, tags TEXT NOT NULL);
             CREATE TABLE doc_tags (folder TEXT NOT NULL, project TEXT, tag TEXT NOT NULL,
                 PRIMARY KEY (folder, tag));
             CREATE INDEX doc_rows_needs ON doc_rows(changed_at)
                 WHERE status = 'awaiting_approval' OR waiting > 0;
             CREATE TABLE catalog_state (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO doc_rows VALUES
                 ('projects/alpha/docs/plan', 'alpha', 'plan', 'Plan', 'plan', 'draft', '', '',
                  '', 0, 0, 1, 'r1', 'alpha/plan', ''),
                 ('projects/alpha/docs/gone', 'alpha', 'gone', 'Gone', 'plan',
                  'awaiting_approval', '', '', '', 0, 1, 1, 'r2', 'alpha/gone', '');
             INSERT INTO files VALUES ('projects/alpha/docs/gone/index.md', 1, 1, 1, NULL);
             INSERT INTO catalog_state VALUES ('catalog', 'ready');
             PRAGMA user_version = 10;",
        )
        .unwrap();
        drop(old);

        let home = Home { root: root.clone() };
        assert!(!is_built(&home).unwrap(), "an old index is filled again");
        rebuild(&home).unwrap();
        let rows = || -> Vec<(String, usize, usize)> {
            let mut rows: Vec<_> = all_rows(&home)
                .unwrap()
                .into_iter()
                .map(|r| (r.name, r.asked, r.unanswered))
                .collect();
            rows.sort();
            rows
        };
        assert_eq!(rows(), [("plan".to_string(), 2, 1)]);

        // A folder renamed by hand, then both of its paths indexed.
        std::fs::rename(docs.join("plan"), docs.join("renamed")).unwrap();
        assert!(index_written(&home, &docs.join("plan/index.md")).unwrap());
        assert!(index_written(&home, &docs.join("renamed/index.md")).unwrap());
        assert_eq!(rows(), [("renamed".to_string(), 2, 1)]);
        // And one that only a rebuild finds.
        std::fs::rename(docs.join("renamed"), docs.join("again")).unwrap();
        rebuild(&home).unwrap();
        assert_eq!(rows(), [("again".to_string(), 2, 1)]);

        std::fs::remove_dir_all(docs.join("again")).unwrap();
        assert!(index_written(&home, &docs.join("again/index.md")).unwrap());
        assert!(rows().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    // A page puts together what it reads from one catalog, so a write in
    // between must not show in half of it.
    #[test]
    fn one_catalog_shows_one_state_of_the_docs() {
        let root = std::env::temp_dir().join(format!(
            "a3t-search-snapshot-{}",
            crate::fs_util::unique_tag()
        ));
        let plan = root.join("projects/alpha/docs/plan/index.md");
        std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
        std::fs::write(
            &plan,
            "# Plan\n\n:::question mode=single key=one\nWhich one?\n- [ ] A\n- [ ] B\n:::\n",
        )
        .unwrap();
        let home = Home { root: root.clone() };
        rebuild(&home).unwrap();
        let projects = ["alpha".to_string()];
        let needs = |c: &Catalog| c.needs(Listing::Inbox(&projects)).unwrap().len();
        let asked = |c: &Catalog| c.doc("alpha", "plan").unwrap().unwrap().unanswered;

        let before = Catalog::open(&home).unwrap();
        assert_eq!(needs(&before), 0);
        std::fs::write(&plan, "---\nstatus: awaiting_approval\n---\n\nText.\n").unwrap();
        assert!(index_written(&home, &plan).unwrap());
        assert_eq!(asked(&before), 1, "the write is not in this state yet");
        let after = Catalog::open(&home).unwrap();
        assert_eq!((needs(&after), asked(&after)), (1, 0));
        let _ = std::fs::remove_dir_all(&root);
    }

    // Two requests write one doc, and the first waits for its turn to index.
    #[test]
    fn a_doc_is_indexed_as_it_is_when_its_turn_comes() {
        let root =
            std::env::temp_dir().join(format!("a3t-search-turn-{}", crate::fs_util::unique_tag()));
        let plan = root.join("projects/alpha/docs/plan/index.md");
        std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
        std::fs::write(&plan, "---\nstatus: draft\n---\n\nText.\n").unwrap();
        let home = Home { root: root.clone() };
        rebuild(&home).unwrap();
        let other = open(&home).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        std::thread::scope(|threads| {
            let first = threads.spawn(|| index_written(&home, &plan).unwrap());
            std::thread::sleep(Duration::from_millis(300));
            std::fs::write(&plan, "---\nstatus: awaiting_approval\n---\n\nText.\n").unwrap();
            other.execute_batch("COMMIT").unwrap();
            assert!(first.join().unwrap());
        });
        assert_eq!(all_rows(&home).unwrap()[0].status, "awaiting_approval");
        let _ = std::fs::remove_dir_all(&root);
    }

    // A server writes while `ag server reindex` runs beside it.
    #[test]
    fn a_rebuild_never_puts_back_a_doc_that_was_written_meanwhile() {
        let root =
            std::env::temp_dir().join(format!("a3t-search-race-{}", crate::fs_util::unique_tag()));
        let plan = root.join("projects/alpha/docs/plan/index.md");
        std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
        std::fs::write(&plan, "---\nstatus: draft\n---\n\nText.\n").unwrap();
        let home = Home { root: root.clone() };
        rebuild(&home).unwrap();
        std::thread::scope(|threads| {
            let mut write = None;
            rebuild_with(&home, |path| {
                let read = docs::read_file(path);
                let (done, written) = std::sync::mpsc::channel();
                let (home, plan) = (&home, &plan);
                write = Some(threads.spawn(move || {
                    let text = "---\nstatus: awaiting_approval\n---\n\nText.\n";
                    std::fs::write(plan, text).unwrap();
                    assert!(index_written(home, plan).unwrap());
                    let _ = done.send(());
                }));
                // It ends now, or it waits for this rebuild to end.
                let _ = written.recv_timeout(Duration::from_millis(500));
                read
            })
            .unwrap();
            write.unwrap().join().unwrap();
        });
        assert_eq!(all_rows(&home).unwrap()[0].status, "awaiting_approval");
        let _ = std::fs::remove_dir_all(&root);
    }

    fn set_mode(path: &std::path::Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    // A second read would give a doc the status of one read and the revision
    // of another, so a plan that waits would leave the inbox unseen.
    #[test]
    fn a_rebuild_reads_a_doc_once_and_marks_one_whose_read_failed() {
        let root =
            std::env::temp_dir().join(format!("a3t-search-once-{}", crate::fs_util::unique_tag()));
        let docs = root.join("projects/alpha/docs");
        let put = |name: &str| {
            let text = format!("---\nstatus: awaiting_approval\n---\n\nThe {name}flower.\n");
            std::fs::create_dir_all(docs.join(name)).unwrap();
            std::fs::write(docs.join(name).join("index.md"), text).unwrap();
        };
        put("plan");
        let home = Home { root: root.clone() };
        rebuild(&home).unwrap();
        put("fresh");
        put("plan");
        let projects = ["alpha".to_string()];
        let state = || {
            let catalog = Catalog::open(&home).unwrap();
            let list = Listing::Inbox(&projects);
            let needs = catalog.needs(list).unwrap();
            let mut needs: Vec<String> = needs.into_iter().map(|r| r.name).collect();
            needs.sort();
            let unread = catalog.unread(list).unwrap();
            let unread: Vec<String> = unread.into_iter().map(|u| u.folder).collect();
            (needs, unread)
        };
        let found = |word: &str| {
            let hits = search_indexed(&home, word, 10, &Filter::everything()).unwrap();
            hits.len()
        };

        // The first read of each file fails, and any later one would not.
        let mut reads: HashMap<std::path::PathBuf, usize> = HashMap::new();
        rebuild_with(&home, |path| {
            let reads = reads.entry(path.to_path_buf()).or_default();
            *reads += 1;
            if *reads > 1 {
                return docs::read_file(path);
            }
            set_mode(path, 0o000);
            let read = docs::read_file(path);
            set_mode(path, 0o644);
            assert!(read.is_err());
            read
        })
        .unwrap();
        assert_eq!(reads.into_values().collect::<Vec<_>>(), [1, 1]);
        let folder = |name: &str| format!("projects/alpha/docs/{name}");
        assert_eq!(
            state(),
            (
                vec!["plan".to_string()],
                vec![folder("fresh"), folder("plan")]
            )
        );
        assert_eq!((found("planflower"), found("freshflower")), (1, 0));

        rebuild(&home).unwrap();
        let all = vec!["fresh".to_string(), "plan".to_string()];
        assert_eq!(state(), (all, vec![]));
        assert_eq!((found("planflower"), found("freshflower")), (1, 1));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_search_keeps_the_text_of_a_doc_it_cannot_read_and_reads_it_again() {
        let root =
            std::env::temp_dir().join(format!("a3t-search-keep-{}", crate::fs_util::unique_tag()));
        let folder = root.join("projects/alpha/docs/plan");
        let plan = folder.join("index.md");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&plan, "The zebra runs.\n").unwrap();
        let home = Home { root: root.clone() };
        let found = |word: &str| {
            let hits = search(&home, word, 10, &Filter::everything()).unwrap();
            hits.len()
        };
        assert_eq!(found("zebra"), 1);
        for (path, mode) in [(&folder, 0o755), (&plan, 0o644)] {
            set_mode(path, 0o000);
            let kept = found("zebra");
            set_mode(path, mode);
            assert_eq!(kept, 1, "{}", path.display());
        }
        std::fs::write(&plan, "The lion stays.\n").unwrap();
        assert_eq!((found("zebra"), found("lion")), (0, 1));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn concurrent_cold_opens_enable_wal_without_busy_failure() {
        let root = std::env::temp_dir().join(format!(
            "a3t-search-cold-wal-{}",
            crate::fs_util::unique_tag()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let home = Home { root: root.clone() };
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        let db = open(&home).unwrap();
                        let mode: String = db
                            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
                            .unwrap();
                        assert_eq!(mode.to_ascii_lowercase(), "wal");
                    })
                })
                .collect();
            for handle in handles {
                handle.join().unwrap();
            }
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn every_kept_hit_has_its_snippet_and_the_limit_counts_kept_hits() {
        let root = std::env::temp_dir().join(format!(
            "a3t-search-snippets-{}",
            crate::fs_util::unique_tag()
        ));
        for project in ["alpha", "secret"] {
            for n in 0..6 {
                let doc = root.join(format!("projects/{project}/docs/d{n}/index.md"));
                std::fs::create_dir_all(doc.parent().unwrap()).unwrap();
                std::fs::write(&doc, format!("# Doc {n}\n\nA zebra in {project}.\n")).unwrap();
            }
        }
        let home = Home { root: root.clone() };
        let filter = Filter {
            hidden: HashSet::from(["secret".to_string()]),
            ..Filter::everything()
        };
        let hits = search(&home, "zeb", 4, &filter).unwrap();
        assert_eq!(hits.len(), 4);
        for hit in &hits {
            assert_eq!(hit.project.as_deref(), Some("alpha"));
            assert!(
                hit.snippet.iter().any(|s| s.matched && s.text == "zebra"),
                "{hit:?}"
            );
        }
        assert_eq!(search(&home, "zeb", 20, &filter).unwrap().len(), 6);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_tag_in_the_search_keeps_only_docs_that_carry_it() {
        let root =
            std::env::temp_dir().join(format!("a3t-search-tags-{}", crate::fs_util::unique_tag()));
        let docs = [
            ("dock", "tags: [macos, rust]", "The dock hides."),
            ("menu", "tags: [macos]", "The menu bar fills."),
            ("sonoma", "tags: [macos-sonoma]", "The dock on macos."),
            ("plain", "title: Plain", "No tags but the word macos."),
        ];
        for (name, field, body) in docs {
            let doc = root.join(format!("projects/alpha/docs/{name}/index.md"));
            std::fs::create_dir_all(doc.parent().unwrap()).unwrap();
            std::fs::write(&doc, format!("---\n{field}\n---\n# {name}\n\n{body}\n")).unwrap();
        }
        let home = Home { root: root.clone() };
        let names = |text: &str, filter: &Filter| {
            let mut names: Vec<String> = search(&home, text, 20, filter)
                .unwrap()
                .into_iter()
                .map(|hit| hit.name)
                .collect();
            names.sort();
            names
        };
        let all = Filter::everything();
        assert_eq!(names("#macos", &all), ["dock", "menu"]);
        assert_eq!(names("#MacOS #rust", &all), ["dock"]);
        assert_eq!(names("dock #macos", &all), ["dock"]);
        assert_eq!(names("#macos-sonoma", &all), ["sonoma"]);
        assert!(names("#nothing", &all).is_empty());
        let rust = Filter {
            tags: vec!["rust".to_string()],
            ..Filter::everything()
        };
        assert_eq!(names("", &rust), ["dock"]);
        let hit = search(&home, "#rust", 1, &all).unwrap().remove(0);
        assert_eq!(hit.tags, ["macos", "rust"]);
        rebuild(&home).unwrap();
        let catalog = Catalog::open(&home).unwrap();
        let rows = catalog.scope_rows(Scope::Project("alpha")).unwrap();
        let dock = rows.iter().find(|r| r.name == "dock").unwrap();
        assert_eq!(dock.tags, ["macos", "rust"]);
        let mut counts = tag_counts(&home).unwrap();
        counts.sort();
        let alpha = Some("alpha".to_string());
        assert_eq!(
            counts,
            [
                (alpha.clone(), "macos".to_string(), 2),
                (alpha.clone(), "macos-sonoma".to_string(), 1),
                (alpha, "rust".to_string(), 1),
            ]
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
