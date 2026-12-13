// Mail that an agent cannot hear wakes it. A runner of the agent's person
// resumes its closed session with its harness, or types a one-line nudge
// into its live Rex pane when its hooks say it is idle. Either way the
// prompt names a message id, never the message's text, and a wake waits
// while another wake of the same agent is queued or running.

use crate::server::Actor;
use crate::server::db::{Db, RunWake, now, sql};
use crate::{Error, Result};
use rusqlite::{OptionalExtension, params};

// A Rex block is named by its ID or its label.
pub(super) fn check_block(block: &str) -> Result<()> {
    let fine = !block.is_empty()
        && block.len() <= 200
        && !block.starts_with('-')
        && block
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_' | '.'));
    if fine {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "{block:?} is not a Rex block: use its ID or label"
        )))
    }
}

// The runner's harness for a session's agent: Claude Code's MCP client
// calls itself claude-code.
fn harness_of(agent: &str) -> String {
    match agent {
        a if a.starts_with("claude") => "claude".to_string(),
        a if a.starts_with("codex") => "codex".to_string(),
        a => a.to_string(),
    }
}

pub(super) fn wake_prompt(name: &str, mail: i64) -> String {
    format!(
        "New ag mail for @{name}: run `ag mail read {mail}`, do what it asks if it is for you, \
         then look for more with `ag mail inbox --unread`."
    )
}

struct Sleeper {
    person_id: i64,
    wake: String,
    state: Option<String>,
    folder: Option<String>,
    rex_block: Option<String>,
    agent: Option<String>,
    machine: Option<String>,
    harness_session: Option<String>,
    ended: bool,
}

impl Db {
    // After a message is stored: wake each agent it asks that cannot hear.
    pub(super) fn wake_for(&self, by: &Actor, project: &str, mail: i64) -> Result<()> {
        let names: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT substr(member, 2) FROM receipts WHERE message_id = ?1
                     AND addressed = 1 AND member LIKE '@%' AND delivered_at IS NULL",
                )
                .map_err(sql)?;
            let rows = stmt.query_map([mail], |row| row.get(0)).map_err(sql)?;
            rows.collect::<std::result::Result<_, _>>().map_err(sql)?
        };
        for name in names {
            self.wake_agent(by, project, &name, mail)?;
        }
        Ok(())
    }

    // A session stopped listening, idle or gone: the oldest mail that asks
    // it and has not reached it wakes it.
    pub(super) fn wake_waiting(&self, by: &Actor, session: &str) -> Result<()> {
        let held: Vec<(String, String, i64)> = {
            let mut stmt = self
                .conn
                .prepare("SELECT project, name, room_id FROM agent_names WHERE session_id = ?1")
                .map_err(sql)?;
            let rows = stmt
                .query_map([session], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .map_err(sql)?;
            rows.collect::<std::result::Result<_, _>>().map_err(sql)?
        };
        for (project, name, room) in held {
            // A name for one room waits for that room's mail; a name for
            // the project, for the rooms no one took the name for alone.
            let waiting: Option<i64> = self
                .conn
                .query_row(
                    "SELECT MIN(rc.message_id) FROM receipts rc
                     JOIN messages m ON m.id = rc.message_id JOIN rooms r ON r.id = m.room_id
                     WHERE rc.project = ?1 AND rc.member = ?2 AND rc.addressed = 1
                     AND rc.delivered_at IS NULL AND rc.read_at IS NULL
                     AND r.state IN ('open', 'closing')
                     AND CASE WHEN ?4 != 0 THEN m.room_id = ?4 ELSE NOT EXISTS (
                         SELECT 1 FROM agent_names x WHERE x.project = ?1 AND x.name = ?3
                         AND x.room_id = m.room_id) END",
                    params![project, format!("@{name}"), name, room],
                    |row| row.get(0),
                )
                .map_err(sql)?;
            if let Some(mail) = waiting {
                self.wake_agent(by, &project, &name, mail)?;
            }
        }
        Ok(())
    }

    // The mail's room says which holding of the name it wakes: the one
    // taken for that room, or else the one for the whole project.
    fn mail_seat(&self, project: &str, name: &str, mail: i64) -> Result<i64> {
        let room: Option<i64> = self
            .conn
            .query_row(
                "SELECT room_id FROM messages WHERE id = ?1",
                [mail],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?;
        match room {
            Some(room) => self.seat_room(project, name, room),
            None => Ok(0),
        }
    }

    fn wake_agent(&self, by: &Actor, project: &str, name: &str, mail: i64) -> Result<()> {
        let seat = self.mail_seat(project, name, mail)?;
        let Some(agent) = self
            .conn
            .query_row(
                "SELECT a.person_id, a.wake, a.state, a.folder, a.rex_block, s.agent, s.machine,
                 s.harness_session, s.ended_at
                 FROM agent_names a LEFT JOIN sessions s ON s.id = a.session_id
                 WHERE a.project = ?1 AND a.name = ?2 AND a.room_id = ?3",
                params![project, name, seat],
                |row| {
                    Ok(Sleeper {
                        person_id: row.get(0)?,
                        wake: row.get(1)?,
                        state: row.get(2)?,
                        folder: row.get(3)?,
                        rex_block: row.get(4)?,
                        agent: row.get(5)?,
                        machine: row.get(6)?,
                        harness_session: row.get(7)?,
                        ended: row.get::<_, Option<i64>>(8)?.is_some(),
                    })
                },
            )
            .optional()
            .map_err(sql)?
        else {
            return Ok(());
        };
        let (Some(session_agent), Some(machine)) = (&agent.agent, &agent.machine) else {
            return Ok(());
        };
        let gone = agent.ended || agent.state.as_deref() == Some("gone");
        let idle = !agent.ended && agent.state.as_deref() == Some("idle");
        let (kind, harness) = match agent.wake.as_str() {
            "runner" if gone && agent.harness_session.is_some() => {
                ("resume", harness_of(session_agent))
            }
            "rex" if idle && agent.rex_block.is_some() => ("nudge", "rex".to_string()),
            _ => return Ok(()),
        };
        // One wake at a time, and never twice for the same mail, so an
        // agent that leaves its mail unread is not woken over and over.
        let busy: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM runs WHERE project = ?1 AND wake_agent = ?2 AND wake_room = ?4
                 AND (state IN ('queued', 'running') OR wake_mail >= ?3)",
                params![project, name, mail, seat],
                |row| row.get(0),
            )
            .map_err(sql)?;
        if busy > 0 {
            return Ok(());
        }
        let resume = (kind == "resume")
            .then(|| agent.harness_session.clone())
            .flatten();
        let rex_block = (kind == "nudge").then(|| agent.rex_block.clone()).flatten();
        self.conn
            .execute(
                "INSERT INTO runs (project, person_id, asked_by, harness, prompt, machine, state,
                 created_at, wake, wake_agent, wake_mail, resume, folder, rex_block, wake_room)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'queued', ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    project,
                    agent.person_id,
                    by.to_string(),
                    harness,
                    wake_prompt(name, mail),
                    machine,
                    now(),
                    kind,
                    name,
                    mail,
                    resume,
                    agent.folder,
                    rex_block,
                    seat
                ],
            )
            .map_err(sql)?;
        let id = self.conn.last_insert_rowid();
        self.record(
            by,
            "mail.wake",
            &format!("{project}@{name}#m{mail}"),
            Some(&format!("run {id}, {kind}")),
        )?;
        Ok(())
    }

    // A runner took a wake run: a resumed session holds the agent's name
    // from now on, and a nudged agent works.
    pub(in crate::server::db) fn woken(
        &self,
        project: &str,
        wake: &RunWake,
        session: &str,
    ) -> Result<()> {
        let at = now();
        let seat = self.mail_seat(project, &wake.agent, wake.mail)?;
        if wake.kind == "resume" {
            self.conn
                .execute(
                    "UPDATE agent_names SET session_id = ?3, bound_at = ?4, state = 'working',
                     state_note = 'woken by a runner', state_at = ?4
                     WHERE project = ?1 AND name = ?2 AND room_id = ?5",
                    params![project, wake.agent, session, at, seat],
                )
                .map_err(sql)?;
        } else {
            self.conn
                .execute(
                    "UPDATE agent_names SET state = 'working', state_note = 'nudged by Rex',
                     state_at = ?3 WHERE project = ?1 AND name = ?2 AND room_id = ?4",
                    params![project, wake.agent, at, seat],
                )
                .map_err(sql)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rex_block_is_an_id_or_a_label() {
        check_block("block:01a10e00-729d-7c38-90f7-d6568611b1c4").unwrap();
        check_block("codex-pane").unwrap();
        for bad in ["", "-b", "a b", "x;rm", "a\nb"] {
            assert!(check_block(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn claude_code_wakes_as_claude() {
        assert_eq!(harness_of("claude-code"), "claude");
        assert_eq!(harness_of("codex"), "codex");
        assert_eq!(harness_of("grok"), "grok");
    }
}
