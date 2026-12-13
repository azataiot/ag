// A project's approval rules on the server: the branches, commands and
// secrets layers that make an agent wait for a person's yes. They live here
// and not in the project's ag.toml alone, since an agent can edit a file in
// its checkout. Anyone who reads the project reads them, so an agent's guard
// knows what to ask about; only a person who writes in the project changes
// them, never an agent.

use super::{Db, Level, now};
use crate::gate::Rules;
use crate::server::Actor;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

const KEY_PREFIX: &str = "approvals.rules.";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRules {
    pub project: String,
    #[serde(flatten)]
    pub rules: Rules,
    // The person who last changed them, and when. None while unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_at: Option<i64>,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    #[serde(flatten)]
    rules: Rules,
    changed_by: String,
    changed_at: i64,
}

impl Db {
    // The approval rules of a project; empty when no one set any.
    pub fn approval_rules(&self, by: &Actor, project: &str) -> Result<ProjectRules> {
        crate::docs::check_part(project)?;
        self.check_access(by, project, Level::Read)?;
        self.stored_rules(project)
    }

    fn stored_rules(&self, project: &str) -> Result<ProjectRules> {
        let Some(text) = self.setting(&format!("{KEY_PREFIX}{project}"))? else {
            return Ok(ProjectRules {
                project: project.to_string(),
                ..ProjectRules::default()
            });
        };
        let stored: Stored = serde_json::from_str(&text).map_err(|e| {
            Error::new(format!(
                "the approval rules of {project} on the server cannot be read: {e}"
            ))
        })?;
        Ok(ProjectRules {
            project: project.to_string(),
            rules: stored.rules,
            changed_by: Some(stored.changed_by),
            changed_at: Some(stored.changed_at),
        })
    }

    // Sets a project's approval rules, all of them at once. Only a person
    // who writes in the project does: an agent's token is refused, even
    // one that only adds a rule, so the history names a person for each.
    pub fn set_approval_rules(
        &self,
        by: &Actor,
        project: &str,
        rules: &Rules,
    ) -> Result<ProjectRules> {
        if by.agent.is_some() {
            return Err(Error::permission(
                "an agent never changes approval rules: a person does, in the web view or \
                 with `ag approvals rules` in their own terminal",
            ));
        }
        crate::docs::check_part(project)?;
        self.check_access(by, project, Level::Write)?;
        let rules = rules.clone().dedup();
        rules.check()?;
        let key = format!("{KEY_PREFIX}{project}");
        if rules.is_empty() {
            self.set_setting(&key, None)?;
        } else {
            let stored = Stored {
                rules,
                changed_by: by.person.clone(),
                changed_at: now(),
            };
            let text = serde_json::to_string(&stored).map_err(|e| Error::new(e.to_string()))?;
            self.set_setting(&key, Some(&text))?;
        }
        self.record(by, "approvals.rules", project, None)?;
        self.stored_rules(project)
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

    fn agent_of(db: &Db, person: &Actor) -> Actor {
        let new = super::super::NewSession {
            agent: "claude".into(),
            machine: "dev".into(),
            ..Default::default()
        };
        let (_, token) = db.start_session(person, &new).unwrap();
        db.authenticate(&token).unwrap().unwrap()
    }

    fn rules() -> Rules {
        Rules {
            branches: vec!["main".into()],
            commands: vec!["terraform apply*".into()],
            secrets: vec!["production".into()],
            green_merges: false,
        }
    }

    #[test]
    fn a_person_sets_them_and_everyone_who_reads_sees_them() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let unset = db.approval_rules(&ana, "demo").unwrap();
        assert!(unset.rules.is_empty());
        assert_eq!(unset.changed_by, None);

        let set = db.set_approval_rules(&ana, "demo", &rules()).unwrap();
        assert_eq!(set.rules, rules());
        assert_eq!(set.changed_by.as_deref(), Some("Ana"));

        let agent = agent_of(&db, &ana);
        assert_eq!(db.approval_rules(&agent, "demo").unwrap().rules, rules());
        // Another project is untouched.
        assert!(db.approval_rules(&ana, "other").unwrap().rules.is_empty());
    }

    #[test]
    fn an_agent_never_changes_them() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        db.set_approval_rules(&ana, "demo", &rules()).unwrap();
        let agent = agent_of(&db, &ana);
        let err = db
            .set_approval_rules(&agent, "demo", &Rules::default())
            .unwrap_err();
        assert_eq!(err.kind(), crate::ErrorKind::Permission);
        let more = rules().union(&Rules {
            branches: vec!["release/*".into()],
            ..Rules::default()
        });
        assert!(db.set_approval_rules(&agent, "demo", &more).is_err());
        assert_eq!(db.approval_rules(&ana, "demo").unwrap().rules, rules());
    }

    #[test]
    fn only_a_writer_changes_them_and_empty_rules_clear_them() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let sam = person(&db, "Sam");
        db.grant("Ana", "demo", Level::Write).unwrap();
        db.grant("Sam", "demo", Level::Read).unwrap();
        assert!(db.set_approval_rules(&sam, "demo", &rules()).is_err());
        db.set_approval_rules(&ana, "demo", &rules()).unwrap();
        assert_eq!(db.approval_rules(&sam, "demo").unwrap().rules, rules());
        let cleared = db
            .set_approval_rules(&ana, "demo", &Rules::default())
            .unwrap();
        assert!(cleared.rules.is_empty());
        assert_eq!(cleared.changed_by, None);
    }

    #[test]
    fn bad_rules_are_refused() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let bad = Rules {
            branches: vec!["two words".into()],
            ..Rules::default()
        };
        assert_eq!(
            db.set_approval_rules(&ana, "demo", &bad)
                .unwrap_err()
                .kind(),
            crate::ErrorKind::Invalid
        );
        assert!(db.set_approval_rules(&ana, "../x", &rules()).is_err());
    }
}
