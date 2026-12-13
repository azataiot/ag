// The skills each machine last fetched from the hub, and at which revision,
// so the hub can show who runs an old version of a skill.

use super::{Db, now, sql};
use crate::server::Actor;
use crate::{Error, Result};
use rusqlite::params;
use serde::{Deserialize, Serialize};

const MAX_MACHINE: usize = 200;
const MAX_SKILLS: usize = 2_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSync {
    pub person: String,
    pub machine: String,
    // A project's name, or empty for the hub.
    pub scope: String,
    pub skill: String,
    pub revision: String,
    pub synced_at: i64,
}

impl Db {
    // What one machine holds now for one scope: every skill it fetched,
    // replacing what it reported before.
    pub fn record_skill_syncs(
        &self,
        by: &Actor,
        machine: &str,
        scope: &str,
        skills: &[(String, String)],
    ) -> Result<()> {
        let machine = machine.trim();
        if machine.is_empty()
            || machine.len() > MAX_MACHINE
            || machine.chars().any(char::is_control)
        {
            return Err(Error::invalid("a machine has a short name of plain text"));
        }
        if !scope.is_empty() {
            crate::docs::check_part(scope)?;
        }
        if skills.len() > MAX_SKILLS {
            return Err(Error::invalid(format!(
                "a machine reports at most {MAX_SKILLS} skills"
            )));
        }
        for (name, revision) in skills {
            crate::docs::check_part(name)?;
            let hex = revision.len() == 64 && revision.bytes().all(|b| b.is_ascii_hexdigit());
            if !hex {
                return Err(Error::invalid(format!(
                    "{revision:?} is not the revision of a skill"
                )));
            }
        }
        let at = now();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        tx.execute(
            "DELETE FROM skill_syncs WHERE person_id = ?1 AND machine = ?2 AND scope = ?3",
            params![by.person_id, machine, scope],
        )
        .map_err(sql)?;
        for (name, revision) in skills {
            tx.execute(
                "INSERT INTO skill_syncs (person_id, machine, scope, skill, revision, synced_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![by.person_id, machine, scope, name, revision, at],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)
    }

    // Every machine's skills, by scope, skill, person and machine.
    pub fn skill_syncs(&self) -> Result<Vec<SkillSync>> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT p.name, s.machine, s.scope, s.skill, s.revision, s.synced_at
                 FROM skill_syncs s JOIN people p ON p.id = s.person_id
                 ORDER BY s.scope, s.skill, p.name, s.machine",
            )
            .map_err(sql)?;
        let rows = statement
            .query_map([], |r| {
                Ok(SkillSync {
                    person: r.get(0)?,
                    machine: r.get(1)?,
                    scope: r.get(2)?,
                    skill: r.get(3)?,
                    revision: r.get(4)?,
                    synced_at: r.get(5)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }
}
