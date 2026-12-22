// Messages: sending one in a channel or a direct thread, the receipts that
// say whom it reached, the inbox each member reads, and the tasks a message
// hands out and finishes.

use super::{
    ChannelKind, Envelope, GENERAL, InboxItem, MAX_BODY, MailFilter, Message, MessageKind,
    NewMessage, Receipt, Room, RoomState, check_mail_tag, check_text,
};
use crate::notes::refs::NoteCopy;
use crate::server::Actor;
use crate::server::db::{Db, Level, TaskState, now, sql};
use crate::{Error, Result};
use rusqlite::{OptionalExtension, Row, params};

// Agent replies in a row with no person among them, before ag stops the
// chain and asks for a person, in a room where no person set another
// number. A person sets a room's own between 1 and MAX_HOPS.
pub const DEFAULT_HOPS: i64 = 30;
pub const MAX_HOPS: i64 = 1_000;

// Messages one agent session may send in a minute.
const RATE: i64 = 30;

// How many messages a list returns when the filter names no limit.
const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 1_000;

const MESSAGE_COLS: &str = "m.id, r.project, r.name, c.name, c.kind, m.reply_to, m.author,
    m.author_kind, p.name, m.actor, m.kind, m.to_names, m.cites, m.task_id, m.body, m.hops,
    m.created_at, m.room_id, m.channel_id, m.questions";
const MESSAGE_FROM: &str = "messages m JOIN rooms r ON r.id = m.room_id
    JOIN channels c ON c.id = m.channel_id LEFT JOIN people p ON p.id = m.person_id";
// The columns after a message's own.
const AFTER_MESSAGE: usize = 20;

fn message_row(row: &Row) -> rusqlite::Result<Message> {
    let channel_kind: String = row.get(4)?;
    let kind: String = row.get(10)?;
    let to: String = row.get(11)?;
    let cites: String = row.get(12)?;
    Ok(Message {
        id: row.get(0)?,
        project: row.get(1)?,
        room: row.get(2)?,
        channel: row.get(3)?,
        channel_kind: ChannelKind::parse(&channel_kind),
        reply_to: row.get(5)?,
        author: row.get(6)?,
        author_kind: row.get(7)?,
        person: row.get(8)?,
        actor: row.get(9)?,
        kind: MessageKind::parse(&kind),
        to: to.split_whitespace().map(str::to_string).collect(),
        cites: cites
            .split_whitespace()
            .filter_map(|c| c.parse().ok())
            .collect(),
        task: row.get(13)?,
        body: row.get(14)?,
        hops: row.get(15)?,
        created_at: row.get(16)?,
        // -1 until `Db::fill_questions` counted a message from before the
        // count was kept.
        questions: row.get::<_, i64>(19)?.max(0),
    })
}

fn limit(filter: &MailFilter) -> i64 {
    filter.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as i64
}

// A task's title: the first line of the message, cut at 200 bytes.
fn task_title(body: &str) -> String {
    let line = body.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let mut title = line.trim().to_string();
    if title.len() > 200 {
        let mut cut = 197;
        while !title.is_char_boundary(cut) {
            cut -= 1;
        }
        title.truncate(cut);
        title.push_str("...");
    }
    title
}

impl Db {
    // A message with the ids of its room and channel.
    pub(super) fn message_by_id(&self, id: i64) -> Result<Option<(Message, i64, i64)>> {
        self.conn
            .query_row(
                &format!("SELECT {MESSAGE_COLS} FROM {MESSAGE_FROM} WHERE m.id = ?1"),
                [id],
                |row| Ok((message_row(row)?, row.get(17)?, row.get(18)?)),
            )
            .optional()
            .map_err(sql)
    }

    // Sends a message. Without a channel it goes direct to the one member
    // named, or to the room's general channel. A task message hands its one
    // addressee a task on the board.
    pub fn send_mail(&self, by: &Actor, project: &str, new: &NewMessage) -> Result<Message> {
        crate::docs::check_part(project)?;
        check_text(&new.body, "message", MAX_BODY, new.forward.is_some())?;
        self.check_access(by, project, Level::Write)?;
        let me = self.mail_self(by, project)?;
        if let Some(session) = by.session_id() {
            let sent: i64 = self
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM messages WHERE session_id = ?1 AND created_at > ?2",
                    params![session, now() - 60],
                    |row| row.get(0),
                )
                .map_err(sql)?;
            if sent >= RATE {
                return Err(Error::conflict(format!(
                    "{me} sent {sent} messages in the last minute: wait, or write less often"
                )));
            }
        }

        // The message it answers fixes the room, and the channel unless
        // another is named.
        let parent = match new.reply_to {
            Some(id) => Some(self.visible_message(by, project, id, &me)?),
            None => None,
        };
        let room = match (&parent, &new.room) {
            (Some((_, room_id, _)), _) => self.room_by_id(*room_id)?,
            (None, Some(name)) => self.room(by, project, name)?,
            (None, None) => self.only_room(by, project, &me)?,
        };
        if by.agent.is_some() && (!room.has(&me) || !self.seat(by, project)?.holds(room.id)) {
            return Err(Error::permission(format!(
                "{me} is not in the room {}",
                room.name
            )));
        }
        match room.state {
            RoomState::Open => {}
            RoomState::Closing if !new.task => {}
            RoomState::Closing => {
                return Err(Error::conflict(format!(
                    "{} is closing: it takes no new tasks",
                    room.name
                )));
            }
            state => {
                return Err(Error::conflict(format!(
                    "{} is {}: reopen it to write there",
                    room.name,
                    state.as_str()
                )));
            }
        }

        let mut to: Vec<String> = Vec::new();
        for text in &new.to {
            let member = self.who(project, text)?.member();
            if member == me {
                continue;
            }
            if member.starts_with('@') && !room.has(&member) {
                return Err(Error::invalid(format!(
                    "{member} is not in the room {}",
                    room.name
                )));
            }
            if !to.contains(&member) {
                to.push(member);
            }
        }

        // Questions go to the people and agents a message names, and each
        // has to parse, so the one who asked learns now what to fix.
        let (questions, errors) = crate::docs::mail_questions(&new.body);
        if !errors.is_empty() {
            return Err(Error::invalid(format!(
                "fix the questions: {}",
                errors.join("; ")
            )));
        }
        if !questions.is_empty() && to.is_empty() {
            return Err(Error::invalid(
                "name who answers the questions: a message with questions needs --to",
            ));
        }

        let channel = match (&new.channel, &parent) {
            (Some(name), _) => {
                let name = name.trim_start_matches('#');
                self.find_channel(room.id, name)?.ok_or_else(|| {
                    Error::not_found(format!("no channel #{name} in {}", room.name))
                })?
            }
            (None, Some((_, _, channel_id))) => self.channel_by_id(*channel_id)?,
            (None, None) if to.len() == 1 => self.direct_channel(by, &room, &me, &to[0])?,
            (None, None) => self.find_channel(room.id, GENERAL)?.ok_or_else(|| {
                Error::new(format!("the room {} has no general channel", room.name))
            })?,
        };
        if by.agent.is_some() {
            if !channel.members.contains(&me) {
                return Err(Error::permission(format!(
                    "{me} is not in #{} of {}",
                    channel.name, room.name
                )));
            }
            if channel.people_only {
                return Err(Error::permission(format!(
                    "#{} is for people to write in; agents read it",
                    channel.name
                )));
            }
        }
        for member in &to {
            if member.starts_with('@') && !channel.members.contains(member) {
                return Err(Error::invalid(format!(
                    "{member} is not in #{}: add it to the channel, or write to it directly",
                    channel.name
                )));
            }
        }

        // A chain of agents answering each other stops for a person.
        let hops = match (by.agent.is_some(), &parent) {
            (false, _) => 0,
            (true, Some((p, _, _))) => p.hops + 1,
            (true, None) => 1,
        };
        let limit = room.hop_limit();
        if hops > limit {
            return Err(Error::conflict(format!(
                "this would be agent reply {hops} in a row with no person, and room {} stops a chain at {limit}: ask a person to step in. A person's reply in this thread starts the count again, and a person can change the room's limit with `ag mail room hops {} <number>`",
                room.name, room.name
            )));
        }

        // A cite is a message of this room that the sender can read; a
        // forward, one the sender can read in any room of the project.
        let mut body = new.body.clone();
        let mut cites = new.cites.clone();
        if let Some(id) = new.forward {
            let (passed, _, _) = self.visible_message(by, project, id, &me)?;
            let line = format!(
                "Forwarded #{id} from {}, written {} in {} {}.",
                passed.author,
                crate::server::utc(passed.created_at),
                passed.room,
                super::channel_label(&passed)
            );
            body = if body.trim().is_empty() {
                line
            } else {
                format!("{}\n\n{line}", body.trim_end())
            };
            cites.retain(|c| *c != id);
            cites.insert(0, id);
        }
        for cite in &cites {
            if Some(*cite) == new.forward {
                continue;
            }
            let (_, cited_room, _) = self
                .visible_message(by, project, *cite, &me)
                .map_err(|_| Error::not_found(format!("no message {cite}")))?;
            if cited_room != room.id {
                return Err(Error::invalid(format!(
                    "message {cite} is in another room: cite messages of this room, or forward it"
                )));
            }
        }
        check_text(&body, "message", MAX_BODY, false)?;

        let task = if new.task {
            let [addressee] = to.as_slice() else {
                return Err(Error::invalid(
                    "a task goes to exactly one member: name them with --to",
                ));
            };
            let mut text = body.clone();
            if let Some(done_when) = &new.done_when {
                check_text(done_when, "done-when note", 2_000, false)?;
                text.push_str(&format!("\n\nDone when: {}", done_when.trim()));
            }
            let task = self.add_task(by, project, &task_title(&body), &text)?;
            let person = self.person_of(project, &self.who(project, addressee)?)?;
            self.hand_off_task(
                by,
                task.id,
                Some(&person.person),
                Some(&format!("for {addressee}")),
            )?;
            Some(task.id)
        } else {
            None
        };

        let author_kind = if by.agent.is_some() {
            "agent"
        } else {
            "person"
        };
        let kind = if task.is_some() {
            MessageKind::Task
        } else {
            MessageKind::Note
        };
        let cites: Vec<String> = cites.iter().map(|c| c.to_string()).collect();
        let at = now();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        let id = super::next_number(&tx)?;
        tx.execute(
            "INSERT INTO messages (room_id, channel_id, reply_to, author, author_kind, person_id,
             session_id, actor, kind, to_names, cites, task_id, body, hops, created_at, id,
             questions)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                room.id,
                channel.id,
                new.reply_to,
                me,
                author_kind,
                by.person_id,
                by.session_id(),
                by.to_string(),
                kind.as_str(),
                to.join(" "),
                cites.join(" "),
                task,
                body,
                hops,
                at,
                id,
                questions.len() as i64
            ],
        )
        .map_err(sql)?;
        // Only a person's own message carries copies of their notes.
        if by.agent.is_none() {
            for (position, note) in new.notes.iter().enumerate() {
                tx.execute(
                    "INSERT INTO message_notes (message_id, position, name, referenced,
                     revision, owner, title, source, source_author, body)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        id,
                        position as i64,
                        note.name,
                        note.referenced,
                        note.revision,
                        note.owner,
                        note.title,
                        note.source,
                        note.source_author,
                        note.text
                    ],
                )
                .map_err(sql)?;
            }
        }
        let direct = channel.kind == ChannelKind::Direct;
        let listening: Vec<String> = {
            let mut stmt = tx
                .prepare("SELECT member FROM channel_members WHERE channel_id = ?1 AND listen = 1")
                .map_err(sql)?;
            let rows = stmt
                .query_map([channel.id], |row| row.get(0))
                .map_err(sql)?;
            rows.collect::<std::result::Result<_, _>>().map_err(sql)?
        };
        let mut reach: Vec<&String> = listening.iter().collect();
        for member in &to {
            if !reach.contains(&member) {
                reach.push(member);
            }
        }
        for member in reach {
            if *member == me {
                continue;
            }
            // A person's post instructs only the agents it names; the
            // rest of the channel take it as context.
            let addressed = direct
                || to.contains(member)
                || (to.is_empty() && (by.agent.is_some() || !member.starts_with('@')));
            tx.execute(
                "INSERT OR IGNORE INTO receipts (message_id, member, project, addressed)
                 VALUES (?1, ?2, ?3, ?4)",
                params![id, member, project, addressed as i64],
            )
            .map_err(sql)?;
        }
        tx.execute(
            "UPDATE rooms SET updated_at = ?2 WHERE id = ?1",
            params![room.id, at],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        self.record(
            by,
            "mail.send",
            &format!("{project}/{}#m{id}", room.name),
            None,
        )?;
        self.wake_for(by, project, id)?;
        Ok(self.message_by_id(id)?.expect("just written").0)
    }

    // The room a sender means when they name none: the only open room
    // they are in.
    fn only_room(&self, by: &Actor, project: &str, me: &str) -> Result<Room> {
        let seat = self.seat(by, project)?;
        let mut rooms = self.rooms_of(project, me)?;
        rooms.retain(|room| seat.holds(room.id));
        match rooms.as_slice() {
            [room] => Ok(room.clone()),
            [] => Err(Error::invalid(format!(
                "{me} is in no open room of {project}: name one with --room"
            ))),
            _ => {
                let names: Vec<&str> = rooms.iter().map(|r| r.name.as_str()).collect();
                Err(Error::invalid(format!(
                    "{me} is in more than one room ({}): name one with --room",
                    names.join(", ")
                )))
            }
        }
    }

    // A message the actor may read, with its room and channel ids. People
    // read every message of a project they read; an agent reads the
    // messages that reached it and those of its channels.
    pub(super) fn visible_message(
        &self,
        by: &Actor,
        project: &str,
        id: i64,
        me: &str,
    ) -> Result<(Message, i64, i64)> {
        let missing = || Error::not_found(format!("no message {id} in {project}"));
        let (message, room_id, channel_id) = self.message_by_id(id)?.ok_or_else(missing)?;
        if message.project != project {
            return Err(missing());
        }
        let room = self.room_by_id(room_id)?;
        if room.state == RoomState::Deleted {
            return Err(missing());
        }
        if by.agent.is_some() {
            // Another room's @name is another session.
            if !self.seat(by, project)?.holds(room_id) {
                return Err(missing());
            }
            let reached: bool = self
                .conn
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM receipts WHERE message_id = ?1 AND member = ?2)
                     OR EXISTS (SELECT 1 FROM channel_members WHERE channel_id = ?3 AND member = ?2)
                     OR ?4 = ?2",
                    params![id, me, channel_id, message.author],
                    |row| row.get(0),
                )
                .map_err(sql)?;
            if !reached {
                return Err(missing());
            }
        }
        Ok((message, room_id, channel_id))
    }

    // Opens a message: marks it read for the reader and, when it hands
    // them a task that is still open, claims the task for them.
    pub fn read_mail(&self, by: &Actor, project: &str, id: i64) -> Result<Envelope> {
        crate::docs::check_part(project)?;
        self.check_access(by, project, Level::Read)?;
        let me = self.mail_self(by, project)?;
        let (message, _, _) = self.visible_message(by, project, id, &me)?;
        let at = now();
        self.conn
            .execute(
                "UPDATE receipts SET read_at = COALESCE(read_at, ?3),
                 delivered_at = COALESCE(delivered_at, ?3), via = COALESCE(via, 'read')
                 WHERE message_id = ?1 AND member = ?2",
                params![id, me, at],
            )
            .map_err(sql)?;
        if let Some(task) = message.task
            && message.to.contains(&me)
            && self.task(task)?.state == TaskState::Open
        {
            // Someone may have claimed it already; the message still reads.
            let _ = self.claim_task(by, task);
        }
        self.envelope(message, &me)
    }

    // The messages that one message quotes or forwards, for a reader who
    // can see that message: its copies are theirs to read, even where the
    // thread they come from is not.
    pub fn cited_mail(&self, by: &Actor, project: &str, id: i64) -> Result<Vec<Message>> {
        crate::docs::check_part(project)?;
        self.check_access(by, project, Level::Read)?;
        let me = self.mail_self(by, project)?;
        let (message, _, _) = self.visible_message(by, project, id, &me)?;
        let mut cited = Vec::new();
        for cite in &message.cites {
            if let Some((m, _, _)) = self.message_by_id(*cite)? {
                cited.push(m);
            }
        }
        Ok(cited)
    }

    fn envelope(&self, message: Message, me: &str) -> Result<Envelope> {
        let addressed: Option<bool> = self
            .conn
            .query_row(
                "SELECT addressed FROM receipts WHERE message_id = ?1 AND member = ?2",
                params![message.id, me],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?;
        let mut cited = Vec::new();
        for cite in &message.cites {
            if let Some((m, _, _)) = self.message_by_id(*cite)? {
                cited.push(m);
            }
        }
        let receipts = self.receipts(message.id)?;
        let notes = self.message_notes(message.id)?;
        Ok(Envelope {
            addressed: addressed.unwrap_or(false),
            message,
            cited,
            notes,
            receipts,
        })
    }

    // The copies of its sender's notes that a message the actor can read
    // carries, in the order the message references them.
    pub fn mail_notes(&self, by: &Actor, project: &str, id: i64) -> Result<Vec<NoteCopy>> {
        crate::docs::check_part(project)?;
        self.check_access(by, project, Level::Read)?;
        let me = self.mail_self(by, project)?;
        self.visible_message(by, project, id, &me)?;
        self.message_notes(id)
    }

    fn message_notes(&self, message: i64) -> Result<Vec<NoteCopy>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT name, referenced, revision, owner, title, source, source_author, body
                 FROM message_notes WHERE message_id = ?1 ORDER BY position",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([message], |row| {
                Ok(NoteCopy {
                    name: row.get(0)?,
                    referenced: row.get(1)?,
                    revision: row.get(2)?,
                    owner: row.get(3)?,
                    title: row.get(4)?,
                    source: row.get(5)?,
                    source_author: row.get(6)?,
                    text: row.get(7)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    pub fn receipts(&self, message: i64) -> Result<Vec<Receipt>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT member, addressed, delivered_at, via, read_at, answered_at, answer_id
                 FROM receipts WHERE message_id = ?1 ORDER BY member",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([message], |row| {
                Ok(Receipt {
                    member: row.get(0)?,
                    addressed: row.get::<_, i64>(1)? != 0,
                    delivered_at: row.get(2)?,
                    via: row.get(3)?,
                    read_at: row.get(4)?,
                    answered_at: row.get(5)?,
                    answer: row.get(6)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    // The messages that reached the actor in a project, oldest first. An
    // archived room still shows its last notes from the server; a deleted
    // room shows nothing.
    pub fn inbox(&self, by: &Actor, project: &str, filter: &MailFilter) -> Result<Vec<InboxItem>> {
        crate::docs::check_part(project)?;
        self.check_access(by, project, Level::Read)?;
        let tag = filter.tag.as_deref().map(check_mail_tag).transpose()?;
        let me = self.mail_self(by, project)?;
        let seat = self.seat(by, project)?.sql("m.room_id");
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT {MESSAGE_COLS}, rc.addressed, rc.delivered_at, rc.read_at, rc.answered_at
                 FROM {MESSAGE_FROM}
                 JOIN receipts rc ON rc.message_id = m.id
                 WHERE rc.member = ?1 AND rc.project = ?2 AND r.state != 'deleted' AND {seat}
                 AND (r.state != 'archived' OR m.kind = 'system')
                 AND (?3 = 0 OR rc.read_at IS NULL) AND m.id > ?4
                 AND (?5 IS NULL OR r.name = ?5) AND (?6 IS NULL OR c.name = ?6)
                 AND (?8 IS NULL
                   OR (?8 = 'questions' AND rc.addressed = 1 AND m.questions > 0
                       AND rc.answered_at IS NULL)
                   OR (?8 = 'answered' AND rc.addressed = 1 AND m.questions > 0
                       AND rc.answered_at IS NOT NULL)
                   OR (?8 = 'task' AND m.task_id IS NOT NULL)
                   OR (?8 = 'for-you' AND rc.addressed = 1))
                 ORDER BY m.id {order} LIMIT ?7",
                order = if filter.newest { "DESC" } else { "ASC" }
            ))
            .map_err(sql)?;
        let rows = stmt
            .query_map(
                params![
                    me,
                    project,
                    filter.unread as i64,
                    filter.after.unwrap_or(0),
                    filter.room,
                    filter.channel.as_deref().map(|c| c.trim_start_matches('#')),
                    limit(filter),
                    tag
                ],
                |row| {
                    Ok(InboxItem {
                        message: message_row(row)?,
                        addressed: row.get::<_, i64>(AFTER_MESSAGE)? != 0,
                        delivered_at: row.get(AFTER_MESSAGE + 1)?,
                        read_at: row.get(AFTER_MESSAGE + 2)?,
                        answered_at: row.get(AFTER_MESSAGE + 3)?,
                    })
                },
            )
            .map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    // How many messages wait unread for the actor in a project.
    pub fn unread_mail(&self, by: &Actor, project: &str) -> Result<i64> {
        crate::docs::check_part(project)?;
        self.check_access(by, project, Level::Read)?;
        let me = self.mail_self(by, project)?;
        let seat = self.seat(by, project)?.sql("m.room_id");
        self.conn
            .query_row(
                &format!(
                    "SELECT COUNT(*) FROM receipts rc JOIN messages m ON m.id = rc.message_id
                     JOIN rooms r ON r.id = m.room_id
                     WHERE rc.member = ?1 AND rc.project = ?2 AND rc.read_at IS NULL AND {seat}
                     AND r.state != 'deleted' AND (r.state != 'archived' OR m.kind = 'system')"
                ),
                params![me, project],
                |row| row.get(0),
            )
            .map_err(sql)
    }

    // Says that messages reached the actor, and by which route: pull, hook,
    // channel, runner or rex.
    pub fn mark_delivered(&self, by: &Actor, project: &str, ids: &[i64], via: &str) -> Result<()> {
        let me = self.mail_self(by, project)?;
        let seat = self.seat(by, project)?.sql("room_id");
        let at = now();
        for id in ids {
            self.conn
                .execute(
                    &format!(
                        "UPDATE receipts SET delivered_at = ?3, via = ?4
                         WHERE message_id = ?1 AND member = ?2 AND delivered_at IS NULL
                         AND message_id IN (SELECT id FROM messages WHERE {seat})"
                    ),
                    params![id, me, at, via],
                )
                .map_err(sql)?;
        }
        Ok(())
    }

    // The messages of one channel, the newest `limit` of them, oldest
    // first. Agents read the channels they are in; people read them all.
    pub fn channel_mail(
        &self,
        by: &Actor,
        project: &str,
        room: &str,
        channel: &str,
        filter: &MailFilter,
    ) -> Result<Vec<Message>> {
        let room = self.room(by, project, room)?;
        let name = channel.trim_start_matches('#');
        let found = self
            .find_channel(room.id, name)?
            .ok_or_else(|| Error::not_found(format!("no channel #{name} in {}", room.name)))?;
        if by.agent.is_some() {
            let me = self.mail_self(by, project)?;
            if !found.members.contains(&me) {
                return Err(Error::not_found(format!(
                    "no channel #{name} in {}",
                    room.name
                )));
            }
        }
        let filter = MailFilter {
            room: None,
            channel: None,
            ..filter.clone()
        };
        self.messages_where("m.channel_id = ?1", found.id, &filter)
    }

    // Every message of a project, for people: they read the mail agents
    // send each other too. Deleted rooms are left out.
    pub fn all_mail(&self, by: &Actor, project: &str, filter: &MailFilter) -> Result<Vec<Message>> {
        if by.agent.is_some() {
            return Err(Error::permission(
                "only people read all the mail of a project; an agent reads its inbox",
            ));
        }
        crate::docs::check_part(project)?;
        self.check_access(by, project, Level::Read)?;
        self.messages_where("r.project = ?1 AND r.state != 'deleted'", project, filter)
    }

    // The mail that may wait on a person, in every project they read and over
    // all time, oldest first, each with the message that started its
    // conversation: mail for them that they have not read, questions to them
    // with no answer yet, and mail to them that links a doc of its project
    // when `asks` finds a question in what it links. A room that takes no
    // mail has none. Most old mail is here for a link alone, so `asks` drops
    // it before anything else is read for it.
    pub fn waiting_mail(
        &self,
        by: &Actor,
        mut asks: impl FnMut(&Message) -> bool,
    ) -> Result<Vec<(Message, Message)>> {
        if by.agent.is_some() {
            return Err(Error::permission(
                "mail waits on people here; an agent reads its inbox",
            ));
        }
        let reach = self.reach(by)?;
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT {MESSAGE_COLS}, (rc.addressed = 1 AND rc.read_at IS NULL)
                     OR (m.questions > 0 AND rc.answered_at IS NULL)
                 FROM {MESSAGE_FROM}
                 JOIN receipts rc ON rc.message_id = m.id
                 WHERE rc.project IN (SELECT project FROM rooms) AND rc.member = ?1
                 AND r.state NOT IN ('archived', 'deleted')
                 AND ((rc.addressed = 1 AND rc.read_at IS NULL)
                   OR (instr(' ' || m.to_names || ' ', ' ' || ?1 || ' ') > 0
                     AND ((m.questions > 0 AND rc.answered_at IS NULL)
                       OR instr(m.body, '/p/' || r.project || '/docs/') > 0)))
                 ORDER BY m.id"
            ))
            .map_err(sql)?;
        let rows = stmt
            .query_map([&by.person], |row| {
                Ok((message_row(row)?, row.get::<_, bool>(AFTER_MESSAGE)?))
            })
            .map_err(sql)?;
        let found: Vec<(Message, bool)> =
            rows.collect::<std::result::Result<_, _>>().map_err(sql)?;
        found
            .into_iter()
            .filter(|(message, waits)| reach.reads(&message.project) && (*waits || asks(message)))
            .map(|(message, _)| {
                if message.reply_to.is_none() {
                    return Ok((message.clone(), message));
                }
                let first = self.first_of_conversation(message.id)?;
                let first = self.message_by_id(first)?.map(|(first, _, _)| first);
                Ok((message.clone(), first.unwrap_or(message)))
            })
            .collect()
    }

    // The message that started the conversation of `id`.
    fn first_of_conversation(&self, id: i64) -> Result<i64> {
        self.conn
            .query_row(
                "WITH RECURSIVE up(id, reply_to) AS (
                     SELECT id, reply_to FROM messages WHERE id = ?1
                     UNION SELECT m.id, m.reply_to FROM messages m JOIN up ON m.id = up.reply_to
                 ) SELECT MIN(id) FROM up",
                [id],
                |row| row.get(0),
            )
            .map_err(sql)
    }

    // The whole conversation of one message, oldest first, for people. One
    // they may not read is missing, as one that does not exist.
    pub fn conversation(&self, by: &Actor, project: &str, id: i64) -> Result<Vec<Message>> {
        if by.agent.is_some() {
            return Err(Error::permission(
                "only people read a whole conversation; an agent reads its inbox",
            ));
        }
        crate::docs::check_part(project)?;
        if !self.reach(by)?.can(project, Level::Read) {
            return Err(Error::not_found(format!("no message {id} in {project}")));
        }
        let me = self.mail_self(by, project)?;
        self.visible_message(by, project, id, &me)?;
        let first = self.first_of_conversation(id)?;
        let mut stmt = self
            .conn
            .prepare(&format!(
                "WITH RECURSIVE down(id) AS (
                     SELECT ?1 UNION
                     SELECT n.id FROM messages n JOIN down ON n.reply_to = down.id
                 ) SELECT {MESSAGE_COLS} FROM {MESSAGE_FROM}
                 WHERE m.id IN (SELECT id FROM down) ORDER BY m.id"
            ))
            .map_err(sql)?;
        let rows = stmt.query_map([first], message_row).map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    // The newest messages, at most `limit`, whose text or author holds
    // every word of `text`, from the projects a person reads: the mail the
    // console's search finds. Like `all_mail`, it is for people and leaves
    // deleted rooms out.
    pub fn search_mail(&self, by: &Actor, text: &str, limit: usize) -> Result<Vec<Message>> {
        if by.agent.is_some() {
            return Err(Error::permission(
                "only people search all the mail; an agent reads its inbox",
            ));
        }
        let words = crate::server::db::like_words(text);
        if words.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let reach = self.reach(by)?;
        let matched = crate::server::db::like_clause(words.len(), &["m.body", "m.author"]);
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT {MESSAGE_COLS} FROM {MESSAGE_FROM}
                 WHERE r.state != 'deleted' AND {matched} ORDER BY m.id DESC"
            ))
            .map_err(sql)?;
        let mut rows = stmt
            .query(rusqlite::params_from_iter(words.iter()))
            .map_err(sql)?;
        let mut found = Vec::new();
        while let Some(row) = rows.next().map_err(sql)? {
            let message = message_row(row).map_err(sql)?;
            if reach.reads(&message.project) {
                found.push(message);
                if found.len() == limit {
                    break;
                }
            }
        }
        Ok(found)
    }

    fn messages_where(
        &self,
        clause: &str,
        key: impl rusqlite::ToSql,
        filter: &MailFilter,
    ) -> Result<Vec<Message>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT {MESSAGE_COLS} FROM {MESSAGE_FROM} WHERE {clause} AND m.id > ?2
                 AND (?3 IS NULL OR r.name = ?3) AND (?4 IS NULL OR c.name = ?4)
                 ORDER BY m.id DESC LIMIT ?5"
            ))
            .map_err(sql)?;
        let rows = stmt
            .query_map(
                params![
                    key,
                    filter.after.unwrap_or(0),
                    filter.room,
                    filter.channel.as_deref().map(|c| c.trim_start_matches('#')),
                    limit(filter)
                ],
                message_row,
            )
            .map_err(sql)?;
        let mut found: Vec<Message> = rows.collect::<std::result::Result<_, _>>().map_err(sql)?;
        if !filter.newest {
            found.reverse();
        }
        Ok(found)
    }

    // Answers a message in its thread.
    pub fn reply_mail(
        &self,
        by: &Actor,
        project: &str,
        id: i64,
        body: &str,
        to: &[String],
    ) -> Result<Message> {
        self.reply_mail_with(by, project, id, body, to, Vec::new())
    }

    // Answers a message in its thread, with copies of the person's notes
    // the reply references.
    pub fn reply_mail_with(
        &self,
        by: &Actor,
        project: &str,
        id: i64,
        body: &str,
        to: &[String],
        notes: Vec<NoteCopy>,
    ) -> Result<Message> {
        let me = self.mail_self(by, project)?;
        let (parent, _, _) = self.visible_message(by, project, id, &me)?;
        // Without names, a reply goes back to whoever wrote, unless that
        // was the server.
        let to = if to.is_empty() && parent.author_kind != "system" && parent.author != me {
            vec![parent.author.clone()]
        } else {
            to.to_vec()
        };
        self.send_mail(
            by,
            project,
            &NewMessage {
                to,
                body: body.to_string(),
                reply_to: Some(id),
                notes,
                ..NewMessage::default()
            },
        )
    }

    // A person the message names answers its questions, all at once. The
    // answers go back as a reply to whoever asked: a line of picks, then
    // the same answers as JSON in an `ag-answers` block.
    pub fn answer_mail(
        &self,
        by: &Actor,
        project: &str,
        id: i64,
        answers: &[crate::docs::MailAnswer],
    ) -> Result<Message> {
        let me = self.mail_self(by, project)?;
        let (parent, room_id, _) = self.visible_message(by, project, id, &me)?;
        if by.agent.is_some() {
            return Err(Error::permission(
                "a person answers questions in mail: reply with the picks instead",
            ));
        }
        let (questions, _) = crate::docs::mail_questions(&parent.body);
        if questions.is_empty() {
            return Err(Error::invalid(format!("#{id} asks no questions")));
        }
        if !parent.to.contains(&me) {
            return Err(Error::permission(format!(
                "the questions in #{id} are for {}",
                parent.to.join(", ")
            )));
        }
        let answers = crate::docs::check_answers(&questions, answers)?;
        let reply = self.reply_mail(
            by,
            project,
            id,
            &crate::docs::answer_body(id, &answers),
            &[],
        )?;
        let earlier = self.earlier_answer(id, &me)?;
        self.mark_answered(id, &me, reply.id, reply.created_at)?;
        self.log_answers(by, room_id, id, reply.id, earlier, &answers)?;
        Ok(reply)
    }

    // The reply that last answered a message's questions for one member.
    fn earlier_answer(&self, message: i64, member: &str) -> Result<Option<i64>> {
        self.conn
            .query_row(
                "SELECT answer_id FROM receipts WHERE message_id = ?1 AND member = ?2",
                params![message, member],
                |row| row.get::<_, Option<i64>>(0),
            )
            .optional()
            .map(Option::flatten)
            .map_err(sql)
    }

    // Marks a message's questions answered by one member, with the reply
    // that holds the answers. The newest answers count.
    pub(super) fn mark_answered(
        &self,
        message: i64,
        member: &str,
        answer: i64,
        at: i64,
    ) -> Result<()> {
        self.conn
            .execute(
                "UPDATE receipts SET answered_at = ?3, answer_id = ?4,
                 read_at = COALESCE(read_at, ?3)
                 WHERE message_id = ?1 AND member = ?2",
                params![message, member, at, answer],
            )
            .map_err(sql)?;
        Ok(())
    }

    // The addressee of a task message finishes the task, passed or
    // failed, and the answer goes back to whoever handed it out. A room
    // that is closing archives itself once its last task is done.
    pub fn finish_mail(
        &self,
        by: &Actor,
        project: &str,
        id: i64,
        passed: bool,
        note: &str,
    ) -> Result<Message> {
        let me = self.mail_self(by, project)?;
        let (message, room_id, _) = self.visible_message(by, project, id, &me)?;
        let Some(task) = message.task else {
            return Err(Error::invalid(format!(
                "message {id} hands out no task: reply to it instead"
            )));
        };
        // The one it went to finishes it, or a lead of the room for its
        // crew; `finish_task` checks the rest.
        let room = self.room_by_id(room_id)?;
        if !message.to.contains(&me) && !self.steers(by, &room)? {
            let leads: Vec<&str> = room.leads().collect();
            return Err(Error::permission(format!(
                "the task of message {id} is {}'s to finish, or a lead of {}'s ({})",
                message.to.join(", "),
                room.name,
                leads.join(", ")
            )));
        }
        let verdict = if passed { "PASS" } else { "FAIL" };
        let note = note.trim();
        let task_note = if note.is_empty() {
            verdict.to_string()
        } else {
            format!("{verdict}: {note}")
        };
        let (_, rooms) = self.finish_unsettled(by, task, Some(&task_note))?;
        // A lead that finishes for its crew says for whom.
        let done = if message.to.contains(&me) {
            "Done".to_string()
        } else {
            format!("Done for {}", message.to.join(", "))
        };
        let outcome = if passed { "passed" } else { "failed" };
        let body = if note.is_empty() {
            format!("{done}, {outcome}.")
        } else {
            format!("{done}, {outcome}: {note}")
        };
        // The room may be closing; a finish still answers there.
        let room = self.room_by_id(room_id)?;
        let reply = if room.state == RoomState::Closing || room.state == RoomState::Open {
            Some(self.reply_mail(by, project, id, &body, &[])?)
        } else {
            None
        };
        for other in rooms.iter().filter(|r| r.id != room_id) {
            self.settle_room(by, other.id)?;
        }
        self.settle_room(by, room_id)?;
        self.record(
            by,
            "mail.done",
            &format!("{project}/{}#m{id}", room.name),
            None,
        )?;
        match reply {
            Some(reply) => Ok(reply),
            None => Ok(message),
        }
    }

    // The newest message id on the server, for waiters to notice mail.
    pub fn latest_mail(&self) -> Result<i64> {
        self.conn
            .query_row("SELECT COALESCE(MAX(id), 0) FROM messages", [], |row| {
                row.get(0)
            })
            .map_err(sql)
    }
}
