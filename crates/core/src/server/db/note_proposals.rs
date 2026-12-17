// Note proposals: an agent never writes its person's note. It proposes new
// text for a note it was granted, with the revision it read and a one-line
// reason, or proposes a new note, and the proposal waits as a `note`
// approval for that person alone. The person accepts it, edits it first, or
// declines it; the server writes the accepted text itself, so the agent's
// session need not still run. A proposal never lapses.
//
// The database keeps the proposal and its question. Reading the note and
// writing it are the server's, which settles the proposal here after it
// wrote the note.

use super::approvals::NEW_NOTE;
use super::{Db, Level, now, sql};
use crate::server::Actor;
use crate::{Error, Result};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

pub const MAX_REASON: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoteProposalState {
    Pending,
    Accepted,
    Declined,
}

impl NoteProposalState {
    pub fn as_str(self) -> &'static str {
        match self {
            NoteProposalState::Pending => "pending",
            NoteProposalState::Accepted => "accepted",
            NoteProposalState::Declined => "declined",
        }
    }

    fn parse(text: &str) -> NoteProposalState {
        match text {
            "accepted" => NoteProposalState::Accepted,
            "declined" => NoteProposalState::Declined,
            _ => NoteProposalState::Pending,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteProposal {
    pub id: i64,
    pub name: String,
    // A new note, rather than new text for one there is.
    pub new: bool,
    // The revision the agent read, for a change to a note there is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub text: String,
    pub reason: String,
    // The agent that proposed it, as the history names it.
    pub proposed_by: String,
    // The project whose queue the question waits in.
    pub project: String,
    pub approval: i64,
    pub state: NoteProposalState,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<i64>,
    // The person edited the text before accepting it.
    #[serde(default)]
    pub edited: bool,
    // The revision the server wrote on accepting it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

const SELECT: &str = "SELECT p.id, p.name, p.base, p.text, p.reason, a.asked_by, a.project,
    p.approval_id, p.state, p.created_at, p.decided_at, p.edited, p.revision
    FROM note_proposals p JOIN approvals a ON a.id = p.approval_id";

fn proposal_row(row: &Row) -> rusqlite::Result<NoteProposal> {
    let base: Option<String> = row.get(2)?;
    Ok(NoteProposal {
        id: row.get(0)?,
        name: row.get(1)?,
        new: base.is_none(),
        base,
        text: row.get(3)?,
        reason: row.get(4)?,
        proposed_by: row.get(5)?,
        project: row.get(6)?,
        approval: row.get(7)?,
        state: NoteProposalState::parse(&row.get::<_, String>(8)?),
        created_at: row.get(9)?,
        decided_at: row.get(10)?,
        edited: row.get::<_, i64>(11)? != 0,
        revision: row.get(12)?,
    })
}

// Where the event log puts a note: its place on the server.
fn target(person_id: i64, name: &str) -> String {
    format!("notes/{person_id}/{name}")
}

// A one-line reason of some text.
pub fn check_reason(reason: &str) -> Result<()> {
    let reason = reason.trim();
    if reason.is_empty() || reason.len() > MAX_REASON || reason.contains(char::is_control) {
        return Err(Error::invalid(format!(
            "a proposal takes a one-line reason of at most {MAX_REASON} bytes: \
             what the change does and why"
        )));
    }
    Ok(())
}

impl Db {
    // An agent session proposes text for a note of its person's: new text
    // for the note it read at `base`, or, with no base, a new note. The
    // caller has checked the name, the text and that the session may read
    // the note. The same session proposing the same note again, while its
    // proposal waits, replaces that proposal, so a retry asks once.
    pub fn propose_note(
        &self,
        by: &Actor,
        project: &str,
        name: &str,
        base: Option<&str>,
        text: &str,
        reason: &str,
    ) -> Result<NoteProposal> {
        let Some(session) = by.session_id() else {
            return Err(Error::invalid(
                "a person writes their own note: only an agent proposes a change to one",
            ));
        };
        crate::notes::check_name(name)?;
        check_reason(reason)?;
        let reason = reason.trim();
        if text.trim().is_empty() {
            return Err(Error::invalid("a proposed note has some text"));
        }
        if text.len() > crate::notes::MAX_NOTE {
            return Err(Error::invalid(format!(
                "a note is at most {} bytes",
                crate::notes::MAX_NOTE
            )));
        }
        let base = base.map(str::trim);
        if base.is_some_and(str::is_empty) {
            return Err(Error::invalid(
                "a proposed revision names the revision it read as `base`",
            ));
        }
        crate::docs::check_part(project)?;
        self.check_access(by, project, Level::Read)?;

        let subject = match base {
            Some(_) => name.to_string(),
            None => format!("{name}{NEW_NOTE}"),
        };
        let details = format!("{by}: {reason}");
        let at = now();
        let open: Option<(i64, i64)> = self
            .conn
            .query_row(
                "SELECT id, approval_id FROM note_proposals
                 WHERE session_id = ?1 AND person_id = ?2 AND name = ?3 AND state = 'pending'
                 ORDER BY id DESC LIMIT 1",
                params![session, by.person_id, name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(sql)?;
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        let id =
            match open {
                Some((id, approval)) => {
                    tx.execute(
                    "UPDATE note_proposals SET base = ?2, text = ?3, reason = ?4, created_at = ?5
                     WHERE id = ?1",
                    params![id, base, text, reason, at],
                )
                .map_err(sql)?;
                    tx.execute(
                        "UPDATE approvals SET project = ?2, subject = ?3, details = ?4,
                     created_at = ?5 WHERE id = ?1",
                        params![approval, project, subject, details, at],
                    )
                    .map_err(sql)?;
                    id
                }
                None => {
                    tx.execute(
                        "INSERT INTO approvals (project, kind, subject, details, person_id,
                     session_id, asked_by, state, created_at, expires_at)
                     VALUES (?1, 'note', ?2, ?3, ?4, ?5, ?6, 'pending', ?7, ?8)",
                        params![
                            project,
                            subject,
                            details,
                            by.person_id,
                            session,
                            by.to_string(),
                            at,
                            i64::MAX
                        ],
                    )
                    .map_err(sql)?;
                    let approval = tx.last_insert_rowid();
                    tx.execute(
                    "INSERT INTO note_proposals (person_id, name, base, text, reason, session_id,
                     approval_id, state, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', ?8)",
                    params![by.person_id, name, base, text, reason, session, approval, at],
                )
                .map_err(sql)?;
                    tx.last_insert_rowid()
                }
            };
        tx.commit().map_err(sql)?;
        self.record(by, "note.propose", &target(by.person_id, name), None)?;
        self.stored_note_proposal(id)
    }

    fn stored_note_proposal(&self, id: i64) -> Result<NoteProposal> {
        self.conn
            .query_row(&format!("{SELECT} WHERE p.id = ?1"), [id], proposal_row)
            .optional()
            .map_err(sql)?
            .ok_or_else(|| Error::not_found(format!("no note proposal {id}")))
    }

    // A proposal as `by` sees it: the person whose note it is sees each of
    // theirs, an agent session only its own. Anyone else finds none.
    pub fn note_proposal(&self, by: &Actor, id: i64) -> Result<NoteProposal> {
        let found: Option<(i64, String)> = self
            .conn
            .query_row(
                "SELECT person_id, session_id FROM note_proposals WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(sql)?;
        match found {
            Some((person, session))
                if person == by.person_id && by.session_id().is_none_or(|own| own == session) =>
            {
                self.stored_note_proposal(id)
            }
            _ => Err(Error::not_found(format!("no note proposal {id}"))),
        }
    }

    // The proposal a `note` question asks about, for `by` as above.
    pub fn note_proposal_of(&self, by: &Actor, approval: i64) -> Result<NoteProposal> {
        let id: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM note_proposals WHERE approval_id = ?1",
                [approval],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?;
        match id {
            Some(id) => self.note_proposal(by, id),
            None => Err(Error::not_found(format!(
                "approval {approval} proposes no note"
            ))),
        }
    }

    // The proposals on the notes of `by`, the newest first: those that
    // wait, or every one when `all`. An agent session sees its own.
    pub fn note_proposals(&self, by: &Actor, all: bool) -> Result<Vec<NoteProposal>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{SELECT} WHERE p.person_id = ?1 AND (?2 OR p.state = 'pending')
                 AND (?3 IS NULL OR p.session_id = ?3)
                 ORDER BY p.created_at DESC, p.id DESC LIMIT 500"
            ))
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![by.person_id, all, by.session_id()], proposal_row)
            .map_err(sql)?;
        rows.collect::<rusqlite::Result<_>>().map_err(sql)
    }

    // The person settles a proposal on their note, after the server wrote
    // the note: `written` is the revision it wrote and whether they edited
    // the text first, or none when they declined it.
    pub fn settle_note_proposal(
        &self,
        by: &Actor,
        id: i64,
        written: Option<(&str, bool)>,
        note: Option<&str>,
    ) -> Result<NoteProposal> {
        self.check_may_settle(by, id)?;
        let note = note.map(str::trim).filter(|n| !n.is_empty());
        if let Some(note) = note
            && (note.len() > 1_000 || note.contains(char::is_control))
        {
            return Err(Error::invalid(
                "a note takes one line of at most 1000 bytes",
            ));
        }
        let proposal = self.note_proposal(by, id)?;
        let at = now();
        let accepted = written.is_some();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        let changed = tx
            .execute(
                "UPDATE note_proposals SET state = ?2, decided_at = ?3, edited = ?4,
                 revision = ?5 WHERE id = ?1 AND state = 'pending'",
                params![
                    id,
                    if accepted { "accepted" } else { "declined" },
                    at,
                    written.is_some_and(|(_, edited)| edited),
                    written.map(|(revision, _)| revision),
                ],
            )
            .map_err(sql)?;
        if changed == 0 {
            return Err(Error::conflict(format!(
                "the proposal for the note {} was decided a moment ago",
                proposal.name
            )));
        }
        let outcome = match written {
            Some((_, true)) => "accepted, edited",
            Some(_) => "accepted",
            None => "declined",
        };
        tx.execute(
            "UPDATE approvals SET state = ?2, decided_by = ?3, decider_id = ?4,
             decided_at = ?5, used_at = ?6, note = ?7 WHERE id = ?1",
            params![
                proposal.approval,
                if accepted { "used" } else { "denied" },
                by.to_string(),
                by.person_id,
                at,
                accepted.then_some(at),
                Some(match note {
                    Some(note) => format!("{outcome}: {note}"),
                    None => outcome.to_string(),
                })
            ],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        self.record(
            by,
            if accepted {
                "note.accept"
            } else {
                "note.decline"
            },
            &target(by.person_id, &proposal.name),
            None,
        )?;
        self.record(
            by,
            if accepted {
                "approval.approve"
            } else {
                "approval.deny"
            },
            &format!("{}#a{}", proposal.project, proposal.approval),
            None,
        )?;
        self.stored_note_proposal(id)
    }

    // Only the person whose note it is settles a proposal, and only while
    // it waits.
    pub fn check_may_settle(&self, by: &Actor, id: i64) -> Result<()> {
        if by.agent.is_some() {
            return Err(Error::permission(
                "an agent never accepts a change to a note: its person does, in the approvals \
                 queue or with `ag note accept`",
            ));
        }
        let proposal = self.note_proposal(by, id)?;
        if proposal.state != NoteProposalState::Pending {
            return Err(Error::conflict(format!(
                "the proposal for the note {} is already {}",
                proposal.name,
                proposal.state.as_str()
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::approvals::{ApprovalKind, ApprovalState};
    use super::super::{Level, NewSession};
    use super::*;

    fn person(db: &Db, name: &str) -> Actor {
        db.add_person(name).unwrap();
        db.authenticate(&db.add_person_token(name, "").unwrap())
            .unwrap()
            .unwrap()
    }

    fn setup() -> (Db, Actor, Actor, Actor) {
        let db = Db::in_memory();
        let ana = person(&db, "ana");
        let bo = person(&db, "bo");
        // "secret" is closed to everyone but bo.
        db.grant("bo", "secret", Level::Write).unwrap();
        let new = NewSession {
            agent: "claude".into(),
            machine: "dev".into(),
            ..Default::default()
        };
        let (_, token) = db.start_session(&ana, &new).unwrap();
        let claude = db.authenticate(&token).unwrap().unwrap();
        (db, ana, bo, claude)
    }

    #[test]
    fn a_proposal_waits_for_its_person_alone() {
        let (db, ana, bo, claude) = setup();
        assert!(
            db.propose_note(&ana, "web", "plan", Some("r1"), "x", "why")
                .is_err(),
            "a person writes, never proposes"
        );
        let proposed = db
            .propose_note(&claude, "web", "plan", Some("r1"), "new text", "tighter")
            .unwrap();
        assert!(!proposed.new);
        assert_eq!(proposed.state, NoteProposalState::Pending);
        let question = db.approval(proposed.approval).unwrap();
        assert_eq!(question.kind, ApprovalKind::Note);
        assert_eq!(question.what(), "change the note plan");
        assert_eq!(question.expires_at, i64::MAX);
        assert!(db.may_see_approval(&ana, &question));
        assert!(db.may_see_approval(&claude, &question));
        assert!(!db.may_see_approval(&bo, &question));
        assert!(db.may_decide_approval(&ana, &question));
        assert!(!db.may_decide_approval(&bo, &question));
        assert!(db.decide_approval(&ana, question.id, true, None).is_err());

        assert!(db.note_proposal(&bo, proposed.id).is_err());
        assert!(db.note_proposals(&bo, true).unwrap().is_empty());
        assert_eq!(db.note_proposals(&ana, false).unwrap().len(), 1);

        // Asking again replaces the proposal that waits.
        let again = db
            .propose_note(&claude, "web", "plan", Some("r2"), "newer", "tighter still")
            .unwrap();
        assert_eq!(again.id, proposed.id);
        assert_eq!(again.base.as_deref(), Some("r2"));
        assert_eq!(db.note_proposals(&ana, false).unwrap().len(), 1);

        assert!(
            db.settle_note_proposal(&claude, again.id, None, None)
                .is_err()
        );
        assert!(db.settle_note_proposal(&bo, again.id, None, None).is_err());
        let settled = db
            .settle_note_proposal(&ana, again.id, Some(("r3", true)), Some("thanks"))
            .unwrap();
        assert_eq!(settled.state, NoteProposalState::Accepted);
        assert_eq!(settled.revision.as_deref(), Some("r3"));
        assert!(settled.edited);
        let question = db.approval(settled.approval).unwrap();
        assert_eq!(question.state, ApprovalState::Used);
        assert_eq!(question.note.as_deref(), Some("accepted, edited: thanks"));
        assert!(db.settle_note_proposal(&ana, again.id, None, None).is_err());
        assert!(db.note_proposals(&ana, false).unwrap().is_empty());
        assert_eq!(db.note_proposals(&ana, true).unwrap().len(), 1);
    }

    #[test]
    fn a_new_note_is_proposed_without_a_base_and_can_be_declined() {
        let (db, ana, _, claude) = setup();
        let proposed = db
            .propose_note(&claude, "web", "prompt", None, "text", "you asked")
            .unwrap();
        assert!(proposed.new);
        let question = db.approval(proposed.approval).unwrap();
        assert_eq!(question.what(), "add the note prompt");
        let declined = db
            .settle_note_proposal(&ana, proposed.id, None, None)
            .unwrap();
        assert_eq!(declined.state, NoteProposalState::Declined);
        assert_eq!(
            db.approval(proposed.approval).unwrap().state,
            ApprovalState::Denied
        );
    }

    #[test]
    fn a_proposal_checks_its_input() {
        let (db, _, _, claude) = setup();
        for (name, base, text, reason) in [
            ("Plan", Some("r1"), "x", "why"),
            ("plan", Some(" "), "x", "why"),
            ("plan", Some("r1"), " ", "why"),
            ("plan", Some("r1"), "x", ""),
            ("plan", Some("r1"), "x", "two\nlines"),
        ] {
            assert!(
                db.propose_note(&claude, "web", name, base, text, reason)
                    .is_err(),
                "{name:?} {base:?} {text:?} {reason:?}"
            );
        }
        assert!(
            db.propose_note(&claude, "secret", "plan", None, "x", "why")
                .is_err()
        );
    }
}
