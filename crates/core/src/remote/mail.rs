// ag mail through the server's API: rooms, channels, agent names and
// messages of a project.

use super::{Remote, encode, scope_path};
use crate::Result;
use crate::server::db::{
    AgentName, Channel, Envelope, InboxItem, LogEntry, MailFilter, Message, NewLogEntry,
    NewMessage, NewRoom, Room, RoomLog,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

// A message as its reader opens it, with the text an agent reads.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenedMail {
    #[serde(flatten)]
    pub envelope: Envelope,
    pub text: String,
}

fn query(filter: &MailFilter, wait: Option<u64>) -> String {
    let mut parts = Vec::new();
    if let Some(room) = &filter.room {
        parts.push(format!("room={}", encode(room)));
    }
    if let Some(channel) = &filter.channel {
        parts.push(format!(
            "channel={}",
            encode(channel.trim_start_matches('#'))
        ));
    }
    if filter.unread {
        parts.push("unread=true".to_string());
    }
    if let Some(after) = filter.after {
        parts.push(format!("after={after}"));
    }
    if let Some(limit) = filter.limit {
        parts.push(format!("limit={limit}"));
    }
    if let Some(tag) = &filter.tag {
        parts.push(format!("tag={}", encode(tag)));
    }
    if filter.newest {
        parts.push("newest=true".to_string());
    }
    if let Some(wait) = wait {
        parts.push(format!("wait={wait}"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("?{}", parts.join("&"))
    }
}

fn mail_path(project: &str) -> Result<String> {
    Ok(format!("{}/mail", scope_path(Some(project))?))
}

fn room_path(project: &str, room: &str) -> Result<String> {
    crate::server::db::check_room_name(room, "room")?;
    Ok(format!("{}/rooms/{room}", scope_path(Some(project))?))
}

impl Remote {
    // The messages that reached this shell's person or agent, waiting up to
    // `wait` seconds when none match yet.
    pub fn mail_inbox(
        &self,
        project: &str,
        filter: &MailFilter,
        wait: u64,
    ) -> Result<Vec<InboxItem>> {
        let wait = (wait > 0).then_some(wait);
        self.get(&format!("{}{}", mail_path(project)?, query(filter, wait)))
    }

    // Every message of a project, for people.
    pub fn mail_all(&self, project: &str, filter: &MailFilter) -> Result<Vec<Message>> {
        self.get(&format!(
            "{}/all{}",
            mail_path(project)?,
            query(filter, None)
        ))
    }

    pub fn mail_send(&self, project: &str, message: &NewMessage) -> Result<Message> {
        self.send("POST", &mail_path(project)?, message)
    }

    pub fn mail_read(&self, project: &str, id: i64) -> Result<OpenedMail> {
        self.send(
            "POST",
            &format!("{}/{id}/read", mail_path(project)?),
            &json!({}),
        )
    }

    pub fn mail_reply(&self, project: &str, id: i64, body: &str, to: &[String]) -> Result<Message> {
        self.send(
            "POST",
            &format!("{}/{id}/reply", mail_path(project)?),
            &json!({"body": body, "to": to}),
        )
    }

    pub fn mail_done(&self, project: &str, id: i64, passed: bool, note: &str) -> Result<Message> {
        self.send(
            "POST",
            &format!("{}/{id}/done", mail_path(project)?),
            &json!({"passed": passed, "note": note}),
        )
    }

    pub fn mail_unread(&self, project: &str) -> Result<i64> {
        #[derive(Deserialize)]
        struct Unread {
            unread: i64,
        }
        self.get::<Unread>(&format!("{}/unread", mail_path(project)?))
            .map(|u| u.unread)
    }

    // Says which messages reached this shell, and by which route.
    pub fn mail_delivered(&self, project: &str, ids: &[i64], via: &str) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let _: serde_json::Value = self.send(
            "POST",
            &format!("{}/delivered", mail_path(project)?),
            &json!({"ids": ids, "via": via}),
        )?;
        Ok(())
    }

    pub fn rooms(&self, project: &str, deleted: bool) -> Result<Vec<Room>> {
        self.get(&format!(
            "{}/rooms?deleted={deleted}",
            scope_path(Some(project))?
        ))
    }

    pub fn open_room(&self, project: &str, room: &NewRoom) -> Result<Room> {
        self.send(
            "POST",
            &format!("{}/rooms", scope_path(Some(project))?),
            room,
        )
    }

    pub fn room(&self, project: &str, room: &str) -> Result<Room> {
        self.get(&room_path(project, room)?)
    }

    // close, archive, reopen or restore.
    pub fn room_action(&self, project: &str, room: &str, action: &str) -> Result<Room> {
        self.send(
            "POST",
            &format!("{}/{action}", room_path(project, room)?),
            &json!({}),
        )
    }

    pub fn delete_room(&self, project: &str, room: &str, confirm: &str) -> Result<Room> {
        self.call(
            "DELETE",
            &format!("{}?confirm={}", room_path(project, room)?, encode(confirm)),
            None,
        )
    }

    pub fn add_room_member(
        &self,
        project: &str,
        room: &str,
        member: &str,
        role: &str,
    ) -> Result<Room> {
        self.send(
            "POST",
            &format!("{}/members", room_path(project, room)?),
            &json!({"member": member, "role": role}),
        )
    }

    pub fn remove_room_member(&self, project: &str, room: &str, member: &str) -> Result<Room> {
        self.call(
            "DELETE",
            &format!("{}/members/{}", room_path(project, room)?, encode(member)),
            None,
        )
    }

    pub fn hand_room_lead(
        &self,
        project: &str,
        room: &str,
        member: &str,
        keep: bool,
    ) -> Result<Room> {
        self.send(
            "POST",
            &format!("{}/lead", room_path(project, room)?),
            &json!({"member": member, "keep": keep}),
        )
    }

    // Sets the room's limit on agent replies in a row; None is the default.
    pub fn set_room_hops(&self, project: &str, room: &str, hops: Option<i64>) -> Result<Room> {
        self.send(
            "PUT",
            &format!("{}/hops", room_path(project, room)?),
            &json!({ "hops": hops }),
        )
    }

    pub fn channels(&self, project: &str, room: &str) -> Result<Vec<Channel>> {
        self.get(&format!("{}/channels", room_path(project, room)?))
    }

    pub fn create_channel(
        &self,
        project: &str,
        room: &str,
        name: &str,
        topic: &str,
        members: &[String],
        people_only: bool,
    ) -> Result<Channel> {
        self.send(
            "POST",
            &format!("{}/channels", room_path(project, room)?),
            &json!({"name": name, "topic": topic, "members": members, "people_only": people_only}),
        )
    }

    // join or leave, for this shell or, by a lead, for a member.
    pub fn channel_action(
        &self,
        project: &str,
        room: &str,
        channel: &str,
        action: &str,
        member: Option<&str>,
    ) -> Result<Channel> {
        crate::server::db::check_room_name(channel, "channel")?;
        self.send(
            "POST",
            &format!("{}/channels/{channel}/{action}", room_path(project, room)?),
            &json!({"member": member}),
        )
    }

    pub fn channel_mail(
        &self,
        project: &str,
        room: &str,
        channel: &str,
        filter: &MailFilter,
    ) -> Result<Vec<Message>> {
        crate::server::db::check_room_name(channel, "channel")?;
        self.get(&format!(
            "{}/channels/{channel}{}",
            room_path(project, room)?,
            query(filter, None)
        ))
    }

    pub fn agent_names(&self, project: &str) -> Result<Vec<AgentName>> {
        self.get(&format!("{}/agents", scope_path(Some(project))?))
    }

    // This shell's agent session takes a name in the project, or in one
    // room of it alone.
    pub fn name_agent(&self, project: &str, name: &str, room: Option<&str>) -> Result<AgentName> {
        crate::server::actor::check_agent_name(name)?;
        if let Some(room) = room {
            crate::server::db::check_room_name(room, "room")?;
        }
        let body = match room {
            Some(room) => json!({"room": room}),
            None => json!({}),
        };
        self.send(
            "PUT",
            &format!("{}/agents/{name}", scope_path(Some(project))?),
            &body,
        )
    }

    pub fn allow_agent_rooms(&self, project: &str, name: &str, allow: bool) -> Result<AgentName> {
        crate::server::actor::check_agent_name(name)?;
        self.send(
            "POST",
            &format!("{}/agents/{name}/rooms", scope_path(Some(project))?),
            &json!({"allow": allow}),
        )
    }

    pub fn set_agent_wake(
        &self,
        project: &str,
        name: &str,
        wake: &str,
        block: Option<&str>,
    ) -> Result<AgentName> {
        crate::server::actor::check_agent_name(name)?;
        self.send(
            "PUT",
            &format!("{}/agents/{name}/wake", scope_path(Some(project))?),
            &json!({"wake": wake, "block": block}),
        )
    }

    // This shell's agent session says what it is doing.
    // `folder` is where the session works, so a runner can resume it there.
    // A report with a number does not replace one with a higher number.
    pub fn set_agent_state(
        &self,
        state: &str,
        note: Option<&str>,
        folder: Option<&str>,
        order: Option<i64>,
    ) -> Result<()> {
        let _: serde_json::Value = self.send(
            "POST",
            "/agents/state",
            &json!({"state": state, "note": note, "folder": folder, "order": order}),
        )?;
        Ok(())
    }
    // A room's captain's log; `all` adds the closed, superseded and struck
    // entries.
    pub fn room_log(&self, project: &str, room: &str, all: bool) -> Result<RoomLog> {
        let all = if all { "?all=true" } else { "" };
        self.get(&format!("{}/log{all}", room_path(project, room)?))
    }

    // The logs of the rooms this shell's agent leads.
    pub fn led_room_logs(&self, project: &str) -> Result<Vec<RoomLog>> {
        self.get(&format!("{}/log/mine", scope_path(Some(project))?))
    }

    pub fn add_log_entry(
        &self,
        project: &str,
        room: &str,
        entry: &NewLogEntry,
    ) -> Result<LogEntry> {
        self.send("POST", &format!("{}/log", room_path(project, room)?), entry)
    }

    // One summary folds the named entries of the room.
    pub fn summarize_log(
        &self,
        project: &str,
        room: &str,
        replaces: &[i64],
        text: &str,
    ) -> Result<LogEntry> {
        self.send(
            "POST",
            &format!("{}/log/summarize", room_path(project, room)?),
            &json!({"replaces": replaces, "text": text}),
        )
    }

    // close, strike, pin, unpin or confirm one entry; `note` is how an open
    // item ended or why an entry is struck.
    pub fn log_entry_action(
        &self,
        project: &str,
        id: i64,
        action: &str,
        note: &str,
    ) -> Result<LogEntry> {
        self.send(
            "POST",
            &format!("{}/log/{id}/{action}", scope_path(Some(project))?),
            &json!({ "note": note }),
        )
    }

    // A new entry replaces the old one.
    pub fn supersede_log_entry(
        &self,
        project: &str,
        id: i64,
        entry: &NewLogEntry,
    ) -> Result<LogEntry> {
        self.send(
            "POST",
            &format!("{}/log/{id}/supersede", scope_path(Some(project))?),
            entry,
        )
    }
}
