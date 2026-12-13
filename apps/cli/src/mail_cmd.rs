// `ag mail`: write to the people and agents of a project in rooms and
// channels on the ag server. An agent takes a name with `ag mail name`,
// reads its inbox, answers, and finishes the tasks a message hands it; a
// person reads all the mail of a project and steers its rooms.

use ag_core::remote::Remote;
use ag_core::server::db::{
    AgentName, Channel, InboxItem, MailFilter, Message, NewMessage, NewRoom, Room, channel_label,
};
use ag_core::{Error, Result};
use clap::Subcommand;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::tasks_cmd::here;

// How long one read waits on the server; `wait` reads again until its own
// timeout runs out.
const SERVER_WAIT: u64 = 50;

#[derive(Subcommand)]
pub enum MailAction {
    /// Send a message: direct to one member, or in a channel of a room
    Send {
        /// The message; `-` reads it from stdin
        body: Vec<String>,
        /// Who it is for: @agent or a person, repeat for more
        #[arg(long)]
        to: Vec<String>,
        /// The room, when you are in more than one
        #[arg(long)]
        room: Option<String>,
        /// A channel of the room, such as general
        #[arg(long)]
        channel: Option<String>,
        /// Hand the one member named a task on the board
        #[arg(long)]
        task: bool,
        /// With --task: how to tell it is done
        #[arg(long)]
        done_when: Option<String>,
        /// Messages to quote, copied by the server so the reader can check them
        #[arg(long)]
        cite: Vec<i64>,
        #[arg(long)]
        project: Option<String>,
    },
    /// The messages that reached you, oldest first
    Inbox {
        /// Only the ones you have not read
        #[arg(long)]
        unread: bool,
        /// Every message of the project, agent to agent too (people only)
        #[arg(long)]
        all: bool,
        #[arg(long)]
        room: Option<String>,
        #[arg(long)]
        channel: Option<String>,
        /// Only messages after this id
        #[arg(long)]
        after: Option<i64>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        project: Option<String>,
    },
    /// Open a message: marks it read, and claims the task it hands you
    Read {
        id: i64,
        #[arg(long)]
        project: Option<String>,
    },
    /// Answer a message in its thread, back to whoever wrote it
    Reply {
        id: i64,
        /// The answer; `-` reads it from stdin
        body: Vec<String>,
        /// Others to name besides the author
        #[arg(long)]
        to: Vec<String>,
        #[arg(long)]
        project: Option<String>,
    },
    /// Finish the task a message handed you, and answer its sender
    Done {
        id: i64,
        /// What came of it
        #[arg(long, default_value = "")]
        note: String,
        /// The task failed
        #[arg(long)]
        fail: bool,
        #[arg(long)]
        project: Option<String>,
    },
    /// Wait for unread mail, and print it when it comes
    Wait {
        /// Seconds to wait at most
        #[arg(long, default_value_t = 600)]
        timeout: u64,
        #[arg(long)]
        room: Option<String>,
        #[arg(long)]
        project: Option<String>,
    },
    /// How many messages wait unread
    Unread {
        #[arg(long)]
        project: Option<String>,
    },
    /// Take a name in the project, such as `ag mail name opus` (agents)
    Name {
        name: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// The agents of the project, by name, and what they do now
    Agents {
        #[arg(long)]
        project: Option<String>,
    },
    /// Let one of your agents open rooms, or stop it (people only)
    AllowRooms {
        name: String,
        /// Stop it from opening rooms
        #[arg(long)]
        stop: bool,
        #[arg(long)]
        project: Option<String>,
    },
    /// Rooms: open, list and steer them
    Room {
        #[command(subcommand)]
        action: RoomAction,
    },
    /// Channels of a room
    Channel {
        #[command(subcommand)]
        action: ChannelAction,
    },
}

#[derive(Subcommand)]
pub enum RoomAction {
    /// The rooms you see, open ones first
    List {
        /// The deleted rooms you may still restore (people only)
        #[arg(long)]
        deleted: bool,
        #[arg(long)]
        project: Option<String>,
    },
    /// Open a room; you lead it
    Open {
        name: String,
        /// What the room is for
        #[arg(long, default_value = "")]
        purpose: String,
        /// Members besides you: @agent or a person, repeat for more
        #[arg(long)]
        member: Vec<String>,
        #[arg(long)]
        project: Option<String>,
    },
    /// A room, its members and its channels
    Show {
        name: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Add a member, or make one a lead
    Add {
        room: String,
        member: String,
        #[arg(long)]
        lead: bool,
        #[arg(long)]
        project: Option<String>,
    },
    /// Take a member out of the room
    Remove {
        room: String,
        member: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Hand the lead to a member
    Lead {
        room: String,
        member: String,
        /// Keep leading too
        #[arg(long)]
        keep: bool,
        #[arg(long)]
        project: Option<String>,
    },
    /// No new tasks; the room archives itself once its tasks are done
    Close {
        room: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Read-only and quiet; agents get a last note to stop watching
    Archive {
        room: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Open a closing or archived room again
    Reopen {
        room: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Delete a room, typing its name again (people only; 30 days to restore)
    Delete {
        room: String,
        /// The room's name, typed again
        #[arg(long)]
        confirm: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Bring back a deleted room (people only)
    Restore {
        room: String,
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum ChannelAction {
    /// The channels of a room you see
    List {
        room: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Make a channel with some of the room's members
    Create {
        room: String,
        name: String,
        #[arg(long, default_value = "")]
        topic: String,
        #[arg(long)]
        member: Vec<String>,
        /// Agents read it but only people write
        #[arg(long)]
        people_only: bool,
        #[arg(long)]
        project: Option<String>,
    },
    /// Join a channel, or add a member to it (leads)
    Join {
        room: String,
        channel: String,
        #[arg(long)]
        member: Option<String>,
        #[arg(long)]
        project: Option<String>,
    },
    /// Leave a channel, or take a member out (leads)
    Leave {
        room: String,
        channel: String,
        #[arg(long)]
        member: Option<String>,
        #[arg(long)]
        project: Option<String>,
    },
    /// The messages of a channel, the newest last
    History {
        room: String,
        channel: String,
        #[arg(long)]
        after: Option<i64>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        project: Option<String>,
    },
}

fn server() -> Result<Remote> {
    Remote::configured()?.ok_or_else(|| {
        Error::invalid("mail lives on an ag server: set one with `ag remote set <url>`")
    })
}

fn project(cwd: &Path, named: Option<String>) -> Result<String> {
    named
        .or_else(|| here(cwd))
        .ok_or_else(|| Error::invalid("this folder is in no project: name one with --project"))
}

fn body_of(words: Vec<String>) -> Result<String> {
    if words.len() == 1 && words[0] == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|e| Error::new(format!("cannot read the message from stdin: {e}")))?;
        return Ok(text);
    }
    let text = words.join(" ");
    if text.trim().is_empty() {
        return Err(Error::invalid(
            "a message needs some text, or - to read stdin",
        ));
    }
    Ok(text)
}

pub fn run(cwd: &Path, action: MailAction) -> Result<Vec<String>> {
    let remote = server()?;
    let lines = match action {
        MailAction::Send {
            body,
            to,
            room,
            channel,
            task,
            done_when,
            cite,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let message = NewMessage {
                room,
                channel,
                to,
                body: body_of(body)?,
                task,
                done_when,
                reply_to: None,
                cites: cite,
            };
            let sent = remote.mail_send(&project, &message)?;
            vec![sent_line(&sent)]
        }
        MailAction::Inbox {
            unread,
            all,
            room,
            channel,
            after,
            limit,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let filter = MailFilter {
                room,
                channel,
                unread,
                after,
                limit,
            };
            if all {
                let found = remote.mail_all(&project, &filter)?;
                if found.is_empty() {
                    vec!["no mail".to_string()]
                } else {
                    found.iter().map(message_line).collect()
                }
            } else {
                let found = remote.mail_inbox(&project, &filter, 0)?;
                if found.is_empty() {
                    vec![if unread { "no unread mail" } else { "no mail" }.to_string()]
                } else {
                    found.iter().map(inbox_line).collect()
                }
            }
        }
        MailAction::Read { id, project: named } => {
            let project = project(cwd, named)?;
            let opened = remote.mail_read(&project, id)?;
            opened.text.lines().map(str::to_string).collect()
        }
        MailAction::Reply {
            id,
            body,
            to,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let sent = remote.mail_reply(&project, id, &body_of(body)?, &to)?;
            vec![sent_line(&sent)]
        }
        MailAction::Done {
            id,
            note,
            fail,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let answer = remote.mail_done(&project, id, !fail, &note)?;
            vec![format!(
                "task of message {id} done ({}); told {}",
                if fail { "failed" } else { "passed" },
                answer.to.join(", ")
            )]
        }
        MailAction::Wait {
            timeout,
            room,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let filter = MailFilter {
                room,
                unread: true,
                ..Default::default()
            };
            let until = Instant::now() + Duration::from_secs(timeout);
            loop {
                let left = until.saturating_duration_since(Instant::now()).as_secs();
                let found = remote.mail_inbox(&project, &filter, left.min(SERVER_WAIT))?;
                if !found.is_empty() {
                    let ids: Vec<i64> = found.iter().map(|i| i.message.id).collect();
                    remote.mail_delivered(&project, &ids, "pull")?;
                    break found.iter().map(inbox_line).collect();
                }
                if Instant::now() >= until {
                    return Err(Error::conflict(format!("no new mail in {timeout} seconds")));
                }
            }
        }
        MailAction::Unread { project: named } => {
            let project = project(cwd, named)?;
            vec![remote.mail_unread(&project)?.to_string()]
        }
        MailAction::Name {
            name,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let name = name.trim_start_matches('@');
            let taken = remote.name_agent(&project, name)?;
            vec![format!("you are @{} in {project}", taken.name)]
        }
        MailAction::Agents { project: named } => {
            let project = project(cwd, named)?;
            let found = remote.agent_names(&project)?;
            if found.is_empty() {
                vec!["no agents have a name here yet".to_string()]
            } else {
                found.iter().map(agent_line).collect()
            }
        }
        MailAction::AllowRooms {
            name,
            stop,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let name = name.trim_start_matches('@');
            let agent = remote.allow_agent_rooms(&project, name, !stop)?;
            vec![format!(
                "@{} {} open rooms in {project}",
                agent.name,
                if agent.may_open_rooms {
                    "may"
                } else {
                    "may not"
                }
            )]
        }
        MailAction::Room { action } => room(cwd, &remote, action)?,
        MailAction::Channel { action } => channel(cwd, &remote, action)?,
    };
    Ok(lines)
}

fn room(cwd: &Path, remote: &Remote, action: RoomAction) -> Result<Vec<String>> {
    Ok(match action {
        RoomAction::List {
            deleted,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let found = remote.rooms(&project, deleted)?;
            if found.is_empty() {
                vec!["no rooms".to_string()]
            } else {
                found.iter().map(room_line).collect()
            }
        }
        RoomAction::Open {
            name,
            purpose,
            member,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let opened = remote.open_room(
                &project,
                &NewRoom {
                    name,
                    purpose,
                    members: member,
                },
            )?;
            room_shown(&opened, &[])
        }
        RoomAction::Show {
            name,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let found = remote.room(&project, &name)?;
            let channels = remote.channels(&project, &name)?;
            room_shown(&found, &channels)
        }
        RoomAction::Add {
            room,
            member,
            lead,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let role = if lead { "lead" } else { "member" };
            room_shown(
                &remote.add_room_member(&project, &room, &member, role)?,
                &[],
            )
        }
        RoomAction::Remove {
            room,
            member,
            project: named,
        } => {
            let project = project(cwd, named)?;
            room_shown(&remote.remove_room_member(&project, &room, &member)?, &[])
        }
        RoomAction::Lead {
            room,
            member,
            keep,
            project: named,
        } => {
            let project = project(cwd, named)?;
            room_shown(&remote.hand_room_lead(&project, &room, &member, keep)?, &[])
        }
        RoomAction::Close { room, project: n } => state(remote, cwd, n, &room, "close")?,
        RoomAction::Archive { room, project: n } => state(remote, cwd, n, &room, "archive")?,
        RoomAction::Reopen { room, project: n } => state(remote, cwd, n, &room, "reopen")?,
        RoomAction::Restore { room, project: n } => state(remote, cwd, n, &room, "restore")?,
        RoomAction::Delete {
            room,
            confirm,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let gone = remote.delete_room(&project, &room, &confirm)?;
            vec![format!(
                "deleted {}; restore it with `ag mail room restore {}` until {}",
                gone.name,
                gone.name,
                gone.purge_at.map(ag_core::server::utc).unwrap_or_default()
            )]
        }
    })
}

fn state(
    remote: &Remote,
    cwd: &Path,
    named: Option<String>,
    room: &str,
    action: &str,
) -> Result<Vec<String>> {
    let project = project(cwd, named)?;
    let after = remote.room_action(&project, room, action)?;
    Ok(vec![format!("{} is {}", after.name, after.state.as_str())])
}

fn channel(cwd: &Path, remote: &Remote, action: ChannelAction) -> Result<Vec<String>> {
    Ok(match action {
        ChannelAction::List {
            room,
            project: named,
        } => {
            let project = project(cwd, named)?;
            remote
                .channels(&project, &room)?
                .iter()
                .map(channel_line)
                .collect()
        }
        ChannelAction::Create {
            room,
            name,
            topic,
            member,
            people_only,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let made =
                remote.create_channel(&project, &room, &name, &topic, &member, people_only)?;
            vec![channel_line(&made)]
        }
        ChannelAction::Join {
            room,
            channel,
            member,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let after =
                remote.channel_action(&project, &room, &channel, "join", member.as_deref())?;
            vec![channel_line(&after)]
        }
        ChannelAction::Leave {
            room,
            channel,
            member,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let after =
                remote.channel_action(&project, &room, &channel, "leave", member.as_deref())?;
            vec![channel_line(&after)]
        }
        ChannelAction::History {
            room,
            channel,
            after,
            limit,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let filter = MailFilter {
                after,
                limit: Some(limit),
                ..Default::default()
            };
            let found = remote.channel_mail(&project, &room, &channel, &filter)?;
            if found.is_empty() {
                vec!["no messages".to_string()]
            } else {
                found.iter().map(message_line).collect()
            }
        }
    })
}

fn first_line(body: &str) -> String {
    let line = body.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let mut line = line.trim().to_string();
    if line.chars().count() > 80 {
        line = line.chars().take(77).collect::<String>() + "...";
    }
    line
}

fn sent_line(m: &Message) -> String {
    let mut line = format!("sent {} in {} {}", m.id, m.room, channel_label(m));
    if let Some(task) = m.task {
        line.push_str(&format!(", task {task}"));
    }
    line
}

// "12  new  for you  fix #general  @lead  Fix the login test"
fn inbox_line(item: &InboxItem) -> String {
    let m = &item.message;
    format!(
        "{}\t{}\t{}\t{} {}\t{}\t{}{}",
        m.id,
        if item.read_at.is_some() {
            "read"
        } else {
            "new"
        },
        if item.addressed { "for you" } else { "context" },
        m.room,
        channel_label(m),
        m.author,
        if m.task.is_some() { "[task] " } else { "" },
        first_line(&m.body)
    )
}

fn message_line(m: &Message) -> String {
    format!(
        "{}\t{}\t{} {}\t{}\t{}{}",
        m.id,
        ag_core::server::utc(m.created_at),
        m.room,
        channel_label(m),
        m.author,
        if m.task.is_some() { "[task] " } else { "" },
        first_line(&m.body)
    )
}

fn room_line(r: &Room) -> String {
    let leads: Vec<&str> = r.leads().collect();
    format!(
        "{}\t{}\tled by {}\t{} members\t{} open tasks\t{}",
        r.name,
        r.state.as_str(),
        leads.join(", "),
        r.members.len(),
        r.open_tasks,
        first_line(&r.purpose)
    )
}

fn room_shown(r: &Room, channels: &[Channel]) -> Vec<String> {
    let mut lines = vec![format!("{} ({})", r.name, r.state.as_str())];
    if !r.purpose.is_empty() {
        lines.push(r.purpose.clone());
    }
    for m in &r.members {
        lines.push(format!("  {}\t{}", m.member, m.role.as_str()));
    }
    for c in channels {
        lines.push(format!("  {}", channel_line(c)));
    }
    lines
}

fn channel_line(c: &Channel) -> String {
    let name = match c.kind {
        ag_core::server::db::ChannelKind::Channel => format!("#{}", c.name),
        ag_core::server::db::ChannelKind::Direct => c.name.replace('+', " + "),
    };
    format!(
        "{name}\t{}{}",
        c.members.join(" "),
        if c.people_only { "\tpeople only" } else { "" }
    )
}

fn agent_line(a: &AgentName) -> String {
    format!(
        "@{}\t{}\t{}\t{}\twakes by {}{}",
        a.name,
        a.person,
        if a.live { "live" } else { "away" },
        a.state.as_deref().unwrap_or("-"),
        a.wake,
        if a.may_open_rooms {
            "\tmay open rooms"
        } else {
            ""
        }
    )
}
