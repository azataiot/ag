// Which agent session may read which of its person's notes. A note is a
// person's own: their agent sessions read one only after the person
// references it as [[name]] in a prompt of that session, and only until the
// session ends.
//
// An MCP client that a person's token connects starts a session of its own,
// apart from the session its agent's hooks and shell use. Such a session,
// bound to no harness session, reads what a live session of the same
// person, agent and machine was granted, so the agent that saw the note in
// its prompt can read it again through MCP.

use super::{Db, now, sql};
use crate::server::Actor;
use crate::{Error, Result};
use rusqlite::params;

// A live session: not ended, and with a token that still works.
const LIVE: &str = "s.ended_at IS NULL AND EXISTS (
    SELECT 1 FROM tokens t WHERE t.session_id = s.id AND t.revoked_at IS NULL
      AND (t.expires_at IS NULL OR t.expires_at > ?2))";

impl Db {
    // Grants the agent session of `by` the notes it names, for the rest of
    // the session. Only an agent session takes grants: a person reads every
    // note of their own already.
    pub fn grant_notes(&self, by: &Actor, names: &[String]) -> Result<()> {
        let Some(seat) = &by.agent else {
            return Err(Error::invalid("only an agent session is granted notes"));
        };
        let at = now();
        for name in names {
            self.conn
                .execute(
                    "INSERT INTO note_grants (session_id, person_id, name, granted_at)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (session_id, name) DO UPDATE SET granted_at = ?4",
                    params![seat.session, by.person_id, name, at],
                )
                .map_err(sql)?;
        }
        Ok(())
    }

    // The names of the notes the agent session of `by` may read, in no
    // order and each once. A person's own token is granted none here: it
    // reads every note without a grant.
    pub fn granted_notes(&self, by: &Actor) -> Result<Vec<String>> {
        let Some(seat) = &by.agent else {
            return Ok(Vec::new());
        };
        let unbound = seat.harness_session.is_none();
        let mut statement = self
            .conn
            .prepare(&format!(
                "SELECT DISTINCT g.name FROM note_grants g JOIN sessions s ON s.id = g.session_id
                 WHERE g.person_id = ?1 AND {LIVE}
                   AND (g.session_id = ?3 OR (?4 AND s.agent = ?5 AND s.machine = ?6))
                 ORDER BY g.name"
            ))
            .map_err(sql)?;
        let rows = statement
            .query_map(
                params![
                    by.person_id,
                    now(),
                    seat.session,
                    unbound,
                    seat.name,
                    seat.machine
                ],
                |row| row.get::<_, String>(0),
            )
            .map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    // Whether the agent session of `by` may read a note known by any of
    // `names`, such as the name asked for and the one it resolved to.
    pub fn may_read_note(&self, by: &Actor, names: &[&str]) -> Result<bool> {
        let granted = self.granted_notes(by)?;
        Ok(names.iter().any(|n| granted.iter().any(|g| g == n)))
    }
}

#[cfg(test)]
mod tests {
    use super::super::NewSession;
    use super::*;

    fn session(db: &Db, by: &Actor, agent: &str, machine: &str, harness: Option<&str>) -> Actor {
        let (session, _) = db
            .start_session(
                by,
                &NewSession {
                    agent: agent.into(),
                    machine: machine.into(),
                    harness_session: harness.map(Into::into),
                    project: None,
                    ttl: None,
                },
            )
            .unwrap();
        db.seat_for(by, &session.id).unwrap().unwrap()
    }

    #[test]
    fn a_grant_reaches_its_session_and_an_unbound_one_of_the_same_agent_and_machine() {
        let db = Db::in_memory();
        let ana = db.add_person("ana").unwrap();
        let bo = db.add_person("bo").unwrap();
        let ana = Actor::person(ana.id, &ana.name);
        let bo = Actor::person(bo.id, &bo.name);
        let hook = session(&db, &ana, "claude", "dev", Some("h1"));
        let other = session(&db, &ana, "claude", "dev", Some("h2"));
        let mcp = session(&db, &ana, "claude", "dev", None);
        let elsewhere = session(&db, &ana, "claude", "laptop", None);
        let codex = session(&db, &ana, "codex", "dev", None);
        let bos = session(&db, &bo, "claude", "dev", None);

        assert!(db.grant_notes(&ana, &["plan".into()]).is_err());
        db.grant_notes(&hook, &["plan".into(), "plan".into()])
            .unwrap();
        assert_eq!(db.granted_notes(&hook).unwrap(), ["plan"]);
        assert!(db.may_read_note(&hook, &["old", "plan"]).unwrap());
        assert!(!db.may_read_note(&hook, &["other"]).unwrap());
        // Another harness session of the same agent was not granted it.
        assert!(db.granted_notes(&other).unwrap().is_empty());
        // The MCP session of that agent on that machine reads it.
        assert_eq!(db.granted_notes(&mcp).unwrap(), ["plan"]);
        for no in [&elsewhere, &codex, &bos, &ana] {
            assert!(db.granted_notes(no).unwrap().is_empty());
        }

        // A grant ends with its session.
        let id = hook.agent.as_ref().unwrap().session.clone();
        db.end_session(&ana, &id).unwrap();
        assert!(db.granted_notes(&mcp).unwrap().is_empty());
    }
}
