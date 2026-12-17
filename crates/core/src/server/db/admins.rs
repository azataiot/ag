// The admins of the ag server: the people who change, through the API, what
// holds for the whole server, such as the hub that every project's datasets
// go to. The host names them with `ag server admin`, since only the host
// reaches the data folder. Until it names anyone, the first person the
// server got is its admin, so a server set up before admins existed still
// has one, and a new server's first person can set it up from their own
// machine.

use super::{Db, Person, sql};
use crate::server::Actor;
use crate::{Error, Result};
use rusqlite::OptionalExtension;

const KEY: &str = "server.admins";

impl Db {
    // The people who are admins now. A removed person is never one.
    pub fn admins(&self) -> Result<Vec<Person>> {
        let ids = self.admin_ids()?;
        Ok(self
            .people()?
            .into_iter()
            .filter(|p| ids.contains(&p.id))
            .collect())
    }

    // An agent is never an admin, even one that an admin started: a change
    // to the whole server names a person.
    pub fn is_admin(&self, by: &Actor) -> Result<bool> {
        if by.agent.is_some() {
            return Ok(false);
        }
        Ok(self.admins()?.iter().any(|p| p.id == by.person_id))
    }

    // Makes a person an admin, or no longer one. False when nothing changed.
    // The list is written even when it ends empty, so the first person does
    // not become an admin again by default.
    pub fn set_admin(&self, name: &str, admin: bool) -> Result<bool> {
        let person = self.person(name)?;
        let mut ids = self.admin_ids()?;
        let had = ids.contains(&person.id);
        if had == admin {
            return Ok(false);
        }
        if admin {
            ids.push(person.id);
        } else {
            ids.retain(|id| *id != person.id);
        }
        ids.sort_unstable();
        let text = serde_json::to_string(&ids).map_err(|e| Error::new(e.to_string()))?;
        self.set_setting(KEY, Some(&text))?;
        Ok(true)
    }

    fn admin_ids(&self) -> Result<Vec<i64>> {
        if let Some(text) = self.setting(KEY)? {
            return serde_json::from_str(&text).map_err(|e| {
                Error::new(format!(
                    "the list of admins on the server cannot be read: {e}. Name them again with `ag server admin add <name>`"
                ))
            });
        }
        let first: Option<i64> = self
            .conn
            .query_row("SELECT id FROM people ORDER BY id LIMIT 1", [], |row| {
                row.get(0)
            })
            .optional()
            .map_err(sql)?;
        Ok(first.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(db: &Db, name: &str) -> Actor {
        db.add_person(name).unwrap();
        db.authenticate(&db.add_person_token(name, "").unwrap())
            .unwrap()
            .unwrap()
    }

    #[test]
    fn the_first_person_is_the_admin_until_the_host_names_others() {
        let db = Db::in_memory();
        assert!(db.admins().unwrap().is_empty());
        let ana = person(&db, "Ana");
        let sam = person(&db, "Sam");
        assert!(db.is_admin(&ana).unwrap());
        assert!(!db.is_admin(&sam).unwrap());

        assert!(db.set_admin("Sam", true).unwrap());
        assert!(!db.set_admin("Sam", true).unwrap());
        assert!(db.is_admin(&ana).unwrap() && db.is_admin(&sam).unwrap());

        // Once the list is written, removing the first person sticks.
        assert!(db.set_admin("Ana", false).unwrap());
        assert!(!db.is_admin(&ana).unwrap());
        assert!(db.set_admin("Sam", false).unwrap());
        assert!(db.admins().unwrap().is_empty());
        assert!(db.set_admin("Nobody", true).is_err());
    }

    #[test]
    fn a_removed_person_and_an_agent_are_never_admins() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let new = super::super::NewSession {
            agent: "claude".into(),
            machine: "dev".into(),
            ..Default::default()
        };
        let (_, token) = db.start_session(&ana, &new).unwrap();
        let agent = db.authenticate(&token).unwrap().unwrap();
        assert!(!db.is_admin(&agent).unwrap());
        db.remove_person("Ana").unwrap();
        person(&db, "Sam");
        assert!(db.admins().unwrap().is_empty());
    }
}
