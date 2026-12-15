// What a person is told of as it happens: mail that names them, and
// questions from their agents that wait on them. Each person keeps their own
// choice, in the server's settings, and the web console's push and
// `ag mail watch` both go by it. Mail between agents stays quiet unless the
// person asks for every message of their rooms.

use super::{Db, sql};
use crate::server::Actor;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MailNotify {
    // Mail sent to the person, or that names them in a channel.
    #[default]
    Addressed,
    // Every message that reaches the person, agent-to-agent mail in their
    // rooms included.
    All,
    Off,
}

impl MailNotify {
    pub fn as_str(self) -> &'static str {
        match self {
            MailNotify::Addressed => "addressed",
            MailNotify::All => "all",
            MailNotify::Off => "off",
        }
    }

    pub fn parse(text: &str) -> Result<MailNotify> {
        match text {
            "addressed" | "to-me" | "me" => Ok(MailNotify::Addressed),
            "all" => Ok(MailNotify::All),
            "off" | "none" => Ok(MailNotify::Off),
            other => Err(Error::invalid(format!(
                "{other:?} is not a mail notification setting: use addressed, all or off"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyPrefs {
    #[serde(default)]
    pub mail: MailNotify,
    // Questions on the approvals page that the person may answer.
    #[serde(default = "yes")]
    pub approvals: bool,
}

fn yes() -> bool {
    true
}

impl Default for NotifyPrefs {
    fn default() -> Self {
        NotifyPrefs {
            mail: MailNotify::Addressed,
            approvals: true,
        }
    }
}

// A change to some of the settings; what it leaves out stays.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail: Option<MailNotify>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvals: Option<bool>,
}

// One thing to tell a person of: a message or a question, with where it
// opens in the web console, relative to the server's address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    // mail or approval.
    pub kind: String,
    pub id: i64,
    pub project: String,
    pub title: String,
    pub body: String,
    pub path: String,
    pub at: i64,
}

// What came since a cursor, and the cursor to ask from next. A cursor is
// the newest message id and the newest approval id the reader has seen, as
// `<mail>.<approval>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notices {
    pub cursor: String,
    #[serde(default)]
    pub notices: Vec<Notice>,
    pub prefs: NotifyPrefs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NoticeCursor {
    pub mail: i64,
    pub approval: i64,
}

impl NoticeCursor {
    pub fn parse(text: &str) -> Result<NoticeCursor> {
        let bad = || {
            Error::invalid(format!(
                "{text:?} is not a notification cursor: it is <mail id>.<approval id>, as the last answer gave it"
            ))
        };
        let (mail, approval) = text.split_once('.').ok_or_else(bad)?;
        Ok(NoticeCursor {
            mail: mail.parse().map_err(|_| bad())?,
            approval: approval.parse().map_err(|_| bad())?,
        })
    }
}

impl std::fmt::Display for NoticeCursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.mail, self.approval)
    }
}

fn key(person_id: i64) -> String {
    format!("notify.{person_id}")
}

fn person_only(by: &Actor) -> Result<()> {
    if by.agent.is_some() {
        return Err(Error::permission(
            "notifications are a person's own setting: an agent session cannot read or change them",
        ));
    }
    Ok(())
}

impl Db {
    pub fn notify_prefs(&self, by: &Actor) -> Result<NotifyPrefs> {
        person_only(by)?;
        Ok(self
            .setting(&key(by.person_id))?
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default())
    }

    pub fn set_notify_prefs(&self, by: &Actor, change: &NotifyChange) -> Result<NotifyPrefs> {
        let mut prefs = self.notify_prefs(by)?;
        if let Some(mail) = change.mail {
            prefs.mail = mail;
        }
        if let Some(approvals) = change.approvals {
            prefs.approvals = approvals;
        }
        let text = serde_json::to_string(&prefs).map_err(|e| Error::new(e.to_string()))?;
        self.set_setting(&key(by.person_id), Some(&text))?;
        Ok(prefs)
    }

    // Where every reader's cursor stands now: the newest message and the
    // newest question on the server.
    pub fn notice_cursor(&self) -> Result<NoticeCursor> {
        let approval = self
            .conn
            .query_row("SELECT COALESCE(MAX(id), 0) FROM approvals", [], |row| {
                row.get(0)
            })
            .map_err(sql)?;
        Ok(NoticeCursor {
            mail: self.latest_mail()?,
            approval,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::actor::AgentSeat;

    #[test]
    fn a_person_keeps_their_own_choice_and_an_agent_cannot_touch_it() {
        let db = Db::in_memory();
        let ana = db.add_person("Ana").unwrap();
        let ana = Actor::person(ana.id, "Ana");
        let ben = db.add_person("Ben").unwrap();
        let ben = Actor::person(ben.id, "Ben");
        assert_eq!(db.notify_prefs(&ana).unwrap(), NotifyPrefs::default());

        let changed = db
            .set_notify_prefs(
                &ana,
                &NotifyChange {
                    mail: Some(MailNotify::All),
                    approvals: None,
                },
            )
            .unwrap();
        assert_eq!(changed.mail, MailNotify::All);
        assert!(changed.approvals);
        let changed = db
            .set_notify_prefs(
                &ana,
                &NotifyChange {
                    mail: None,
                    approvals: Some(false),
                },
            )
            .unwrap();
        assert_eq!(changed.mail, MailNotify::All);
        assert!(!changed.approvals);
        assert_eq!(db.notify_prefs(&ben).unwrap(), NotifyPrefs::default());

        let agent = Actor {
            agent: Some(AgentSeat {
                name: "claude".into(),
                machine: "dev".into(),
                session: "s1".into(),
                harness_session: None,
            }),
            ..ana.clone()
        };
        assert!(db.notify_prefs(&agent).is_err());
        assert!(
            db.set_notify_prefs(&agent, &NotifyChange::default())
                .is_err()
        );
    }

    #[test]
    fn a_cursor_reads_back_what_it_wrote() {
        let cursor = NoticeCursor {
            mail: 412,
            approval: 37,
        };
        assert_eq!(cursor.to_string(), "412.37");
        assert_eq!(NoticeCursor::parse("412.37").unwrap(), cursor);
        assert!(NoticeCursor::parse("412").is_err());
        assert!(NoticeCursor::parse("a.b").is_err());
        let db = Db::in_memory();
        assert_eq!(db.notice_cursor().unwrap(), NoticeCursor::default());
    }

    #[test]
    fn settings_parse_their_names() {
        assert_eq!(MailNotify::parse("all").unwrap(), MailNotify::All);
        assert_eq!(MailNotify::parse("off").unwrap(), MailNotify::Off);
        assert_eq!(
            MailNotify::parse("addressed").unwrap(),
            MailNotify::Addressed
        );
        assert!(MailNotify::parse("loud").is_err());
    }
}
