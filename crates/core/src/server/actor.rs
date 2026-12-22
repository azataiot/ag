// Who made a change on the ag server. A person acts with their own token. An
// agent session acts with a short-lived token that a person's token started,
// so every write names the agent, the machine and the person behind it.

use crate::agent::Detected;
use crate::user_settings::AGENT_PREFIX;
use crate::{Error, Result};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    pub person_id: i64,
    pub person: String,
    pub agent: Option<AgentSeat>,
}

// The agent half of an actor: which harness, on which machine, in which
// session of the server, and the harness's own session id when it gave one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSeat {
    pub name: String,
    pub machine: String,
    pub session: String,
    pub harness_session: Option<String>,
}

impl Actor {
    pub fn person(person_id: i64, person: &str) -> Actor {
        Actor {
            person_id,
            person: person.to_string(),
            agent: None,
        }
    }

    // The author a comment, reply or round records. Agents keep the
    // `agent@<machine>` form that the web view and review rounds read, and
    // the person behind them is in the server's event log and git history.
    pub fn comment_author(&self) -> String {
        match &self.agent {
            Some(seat) => format!("{AGENT_PREFIX}{}", seat.machine),
            None => self.person.clone(),
        }
    }

    // The agent a reply or an answer names, in the shape the CLI detects.
    pub fn detected(&self) -> Option<Detected> {
        self.agent.as_ref().map(|seat| Detected {
            name: seat.name.clone(),
            variable: "ag server",
            session: seat.harness_session.clone(),
        })
    }

    pub fn session_id(&self) -> Option<&str> {
        self.agent.as_ref().map(|seat| seat.session.as_str())
    }
}

// "Ana", or "claude, started by Ana, on dev".
impl fmt::Display for Actor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.agent {
            Some(seat) => write!(
                f,
                "{}, started by {}, on {}",
                seat.name, self.person, seat.machine
            ),
            None => f.write_str(&self.person),
        }
    }
}

// A person's name is one word that a comment can carry as its author: no
// space, no control character, and not the prefix that marks an agent.
pub fn check_person_name(name: &str) -> Result<()> {
    let ok = (1..=40).contains(&name.chars().count())
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !name.starts_with('.')
        && !name.to_ascii_lowercase().starts_with("agent");
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "{name:?} is not a person's name here: use one word of letters, digits, - _ or ., at most 40 characters, not starting with \"agent\""
        )))
    }
}

// Agent and machine names come from the CLI of another machine, so they are
// checked like the names that `ag` detects itself.
pub fn check_agent_name(name: &str) -> Result<()> {
    let ok = (1..=20).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "{name:?} is not an agent name: use a-z, 0-9 and -, at most 20 characters"
        )))
    }
}

pub fn check_machine_name(name: &str) -> Result<()> {
    let ok = (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "{name:?} is not a machine name: use letters, digits, - _ or ., at most 64 characters"
        )))
    }
}

pub fn check_harness_session(id: &str) -> Result<()> {
    let ok = (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'));
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "{id:?} is not a session id: use letters, digits and - _ . :, at most 128 characters"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent() -> Actor {
        Actor {
            person_id: 1,
            person: "Ana".into(),
            agent: Some(AgentSeat {
                name: "claude".into(),
                machine: "dev".into(),
                session: "s1".into(),
                harness_session: Some("abc".into()),
            }),
        }
    }

    #[test]
    fn an_actor_reads_as_its_chain() {
        assert_eq!(Actor::person(1, "Ana").to_string(), "Ana");
        assert_eq!(agent().to_string(), "claude, started by Ana, on dev");
    }

    #[test]
    fn agents_write_as_agent_at_their_machine() {
        assert_eq!(Actor::person(1, "Ana").comment_author(), "Ana");
        assert_eq!(agent().comment_author(), "agent@dev");
        let detected = agent().detected().unwrap();
        assert_eq!(detected.name, "claude");
        assert_eq!(detected.session.as_deref(), Some("abc"));
        assert!(Actor::person(1, "Ana").detected().is_none());
    }

    #[test]
    fn names_are_checked() {
        for good in ["Ana", "sam-2", "Ayşe", "a.b"] {
            check_person_name(good).unwrap();
        }
        for bad in ["", "two words", "agent@dev", "Agent", ".hidden", "a/b"] {
            assert!(check_person_name(bad).is_err(), "{bad}");
        }
        check_agent_name("claude").unwrap();
        assert!(check_agent_name("Claude").is_err());
        check_machine_name("dev-box.local").unwrap();
        assert!(check_machine_name("a b").is_err());
        check_harness_session("0199-ab:c_d.e").unwrap();
        assert!(check_harness_session("a/b").is_err());
    }
}
