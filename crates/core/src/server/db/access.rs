// Who may read or write each project of the server. A project that names
// no one is open to every person, as every project was before access
// existed; once a project names someone, only the people it names reach it.
// An agent session reaches what the person who started it reaches.

use super::{Db, now, sql};
use crate::server::Actor;
use crate::{Error, Result};
use rusqlite::params;
use std::collections::{HashMap, HashSet};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Read,
    Write,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Read => "read",
            Level::Write => "write",
        }
    }

    fn parse(text: &str) -> Level {
        if text == "write" {
            Level::Write
        } else {
            Level::Read
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub project: String,
    pub person: String,
    pub level: Level,
    pub granted_at: i64,
    // The person was removed from the server. Their grant still closes
    // the project until it is revoked.
    pub removed: bool,
}

// What one person reaches, read once for a request that touches several
// projects, such as a search or the list of projects.
#[derive(Debug, Clone, Default)]
pub struct Reach {
    // Projects that name someone.
    closed: HashSet<String>,
    // This person's own grants.
    own: HashMap<String, Level>,
}

impl Reach {
    // Everything: a store's own web view has no people.
    pub fn everything() -> Reach {
        Reach::default()
    }

    pub fn can(&self, project: &str, need: Level) -> bool {
        if !self.closed.contains(project) {
            return true;
        }
        self.own.get(project).is_some_and(|level| *level >= need)
    }

    pub fn reads(&self, project: &str) -> bool {
        self.can(project, Level::Read)
    }

    // Whether the queue that holds a question is in reach. A question about a
    // doc in the user scope is in no project: `sees_approval` alone says whose
    // it is.
    pub fn reads_queue(&self, project: &str) -> bool {
        project.is_empty() || self.reads(project)
    }

    // The projects this person may not read, to leave out of a search.
    pub fn hidden(&self) -> HashSet<String> {
        self.closed
            .iter()
            .filter(|p| !self.reads(p))
            .cloned()
            .collect()
    }

    // The projects of a list that this person reads.
    pub fn readable(&self, projects: Vec<String>) -> Vec<String> {
        projects.into_iter().filter(|p| self.reads(p)).collect()
    }
}

impl Db {
    // Gives a person read or write access to a project. The first grant
    // closes the project to everyone it does not name.
    pub fn grant(&self, person: &str, project: &str, level: Level) -> Result<Grant> {
        crate::docs::check_part(project)?;
        let found = self.person(person)?;
        let at = now();
        self.conn
            .execute(
                "INSERT INTO access (project, person_id, level, granted_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (project, person_id) DO UPDATE SET level = ?3, granted_at = ?4",
                params![project, found.id, level.as_str(), at],
            )
            .map_err(sql)?;
        Ok(Grant {
            project: project.to_string(),
            person: found.name,
            level,
            granted_at: at,
            removed: false,
        })
    }

    // Takes a person's access away. A removed person's grant can be taken
    // away too, by their name. True when the project names no one any more,
    // so it is open to every person again: the caller says so.
    pub fn revoke_access(&self, person: &str, project: &str) -> Result<bool> {
        let changed = self
            .conn
            .execute(
                "DELETE FROM access WHERE project = ?1
                 AND person_id IN (SELECT id FROM people WHERE name = ?2)",
                params![project, person],
            )
            .map_err(sql)?;
        if changed == 0 {
            return Err(Error::not_found(format!(
                "{person} has no access of their own to {project}"
            )));
        }
        let left: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM access WHERE project = ?1",
                [project],
                |row| row.get(0),
            )
            .map_err(sql)?;
        Ok(left == 0)
    }

    // Every grant, or a project's, by project and then person.
    pub fn grants(&self, project: Option<&str>) -> Result<Vec<Grant>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT a.project, p.name, a.level, a.granted_at, p.removed_at IS NOT NULL
                 FROM access a JOIN people p ON p.id = a.person_id
                 WHERE ?1 IS NULL OR a.project = ?1
                 ORDER BY a.project, p.name",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([project], |row| {
                Ok(Grant {
                    project: row.get(0)?,
                    person: row.get(1)?,
                    level: Level::parse(&row.get::<_, String>(2)?),
                    granted_at: row.get(3)?,
                    removed: row.get(4)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    // What an actor reaches. A removed person's grants still close their
    // projects, so removing the only person named never opens a project.
    pub fn reach(&self, by: &Actor) -> Result<Reach> {
        let mut reach = Reach::default();
        let mut stmt = self
            .conn
            .prepare("SELECT project, person_id, level FROM access")
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(sql)?;
        for row in rows {
            let (project, person_id, level) = row.map_err(sql)?;
            if person_id == by.person_id {
                reach.own.insert(project.clone(), Level::parse(&level));
            }
            reach.closed.insert(project);
        }
        Ok(reach)
    }

    // Refuses an actor who may not reach a project at this level.
    pub fn check_access(&self, by: &Actor, project: &str, need: Level) -> Result<()> {
        if self.reach(by)?.can(project, need) {
            return Ok(());
        }
        Err(Error::permission(match need {
            Level::Read => format!("{} may not read the project {project}", by.person),
            Level::Write => format!("{} may not write in the project {project}", by.person),
        }))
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
    fn a_project_with_no_grant_is_open_to_everyone() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let reach = db.reach(&ana).unwrap();
        assert!(reach.can("myapp", Level::Write));
        assert!(db.check_access(&ana, "myapp", Level::Write).is_ok());
    }

    #[test]
    fn a_grant_closes_the_project_to_the_others() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let sam = person(&db, "Sam");
        let lee = person(&db, "Lee");
        db.grant("Ana", "myapp", Level::Write).unwrap();
        db.grant("Sam", "myapp", Level::Read).unwrap();
        assert!(db.check_access(&ana, "myapp", Level::Write).is_ok());
        assert!(db.check_access(&sam, "myapp", Level::Read).is_ok());
        assert!(db.check_access(&sam, "myapp", Level::Write).is_err());
        assert!(db.check_access(&lee, "myapp", Level::Read).is_err());
        assert!(db.check_access(&lee, "other", Level::Write).is_ok());
        let projects = vec!["myapp".to_string(), "other".to_string()];
        assert_eq!(db.reach(&lee).unwrap().readable(projects), ["other"]);
        assert_eq!(db.grants(Some("myapp")).unwrap().len(), 2);
        // A second grant changes the level.
        db.grant("Sam", "myapp", Level::Write).unwrap();
        assert!(db.check_access(&sam, "myapp", Level::Write).is_ok());
    }

    #[test]
    fn an_agent_reaches_what_its_person_reaches() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let _sam = person(&db, "Sam");
        db.grant("Sam", "myapp", Level::Write).unwrap();
        let (_, secret) = db
            .start_session(
                &ana,
                &crate::server::db::NewSession {
                    agent: "claude".into(),
                    machine: "dev".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let agent = db.authenticate(&secret).unwrap().unwrap();
        assert!(db.check_access(&agent, "myapp", Level::Read).is_err());
        db.grant("Ana", "myapp", Level::Read).unwrap();
        assert!(db.check_access(&agent, "myapp", Level::Read).is_ok());
    }

    #[test]
    fn revoking_the_last_grant_opens_the_project_again() {
        let db = Db::in_memory();
        let _ana = person(&db, "Ana");
        let sam = person(&db, "Sam");
        db.grant("Ana", "myapp", Level::Write).unwrap();
        assert!(db.check_access(&sam, "myapp", Level::Read).is_err());
        assert!(db.revoke_access("Ana", "myapp").unwrap(), "now open");
        assert!(db.check_access(&sam, "myapp", Level::Read).is_ok());
        assert!(db.revoke_access("Ana", "myapp").is_err());
        assert!(db.grant("Ana", "../x", Level::Read).is_err());
    }

    #[test]
    fn removing_the_only_person_named_keeps_the_project_closed() {
        let db = Db::in_memory();
        let _ana = person(&db, "Ana");
        let sam = person(&db, "Sam");
        db.grant("Ana", "myapp", Level::Write).unwrap();
        db.remove_person("Ana").unwrap();
        assert!(db.check_access(&sam, "myapp", Level::Read).is_err());
        let listed = db.grants(Some("myapp")).unwrap();
        assert!(listed.len() == 1 && listed[0].removed, "{listed:?}");
        assert!(db.revoke_access("Ana", "myapp").unwrap());
        assert!(db.check_access(&sam, "myapp", Level::Write).is_ok());
    }
}
