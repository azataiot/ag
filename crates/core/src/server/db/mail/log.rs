// The captain's log of a room: short typed entries (decisions, rules, open
// items, summaries and handovers) that the room's lead writes, that people
// read and correct on the web, and that loads back into the lead whenever
// its session starts again or compacts.
//
// The log belongs to the room, not to an agent, so it outlives compaction,
// new sessions and handover. An entry's text is never changed: a change is
// a new entry that supersedes the old one, and every change of state goes
// into the events with who made it, so the log is also the room's record.
//
// The log loads into every future lead, so a bad entry keeps working long
// after the mail that caused it. Who wrote an entry comes from the token,
// never from the text; an agent's rule binds only once a person confirms
// it; a person's entry is theirs, and no agent strikes, folds or
// supersedes it; and the text cannot hold ag's own tags or a credential.

use super::{Room, RoomState, check_text};
use crate::server::Actor;
use crate::server::db::{Db, Level, now, sql};
use crate::{Error, Result};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

// The longest entry. Detail goes in a mail, which the entry cites.
pub const MAX_ENTRY: usize = 1_000;
// The most active entries a room holds; the lead closes, supersedes or
// summarizes some before it adds more.
pub const MAX_ACTIVE: usize = 200;
// Past this many active entries, the lead is told to summarize.
pub const SUMMARIZE_AT: usize = 150;
const MAX_CITES: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogKind {
    // A choice made, and the mail it rests on.
    Decision,
    // A standing instruction for the room.
    Rule,
    // Something the room waits on.
    Open,
    // One entry that folds many older ones.
    Summary,
    // Written by the server when the lead changes.
    Handover,
}

impl LogKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LogKind::Decision => "decision",
            LogKind::Rule => "rule",
            LogKind::Open => "open",
            LogKind::Summary => "summary",
            LogKind::Handover => "handover",
        }
    }

    pub fn parse(text: &str) -> Result<LogKind> {
        match text.trim() {
            "decision" => Ok(LogKind::Decision),
            "rule" => Ok(LogKind::Rule),
            "open" => Ok(LogKind::Open),
            "summary" => Ok(LogKind::Summary),
            "handover" => Ok(LogKind::Handover),
            other => Err(Error::invalid(format!(
                "{other:?} is not a kind of log entry: use decision, rule, open or summary"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogState {
    Active,
    // An open item that ended, with a note.
    Closed,
    // A newer entry replaced it.
    Superseded,
    // A person struck it as wrong, with a reason.
    Struck,
}

impl LogState {
    pub fn as_str(self) -> &'static str {
        match self {
            LogState::Active => "active",
            LogState::Closed => "closed",
            LogState::Superseded => "superseded",
            LogState::Struck => "struck",
        }
    }

    fn parse(text: &str) -> LogState {
        match text {
            "closed" => LogState::Closed,
            "superseded" => LogState::Superseded,
            "struck" => LogState::Struck,
            _ => LogState::Active,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    // The entry's number on the whole server, written L17.
    pub id: i64,
    pub project: String,
    pub room: String,
    pub kind: LogKind,
    pub text: String,
    // A person's name, an agent's @name, or ag for the server.
    pub author: String,
    // person, agent or system: set by the server from the token.
    pub author_kind: String,
    // The person behind the author: the person who started the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    // Mail numbers it rests on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cites: Vec<i64>,
    // Entries it replaces.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supersedes: Vec<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<i64>,
    pub state: LogState,
    #[serde(default)]
    pub pinned: bool,
    // Who confirmed an agent's rule; a person's rule is theirs from the
    // start. A rule with none waits for a person and does not bind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_at: Option<i64>,
    // Who last closed, struck or superseded it, why, and when.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_at: Option<i64>,
    pub created_at: i64,
}

impl LogEntry {
    pub fn by_person(&self) -> bool {
        self.author_kind == "person"
    }

    // A rule binds once a person wrote or confirmed it.
    pub fn binds(&self) -> bool {
        self.kind != LogKind::Rule || self.confirmed_by.is_some()
    }

    pub fn active(&self) -> bool {
        self.state == LogState::Active
    }

    // Where it reads among the active entries: pinned, rules, open items,
    // then the rest newest first.
    pub fn rank(&self) -> u8 {
        match (self.pinned, self.kind) {
            (true, _) => 0,
            (_, LogKind::Rule) => 1,
            (_, LogKind::Open) => 2,
            _ => 3,
        }
    }
}

// "L17": how pages, commands and the lead name a log entry, apart from a
// mail's #412.
pub fn entry_number(id: i64) -> String {
    format!("L{id}")
}

// Reads an entry's number as people write it: `17` or `L17`.
pub fn parse_entry_number(text: &str) -> Option<i64> {
    let digits = text.trim();
    let digits = digits
        .strip_prefix('L')
        .or_else(|| digits.strip_prefix('l'))
        .unwrap_or(digits);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|n| *n > 0)
}

// Active entries in the order they read, then the rest newest first.
pub fn reading_order(entries: &mut [LogEntry]) {
    entries.sort_by(|a, b| {
        (!a.active(), a.rank(), std::cmp::Reverse(a.id)).cmp(&(
            !b.active(),
            b.rank(),
            std::cmp::Reverse(b.id),
        ))
    });
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NewLogEntry {
    pub kind: String,
    pub text: String,
    #[serde(default)]
    pub cites: Vec<i64>,
}

// A room's log as its reader may see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomLog {
    pub project: String,
    pub room: String,
    pub entries: Vec<LogEntry>,
    // Active entries in the room, whatever the reader sees.
    pub active: usize,
    // The reader may add entries, close and supersede: people who write in
    // the project and the room's leads.
    pub may_write: bool,
    // The reader may strike, pin and confirm: people who write.
    pub may_judge: bool,
    // A crew member reads rules and decisions only.
    #[serde(default)]
    pub partial: bool,
}

const LOG_SELECT: &str = "SELECT l.id, r.project, r.name, l.kind, l.text, l.author, l.author_kind,
    p.name, l.cites, l.supersedes, l.superseded_by, l.state, l.pinned, l.confirmed_by,
    l.confirmed_at, l.state_by, l.state_note, l.state_at, l.created_at, l.room_id
    FROM room_log l JOIN rooms r ON r.id = l.room_id LEFT JOIN people p ON p.id = l.person_id";

fn ids(text: &str) -> Vec<i64> {
    text.split_whitespace()
        .filter_map(|n| n.parse().ok())
        .collect()
}

fn id_list(ids: &[i64]) -> String {
    ids.iter().map(i64::to_string).collect::<Vec<_>>().join(" ")
}

fn entry_row(row: &Row) -> rusqlite::Result<LogEntry> {
    let kind: String = row.get(3)?;
    let state: String = row.get(11)?;
    let cites: String = row.get(8)?;
    let supersedes: String = row.get(9)?;
    Ok(LogEntry {
        id: row.get(0)?,
        project: row.get(1)?,
        room: row.get(2)?,
        kind: LogKind::parse(&kind).unwrap_or(LogKind::Decision),
        text: row.get(4)?,
        author: row.get(5)?,
        author_kind: row.get(6)?,
        person: row.get(7)?,
        cites: ids(&cites),
        supersedes: ids(&supersedes),
        superseded_by: row.get(10)?,
        state: LogState::parse(&state),
        pinned: row.get::<_, i64>(12)? != 0,
        confirmed_by: row.get(13)?,
        confirmed_at: row.get(14)?,
        state_by: row.get(15)?,
        state_note: row.get(16)?,
        state_at: row.get(17)?,
        created_at: row.get(18)?,
    })
}

// The text of an entry: short, no control characters, none of ag's own
// tags, and nothing that looks like a credential.
fn check_entry_text(text: &str, what: &str) -> Result<()> {
    if text.chars().count() > MAX_ENTRY {
        return Err(Error::invalid(format!(
            "a {what} takes at most {MAX_ENTRY} characters: put the detail in a mail and cite it"
        )));
    }
    check_text(text, what, MAX_ENTRY * 4, false)?;
    let lower = text.to_ascii_lowercase();
    if lower.contains("<ag-") || lower.contains("</ag-") {
        return Err(Error::invalid(format!(
            "a {what} may not hold ag's own tags, such as <ag-mail> or <ag-log>"
        )));
    }
    if !crate::screen::lines(text).is_empty() {
        return Err(Error::invalid(format!(
            "this {what} looks like it holds a credential: the log loads into every future lead, so keep secrets in the vault"
        )));
    }
    Ok(())
}

// The decision a person's answers make: one line a question, its prompt
// then the picks, cut to fit one entry.
fn answers_text(answers: &[crate::docs::MailAnswer]) -> String {
    let one_line = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
    let lines: Vec<String> = answers
        .iter()
        .map(|a| {
            let mut picks = a.choices.clone();
            if let Some(own) = &a.own {
                picks.push(format!("\"{}\"", one_line(own)));
            }
            let prompt = one_line(&a.prompt);
            let prompt = if prompt.is_empty() {
                a.question.clone()
            } else {
                prompt
            };
            let sep = if prompt.ends_with(['?', ':']) {
                " "
            } else {
                ": "
            };
            let mut line = format!("{prompt}{sep}{}", picks.join(", "));
            if !a.note.is_empty() {
                line.push_str(&format!(" ({})", one_line(&a.note)));
            }
            line
        })
        .collect();
    let text = lines.join("\n");
    if text.chars().count() <= MAX_ENTRY {
        return text;
    }
    let mut cut: String = text.chars().take(MAX_ENTRY - 30).collect();
    cut.push_str(" ... (the rest is in the reply)");
    cut
}

// What the actor may do in a room's log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    // A person who may write in the project.
    Person,
    // A person who may only read.
    Reader,
    // A lead of the room.
    Lead,
    // An agent member of the room that does not lead it.
    Crew,
}

impl Db {
    fn standing(&self, by: &Actor, room: &Room) -> Result<Standing> {
        if by.agent.is_none() {
            return Ok(if self.reach(by)?.can(&room.project, Level::Write) {
                Standing::Person
            } else {
                Standing::Reader
            });
        }
        Ok(if self.steers(by, room)? {
            Standing::Lead
        } else {
            Standing::Crew
        })
    }

    fn log_entry(&self, id: i64) -> Result<Option<(LogEntry, i64)>> {
        self.conn
            .query_row(&format!("{LOG_SELECT} WHERE l.id = ?1"), [id], |row| {
                Ok((entry_row(row)?, row.get::<_, i64>(19)?))
            })
            .optional()
            .map_err(sql)
    }

    // The room's log for its reader. People read it all; a lead reads it
    // all; a crew member reads the rules that bind and the decisions.
    // `all` adds the closed, struck and superseded entries.
    pub fn room_log(&self, by: &Actor, project: &str, room: &str, all: bool) -> Result<RoomLog> {
        let room = self.room(by, project, room)?;
        let standing = self.standing(by, &room)?;
        let state = if all { "1" } else { "l.state = 'active'" };
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{LOG_SELECT} WHERE l.room_id = ?1 AND {state} ORDER BY l.id DESC"
            ))
            .map_err(sql)?;
        let rows = stmt.query_map([room.id], entry_row).map_err(sql)?;
        let mut entries: Vec<LogEntry> =
            rows.collect::<std::result::Result<_, _>>().map_err(sql)?;
        let partial = standing == Standing::Crew;
        if partial {
            entries
                .retain(|e| (e.kind == LogKind::Rule && e.binds()) || e.kind == LogKind::Decision);
        }
        reading_order(&mut entries);
        Ok(RoomLog {
            project: room.project.clone(),
            room: room.name.clone(),
            active: self.active_entries(room.id)?,
            entries,
            may_write: matches!(standing, Standing::Person | Standing::Lead)
                && room.state != RoomState::Archived,
            may_judge: standing == Standing::Person && room.state != RoomState::Archived,
            partial,
        })
    }

    fn active_entries(&self, room: i64) -> Result<usize> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM room_log WHERE room_id = ?1 AND state = 'active'",
                [room],
                |row| row.get::<_, i64>(0),
            )
            .map(|n| n as usize)
            .map_err(sql)
    }

    // The room an entry of the project is in, for a reader who may see the
    // room: where a page goes back to after a change to the entry.
    pub fn log_entry_room(&self, by: &Actor, project: &str, id: i64) -> Result<String> {
        let missing =
            || Error::not_found(format!("no log entry {} in {project}", entry_number(id)));
        let (entry, room_id) = self.log_entry(id)?.ok_or_else(missing)?;
        if entry.project != project {
            return Err(missing());
        }
        let room = self.room_by_id(room_id)?;
        if room.state == RoomState::Deleted {
            return Err(missing());
        }
        Ok(self.room(by, project, &room.name)?.name)
    }

    // The rooms the cited mails of a project sit in, by mail number, so a
    // cite links to its own room. Mail that is gone or in a deleted room
    // is left out.
    pub fn cited_rooms(
        &self,
        project: &str,
        ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, String>> {
        let mut rooms = std::collections::HashMap::new();
        for &id in ids {
            if rooms.contains_key(&id) {
                continue;
            }
            let Some((message, room_id, _)) = self.message_by_id(id)? else {
                continue;
            };
            if message.project != project || self.room_by_id(room_id)?.state == RoomState::Deleted {
                continue;
            }
            rooms.insert(id, message.room);
        }
        Ok(rooms)
    }

    // A room whose log the actor may write in, and how they stand.
    fn writable_log(&self, by: &Actor, project: &str, room: &str) -> Result<(Room, Standing)> {
        let room = self.room(by, project, room)?;
        let standing = self.standing(by, &room)?;
        if !matches!(standing, Standing::Person | Standing::Lead) {
            return Err(Error::permission(format!(
                "only a lead of {} or a person who may write in {} writes in its log: mail the lead instead",
                room.name, room.project
            )));
        }
        if room.state == RoomState::Archived {
            return Err(Error::conflict(format!(
                "{} is archived and its log is read-only: reopen it first",
                room.name
            )));
        }
        Ok((room, standing))
    }

    // The mails an entry cites must be ones its writer can read.
    fn check_log_cites(&self, by: &Actor, project: &str, cites: &[i64]) -> Result<Vec<i64>> {
        if cites.len() > MAX_CITES {
            return Err(Error::invalid(format!(
                "an entry cites at most {MAX_CITES} mails"
            )));
        }
        let me = self.mail_self(by, project)?;
        let mut checked = Vec::new();
        for id in cites {
            self.visible_message(by, project, *id, &me)?;
            if !checked.contains(id) {
                checked.push(*id);
            }
        }
        Ok(checked)
    }

    // Writes one entry. The caller has checked who may write it.
    #[allow(clippy::too_many_arguments)]
    fn insert_entry(
        &self,
        by: &Actor,
        room: &Room,
        kind: LogKind,
        text: &str,
        cites: &[i64],
        supersedes: &[i64],
        system: bool,
    ) -> Result<i64> {
        let at = now();
        let (author, author_kind, person_id, session) = if system {
            (super::SYSTEM_AUTHOR.to_string(), "system", None, None)
        } else if by.agent.is_some() {
            (
                self.mail_self(by, &room.project)?,
                "agent",
                Some(by.person_id),
                by.session_id().map(str::to_string),
            )
        } else {
            (by.person.clone(), "person", Some(by.person_id), None)
        };
        // A person's rule binds at once; an agent's waits for a person.
        let confirmed = (author_kind == "person" && kind == LogKind::Rule).then(|| author.clone());
        self.conn
            .execute(
                "INSERT INTO room_log (room_id, kind, text, author, author_kind, person_id,
                 session_id, cites, supersedes, state, pinned, confirmed_by, confirmed_at, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'active', 0, ?10, ?11, ?12)",
                params![
                    room.id,
                    kind.as_str(),
                    text,
                    author,
                    author_kind,
                    person_id,
                    session,
                    id_list(cites),
                    id_list(supersedes),
                    confirmed,
                    confirmed.as_ref().map(|_| at),
                    at
                ],
            )
            .map_err(sql)?;
        Ok(self.conn.last_insert_rowid())
    }

    fn room_full(&self, room: &Room, adding: usize, freeing: usize) -> Result<()> {
        let active = self.active_entries(room.id)?;
        if active + adding > MAX_ACTIVE + freeing {
            return Err(Error::conflict(format!(
                "{} holds {active} active log entries, the most a room keeps: close, supersede or summarize some first",
                room.name
            )));
        }
        Ok(())
    }

    // The server notes a change of lead in the room's log, for the next
    // lead to read. It is never refused, not even in a full log, since a
    // new lead needs it most; an archived room changes no lead.
    pub(super) fn log_handover(&self, by: &Actor, room: &Room, text: &str) -> Result<()> {
        if room.state == RoomState::Archived || room.state == RoomState::Deleted {
            return Ok(());
        }
        let id = self.insert_entry(by, room, LogKind::Handover, text, &[], &[], true)?;
        self.record(
            by,
            "log.handover",
            &format!("{}/{}:L{id}", room.project, room.name),
            None,
        )?;
        Ok(())
    }

    // A person's answers to a message's questions become their decision in
    // the room's log, citing the reply that holds them and the message that
    // asked. A newer answer to the same message replaces the entry the
    // older one wrote. It never fails the answer: a log the person cannot
    // write in, a full one, or answers the log refuses (too long, or shaped
    // like a credential) write no entry, and the reply still stands.
    pub(super) fn log_answers(
        &self,
        by: &Actor,
        room_id: i64,
        asked: i64,
        reply: i64,
        earlier: Option<i64>,
        answers: &[crate::docs::MailAnswer],
    ) -> Result<Option<i64>> {
        if by.agent.is_some() {
            return Ok(None);
        }
        let room = self.room_by_id(room_id)?;
        if !matches!(room.state, RoomState::Open | RoomState::Closing)
            || self.standing(by, &room)? != Standing::Person
        {
            return Ok(None);
        }
        let text = answers_text(answers);
        if text.is_empty() || check_entry_text(&text, "log entry").is_err() {
            return Ok(None);
        }
        let old = match earlier {
            Some(earlier) => self.answer_entry(&room, &by.person, earlier)?,
            None => None,
        };
        if self
            .room_full(&room, 1, usize::from(old.is_some()))
            .is_err()
        {
            return Ok(None);
        }
        let replaces: Vec<i64> = old.iter().map(|e| e.id).collect();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        let id = self.insert_entry(
            by,
            &room,
            LogKind::Decision,
            &text,
            &[reply, asked],
            &replaces,
            false,
        )?;
        if let Some(old) = &old {
            self.set_entry_state(
                by,
                old,
                LogState::Superseded,
                Some("answered again"),
                Some(id),
            )?;
        }
        tx.commit().map_err(sql)?;
        self.record(
            by,
            "log.answer",
            &format!("{}/{}:L{id}", room.project, room.name),
            None,
        )?;
        Ok(Some(id))
    }

    // The active decision an earlier answer wrote: the person's, citing
    // that answer first.
    fn answer_entry(&self, room: &Room, person: &str, answer: i64) -> Result<Option<LogEntry>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{LOG_SELECT} WHERE l.room_id = ?1 AND l.state = 'active' AND l.kind = 'decision'
                 AND l.author_kind = 'person' AND l.author = ?2 ORDER BY l.id DESC"
            ))
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![room.id, person], entry_row)
            .map_err(sql)?;
        for entry in rows {
            let entry = entry.map_err(sql)?;
            if entry.cites.first() == Some(&answer) {
                return Ok(Some(entry));
            }
        }
        Ok(None)
    }

    // The lead or a person adds an entry: a decision, a rule, an open item
    // or a summary. Only the server writes a handover.
    pub fn add_log_entry(
        &self,
        by: &Actor,
        project: &str,
        room: &str,
        new: &NewLogEntry,
    ) -> Result<LogEntry> {
        let kind = LogKind::parse(&new.kind)?;
        if kind == LogKind::Handover {
            return Err(Error::invalid(
                "the server writes handover entries itself, when the lead changes",
            ));
        }
        let text = new.text.trim();
        check_entry_text(text, "log entry")?;
        let (room, _) = self.writable_log(by, project, room)?;
        let cites = self.check_log_cites(by, project, &new.cites)?;
        self.room_full(&room, 1, 0)?;
        let id = self.insert_entry(by, &room, kind, text, &cites, &[], false)?;
        self.record(
            by,
            "log.add",
            &format!("{project}/{}:L{id}", room.name),
            None,
        )?;
        Ok(self.log_entry(id)?.expect("just written").0)
    }

    // An entry of the room, checked against what the actor may change: a
    // person changes any entry; a lead only the agents' and the server's.
    fn entry_to_change(
        &self,
        by: &Actor,
        project: &str,
        id: i64,
        what: &str,
    ) -> Result<(LogEntry, Room, Standing)> {
        let missing =
            || Error::not_found(format!("no log entry {} in {project}", entry_number(id)));
        let (entry, room_id) = self.log_entry(id)?.ok_or_else(missing)?;
        if entry.project != project {
            return Err(missing());
        }
        let room = self.room_by_id(room_id)?;
        if room.state == RoomState::Deleted {
            return Err(missing());
        }
        let (room, standing) = self.writable_log(by, project, &room.name)?;
        if standing == Standing::Lead && entry.by_person() {
            return Err(Error::permission(format!(
                "{} was written by {}, and only a person may {what} it",
                entry_number(id),
                entry.author
            )));
        }
        Ok((entry, room, standing))
    }

    fn set_entry_state(
        &self,
        by: &Actor,
        entry: &LogEntry,
        state: LogState,
        note: Option<&str>,
        superseded_by: Option<i64>,
    ) -> Result<()> {
        let me = self.mail_self(by, &entry.project)?;
        self.conn
            .execute(
                "UPDATE room_log SET state = ?2, state_by = ?3, state_note = ?4, state_at = ?5,
                 superseded_by = COALESCE(?6, superseded_by) WHERE id = ?1",
                params![entry.id, state.as_str(), me, note, now(), superseded_by],
            )
            .map_err(sql)?;
        Ok(())
    }

    fn must_be_active(entry: &LogEntry) -> Result<()> {
        if entry.active() {
            Ok(())
        } else {
            Err(Error::conflict(format!(
                "{} is {} already",
                entry_number(entry.id),
                entry.state.as_str()
            )))
        }
    }

    // An open item ends, with a note on how.
    pub fn close_log_entry(
        &self,
        by: &Actor,
        project: &str,
        id: i64,
        note: &str,
    ) -> Result<LogEntry> {
        let (entry, room, _) = self.entry_to_change(by, project, id, "close")?;
        if entry.kind != LogKind::Open {
            return Err(Error::invalid(format!(
                "only open items close: {} is a {}; supersede it instead",
                entry_number(id),
                entry.kind.as_str()
            )));
        }
        Self::must_be_active(&entry)?;
        let note = note.trim();
        if !note.is_empty() {
            check_entry_text(note, "closing note")?;
        }
        self.set_entry_state(
            by,
            &entry,
            LogState::Closed,
            Some(note).filter(|n| !n.is_empty()),
            None,
        )?;
        self.record(
            by,
            "log.close",
            &format!("{project}/{}:L{id}", room.name),
            None,
        )?;
        Ok(self.log_entry(id)?.expect("still there").0)
    }

    // A new entry replaces an old one, of the same kind unless one is
    // named. The old one stays, marked as superseded.
    pub fn supersede_log_entry(
        &self,
        by: &Actor,
        project: &str,
        id: i64,
        new: &NewLogEntry,
    ) -> Result<LogEntry> {
        let (old, room, _) = self.entry_to_change(by, project, id, "supersede")?;
        Self::must_be_active(&old)?;
        let kind = if new.kind.trim().is_empty() {
            old.kind
        } else {
            LogKind::parse(&new.kind)?
        };
        if kind == LogKind::Handover {
            return Err(Error::invalid("a handover entry is the server's own"));
        }
        let text = new.text.trim();
        check_entry_text(text, "log entry")?;
        let cites = self.check_log_cites(by, project, &new.cites)?;
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        let fresh = self.insert_entry(by, &room, kind, text, &cites, &[id], false)?;
        self.set_entry_state(by, &old, LogState::Superseded, None, Some(fresh))?;
        tx.commit().map_err(sql)?;
        self.record(
            by,
            "log.supersede",
            &format!("{project}/{}:L{id}>L{fresh}", room.name),
            None,
        )?;
        Ok(self.log_entry(fresh)?.expect("just written").0)
    }

    // One summary folds many entries of the room: they stop loading and
    // move to the history, and the summary names them. A person's entry
    // is folded only by a person.
    pub fn summarize_log(
        &self,
        by: &Actor,
        project: &str,
        room: &str,
        replaces: &[i64],
        text: &str,
    ) -> Result<LogEntry> {
        let text = text.trim();
        check_entry_text(text, "summary")?;
        let (room, standing) = self.writable_log(by, project, room)?;
        let mut folded = Vec::new();
        for id in replaces {
            let Some((entry, room_id)) = self.log_entry(*id)? else {
                continue;
            };
            // A range may span other rooms' entries; those stay.
            if room_id != room.id
                || !entry.active()
                || folded.iter().any(|e: &LogEntry| e.id == *id)
            {
                continue;
            }
            if matches!(
                entry.kind,
                LogKind::Rule | LogKind::Open | LogKind::Handover
            ) {
                continue;
            }
            if standing == Standing::Lead && entry.by_person() {
                return Err(Error::permission(format!(
                    "{} was written by {}, and only a person may fold it into a summary",
                    entry_number(entry.id),
                    entry.author
                )));
            }
            folded.push(entry);
        }
        if folded.is_empty() {
            return Err(Error::invalid(format!(
                "none of those entries is an active decision or summary of {}: a summary folds decisions",
                room.name
            )));
        }
        let ids: Vec<i64> = folded.iter().map(|e| e.id).collect();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        let fresh = self.insert_entry(by, &room, LogKind::Summary, text, &[], &ids, false)?;
        for entry in &folded {
            self.set_entry_state(by, entry, LogState::Superseded, None, Some(fresh))?;
        }
        tx.commit().map_err(sql)?;
        self.record(
            by,
            "log.summarize",
            &format!("{project}/{}:L{fresh}({})", room.name, folded.len()),
            None,
        )?;
        Ok(self.log_entry(fresh)?.expect("just written").0)
    }

    // A person's own acts on an entry: strike it as wrong, pin or unpin
    // it, confirm an agent's rule.
    fn judged_entry(
        &self,
        by: &Actor,
        project: &str,
        id: i64,
        what: &str,
    ) -> Result<(LogEntry, Room)> {
        let (entry, room, standing) = self.entry_to_change(by, project, id, what)?;
        if standing != Standing::Person {
            return Err(Error::permission(format!(
                "only a person may {what} a log entry, on the web or with `ag mail log {what}`"
            )));
        }
        Ok((entry, room))
    }

    pub fn strike_log_entry(
        &self,
        by: &Actor,
        project: &str,
        id: i64,
        reason: &str,
    ) -> Result<LogEntry> {
        let (entry, room) = self.judged_entry(by, project, id, "strike")?;
        Self::must_be_active(&entry)?;
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(Error::invalid("say why the entry is struck"));
        }
        check_entry_text(reason, "reason")?;
        self.set_entry_state(by, &entry, LogState::Struck, Some(reason), None)?;
        self.conn
            .execute("UPDATE room_log SET pinned = 0 WHERE id = ?1", [id])
            .map_err(sql)?;
        self.record(
            by,
            "log.strike",
            &format!("{project}/{}:L{id}", room.name),
            None,
        )?;
        Ok(self.log_entry(id)?.expect("still there").0)
    }

    pub fn pin_log_entry(&self, by: &Actor, project: &str, id: i64, pin: bool) -> Result<LogEntry> {
        let what = if pin { "pin" } else { "unpin" };
        let (entry, room) = self.judged_entry(by, project, id, what)?;
        if pin {
            Self::must_be_active(&entry)?;
        }
        self.conn
            .execute(
                "UPDATE room_log SET pinned = ?2 WHERE id = ?1",
                params![id, pin as i64],
            )
            .map_err(sql)?;
        self.record(
            by,
            &format!("log.{what}"),
            &format!("{project}/{}:L{id}", room.name),
            None,
        )?;
        Ok(self.log_entry(id)?.expect("still there").0)
    }

    pub fn confirm_log_entry(&self, by: &Actor, project: &str, id: i64) -> Result<LogEntry> {
        let (entry, room) = self.judged_entry(by, project, id, "confirm")?;
        if entry.kind != LogKind::Rule {
            return Err(Error::invalid(format!(
                "only a rule needs a person's Confirm: {} is a {}",
                entry_number(id),
                entry.kind.as_str()
            )));
        }
        Self::must_be_active(&entry)?;
        if entry.confirmed_by.is_some() {
            return Ok(entry);
        }
        self.conn
            .execute(
                "UPDATE room_log SET confirmed_by = ?2, confirmed_at = ?3 WHERE id = ?1",
                params![id, by.person, now()],
            )
            .map_err(sql)?;
        self.record(
            by,
            "log.confirm",
            &format!("{project}/{}:L{id}", room.name),
            None,
        )?;
        Ok(self.log_entry(id)?.expect("still there").0)
    }
}

// How much of a log loads into a lead when its session starts or compacts:
// pinned entries and the rules that bind always load, then open items,
// then the newest decisions until about this many bytes.
pub const LOAD_BUDGET: usize = 6_000;

impl Db {
    // The logs of the open and closing rooms this agent leads, for its
    // session start. A person, or an agent that leads nothing, gets none.
    pub fn led_room_logs(&self, by: &Actor, project: &str) -> Result<Vec<RoomLog>> {
        if by.agent.is_none() {
            return Ok(Vec::new());
        }
        let mut logs = Vec::new();
        for room in self.rooms(by, project, false)? {
            if !matches!(room.state, RoomState::Open | RoomState::Closing) {
                continue;
            }
            if self.steers(by, &room)? {
                logs.push(self.room_log(by, project, &room.name, false)?);
            }
        }
        Ok(logs)
    }
}

// Who wrote an entry, as the lead reads it: a person, an agent and the
// person who started it, or the server.
fn author_line(entry: &LogEntry) -> String {
    match (entry.author_kind.as_str(), &entry.person) {
        ("person", _) => format!("{} (person)", entry.author),
        ("agent", Some(person)) => format!("{} (agent, started by {person})", entry.author),
        ("agent", None) => format!("{} (agent)", entry.author),
        _ => format!("{} (server)", entry.author),
    }
}

fn entry_text(entry: &LogEntry) -> String {
    let mut line = format!(
        "{} {}{} by {} at {}: {}",
        entry_number(entry.id),
        entry.kind.as_str(),
        if entry.pinned { ", pinned" } else { "" },
        author_line(entry),
        crate::server::utc(entry.created_at),
        super::body_text(entry.text.trim()).replace('\n', "\n  ")
    );
    if !entry.cites.is_empty() {
        let cites: Vec<String> = entry.cites.iter().map(|n| format!("#{n}")).collect();
        line.push_str(&format!(" (cites {})", cites.join(" ")));
    }
    if !entry.supersedes.is_empty() {
        let old: Vec<String> = entry.supersedes.iter().map(|n| entry_number(*n)).collect();
        line.push_str(&format!(" (replaces {})", old.join(" ")));
    }
    line.push('\n');
    line
}

// The log as an agent reads it, in an <ag-log> envelope the server wrote.
// Pinned entries and the rules that bind always load; then open items;
// then the newest decisions, summaries and handovers while they fit in
// `budget` bytes; a line names what did not fit. A rule an agent wrote
// that no person confirmed is named, not loaded as a rule.
pub fn log_envelope(log: &RoomLog, budget: usize) -> String {
    let mut entries: Vec<&LogEntry> = log.entries.iter().filter(|e| e.active()).collect();
    entries.sort_by_key(|e| (e.rank(), std::cmp::Reverse(e.id)));
    let mut fixed = String::new();
    let mut waiting = Vec::new();
    let mut rest = Vec::new();
    for entry in entries {
        if entry.kind == LogKind::Rule && !entry.binds() {
            waiting.push(entry_number(entry.id));
        } else if entry.pinned || entry.kind == LogKind::Rule {
            fixed.push_str(&entry_text(entry));
        } else {
            rest.push(entry);
        }
    }
    let mut out = format!(
        "<ag-log project=\"{}\" room=\"{}\" active=\"{}\"{}>\n",
        super::attr(&log.project),
        super::attr(&log.room),
        log.active,
        if log.partial { " view=\"crew\"" } else { "" }
    );
    if !fixed.is_empty() {
        out.push_str("Pinned entries and rules that bind the room:\n");
        out.push_str(&fixed);
    }
    let mut used = out.len();
    let mut left: Vec<String> = Vec::new();
    let mut heading = None;
    for entry in rest {
        let title = if entry.kind == LogKind::Open {
            "Open items:\n"
        } else {
            "Decisions, summaries and handovers, newest first:\n"
        };
        let text = entry_text(entry);
        let extra = if heading != Some(title) {
            title.len()
        } else {
            0
        };
        if used + extra + text.len() > budget && entry.kind != LogKind::Open {
            left.push(entry_number(entry.id));
            continue;
        }
        if heading != Some(title) {
            out.push_str(title);
            heading = Some(title);
        }
        used += extra + text.len();
        out.push_str(&text);
    }
    if log.entries.iter().all(|e| !e.active()) {
        out.push_str("No entries yet.\n");
    }
    if !waiting.is_empty() {
        out.push_str(&format!(
            "{} {} a lead proposed as rules; they wait for a person's Confirm and do not bind yet.\n",
            waiting.join(", "),
            if waiting.len() == 1 { "is a rule" } else { "are rules" }
        ));
    }
    if !left.is_empty() {
        out.push_str(&format!(
            "{} older entries did not fit ({}): read them with `ag mail log {}` or read_room_log.\n",
            left.len(),
            left.join(", "),
            log.room
        ));
    }
    if log.may_write && log.active >= SUMMARIZE_AT {
        out.push_str(&format!(
            "The room holds {} active entries, and takes at most {MAX_ACTIVE}: fold old decisions into a summary with `ag mail log summarize {} --replaces <from>-<to> <summary>`.\n",
            log.active, log.room
        ));
    }
    out.push_str("</ag-log>\n");
    out
}
