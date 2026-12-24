// The server's history: after each write, git records the changed files in
// one commit whose author is who made the change. The repo has no remote;
// it answers "who changed this, and when" and keeps old versions for the
// review rounds that compare them.
//
// The tables below hold the same history in the server's database. Only
// `import` writes them, into a copy of the database, and the server does not
// read them yet.

mod files;
mod import;
mod source;
mod tree;

pub use import::{Report, import, restore};

use super::actor::Actor;
use crate::{Error, Result, git};
use rusqlite::{Connection, OptionalExtension, params};
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Mutex;

// One commit at a time in this process. Another process that commits in the
// same folder meets git's own index lock and fails, as it should.
static TURN: Mutex<()> = Mutex::new(());

pub enum Author<'a> {
    // The server itself, for its own changes such as init and import.
    Server,
    // The server, when it brings docs into a new form: see `commit_times`.
    Migration,
    Actor(&'a Actor),
    // A person who accepted what an agent proposed, such as a change to
    // their note: "claude, started by Ana, on dev, accepted by Ana".
    Accepted { proposer: &'a str, by: &'a Actor },
}

impl Author<'_> {
    fn name(&self) -> String {
        match self {
            Author::Server | Author::Migration => "ag server".to_string(),
            Author::Actor(actor) => actor.to_string(),
            Author::Accepted { proposer, by } => {
                format!("{}, accepted by {}", one_line(proposer), by.person)
            }
        }
    }

    fn trailers(&self) -> String {
        match self {
            Author::Server => String::new(),
            Author::Migration => format!("\n\n{}: doc fields", crate::docs::MIGRATION_TRAILER),
            Author::Actor(actor) => {
                let mut lines = format!("\n\nPerson: {}", actor.person);
                if let Some(seat) = &actor.agent {
                    lines.push_str(&format!(
                        "\nAgent: {}\nMachine: {}\nSession: {}",
                        seat.name, seat.machine, seat.session
                    ));
                }
                lines
            }
            Author::Accepted { proposer, by } => format!(
                "\n\nPerson: {}\nProposed-by: {}",
                by.person,
                one_line(proposer)
            ),
        }
    }
}

// Commits every change in the folder, and returns the commit's id, or None
// when nothing changed.
pub fn commit(root: &Path, author: &Author, subject: &str) -> Result<Option<String>> {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    git::run(root, &["add", "--all"])?;
    if git::succeeds(root, &["diff", "--cached", "--quiet"]) && git::head_exists(root)? {
        return Ok(None);
    }
    let name = author.name();
    let message = format!("{}{}", one_line(subject), author.trailers());
    let env = [
        ("GIT_AUTHOR_NAME", name.as_str()),
        ("GIT_AUTHOR_EMAIL", "ag@server"),
        ("GIT_COMMITTER_NAME", "ag server"),
        ("GIT_COMMITTER_EMAIL", "ag@server"),
    ];
    git::run_with(
        root,
        &[
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "--quiet",
            "--allow-empty",
            "--no-verify",
            "-m",
            &message,
        ],
        &env,
    )?;
    git::head_id(root)
}

// A subject is one line: a path or a name that holds a line break cannot add
// lines that read as trailers.
fn one_line(subject: &str) -> String {
    subject
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

// The mark of a database that holds the history, and the format it holds it
// in. The version number alone cannot say it: an ag from another branch may
// give that number to another step.
const MARK: i32 = i32::from_be_bytes(*b"agh1");

// The server's own history. Every other ref is that of an imported store.
pub const MAIN: &str = "refs/heads/main";

// `texts` holds each version of a file once, under the id git gives its
// bytes, which review rounds and hand-off records name.
//
// `changes` is what one write changed, in the order of `seq`. `ref` is the
// first ref that held it. The changes of one `ref` follow each other without
// a gap: the parent of each is the one before it, and the parent of the
// first is none or a change of another ref. `git` is the commit that an old
// change was, with its trailers and both of its times.
//
// `change_refs` names the last change of each ref, since two imports of one
// store share the changes that both held.
const TABLES: &str = "
CREATE TABLE texts (
    id TEXT PRIMARY KEY,
    size INTEGER NOT NULL,
    packed BLOB NOT NULL
);
CREATE TABLE changes (
    seq INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    ref TEXT NOT NULL,
    parent TEXT REFERENCES changes(id),
    at INTEGER NOT NULL,
    author TEXT NOT NULL,
    subject TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('started', 'done', 'dropped')),
    person_id INTEGER REFERENCES people(id),
    session_id TEXT REFERENCES sessions(id),
    actor TEXT,
    action TEXT,
    target TEXT,
    git BLOB
);
CREATE INDEX changes_ref ON changes(ref, seq);
CREATE TABLE change_files (
    seq INTEGER NOT NULL REFERENCES changes(seq),
    path TEXT NOT NULL,
    before_kind TEXT NOT NULL CHECK (before_kind IN ('absent', 'file', 'link', 'folder')),
    before_text TEXT REFERENCES texts(id),
    before_executable INTEGER NOT NULL CHECK (before_executable IN (0, 1)),
    after_kind TEXT NOT NULL CHECK (after_kind IN ('absent', 'file', 'link', 'folder')),
    after_text TEXT REFERENCES texts(id),
    after_executable INTEGER NOT NULL CHECK (after_executable IN (0, 1)),
    moved_from TEXT,
    PRIMARY KEY (seq, path),
    CHECK ((before_kind IN ('file', 'link')) = (before_text IS NOT NULL)),
    CHECK ((after_kind IN ('file', 'link')) = (after_text IS NOT NULL)),
    CHECK (before_kind = 'file' OR before_executable = 0),
    CHECK (after_kind = 'file' OR after_executable = 0)
) WITHOUT ROWID;
CREATE INDEX change_files_path ON change_files(path, seq);
CREATE TABLE change_refs (
    name TEXT PRIMARY KEY,
    tip TEXT NOT NULL REFERENCES changes(id)
);
";
const TABLE_NAMES: [&str; 4] = ["texts", "changes", "change_files", "change_refs"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File { executable: bool },
    // A symbolic link, whose text is the path it leads to.
    Link,
}

// A file as the history holds it: `text` is the id of its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    pub text: String,
}

// One change of a path, under the name the path had then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub change: String,
    pub at: i64,
    pub author: String,
    pub subject: String,
    pub path: String,
}

// A row of `changes`. An event of its own comes with the writes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Change {
    id: String,
    name: String,
    parent: Option<String>,
    at: i64,
    author: String,
    subject: String,
    git: Option<Vec<u8>>,
}

// A change with its place in the order. `touched` says that it is not as an
// import leaves one: it has another state than done, or a log event.
#[derive(Debug)]
struct Row {
    seq: i64,
    change: Change,
    touched: bool,
}

fn sql(e: rusqlite::Error) -> Error {
    Error::new(format!("the history in the server database: {e}"))
}

// The id git gives a file of these bytes.
pub fn text_id(bytes: &[u8]) -> String {
    object_id("blob", bytes)
}

fn object_id(kind: &str, bytes: &[u8]) -> String {
    let mut hash = Sha1::new();
    hash.update(format!("{kind} {}\0", bytes.len()));
    hash.update(bytes);
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn new_change_id() -> Result<String> {
    let mut bytes = [0u8; 20];
    getrandom::fill(&mut bytes)
        .map_err(|e| Error::new(format!("cannot read random bytes for a change id: {e}")))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

// Whether the database holds a history. One in a format that this ag does
// not know is an error.
pub(super) fn is_marked(conn: &Connection) -> Result<bool> {
    let mark: i32 = conn
        .pragma_query_value(None, "application_id", |row| row.get(0))
        .map_err(sql)?;
    match mark {
        0 => Ok(false),
        MARK => Ok(true),
        other => Err(Error::new(format!(
            "the server database holds a history in a format this ag does not know ({other:#010x}): update ag"
        ))),
    }
}

fn setting(conn: &Connection, key: &str) -> Result<Option<String>> {
    conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
        r.get(0)
    })
    .optional()
    .map_err(sql)
}

// The history in a server database.
pub struct History<'a> {
    conn: &'a Connection,
}

impl<'a> History<'a> {
    // Makes the tables, and marks the database as version `version`.
    fn create(conn: &'a Connection, version: i64) -> Result<History<'a>> {
        conn.execute_batch(TABLES).map_err(sql)?;
        conn.pragma_update(None, "application_id", MARK)
            .map_err(sql)?;
        conn.pragma_update(None, "user_version", version)
            .map_err(sql)?;
        Ok(History { conn })
    }

    pub fn of(conn: &'a Connection) -> Result<History<'a>> {
        if !is_marked(conn)? {
            return Err(Error::not_found("this server database holds no history"));
        }
        Ok(History { conn })
    }

    // The full id of the change that alone starts with `start`.
    pub fn find(&self, start: &str) -> Result<String> {
        let start = start.to_ascii_lowercase();
        if !(7..=40).contains(&start.len()) || !start.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::invalid(format!("{start:?} is not a change's id")));
        }
        // `g` sorts after every digit an id can go on with.
        let found: Vec<String> = self
            .conn
            .prepare_cached(
                "SELECT id FROM changes WHERE id >= ?1 AND id < ?1 || 'g' AND state = 'done'
                 ORDER BY id LIMIT 2",
            )
            .and_then(|mut s| s.query_map([&start], |r| r.get(0))?.collect())
            .map_err(sql)?;
        match &found[..] {
            [] => Err(Error::not_found(format!(
                "no change {start} in the history"
            ))),
            [id] => Ok(id.clone()),
            _ => Err(Error::conflict(format!(
                "more than one change starts with {start}: give more of its id"
            ))),
        }
    }

    // The bytes of a text by its id.
    pub fn text(&self, id: &str) -> Result<Option<Vec<u8>>> {
        let row: Option<(i64, Vec<u8>)> = self
            .conn
            .prepare_cached("SELECT size, packed FROM texts WHERE id = ?1")
            .and_then(|mut s| s.query_row([id], |r| Ok((r.get(0)?, r.get(1)?))).optional())
            .map_err(sql)?;
        let Some((size, packed)) = row else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        flate2::read::ZlibDecoder::new(&packed[..])
            .take(size as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| Error::new(format!("the text {id} of the history is damaged: {e}")))?;
        if bytes.len() as i64 != size {
            return Err(Error::new(format!(
                "the text {id} of the history is damaged: it has another size than {size}"
            )));
        }
        Ok(Some(bytes))
    }

    // The server's own changes of a file, or of anything in a folder, the
    // newest first. A file that moved counts from the move.
    pub fn versions(&self, path: &str, limit: usize) -> Result<Vec<Version>> {
        let (from, to) = inside(path);
        self.conn
            .prepare_cached(
                "SELECT id, at, author, subject FROM changes WHERE seq IN (
                     SELECT seq FROM change_files WHERE path = ?1 OR (path >= ?2 AND path < ?3)
                 ) AND ref = ?4 AND state = 'done' ORDER BY seq DESC LIMIT ?5",
            )
            .and_then(|mut s| {
                s.query_map(params![path, from, to, MAIN, count(limit)], |r| {
                    Ok(Version {
                        change: r.get(0)?,
                        at: r.get(1)?,
                        author: r.get(2)?,
                        subject: r.get(3)?,
                        path: path.to_string(),
                    })
                })?
                .collect()
            })
            .map_err(sql)
    }

    // As `versions` for one file, and on through the names it had before.
    pub fn versions_through_moves(&self, path: &str, limit: usize) -> Result<Vec<Version>> {
        let mut found = Vec::new();
        let mut path = path.to_string();
        let mut before = i64::MAX;
        while found.len() < limit {
            let rows: Vec<(i64, Option<String>, Version)> = self
                .conn
                .prepare_cached(
                    "SELECT c.seq, f.moved_from, c.id, c.at, c.author, c.subject
                     FROM change_files f JOIN changes c ON c.seq = f.seq
                     WHERE f.path = ?1 AND f.seq < ?2 AND c.ref = ?3 AND c.state = 'done'
                     ORDER BY f.seq DESC LIMIT ?4",
                )
                .and_then(|mut s| {
                    let left = count(limit - found.len());
                    s.query_map(params![path, before, MAIN, left], |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            Version {
                                change: r.get(2)?,
                                at: r.get(3)?,
                                author: r.get(4)?,
                                subject: r.get(5)?,
                                path: path.clone(),
                            },
                        ))
                    })?
                    .collect()
                })
                .map_err(sql)?;
            let mut older_name = None;
            for (seq, moved_from, version) in rows {
                found.push(version);
                if let Some(from) = moved_from {
                    older_name = Some((seq, from));
                    break;
                }
            }
            match older_name {
                Some((seq, from)) => (before, path) = (seq, from),
                None => break,
            }
        }
        Ok(found)
    }

    // One path as it was after a change, by the change's full id.
    pub fn file_at(&self, change: &str, path: &str) -> Result<Option<Entry>> {
        for (name, last) in self.line_of(change)? {
            let row = self
                .conn
                .prepare_cached(
                    "SELECT f.path, f.after_kind, f.after_text, f.after_executable
                     FROM change_files f JOIN changes c ON c.seq = f.seq
                     WHERE f.path = ?1 AND f.seq <= ?2 AND c.ref = ?3 AND c.state = 'done'
                     ORDER BY f.seq DESC LIMIT 1",
                )
                .and_then(|mut s| s.query_row(params![path, last, name], entry_row).optional())
                .map_err(sql)?;
            if let Some((_, entry)) = row {
                return Ok(entry);
            }
        }
        Ok(None)
    }

    // Every file in a folder as it was after a change, by its path from the
    // root. The folder "" is the root.
    pub fn files_at(&self, change: &str, folder: &str) -> Result<BTreeMap<String, Entry>> {
        let (from, to) = match folder {
            // No path of UTF-8 starts with the last code point.
            "" => (String::new(), char::MAX.to_string()),
            _ => inside(folder),
        };
        let mut files = BTreeMap::new();
        for (name, last) in self.line_of(change)?.into_iter().rev() {
            // SQLite takes the other columns from the row that has the max.
            let rows: Vec<(String, Option<Entry>)> = self
                .conn
                .prepare_cached(
                    "SELECT f.path, f.after_kind, f.after_text, f.after_executable, max(f.seq)
                     FROM change_files f JOIN changes c ON c.seq = f.seq
                     WHERE f.path >= ?1 AND f.path < ?2 AND f.seq <= ?3 AND c.ref = ?4
                     AND c.state = 'done' GROUP BY f.path",
                )
                .and_then(|mut s| {
                    s.query_map(params![from, to, last, name], entry_row)?
                        .collect()
                })
                .map_err(sql)?;
            for (path, entry) in rows {
                match entry {
                    Some(entry) => files.insert(path, entry),
                    None => files.remove(&path),
                };
            }
        }
        Ok(files)
    }

    // The last change of a ref.
    pub fn tip(&self, name: &str) -> Result<Option<String>> {
        self.conn
            .prepare_cached("SELECT tip FROM change_refs WHERE name = ?1")
            .and_then(|mut s| s.query_row([name], |r| r.get(0)).optional())
            .map_err(sql)
    }

    // The changes that lead to one, the newest first, as each ref that holds
    // some of them with the last of those.
    fn line_of(&self, change: &str) -> Result<Vec<(String, i64)>> {
        let mut line = Vec::new();
        let mut at = Some(change.to_string());
        while let Some(id) = at {
            let (name, seq): (String, i64) = self
                .conn
                .prepare_cached("SELECT ref, seq FROM changes WHERE id = ?1 AND state = 'done'")
                .and_then(|mut s| {
                    s.query_row([&id], |r| Ok((r.get(0)?, r.get(1)?)))
                        .optional()
                })
                .map_err(sql)?
                .ok_or_else(|| Error::not_found(format!("no change {id} in the history")))?;
            at = self
                .conn
                .prepare_cached("SELECT parent FROM changes WHERE ref = ?1 ORDER BY seq LIMIT 1")
                .and_then(|mut s| s.query_row([&name], |r| r.get(0)))
                .map_err(sql)?;
            line.push((name, seq));
        }
        Ok(line)
    }

    fn add_text(&self, id: &str, bytes: &[u8]) -> Result<()> {
        if text_id(bytes) != id {
            return Err(Error::new(format!(
                "the bytes of the text {id} do not give that id"
            )));
        }
        let mut packed =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        packed.write_all(bytes)?;
        let packed = packed.finish()?;
        self.conn
            .prepare_cached("INSERT INTO texts (id, size, packed) VALUES (?1, ?2, ?3)")
            .and_then(|mut s| s.execute(params![id, bytes.len() as i64, packed]))
            .map_err(sql)?;
        Ok(())
    }

    fn has_text(&self, id: &str) -> Result<bool> {
        self.conn
            .prepare_cached("SELECT 1 FROM texts WHERE id = ?1")
            .and_then(|mut s| s.exists([id]))
            .map_err(sql)
    }

    // Adds a change that is done, with its files, and returns its `seq`.
    fn add_change(&self, change: &Change, files: &[source::FileChange]) -> Result<i64> {
        self.conn
            .prepare_cached(
                "INSERT INTO changes (id, ref, parent, at, author, subject, state, git)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'done', ?7)",
            )
            .and_then(|mut s| {
                s.execute(params![
                    change.id,
                    change.name,
                    change.parent,
                    change.at,
                    change.author,
                    change.subject,
                    change.git
                ])
            })
            .map_err(sql)?;
        let seq = self.conn.last_insert_rowid();
        for file in files {
            let (before_kind, before_text, before_executable) = columns(file.before.as_ref());
            let (after_kind, after_text, after_executable) = columns(file.after.as_ref());
            self.conn
                .prepare_cached(
                    "INSERT INTO change_files (seq, path, before_kind, before_text,
                     before_executable, after_kind, after_text, after_executable, moved_from)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                )
                .and_then(|mut s| {
                    s.execute(params![
                        seq,
                        file.path,
                        before_kind,
                        before_text,
                        before_executable,
                        after_kind,
                        after_text,
                        after_executable,
                        file.moved_from
                    ])
                })
                .map_err(sql)?;
        }
        Ok(seq)
    }

    fn has_change(&self, id: &str) -> Result<bool> {
        self.conn
            .prepare_cached("SELECT 1 FROM changes WHERE id = ?1")
            .and_then(|mut s| s.exists([id]))
            .map_err(sql)
    }

    fn set_tip(&self, name: &str, tip: &str) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO change_refs (name, tip) VALUES (?1, ?2)
                 ON CONFLICT (name) DO UPDATE SET tip = ?2",
                [name, tip],
            )
            .map_err(sql)?;
        Ok(())
    }

    fn refs(&self) -> Result<BTreeMap<String, String>> {
        self.conn
            .prepare("SELECT name, tip FROM change_refs")
            .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .map_err(sql)
    }

    // Every change in its order, whatever its state.
    fn all_changes(&self) -> Result<Vec<Row>> {
        self.conn
            .prepare(
                "SELECT seq, id, ref, parent, at, author, subject, git,
                 state != 'done' OR person_id IS NOT NULL OR session_id IS NOT NULL
                 OR actor IS NOT NULL OR action IS NOT NULL OR target IS NOT NULL
                 FROM changes ORDER BY seq",
            )
            .and_then(|mut s| {
                s.query_map([], |r| {
                    Ok(Row {
                        seq: r.get(0)?,
                        change: Change {
                            id: r.get(1)?,
                            name: r.get(2)?,
                            parent: r.get(3)?,
                            at: r.get(4)?,
                            author: r.get(5)?,
                            subject: r.get(6)?,
                            git: r.get(7)?,
                        },
                        touched: r.get(8)?,
                    })
                })?
                .collect()
            })
            .map_err(sql)
    }

    // What a change did to each path, by path.
    fn files_of(&self, seq: i64) -> Result<Vec<source::FileChange>> {
        self.conn
            .prepare_cached(
                "SELECT path, after_kind, after_text, after_executable,
                 before_kind, before_text, before_executable, moved_from
                 FROM change_files WHERE seq = ?1 ORDER BY path",
            )
            .and_then(|mut s| {
                s.query_map([seq], |r| {
                    Ok(source::FileChange {
                        path: r.get(0)?,
                        after: entry_of(r, 1)?,
                        before: entry_of(r, 4)?,
                        moved_from: r.get(7)?,
                    })
                })?
                .collect()
            })
            .map_err(sql)
    }

    fn text_ids(&self) -> Result<Vec<String>> {
        self.strings("SELECT id FROM texts ORDER BY id")
    }

    // Texts that no change names, and names of texts that are not there.
    fn loose_texts(&self) -> Result<Vec<String>> {
        self.strings(
            "WITH named(id) AS (
                 SELECT before_text FROM change_files WHERE before_text IS NOT NULL
                 UNION SELECT after_text FROM change_files WHERE after_text IS NOT NULL
             )
             SELECT 'the text ' || id || ' belongs to no change' FROM texts
             WHERE id NOT IN (SELECT id FROM named)
             UNION ALL
             SELECT 'the text ' || id || ' is missing' FROM named
             WHERE id NOT IN (SELECT id FROM texts)",
        )
    }

    // The files of people's notes that the server's own history names.
    fn note_paths(&self) -> Result<Vec<String>> {
        self.strings(
            "SELECT DISTINCT f.path FROM change_files f JOIN changes c ON c.seq = f.seq
             WHERE c.ref = 'refs/heads/main' AND f.path GLOB 'notes/*/*/index.md'
             ORDER BY f.path",
        )
    }

    // What SQLite itself finds wrong with the file.
    fn damage(&self) -> Result<Vec<String>> {
        let mut found = self.strings("PRAGMA integrity_check")?;
        found.retain(|line| line != "ok");
        found.extend(self.strings(
            "SELECT 'a row of ' || \"table\" || ' names a row of ' || parent || ' that is not there'
             FROM pragma_foreign_key_check",
        )?);
        Ok(found)
    }

    fn strings(&self, query: &str) -> Result<Vec<String>> {
        self.conn
            .prepare(query)
            .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
            .map_err(sql)
    }
}

fn count(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

// The bounds of the paths inside a folder: `0` is the character after `/`.
fn inside(folder: &str) -> (String, String) {
    (format!("{folder}/"), format!("{folder}0"))
}

fn columns(entry: Option<&Entry>) -> (&'static str, Option<&str>, bool) {
    match entry {
        None => ("absent", None, false),
        Some(Entry { kind, text }) => match kind {
            Kind::File { executable } => ("file", Some(text), *executable),
            Kind::Link => ("link", Some(text), false),
        },
    }
}

fn entry_row(row: &rusqlite::Row) -> rusqlite::Result<(String, Option<Entry>)> {
    Ok((row.get(0)?, entry_of(row, 1)?))
}

// The file that the columns kind, text and executable describe, from `at`.
fn entry_of(row: &rusqlite::Row, at: usize) -> rusqlite::Result<Option<Entry>> {
    let kind = match row.get_ref(at)?.as_str()? {
        "file" => Kind::File {
            executable: row.get(at + 2)?,
        },
        "link" => Kind::Link,
        _ => return Ok(None),
    };
    Ok(Some(Entry {
        kind,
        text: row.get(at + 1)?,
    }))
}

// Tables and indexes, each with its count of rows and a digest of them and of
// its shape.
type Tables = BTreeMap<String, (usize, String)>;

fn other_tables(conn: &Connection) -> Result<Tables> {
    let of_history = |n: &str| TABLE_NAMES.contains(&n);
    tables(conn, |name| {
        let index = ["changes_ref", "change_files_path"].contains(&name)
            || name
                .strip_prefix("sqlite_autoindex_")
                .and_then(|n| n.rsplit_once('_'))
                .is_some_and(|(table, _)| of_history(table));
        !of_history(name) && !index
    })
}

fn tables(conn: &Connection, wanted: impl Fn(&str) -> bool) -> Result<Tables> {
    let listed: Vec<(String, String, Option<String>)> = conn
        .prepare("SELECT type, name, sql FROM sqlite_master ORDER BY type, name")
        .and_then(|mut s| {
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect()
        })
        .map_err(sql)?;
    let mut tables = Tables::new();
    for (kind, name, shape) in listed {
        if !wanted(&name) {
            continue;
        }
        let mut hash = Sha1::new();
        hash.update(shape.unwrap_or_default());
        let mut count = 0;
        if kind == "table" {
            let quoted = name.replace('"', "\"\"");
            let mut all = conn
                .prepare(&format!("SELECT * FROM \"{quoted}\""))
                .map_err(sql)?;
            let width = all.column_count();
            let mut rows = all.query([]).map_err(sql)?;
            while let Some(row) = rows.next().map_err(sql)? {
                count += 1;
                for at in 0..width {
                    use rusqlite::types::ValueRef;
                    let (tag, bytes) = match row.get_ref(at).map_err(sql)? {
                        ValueRef::Null => (0u8, Vec::new()),
                        ValueRef::Integer(n) => (1, n.to_be_bytes().to_vec()),
                        ValueRef::Real(n) => (2, n.to_be_bytes().to_vec()),
                        ValueRef::Text(t) => (3, t.to_vec()),
                        ValueRef::Blob(b) => (4, b.to_vec()),
                    };
                    hash.update([tag]);
                    hash.update((bytes.len() as u64).to_be_bytes());
                    hash.update(bytes);
                }
            }
        }
        let digest = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        tables.insert(format!("{kind} {name}"), (count, digest));
    }
    Ok(tables)
}

#[cfg(test)]
mod tests;
