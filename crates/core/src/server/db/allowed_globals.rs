// Which of a person's global secrets each project may use. A global secret
// is a person's own (the `/u` scope of the vault), so the list is each
// person's own too, per project: a list shared by everyone who writes in a
// project would let one of them choose which of another person's keys go
// into that project's commands. Reading your list needs read access to the
// project, changing it needs write access, and an agent never adds to it.
//
// The server only keeps the lists: a machine reads its person's own global
// secrets whatever the list says, and `ag secrets run` on that machine
// decides which go into a command.

use super::{Db, Level, Person};
use crate::server::Actor;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

const KEY_PREFIX: &str = "secrets.allow.";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowList {
    pub project: String,
    pub person: String,
    pub names: Vec<String>,
    // Whether the call that answered changed the list. A read never does.
    #[serde(default)]
    pub changed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowChange {
    #[serde(default)]
    pub add: Vec<String>,
    #[serde(default)]
    pub remove: Vec<String>,
}

fn key(person_id: i64, project: &str) -> String {
    format!("{KEY_PREFIX}{person_id}.{project}")
}

impl Db {
    pub fn allowed_globals(&self, by: &Actor, project: &str) -> Result<AllowList> {
        crate::docs::check_part(project)?;
        self.check_access(by, project, Level::Read)?;
        Ok(AllowList {
            project: project.to_string(),
            person: by.person.clone(),
            names: self.stored_allow(by.person_id, project)?,
            changed: false,
        })
    }

    // Adds and removes names in the caller's own list of a project.
    pub fn change_allowed_globals(
        &self,
        by: &Actor,
        project: &str,
        change: &AllowChange,
    ) -> Result<AllowList> {
        if by.agent.is_some() && !change.add.is_empty() {
            return Err(Error::permission(
                "an agent never lets a project use more global secrets: a person runs `ag secrets allow <NAME>` in their own terminal",
            ));
        }
        crate::docs::check_part(project)?;
        self.check_access(by, project, Level::Write)?;
        for name in change.add.iter().chain(&change.remove) {
            crate::secrets::store::check_name(name).map_err(|e| Error::invalid(e.to_string()))?;
        }
        let before = self.stored_allow(by.person_id, project)?;
        let after = merged(&before, &change.add, &change.remove);
        let changed = after != before;
        if changed {
            self.store_allow(by.person_id, project, &after)?;
            self.record(by, "secrets.allow", project, None)?;
        }
        Ok(AllowList {
            project: project.to_string(),
            person: by.person.clone(),
            names: after,
            changed,
        })
    }

    // Adds names to a person's list, for `ag server import` on the host,
    // which reaches the data folder and so needs no access of its own.
    // False when the list held them all.
    pub fn merge_allowed_globals(
        &self,
        person: &Person,
        project: &str,
        names: &[String],
    ) -> Result<bool> {
        crate::docs::check_part(project)?;
        for name in names {
            crate::secrets::store::check_name(name)?;
        }
        let before = self.stored_allow(person.id, project)?;
        let after = merged(&before, names, &[]);
        if after == before {
            return Ok(false);
        }
        self.store_allow(person.id, project, &after)?;
        Ok(true)
    }

    fn stored_allow(&self, person_id: i64, project: &str) -> Result<Vec<String>> {
        let Some(text) = self.setting(&key(person_id, project))? else {
            return Ok(Vec::new());
        };
        serde_json::from_str(&text).map_err(|e| {
            Error::new(format!(
                "the list of global secrets that {project} may use cannot be read on the server: {e}"
            ))
        })
    }

    fn store_allow(&self, person_id: i64, project: &str, names: &[String]) -> Result<()> {
        if names.is_empty() {
            return self.set_setting(&key(person_id, project), None);
        }
        let text = serde_json::to_string(names).map_err(|e| Error::new(e.to_string()))?;
        self.set_setting(&key(person_id, project), Some(&text))
    }
}

// The names sorted, once each.
fn merged(before: &[String], add: &[String], remove: &[String]) -> Vec<String> {
    let mut names: Vec<String> = before
        .iter()
        .chain(add)
        .filter(|n| !remove.contains(n))
        .cloned()
        .collect();
    names.sort();
    names.dedup();
    names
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

    fn change(add: &[&str], remove: &[&str]) -> AllowChange {
        AllowChange {
            add: add.iter().map(|s| s.to_string()).collect(),
            remove: remove.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn each_person_keeps_their_own_list_of_each_project() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let sam = person(&db, "Sam");
        let set = db
            .change_allowed_globals(&ana, "demo", &change(&["ZED", "GH_TOKEN"], &[]))
            .unwrap();
        assert!(set.changed);
        assert_eq!(set.names, ["GH_TOKEN", "ZED"]);
        let again = db
            .change_allowed_globals(&ana, "demo", &change(&["GH_TOKEN"], &[]))
            .unwrap();
        assert!(!again.changed);
        assert_eq!(db.events(10).unwrap().len(), 1);
        assert!(db.allowed_globals(&sam, "demo").unwrap().names.is_empty());
        assert!(db.allowed_globals(&ana, "other").unwrap().names.is_empty());
        let removed = db
            .change_allowed_globals(&ana, "demo", &change(&[], &["ZED"]))
            .unwrap();
        assert_eq!(removed.names, ["GH_TOKEN"]);
        assert!(
            db.change_allowed_globals(&ana, "demo", &change(&["bad name"], &[]))
                .is_err()
        );
        assert!(
            db.change_allowed_globals(&ana, "../x", &change(&["A"], &[]))
                .is_err()
        );
    }

    #[test]
    fn a_closed_project_and_an_agent_are_refused() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let sam = person(&db, "Sam");
        db.grant("Ana", "demo", Level::Write).unwrap();
        db.grant("Sam", "demo", Level::Read).unwrap();
        assert!(db.allowed_globals(&sam, "demo").is_ok());
        let refused = db.change_allowed_globals(&sam, "demo", &change(&["GH_TOKEN"], &[]));
        assert!(refused.unwrap_err().to_string().contains("may not write"));

        let new = super::super::NewSession {
            agent: "claude".into(),
            machine: "dev".into(),
            ..Default::default()
        };
        let (_, token) = db.start_session(&ana, &new).unwrap();
        let agent = db.authenticate(&token).unwrap().unwrap();
        assert!(
            db.change_allowed_globals(&agent, "demo", &change(&["GH_TOKEN"], &[]))
                .is_err()
        );
        db.change_allowed_globals(&ana, "demo", &change(&["GH_TOKEN"], &[]))
            .unwrap();
        let narrowed = db
            .change_allowed_globals(&agent, "demo", &change(&[], &["GH_TOKEN"]))
            .unwrap();
        assert!(narrowed.names.is_empty());
    }

    #[test]
    fn an_import_merges_with_what_is_there() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        db.change_allowed_globals(&ana, "demo", &change(&["GH_TOKEN"], &[]))
            .unwrap();
        let found = db.person("Ana").unwrap();
        assert!(
            db.merge_allowed_globals(&found, "demo", &["OPENAI_KEY".into()])
                .unwrap()
        );
        assert!(
            !db.merge_allowed_globals(&found, "demo", &["GH_TOKEN".into()])
                .unwrap()
        );
        assert_eq!(
            db.allowed_globals(&ana, "demo").unwrap().names,
            ["GH_TOKEN", "OPENAI_KEY"]
        );
    }
}
