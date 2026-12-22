// The mailroom: rooms of a project, their channels and direct threads, and
// the messages that people and named agents send in them. The server holds
// every message; each member a message reaches has a receipt that says when
// it was delivered, by which route, and when it was read.
//
// A room stands on its own. Whoever opens it leads it first, and leading is
// a role that any number of people or agents can hold and hand on. Rooms are
// kept apart: an agent reads, posts in and hears from only the rooms it is a
// member of. A room goes from open to closing (no new tasks) to archived
// (read-only, still searchable, reopenable). Only a person deletes a room,
// and a deleted room can be restored for 30 days before its messages go;
// the event log keeps who did what.
//
// A member is written as a person's name, such as `Ana`, or an agent's
// name in the project, such as `@opus`. An agent's name outlives its
// session: a new session that takes the name gets the mail left for it.
// A name is taken for the whole project or for one room alone, so two
// crews of a project can each have an @codex: in a room, @codex is the
// session that took the name for that room, or else the one that holds it
// for the whole project. Each session sees and hears only its own rooms.

mod log;
mod messages;
mod rooms;
mod wake;

use super::{Db, sql};
use crate::notes::refs::NoteCopy;
use crate::server::Actor;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

pub use log::{
    LOAD_BUDGET as LOG_LOAD_BUDGET, LogEntry, LogKind, LogState, MAX_ACTIVE as MAX_LOG_ACTIVE,
    MAX_ENTRY as MAX_LOG_ENTRY, NewLogEntry, RoomLog, SUMMARIZE_AT, entry_number, log_envelope,
    parse_entry_number, reading_order,
};
pub use messages::{DEFAULT_HOPS, MAX_HOPS};

// How long a deleted room can be restored before its messages are gone.
pub const PURGE_AFTER: i64 = 30 * 24 * 60 * 60;

// The channel every room starts with, holding all its members.
pub const GENERAL: &str = "general";

const MAX_PURPOSE: usize = 2_000;
// What an agent says of its state, in bytes.
pub const MAX_STATE_NOTE: usize = 1_000;
const MAX_BODY: usize = 20_000;
// What the system writes as the author of its own notes.
pub const SYSTEM_AUTHOR: &str = "ag";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RoomState {
    Open,
    // No new tasks; the room archives itself once its tasks are done.
    Closing,
    // Read-only and searchable; nothing is pushed.
    Archived,
    // Gone for everyone but people, who may restore it for 30 days.
    Deleted,
}

impl RoomState {
    pub fn as_str(self) -> &'static str {
        match self {
            RoomState::Open => "open",
            RoomState::Closing => "closing",
            RoomState::Archived => "archived",
            RoomState::Deleted => "deleted",
        }
    }

    fn parse(text: &str) -> RoomState {
        match text {
            "closing" => RoomState::Closing,
            "archived" => RoomState::Archived,
            "deleted" => RoomState::Deleted,
            _ => RoomState::Open,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Lead,
    Member,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Lead => "lead",
            Role::Member => "member",
        }
    }

    pub fn parse(text: &str) -> Result<Role> {
        match text {
            "lead" => Ok(Role::Lead),
            "member" => Ok(Role::Member),
            other => Err(Error::invalid(format!(
                "{other:?} is not a role in a room: use lead or member"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChannelKind {
    Channel,
    // A thread between two members, made on the first message.
    Direct,
}

impl ChannelKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ChannelKind::Channel => "channel",
            ChannelKind::Direct => "direct",
        }
    }

    fn parse(text: &str) -> ChannelKind {
        if text == "direct" {
            ChannelKind::Direct
        } else {
            ChannelKind::Channel
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageKind {
    Note,
    // A message that hands its addressee a task on the board.
    Task,
    // A note the server writes, such as a room closing.
    System,
}

impl MessageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MessageKind::Note => "note",
            MessageKind::Task => "task",
            MessageKind::System => "system",
        }
    }

    fn parse(text: &str) -> MessageKind {
        match text {
            "task" => MessageKind::Task,
            "system" => MessageKind::System,
            _ => MessageKind::Note,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomMember {
    pub member: String,
    pub role: Role,
    pub added_by: String,
    pub added_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    pub id: i64,
    pub project: String,
    pub name: String,
    #[serde(default)]
    pub purpose: String,
    pub state: RoomState,
    // Who opened it, as the history names actors.
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closing_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_by: Option<String>,
    // When a deleted room's messages are gone for good.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purge_at: Option<i64>,
    // Agent replies in a row with no person before the room stops the
    // chain, when a person set it; None is DEFAULT_HOPS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hops: Option<i64>,
    #[serde(default)]
    pub members: Vec<RoomMember>,
    // Tasks handed out in the room that are not done yet.
    #[serde(default)]
    pub open_tasks: i64,
}

impl Room {
    // How many agent replies in a row the room takes before a person has
    // to step in.
    pub fn hop_limit(&self) -> i64 {
        self.max_hops.unwrap_or(messages::DEFAULT_HOPS)
    }

    pub fn leads(&self) -> impl Iterator<Item = &str> {
        self.members
            .iter()
            .filter(|m| m.role == Role::Lead)
            .map(|m| m.member.as_str())
    }

    pub fn has(&self, member: &str) -> bool {
        self.members.iter().any(|m| m.member == member)
    }

    pub fn is_lead(&self, member: &str) -> bool {
        self.leads().any(|m| m == member)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NewRoom {
    pub name: String,
    #[serde(default)]
    pub purpose: String,
    // Members besides whoever opens it, who leads it.
    #[serde(default)]
    pub members: Vec<String>,
    // An agent session leads the new room under this name, taken for the
    // room alone, instead of the name it holds now.
    #[serde(default, rename = "as", skip_serializing_if = "Option::is_none")]
    pub as_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    pub id: i64,
    pub project: String,
    pub room: String,
    pub name: String,
    pub kind: ChannelKind,
    #[serde(default)]
    pub topic: String,
    // Agents read it but only people post.
    #[serde(default)]
    pub people_only: bool,
    pub created_by: String,
    pub created_at: i64,
    #[serde(default)]
    pub members: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentName {
    pub project: String,
    // Without the @.
    pub name: String,
    pub person: String,
    // The session that holds the name now, and whether it still runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub live: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_session: Option<String>,
    // How mail reaches it: pull, hook, channel, runner or rex.
    pub wake: String,
    pub may_open_rooms: bool,
    // What its hooks last said: working, idle, blocked or gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_at: Option<i64>,
    pub bound_at: i64,
    // The folder its session works in, as its hooks said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    // The Rex block (pane) a Rex wake types into.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rex_block: Option<String>,
    // The room the name was taken for alone; none when it holds for the
    // whole project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    #[serde(skip)]
    pub(crate) room_id: i64,
}

// The rooms an actor sits in. A person sits in every room they read; an
// agent session in the rooms of its name, as `Db::seat` works them out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Seat {
    Everywhere,
    Rooms(Vec<i64>),
    Project { except: Vec<i64> },
}

impl Seat {
    pub(super) fn holds(&self, room: i64) -> bool {
        match self {
            Seat::Everywhere => true,
            Seat::Rooms(rooms) => rooms.contains(&room),
            Seat::Project { except } => !except.contains(&room),
        }
    }

    // The same as a condition on a column of room ids. The ids are the
    // server's own integers, never text from a request.
    pub(super) fn sql(&self, column: &str) -> String {
        let list = |ids: &[i64]| {
            ids.iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        match self {
            Seat::Everywhere => "1".to_string(),
            Seat::Project { except } if except.is_empty() => "1".to_string(),
            Seat::Rooms(rooms) if rooms.is_empty() => "0".to_string(),
            Seat::Rooms(rooms) => format!("{column} IN ({})", list(rooms)),
            Seat::Project { except } => format!("{column} NOT IN ({})", list(except)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: i64,
    pub project: String,
    pub room: String,
    pub channel: String,
    pub channel_kind: ChannelKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<i64>,
    // A person's name, an agent's @name, or ag for the system.
    pub author: String,
    // person, agent or system: set by the server from the token, never
    // from the text.
    pub author_kind: String,
    // The person behind the author.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    // How the history names the writer.
    pub actor: String,
    pub kind: MessageKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub to: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cites: Vec<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<i64>,
    pub body: String,
    // Agent replies in a row with no person among them.
    #[serde(default)]
    pub hops: i64,
    pub created_at: i64,
    // How many `:::question` blocks it asks the members it names.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub questions: i64,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

// "#412": how people, agents and every page name a mail. The number is the
// message's id, given once on the whole server.
pub fn number(id: i64) -> String {
    format!("#{id}")
}

// Reads a mail's number as people write it: `412` or `#412`.
pub fn parse_number(text: &str) -> Option<i64> {
    let digits = text.trim().trim_start_matches('#');
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|n| *n > 0)
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NewMessage {
    // The room, when the sender is in more than one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    // A channel of the room; without one the message is direct to `to`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(default)]
    pub to: Vec<String>,
    pub body: String,
    // Hand the addressee a task on the board.
    #[serde(default)]
    pub task: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_when: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<i64>,
    // Messages the server copies into the envelope, so a reader can check
    // what the sender quotes.
    #[serde(default)]
    pub cites: Vec<i64>,
    // A message to pass on, which the sender can read: the server copies
    // it, with who wrote it, where and when, and the reader gets that one
    // message without access to the thread it sits in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forward: Option<i64>,
    // The sender's notes the body references, copied by the server for a
    // person's message; never taken from a request, and an agent's message
    // keeps none.
    #[serde(skip)]
    pub notes: Vec<NoteCopy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub member: String,
    // The message names this member, or is direct to them.
    pub addressed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at: Option<i64>,
    // When this member answered the message's questions, and the number
    // of the reply that holds the answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxItem {
    pub message: Message,
    pub addressed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at: Option<i64>,
    // When the reader answered its questions, if it asks them any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<i64>,
}

impl InboxItem {
    // What its questions wait on, for the reader: none, open or answered.
    pub fn question_state(&self) -> Option<&'static str> {
        if !self.addressed {
            return None;
        }
        question_state(&self.message, self.answered_at)
    }
}

// "open" while a message's questions wait on a member it names, "answered"
// once they answered, and none for a message that asks nothing.
pub fn question_state(m: &Message, answered_at: Option<i64>) -> Option<&'static str> {
    (m.questions > 0).then_some(if answered_at.is_some() {
        "answered"
    } else {
        "open"
    })
}

// A message as its reader gets it: with the messages it cites, copied by
// the server, and who it reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub message: Message,
    // Whether it names the reader. A person's channel post that names
    // other agents is context for this one, not an instruction.
    pub addressed: bool,
    #[serde(default)]
    pub cited: Vec<Message>,
    // The sender's notes the message referenced, as they were when it was
    // sent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<NoteCopy>,
    #[serde(default)]
    pub receipts: Vec<Receipt>,
}

impl Envelope {
    // The text an agent reads, the same by every route. Attributes come
    // from the server; the body cannot close the tag or open another.
    pub fn render(&self) -> String {
        let m = &self.message;
        let mut out = format!(
            "<ag-mail id=\"{}\" project=\"{}\" room=\"{}\" channel=\"{}\" from=\"{}\" from_kind=\"{}\"",
            m.id,
            m.project,
            m.room,
            attr(&channel_label(m)),
            attr(&m.author),
            m.author_kind
        );
        if let Some(person) = &m.person {
            out.push_str(&format!(" person=\"{}\"", attr(person)));
        }
        out.push_str(&format!(" kind=\"{}\"", m.kind.as_str()));
        if let Some(task) = m.task {
            out.push_str(&format!(" task=\"{task}\""));
        }
        if let Some(reply) = m.reply_to {
            out.push_str(&format!(" reply_to=\"{reply}\""));
        }
        if !m.to.is_empty() {
            out.push_str(&format!(" to=\"{}\"", attr(&m.to.join(" "))));
        }
        if !m.cites.is_empty() {
            let cites: Vec<String> = m.cites.iter().map(|c| c.to_string()).collect();
            out.push_str(&format!(" cites=\"{}\"", cites.join(" ")));
        }
        if m.questions > 0 {
            out.push_str(&format!(" questions=\"{}\"", m.questions));
        }
        out.push_str(&format!(
            " for_you=\"{}\" at=\"{}\">\n",
            if self.addressed { "yes" } else { "context" },
            crate::server::utc(m.created_at)
        ));
        out.push_str(&body_text(&m.body));
        if !m.body.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("</ag-mail>\n");
        for note in &self.notes {
            out.push_str(&note.envelope());
            out.push('\n');
        }
        for cited in &self.cited {
            out.push_str(&format!(
                "<ag-cited id=\"{}\" from=\"{}\" from_kind=\"{}\" at=\"{}\">\n{}",
                cited.id,
                attr(&cited.author),
                cited.author_kind,
                crate::server::utc(cited.created_at),
                body_text(&cited.body)
            ));
            if !cited.body.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("</ag-cited>\n");
        }
        out
    }
}

// "#crew", or "@codex + @lead" for a direct thread.
pub fn channel_label(m: &Message) -> String {
    match m.channel_kind {
        ChannelKind::Channel => format!("#{}", m.channel),
        ChannelKind::Direct => m.channel.replace('+', " + "),
    }
}

fn attr(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

// A body keeps its code and markup, but cannot write a tag of ag's own.
fn body_text(text: &str) -> String {
    text.replace("</ag-", "&lt;/ag-").replace("<ag-", "&lt;ag-")
}

// Which messages an inbox or a history holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    // Only messages not read yet.
    #[serde(default)]
    pub unread: bool,
    // Only messages newer than this id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    // An inbox's tag, one of `MAIL_TAGS`: questions that wait on the
    // reader, questions they answered, tasks, or mail addressed to them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    // Newest first: the newest messages that match, not the oldest.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub newest: bool,
}

// The tags an inbox filters on.
pub const MAIL_TAGS: [&str; 4] = ["questions", "answered", "task", "for-you"];

// A tag from a person or an agent, checked against `MAIL_TAGS`.
pub fn check_mail_tag(tag: &str) -> crate::Result<&'static str> {
    let tag = tag.trim().trim_start_matches('#');
    MAIL_TAGS
        .iter()
        .find(|t| t.eq_ignore_ascii_case(tag))
        .copied()
        .ok_or_else(|| {
            crate::Error::invalid(format!(
                "no mail tag {tag:?}: give one of {}",
                MAIL_TAGS.join(", ")
            ))
        })
}

// A member as written: an agent's @name in the project, or a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Who {
    Agent(String),
    Person(String),
}

impl Who {
    pub(super) fn member(&self) -> String {
        match self {
            Who::Agent(name) => format!("@{name}"),
            Who::Person(name) => name.clone(),
        }
    }
}

// Room and channel names: lowercase letters, digits and -, so they read
// the same in a URL, a command and a message.
pub fn check_room_name(name: &str, what: &str) -> Result<()> {
    let ok = (1..=40).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-');
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "{name:?} is not a {what} name: use a-z, 0-9 and -, at most 40 characters"
        )))
    }
}

fn check_text(value: &str, what: &str, max: usize, may_be_empty: bool) -> Result<()> {
    if (!may_be_empty && value.trim().is_empty()) || value.len() > max {
        return Err(Error::invalid(format!(
            "a {what} takes {}at most {max} bytes",
            if may_be_empty { "" } else { "some text and " }
        )));
    }
    if value
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
    {
        return Err(Error::invalid(format!(
            "a {what} may not hold control characters"
        )));
    }
    Ok(())
}

// The next mail number. It is one more than any number given before, so a
// number never names a second mail, even once a deleted room's messages
// are purged.
pub(super) fn next_number(conn: &rusqlite::Connection) -> Result<i64> {
    conn.query_row(
        "UPDATE mail_numbers SET last = MAX(last, (SELECT COALESCE(MAX(id), 0) FROM messages)) + 1
         WHERE id = 1 RETURNING last",
        [],
        |row| row.get(0),
    )
    .map_err(sql)
}

impl Db {
    // Counts the questions of mail written before ag kept the count, and
    // marks the answers people sent to them, once, after the step that
    // added the columns.
    pub(crate) fn fill_questions(&self) -> Result<()> {
        let todo: Vec<(i64, String)> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id, body FROM messages WHERE questions < 0")
                .map_err(sql)?;
            let rows = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(sql)?;
            rows.collect::<std::result::Result<_, _>>().map_err(sql)?
        };
        if todo.is_empty() {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        for (id, body) in &todo {
            let asked = crate::docs::mail_questions(body).0.len() as i64;
            tx.execute(
                "UPDATE messages SET questions = ?2 WHERE id = ?1",
                rusqlite::params![id, asked],
            )
            .map_err(sql)?;
        }
        // An answer is a person's reply whose answers block names the
        // message it answers; the newest one counts.
        let answers: Vec<(i64, i64, String, i64, String)> = {
            let mut stmt = tx
                .prepare(
                    "SELECT id, reply_to, author, created_at, body FROM messages
                     WHERE author_kind = 'person' AND reply_to IS NOT NULL
                     AND body LIKE '%```ag-answers%' ORDER BY id",
                )
                .map_err(sql)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                })
                .map_err(sql)?;
            rows.collect::<std::result::Result<_, _>>().map_err(sql)?
        };
        for (id, parent, author, at, body) in answers {
            if crate::docs::answers_in(&body).is_some_and(|sheet| sheet.message == parent) {
                tx.execute(
                    "UPDATE receipts SET answered_at = ?3, answer_id = ?4
                     WHERE message_id = ?1 AND member = ?2",
                    rusqlite::params![parent, author, at, id],
                )
                .map_err(sql)?;
            }
        }
        tx.commit().map_err(sql)
    }

    // Reads a member as written, checking that the person or the agent
    // name exists in the project.
    pub(super) fn who(&self, project: &str, text: &str) -> Result<Who> {
        let text = text.trim();
        if let Some(name) = text.strip_prefix('@') {
            crate::server::actor::check_agent_name(name)?;
            let known: Option<i64> = {
                use rusqlite::OptionalExtension;
                self.conn
                    .query_row(
                        "SELECT person_id FROM agent_names WHERE project = ?1 AND name = ?2 LIMIT 1",
                        rusqlite::params![project, name],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(sql)?
            };
            if known.is_none() {
                return Err(Error::not_found(format!(
                    "no agent @{name} in {project}: an agent takes a name with `ag agent name {name}`"
                )));
            }
            return Ok(Who::Agent(name.to_string()));
        }
        let person = self.person(text)?;
        Ok(Who::Person(person.name))
    }

    // The person behind a member, as an actor, to check what they reach.
    pub(super) fn person_of(&self, project: &str, who: &Who) -> Result<Actor> {
        use rusqlite::OptionalExtension;
        let name = match who {
            Who::Person(name) => name.clone(),
            Who::Agent(agent) => self
                .conn
                .query_row(
                    "SELECT p.name FROM agent_names a JOIN people p ON p.id = a.person_id
                     WHERE a.project = ?1 AND a.name = ?2 LIMIT 1",
                    rusqlite::params![project, agent],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql)?
                .ok_or_else(|| Error::not_found(format!("no agent @{agent} in {project}")))?,
        };
        let person = self.person(&name)?;
        Ok(Actor::person(person.id, &person.name))
    }
}

#[cfg(test)]
mod tests;
