// Feedback on ag itself: an agent, or a person, that finds a bug, a missing
// command or a gap in the docs while using ag says so in one place, and the
// people who run the server read it and mark it handled. Each item records
// who sent it, from which machine and session, the version of ag and the
// command or tool it is about, so it can be followed up without asking.
//
// The same summary sent again while the first is still open adds to it
// rather than repeating it: the count says how often it was hit.
//
// Anyone on the server may send feedback and read it, except an item about
// a project they cannot read. Only a person changes an item's state: an
// agent reports, a person decides what came of it.

use super::{Db, now, sql};
use crate::server::Actor;
use crate::{Error, Result};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

const MAX_TITLE: usize = 200;
const MAX_BODY: usize = 20_000;
const MAX_ABOUT: usize = 200;
const MAX_VERSION: usize = 64;
const MAX_NOTE: usize = 4_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FeedbackKind {
    // Something in ag does not work as it says it does.
    Bug,
    // A command, option or tool that the work needed and ag lacks.
    Missing,
    // Help text, a skill or the docs say something wrong or leave it out.
    Docs,
    Other,
}

impl FeedbackKind {
    pub const ALL: [FeedbackKind; 4] = [
        FeedbackKind::Bug,
        FeedbackKind::Missing,
        FeedbackKind::Docs,
        FeedbackKind::Other,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            FeedbackKind::Bug => "bug",
            FeedbackKind::Missing => "missing",
            FeedbackKind::Docs => "docs",
            FeedbackKind::Other => "other",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FeedbackKind::Bug => "Bug",
            FeedbackKind::Missing => "Missing",
            FeedbackKind::Docs => "Docs",
            FeedbackKind::Other => "Other",
        }
    }

    pub fn parse(text: &str) -> Result<FeedbackKind> {
        match text {
            "bug" => Ok(FeedbackKind::Bug),
            "missing" => Ok(FeedbackKind::Missing),
            "docs" => Ok(FeedbackKind::Docs),
            "other" => Ok(FeedbackKind::Other),
            other => Err(Error::invalid(format!(
                "{other:?} is not a kind of feedback: use bug, missing, docs or other"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FeedbackState {
    Open,
    // Someone fixed it, or decided what to do about it.
    Handled,
    // Not a problem with ag, a duplicate, or nothing to do.
    Dismissed,
}

impl FeedbackState {
    pub fn as_str(self) -> &'static str {
        match self {
            FeedbackState::Open => "open",
            FeedbackState::Handled => "handled",
            FeedbackState::Dismissed => "dismissed",
        }
    }

    fn parse(text: &str) -> FeedbackState {
        match text {
            "handled" => FeedbackState::Handled,
            "dismissed" => FeedbackState::Dismissed,
            _ => FeedbackState::Open,
        }
    }
}

// How an item reached the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FeedbackVia {
    Cli,
    Mcp,
    Api,
}

impl FeedbackVia {
    pub fn as_str(self) -> &'static str {
        match self {
            FeedbackVia::Cli => "cli",
            FeedbackVia::Mcp => "mcp",
            FeedbackVia::Api => "api",
        }
    }

    fn parse(text: &str) -> FeedbackVia {
        match text {
            "cli" => FeedbackVia::Cli,
            "mcp" => FeedbackVia::Mcp,
            _ => FeedbackVia::Api,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Feedback {
    pub id: i64,
    pub kind: FeedbackKind,
    // One line: what is wrong or missing.
    pub title: String,
    // What the sender did, what happened, and what they expected.
    #[serde(default)]
    pub body: String,
    // The command or tool it is about, such as `ag docs put` or write_doc.
    #[serde(default)]
    pub about: String,
    // The project the sender worked in, when there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    // Who sent it, as the history names actors.
    pub sent_by: String,
    pub person: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    // The ag that sent it: the CLI's version, or the server's for a tool.
    #[serde(default)]
    pub version: String,
    pub via: FeedbackVia,
    pub state: FeedbackState,
    // How many times it was sent while open.
    pub count: i64,
    pub created_at: i64,
    // When it was last sent.
    pub last_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handled_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handled_at: Option<i64>,
    // The note of the last change of state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

// What a sender says. The server adds who, when and how it came.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewFeedback {
    #[serde(default)]
    pub kind: Option<String>,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub version: String,
}

// Which items a list holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FeedbackFilter {
    #[default]
    Open,
    Only(FeedbackState),
    All,
}

impl FeedbackFilter {
    pub fn parse(text: &str) -> Result<FeedbackFilter> {
        match text {
            "" | "open" => Ok(FeedbackFilter::Open),
            "handled" => Ok(FeedbackFilter::Only(FeedbackState::Handled)),
            "dismissed" => Ok(FeedbackFilter::Only(FeedbackState::Dismissed)),
            "all" => Ok(FeedbackFilter::All),
            other => Err(Error::invalid(format!(
                "{other:?} is not a feedback state: use open, handled, dismissed or all"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            FeedbackFilter::Open => "open",
            FeedbackFilter::Only(state) => state.as_str(),
            FeedbackFilter::All => "all",
        }
    }

    fn admits(self, state: FeedbackState) -> bool {
        match self {
            FeedbackFilter::Open => state == FeedbackState::Open,
            FeedbackFilter::Only(want) => state == want,
            FeedbackFilter::All => true,
        }
    }
}

fn text(value: &str, what: &str, max: usize, one_line: bool, may_be_empty: bool) -> Result<()> {
    if (!may_be_empty && value.trim().is_empty()) || value.len() > max {
        return Err(Error::invalid(format!(
            "feedback's {what} takes {}at most {max} bytes",
            if may_be_empty { "" } else { "some text and " }
        )));
    }
    if one_line && value.contains(['\n', '\r']) {
        return Err(Error::invalid(format!("feedback's {what} is one line")));
    }
    if value
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
    {
        return Err(Error::invalid(format!(
            "feedback's {what} may not hold control characters"
        )));
    }
    Ok(())
}

fn check_version(version: &str) -> Result<()> {
    let ok = version.len() <= MAX_VERSION
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'));
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "{version:?} is not a version of ag: letters, digits, . - and +, at most {MAX_VERSION}"
        )))
    }
}

const FEEDBACK_SELECT: &str = "SELECT f.id, f.kind, f.title, f.body, f.about, f.project,
    f.sent_by, p.name, f.agent, f.machine, f.session_id, f.version, f.via, f.state, f.count,
    f.created_at, f.last_at, f.updated_at, f.handled_by, f.handled_at, f.note
    FROM feedback f JOIN people p ON p.id = f.person_id";

fn feedback_row(row: &Row) -> rusqlite::Result<Feedback> {
    Ok(Feedback {
        id: row.get(0)?,
        kind: FeedbackKind::parse(&row.get::<_, String>(1)?).unwrap_or(FeedbackKind::Other),
        title: row.get(2)?,
        body: row.get(3)?,
        about: row.get(4)?,
        project: row.get(5)?,
        sent_by: row.get(6)?,
        person: row.get(7)?,
        agent: row.get(8)?,
        machine: row.get(9)?,
        session: row.get(10)?,
        version: row.get(11)?,
        via: FeedbackVia::parse(&row.get::<_, String>(12)?),
        state: FeedbackState::parse(&row.get::<_, String>(13)?),
        count: row.get(14)?,
        created_at: row.get(15)?,
        last_at: row.get(16)?,
        updated_at: row.get(17)?,
        handled_by: row.get(18)?,
        handled_at: row.get(19)?,
        note: row.get(20)?,
    })
}

impl Db {
    // Records what an actor sends. Without a project, an agent's is the one
    // its session works in. The same summary of the same kind, about the
    // same thing, while an earlier one is still open, counts once more on
    // that one, which comes back with its body kept and the newest added.
    pub fn send_feedback(
        &self,
        by: &Actor,
        input: &NewFeedback,
        via: FeedbackVia,
    ) -> Result<Feedback> {
        let kind = match input.kind.as_deref().map(str::trim) {
            None | Some("") => FeedbackKind::Other,
            Some(kind) => FeedbackKind::parse(kind)?,
        };
        let title = input.title.trim();
        text(title, "summary", MAX_TITLE, true, false)?;
        text(&input.body, "body", MAX_BODY, false, true)?;
        let about = input.about.trim();
        text(about, "command", MAX_ABOUT, true, true)?;
        let version = input.version.trim();
        check_version(version)?;
        let project = match input.project.as_deref().map(str::trim) {
            Some("") => None,
            Some(project) => {
                crate::docs::check_part(project)?;
                Some(project.to_string())
            }
            None => match by.session_id() {
                Some(session) => self.session(session)?.project,
                None => None,
            },
        };
        let at = now();
        let same: Option<(i64, String)> = self
            .conn
            .query_row(
                "SELECT id, body FROM feedback WHERE state = 'open' AND kind = ?1
                 AND lower(title) = lower(?2) AND lower(about) = lower(?3)
                 AND project IS ?4 ORDER BY id LIMIT 1",
                params![kind.as_str(), title, about, project],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(sql)?;
        let id = match same {
            Some((id, body)) => {
                let added = input.body.trim();
                let body = if added.is_empty() || body.contains(added) {
                    body
                } else if body.trim().is_empty() {
                    added.to_string()
                } else {
                    format!(
                        "{body}\n\n---\n\n{} ({by}):\n\n{added}",
                        crate::server::utc(at)
                    )
                };
                if body.len() > MAX_BODY {
                    // A full body keeps what it holds; the count still goes up.
                    self.conn
                        .execute(
                            "UPDATE feedback SET count = count + 1, last_at = ?2, updated_at = ?2
                             WHERE id = ?1",
                            params![id, at],
                        )
                        .map_err(sql)?;
                } else {
                    self.conn
                        .execute(
                            "UPDATE feedback SET count = count + 1, last_at = ?2, updated_at = ?2,
                             body = ?3 WHERE id = ?1",
                            params![id, at, body],
                        )
                        .map_err(sql)?;
                }
                id
            }
            None => {
                let seat = by.agent.as_ref();
                self.conn
                    .execute(
                        "INSERT INTO feedback (kind, title, body, about, project, person_id,
                         session_id, sent_by, agent, machine, version, via, state, count,
                         created_at, last_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 'open', 1,
                         ?13, ?13, ?13)",
                        params![
                            kind.as_str(),
                            title,
                            input.body.trim(),
                            about,
                            project,
                            by.person_id,
                            by.session_id(),
                            by.to_string(),
                            seat.map(|s| s.name.as_str()),
                            seat.map(|s| s.machine.as_str()),
                            version,
                            via.as_str(),
                            at
                        ],
                    )
                    .map_err(sql)?;
                self.conn.last_insert_rowid()
            }
        };
        self.record(by, "feedback.send", &format!("feedback#{id}"), None)?;
        self.feedback_item(id)
    }

    pub fn feedback_item(&self, id: i64) -> Result<Feedback> {
        self.conn
            .query_row(
                &format!("{FEEDBACK_SELECT} WHERE f.id = ?1"),
                [id],
                feedback_row,
            )
            .optional()
            .map_err(sql)?
            .ok_or_else(|| Error::not_found(format!("no feedback {id}")))
    }

    // Every item in a state, the newest sent first. The caller leaves out
    // what the reader may not see.
    pub fn feedback(&self, filter: FeedbackFilter) -> Result<Vec<Feedback>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{FEEDBACK_SELECT} ORDER BY f.last_at DESC, f.id DESC"
            ))
            .map_err(sql)?;
        let rows = stmt.query_map([], feedback_row).map_err(sql)?;
        let mut found = Vec::new();
        for item in rows {
            let item = item.map_err(sql)?;
            if filter.admits(item.state) {
                found.push(item);
            }
        }
        Ok(found)
    }

    // A person marks an item handled or dismissed, or opens it again.
    pub fn set_feedback_state(
        &self,
        by: &Actor,
        id: i64,
        state: FeedbackState,
        note: Option<&str>,
    ) -> Result<Feedback> {
        if by.agent.is_some() {
            return Err(Error::permission(
                "only a person marks feedback handled, dismissed or open: an agent sends it",
            ));
        }
        let note = note.map(str::trim).filter(|n| !n.is_empty());
        if let Some(note) = note {
            text(note, "note", MAX_NOTE, false, true)?;
        }
        let item = self.feedback_item(id)?;
        if item.state == state {
            return Err(Error::conflict(format!(
                "feedback {id} is already {}",
                state.as_str()
            )));
        }
        let at = now();
        let (handled_by, handled_at) = match state {
            FeedbackState::Open => (None, None),
            _ => (Some(by.to_string()), Some(at)),
        };
        self.conn
            .execute(
                "UPDATE feedback SET state = ?2, handled_by = ?3, handled_at = ?4, note = ?5,
                 updated_at = ?6 WHERE id = ?1",
                params![id, state.as_str(), handled_by, handled_at, note, at],
            )
            .map_err(sql)?;
        let action = match state {
            FeedbackState::Open => "reopen",
            FeedbackState::Handled => "handle",
            FeedbackState::Dismissed => "dismiss",
        };
        self.record(
            by,
            &format!("feedback.{action}"),
            &format!("feedback#{id}"),
            None,
        )?;
        self.feedback_item(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::NewSession;

    fn person(db: &Db, name: &str) -> Actor {
        db.add_person(name).unwrap();
        db.authenticate(&db.add_person_token(name, "").unwrap())
            .unwrap()
            .unwrap()
    }

    fn agent(db: &Db, by: &Actor, project: Option<&str>) -> Actor {
        let new = NewSession {
            agent: "claude".into(),
            machine: "dev".into(),
            project: project.map(str::to_string),
            ..Default::default()
        };
        let (_, token) = db.start_session(by, &new).unwrap();
        db.authenticate(&token).unwrap().unwrap()
    }

    fn ask(title: &str) -> NewFeedback {
        NewFeedback {
            kind: Some("missing".into()),
            title: title.into(),
            body: "ag docs has no status command".into(),
            about: "ag docs".into(),
            project: None,
            version: "0.17.1".into(),
        }
    }

    #[test]
    fn an_agent_sends_feedback_and_a_person_handles_it() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let claude = agent(&db, &ana, Some("fleet"));

        let sent = db
            .send_feedback(&claude, &ask("No way to mark a doc done"), FeedbackVia::Cli)
            .unwrap();
        assert_eq!(sent.kind, FeedbackKind::Missing);
        assert_eq!(sent.state, FeedbackState::Open);
        assert_eq!(sent.sent_by, "claude, started by Ana, on dev");
        assert_eq!(sent.person, "Ana");
        assert_eq!(sent.agent.as_deref(), Some("claude"));
        assert_eq!(sent.machine.as_deref(), Some("dev"));
        assert!(sent.session.is_some());
        // The session's project, since none was named.
        assert_eq!(sent.project.as_deref(), Some("fleet"));
        assert_eq!(sent.version, "0.17.1");
        assert_eq!(sent.via, FeedbackVia::Cli);
        assert_eq!(sent.count, 1);

        // The agent may not decide what came of it.
        let refused = db
            .set_feedback_state(&claude, sent.id, FeedbackState::Handled, None)
            .unwrap_err();
        assert_eq!(refused.kind(), crate::ErrorKind::Permission);

        let handled = db
            .set_feedback_state(
                &ana,
                sent.id,
                FeedbackState::Handled,
                Some("status command added"),
            )
            .unwrap();
        assert_eq!(handled.state, FeedbackState::Handled);
        assert_eq!(handled.handled_by.as_deref(), Some("Ana"));
        assert_eq!(handled.note.as_deref(), Some("status command added"));
        assert!(db.feedback(FeedbackFilter::Open).unwrap().is_empty());
        assert_eq!(db.feedback(FeedbackFilter::All).unwrap().len(), 1);
        assert!(
            db.set_feedback_state(&ana, sent.id, FeedbackState::Handled, None)
                .is_err()
        );

        let reopened = db
            .set_feedback_state(&ana, sent.id, FeedbackState::Open, None)
            .unwrap();
        assert_eq!(reopened.state, FeedbackState::Open);
        assert!(reopened.handled_by.is_none());
        let actions: Vec<String> = db
            .events(10)
            .unwrap()
            .into_iter()
            .map(|e| e.action)
            .collect();
        assert!(actions.contains(&"feedback.send".to_string()));
        assert!(actions.contains(&"feedback.handle".to_string()));
    }

    #[test]
    fn the_same_summary_sent_again_counts_on_the_open_item() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let claude = agent(&db, &ana, None);
        let first = db
            .send_feedback(&claude, &ask("No way to mark a doc done"), FeedbackVia::Cli)
            .unwrap();
        let mut again = ask("no way to mark a doc DONE");
        again.body = "Hit it again while closing the acer doc.".into();
        let second = db.send_feedback(&ana, &again, FeedbackVia::Mcp).unwrap();
        assert_eq!(second.id, first.id);
        assert_eq!(second.count, 2);
        assert!(second.body.starts_with("ag docs has no status command"));
        assert!(second.body.contains("Hit it again"), "{}", second.body);
        // Sending the same body once more adds nothing to it.
        let third = db.send_feedback(&ana, &again, FeedbackVia::Mcp).unwrap();
        assert_eq!(third.count, 3);
        assert_eq!(third.body, second.body);

        // Another kind, or once the first is handled, is a new item.
        let mut bug = ask("No way to mark a doc done");
        bug.kind = Some("bug".into());
        assert_ne!(
            db.send_feedback(&ana, &bug, FeedbackVia::Api).unwrap().id,
            first.id
        );
        db.set_feedback_state(&ana, first.id, FeedbackState::Dismissed, None)
            .unwrap();
        assert_ne!(
            db.send_feedback(&ana, &ask("No way to mark a doc done"), FeedbackVia::Cli)
                .unwrap()
                .id,
            first.id
        );
    }

    #[test]
    fn feedback_is_checked_before_it_is_kept() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let mut bad = ask("two\nlines");
        assert!(db.send_feedback(&ana, &bad, FeedbackVia::Cli).is_err());
        bad = ask(" ");
        assert!(db.send_feedback(&ana, &bad, FeedbackVia::Cli).is_err());
        bad = ask("fine");
        bad.kind = Some("praise".into());
        assert!(db.send_feedback(&ana, &bad, FeedbackVia::Cli).is_err());
        bad = ask("fine");
        bad.version = "1.0; DROP".into();
        assert!(db.send_feedback(&ana, &bad, FeedbackVia::Cli).is_err());
        bad = ask("fine");
        bad.project = Some("../etc".into());
        assert!(db.send_feedback(&ana, &bad, FeedbackVia::Cli).is_err());
        let mut plain = ask("fine");
        plain.kind = None;
        plain.version = String::new();
        let kept = db.send_feedback(&ana, &plain, FeedbackVia::Api).unwrap();
        assert_eq!(kept.kind, FeedbackKind::Other);
        assert!(kept.agent.is_none());
        assert!(kept.project.is_none());
        assert_eq!(FeedbackFilter::parse("").unwrap(), FeedbackFilter::Open);
        assert!(FeedbackFilter::parse("closed").is_err());
    }
}
