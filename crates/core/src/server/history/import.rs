// Moves the history of a server from git into its database, with the server
// stopped. Everything is written into a copy of the database, which is then
// opened again and compared with git, with the data folder and with the
// database it was copied from. Only when nothing differs, SQLite writes it
// over that one in a single transaction, so the file holds the old database
// or the new one, never a part of both. One lock keeps every other program out
// from the first read to the end of that transaction. Nothing is written into
// the git history.

use super::files::{self, Scan};
use super::source::{FileChange, Repo};
use super::tree::Tree;
use super::{Author, Change, Entry, History, MAIN, Row, Tables, sql};
use crate::server::{Server, db, rename};
use crate::{Error, Result, git};
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags, config::DbConfig};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

// The copy's name matches a rule of every server's .gitignore, so an older ag
// that starts after a stopped import does not commit it.
const COPY: &str = ".a3t-pending-server.sqlite";
const ADDED: &str = "history: files that git never had";
const PAGES: i32 = 1000;

#[derive(Debug, Default)]
pub struct Report {
    // Each ref of the git history with its count of changes.
    pub refs: Vec<(String, usize)>,
    pub changes: usize,
    pub texts: usize,
    // Files that git never had, which are in the history now.
    pub added: Vec<String>,
    // Files that stay out, by the rule that keeps them out.
    pub left_out: BTreeMap<&'static str, Vec<String>>,
    // Notes that git took for copies of another file, each with its count of
    // versions of that file. Links to those under the note's name stop
    // opening.
    pub notes: Vec<(String, usize)>,
}

impl Report {
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "the history holds {} changes and {} texts, all as in git",
            self.changes, self.texts
        )];
        for (name, count) in &self.refs {
            lines.push(format!("{name}: {count} changes"));
        }
        for path in &self.added {
            lines.push(format!("git never had {path}: it is in the history now"));
        }
        for (rule, paths) in &self.left_out {
            lines.push(format!("left out {} files, {rule}:", paths.len()));
            lines.extend(paths.iter().map(|p| format!("  {p}")));
        }
        for (note, count) in &self.notes {
            lines.push(format!(
                "{note} began as a copy: {count} older versions show only under the file it was copied from, and links to them under this note stop opening"
            ));
        }
        lines
    }
}

/// Moves the git history of a stopped server into its database. On an error
/// the server is as it was.
pub fn import(server: &Server) -> Result<Report> {
    let _lock = server.take_lock()?;
    let database = server.db_file();
    let held = Held::take(&database)?;
    let repo = Repo::open(server.root())?;
    // A folder that is not as committed stops the import before the long part.
    let scan = scan_folder(&repo, server.root())?;
    let copy = Copy::of(&held.conn, server.root(), || Ok(()))?;
    let report = write(&copy.open()?, &repo, server.root(), scan)?;
    accept(&copy, held, &repo, server.root())?;
    Ok(report)
}

// Puts the copy over the database when nothing differs.
pub(super) fn accept(copy: &Copy, held: Held, repo: &Repo, root: &Path) -> Result<()> {
    differ_or(compare(&copy.open()?, repo, root, &held.tables)?)?;
    held.replace_with(copy, || Ok(()))
}

/// Puts a saved database of a stopped server back in its place. What was
/// written to the current one since is lost.
pub fn restore(server: &Server, saved: &Path) -> Result<()> {
    restore_with(server, saved, || Ok(()))
}

// `each` runs between two parts of the copy of `saved`.
pub(super) fn restore_with(
    server: &Server,
    saved: &Path,
    each: impl FnMut() -> Result<()>,
) -> Result<()> {
    let _lock = server.take_lock()?;
    // Before the copy, or a write in between would be lost without a word.
    let held = Held::over(&server.db_file())?;
    let copy = saved_copy(saved, server.root(), each)?;
    held.replace_with(&copy, || Ok(()))
}

// A copy of a saved database, once it is proved to be one of ag.
pub(super) fn saved_copy(
    saved: &Path,
    root: &Path,
    each: impl FnMut() -> Result<()>,
) -> Result<Copy> {
    let from = read_only(saved)?;
    // One view of it to the end: without it, SQLite starts the copy again
    // after each write of another program. The first read fixes the view.
    begin(&from, "BEGIN; SELECT count(*) FROM sqlite_master")?;
    let copy = Copy::of(&from, root, each)?;
    let to = copy.open()?;
    let lacks = not_of_ag(&to).unwrap_or_else(|e| vec![e.to_string()]);
    if !lacks.is_empty() {
        return Err(Error::invalid(format!(
            "nothing changed, because {} is not a database of an ag server that this ag knows:\n{}",
            saved.display(),
            lacks.join("\n")
        )));
    }
    let mut found = tables_differ(
        &super::tables(&from, |_| true)?,
        &super::tables(&to, |_| true)?,
    );
    found.extend(History { conn: &to }.damage()?);
    differ_or(found)?;
    Ok(copy)
}

// What keeps a database from being one that ag made: its version, or a table
// or a column that every database of that version has.
fn not_of_ag(conn: &Connection) -> Result<Vec<String>> {
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(sql)?;
    let marked = super::is_marked(conn)?;
    let known = match marked {
        true => version == db::VERSION + 1,
        false => (1..=db::VERSION).contains(&version),
    };
    if !known {
        return Ok(vec![format!("its version is {version}")]);
    }
    let fresh = db::fresh(version.min(db::VERSION))?;
    if marked {
        History::create(&fresh, version)?;
    }
    let have = db::columns(conn)?;
    Ok(db::columns(&fresh)?
        .into_iter()
        .filter(|column| !have.contains(column))
        .map(|(table, column)| format!("it lacks {column} of {table}"))
        .collect())
}

fn differ_or(found: Vec<String>) -> Result<()> {
    if found.is_empty() {
        return Ok(());
    }
    Err(Error::conflict(format!(
        "nothing changed, because of {} differences:\n{}",
        found.len(),
        found.join("\n")
    )))
}

fn tables_differ(want: &Tables, have: &Tables) -> Vec<String> {
    let mut found = Vec::new();
    for (name, (count, digest)) in want {
        match have.get(name) {
            None => found.push(format!("the copy lacks the {name}")),
            Some((other, _)) if other != count => found.push(format!(
                "the {name} has {count} rows, and {other} in the copy"
            )),
            Some((_, other)) if other != digest => {
                found.push(format!("the {name} has other content in the copy"));
            }
            Some(_) => {}
        }
    }
    for name in have.keys().filter(|n| !want.contains_key(*n)) {
        found.push(format!("the copy has the {name}, which is one too many"));
    }
    found
}

fn read_only(database: &Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    Connection::open_with_flags(database, flags).map_err(sql)
}

// The server's database under a lock that no other program can read or write
// past, not even one that waits: it is let go only with the connection.
pub(super) struct Held {
    path: PathBuf,
    pub conn: Connection,
    pub tables: Tables,
}

impl Held {
    // The database that the import reads and then replaces.
    pub fn take(database: &Path) -> Result<Held> {
        let mut held = Held::over(database)?;
        let conn = &held.conn;
        if super::is_marked(conn)? {
            return Err(Error::conflict(
                "the server database holds its history already",
            ));
        }
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(sql)?;
        if version != db::VERSION {
            return Err(Error::conflict(format!(
                "the server database is at version {version}, and this ag imports only into version {}",
                db::VERSION
            )));
        }
        rename::refuse_halfway(super::setting(conn, db::RENAME_KEY)?.as_deref())?;
        held.tables = super::other_tables(conn)?;
        Ok(held)
    }

    // The database that a restore replaces, whatever it holds.
    pub fn over(database: &Path) -> Result<Held> {
        Ok(Held {
            path: database.to_path_buf(),
            conn: lock(database)?,
            tables: Tables::new(),
        })
    }

    // Writes the copy over the database, in one transaction of SQLite. A stop
    // at any moment leaves the old rows, also those of the -wal file, or the
    // new ones. `each` runs between two parts.
    pub fn replace_with(self, copy: &Copy, mut each: impl FnMut() -> Result<()>) -> Result<()> {
        let Held { path, mut conn, .. } = self;
        let mut write = || {
            // The journal of this mode is a file that the .gitignore of every
            // server names, unlike that of the others.
            conn.pragma_update(None, "journal_mode", "WAL")
                .map_err(sql)?;
            copy_all(&copy.open()?, &mut conn, &mut each)
        };
        if let Err(error) = write() {
            drop(conn);
            return Err(which_is_there(&path, copy, &error));
        }
        // The new database is in place now, and what follows only tidies up.
        let busy: rusqlite::Result<i64> = conn
            .set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, false)
            .and_then(|_| conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0)));
        match busy {
            Ok(0) => Ok(()),
            other => Err(in_place(&format!(
                "its rows still wait in the -wal file, which has to stay beside it ({other:?})"
            ))),
        }
    }
}

// Copies a whole database in one transaction, and calls `each` between two
// parts. The loop of rusqlite would wait for ever for one that is locked.
fn copy_all(
    from: &Connection,
    to: &mut Connection,
    each: &mut impl FnMut() -> Result<()>,
) -> Result<()> {
    let parts = Backup::new(from, to).map_err(sql)?;
    loop {
        match parts.step(PAGES).map_err(sql)? {
            StepResult::Done => return Ok(()),
            StepResult::More => each()?,
            _ => {
                return Err(Error::conflict(
                    "another program uses the database: stop it, then run this again",
                ));
            }
        }
    }
}

fn in_place(but: &str) -> Error {
    Error::new(format!("the new database is in place, but {but}"))
}

// Tells which database a replacement left that ended in an error.
pub(super) fn which_is_there(database: &Path, copy: &Copy, error: &Error) -> Error {
    let new = lock(database).and_then(|conn| {
        let all = |conn: &Connection| super::tables(conn, |_| true);
        Ok(all(&conn)? == all(&copy.open()?)?)
    });
    match new {
        Ok(true) => in_place(&format!("its replacement ended in an error: {error}")),
        Ok(false) => Error::new(format!(
            "nothing changed, and the old database is in place: {error}"
        )),
        Err(other) => Error::new(format!(
            "the replacement ended in an error, and {} is the old database or the new one, whole once ag can open it. Keep its -wal file beside it: {error}; {other}",
            database.display()
        )),
    }
}

// Opens a database for this connection alone. In this mode SQLite keeps the
// lock between transactions, and gives it only when nobody else has the
// database open.
fn lock(database: &Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(database, flags).map_err(sql)?;
    // An import that ends in an error leaves the rows where they were, also
    // those that wait in the -wal file.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .map_err(sql)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(sql)?;
    // On macOS a plain sync leaves the bytes in the cache of the disk.
    for (name, value) in [
        ("fullfsync", "ON"),
        ("checkpoint_fullfsync", "ON"),
        ("synchronous", "FULL"),
        ("locking_mode", "EXCLUSIVE"),
    ] {
        conn.pragma_update(None, name, value).map_err(sql)?;
    }
    begin(&conn, "BEGIN EXCLUSIVE; COMMIT")?;
    Ok(conn)
}

fn begin(conn: &Connection, statements: &str) -> Result<()> {
    conn.execute_batch(statements)
        .map_err(|e| match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseBusy) => Error::conflict(format!(
                "nothing changed, because another program uses {}: stop it, then run this again ({e})",
                conn.path().unwrap_or("the database")
            )),
            _ => sql(e),
        })
}

// The copy that is written, which goes when it is no longer needed.
pub(super) struct Copy {
    path: PathBuf,
}

impl Copy {
    // A whole copy by SQLite, which also reads the rows of the -wal file.
    pub fn of(
        from: &Connection,
        root: &Path,
        mut each: impl FnMut() -> Result<()>,
    ) -> Result<Copy> {
        let ignored = ["check-ignore", "--quiet", "--no-index", "--", COPY];
        if !git::succeeds(root, &ignored) {
            return Err(Error::conflict(format!(
                "{} lacks the line .a3t-pending-*, so an older ag would commit the copy of the database: add it",
                root.join(".gitignore").display()
            )));
        }
        let copy = Copy {
            path: root.join(COPY),
        };
        copy.remove()?;
        create(&copy.path)?;
        let mut to = Connection::open(&copy.path).map_err(sql)?;
        copy_all(from, &mut to, &mut each)?;
        Ok(copy)
    }

    pub fn open(&self) -> Result<Connection> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(&self.path, flags).map_err(sql)?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(sql)?;
        Ok(conn)
    }

    fn remove(&self) -> Result<()> {
        remove_file(&self.path)?;
        side_files(&self.path)
            .iter()
            .try_for_each(|f| remove_file(f))
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

fn create(path: &Path) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map(|_| ())
        .map_err(|e| Error::io(path, e))
}

fn side_files(database: &Path) -> [PathBuf; 3] {
    ["-wal", "-shm", "-journal"].map(|end| {
        let mut name = database.as_os_str().to_owned();
        name.push(end);
        PathBuf::from(name)
    })
}

fn remove_file(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Error::io(path, e)),
        _ => Ok(()),
    }
}

fn main_tip(repo: &Repo, refs: &BTreeMap<String, String>) -> Result<String> {
    let head = repo.head()?;
    if head != MAIN {
        return Err(Error::conflict(format!(
            "the server's git history is on {head}, not on {MAIN}"
        )));
    }
    refs.get(MAIN)
        .cloned()
        .ok_or_else(|| Error::not_found("the server's git history has no commit"))
}

// The data folder beside the last commit. A file that is not as committed, or
// that no rule knows, needs a person.
pub(super) fn scan_folder(repo: &Repo, root: &Path) -> Result<Scan> {
    let mut scan = files::scan(root, &repo.tree(&main_tip(repo, &repo.refs()?)?)?)?;
    let mut found = std::mem::take(&mut scan.differ);
    found.extend(
        scan.unknown
            .iter()
            .map(|path| format!("{path} is not in git, and ag does not know what it is")),
    );
    differ_or(found)?;
    Ok(scan)
}

// Writes the whole history into the copy.
pub(super) fn write(conn: &Connection, repo: &Repo, root: &Path, scan: Scan) -> Result<Report> {
    // A copy that is not finished is thrown away, so it needs no way back.
    for (name, value) in [("synchronous", "OFF"), ("journal_mode", "OFF")] {
        conn.pragma_update(None, name, value).map_err(sql)?;
    }
    conn.execute_batch("BEGIN").map_err(sql)?;
    let history = History::create(conn, db::VERSION + 1)?;
    let refs = repo.refs()?;
    let main = main_tip(repo, &refs)?;
    let mut report = Report::default();
    // The server's own history first, so that each of its changes is under
    // its own ref, also one that an imported store shares.
    let others = refs.iter().filter(|(name, _)| *name != MAIN);
    for (name, tip) in std::iter::once((&MAIN.to_string(), &main)).chain(others) {
        let commits = repo.commits(tip)?;
        write_ref(&history, repo, name, &commits)?;
        history.set_tip(name, tip)?;
        report.refs.push((name.clone(), commits.len()));
    }
    if !scan.added.is_empty() {
        write_added(&history, root, &main, &scan.added)?;
    }
    conn.execute_batch("COMMIT").map_err(sql)?;
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(sql)?;
    report.changes = history.all_changes()?.len();
    report.texts = history.text_ids()?.len();
    report.added = scan.added.into_iter().map(|(path, _)| path).collect();
    report.left_out = scan.left_out;
    report.notes = notes_from_copies(&history, repo, &main)?;
    Ok(report)
}

fn write_ref(history: &History, repo: &Repo, name: &str, commits: &[String]) -> Result<()> {
    let mut held = 0;
    while held < commits.len() && history.has_change(&commits[held])? {
        held += 1;
    }
    let mut parent = held.checked_sub(1).map(|last| commits[last].clone());
    let mut objects = repo.objects()?;
    repo.changes(&commits[held..], |id, files| {
        let commit = objects.commit(id)?;
        if commit.parent != parent {
            return Err(Error::invalid(format!(
                "commit {id} does not follow the one before it on {name}"
            )));
        }
        for file in &files {
            for entry in [&file.before, &file.after].into_iter().flatten() {
                if !history.has_text(&entry.text)? {
                    history.add_text(&entry.text, &objects.text(&entry.text)?)?;
                }
            }
        }
        history.add_change(
            &Change {
                id: commit.id,
                name: name.to_string(),
                parent: parent.take(),
                at: commit.at,
                author: commit.author,
                subject: commit.subject,
                git: Some(commit.object),
            },
            &files,
        )?;
        parent = Some(id.to_string());
        Ok(())
    })
}

// One change of its own with the files that git never had.
fn write_added(
    history: &History,
    root: &Path,
    main: &str,
    files: &[(String, Entry)],
) -> Result<()> {
    for (path, entry) in files {
        if !history.has_text(&entry.text)? {
            history.add_text(&entry.text, &files::read(root, path)?)?;
        }
    }
    let id = super::new_change_id()?;
    let change = Change {
        id: id.clone(),
        name: MAIN.to_string(),
        parent: Some(main.to_string()),
        at: db::now(),
        author: Author::Server.name(),
        subject: ADDED.to_string(),
        git: None,
    };
    history.add_change(&change, &added(files))?;
    history.set_tip(MAIN, &id)
}

fn added(files: &[(String, Entry)]) -> Vec<FileChange> {
    files
        .iter()
        .map(|(path, entry)| FileChange {
            path: path.clone(),
            before: None,
            after: Some(entry.clone()),
            moved_from: None,
        })
        .collect()
}

fn notes_from_copies(history: &History, repo: &Repo, main: &str) -> Result<Vec<(String, usize)>> {
    let mut notes = Vec::new();
    for path in history.note_paths()? {
        let kept: HashSet<String> = history
            .versions_through_moves(&path, usize::MAX)?
            .into_iter()
            .map(|v| v.change)
            .collect();
        let shown = repo.followed(main, &path)?;
        let lost = shown.iter().filter(|id| !kept.contains(*id)).count();
        if lost > 0 {
            notes.push((path.trim_end_matches("/index.md").to_string(), lost));
        }
    }
    Ok(notes)
}

// Everything in which the copy differs from git, from the data folder and
// from the tables it was copied with, each in a line of its own. It asks git
// again, and trusts nothing that the import read.
pub(super) fn compare(
    conn: &Connection,
    repo: &Repo,
    root: &Path,
    expected: &Tables,
) -> Result<Vec<String>> {
    let history = History::of(conn)?;
    let mut found = tables_differ(expected, &super::other_tables(conn)?);
    found.extend(history.damage()?);
    found.extend(history.loose_texts()?);
    for id in history.text_ids()? {
        match history.text(&id) {
            Ok(Some(bytes)) if super::text_id(&bytes) == id => {}
            Ok(_) => found.push(format!("the text {id} has other bytes")),
            Err(e) => found.push(e.to_string()),
        }
    }

    let changes = history.all_changes()?;
    let refs = repo.refs()?;
    let main = main_tip(repo, &refs)?;
    let scan = scan_folder(repo, root)?;
    // The one change that git does not have: the files it never had.
    let own = changes
        .iter()
        .filter(|_| !scan.added.is_empty())
        .find(|row| row.change.git.is_none() && row.change.parent.as_ref() == Some(&main));
    match own {
        Some(row) => {
            let change = &row.change;
            let expected = (MAIN, ADDED, Author::Server.name());
            if (
                change.name.as_str(),
                change.subject.as_str(),
                change.author.clone(),
            ) != expected
            {
                found.push(format!(
                    "the change {} is not as the import writes it",
                    change.id
                ));
            }
            let files = history.files_of(row.seq)?;
            files_differ(&change.id, &added(&scan.added), &files, &mut found);
        }
        None if !scan.added.is_empty() => {
            found.push("the change with the files that git never had is missing".to_string());
        }
        None => {}
    }
    let own = own.map(|row| row.change.id.as_str());

    let mut members = HashMap::new();
    for (name, tip) in &refs {
        members.insert(name.as_str(), repo.commits(tip)?);
    }
    let mut held = history.refs()?;
    for (name, tip) in &refs {
        let tip = own.filter(|_| name == MAIN).unwrap_or(tip);
        match held.remove(name) {
            None => found.push(format!("the ref {name} is missing")),
            Some(have) if have != tip => {
                found.push(format!("the ref {name} is at {have}, not at {tip}"));
            }
            Some(_) => {}
        }
    }
    found.extend(held.keys().map(|n| format!("there is no ref {n} in git")));

    let before = found.len();
    order_differs(&changes, &members, own, &mut found);
    let in_order = found.len() == before;
    let from_git: Vec<&Row> = changes
        .iter()
        .filter(|row| Some(row.change.id.as_str()) != own)
        .filter(|row| members.values().any(|ids| ids.contains(&row.change.id)))
        .collect();
    commits_differ(repo, &refs, &from_git, &mut found)?;
    // A tree is what every change before it made, so it proves nothing once
    // one of them is missing or out of its place.
    if in_order {
        trees_differ(&history, repo, &from_git, &mut found)?;
    }
    if let Some(row) = changes.iter().find(|r| Some(r.change.id.as_str()) == own)
        && row.touched
    {
        found.push(format!("the change {} has a log event", row.change.id));
    }
    Ok(found)
}

// Compares which changes there are, under which ref, and in which order.
fn order_differs(
    changes: &[Row],
    members: &HashMap<&str, Vec<String>>,
    own: Option<&str>,
    found: &mut Vec<String>,
) {
    let known: HashMap<&str, &Row> = changes.iter().map(|r| (r.change.id.as_str(), r)).collect();
    let mut in_git: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut names: Vec<&str> = members.keys().copied().collect();
    names.sort();
    for name in names {
        let mut before = None;
        for id in &members[name] {
            in_git.entry(id).or_default().push(name);
            match known.get(id.as_str()) {
                None => found.push(format!("the change {id} of {name} is missing")),
                Some(row) => {
                    if before.is_some_and(|seq| seq >= row.seq) {
                        found.push(format!("the change {id} of {name} is out of its order"));
                    }
                    before = Some(row.seq);
                }
            }
        }
    }
    let mut last: HashMap<&str, &str> = HashMap::new();
    for row in changes {
        let (id, name) = (row.change.id.as_str(), row.change.name.as_str());
        let previous = last.insert(name, id);
        if Some(id) == own {
            continue;
        }
        let Some(refs) = in_git.get(id) else {
            found.push(format!("there is no change {id} in git"));
            continue;
        };
        let of_main = refs.contains(&MAIN);
        if !refs.contains(&name) || of_main && name != MAIN {
            found.push(format!("the change {id} is not one of {name}"));
        }
        if previous.is_some() && row.change.parent.as_deref() != previous {
            found.push(format!(
                "the change {id} does not follow the one before it on {name}"
            ));
        }
    }
}

// Compares each change with its commit as git holds it and as git prints it.
fn commits_differ(
    repo: &Repo,
    refs: &BTreeMap<String, String>,
    rows: &[&Row],
    found: &mut Vec<String>,
) -> Result<()> {
    let mut summaries = HashMap::new();
    for tip in refs.values() {
        summaries.extend(repo.summaries(tip)?);
    }
    let mut objects = repo.objects()?;
    for row in rows {
        let change = &row.change;
        let id = &change.id;
        let commit = objects.commit(id)?;
        let summary = summaries
            .get(id)
            .ok_or_else(|| Error::new(format!("git log left out the commit {id}")))?;
        let held = super::object_id("commit", change.git.as_deref().unwrap_or_default());
        for (what, same) in [
            ("commit", held == *id),
            ("parent", change.parent == commit.parent),
            ("time", change.at == summary.at),
            ("author", change.author == summary.author),
            ("subject", change.subject == summary.subject),
        ] {
            if !same {
                found.push(format!("the change {id} has another {what} than in git"));
            }
        }
        if row.touched {
            found.push(format!(
                "the change {id} has a state or a log event that git did not have"
            ));
        }
    }
    Ok(())
}

// Compares the files of every change with git's, and proves the complete tree
// after it by the id that its commit gives.
fn trees_differ(
    history: &History,
    repo: &Repo,
    rows: &[&Row],
    found: &mut Vec<String>,
) -> Result<()> {
    let ids: Vec<String> = rows.iter().map(|r| r.change.id.clone()).collect();
    let mut objects = repo.objects()?;
    let mut rows = rows.iter();
    let mut tree = Tree::default();
    let mut at: Option<String> = None;
    repo.changes(&ids, |id, want| {
        let row = rows.next().expect("one row for each commit");
        if row.change.parent != at {
            tree = match &row.change.parent {
                Some(parent) => Tree::of(&history.files_at(parent, "")?),
                None => Tree::default(),
            };
        }
        let have = history.files_of(row.seq)?;
        files_differ(id, &want, &have, found);
        for file in &have {
            if tree.get(&file.path) != file.before.as_ref() {
                found.push(format!(
                    "{} in the change {id} was not so before it",
                    file.path
                ));
            }
        }
        for file in have {
            tree.set(&file.path, file.after);
        }
        if tree.id() != objects.commit(id)?.tree {
            found.push(format!(
                "the complete file tree after the change {id} is not that of git"
            ));
            // The changes after it are then judged for themselves.
            tree = Tree::of(&repo.tree(id)?);
        }
        at = Some(id.to_string());
        Ok(())
    })
}

fn files_differ(id: &str, want: &[FileChange], have: &[FileChange], found: &mut Vec<String>) {
    let by_path = |files: &[FileChange]| -> BTreeMap<String, FileChange> {
        files.iter().map(|f| (f.path.clone(), f.clone())).collect()
    };
    let (want, have) = (by_path(want), by_path(have));
    for (path, file) in &want {
        match have.get(path) {
            None => found.push(format!("{path} is missing in the change {id}")),
            Some(other) if other != file => {
                found.push(format!("{path} is not as in git in the change {id}"));
            }
            Some(_) => {}
        }
    }
    for path in have.keys().filter(|p| !want.contains_key(*p)) {
        found.push(format!("{path} is one too many in the change {id}"));
    }
}
