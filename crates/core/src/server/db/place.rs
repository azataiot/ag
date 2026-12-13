// Where an agent session works: the project, worktree, branch and commit
// that its hooks report when the session starts and when each turn ends.
// The sessions list and the board show these, so a person sees who works
// on what, and where.

use super::{Db, SESSION_SELECT, Session, now, session_row, sql};
use crate::server::Actor;
use crate::{Error, Result};
use rusqlite::params;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Place {
    // A project the session names; one left out keeps the one it had.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
}

const MAX_WORKTREE: usize = 1024;
const MAX_BRANCH: usize = 255;

fn plain(text: &str, what: &str, max: usize) -> Result<()> {
    if text.is_empty() || text.len() > max || text.chars().any(char::is_control) {
        return Err(Error::invalid(format!(
            "{text:?} is not a {what}: give at most {max} bytes, with no control characters"
        )));
    }
    Ok(())
}

impl Place {
    fn check(&self) -> Result<()> {
        if let Some(project) = &self.project {
            crate::docs::check_part(project)?;
        }
        if let Some(worktree) = &self.worktree {
            plain(worktree, "worktree path", MAX_WORKTREE)?;
        }
        if let Some(branch) = &self.branch {
            plain(branch, "branch name", MAX_BRANCH)?;
            if branch.chars().any(char::is_whitespace) {
                return Err(Error::invalid(format!("{branch:?} is not a branch name")));
            }
        }
        if let Some(head) = &self.head {
            let hex = (4..=64).contains(&head.len()) && head.bytes().all(|b| b.is_ascii_hexdigit());
            if !hex {
                return Err(Error::invalid(format!("{head:?} is not a commit id")));
            }
        }
        Ok(())
    }
}

impl Db {
    // An agent session says where it works now. Only the session itself
    // may say so, with its own token.
    pub fn place(&self, by: &Actor, place: &Place) -> Result<Session> {
        let Some(id) = by.session_id() else {
            return Err(Error::invalid(
                "only an agent session says where it works: use the session's own token",
            ));
        };
        place.check()?;
        let at = now();
        let changed = self
            .conn
            .execute(
                "UPDATE sessions SET project = COALESCE(?2, project), worktree = ?3, branch = ?4,
                 head = ?5, placed_at = ?6, last_seen_at = ?6
                 WHERE id = ?1 AND ended_at IS NULL",
                params![
                    id,
                    place.project,
                    place.worktree,
                    place.branch,
                    place.head,
                    at
                ],
            )
            .map_err(sql)?;
        if changed == 0 {
            return Err(Error::not_found(format!("the session {id} has ended")));
        }
        self.session(id)
    }

    // The sessions seen at `since` or later, working or not, the one seen
    // last first: a page that shows who worked lately.
    pub fn recent_sessions(&self, since: i64, limit: usize) -> Result<Vec<Session>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{SESSION_SELECT} WHERE s.last_seen_at >= ?1 ORDER BY s.last_seen_at DESC, s.id LIMIT ?2"
            ))
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![since, limit as i64], session_row)
            .map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    // The sessions that still work: not ended, with a token that lives.
    // The one seen last comes first.
    pub fn working_sessions(&self) -> Result<Vec<Session>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{SESSION_SELECT} WHERE s.ended_at IS NULL AND EXISTS (
                     SELECT 1 FROM tokens t WHERE t.session_id = s.id AND t.revoked_at IS NULL
                       AND (t.expires_at IS NULL OR t.expires_at > ?1))
                 ORDER BY s.last_seen_at DESC, s.id"
            ))
            .map_err(sql)?;
        let rows = stmt.query_map([now()], session_row).map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::NewSession;

    fn agent(db: &Db, person: &str) -> (Actor, String) {
        db.add_person(person).unwrap();
        let by = db
            .authenticate(&db.add_person_token(person, "").unwrap())
            .unwrap()
            .unwrap();
        let new = NewSession {
            agent: "claude".into(),
            machine: "dev".into(),
            project: Some("demo".into()),
            ..Default::default()
        };
        let (session, token) = db.start_session(&by, &new).unwrap();
        (db.authenticate(&token).unwrap().unwrap(), session.id)
    }

    #[test]
    fn a_session_says_where_it_works() {
        let db = Db::in_memory();
        let (claude, id) = agent(&db, "Ana");
        let place = Place {
            project: None,
            worktree: Some("/home/ana/demo-fix".into()),
            branch: Some("fix-login".into()),
            head: Some("3f2a9c1".into()),
        };
        let placed = db.place(&claude, &place).unwrap();
        assert_eq!(placed.id, id);
        assert_eq!(placed.project.as_deref(), Some("demo"));
        assert_eq!(placed.branch.as_deref(), Some("fix-login"));
        assert!(placed.placed_at.is_some());
        let working = db.working_sessions().unwrap();
        assert_eq!(working.len(), 1);
        assert_eq!(working[0].worktree.as_deref(), Some("/home/ana/demo-fix"));

        let ana = Actor::person(claude.person_id, "Ana");
        assert!(db.place(&ana, &place).is_err());
        for bad in [
            Place {
                branch: Some("a b".into()),
                ..Default::default()
            },
            Place {
                head: Some("xyz".into()),
                ..Default::default()
            },
            Place {
                worktree: Some("a\nb".into()),
                ..Default::default()
            },
            Place {
                project: Some("../x".into()),
                ..Default::default()
            },
        ] {
            assert!(db.place(&claude, &bad).is_err(), "{bad:?}");
        }

        db.end_session(&ana, &id).unwrap();
        assert!(db.working_sessions().unwrap().is_empty());
    }
}
