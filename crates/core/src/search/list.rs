// The doc lists of an ag server's web view, read from the catalog a page at
// a time, newest first. A page starts after the last row of the page before
// it (keyset paging, not an offset), so a list of thousands of docs reads
// only the rows it shows, and a write between two pages neither repeats a
// row nor skips one.

use super::{DocRow, ROW_COLUMNS, db_error, doc_row, open};
use crate::docs::{FINISHED, FINISHED_DISPOSITIONS, FINISHED_WORK, Scope};
use crate::{Error, Home, Result};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params_from_iter};
use std::collections::HashMap;

/// A doc's place in a list: `project/name`, or `/name` for a user doc.
/// It breaks a tie between docs changed in the same second.
pub fn place(project: Option<&str>, name: &str) -> String {
    format!("{}/{name}", project.unwrap_or(""))
}

/// Where a doc sits in a list that runs newest first. Written as
/// `<seconds>:<place>`, it names the last row of a page in a link to the
/// next one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub at: i64,
    pub place: String,
}

impl Cursor {
    pub fn of(project: Option<&str>, name: &str, at: i64) -> Cursor {
        Cursor {
            at,
            place: place(project, name),
        }
    }

    pub fn parse(text: &str) -> Option<Cursor> {
        let (at, place) = text.split_once(':')?;
        let at = at.parse().ok()?;
        let (_, name) = place.split_once('/')?;
        (!name.is_empty() && !name.contains('/')).then(|| Cursor {
            at,
            place: place.to_string(),
        })
    }
}

impl std::fmt::Display for Cursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.at, self.place)
    }
}

// The order of a list: newest first, then by place.
impl Ord for Cursor {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other
            .at
            .cmp(&self.at)
            .then_with(|| self.place.cmp(&other.place))
    }
}

impl PartialOrd for Cursor {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Which docs a list holds.
#[derive(Debug, Clone, Copy)]
pub enum Listing<'a> {
    /// The inbox: the user docs and the docs of these projects.
    Inbox(&'a [String]),
    /// A project's page: its docs and the user docs that name it.
    Project(&'a str),
}

/// The docs of a list that a page shows, as the project page's filters
/// choose them. The default shows every doc.
#[derive(Debug, Default)]
pub struct ListFilter {
    pub kind: Option<String>,
    pub disposition: Option<String>,
    pub work: Option<String>,
    pub status: Status,
}

#[derive(Debug, Default)]
pub enum Status {
    #[default]
    Any,
    /// The docs that are not finished.
    Active,
    Is(String),
}

/// One page of a list, and the cursor of its last row when older rows
/// follow.
#[derive(Debug, Default)]
pub struct Page {
    pub rows: Vec<DocRow>,
    pub older: Option<Cursor>,
}

/// A doc folder, or a whole docs folder, that could not be read in full.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    pub folder: String,
    pub why: String,
    /// Docs of it may have no row, so a list may leave them out.
    pub hides: bool,
}

/// How many docs a list holds, their open threads and the newest change.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Count {
    pub docs: usize,
    pub open: usize,
    pub at: Option<i64>,
}

/// The values a list's docs use, for its filters: each type, and each
/// status, work and disposition that docs have together.
#[derive(Debug, Default)]
pub struct Values {
    pub kinds: Vec<String>,
    pub states: Vec<(String, String, String)>,
}

/// The catalog, open for the queries of one page.
pub struct Catalog {
    db: Connection,
}

// The conditions of one query and the values they bind, in order.
#[derive(Default)]
struct Where {
    terms: Vec<String>,
    args: Vec<Value>,
}

impl Where {
    fn and(&mut self, term: &str, args: impl IntoIterator<Item = Value>) {
        self.terms.push(term.to_string());
        self.args.extend(args);
    }

    fn sql(&self) -> String {
        if self.terms.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", self.terms.join(" AND "))
        }
    }
}

fn text(value: &str) -> Value {
    Value::Text(value.to_string())
}

fn marks(n: usize) -> String {
    vec!["?"; n].join(", ")
}

// A user doc names a project when the project is one line of its
// `projects` column.
const NAMES_PROJECT: &str = "project IS NULL AND \
     instr(char(10) || projects || char(10), char(10) || ? || char(10)) > 0";

impl<'a> Listing<'a> {
    // The whole list as one condition.
    fn whole(&self, w: &mut Where) {
        match *self {
            Listing::Inbox([]) => w.and("project IS NULL", []),
            Listing::Inbox(projects) => w.and(
                &format!(
                    "(project IS NULL OR project IN ({}))",
                    marks(projects.len())
                ),
                projects.iter().map(|p| text(p)),
            ),
            Listing::Project(p) => w.and(
                &format!("(project = ? OR ({NAMES_PROJECT}))"),
                [text(p), text(p)],
            ),
        }
    }

    // The list as parts that each read in the order of an index, so that
    // a page reads its rows and no more.
    fn parts(&self) -> Vec<Where> {
        let mut parts = Vec::new();
        match *self {
            Listing::Inbox(projects) => {
                let mut user = Where::default();
                user.and("project IS NULL", []);
                parts.push(user);
                if !projects.is_empty() {
                    let mut own = Where::default();
                    own.and(
                        &format!("project IN ({})", marks(projects.len())),
                        projects.iter().map(|p| text(p)),
                    );
                    parts.push(own);
                }
            }
            Listing::Project(p) => {
                let mut own = Where::default();
                own.and("project = ?", [text(p)]);
                parts.push(own);
                let mut linked = Where::default();
                linked.and(NAMES_PROJECT, [text(p)]);
                parts.push(linked);
            }
        }
        parts
    }
}

impl ListFilter {
    fn apply(&self, w: &mut Where) {
        if let Some(kind) = &self.kind {
            w.and("kind = ? COLLATE NOCASE", [text(kind.trim())]);
        }
        if let Some(disposition) = &self.disposition {
            w.and("disposition = ? COLLATE NOCASE", [text(disposition.trim())]);
        }
        if let Some(work) = &self.work {
            w.and("work = ? COLLATE NOCASE", [text(work.trim())]);
        }
        match &self.status {
            Status::Any => {}
            Status::Is(status) => w.and("status = ? COLLATE NOCASE", [text(status.trim())]),
            // The stored values are trimmed, and `lower` folds ASCII alone,
            // as `docs::same_value` does.
            // As `docs::is_finished` reads a doc.
            Status::Active => w.and(
                &format!(
                    "NOT (lower(status) IN ({}) OR lower(work) IN ({}) \
                     OR (lower(status) = 'approved' AND lower(work) = 'none') \
                     OR lower(disposition) IN ({}))",
                    marks(FINISHED.len()),
                    marks(FINISHED_WORK.len()),
                    marks(FINISHED_DISPOSITIONS.len())
                ),
                FINISHED
                    .iter()
                    .chain(FINISHED_WORK.iter())
                    .chain(FINISHED_DISPOSITIONS.iter())
                    .map(|v| text(v)),
            ),
        }
    }
}

fn after(w: &mut Where, cursor: &Cursor) {
    w.and(
        "changed_at <= ? AND (changed_at < ? OR place > ?)",
        [
            Value::Integer(cursor.at),
            Value::Integer(cursor.at),
            text(&cursor.place),
        ],
    );
}

fn up_to(w: &mut Where, cursor: &Cursor) {
    w.and(
        "changed_at >= ? AND (changed_at > ? OR place <= ?)",
        [
            Value::Integer(cursor.at),
            Value::Integer(cursor.at),
            text(&cursor.place),
        ],
    );
}

// Of a folder in `doc_unread`: it is a docs folder, or a doc with no row.
const HIDES: &str = "NOT EXISTS (SELECT 1 FROM doc_rows WHERE doc_rows.folder = doc_unread.folder)";

fn of_scope(scope: Scope) -> Where {
    let mut w = Where::default();
    match scope {
        Scope::Project(p) => w.and("project = ?", [text(p)]),
        Scope::User => w.and("project IS NULL", []),
    }
    w
}

impl Catalog {
    /// Every read of one catalog sees the docs in one state, that of its
    /// first read.
    pub fn open(home: &Home) -> Result<Catalog> {
        let db = open(home)?;
        db.execute_batch("BEGIN").map_err(db_error)?;
        Ok(Catalog { db })
    }

    /// The docs of a list that could not be read in full, or a whole docs
    /// folder of it: its rows may be old or missing.
    pub fn unread(&self, listing: Listing) -> Result<Vec<Unread>> {
        let mut w = Where::default();
        match listing {
            Listing::Inbox(_) => listing.whole(&mut w),
            // Which projects a user doc names is not known without its row.
            Listing::Project(p) => w.and(
                &format!("(project = ? OR project IS NULL AND {HIDES})"),
                [text(p)],
            ),
        }
        self.unread_where(&w)
    }

    /// The same for the docs that `scope_rows` lists.
    pub fn scope_unread(&self, scope: Scope) -> Result<Vec<Unread>> {
        self.unread_where(&of_scope(scope))
    }

    /// The docs of one scope and of no other.
    pub fn scope_rows(&self, scope: Scope) -> Result<Vec<DocRow>> {
        self.rows(&of_scope(scope), "ORDER BY changed_at DESC, name")
    }

    fn unread_where(&self, w: &Where) -> Result<Vec<Unread>> {
        // Another version of ag that opens the index empties it.
        if self.state("catalog")?.is_none() {
            return Err(Error::new(
                "the doc index is empty until `ag server reindex` or the next start of the server fills it",
            ));
        }
        let sql = format!(
            "SELECT folder, why, {HIDES} FROM doc_unread {} ORDER BY folder",
            w.sql()
        );
        let mut statement = self.db.prepare(&sql).map_err(db_error)?;
        let rows = statement
            .query_map(params_from_iter(w.args.iter()), |row| {
                Ok(Unread {
                    folder: row.get(0)?,
                    why: row.get(1)?,
                    hides: row.get(2)?,
                })
            })
            .map_err(db_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_error)
    }

    /// When a rebuild last filled the catalog, in milliseconds since the
    /// epoch.
    pub fn built_at(&self) -> Result<i64> {
        let value = self.state("built_at")?;
        Ok(value.and_then(|v| v.parse().ok()).unwrap_or(0))
    }

    fn state(&self, key: &str) -> Result<Option<String>> {
        self.db
            .query_row(
                "SELECT value FROM catalog_state WHERE key = ?1",
                [key],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_error)
    }

    fn rows(&self, w: &Where, tail: &str) -> Result<Vec<DocRow>> {
        let mut statement = self
            .db
            .prepare_cached(&format!(
                "SELECT {ROW_COLUMNS} FROM doc_rows {} {tail}",
                w.sql()
            ))
            .map_err(db_error)?;
        let rows = statement
            .query_map(params_from_iter(w.args.iter()), doc_row)
            .map_err(db_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_error)
    }

    /// Up to `limit` rows of a list, newest first: the rows older than
    /// `before`, and with `through`, no row older than it.
    pub fn page(
        &self,
        listing: Listing,
        filter: &ListFilter,
        before: Option<&Cursor>,
        through: Option<&Cursor>,
        limit: usize,
    ) -> Result<Page> {
        let mut rows = Vec::new();
        for mut part in listing.parts() {
            filter.apply(&mut part);
            if let Some(cursor) = before {
                after(&mut part, cursor);
            }
            if let Some(cursor) = through {
                up_to(&mut part, cursor);
            }
            rows.extend(self.rows(
                &part,
                &format!("ORDER BY changed_at DESC, place LIMIT {}", limit + 1),
            )?);
        }
        rows.sort_by_cached_key(DocRow::cursor);
        let mut more = rows.len() > limit;
        rows.truncate(limit);
        let last = rows.last().map(DocRow::cursor);
        // A window that ends at `through` has older rows past its end.
        if let (false, Some(_), Some(last)) = (more, through, &last) {
            more = !self
                .page(listing, filter, Some(last), None, 1)?
                .rows
                .is_empty();
        }
        let older = if more { last } else { None };
        Ok(Page { rows, older })
    }

    /// The docs of a list that wait on a person: a plan that awaits
    /// approval, or an agent thread that waits on its owner. Newest first.
    pub fn needs(&self, listing: Listing) -> Result<Vec<DocRow>> {
        let mut w = Where::default();
        listing.whole(&mut w);
        // As the partial index `doc_rows_needs` reads it.
        w.and("(status = 'awaiting_approval' OR waiting > 0)", []);
        let mut rows = self.rows(&w, "")?;
        rows.sort_by_cached_key(DocRow::cursor);
        Ok(rows)
    }

    /// One doc of a project, by the name of its folder.
    pub fn doc(&self, project: &str, name: &str) -> Result<Option<DocRow>> {
        let mut w = Where::default();
        w.and(
            "folder = ?",
            [text(&format!("projects/{project}/docs/{name}"))],
        );
        Ok(self.rows(&w, "")?.into_iter().next())
    }

    /// How many docs a list holds, as a filter chooses them.
    pub fn count(&self, listing: Listing, filter: &ListFilter) -> Result<Count> {
        let mut w = Where::default();
        listing.whole(&mut w);
        filter.apply(&mut w);
        let sql = format!(
            "SELECT COUNT(*), COALESCE(SUM(open), 0), MAX(changed_at) FROM doc_rows {}",
            w.sql()
        );
        self.db
            .query_row(&sql, params_from_iter(w.args.iter()), |row| {
                Ok(Count {
                    docs: row.get::<_, i64>(0)? as usize,
                    open: row.get::<_, i64>(1)? as usize,
                    at: row.get(2)?,
                })
            })
            .map_err(db_error)
    }

    /// Each project's count, with the user docs that name it.
    pub fn by_project(&self, projects: &[String]) -> Result<HashMap<String, Count>> {
        let mut counts: HashMap<String, Count> = HashMap::new();
        if projects.is_empty() {
            return Ok(counts);
        }
        let sql = format!(
            "SELECT project, COUNT(*), COALESCE(SUM(open), 0), MAX(changed_at) FROM doc_rows \
             WHERE project IN ({}) GROUP BY project",
            marks(projects.len())
        );
        let mut statement = self.db.prepare(&sql).map_err(db_error)?;
        let own = statement
            .query_map(params_from_iter(projects.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    Count {
                        docs: row.get::<_, i64>(1)? as usize,
                        open: row.get::<_, i64>(2)? as usize,
                        at: row.get(3)?,
                    },
                ))
            })
            .map_err(db_error)?;
        for item in own {
            let (project, count) = item.map_err(db_error)?;
            counts.insert(project, count);
        }
        let mut statement = self
            .db
            .prepare(
                "SELECT projects, open, changed_at FROM doc_rows \
                 WHERE project IS NULL AND projects != ''",
            )
            .map_err(db_error)?;
        let linked = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)? as usize,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(db_error)?;
        for item in linked {
            let (named, open, at) = item.map_err(db_error)?;
            for project in named
                .split('\n')
                .filter(|p| projects.iter().any(|q| q == p))
            {
                let count = counts.entry(project.to_string()).or_default();
                count.docs += 1;
                count.open += open;
                count.at = count.at.max(Some(at));
            }
        }
        Ok(counts)
    }

    /// The values that a list's docs use, for its filters.
    pub fn values(&self, listing: Listing) -> Result<Values> {
        let mut w = Where::default();
        listing.whole(&mut w);
        let mut kinds = self
            .db
            .prepare(&format!("SELECT DISTINCT kind FROM doc_rows {}", w.sql()))
            .map_err(db_error)?;
        let kinds = kinds
            .query_map(params_from_iter(w.args.iter()), |row| row.get(0))
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)?;
        let mut states = self
            .db
            .prepare(&format!(
                "SELECT DISTINCT status, work, disposition FROM doc_rows {}",
                w.sql()
            ))
            .map_err(db_error)?;
        let states = states
            .query_map(params_from_iter(w.args.iter()), |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)?;
        Ok(Values { kinds, states })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_reads_back_and_orders_newest_first() {
        let c = Cursor::of(Some("demo"), "plan", 1700);
        assert_eq!(c.to_string(), "1700:demo/plan");
        assert_eq!(Cursor::parse("1700:demo/plan"), Some(c.clone()));
        assert_eq!(Cursor::parse("5:/note"), Some(Cursor::of(None, "note", 5)));
        for bad in [
            "",
            "x:demo/plan",
            "1700",
            "1700:plan",
            "1700:demo/",
            "1:a/b/c",
        ] {
            assert_eq!(Cursor::parse(bad), None, "{bad}");
        }
        let mut list = [
            Cursor::of(Some("b"), "x", 1),
            Cursor::of(Some("a"), "y", 1),
            Cursor::of(None, "z", 2),
        ];
        list.sort();
        let shown: Vec<String> = list.iter().map(Cursor::to_string).collect();
        assert_eq!(shown, ["2:/z", "1:a/y", "1:b/x"]);
    }
}
