// Agent names, rooms, their members and leads, their channels, and the
// lifecycle that takes a room from open to archived, and a deleted room to
// gone after 30 days.

use super::{
    AgentName, Channel, ChannelKind, GENERAL, MAX_PURPOSE, MessageKind, NewRoom, PURGE_AFTER, Role,
    Room, RoomMember, RoomState, Seat, Who, check_room_name, check_text,
};
use crate::server::Actor;
use crate::server::db::{
    Approval, ApprovalKind, ApprovalState, Db, Level, NewApproval, Task, TaskState, now, sql,
};
use crate::{Error, Result};
use rusqlite::{OptionalExtension, Row, params};

const AGENT_SELECT: &str = "SELECT a.project, a.name, p.name, a.session_id, s.ended_at,
    s.agent, s.machine, s.harness_session, a.wake, a.may_open_rooms, a.state, a.state_note,
    a.state_at, a.bound_at, a.folder, a.rex_block, a.room_id, rm.name
    FROM agent_names a JOIN people p ON p.id = a.person_id
    LEFT JOIN sessions s ON s.id = a.session_id
    LEFT JOIN rooms rm ON rm.id = a.room_id";

fn agent_row(row: &Row) -> rusqlite::Result<AgentName> {
    let session: Option<String> = row.get(3)?;
    let ended: Option<i64> = row.get(4)?;
    Ok(AgentName {
        project: row.get(0)?,
        name: row.get(1)?,
        person: row.get(2)?,
        live: session.is_some() && ended.is_none(),
        session,
        harness: row.get(5)?,
        machine: row.get(6)?,
        harness_session: row.get(7)?,
        wake: row.get(8)?,
        may_open_rooms: row.get::<_, i64>(9)? != 0,
        state: row.get(10)?,
        state_note: row.get(11)?,
        state_at: row.get(12)?,
        bound_at: row.get(13)?,
        folder: row.get(14)?,
        rex_block: row.get(15)?,
        room_id: row.get(16)?,
        room: row.get(17)?,
    })
}

const ROOM_SELECT: &str = "SELECT id, project, name, purpose, state, created_by, created_at,
    updated_at, closing_at, archived_at, deleted_at, deleted_by, max_hops FROM rooms";

fn room_row(row: &Row) -> rusqlite::Result<Room> {
    let state: String = row.get(4)?;
    let deleted_at: Option<i64> = row.get(10)?;
    Ok(Room {
        id: row.get(0)?,
        project: row.get(1)?,
        name: row.get(2)?,
        purpose: row.get(3)?,
        state: RoomState::parse(&state),
        created_by: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
        closing_at: row.get(8)?,
        archived_at: row.get(9)?,
        deleted_at,
        deleted_by: row.get(11)?,
        purge_at: deleted_at.map(|at| at + PURGE_AFTER),
        max_hops: row.get(12)?,
        members: Vec::new(),
        open_tasks: 0,
    })
}

const STATES: [&str; 4] = ["working", "idle", "blocked", "gone"];
const WAKES: [&str; 5] = ["pull", "hook", "channel", "runner", "rex"];

impl Db {
    // ---- agent names -------------------------------------------------

    // An agent session takes a name in a project, such as `opus`. The name
    // belongs to the person behind the session, and a later session of the
    // same person takes it over once the first has ended, with the mail
    // that waits for it. A session holds one name per project.
    pub fn name_agent(&self, by: &Actor, project: &str, name: &str) -> Result<AgentName> {
        self.name_agent_in(by, project, name, None)
    }

    // The same, for one room alone when a room is named: two crews of a
    // project can each have their own @codex, one in each room, while a
    // session that holds the name for the whole project keeps the rooms
    // where no one took it for that room alone. In one room, a name is
    // still held by one session at a time.
    pub fn name_agent_in(
        &self,
        by: &Actor,
        project: &str,
        name: &str,
        room: Option<&str>,
    ) -> Result<AgentName> {
        let Some(session) = by.session_id() else {
            return Err(Error::invalid(
                "only an agent session takes an agent name: a person writes as themselves",
            ));
        };
        crate::docs::check_part(project)?;
        crate::server::actor::check_agent_name(name)?;
        self.check_access(by, project, Level::Read)?;
        let room = match room {
            None => None,
            Some(room) => {
                check_room_name(room, "room")?;
                let found = self
                    .find_room(project, room)?
                    .ok_or_else(|| Error::not_found(format!("no room {room} in {project}")))?;
                if found.state == RoomState::Archived {
                    return Err(Error::conflict(format!(
                        "{room} is archived: a person reopens it first"
                    )));
                }
                Some(found)
            }
        };
        let room_id = room.as_ref().map_or(0, |r| r.id);
        // A name is one person's in a project, in every room of it.
        if let Some(theirs) = self
            .agent_rows(project, name)?
            .into_iter()
            .find(|a| a.person != by.person)
        {
            return Err(Error::conflict(format!(
                "@{name} is {}'s agent in {project}: pick another name",
                theirs.person
            )));
        }
        if let Some(held) = self.agent_name_in(project, room_id, name)?
            && held.live
            && held.session.as_deref() != Some(session)
            && !self.may_take_over(by, &held)?
        {
            let other = held.session.clone().unwrap_or_default();
            let seen = self.session_seen(&other)?;
            let holder = format!(
                "{other}: {} on {}, seen {seen}",
                held.harness.as_deref().unwrap_or("an agent"),
                held.machine.as_deref().unwrap_or("a machine"),
            );
            let end = format!(
                "If that is an earlier session of this agent that stopped without ending, as after a restart, its person ends it with `ag sessions end {other}` in their own terminal, or with End on the session's page under Work, Sessions of the web console, and then you take the name again"
            );
            return Err(Error::conflict(match &room {
                None => format!(
                    "@{name} is held by a session that still runs ({holder}). {end}. If you work in another room than that session, take the name in your room: `ag mail name {name} --room <room>`. Otherwise pick another name"
                ),
                Some(room) => format!(
                    "@{name} is held in room {} by a session that still runs ({holder}). {end}. Otherwise pick another name",
                    room.name
                ),
            }));
        }
        // What the session brings from the names it lets go of: its right
        // to open rooms, which its person gave the session, not the word.
        let allowed = self.may_open_rooms(project, session)?;
        let at = now();
        let actor = by.to_string();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        // And its seats in rooms: the new name sits wherever an old one of
        // this session sat, with the same role, so a session that opened a
        // room and then takes a name for that room alone still leads it.
        // With a room named, only in that room.
        let new_member = format!("@{name}");
        tx.execute(
            "INSERT INTO room_members (room_id, member, role, added_by, added_at)
             SELECT rm.room_id, ?4, rm.role, ?5, ?6 FROM room_members rm
             JOIN rooms r ON r.id = rm.room_id
             JOIN agent_names a ON rm.member = '@' || a.name
             WHERE r.project = ?1 AND r.state != 'deleted' AND (?3 = 0 OR r.id = ?3)
             AND a.project = ?1 AND a.session_id = ?2 AND a.name != ?7
             ON CONFLICT (room_id, member) DO UPDATE SET
             role = CASE WHEN excluded.role = 'lead' THEN 'lead' ELSE room_members.role END",
            params![project, session, room_id, new_member, actor, at, name],
        )
        .map_err(sql)?;
        tx.execute(
            "INSERT OR IGNORE INTO channel_members (channel_id, member, listen, joined_at)
             SELECT cm.channel_id, ?4, cm.listen, ?5 FROM channel_members cm
             JOIN channels c ON c.id = cm.channel_id
             JOIN rooms r ON r.id = c.room_id
             JOIN agent_names a ON cm.member = '@' || a.name
             WHERE r.project = ?1 AND r.state != 'deleted' AND (?3 = 0 OR r.id = ?3)
             AND a.project = ?1 AND a.session_id = ?2 AND a.name != ?6",
            params![project, session, room_id, new_member, at, name],
        )
        .map_err(sql)?;
        tx.execute(
            "UPDATE agent_names SET session_id = NULL WHERE project = ?1 AND session_id = ?2 AND name != ?3",
            params![project, session, name],
        )
        .map_err(sql)?;
        // A name taken in one more room may open rooms if its person let
        // the name do so anywhere, or let this session do so.
        tx.execute(
            "INSERT INTO agent_names (project, room_id, name, person_id, session_id, created_at,
             bound_at, state, state_at, may_open_rooms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, 'working', ?6,
             MAX(COALESCE((SELECT MAX(may_open_rooms) FROM agent_names WHERE project = ?1 AND name = ?3), 0), ?7))
             ON CONFLICT (project, room_id, name) DO UPDATE SET session_id = ?5, bound_at = ?6,
             state = 'working', state_at = ?6, state_note = NULL,
             may_open_rooms = MAX(agent_names.may_open_rooms, ?7)",
            params![project, room_id, name, by.person_id, session, at, allowed as i64],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        let target = match &room {
            None => format!("{project}@{name}"),
            Some(room) => format!("{project}/{}@{name}", room.name),
        };
        self.record(by, "agent.name", &target, None)?;
        self.agent_name_in(project, room_id, name)?
            .ok_or_else(|| Error::new("the agent name was not kept"))
    }

    // An agent name for the whole project.
    pub fn agent_name(&self, project: &str, name: &str) -> Result<Option<AgentName>> {
        self.agent_name_in(project, 0, name)
    }

    // An agent name taken for one room, or for the whole project with 0.
    pub fn agent_name_in(
        &self,
        project: &str,
        room_id: i64,
        name: &str,
    ) -> Result<Option<AgentName>> {
        self.conn
            .query_row(
                &format!("{AGENT_SELECT} WHERE a.project = ?1 AND a.room_id = ?2 AND a.name = ?3"),
                params![project, room_id, name],
                agent_row,
            )
            .optional()
            .map_err(sql)
    }

    // Every holding of a name in a project: for the whole project first,
    // then for single rooms.
    pub(super) fn agent_rows(&self, project: &str, name: &str) -> Result<Vec<AgentName>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{AGENT_SELECT} WHERE a.project = ?1 AND a.name = ?2 ORDER BY a.room_id"
            ))
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![project, name], agent_row)
            .map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    // Whether another session of the same person may take a name from the
    // session that holds it, though that session has not ended: the holder
    // can no longer act, as its tokens died; its own hook said it ended
    // (`gone`); or it is the same harness session on the same machine, as
    // after a resume or a renewed token. A holder that may still run stays
    // its own: only its person ends it.
    fn may_take_over(&self, by: &Actor, held: &AgentName) -> Result<bool> {
        let (Some(seat), Some(holder)) = (by.agent.as_ref(), held.session.as_deref()) else {
            return Ok(false);
        };
        if held.person != by.person {
            return Ok(false);
        }
        if held.state.as_deref() == Some("gone") {
            return Ok(true);
        }
        let same_harness = seat
            .harness_session
            .as_deref()
            .is_some_and(|h| !h.is_empty() && held.harness_session.as_deref() == Some(h))
            && held.machine.as_deref() == Some(seat.machine.as_str())
            && held.harness.as_deref() == Some(seat.name.as_str());
        if same_harness {
            return Ok(true);
        }
        let acts: bool = self
            .conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM tokens WHERE session_id = ?1 AND revoked_at IS NULL
                 AND (expires_at IS NULL OR expires_at > ?2))",
                params![holder, now()],
                |row| row.get(0),
            )
            .map_err(sql)?;
        Ok(!acts)
    }

    // When a session last reached the server, for an error that names it.
    fn session_seen(&self, session: &str) -> Result<String> {
        let seen: Option<i64> = self
            .conn
            .query_row(
                "SELECT last_seen_at FROM sessions WHERE id = ?1",
                [session],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?;
        Ok(seen.map_or_else(|| "never".to_string(), crate::server::utc))
    }

    // Which holding of a name answers in a room: the one taken for that
    // room alone, or else the one for the whole project. Gives the room
    // the holding was taken for, 0 for the whole project.
    pub(super) fn seat_room(&self, project: &str, name: &str, room_id: i64) -> Result<i64> {
        let own: bool = self
            .conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM agent_names WHERE project = ?1 AND name = ?2 AND room_id = ?3)",
                params![project, name, room_id],
                |row| row.get(0),
            )
            .map_err(sql)?;
        Ok(if own { room_id } else { 0 })
    }

    // The rooms the actor sits in. A person sits everywhere they read. An
    // agent session sits in the rooms it took its name for, or, with a
    // name for the whole project, in every room but those where the same
    // name was taken for that room alone by another session.
    pub(super) fn seat(&self, by: &Actor, project: &str) -> Result<Seat> {
        match by.session_id() {
            Some(session) => self.session_seat(project, session),
            None => Ok(Seat::Everywhere),
        }
    }

    // The rooms one agent session sits in, as `seat` works them out.
    fn session_seat(&self, project: &str, session: &str) -> Result<Seat> {
        let held: Vec<(i64, String)> = {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT room_id, name FROM agent_names WHERE project = ?1 AND session_id = ?2",
                )
                .map_err(sql)?;
            let rows = stmt
                .query_map(params![project, session], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .map_err(sql)?;
            rows.collect::<std::result::Result<_, _>>().map_err(sql)?
        };
        let Some((_, name)) = held.first() else {
            return Ok(Seat::Rooms(Vec::new()));
        };
        if held.iter().any(|(room, _)| *room == 0) {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT room_id FROM agent_names WHERE project = ?1 AND name = ?2 AND room_id != 0
                     AND (session_id IS NULL OR session_id != ?3)",
                )
                .map_err(sql)?;
            let rows = stmt
                .query_map(params![project, name, session], |row| row.get(0))
                .map_err(sql)?;
            let except = rows.collect::<std::result::Result<_, _>>().map_err(sql)?;
            return Ok(Seat::Project { except });
        }
        Ok(Seat::Rooms(
            held.into_iter().map(|(room, _)| room).collect(),
        ))
    }

    // The agent names of a project, the live ones first.
    pub fn agent_names(&self, by: &Actor, project: &str) -> Result<Vec<AgentName>> {
        crate::docs::check_part(project)?;
        self.check_access(by, project, Level::Read)?;
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{AGENT_SELECT} WHERE a.project = ?1 ORDER BY a.name, a.room_id"
            ))
            .map_err(sql)?;
        let rows = stmt.query_map([project], agent_row).map_err(sql)?;
        let mut found: Vec<AgentName> = rows.collect::<std::result::Result<_, _>>().map_err(sql)?;
        found.sort_by_key(|a| !a.live);
        Ok(found)
    }

    // Every agent name a session holds, in every project: the caller leaves
    // out the projects its reader may not see.
    pub fn held_agent_names(&self) -> Result<Vec<AgentName>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{AGENT_SELECT} WHERE a.session_id IS NOT NULL ORDER BY a.project, a.name, a.room_id"
            ))
            .map_err(sql)?;
        let rows = stmt.query_map([], agent_row).map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    // The name a session holds in a project, if any: for the whole project
    // when it holds that too.
    pub fn session_agent_name(&self, session: &str, project: &str) -> Result<Option<AgentName>> {
        self.conn
            .query_row(
                &format!(
                    "{AGENT_SELECT} WHERE a.session_id = ?1 AND a.project = ?2 ORDER BY a.room_id LIMIT 1"
                ),
                params![session, project],
                agent_row,
            )
            .optional()
            .map_err(sql)
    }

    // Who the actor is in a project's mail: a person's name, or the agent's
    // @name. A session with no name yet takes its harness's name when no
    // one else holds it, so `claude` writes as @claude until it picks one.
    pub fn mail_self(&self, by: &Actor, project: &str) -> Result<String> {
        let Some(seat) = &by.agent else {
            return Ok(by.person.clone());
        };
        if let Some(own) = self.session_agent_name(&seat.session, project)? {
            return Ok(format!("@{}", own.name));
        }
        let taken = self
            .agent_rows(project, &seat.name)?
            .iter()
            .any(|held| held.person != by.person || (held.room_id == 0 && held.live));
        if taken {
            return Err(Error::invalid(format!(
                "this session has no name in {project} yet, and @{name} is taken: run `ag mail name <name>`, or `ag mail name {name} --room <room>` to take it in the room you work in",
                name = seat.name
            )));
        }
        Ok(format!(
            "@{}",
            self.name_agent(by, project, &seat.name)?.name
        ))
    }

    // The person behind an agent name lets it open rooms, or stops it.
    pub fn allow_agent_rooms(
        &self,
        by: &Actor,
        project: &str,
        name: &str,
        allow: bool,
    ) -> Result<AgentName> {
        if by.agent.is_some() {
            return Err(Error::permission(format!(
                "only a person lets an agent open rooms, never an agent. This ran inside an agent's session, which counts as the agent, even as a `!` command in Claude Code. Run `ag mail allow-rooms {name}` in a terminal outside the agent's session, or answer the agent's room question with Always allow on the Approvals page of the web console"
            )));
        }
        let held = self
            .agent_rows(project, name)?
            .into_iter()
            .next()
            .ok_or_else(|| Error::not_found(format!("no agent @{name} in {project}")))?;
        if held.person != by.person {
            return Err(Error::permission(format!(
                "@{name} is {}'s agent: only they decide what it may do",
                held.person
            )));
        }
        self.conn
            .execute(
                "UPDATE agent_names SET may_open_rooms = ?3 WHERE project = ?1 AND name = ?2",
                params![project, name, allow as i64],
            )
            .map_err(sql)?;
        let action = if allow {
            "agent.allow-rooms"
        } else {
            "agent.deny-rooms"
        };
        self.record(by, action, &format!("{project}@{name}"), None)?;
        Ok(self
            .agent_rows(project, name)?
            .into_iter()
            .next()
            .expect("still there"))
    }

    // A person says yes to their agent's question to open a room, and lets
    // that agent open rooms on its own from now on, as `ag mail allow-rooms`
    // does. Both happen, or neither.
    pub fn approve_room_always(&self, by: &Actor, id: i64, note: Option<&str>) -> Result<Approval> {
        let approval = self.approval(id)?;
        if approval.kind != ApprovalKind::Room {
            return Err(Error::invalid(format!(
                "approval {id} is not a question to open a room: approve it as usual"
            )));
        }
        let name: Option<String> = self
            .conn
            .query_row(
                "SELECT name FROM agent_names WHERE project = ?1 AND session_id = ?2
                 ORDER BY room_id LIMIT 1",
                params![approval.project, approval.session],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?;
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        let decided = self.decide_approval(by, id, true, note)?;
        let Some(name) = name else {
            return Err(Error::conflict(format!(
                "the agent that asked no longer holds a name in {}: approve it once instead",
                approval.project
            )));
        };
        self.allow_agent_rooms(by, &approval.project, &name, true)?;
        tx.commit().map_err(sql)?;
        Ok(decided)
    }

    // Whether the agent session holds a name in the project that its person
    // let open rooms.
    fn may_open_rooms(&self, project: &str, session: &str) -> Result<bool> {
        self.conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM agent_names WHERE project = ?1 AND session_id = ?2
                 AND may_open_rooms = 1)",
                params![project, session],
                |row| row.get(0),
            )
            .map_err(sql)
    }

    // A session's hooks say what it is doing, for it and every name it holds.
    pub fn set_agent_state(
        &self,
        by: &Actor,
        state: &str,
        note: Option<&str>,
        folder: Option<&str>,
        order: Option<i64>,
    ) -> Result<usize> {
        let Some(session) = by.session_id() else {
            return Err(Error::invalid("only an agent session reports its state"));
        };
        if !STATES.contains(&state) {
            return Err(Error::invalid(format!(
                "{state:?} is not an agent state: use {}",
                STATES.join(", ")
            )));
        }
        if let Some(note) = note {
            check_text(note, "state note", 1_000, true)?;
        }
        if let Some(folder) = folder {
            check_text(folder, "folder", 4_000, false)?;
        }
        let at = now();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        // The hooks of a session number their reports. One that comes after a
        // newer one says nothing, and one with no number always counts.
        let newest = tx
            .execute(
                "UPDATE sessions SET state = ?2, state_note = ?3, state_at = ?4,
                 state_order = COALESCE(?5, state_order)
                 WHERE id = ?1 AND (?5 IS NULL OR state_order IS NULL OR state_order < ?5)",
                params![session, state, note, at, order],
            )
            .map_err(sql)?;
        if newest == 0 && order.is_some() {
            return Ok(0);
        }
        let changed = tx
            .execute(
                "UPDATE agent_names SET state = ?2, state_note = ?3, state_at = ?4,
                 folder = COALESCE(?5, folder) WHERE session_id = ?1",
                params![session, state, note, at, folder],
            )
            .map_err(sql)?;
        tx.commit().map_err(sql)?;
        // An agent that stopped listening may have mail that waits for it.
        if state == "gone" || state == "idle" {
            self.wake_waiting(by, session)?;
        }
        Ok(changed)
    }

    // How mail reaches an agent: its own session, or the person behind it.
    // A Rex wake names the block (pane) that the agent runs in. Gives back a
    // holding that this call set, the one for the whole project first.
    pub fn set_agent_wake(
        &self,
        by: &Actor,
        project: &str,
        name: &str,
        wake: &str,
        rex_block: Option<&str>,
    ) -> Result<AgentName> {
        if let Some(block) = rex_block {
            super::wake::check_block(block)?;
        }
        if wake == "rex" && rex_block.is_none() {
            return Err(Error::invalid(
                "a Rex wake needs the agent's block: give it with --block",
            ));
        }
        if !WAKES.contains(&wake) {
            return Err(Error::invalid(format!(
                "{wake:?} is not a way to wake an agent: use {}",
                WAKES.join(", ")
            )));
        }
        // A session sets the name it holds, in its own rooms; a person sets
        // the name in every room.
        let held = self.agent_rows(project, name)?;
        if held.is_empty() {
            return Err(Error::not_found(format!("no agent @{name} in {project}")));
        }
        let session = by.session_id();
        let own = held.iter().any(|h| match session {
            Some(session) => h.session.as_deref() == Some(session),
            None => h.person == by.person,
        });
        if !own {
            return Err(Error::permission(format!("@{name} is not yours to set")));
        }
        self.conn
            .execute(
                "UPDATE agent_names SET wake = ?3, rex_block = COALESCE(?4, rex_block)
                 WHERE project = ?1 AND name = ?2 AND (?5 IS NULL OR session_id = ?5)",
                params![project, name, wake, rex_block, session],
            )
            .map_err(sql)?;
        self.agent_rows(project, name)?
            .into_iter()
            .find(|h| session.is_none() || h.session.as_deref() == session)
            .ok_or_else(|| Error::new("the wake route was not kept"))
    }

    // ---- rooms -------------------------------------------------------

    // A person who may write in the project opens a room, or an agent that
    // its person allowed to. Any other agent asks its person for a yes to
    // open this one room, in the approvals queue, and opens it when it tries
    // again after the yes. Whoever opens it leads it, and every member is in
    // its general channel. An agent session may open it as another name,
    // which it then holds for that room alone and leads it as: the right to
    // open rooms is the session's, so no name is taken just to open one.
    pub fn open_room(&self, by: &Actor, project: &str, new: &NewRoom) -> Result<Room> {
        crate::docs::check_part(project)?;
        check_room_name(&new.name, "room")?;
        check_text(&new.purpose, "room's purpose", MAX_PURPOSE, true)?;
        self.check_access(by, project, Level::Write)?;
        let lead_as = match new.as_name.as_deref().map(|n| n.trim_start_matches('@')) {
            None => None,
            Some(name) => {
                if by.session_id().is_none() {
                    return Err(Error::invalid(
                        "only an agent session opens a room as another name: a person leads as themselves",
                    ));
                }
                crate::server::actor::check_agent_name(name)?;
                if let Some(theirs) = self
                    .agent_rows(project, name)?
                    .into_iter()
                    .find(|a| a.person != by.person)
                {
                    return Err(Error::conflict(format!(
                        "@{name} is {}'s agent in {project}: pick another name",
                        theirs.person
                    )));
                }
                Some(name.to_string())
            }
        };
        let me = match &lead_as {
            Some(name) => format!("@{name}"),
            None => self.mail_self(by, project)?,
        };
        let seat = self.seat(by, project)?;
        self.purge_rooms()?;
        if self.find_room(project, &new.name)?.is_some() {
            return Err(Error::conflict(format!(
                "{project} already has a room {}",
                new.name
            )));
        }
        let mut members = Vec::new();
        for text in &new.members {
            let who = self.who(project, text)?;
            self.check_member_reach(project, &who)?;
            let member = who.member();
            if member != me && !members.contains(&member) {
                members.push(member);
            }
        }
        // Checked last, so a person is never asked to approve a room that
        // could not be opened, and a yes is not spent on one.
        let allowed = match by.session_id() {
            Some(session) => self.may_open_rooms(project, session)?,
            None => true,
        };
        if !allowed {
            let purpose = new.purpose.trim();
            let details = if purpose.is_empty() {
                format!("{me} asks to open it, and gave no purpose.")
            } else {
                format!("{me}: {purpose}")
            };
            let asked = self.ask_approval(
                by,
                project,
                &NewApproval {
                    kind: Some(ApprovalKind::Room),
                    subject: new.name.clone(),
                    details,
                    consume: true,
                    ..Default::default()
                },
            )?;
            if asked.state != ApprovalState::Used {
                return Err(Error::permission(format!(
                    "{me} may not open rooms on its own, so it asked {person} to approve opening {room}: approval {id}, on the Approvals page of the web console. {person} answers it there, or with `ag approvals approve {id}` in a terminal outside any agent's session. Wait for the answer with `ag approvals wait {id}`, then open the room again",
                    person = asked.person,
                    room = new.name,
                    id = asked.id,
                )));
            }
        }
        let at = now();
        let actor = by.to_string();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        tx.execute(
            "INSERT INTO rooms (project, name, purpose, state, created_by, creator_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'open', ?4, ?5, ?6, ?6)",
            params![project, new.name, new.purpose.trim(), actor, by.person_id, at],
        )
        .map_err(sql)?;
        let room_id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO room_members (room_id, member, role, added_by, added_at) VALUES (?1, ?2, 'lead', ?3, ?4)",
            params![room_id, me, actor, at],
        )
        .map_err(sql)?;
        // An agent that opens it as another name lets go of the names it
        // held, as `ag mail name <name> --room <room>` does, and holds the
        // new one in this room. One that holds its name for some rooms
        // alone holds it in the room it opens too, so it can lead it.
        // Either way the name may open rooms only if its person let the
        // name or this session do so: a single yes opens a single room.
        if let Some(session) = by.session_id()
            && (lead_as.is_some() || matches!(seat, Seat::Rooms(_)))
        {
            let name = me.trim_start_matches('@');
            if lead_as.is_some() {
                tx.execute(
                    "UPDATE agent_names SET session_id = NULL
                     WHERE project = ?1 AND session_id = ?2 AND name != ?3",
                    params![project, session, name],
                )
                .map_err(sql)?;
            }
            tx.execute(
                "INSERT INTO agent_names (project, room_id, name, person_id, session_id, created_at,
                 bound_at, state, state_at, may_open_rooms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, 'working', ?6,
                 MAX(COALESCE((SELECT MAX(may_open_rooms) FROM agent_names WHERE project = ?1 AND name = ?3), 0), ?7))",
                params![project, room_id, name, by.person_id, session, at, allowed as i64],
            )
            .map_err(sql)?;
        }
        for member in &members {
            tx.execute(
                "INSERT INTO room_members (room_id, member, role, added_by, added_at) VALUES (?1, ?2, 'member', ?3, ?4)",
                params![room_id, member, actor, at],
            )
            .map_err(sql)?;
        }
        tx.execute(
            "INSERT INTO channels (room_id, name, kind, topic, created_by, created_at)
             VALUES (?1, ?2, 'channel', 'Everyone in the room', ?3, ?4)",
            params![room_id, GENERAL, actor, at],
        )
        .map_err(sql)?;
        let general = tx.last_insert_rowid();
        for member in std::iter::once(&me).chain(members.iter()) {
            tx.execute(
                "INSERT INTO channel_members (channel_id, member, joined_at) VALUES (?1, ?2, ?3)",
                params![general, member, at],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        self.record(by, "room.open", &format!("{project}/{}", new.name), None)?;
        if let Some(name) = &lead_as {
            self.record(
                by,
                "agent.name",
                &format!("{project}/{}@{name}", new.name),
                None,
            )?;
        }
        self.room_by_id(room_id)
    }

    fn find_room(&self, project: &str, name: &str) -> Result<Option<Room>> {
        let room = self
            .conn
            .query_row(
                &format!("{ROOM_SELECT} WHERE project = ?1 AND name = ?2 AND state != 'deleted'"),
                params![project, name],
                room_row,
            )
            .optional()
            .map_err(sql)?;
        room.map(|r| self.fill_room(r)).transpose()
    }

    pub(super) fn room_by_id(&self, id: i64) -> Result<Room> {
        let room = self
            .conn
            .query_row(&format!("{ROOM_SELECT} WHERE id = ?1"), [id], room_row)
            .optional()
            .map_err(sql)?
            .ok_or_else(|| Error::not_found(format!("no room {id}")))?;
        self.fill_room(room)
    }

    fn fill_room(&self, mut room: Room) -> Result<Room> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT member, role, added_by, added_at FROM room_members WHERE room_id = ?1
                 ORDER BY role = 'member', added_at, member",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([room.id], |row| {
                let role: String = row.get(1)?;
                Ok(RoomMember {
                    member: row.get(0)?,
                    role: if role == "lead" {
                        Role::Lead
                    } else {
                        Role::Member
                    },
                    added_by: row.get(2)?,
                    added_at: row.get(3)?,
                })
            })
            .map_err(sql)?;
        room.members = rows.collect::<std::result::Result<_, _>>().map_err(sql)?;
        room.open_tasks = self
            .conn
            .query_row(
                "SELECT COUNT(DISTINCT m.task_id) FROM messages m JOIN tasks t ON t.id = m.task_id
                 WHERE m.room_id = ?1 AND t.state != 'done'",
                [room.id],
                |row| row.get(0),
            )
            .map_err(sql)?;
        Ok(room)
    }

    // A room the actor may read: people read every room of a project they
    // read, and an agent only the rooms it is a member of.
    pub fn room(&self, by: &Actor, project: &str, name: &str) -> Result<Room> {
        crate::docs::check_part(project)?;
        self.check_access(by, project, Level::Read)?;
        let room = self
            .find_room(project, name)?
            .ok_or_else(|| Error::not_found(format!("no room {name} in {project}")))?;
        if by.agent.is_some() {
            let me = self.mail_self(by, project)?;
            if !room.has(&me) || !self.seat(by, project)?.holds(room.id) {
                return Err(Error::not_found(format!("no room {name} in {project}")));
            }
        }
        Ok(room)
    }

    // The rooms of a project the actor sees, open ones first. Archived
    // rooms are listed too; deleted ones only for people who ask.
    pub fn rooms(&self, by: &Actor, project: &str, deleted: bool) -> Result<Vec<Room>> {
        crate::docs::check_part(project)?;
        self.check_access(by, project, Level::Read)?;
        self.purge_rooms()?;
        let me = self.mail_self(by, project)?;
        let seat = self.seat(by, project)?;
        let state = if deleted && by.agent.is_none() {
            "state = 'deleted'"
        } else {
            "state != 'deleted'"
        };
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{ROOM_SELECT} WHERE project = ?1 AND {state}
                 ORDER BY CASE state WHEN 'open' THEN 0 WHEN 'closing' THEN 1 ELSE 2 END,
                 updated_at DESC, id DESC"
            ))
            .map_err(sql)?;
        let rows = stmt.query_map([project], room_row).map_err(sql)?;
        let mut found = Vec::new();
        for room in rows {
            let room = self.fill_room(room.map_err(sql)?)?;
            if by.agent.is_none() || (room.has(&me) && seat.holds(room.id)) {
                found.push(room);
            }
        }
        Ok(found)
    }

    // The open and closing rooms a member is in.
    pub(super) fn rooms_of(&self, project: &str, member: &str) -> Result<Vec<Room>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{ROOM_SELECT} WHERE project = ?1 AND state IN ('open', 'closing')
                 AND id IN (SELECT room_id FROM room_members WHERE member = ?2) ORDER BY id"
            ))
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![project, member], room_row)
            .map_err(sql)?;
        let mut found = Vec::new();
        for room in rows {
            found.push(self.fill_room(room.map_err(sql)?)?);
        }
        Ok(found)
    }

    // Whether the actor steers a room: adds members and channels, hands
    // the lead on, closes and archives it. People who may write in the
    // project steer every room of it; an agent only rooms it leads.
    pub(in crate::server::db) fn steers(&self, by: &Actor, room: &Room) -> Result<bool> {
        if by.agent.is_none() {
            return Ok(self
                .reach(by)?
                .can(&room.project, crate::server::db::Level::Write));
        }
        let me = self.mail_self(by, &room.project)?;
        Ok(room.is_lead(&me) && self.seat(by, &room.project)?.holds(room.id))
    }

    fn must_steer(&self, by: &Actor, room: &Room) -> Result<()> {
        if self.steers(by, room)? {
            Ok(())
        } else {
            Err(Error::permission(format!(
                "only a lead of {} or a person who may write in {} does that",
                room.name, room.project
            )))
        }
    }

    // A member must reach the project: an agent through its person.
    fn check_member_reach(&self, project: &str, who: &Who) -> Result<()> {
        let person = self.person_of(project, who)?;
        self.check_access(&person, project, Level::Read)
    }

    // A lead or a person adds a member, or changes a member's role. A
    // change of lead goes into the room's log.
    pub fn add_room_member(
        &self,
        by: &Actor,
        project: &str,
        room: &str,
        member: &str,
        role: Role,
    ) -> Result<Room> {
        let (after, member, was_lead) = self.set_room_member(by, project, room, member, role)?;
        let me = self.mail_self(by, project)?;
        if role == Role::Lead && !was_lead {
            self.log_handover(
                by,
                &after,
                &format!("{me} made {member} a lead of {}", after.name),
            )?;
        } else if role != Role::Lead && was_lead {
            self.log_handover(
                by,
                &after,
                &format!(
                    "{me} made {member} a member of {} again, no longer a lead",
                    after.name
                ),
            )?;
        }
        Ok(after)
    }

    // Adds a member or sets its role, and says who it was and whether it
    // led the room before.
    fn set_room_member(
        &self,
        by: &Actor,
        project: &str,
        room: &str,
        member: &str,
        role: Role,
    ) -> Result<(Room, String, bool)> {
        let room = self.room(by, project, room)?;
        self.must_steer(by, &room)?;
        if room.state == RoomState::Archived {
            return Err(Error::conflict(format!(
                "{} is archived: reopen it first",
                room.name
            )));
        }
        let who = self.who(project, member)?;
        self.check_member_reach(project, &who)?;
        let member = who.member();
        let at = now();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        tx.execute(
            "INSERT INTO room_members (room_id, member, role, added_by, added_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (room_id, member) DO UPDATE SET role = ?3",
            params![room.id, member, role.as_str(), by.to_string(), at],
        )
        .map_err(sql)?;
        tx.execute(
            "INSERT OR IGNORE INTO channel_members (channel_id, member, joined_at)
             SELECT id, ?2, ?3 FROM channels WHERE room_id = ?1 AND name = ?4",
            params![room.id, member, at, GENERAL],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        self.record(
            by,
            &format!("room.{}", role.as_str()),
            &format!("{project}/{}:{member}", room.name),
            None,
        )?;
        let was_lead = room.is_lead(&member);
        Ok((self.room_by_id(room.id)?, member, was_lead))
    }

    // A lead hands the role on: the member named leads, and an agent that
    // hands it on is a member again unless it keeps the role. A person
    // keeps theirs, since people steer every room anyway.
    pub fn hand_room_lead(
        &self,
        by: &Actor,
        project: &str,
        room: &str,
        member: &str,
        keep: bool,
    ) -> Result<Room> {
        let (after, member, was_lead) =
            self.set_room_member(by, project, room, member, Role::Lead)?;
        let me = self.mail_self(by, project)?;
        let handed = by.agent.is_some() && !keep && me != member;
        if handed {
            self.conn
                .execute(
                    "UPDATE room_members SET role = 'member' WHERE room_id = ?1 AND member = ?2",
                    params![after.id, me],
                )
                .map_err(sql)?;
        }
        let after = self.room_by_id(after.id)?;
        if handed {
            self.log_handover(
                by,
                &after,
                &format!("{me} handed the lead of {} to {member}", after.name),
            )?;
        } else if !was_lead {
            self.log_handover(
                by,
                &after,
                &format!("{me} made {member} a lead of {}", after.name),
            )?;
        }
        Ok(after)
    }

    // A lead or a person takes a member out of a room and its channels.
    pub fn remove_room_member(
        &self,
        by: &Actor,
        project: &str,
        room: &str,
        member: &str,
    ) -> Result<Room> {
        let room = self.room(by, project, room)?;
        let who = self.who(project, member)?.member();
        let me = self.mail_self(by, project)?;
        if who != me {
            self.must_steer(by, &room)?;
        }
        if !room.has(&who) {
            return Err(Error::not_found(format!("{who} is not in {}", room.name)));
        }
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        tx.execute(
            "DELETE FROM room_members WHERE room_id = ?1 AND member = ?2",
            params![room.id, who],
        )
        .map_err(sql)?;
        tx.execute(
            "DELETE FROM channel_members WHERE member = ?2
             AND channel_id IN (SELECT id FROM channels WHERE room_id = ?1)",
            params![room.id, who],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        self.record(
            by,
            "room.remove",
            &format!("{project}/{}:{who}", room.name),
            None,
        )?;
        let after = self.room_by_id(room.id)?;
        if room.is_lead(&who) {
            let text = if who == me {
                format!("{who} left {} and no longer leads it", room.name)
            } else {
                format!(
                    "{me} took {who} out of {}, so it no longer leads it",
                    room.name
                )
            };
            self.log_handover(by, &after, &text)?;
        }
        Ok(after)
    }

    // A person sets how many agent replies in a row the room takes before
    // it stops the chain for a person, or gives None for the default. An
    // agent never does, not even a lead: the limit is what keeps agents
    // from talking among themselves without end.
    pub fn set_room_hops(
        &self,
        by: &Actor,
        project: &str,
        room: &str,
        hops: Option<i64>,
    ) -> Result<Room> {
        if by.agent.is_some() {
            return Err(Error::permission(
                "an agent never changes a room's limit on agent replies: a person does, in the web view or with `ag mail room hops` in their own terminal",
            ));
        }
        let room = self.room(by, project, room)?;
        self.check_access(by, project, Level::Write)?;
        if let Some(n) = hops
            && !(1..=super::MAX_HOPS).contains(&n)
        {
            return Err(Error::invalid(format!(
                "a room's limit on agent replies in a row is from 1 to {}",
                super::MAX_HOPS
            )));
        }
        self.conn
            .execute(
                "UPDATE rooms SET max_hops = ?2, updated_at = ?3 WHERE id = ?1",
                params![room.id, hops, now()],
            )
            .map_err(sql)?;
        let limit = hops.unwrap_or(super::DEFAULT_HOPS);
        self.record(
            by,
            "room.hops",
            &format!("{project}/{}:{limit}", room.name),
            None,
        )?;
        self.room_by_id(room.id)
    }

    // A lead or a person starts wrapping a room up: no new tasks, and the
    // room archives itself once every task in it is done.
    pub fn close_room(&self, by: &Actor, project: &str, room: &str) -> Result<Room> {
        let room = self.room(by, project, room)?;
        self.must_steer(by, &room)?;
        match room.state {
            RoomState::Open => {}
            RoomState::Closing => return Ok(room),
            _ => {
                return Err(Error::conflict(format!(
                    "{} is {}",
                    room.name,
                    room.state.as_str()
                )));
            }
        }
        let at = now();
        self.conn
            .execute(
                "UPDATE rooms SET state = 'closing', closing_at = ?2, updated_at = ?2 WHERE id = ?1",
                params![room.id, at],
            )
            .map_err(sql)?;
        self.record(by, "room.close", &format!("{project}/{}", room.name), None)?;
        let members: Vec<String> = room.members.iter().map(|m| m.member.clone()).collect();
        self.system_note(
            by,
            room.id,
            &members,
            &format!(
                "Room {} is closing: no new tasks. Finish or hand back the tasks you hold here.",
                room.name
            ),
        )?;
        self.settle_room(by, room.id)?;
        self.room_by_id(room.id)
    }

    // The open and closing rooms whose crew a task belongs to: the rooms a
    // task message handed it out in, and the rooms where the agent session
    // that holds it sits. Their leads manage the task for the crew.
    pub(in crate::server::db) fn task_rooms(&self, task: &Task) -> Result<Vec<Room>> {
        let handed: Vec<i64> = {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT DISTINCT room_id FROM messages WHERE task_id = ?1 ORDER BY room_id",
                )
                .map_err(sql)?;
            let rows = stmt.query_map([task.id], |row| row.get(0)).map_err(sql)?;
            rows.collect::<std::result::Result<_, _>>().map_err(sql)?
        };
        let mut found = Vec::new();
        for id in handed {
            let room = self.room_by_id(id)?;
            if room.project == task.project
                && matches!(room.state, RoomState::Open | RoomState::Closing)
            {
                found.push(room);
            }
        }
        if task.state == TaskState::Claimed
            && let Some(session) = task.holder_session.as_deref()
            && let Some(name) = self.session_agent_name(session, &task.project)?
        {
            let seat = self.session_seat(&task.project, session)?;
            for room in self.rooms_of(&task.project, &format!("@{}", name.name))? {
                if seat.holds(room.id) && !found.iter().any(|r: &Room| r.id == room.id) {
                    found.push(room);
                }
            }
        }
        Ok(found)
    }

    // Archives a closing room once nothing in it is open.
    pub(in crate::server::db) fn settle_room(&self, by: &Actor, id: i64) -> Result<()> {
        let room = self.room_by_id(id)?;
        if room.state == RoomState::Closing && room.open_tasks == 0 {
            self.archive(by, &room)?;
        }
        Ok(())
    }

    // A person archives a room at any time; a lead once no task in it is
    // open. Nobody hears from it after, and each agent in it gets one last
    // note to stop watching.
    pub fn archive_room(&self, by: &Actor, project: &str, room: &str) -> Result<Room> {
        let room = self.room(by, project, room)?;
        self.must_steer(by, &room)?;
        if room.state == RoomState::Archived {
            return Ok(room);
        }
        if by.agent.is_some() && room.open_tasks > 0 {
            return Err(Error::conflict(format!(
                "{} still has {} open task(s): close it, and it archives itself once they are done",
                room.name, room.open_tasks
            )));
        }
        self.archive(by, &room)?;
        self.room_by_id(room.id)
    }

    fn archive(&self, by: &Actor, room: &Room) -> Result<()> {
        let at = now();
        self.conn
            .execute(
                "UPDATE rooms SET state = 'archived', archived_at = ?2, updated_at = ?2 WHERE id = ?1",
                params![room.id, at],
            )
            .map_err(sql)?;
        self.conn
            .execute(
                "UPDATE channel_members SET listen = 0
                 WHERE channel_id IN (SELECT id FROM channels WHERE room_id = ?1)",
                [room.id],
            )
            .map_err(sql)?;
        self.record(
            by,
            "room.archive",
            &format!("{}/{}", room.project, room.name),
            None,
        )?;
        let agents: Vec<String> = room
            .members
            .iter()
            .filter(|m| m.member.starts_with('@'))
            .map(|m| m.member.clone())
            .collect();
        self.system_note(
            by,
            room.id,
            &agents,
            &format!(
                "Room {} is archived. Your tasks there are done; stop watching it.",
                room.name
            ),
        )
    }

    // A lead or a person opens a closing or archived room again.
    pub fn reopen_room(&self, by: &Actor, project: &str, room: &str) -> Result<Room> {
        let room = self.room(by, project, room)?;
        self.must_steer(by, &room)?;
        if room.state == RoomState::Open {
            return Ok(room);
        }
        let at = now();
        self.conn
            .execute(
                "UPDATE rooms SET state = 'open', closing_at = NULL, archived_at = NULL, updated_at = ?2
                 WHERE id = ?1",
                params![room.id, at],
            )
            .map_err(sql)?;
        self.conn
            .execute(
                "UPDATE channel_members SET listen = 1
                 WHERE channel_id IN (SELECT id FROM channels WHERE room_id = ?1)",
                [room.id],
            )
            .map_err(sql)?;
        self.record(by, "room.reopen", &format!("{project}/{}", room.name), None)?;
        let members: Vec<String> = room.members.iter().map(|m| m.member.clone()).collect();
        self.system_note(
            by,
            room.id,
            &members,
            &format!("Room {} is open again.", room.name),
        )?;
        self.room_by_id(room.id)
    }

    // Only a person deletes a room, typing its name to confirm. Its
    // messages stay for 30 days, when a person may restore it, and the
    // event log keeps who did it.
    pub fn delete_room(
        &self,
        by: &Actor,
        project: &str,
        room: &str,
        confirm: &str,
    ) -> Result<Room> {
        if by.agent.is_some() {
            return Err(Error::permission("only a person deletes a room"));
        }
        let room = self.room(by, project, room)?;
        self.check_access(by, project, Level::Write)?;
        if confirm != room.name {
            return Err(Error::invalid(format!(
                "type the room's name, {}, to delete it",
                room.name
            )));
        }
        let at = now();
        self.conn
            .execute(
                "UPDATE rooms SET state_before_delete = state, state = 'deleted', deleted_at = ?2,
                 deleted_by = ?3, updated_at = ?2 WHERE id = ?1",
                params![room.id, at, by.to_string()],
            )
            .map_err(sql)?;
        self.conn
            .execute(
                "UPDATE channel_members SET listen = 0
                 WHERE channel_id IN (SELECT id FROM channels WHERE room_id = ?1)",
                [room.id],
            )
            .map_err(sql)?;
        self.record(by, "room.delete", &format!("{project}/{}", room.name), None)?;
        self.room_by_id(room.id)
    }

    // A person brings a deleted room back within 30 days, in the state it
    // had, unless another room has taken its name since.
    pub fn restore_room(&self, by: &Actor, project: &str, room: &str) -> Result<Room> {
        if by.agent.is_some() {
            return Err(Error::permission("only a person restores a room"));
        }
        crate::docs::check_part(project)?;
        self.check_access(by, project, Level::Write)?;
        self.purge_rooms()?;
        let found = self
            .conn
            .query_row(
                &format!(
                    "{ROOM_SELECT} WHERE project = ?1 AND name = ?2 AND state = 'deleted'
                     ORDER BY deleted_at DESC LIMIT 1"
                ),
                params![project, room],
                room_row,
            )
            .optional()
            .map_err(sql)?
            .ok_or_else(|| Error::not_found(format!("no deleted room {room} in {project}")))?;
        if self.find_room(project, room)?.is_some() {
            return Err(Error::conflict(format!(
                "another room is called {room} now: rename or delete it first"
            )));
        }
        let at = now();
        self.conn
            .execute(
                "UPDATE rooms SET state = COALESCE(state_before_delete, 'archived'),
                 deleted_at = NULL, deleted_by = NULL, state_before_delete = NULL, updated_at = ?2
                 WHERE id = ?1",
                params![found.id, at],
            )
            .map_err(sql)?;
        let restored = self.room_by_id(found.id)?;
        if restored.state != RoomState::Archived {
            self.conn
                .execute(
                    "UPDATE channel_members SET listen = 1
                     WHERE channel_id IN (SELECT id FROM channels WHERE room_id = ?1)",
                    [found.id],
                )
                .map_err(sql)?;
        }
        self.record(by, "room.restore", &format!("{project}/{room}"), None)?;
        Ok(restored)
    }

    // Deleted rooms older than 30 days go, with their channels, messages
    // and receipts. Their events stay.
    pub fn purge_rooms(&self) -> Result<usize> {
        // Names taken for those rooms alone go with them.
        self.conn
            .execute(
                "DELETE FROM agent_names WHERE room_id IN
                 (SELECT id FROM rooms WHERE state = 'deleted' AND deleted_at <= ?1)",
                [now() - PURGE_AFTER],
            )
            .map_err(sql)?;
        self.conn
            .execute(
                "DELETE FROM rooms WHERE state = 'deleted' AND deleted_at <= ?1",
                [now() - PURGE_AFTER],
            )
            .map_err(sql)
    }

    // ---- channels ----------------------------------------------------

    const CHANNEL_SELECT: &str = "SELECT c.id, r.project, r.name, c.name, c.kind, c.topic,
        c.people_only, c.created_by, c.created_at FROM channels c JOIN rooms r ON r.id = c.room_id";

    fn channel_row(row: &Row) -> rusqlite::Result<Channel> {
        let kind: String = row.get(4)?;
        Ok(Channel {
            id: row.get(0)?,
            project: row.get(1)?,
            room: row.get(2)?,
            name: row.get(3)?,
            kind: ChannelKind::parse(&kind),
            topic: row.get(5)?,
            people_only: row.get::<_, i64>(6)? != 0,
            created_by: row.get(7)?,
            created_at: row.get(8)?,
            members: Vec::new(),
        })
    }

    pub(super) fn channel_by_id(&self, id: i64) -> Result<Channel> {
        let mut channel = self
            .conn
            .query_row(
                &format!("{} WHERE c.id = ?1", Self::CHANNEL_SELECT),
                [id],
                Self::channel_row,
            )
            .optional()
            .map_err(sql)?
            .ok_or_else(|| Error::not_found(format!("no channel {id}")))?;
        channel.members = self.channel_members(id)?;
        Ok(channel)
    }

    pub(super) fn channel_members(&self, id: i64) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT member FROM channel_members WHERE channel_id = ?1 ORDER BY joined_at, rowid")
            .map_err(sql)?;
        let rows = stmt.query_map([id], |row| row.get(0)).map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    pub(super) fn find_channel(&self, room_id: i64, name: &str) -> Result<Option<Channel>> {
        let id: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM channels WHERE room_id = ?1 AND name = ?2",
                params![room_id, name],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?;
        id.map(|id| self.channel_by_id(id)).transpose()
    }

    // A lead or a person makes a channel in a room, with some of its
    // members. People-only channels are read by agents but written only
    // by people.
    #[allow(clippy::too_many_arguments)]
    pub fn create_channel(
        &self,
        by: &Actor,
        project: &str,
        room: &str,
        name: &str,
        topic: &str,
        members: &[String],
        people_only: bool,
    ) -> Result<Channel> {
        check_room_name(name, "channel")?;
        check_text(topic, "channel's topic", MAX_PURPOSE, true)?;
        let room = self.room(by, project, room)?;
        self.must_steer(by, &room)?;
        if room.state != RoomState::Open {
            return Err(Error::conflict(format!(
                "{} is {}: channels are made in an open room",
                room.name,
                room.state.as_str()
            )));
        }
        if self.find_channel(room.id, name)?.is_some() {
            return Err(Error::conflict(format!(
                "{} already has a channel #{name}",
                room.name
            )));
        }
        let me = self.mail_self(by, project)?;
        let mut all = vec![me];
        for text in members {
            let member = self.who(project, text)?.member();
            if !room.has(&member) {
                return Err(Error::invalid(format!(
                    "{member} is not in the room {}: add them to the room first",
                    room.name
                )));
            }
            if !all.contains(&member) {
                all.push(member);
            }
        }
        // A person who is not in the room reads the channel anyway.
        if !room.has(&all[0]) {
            all.remove(0);
        }
        let at = now();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        tx.execute(
            "INSERT INTO channels (room_id, name, kind, topic, people_only, created_by, created_at)
             VALUES (?1, ?2, 'channel', ?3, ?4, ?5, ?6)",
            params![
                room.id,
                name,
                topic.trim(),
                people_only as i64,
                by.to_string(),
                at
            ],
        )
        .map_err(sql)?;
        let id = tx.last_insert_rowid();
        for member in &all {
            tx.execute(
                "INSERT INTO channel_members (channel_id, member, joined_at) VALUES (?1, ?2, ?3)",
                params![id, member, at],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        self.record(
            by,
            "channel.create",
            &format!("{project}/{}#{name}", room.name),
            None,
        )?;
        self.channel_by_id(id)
    }

    // The channels of a room the actor sees: all of them for people, and
    // for an agent the ones it is in, direct threads included.
    pub fn channels(&self, by: &Actor, project: &str, room: &str) -> Result<Vec<Channel>> {
        let room = self.room(by, project, room)?;
        let me = self.mail_self(by, project)?;
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{} WHERE c.room_id = ?1 ORDER BY c.kind, c.name = '{GENERAL}' DESC, c.name",
                Self::CHANNEL_SELECT
            ))
            .map_err(sql)?;
        let rows = stmt.query_map([room.id], Self::channel_row).map_err(sql)?;
        let mut found = Vec::new();
        for channel in rows {
            let mut channel = channel.map_err(sql)?;
            channel.members = self.channel_members(channel.id)?;
            if by.agent.is_none() || channel.members.contains(&me) {
                found.push(channel);
            }
        }
        Ok(found)
    }

    // A member of a room joins one of its channels, or leaves it. A lead
    // or a person adds or takes out someone else.
    pub fn join_channel(
        &self,
        by: &Actor,
        project: &str,
        room: &str,
        channel: &str,
        member: Option<&str>,
        join: bool,
    ) -> Result<Channel> {
        let room = self.room(by, project, room)?;
        let me = self.mail_self(by, project)?;
        let who = match member {
            Some(text) => self.who(project, text)?.member(),
            None => me.clone(),
        };
        if who != me {
            self.must_steer(by, &room)?;
        }
        let found = self
            .find_channel(room.id, channel)?
            .filter(|c| c.kind == ChannelKind::Channel)
            .ok_or_else(|| Error::not_found(format!("no channel #{channel} in {}", room.name)))?;
        if join {
            if !room.has(&who) && who.starts_with('@') {
                return Err(Error::invalid(format!(
                    "{who} is not in the room {}: a lead adds it first",
                    room.name
                )));
            }
            let listen = (room.state == RoomState::Open || room.state == RoomState::Closing) as i64;
            self.conn
                .execute(
                    "INSERT OR IGNORE INTO channel_members (channel_id, member, listen, joined_at)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![found.id, who, listen, now()],
                )
                .map_err(sql)?;
        } else {
            self.conn
                .execute(
                    "DELETE FROM channel_members WHERE channel_id = ?1 AND member = ?2",
                    params![found.id, who],
                )
                .map_err(sql)?;
        }
        self.record(
            by,
            if join {
                "channel.join"
            } else {
                "channel.leave"
            },
            &format!("{project}/{}#{channel}:{who}", room.name),
            None,
        )?;
        self.channel_by_id(found.id)
    }

    // The direct thread between two members of a room, made on first use.
    pub(super) fn direct_channel(
        &self,
        by: &Actor,
        room: &Room,
        a: &str,
        b: &str,
    ) -> Result<Channel> {
        let mut pair = [a.to_string(), b.to_string()];
        pair.sort();
        let name = format!("{}+{}", pair[0], pair[1]);
        if let Some(found) = self.find_channel(room.id, &name)? {
            return Ok(found);
        }
        let at = now();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        tx.execute(
            "INSERT INTO channels (room_id, name, kind, created_by, created_at)
             VALUES (?1, ?2, 'direct', ?3, ?4)",
            params![room.id, name, by.to_string(), at],
        )
        .map_err(sql)?;
        let id = tx.last_insert_rowid();
        for member in &pair {
            tx.execute(
                "INSERT OR IGNORE INTO channel_members (channel_id, member, joined_at) VALUES (?1, ?2, ?3)",
                params![id, member, at],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        self.channel_by_id(id)
    }

    // A note from the server in a room's general channel, reaching the
    // members named.
    pub(super) fn system_note(
        &self,
        by: &Actor,
        room_id: i64,
        reach: &[String],
        body: &str,
    ) -> Result<()> {
        let room = self.room_by_id(room_id)?;
        let general = self
            .find_channel(room_id, GENERAL)?
            .ok_or_else(|| Error::new(format!("the room {} has no general channel", room.name)))?;
        let at = now();
        let id = super::next_number(&self.conn)?;
        self.conn
            .execute(
                "INSERT INTO messages (id, room_id, channel_id, author, author_kind, actor, kind, body,
                 questions, created_at)
                 VALUES (?8, ?1, ?2, ?3, 'system', ?4, ?5, ?6, 0, ?7)",
                params![
                    room_id,
                    general.id,
                    super::SYSTEM_AUTHOR,
                    by.to_string(),
                    MessageKind::System.as_str(),
                    body,
                    at,
                    id
                ],
            )
            .map_err(sql)?;
        for member in reach {
            self.conn
                .execute(
                    "INSERT OR IGNORE INTO receipts (message_id, member, project, addressed) VALUES (?1, ?2, ?3, 1)",
                    params![id, member, room.project],
                )
                .map_err(sql)?;
        }
        Ok(())
    }
}
