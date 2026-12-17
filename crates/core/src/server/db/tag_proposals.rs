// Tag proposals: an agent that needs a tag the list lacks proposes it with
// a one-line reason. The tag waits as pending, and only the sessions on its
// proposal put it on items until a person decides. A second session that
// proposes the same name joins the open proposal, so a person sees one
// question per tag in the approvals queue, with every reason.
//
// The person whose agent proposed or joined decides: approve it, approve
// it as an alias of a tag that exists (its items move there), rename it and
// approve, or decline it, which takes it off every item. A proposal never
// lapses: it waits for a person, after the sessions on it have ended.
//
// The database moves tasks and the vocabulary; the doc files that carry the
// tag are rewritten by the server, from what a decision answers.

use super::approvals::{Approval, ApprovalState};
use super::tags::{Tag, TagState};
use super::{Db, Level, now, sql};
use crate::server::Actor;
use crate::tags::{check_description, closest, normalize};
use crate::{Error, Result};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

// What a proposal answers. `existing` when the name is a tag in use, or an
// alias of one, so the agent just uses `tag`; `joined` when the session
// joined a proposal that was open already. `close` names a tag in use that
// is close to the name, which the agent may want instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposed {
    pub tag: Tag,
    pub existing: bool,
    pub joined: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close: Option<String>,
}

// One session's reason on a proposal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalReason {
    pub by: String,
    pub person: String,
    pub reason: String,
    pub at: i64,
}

// An open proposal, for the tags list and its page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagProposal {
    pub tag: String,
    pub project: String,
    pub approval: i64,
    pub created_at: i64,
    pub reasons: Vec<ProposalReason>,
}

// How a person decides a proposed tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagDecision {
    Approve,
    // Approve as an alias of a tag in use: the items move to it.
    AliasOf(String),
    // Approve under another name: the items move to it.
    RenameTo(String),
    Decline,
}

// What a decision did: the proposed name, and the tag its items carry now,
// or none when it was declined and taken off them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagDecided {
    pub from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    pub approval: Approval,
}

const MAX_REASON: usize = crate::tags::MAX_DESCRIPTION;

impl Db {
    // An agent session proposes a tag, or joins the open proposal of it.
    pub fn propose_tag(
        &self,
        by: &Actor,
        project: &str,
        name: &str,
        reason: &str,
    ) -> Result<Proposed> {
        let Some(session) = by.session_id() else {
            return Err(Error::invalid(format!(
                "a person adds a tag, with `ag tags add {} \"what it is for\"`: \
                 only an agent proposes one",
                name.trim().trim_start_matches('#')
            )));
        };
        let name = normalize(name)?;
        let reason = reason.trim();
        check_description(reason).map_err(|_| {
            Error::invalid(format!(
                "a proposal takes a one-line reason of at most {MAX_REASON} characters: \
                 why the item needs #{name}"
            ))
        })?;
        crate::docs::check_part(project)?;
        self.check_access(by, project, Level::Read)?;

        if let Some(tag) = self.alias_of(&name)? {
            return self.existing_answer(&tag);
        }
        match self.tag(&name)? {
            Some(tag) if tag.state == TagState::Approved => return self.existing_answer(&name),
            Some(tag) if tag.state == TagState::Retired => {
                return Err(Error::conflict(format!(
                    "#{name} is retired: a person brings it back with \
                     `ag tags add {name} \"what it is for\"`"
                )));
            }
            Some(_) => return self.join_proposal(by, session, &name, reason),
            None => {}
        }

        let known = self.known_names();
        let close = closest(&name, known.iter().map(String::as_str)).map(str::to_string);
        let at = now();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        tx.execute(
            "INSERT INTO tags (name, description, state, created_by, created_at, updated_at)
             VALUES (?1, ?2, 'pending', ?3, ?4, ?4)",
            params![name, reason, by.to_string(), at],
        )
        .map_err(sql)?;
        tx.execute(
            "INSERT INTO tag_proposals (tag, state, created_at) VALUES (?1, 'pending', ?2)",
            params![name, at],
        )
        .map_err(sql)?;
        let proposal = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO approvals (project, kind, subject, details, person_id, session_id,
             asked_by, state, created_at, expires_at)
             VALUES (?1, 'tag', ?2, ?3, ?4, ?5, ?6, 'pending', ?7, ?8)",
            params![
                project,
                format!("#{name}"),
                format!("{by}: {reason}"),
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
            "INSERT INTO tag_proposal_sessions (proposal_id, session_id, person_id, approval_id,
             reason, joined_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![proposal, session, by.person_id, approval, reason, at],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        self.record(by, "tag.propose", &format!("#{name}"), None)?;
        Ok(Proposed {
            tag: self.saved_tag(&name)?,
            existing: false,
            joined: false,
            approval: Some(approval),
            close,
        })
    }

    fn existing_answer(&self, name: &str) -> Result<Proposed> {
        Ok(Proposed {
            tag: self.saved_tag(name)?,
            existing: true,
            joined: false,
            approval: None,
            close: None,
        })
    }

    fn saved_tag(&self, name: &str) -> Result<Tag> {
        self.tag(name)?
            .ok_or_else(|| Error::new(format!("#{name} is not there")))
    }

    // A second session puts its reason on the open proposal of a tag.
    fn join_proposal(
        &self,
        by: &Actor,
        session: &str,
        name: &str,
        reason: &str,
    ) -> Result<Proposed> {
        let (proposal, approval) = self.open_proposal(name)?.ok_or_else(|| {
            Error::conflict(format!(
                "#{name} waits as a tag with no open proposal: a person decides it"
            ))
        })?;
        let on: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM tag_proposal_sessions WHERE proposal_id = ?1 AND session_id = ?2",
                params![proposal, session],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?;
        if on.is_none() {
            let tx = self.conn.unchecked_transaction().map_err(sql)?;
            tx.execute(
                "INSERT INTO tag_proposal_sessions (proposal_id, session_id, person_id,
                 approval_id, reason, joined_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![proposal, session, by.person_id, approval, reason, now()],
            )
            .map_err(sql)?;
            tx.execute(
                "UPDATE approvals SET details = details || char(10) || ?2 WHERE id = ?1",
                params![approval, format!("{by}: {reason}")],
            )
            .map_err(sql)?;
            tx.commit().map_err(sql)?;
            self.record(by, "tag.join", &format!("#{name}"), None)?;
        }
        Ok(Proposed {
            tag: self.saved_tag(name)?,
            existing: false,
            joined: true,
            approval: Some(approval),
            close: None,
        })
    }

    // The open proposal of a tag and its question, if it has one.
    fn open_proposal(&self, name: &str) -> Result<Option<(i64, i64)>> {
        self.conn
            .query_row(
                "SELECT p.id, s.approval_id FROM tag_proposals p
                 JOIN tag_proposal_sessions s ON s.proposal_id = p.id
                 WHERE p.tag = ?1 AND p.state = 'pending' AND s.approval_id IS NOT NULL
                 ORDER BY s.joined_at LIMIT 1",
                [name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(sql)
    }

    // Every proposal that waits on a person, the oldest first.
    pub fn tag_proposals(&self) -> Result<Vec<TagProposal>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT p.tag, a.project, a.id, p.created_at, s.reason, s.joined_at,
                 x.agent, x.machine, pe.name
                 FROM tag_proposals p
                 JOIN tag_proposal_sessions s ON s.proposal_id = p.id
                 JOIN approvals a ON a.id = s.approval_id
                 JOIN sessions x ON x.id = s.session_id
                 JOIN people pe ON pe.id = s.person_id
                 WHERE p.state = 'pending'
                 ORDER BY p.created_at, p.id, s.joined_at",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    ProposalReason {
                        reason: row.get(4)?,
                        at: row.get(5)?,
                        by: format!(
                            "{}, started by {}, on {}",
                            row.get::<_, String>(6)?,
                            row.get::<_, String>(8)?,
                            row.get::<_, String>(7)?
                        ),
                        person: row.get(8)?,
                    },
                ))
            })
            .map_err(sql)?;
        let mut found: Vec<TagProposal> = Vec::new();
        for row in rows {
            let (tag, project, approval, created_at, reason) = row.map_err(sql)?;
            match found.last_mut() {
                Some(last) if last.tag == tag => last.reasons.push(reason),
                _ => found.push(TagProposal {
                    tag,
                    project,
                    approval,
                    created_at,
                    reasons: vec![reason],
                }),
            }
        }
        Ok(found)
    }

    // Whether this person's agent proposed or joined the tag of a question.
    pub(super) fn on_tag_approval(&self, person_id: i64, approval: i64) -> Result<bool> {
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM tag_proposal_sessions WHERE approval_id = ?1 AND person_id = ?2",
                params![approval, person_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?;
        Ok(found.is_some())
    }

    // The people who decide the tag of a question.
    pub fn tag_deciders(&self, approval: i64) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT DISTINCT p.name FROM tag_proposal_sessions s
                 JOIN people p ON p.id = s.person_id WHERE s.approval_id = ?1 ORDER BY p.name",
            )
            .map_err(sql)?;
        stmt.query_map([approval], |row| row.get(0))
            .map_err(sql)?
            .collect::<rusqlite::Result<_>>()
            .map_err(sql)
    }

    // A person decides a proposed tag, named as the agent proposed it.
    pub fn decide_tag(
        &self,
        by: &Actor,
        name: &str,
        decision: &TagDecision,
        note: Option<&str>,
    ) -> Result<TagDecided> {
        if by.agent.is_some() {
            return Err(Error::permission(
                "an agent never decides a proposed tag: a person does, in the approvals \
                 queue or with `ag tags approve`",
            ));
        }
        let name = normalize(name)?;
        let note = note.map(str::trim).filter(|n| !n.is_empty());
        if let Some(note) = note
            && (note.len() > 1_000 || note.contains(char::is_control))
        {
            return Err(Error::invalid(
                "a note takes one line of at most 1000 bytes",
            ));
        }
        let Some((proposal, approval)) = self.open_proposal(&name)? else {
            return Err(match self.tag(&name)? {
                Some(tag) if tag.state != TagState::Pending => {
                    Error::conflict(format!("#{name} is not waiting on a decision"))
                }
                _ => Error::not_found(format!("no proposal of #{name} waits on a decision")),
            });
        };
        let question = self.approval(approval)?;
        self.check_may_decide(by, &question)?;
        if question.state != ApprovalState::Pending {
            return Err(Error::conflict(format!("#{name} was decided a moment ago")));
        }

        // Where the items go, checked before anything changes.
        let to = match decision {
            TagDecision::Approve => Some(name.clone()),
            TagDecision::Decline => None,
            TagDecision::AliasOf(other) => {
                let other = normalize(other)?;
                let target = self.resolve_tag(&other)?.ok_or_else(|| {
                    Error::not_found(format!("#{other} is not a tag to alias #{name} to"))
                })?;
                if target == name {
                    return Err(Error::invalid(format!(
                        "#{name} cannot be an alias of itself"
                    )));
                }
                match self.tag(&target)?.map(|t| t.state) {
                    Some(TagState::Approved) => Some(target),
                    _ => {
                        return Err(Error::conflict(format!(
                            "#{target} is not a tag in use: alias #{name} to one that is"
                        )));
                    }
                }
            }
            TagDecision::RenameTo(new) => {
                let new = normalize(new)?;
                if new == name {
                    return Err(Error::invalid(format!(
                        "#{name} is the proposed name already: approve it as it is"
                    )));
                }
                if self.resolve_tag(&new)?.is_some() {
                    return Err(Error::conflict(format!(
                        "#{new} is a tag or an alias already: approve #{name} as an alias of it"
                    )));
                }
                Some(new)
            }
        };

        let at = now();
        let actor = by.to_string();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        let outcome = match (decision, &to) {
            (TagDecision::Approve, _) => {
                tx.execute(
                    "UPDATE tags SET state = 'approved', updated_at = ?2 WHERE name = ?1",
                    params![name, at],
                )
                .map_err(sql)?;
                "approved".to_string()
            }
            (TagDecision::AliasOf(_), Some(target)) => {
                tx.execute(
                    "INSERT OR IGNORE INTO item_tags (kind, project, item, tag, position)
                     SELECT kind, project, item, ?2, position FROM item_tags WHERE tag = ?1",
                    params![name, target],
                )
                .map_err(sql)?;
                tx.execute("DELETE FROM tags WHERE name = ?1", [&name])
                    .map_err(sql)?;
                tx.execute(
                    "INSERT INTO tag_aliases (alias, tag, created_by, created_at)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![name, target, actor, at],
                )
                .map_err(sql)?;
                format!("alias of #{target}")
            }
            (TagDecision::RenameTo(_), Some(new)) => {
                tx.execute(
                    "INSERT INTO tags (name, description, state, created_by, created_at,
                     updated_at)
                     SELECT ?2, description, 'approved', created_by, created_at, ?3 FROM tags
                     WHERE name = ?1",
                    params![name, new, at],
                )
                .map_err(sql)?;
                tx.execute(
                    "INSERT OR IGNORE INTO item_tags (kind, project, item, tag, position)
                     SELECT kind, project, item, ?2, position FROM item_tags WHERE tag = ?1",
                    params![name, new],
                )
                .map_err(sql)?;
                tx.execute("DELETE FROM tags WHERE name = ?1", [&name])
                    .map_err(sql)?;
                format!("renamed to #{new}")
            }
            _ => {
                tx.execute("DELETE FROM tags WHERE name = ?1", [&name])
                    .map_err(sql)?;
                "declined".to_string()
            }
        };
        let yes = to.is_some();
        tx.execute(
            "UPDATE tag_proposals SET state = ?2, decided_by = ?3, decided_at = ?4, outcome = ?5
             WHERE id = ?1",
            params![
                proposal,
                if yes { "approved" } else { "declined" },
                actor,
                at,
                outcome
            ],
        )
        .map_err(sql)?;
        // A yes needs no using by the agent: the tag is in use at once.
        let changed = tx
            .execute(
                "UPDATE approvals SET state = ?2, decided_by = ?3, decider_id = ?4,
                 decided_at = ?5, used_at = ?6, note = ?7
                 WHERE id = ?1 AND state = 'pending'",
                params![
                    approval,
                    if yes { "used" } else { "denied" },
                    actor,
                    by.person_id,
                    at,
                    yes.then_some(at),
                    note.map(|n| format!("{outcome}: {n}"))
                        .or_else(|| Some(outcome.clone()))
                ],
            )
            .map_err(sql)?;
        if changed == 0 {
            return Err(Error::conflict(format!("#{name} was decided a moment ago")));
        }
        tx.commit().map_err(sql)?;
        let action = match decision {
            TagDecision::Approve => "tag.approve",
            TagDecision::AliasOf(_) => "tag.alias",
            TagDecision::RenameTo(_) => "tag.rename",
            TagDecision::Decline => "tag.decline",
        };
        self.record(by, action, &format!("#{name}"), None)?;
        self.record(
            by,
            if yes {
                "approval.approve"
            } else {
                "approval.deny"
            },
            &format!("{}#a{approval}", question.project),
            None,
        )?;
        Ok(TagDecided {
            from: name,
            to,
            approval: self.approval(approval)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::NewSession;
    use crate::server::db::approvals::ApprovalKind;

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

    fn names(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn an_agent_proposes_a_tag_and_only_its_sessions_use_it() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        db.add_tag(&ana, "macos", "Apple's desktop system").unwrap();
        let first = agent(&db, &ana);
        let second = agent(&db, &ana);

        // A tag in use, or its alias, is just the answer.
        let known = db
            .propose_tag(&first, "demo", "#MacOS", "for the dock")
            .unwrap();
        assert!(known.existing && known.approval.is_none());
        assert_eq!(known.tag.name, "macos");

        let proposed = db
            .propose_tag(&first, "demo", "macos-sonoma", "notes for macOS 15")
            .unwrap();
        assert!(!proposed.existing && !proposed.joined);
        assert_eq!(proposed.tag.state, TagState::Pending);
        let question = db.approval(proposed.approval.unwrap()).unwrap();
        assert_eq!(question.kind, ApprovalKind::Tag);
        assert_eq!(question.what(), "add the tag #macos-sonoma");
        assert_eq!(question.state, ApprovalState::Pending);

        assert_eq!(
            db.check_tags(&first, &names(&["macos-sonoma"]), &[])
                .unwrap(),
            ["macos-sonoma"]
        );
        let refused = db
            .check_tags(&second, &names(&["macos-sonoma"]), &[])
            .unwrap_err();
        assert!(refused.to_string().contains("join"), "{refused}");
        assert!(db.check_tags(&ana, &names(&["macos-sonoma"]), &[]).is_err());

        // The second session joins: one question, both reasons.
        let joined = db
            .propose_tag(&second, "demo", "macos-sonoma", "the keychain change")
            .unwrap();
        assert!(joined.joined);
        assert_eq!(joined.approval, proposed.approval);
        db.check_tags(&second, &names(&["macos-sonoma"]), &[])
            .unwrap();
        let open = db.tag_proposals().unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].reasons.len(), 2);
        let question = db.approval(proposed.approval.unwrap()).unwrap();
        assert_eq!(question.details.lines().count(), 2);

        // A person never proposes, and the generic queue never decides it.
        assert!(db.propose_tag(&ana, "demo", "x", "y").is_err());
        assert!(
            db.decide_approval(&ana, question.id, true, None)
                .unwrap_err()
                .to_string()
                .contains("ag tags approve")
        );
    }

    #[test]
    fn a_proposal_outlives_its_session() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let claude = agent(&db, &ana);
        let proposed = db
            .propose_tag(&claude, "demo", "billing", "invoices")
            .unwrap();
        db.end_session(&claude, claude.session_id().unwrap())
            .unwrap();
        let question = db.approval(proposed.approval.unwrap()).unwrap();
        assert_eq!(question.state, ApprovalState::Pending);
        let decided = db
            .decide_tag(&ana, "billing", &TagDecision::Approve, None)
            .unwrap();
        assert_eq!(decided.to.as_deref(), Some("billing"));
        assert_eq!(decided.approval.state, ApprovalState::Used);
        assert_eq!(
            db.tag("billing").unwrap().unwrap().state,
            TagState::Approved
        );
        assert!(db.tag_proposals().unwrap().is_empty());
    }

    #[test]
    fn only_the_person_behind_the_agent_decides() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let sam = person(&db, "Sam");
        let claude = agent(&db, &ana);
        db.propose_tag(&claude, "demo", "billing", "invoices")
            .unwrap();
        let refused = db
            .decide_tag(&sam, "billing", &TagDecision::Approve, None)
            .unwrap_err();
        assert!(refused.to_string().contains("only Ana"), "{refused}");
        assert!(
            db.decide_tag(&claude, "billing", &TagDecision::Approve, None)
                .is_err()
        );
    }

    #[test]
    fn a_decision_moves_or_removes_the_items() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        db.add_tag(&ana, "macos", "Apple's desktop system").unwrap();
        let claude = agent(&db, &ana);
        let task = |title: &str| db.add_task(&claude, "demo", title, "").unwrap().id;
        for name in ["osx", "sonoma", "junk"] {
            db.propose_tag(&claude, "demo", name, "why").unwrap();
        }
        let (a, b, c) = (task("one"), task("two"), task("three"));
        db.set_task_tags(&claude, a, &names(&["osx", "macos"]))
            .unwrap();
        db.set_task_tags(&claude, b, &names(&["sonoma"])).unwrap();
        db.set_task_tags(&claude, c, &names(&["junk", "macos"]))
            .unwrap();

        let aliased = db
            .decide_tag(&ana, "osx", &TagDecision::AliasOf("macos".into()), None)
            .unwrap();
        assert_eq!(aliased.to.as_deref(), Some("macos"));
        assert_eq!(db.task(a).unwrap().tags, ["macos"]);
        assert_eq!(db.resolve_tag("osx").unwrap().as_deref(), Some("macos"));

        let renamed = db
            .decide_tag(
                &ana,
                "sonoma",
                &TagDecision::RenameTo("macos-15".into()),
                None,
            )
            .unwrap();
        assert_eq!(renamed.to.as_deref(), Some("macos-15"));
        assert_eq!(db.task(b).unwrap().tags, ["macos-15"]);
        assert!(db.tag("sonoma").unwrap().is_none());

        let declined = db
            .decide_tag(&ana, "junk", &TagDecision::Decline, Some("too vague"))
            .unwrap();
        assert_eq!(declined.to, None);
        assert_eq!(declined.approval.state, ApprovalState::Denied);
        assert_eq!(db.task(c).unwrap().tags, ["macos"]);
        assert!(db.tag("junk").unwrap().is_none());
        assert!(
            db.decide_tag(&ana, "junk", &TagDecision::Approve, None)
                .is_err()
        );
    }
}
