// The rows of people's notes in the server's search index, so a person's
// note list and note search do not read every note. Each row has its owner,
// and every query here takes one: no query reads another person's notes.
//
// The tables live in index.sqlite beside the docs' tables, under their own
// schema number, so a new docs schema does not drop them and a new notes
// schema does not drop the docs'.

use super::{Meta, Note};
use crate::search::{db_error, fts_query, open};
use crate::{Home, Result};
use rusqlite::{Connection, OptionalExtension, params};

const SCHEMA: i64 = 1;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Row {
    pub name: String,
    pub revision: String,
    // When the note last changed, in seconds since 1970.
    pub changed_at: i64,
    #[serde(flatten)]
    pub meta: Meta,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Hit {
    #[serde(flatten)]
    pub row: Row,
    // A few words around the match, as plain text.
    pub snippet: String,
}

fn ready(home: &Home) -> Result<Connection> {
    let db = open(home)?;
    let version: Option<String> = db
        .query_row(
            "SELECT value FROM note_index_state WHERE key = 'schema'",
            [],
            |row| row.get(0),
        )
        .optional()
        .unwrap_or(None);
    if version.as_deref() != Some(&SCHEMA.to_string()) {
        db.execute_batch(&format!(
            "BEGIN IMMEDIATE;
             DROP TABLE IF EXISTS note_rows;
             DROP TABLE IF EXISTS note_text;
             DROP TABLE IF EXISTS note_index_state;
             CREATE TABLE note_rows (
                 owner INTEGER NOT NULL,
                 name TEXT NOT NULL,
                 title TEXT NOT NULL,
                 source TEXT NOT NULL,
                 source_author TEXT NOT NULL,
                 tags TEXT NOT NULL,
                 projects TEXT NOT NULL,
                 revision TEXT NOT NULL,
                 changed_at INTEGER NOT NULL,
                 PRIMARY KEY (owner, name)
             );
             CREATE VIRTUAL TABLE note_text USING fts5(
                 owner UNINDEXED, name, title, source, tags, body,
                 tokenize = 'unicode61 remove_diacritics 2'
             );
             CREATE TABLE note_index_state (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO note_index_state VALUES ('schema', '{SCHEMA}');
             COMMIT;"
        ))
        .map_err(db_error)?;
    }
    Ok(db)
}

fn put_row(db: &Connection, owner: i64, note: &Note, changed_at: i64) -> Result<()> {
    drop_row(db, owner, &note.name)?;
    let m = &note.meta;
    db.execute(
        "INSERT INTO note_rows VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            owner,
            note.name,
            m.title,
            m.source,
            m.source_author,
            m.tags.join(","),
            m.projects.join(","),
            note.revision,
            changed_at
        ],
    )
    .map_err(db_error)?;
    db.execute(
        "INSERT INTO note_text (owner, name, title, source, tags, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            owner,
            note.name,
            m.title,
            m.source,
            m.tags.join(" "),
            crate::docs::body(&note.text)
        ],
    )
    .map_err(db_error)?;
    Ok(())
}

fn drop_row(db: &Connection, owner: i64, name: &str) -> Result<()> {
    db.execute(
        "DELETE FROM note_rows WHERE owner = ?1 AND name = ?2",
        params![owner, name],
    )
    .map_err(db_error)?;
    db.execute(
        "DELETE FROM note_text WHERE owner = ?1 AND name = ?2",
        params![owner, name],
    )
    .map_err(db_error)?;
    Ok(())
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

/// Puts a note's row in the index, after a write, or takes it out when the
/// note is not there any more.
pub fn update(home: &Home, owner: i64, name: &str) -> Result<()> {
    let db = ready(home)?;
    match super::read(home, owner, name) {
        Ok(note) if note.name == name => put_row(&db, owner, &note, now()),
        _ => drop_row(&db, owner, name),
    }
}

/// Builds every person's rows again from their notes' folders.
pub fn rebuild(home: &Home) -> Result<usize> {
    let db = ready(home)?;
    db.execute_batch("DELETE FROM note_rows; DELETE FROM note_text;")
        .map_err(db_error)?;
    let root = home.root.join("notes");
    if !crate::docs::real_dir(&root)? {
        return Ok(0);
    }
    let mut count = 0;
    let owners = std::fs::read_dir(&root).map_err(|e| crate::Error::io(&root, e))?;
    for entry in owners.flatten() {
        let Ok(owner) = entry.file_name().to_string_lossy().parse::<i64>() else {
            continue;
        };
        if crate::docs::is_link(&entry.path()) {
            continue;
        }
        for name in super::names(home, owner)? {
            let Ok(note) = super::read(home, owner, &name) else {
                continue;
            };
            let changed_at = std::fs::metadata(super::file(home, owner, &name))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or_default();
            put_row(&db, owner, &note, changed_at)?;
            count += 1;
        }
    }
    Ok(count)
}

fn row_of(row: &rusqlite::Row) -> rusqlite::Result<Row> {
    let split = |s: String| -> Vec<String> {
        s.split(',')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect()
    };
    Ok(Row {
        name: row.get(0)?,
        meta: Meta {
            title: row.get(1)?,
            source: row.get(2)?,
            source_author: row.get(3)?,
            tags: split(row.get(4)?),
            projects: split(row.get(5)?),
        },
        revision: row.get(6)?,
        changed_at: row.get(7)?,
    })
}

const COLUMNS: &str =
    "r.name, r.title, r.source, r.source_author, r.tags, r.projects, r.revision, r.changed_at";

/// A person's notes, the last changed first, with only those that have
/// every one of `tags` when some are given.
pub fn list(home: &Home, owner: i64, tags: &[String]) -> Result<Vec<Row>> {
    let db = ready(home)?;
    let mut statement = db
        .prepare(&format!(
            "SELECT {COLUMNS} FROM note_rows r WHERE r.owner = ?1 \
             ORDER BY r.changed_at DESC, r.name"
        ))
        .map_err(db_error)?;
    let rows = statement
        .query_map(params![owner], row_of)
        .map_err(db_error)?;
    let rows: Vec<Row> = rows.collect::<rusqlite::Result<_>>().map_err(db_error)?;
    Ok(rows.into_iter().filter(|r| has_tags(r, tags)).collect())
}

fn has_tags(row: &Row, tags: &[String]) -> bool {
    tags.iter().all(|t| row.meta.tags.contains(t))
}

/// A person's notes that hold every word of `text` and have every one of
/// `tags`, the best match first.
pub fn search(
    home: &Home,
    owner: i64,
    text: &str,
    tags: &[String],
    limit: usize,
) -> Result<Vec<Hit>> {
    let Some(query) = fts_query(text) else {
        // Tags alone: every note that has them, the last changed first.
        if tags.is_empty() {
            return Ok(Vec::new());
        }
        let rows = list(home, owner, tags)?;
        return Ok(rows
            .into_iter()
            .take(limit)
            .map(|row| Hit {
                row,
                snippet: String::new(),
            })
            .collect());
    };
    let db = ready(home)?;
    let mut statement = db
        .prepare(&format!(
            "SELECT {COLUMNS}, snippet(note_text, 5, '', '', '…', 16) \
             FROM note_text t JOIN note_rows r ON r.owner = t.owner AND r.name = t.name \
             WHERE note_text MATCH ?1 AND t.owner = ?2 \
             ORDER BY rank"
        ))
        .map_err(db_error)?;
    let hits = statement
        .query_map(params![query, owner], |row| {
            Ok(Hit {
                row: row_of(row)?,
                snippet: row.get(8)?,
            })
        })
        .map_err(db_error)?;
    let hits: Vec<Hit> = hits.collect::<rusqlite::Result<_>>().map_err(db_error)?;
    Ok(hits
        .into_iter()
        .filter(|h| has_tags(&h.row, tags))
        .take(limit)
        .collect())
}
