use crate::docs::{self, Doc, Scope};
use crate::{Error, Home, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, UNIX_EPOCH};

// The index is derived from the doc files and never enters git, so a schema
// change only drops it and builds it again.
const INDEX: &str = "index.sqlite";
const SCHEMA: i64 = 6;
const MARK_OPEN: char = '\u{1}';
const MARK_CLOSE: char = '\u{2}';

#[derive(Debug)]
pub struct Hit {
    pub project: Option<String>,
    pub name: String,
    pub title: String,
    pub kind: String,
    pub status: String,
    pub disposition: String,
    pub url: String,
    pub snippet: Vec<Segment>,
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

/// Which hits a search keeps. The default leaves finished docs out. A named
/// disposition shows the docs that have it, finished or not.
#[derive(Debug, Default)]
pub struct Filter {
    pub kind: Option<String>,
    pub disposition: Option<String>,
    pub all: bool,
    /// Projects whose docs a search leaves out: an ag server's projects
    /// that the person searching may not read.
    pub hidden: HashSet<String>,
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
            && same(&self.kind, &hit.kind)
            && same(&self.disposition, &hit.disposition)
            && (self.all
                || self.disposition.is_some()
                || !docs::is_finished(&hit.status, &hit.disposition))
    }
}

// The filter runs on the ranked rows, so the limit counts only kept hits.
// Ranking reads only the index, but a snippet reads the doc's whole body,
// so snippets are made for the kept hits alone and never for every match.
pub fn search(home: &Home, text: &str, limit: usize, filter: &Filter) -> Result<Vec<Hit>> {
    let Some(query) = fts_query(text) else {
        return Ok(Vec::new());
    };
    let mut db = open(home)?;
    refresh(home, &mut db)?;
    let mut ranked = db
        .prepare(
            "SELECT rowid, project, name, title, kind, status, disposition \
             FROM docs WHERE docs MATCH ?1 \
             ORDER BY bm25(docs, 0.0, 0.0, 4.0, 10.0, 2.0, 2.0, 1.0, 2.0, 0.0)",
        )
        .map_err(db_error)?;
    let rows = ranked
        .query_map(params![query], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })
        .map_err(db_error)?;
    let mut kept = Vec::new();
    for row in rows {
        if kept.len() == limit {
            break;
        }
        let (rowid, project, name, title, kind, status, disposition) = row.map_err(db_error)?;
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
            disposition,
            snippet: Vec::new(),
        };
        if filter.keeps(&hit) {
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

// Each word the user typed must appear, as a word or the start of one. Only
// letters and digits reach FTS5, so no input can change the query's syntax.
fn fts_query(text: &str) -> Option<String> {
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{w}\"*"))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

fn segments(snippet: &str) -> Vec<Segment> {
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

fn db_error(e: rusqlite::Error) -> Error {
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
fn open(home: &Home) -> Result<Connection> {
    let flags = OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let path = std::fs::canonicalize(&home.root)?.join(INDEX);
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
                 CREATE VIRTUAL TABLE docs USING fts5(
                     path UNINDEXED, project UNINDEXED, name, title, kind, status, body,
                     projects, disposition UNINDEXED,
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
                 PRAGMA user_version = {SCHEMA};"
            ))
            .map_err(db_error)?;
        }
        tx.commit().map_err(db_error)?;
    }
    Ok(db)
}

type FileStamp = (i64, i64, i64);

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

fn scan_current(home: &Home) -> Result<HashMap<String, Current>> {
    let mut current: HashMap<String, Current> = HashMap::new();
    let mut scopes: Vec<Option<String>> = vec![None];
    scopes.extend(docs::projects(home)?.into_iter().map(Some));
    for project in scopes {
        let scope = match &project {
            Some(p) => Scope::Project(p),
            None => Scope::User,
        };
        for file in docs::doc_files(home, scope)?.items {
            let Ok(meta) = std::fs::metadata(&file.path) else {
                continue;
            };
            let key = file
                .path
                .strip_prefix(&home.root)
                .unwrap_or(&file.path)
                .display()
                .to_string();
            current.insert(
                key,
                Current {
                    project: project.clone(),
                    name: file.name,
                    path: file.path,
                    stamp: file_stamp(&meta),
                },
            );
        }
    }
    Ok(current)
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

fn up_to_date(current: &HashMap<String, Current>, indexed: &HashMap<String, IndexedEntry>) -> bool {
    current.len() == indexed.len()
        && current
            .iter()
            .all(|(path, doc)| indexed.get(path).is_some_and(|e| e.stamp == doc.stamp))
}

// A doc is read again only when its size or change time differs from the
// index, so a search after a pull sees every changed doc and reads no other.
// A clean check skips the write lock altogether; when anything differs, the
// scan runs again under the write lock so a concurrent writer is never lost.
fn refresh(home: &Home, db: &mut Connection) -> Result<()> {
    let quick_current = scan_current(home)?;
    let quick_indexed = read_indexed(db)?;
    if up_to_date(&quick_current, &quick_indexed) {
        return Ok(());
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error)?;
    let current = scan_current(home)?;
    let indexed = read_indexed(&tx)?;
    let mut unchanged = std::collections::HashSet::with_capacity(indexed.len());
    for (path, entry) in &indexed {
        if current.get(path).is_some_and(|c| c.stamp == entry.stamp) {
            unchanged.insert(path.as_str());
        } else {
            forget(&tx, path, entry.doc_rowid)?;
        }
    }
    for (path, doc) in &current {
        if unchanged.contains(path.as_str()) {
            continue;
        }
        let doc_rowid = match std::fs::read_to_string(&doc.path) {
            Ok(text) => {
                let meta = docs::frontmatter(&text);
                let parsed = Doc {
                    name: doc.name.clone(),
                    path: doc.path.clone(),
                    meta: meta.clone(),
                };
                let title = parsed.title();
                let mut projects = docs::linked_projects(&parsed);
                projects.extend(doc.project.clone());
                let field = |k: &str| {
                    meta.get(k)
                        .map(|v| v.trim().to_string())
                        .unwrap_or_default()
                };
                tx.execute(
                    "INSERT INTO docs (path, project, name, title, kind, status, body, projects, disposition) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        path,
                        doc.project,
                        doc.name,
                        title,
                        field("type"),
                        field("status"),
                        docs::body(&text),
                        projects.join(" "),
                        field("disposition")
                    ],
                )
                .map_err(db_error)?;
                Some(tx.last_insert_rowid())
            }
            Err(_) => None,
        };
        tx.execute(
            "INSERT INTO files (path, mtime, ctime, size, doc_rowid) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![path, doc.stamp.0, doc.stamp.1, doc.stamp.2, doc_rowid],
        )
        .map_err(db_error)?;
    }
    tx.commit().map_err(db_error)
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

        let current = scan_current(&home).unwrap();
        let indexed = read_indexed(&db).unwrap();
        assert!(
            up_to_date(&current, &indexed),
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
}
