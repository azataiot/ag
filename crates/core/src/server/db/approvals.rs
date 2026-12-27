// Approvals: an agent session asks a person for a yes before it does
// something risky, merges into a protected branch, uses guarded secrets, or
// opens a mail room that its person has not let it open on its own.
// The agent asks, a person approves or denies it in the web view or the CLI,
// and the agent's next try of the same thing uses the yes, once.
//
// Only agent sessions ask, since a person acts for themselves. Only a person
// decides, never an agent. A merge or a step is for anyone who may write in
// the project to decide; secrets are for the person who started the session
// that asks, since the vault is theirs, and so is a room, since only the
// person behind an agent decides what it may do.

use super::{Db, Level, Reach, now, sql};
use crate::server::Actor;
use crate::{Error, ErrorKind, Result};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

// How long a question waits for a person, by default and at most.
pub const DEFAULT_ASK_TTL: i64 = 60 * 60;
pub const MAX_ASK_TTL: i64 = 24 * 60 * 60;
// How long a yes stays good for the agent to use it.
pub const APPROVED_TTL: i64 = 30 * 60;

// How many approvals a list with answered ones goes back.
const LISTED: i64 = 500;

const MAX_SUBJECT: usize = 2_000;
const MAX_DETAILS: usize = 4_000;
const MAX_NOTE: usize = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalKind {
    // Using the secrets of a guarded layer.
    Secret,
    // Pushing or merging into a protected branch.
    Merge,
    // A command that the project marks as risky.
    Step,
    // An agent's change to a global skill, the hub's lists or the global
    // rules, which every agent of every project reads.
    Skill,
    // Opening a mail room, for an agent that its person has not let open
    // rooms on its own. The subject is the room's name.
    Room,
    // A new tag an agent proposes, `#name`, with each session's reason in
    // the details. It waits until a person decides, whenever that is: it
    // does not lapse with time or with the sessions that asked.
    Tag,
    // An agent's proposed text for one of its person's notes, or a new
    // note: the subject is the note's name, with ` (new)` after a new one.
    // Only that person sees it or decides it, since the note is theirs
    // alone, and like a tag it waits for them however long it takes.
    Note,
    // A yes on files of a doc: see `doc_requests`. It is answered on the
    // doc's page, where the text shows, and waits like a tag.
    Doc,
    // A kind that a newer ag added. Nobody asks for it or decides it here.
    #[serde(other)]
    Other,
}

// The kinds that `ApprovalKind::is_lasting` names, for SQL.
const LASTING: &str = "('tag', 'note', 'doc')";

impl ApprovalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ApprovalKind::Secret => "secret",
            ApprovalKind::Merge => "merge",
            ApprovalKind::Step => "step",
            ApprovalKind::Skill => "skill",
            ApprovalKind::Room => "room",
            ApprovalKind::Tag => "tag",
            ApprovalKind::Note => "note",
            ApprovalKind::Doc => "doc",
            ApprovalKind::Other => "other",
        }
    }

    pub fn parse(text: &str) -> Result<ApprovalKind> {
        match text {
            "secret" => Ok(ApprovalKind::Secret),
            "merge" => Ok(ApprovalKind::Merge),
            "step" => Ok(ApprovalKind::Step),
            "skill" => Ok(ApprovalKind::Skill),
            "room" => Ok(ApprovalKind::Room),
            "tag" => Ok(ApprovalKind::Tag),
            "note" => Ok(ApprovalKind::Note),
            "doc" => Ok(ApprovalKind::Doc),
            other => Err(Error::invalid(format!(
                "{other:?} is not a kind of approval: use secret, merge, step, skill, room, tag, note or doc"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalState {
    // Waiting for a person.
    Pending,
    // A person said yes, and the agent has not used it yet.
    Approved,
    Denied,
    // The agent did what it asked for, once.
    Used,
    // No one answered in time, the yes was not used in time, or the session
    // that asked has ended.
    Expired,
}

impl ApprovalState {
    pub fn as_str(self) -> &'static str {
        match self {
            ApprovalState::Pending => "pending",
            ApprovalState::Approved => "approved",
            ApprovalState::Denied => "denied",
            ApprovalState::Used => "used",
            ApprovalState::Expired => "expired",
        }
    }

    // Whether the question is over: nothing more happens to it.
    pub fn is_final(self) -> bool {
        !matches!(self, ApprovalState::Pending | ApprovalState::Approved)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub id: i64,
    pub project: String,
    pub kind: ApprovalKind,
    // What the agent wants to do, exactly: the command or the layer.
    pub subject: String,
    #[serde(default)]
    pub details: String,
    // The agent that asked, as the history names it, and the person behind it.
    pub asked_by: String,
    pub person: String,
    pub session: String,
    pub state: ApprovalState,
    pub created_at: i64,
    // When a pending question lapses, or an approved one stops being good.
    pub expires_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_at: Option<i64>,
}

impl Approval {
    // "merge into main" and the like, for lists and messages.
    pub fn what(&self) -> String {
        let first = self.subject.lines().next().unwrap_or_default();
        match self.kind {
            ApprovalKind::Secret => format!("use the {first} secrets"),
            ApprovalKind::Merge | ApprovalKind::Step => format!("run {first}"),
            ApprovalKind::Skill => first.to_string(),
            ApprovalKind::Room => format!("open the room {first}"),
            ApprovalKind::Tag => format!("add the tag {first}"),
            ApprovalKind::Note => match first.strip_suffix(NEW_NOTE) {
                Some(name) => format!("add the note {name}"),
                None => format!("change the note {first}"),
            },
            ApprovalKind::Doc => format!("approve the {first}"),
            ApprovalKind::Other => first.to_string(),
        }
    }

    // Whether the question lasts until a person decides it: it does not
    // lapse with time or with the session that asked.
    pub fn is_lasting(&self) -> bool {
        self.kind.is_lasting()
    }
}

impl ApprovalKind {
    pub fn is_lasting(self) -> bool {
        matches!(
            self,
            ApprovalKind::Tag | ApprovalKind::Note | ApprovalKind::Doc
        )
    }
}

// After the name in the subject of a note question that proposes a new note.
pub const NEW_NOTE: &str = " (new)";

// What an agent asks for.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NewApproval {
    pub kind: Option<ApprovalKind>,
    pub subject: String,
    #[serde(default)]
    pub details: String,
    // Seconds the question waits for a person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl: Option<i64>,
    // Use a yes that waits for this same thing at once, so the agent's
    // second try is one call. A pending or missing one is asked as usual.
    #[serde(default, rename = "use")]
    pub consume: bool,
}

// Which approvals a list holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ApprovalFilter {
    // Pending and approved: the questions still open.
    #[default]
    Open,
    Only(ApprovalState),
    All,
}

impl ApprovalFilter {
    pub fn parse(text: &str) -> Result<ApprovalFilter> {
        Ok(match text {
            "" | "open" => ApprovalFilter::Open,
            "pending" => ApprovalFilter::Only(ApprovalState::Pending),
            "approved" => ApprovalFilter::Only(ApprovalState::Approved),
            "denied" => ApprovalFilter::Only(ApprovalState::Denied),
            "used" => ApprovalFilter::Only(ApprovalState::Used),
            "expired" => ApprovalFilter::Only(ApprovalState::Expired),
            "all" => ApprovalFilter::All,
            other => {
                return Err(Error::invalid(format!(
                    "{other:?} is not an approval state: use open, pending, approved, \
                     denied, used, expired or all"
                )));
            }
        })
    }

    fn admits(self, state: ApprovalState) -> bool {
        match self {
            ApprovalFilter::Open => !state.is_final(),
            ApprovalFilter::Only(want) => state == want,
            ApprovalFilter::All => true,
        }
    }
}

fn text(value: &str, what: &str, max: usize, may_be_empty: bool) -> Result<()> {
    if (!may_be_empty && value.trim().is_empty()) || value.len() > max {
        return Err(Error::invalid(format!(
            "an approval's {what} takes {}at most {max} bytes",
            if may_be_empty { "" } else { "some text and " }
        )));
    }
    if value
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
    {
        return Err(Error::invalid(format!(
            "an approval's {what} may not hold control characters"
        )));
    }
    Ok(())
}

const APPROVAL_SELECT: &str = "SELECT a.id, a.project, a.kind, a.subject, a.details,
    a.asked_by, p.name, a.session_id, a.state, a.created_at, a.expires_at,
    a.decided_by, a.decided_at, a.note, a.used_at, s.ended_at,
    d.closed_why IS NOT NULL
    FROM approvals a
    JOIN people p ON p.id = a.person_id
    JOIN sessions s ON s.id = a.session_id
    LEFT JOIN doc_requests d ON d.approval_id = a.id";

// The state as of `at`: a stored pending or approved one lapses with time,
// and with the end of the session that asked.
fn state_at(stored: &str, expires_at: i64, ended: bool, at: i64) -> ApprovalState {
    match stored {
        "denied" => ApprovalState::Denied,
        "used" => ApprovalState::Used,
        _ if ended || at >= expires_at => ApprovalState::Expired,
        "approved" => ApprovalState::Approved,
        _ => ApprovalState::Pending,
    }
}

fn approval_row(row: &Row) -> rusqlite::Result<Approval> {
    let stored: String = row.get(8)?;
    let expires_at: i64 = row.get(10)?;
    let ended: Option<i64> = row.get(15)?;
    let kind = ApprovalKind::parse(&row.get::<_, String>(2)?).unwrap_or(ApprovalKind::Other);
    // A doc question that was taken back or closed ended with no answer.
    let closed: bool = row.get(16)?;
    // A tag or note proposal and a doc request wait for a person, however
    // long, and outlive the sessions on them.
    let lasting = kind.is_lasting();
    Ok(Approval {
        id: row.get(0)?,
        project: row.get(1)?,
        kind,
        subject: row.get(3)?,
        details: row.get(4)?,
        asked_by: row.get(5)?,
        person: row.get(6)?,
        session: row.get(7)?,
        state: if closed {
            ApprovalState::Expired
        } else {
            state_at(
                &stored,
                if lasting { i64::MAX } else { expires_at },
                ended.is_some() && !lasting,
                now(),
            )
        },
        created_at: row.get(9)?,
        expires_at,
        decided_by: row.get(11)?,
        decided_at: row.get(12)?,
        note: row.get(13)?,
        used_at: row.get(14)?,
    })
}

impl Db {
    // An agent session asks for a yes. The same session asking the same
    // thing again gets the question it already has, so a retried command
    // never piles up questions; with `consume`, a yes that waits is used.
    pub fn ask_approval(&self, by: &Actor, project: &str, ask: &NewApproval) -> Result<Approval> {
        let Some(session) = by.session_id() else {
            return Err(Error::invalid(
                "only an agent session asks for a yes: a person just goes ahead",
            ));
        };
        crate::docs::check_part(project)?;
        let Some(kind) = ask.kind else {
            return Err(Error::invalid(
                "an approval needs a kind: secret, merge, step, skill or room",
            ));
        };
        if kind == ApprovalKind::Tag {
            return Err(Error::invalid(
                "a new tag is asked for with `ag tags propose` or the propose_tag tool",
            ));
        }
        if kind == ApprovalKind::Note {
            return Err(Error::invalid(
                "a change to a note is proposed with the propose_note_revision or \
                 propose_note tool",
            ));
        }
        if kind == ApprovalKind::Doc {
            return Err(Error::invalid(
                "approval of a doc is asked for with `ag docs ask` or the \
                 request_doc_approval tool",
            ));
        }
        if kind == ApprovalKind::Other {
            return Err(Error::invalid(
                "an approval needs a kind: secret, merge, step, skill or room",
            ));
        }
        text(&ask.subject, "subject", MAX_SUBJECT, false)?;
        text(&ask.details, "details", MAX_DETAILS, true)?;
        let ttl = ask.ttl.unwrap_or(DEFAULT_ASK_TTL);
        if !(60..=MAX_ASK_TTL).contains(&ttl) {
            return Err(Error::invalid(format!(
                "an approval waits between 60 and {MAX_ASK_TTL} seconds"
            )));
        }
        self.check_access(by, project, Level::Read)?;

        let subject = ask.subject.trim();
        if let Some(open) = self.open_approval(session, project, kind, subject)? {
            if open.state == ApprovalState::Approved && ask.consume {
                return self.use_approval(by, open.id);
            }
            return Ok(open);
        }
        let at = now();
        self.conn
            .execute(
                "INSERT INTO approvals (project, kind, subject, details, person_id, session_id,
                 asked_by, state, created_at, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', ?8, ?9)",
                params![
                    project,
                    kind.as_str(),
                    subject,
                    ask.details,
                    by.person_id,
                    session,
                    by.to_string(),
                    at,
                    at + ttl
                ],
            )
            .map_err(sql)?;
        let id = self.conn.last_insert_rowid();
        self.record(by, "approval.ask", &format!("{project}#a{id}"), None)?;
        self.approval(id)
    }

    // The newest pending or approved question of a session for one thing.
    pub(super) fn open_approval(
        &self,
        session: &str,
        project: &str,
        kind: ApprovalKind,
        subject: &str,
    ) -> Result<Option<Approval>> {
        let found = self
            .conn
            .query_row(
                &format!(
                    "{APPROVAL_SELECT} WHERE a.session_id = ?1 AND a.project = ?2
                     AND a.kind = ?3 AND a.subject = ?4 AND a.state IN ('pending', 'approved')
                     ORDER BY a.id DESC LIMIT 1"
                ),
                params![session, project, kind.as_str(), subject],
                approval_row,
            )
            .optional()
            .map_err(sql)?;
        Ok(found.filter(|a| !a.state.is_final()))
    }

    pub fn approval(&self, id: i64) -> Result<Approval> {
        self.conn
            .query_row(
                &format!("{APPROVAL_SELECT} WHERE a.id = ?1"),
                [id],
                approval_row,
            )
            .optional()
            .map_err(sql)?
            .ok_or_else(|| Error::not_found(format!("no approval {id}")))
    }

    // The approvals of some projects, or of all when `projects` is None,
    // the newest first. A list that holds answered ones stops at the newest
    // LISTED; the open ones all come, since one left out waits unseen.
    pub fn approvals(
        &self,
        projects: Option<&[String]>,
        filter: ApprovalFilter,
    ) -> Result<Vec<Approval>> {
        let open = match filter {
            ApprovalFilter::Open => true,
            ApprovalFilter::Only(state) => !state.is_final(),
            ApprovalFilter::All => false,
        };
        // As `state_at` finds the state: a lapsed one is stored as open.
        let which = if open {
            format!(
                "WHERE a.state IN ('pending', 'approved') AND (a.kind IN {LASTING}
                 OR (s.ended_at IS NULL AND a.expires_at > {})) ORDER BY a.id DESC",
                now()
            )
        } else {
            format!("ORDER BY a.id DESC LIMIT {LISTED}")
        };
        let mut stmt = self
            .conn
            .prepare(&format!("{APPROVAL_SELECT} {which}"))
            .map_err(sql)?;
        let rows = stmt.query_map([], approval_row).map_err(sql)?;
        let mut found = Vec::new();
        for approval in rows {
            let approval = approval.map_err(sql)?;
            let wanted = projects.is_none_or(|p| p.contains(&approval.project));
            if wanted && filter.admits(approval.state) {
                found.push(approval);
            }
        }
        Ok(found)
    }

    // A person says yes or no to a pending question.
    pub fn decide_approval(
        &self,
        by: &Actor,
        id: i64,
        yes: bool,
        note: Option<&str>,
    ) -> Result<Approval> {
        if by.agent.is_some() {
            return Err(Error::permission(
                "an agent never approves: a person does, in the web view or with \
                 `ag approvals approve`",
            ));
        }
        if let Some(note) = note {
            text(note, "note", MAX_NOTE, true)?;
        }
        let approval = self.approval(id)?;
        if approval.kind == ApprovalKind::Tag {
            return Err(Error::invalid(format!(
                "approval {id} proposes a tag, which `ag tags approve` or `ag tags decline` decides"
            )));
        }
        if approval.kind == ApprovalKind::Note {
            return Err(Error::invalid(format!(
                "approval {id} proposes a note's text, which `ag note accept` or \
                 `ag note decline` decides"
            )));
        }
        if approval.kind == ApprovalKind::Doc {
            return Err(Error::invalid(format!(
                "approval {id} asks about the text of a doc: a person answers it on the page {}",
                self.doc_request(id)?.page()
            )));
        }
        self.check_may_decide(by, &approval)?;
        match approval.state {
            ApprovalState::Pending => {}
            ApprovalState::Expired => {
                return Err(Error::conflict(format!(
                    "approval {id} has expired: the agent asks again if it still wants to"
                )));
            }
            other => {
                return Err(Error::conflict(format!(
                    "approval {id} is already {}",
                    other.as_str()
                )));
            }
        }
        let at = now();
        let (state, expires_at) = if yes {
            ("approved", at + APPROVED_TTL)
        } else {
            ("denied", approval.expires_at)
        };
        let changed = self
            .conn
            .execute(
                "UPDATE approvals SET state = ?2, expires_at = ?3, decided_by = ?4,
                 decider_id = ?5, decided_at = ?6, note = ?7
                 WHERE id = ?1 AND state = 'pending'",
                params![
                    id,
                    state,
                    expires_at,
                    by.to_string(),
                    by.person_id,
                    at,
                    note
                ],
            )
            .map_err(sql)?;
        if changed == 0 {
            return Err(Error::conflict(format!(
                "approval {id} was decided a moment ago"
            )));
        }
        let action = if yes { "approve" } else { "deny" };
        self.record(
            by,
            &format!("approval.{action}"),
            &format!("{}#a{id}", approval.project),
            None,
        )?;
        self.approval(id)
    }

    // Whether this person decides this question; errors say who does.
    pub(super) fn check_may_decide(&self, by: &Actor, approval: &Approval) -> Result<()> {
        match approval.kind {
            ApprovalKind::Secret if by.person_id != self.approval_person_id(approval.id)? => {
                Err(Error::permission(format!(
                    "only {}, who started that session, approves the use of their secrets",
                    approval.person
                )))
            }
            ApprovalKind::Secret => Ok(()),
            // A global change reaches every project, so a project's writers
            // do not decide it: the person whose agent asked does.
            ApprovalKind::Skill if by.person_id != self.approval_person_id(approval.id)? => {
                Err(Error::permission(format!(
                    "only {}, whose agent asked, approves a change to what every agent reads",
                    approval.person
                )))
            }
            ApprovalKind::Skill => Ok(()),
            ApprovalKind::Room if by.person_id != self.approval_person_id(approval.id)? => {
                Err(Error::permission(format!(
                    "only {}, whose agent asked, lets it open a room",
                    approval.person
                )))
            }
            ApprovalKind::Room => Ok(()),
            // Each person whose agent proposed or joined the tag decides it.
            ApprovalKind::Tag if !self.on_tag_approval(by.person_id, approval.id)? => {
                Err(Error::permission(format!(
                    "only {}, whose agent proposed it, decides a proposed tag",
                    self.tag_deciders(approval.id)?.join(" or ")
                )))
            }
            ApprovalKind::Tag => Ok(()),
            // A note is its person's alone: no one else decides on it.
            ApprovalKind::Note if by.person_id != self.approval_person_id(approval.id)? => {
                Err(Error::permission(format!(
                    "only {}, whose note it is, decides a change to it",
                    approval.person
                )))
            }
            ApprovalKind::Note => Ok(()),
            // A doc in the user scope belongs to no project, so the person
            // whose agent asked answers for it.
            ApprovalKind::Doc if self.doc_request(approval.id)?.user => {
                if by.person_id == self.approval_person_id(approval.id)? {
                    Ok(())
                } else {
                    Err(Error::permission(format!(
                        "only {}, whose agent asked, approves this doc",
                        approval.person
                    )))
                }
            }
            ApprovalKind::Merge | ApprovalKind::Step | ApprovalKind::Doc => {
                self.check_access(by, &approval.project, Level::Write)
            }
            ApprovalKind::Other => Err(Error::permission(
                "this ag does not know what the question asks: update ag",
            )),
        }
    }

    // Whether this actor may decide this question, for pages that show a
    // button only to those who may press it.
    pub fn may_decide_approval(&self, by: &Actor, approval: &Approval) -> bool {
        self.decides_approval(by, approval).unwrap_or(false)
    }

    // The same, with a database that cannot answer told apart from a no.
    pub fn decides_approval(&self, by: &Actor, approval: &Approval) -> Result<bool> {
        if by.agent.is_some() || approval.state != ApprovalState::Pending {
            return Ok(false);
        }
        match self.check_may_decide(by, approval) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == ErrorKind::Permission => Ok(false),
            Err(e) => Err(e),
        }
    }

    // The questions that this actor may decide now, by their ids: those that
    // `sees_approval` and `decides_approval` allow in a project they read.
    // Every page counts them, so nothing of what was asked is read.
    pub fn approvals_to_decide(&self, by: &Actor, reach: &Reach) -> Result<Vec<i64>> {
        if by.agent.is_some() {
            return Ok(Vec::new());
        }
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT a.id, a.project, a.kind, a.person_id = ?1,
                 EXISTS (SELECT 1 FROM tag_proposal_sessions t
                         WHERE t.approval_id = a.id AND t.person_id = ?1),
                 EXISTS (SELECT 1 FROM doc_requests d
                         WHERE d.approval_id = a.id AND d.scope = 'user')
                 FROM approvals a JOIN sessions s ON s.id = a.session_id
                 WHERE a.state = 'pending' AND (a.kind IN {LASTING}
                 OR (s.ended_at IS NULL AND a.expires_at > ?2)) ORDER BY a.id"
            ))
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![by.person_id, now()], |row| {
                let kind = ApprovalKind::parse(&row.get::<_, String>(2)?);
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    kind.unwrap_or(ApprovalKind::Other),
                    row.get::<_, bool>(3)?,
                    row.get::<_, bool>(4)?,
                    row.get::<_, bool>(5)?,
                ))
            })
            .map_err(sql)?;
        let mut found = Vec::new();
        for row in rows {
            let (id, project, kind, own, proposed, user_doc) = row.map_err(sql)?;
            let decides = match kind {
                ApprovalKind::Secret
                | ApprovalKind::Skill
                | ApprovalKind::Room
                | ApprovalKind::Note => own,
                ApprovalKind::Tag => proposed,
                ApprovalKind::Doc if user_doc => own,
                ApprovalKind::Merge | ApprovalKind::Step | ApprovalKind::Doc => {
                    reach.can(&project, Level::Write)
                }
                ApprovalKind::Other => false,
            };
            if decides && reach.reads_queue(&project) {
                found.push(id);
            }
        }
        Ok(found)
    }

    // The questions of the projects in reach that time alone can end, by their
    // ids: pending, or with a yes that nobody used yet. A page that lists them
    // is out of date when one lapses, which is no write. A note question never
    // does, and shows to its person alone, so none is here.
    pub fn lapsing_approvals(&self, reach: &Reach) -> Result<Vec<i64>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT a.id, a.project FROM approvals a
                 JOIN sessions s ON s.id = a.session_id
                 WHERE a.state IN ('pending', 'approved')
                 AND a.kind NOT IN {LASTING}
                 AND s.ended_at IS NULL AND a.expires_at > ?1 ORDER BY a.id"
            ))
            .map_err(sql)?;
        let rows = stmt
            .query_map([now()], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(sql)?;
        let mut found = Vec::new();
        for row in rows {
            let (id, project) = row.map_err(sql)?;
            if reach.reads(&project) {
                found.push(id);
            }
        }
        Ok(found)
    }

    // Whether this actor sees this question at all. A note question shows
    // only to the person whose note it is, and to their agents, since the
    // name, the reason and the text are theirs alone. So does a question
    // about a doc in the user scope, which is in no project. Every other kind
    // shows to whoever reads its project, which the caller checks.
    pub fn may_see_approval(&self, by: &Actor, approval: &Approval) -> bool {
        self.sees_approval(by, approval).unwrap_or(false)
    }

    // The same, with a database that cannot answer told apart from a no.
    pub fn sees_approval(&self, by: &Actor, approval: &Approval) -> Result<bool> {
        let private = match approval.kind {
            ApprovalKind::Note => true,
            ApprovalKind::Doc => self.doc_request(approval.id)?.user,
            _ => false,
        };
        Ok(!private || self.approval_person_id(approval.id)? == by.person_id)
    }

    pub(super) fn approval_person_id(&self, id: i64) -> Result<i64> {
        self.conn
            .query_row("SELECT person_id FROM approvals WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .map_err(sql)
    }

    // The session that asked uses its yes, once.
    pub fn use_approval(&self, by: &Actor, id: i64) -> Result<Approval> {
        let approval = self.approval(id)?;
        if by.session_id() != Some(approval.session.as_str()) {
            return Err(Error::permission(format!(
                "approval {id} belongs to another session"
            )));
        }
        if approval.kind == ApprovalKind::Doc {
            return Err(Error::invalid(format!(
                "approval {id} asks about a doc: `ag approvals show {id}` says whether its yes holds"
            )));
        }
        if approval.state != ApprovalState::Approved {
            return Err(Error::conflict(format!(
                "approval {id} is {}, not approved",
                approval.state.as_str()
            )));
        }
        let changed = self
            .conn
            .execute(
                "UPDATE approvals SET state = 'used', used_at = ?2
                 WHERE id = ?1 AND state = 'approved'",
                params![id, now()],
            )
            .map_err(sql)?;
        if changed == 0 {
            return Err(Error::conflict(format!("approval {id} was used already")));
        }
        self.record(
            by,
            "approval.use",
            &format!("{}#a{id}", approval.project),
            None,
        )?;
        self.approval(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::{NewDocRequest, NewSession};

    fn person(db: &Db, name: &str) -> Actor {
        db.add_person(name).unwrap();
        db.authenticate(&db.add_person_token(name, "").unwrap())
            .unwrap()
            .unwrap()
    }

    fn agent(db: &Db, by: &Actor) -> Actor {
        let new = NewSession {
            agent: "claude".into(),
            machine: "dev".into(),
            ..Default::default()
        };
        let (_, token) = db.start_session(by, &new).unwrap();
        db.authenticate(&token).unwrap().unwrap()
    }

    fn merge(subject: &str) -> NewApproval {
        NewApproval {
            kind: Some(ApprovalKind::Merge),
            subject: subject.into(),
            ..Default::default()
        }
    }

    #[test]
    fn an_agent_asks_a_person_says_yes_and_the_agent_uses_it_once() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let claude = agent(&db, &ana);

        let asked = db
            .ask_approval(&claude, "demo", &merge("git push origin main"))
            .unwrap();
        assert_eq!(asked.state, ApprovalState::Pending);
        assert_eq!(asked.person, "Ana");
        assert_eq!(asked.asked_by, "claude, started by Ana, on dev");
        assert_eq!(asked.what(), "run git push origin main");

        // Asking again gives the same question, used or not.
        let again = db
            .ask_approval(
                &claude,
                "demo",
                &NewApproval {
                    consume: true,
                    ..merge("git push origin main")
                },
            )
            .unwrap();
        assert_eq!(again.id, asked.id);
        assert_eq!(again.state, ApprovalState::Pending);

        let yes = db
            .decide_approval(&ana, asked.id, true, Some("go"))
            .unwrap();
        assert_eq!(yes.state, ApprovalState::Approved);
        assert_eq!(yes.decided_by.as_deref(), Some("Ana"));

        let used = db
            .ask_approval(
                &claude,
                "demo",
                &NewApproval {
                    consume: true,
                    ..merge("git push origin main")
                },
            )
            .unwrap();
        assert_eq!(used.id, asked.id);
        assert_eq!(used.state, ApprovalState::Used);

        // The yes is spent: the next try asks anew.
        let next = db
            .ask_approval(&claude, "demo", &merge("git push origin main"))
            .unwrap();
        assert_ne!(next.id, asked.id);
        assert_eq!(next.state, ApprovalState::Pending);
    }

    #[test]
    fn only_people_decide_and_only_agents_ask() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let claude = agent(&db, &ana);

        let err = db
            .ask_approval(&ana, "demo", &merge("git push origin main"))
            .unwrap_err();
        assert!(err.to_string().contains("only an agent session asks"));

        let asked = db
            .ask_approval(&claude, "demo", &merge("gh pr merge 4"))
            .unwrap();
        let err = db
            .decide_approval(&claude, asked.id, true, None)
            .unwrap_err();
        assert!(err.to_string().contains("an agent never approves"));

        let no = db
            .decide_approval(&ana, asked.id, false, Some("not yet"))
            .unwrap();
        assert_eq!(no.state, ApprovalState::Denied);
        assert_eq!(no.note.as_deref(), Some("not yet"));
        let err = db.decide_approval(&ana, asked.id, true, None).unwrap_err();
        assert!(err.to_string().contains("already denied"));
        let err = db.use_approval(&claude, asked.id).unwrap_err();
        assert!(err.to_string().contains("denied, not approved"));
    }

    #[test]
    fn secrets_are_for_their_own_person_to_approve() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let sam = person(&db, "Sam");
        let claude = agent(&db, &ana);

        let asked = db
            .ask_approval(
                &claude,
                "demo",
                &NewApproval {
                    kind: Some(ApprovalKind::Secret),
                    subject: "production".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(asked.what(), "use the production secrets");
        assert!(!db.may_decide_approval(&sam, &asked));
        let err = db.decide_approval(&sam, asked.id, true, None).unwrap_err();
        assert!(err.to_string().contains("only Ana"));
        assert!(db.may_decide_approval(&ana, &asked));
        db.decide_approval(&ana, asked.id, true, None).unwrap();

        // A merge is for anyone who may write in the project.
        let merge = db
            .ask_approval(&claude, "demo", &merge("git merge feature"))
            .unwrap();
        assert!(db.may_decide_approval(&sam, &merge));
    }

    #[test]
    fn a_global_skill_change_is_for_its_own_person_to_approve() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let sam = person(&db, "Sam");
        let claude = agent(&db, &ana);
        let asked = db
            .ask_approval(
                &claude,
                "demo",
                &NewApproval {
                    kind: Some(ApprovalKind::Skill),
                    subject: "change the global skill review to 0a1b2c3d4e5f".into(),
                    details: "+ a new line".into(),
                    consume: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(asked.kind, ApprovalKind::Skill);
        assert_eq!(
            asked.what(),
            "change the global skill review to 0a1b2c3d4e5f"
        );
        assert!(!db.may_decide_approval(&sam, &asked));
        assert!(db.decide_approval(&sam, asked.id, true, None).is_err());
        db.decide_approval(&ana, asked.id, true, None).unwrap();
        assert_eq!(ApprovalKind::parse("skill").unwrap(), ApprovalKind::Skill);
    }

    #[test]
    fn questions_lapse_with_time_and_with_their_session() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let claude = agent(&db, &ana);

        let asked = db
            .ask_approval(&claude, "demo", &merge("git push origin main"))
            .unwrap();
        db.conn
            .execute(
                "UPDATE approvals SET expires_at = ?2 WHERE id = ?1",
                params![asked.id, now() - 1],
            )
            .unwrap();
        assert_eq!(db.approval(asked.id).unwrap().state, ApprovalState::Expired);
        let err = db.decide_approval(&ana, asked.id, true, None).unwrap_err();
        assert!(err.to_string().contains("expired"));

        // A lapsed one is not reused: the agent's next try asks anew.
        let fresh = db
            .ask_approval(&claude, "demo", &merge("git push origin main"))
            .unwrap();
        assert_ne!(fresh.id, asked.id);
        assert_eq!(
            db.approvals(None, ApprovalFilter::Open)
                .unwrap()
                .iter()
                .map(|a| a.id)
                .collect::<Vec<_>>(),
            vec![fresh.id]
        );

        db.end_session(&claude, claude.session_id().unwrap())
            .unwrap();
        assert_eq!(db.approval(fresh.id).unwrap().state, ApprovalState::Expired);
        assert!(db.approvals(None, ApprovalFilter::Open).unwrap().is_empty());
        assert_eq!(db.approvals(None, ApprovalFilter::All).unwrap().len(), 2);
    }

    #[test]
    fn an_open_question_is_listed_however_many_came_after_it() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let claude = agent(&db, &ana);
        let first = db
            .ask_approval(&claude, "demo", &merge("git push origin main"))
            .unwrap();
        for i in 0..=LISTED {
            let next = db
                .ask_approval(&claude, "demo", &merge(&format!("gh pr merge {i}")))
                .unwrap();
            db.decide_approval(&ana, next.id, false, None).unwrap();
        }
        for filter in [
            ApprovalFilter::Open,
            ApprovalFilter::Only(ApprovalState::Pending),
        ] {
            let open = db.approvals(None, filter).unwrap();
            assert_eq!(open.iter().map(|a| a.id).collect::<Vec<_>>(), [first.id]);
        }
    }

    // The light count and the page's own list have one answer, for each kind of
    // question, each way that one ends and each kind of reader.
    #[test]
    fn the_questions_to_decide_are_those_that_a_page_offers_an_answer_to() {
        let db = Db::in_memory();
        let [ana, sam, cy, bo] = ["Ana", "Sam", "Cy", "Bo"].map(|name| person(&db, name));
        for (name, level) in [
            ("Ana", Level::Write),
            ("Sam", Level::Read),
            ("Cy", Level::Write),
            ("Bo", Level::Read),
        ] {
            db.grant(name, "closed", level).unwrap();
        }
        let ask_all = |by: &Actor, tag: &str| {
            for project in ["demo", "closed"] {
                for kind in [
                    ApprovalKind::Secret,
                    ApprovalKind::Merge,
                    ApprovalKind::Step,
                    ApprovalKind::Skill,
                    ApprovalKind::Room,
                ] {
                    let ask = NewApproval {
                        kind: Some(kind),
                        ..merge("alpha")
                    };
                    db.ask_approval(by, project, &ask).unwrap();
                }
                db.propose_tag(by, project, &format!("{tag}-{project}"), "why")
                    .unwrap();
                db.propose_note(by, project, &format!("{tag}-{project}"), None, "x", "why")
                    .unwrap();
                for scope in [Some(project), None] {
                    let ask = NewDocRequest {
                        doc: format!("{tag}-{project}"),
                        label: "plan".into(),
                        files: vec![("index.md".into(), "hash".into())],
                        ..Default::default()
                    };
                    let asked = db.ask_doc_request(by, scope, &ask);
                    let writes = db.reach(by).unwrap().can(project, Level::Write);
                    assert_eq!(asked.is_ok(), scope.is_none() || writes);
                }
            }
        };
        let change = |by: &Actor, set: &str| {
            let sql = format!("UPDATE approvals SET {set} WHERE session_id = ?1");
            let changed = db.conn.execute(&sql, [by.session_id().unwrap()]).unwrap();
            assert_eq!(changed, 18, "{set}");
        };
        let agents = ["open", "lapsed", "approved", "ended"].map(|name| {
            let by = agent(&db, &ana);
            ask_all(&by, name);
            by
        });
        change(&agents[1], "expires_at = 1");
        change(&agents[2], "state = 'approved'");
        db.end_session(&agents[3], agents[3].session_id().unwrap())
            .unwrap();
        // Sam joins a tag of Ana's agent, and Bo asks before losing access.
        let joined = agent(&db, &sam);
        db.propose_tag(&joined, "demo", "open-demo", "why").unwrap();
        ask_all(&agent(&db, &bo), "gone");
        db.revoke_access("Bo", "closed").unwrap();

        let offered = |by: &Actor| {
            let reach = db.reach(by).unwrap();
            let mut ids: Vec<i64> = db
                .approvals(None, ApprovalFilter::Open)
                .unwrap()
                .iter()
                .filter(|a| reach.reads_queue(&a.project))
                .filter(|a| db.sees_approval(by, a).unwrap())
                .filter(|a| db.decides_approval(by, a).unwrap())
                .map(|a| a.id)
                .collect();
            ids.sort_unstable();
            ids
        };
        let counts = [&ana, &sam, &cy, &bo].map(|by| {
            let found = db.approvals_to_decide(by, &db.reach(by).unwrap()).unwrap();
            assert_eq!(found, offered(by), "{by}");
            found.len()
        });
        // Ana's own 18, the tags, notes and docs of two agents that are gone, a
        // merge and a step of Bo in each project, and Bo's doc in one. Their own
        // docs are in no project, so Bo still answers for both.
        assert_eq!(counts, [39, 9, 15, 15]);
        let by = &agents[0];
        assert!(offered(by).is_empty());
        assert!(
            db.approvals_to_decide(by, &db.reach(by).unwrap())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_question_nobody_can_check_is_an_error_and_not_a_no() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let sam = person(&db, "Sam");
        let claude = agent(&db, &ana);
        let ask = NewApproval {
            kind: Some(ApprovalKind::Secret),
            ..merge("production")
        };
        let asked = db.ask_approval(&claude, "demo", &ask).unwrap();
        assert!(db.decides_approval(&ana, &asked).unwrap());
        assert!(!db.decides_approval(&sam, &asked).unwrap());
        db.conn
            .execute_batch("ALTER TABLE approvals RENAME TO gone")
            .unwrap();
        assert!(db.decides_approval(&ana, &asked).is_err());
        assert!(
            db.approvals_to_decide(&ana, &db.reach(&ana).unwrap())
                .is_err()
        );
        let note = Approval {
            kind: ApprovalKind::Note,
            ..asked
        };
        assert!(db.sees_approval(&ana, &note).is_err());
        assert!(!db.may_see_approval(&ana, &note));
    }

    #[test]
    fn a_question_checks_its_input() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let claude = agent(&db, &ana);
        let err = db
            .ask_approval(
                &claude,
                "demo",
                &NewApproval {
                    subject: "x".into(),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(err.to_string().contains("needs a kind"));
        let err = db.ask_approval(&claude, "demo", &merge("  ")).unwrap_err();
        assert!(err.to_string().contains("subject"));
        let err = db
            .ask_approval(
                &claude,
                "demo",
                &NewApproval {
                    ttl: Some(5),
                    ..merge("x")
                },
            )
            .unwrap_err();
        assert!(err.to_string().contains("between 60"));
        assert!(ApprovalFilter::parse("nope").is_err());
        assert!(ApprovalKind::parse("nope").is_err());
    }
}
