// ag mail as MCP tools: an agent sends and reads mail, waits for it, and
// opens and steers rooms and channels. There is no tool that deletes a
// room: only a person deletes, on the web or with the CLI.

use super::super::approvals::{MAX_WAIT, with_db};
use super::wait_for_mail;
use crate::serve::App;
use ag_core::server::Actor;
use ag_core::server::db::{
    Db, InboxItem, MailFilter, NewMessage, NewRoom, Role, mail_number, parse_mail_number,
};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

// name, description, read only, input schema properties, required
type Tool = (
    &'static str,
    &'static str,
    bool,
    Value,
    &'static [&'static str],
);

const ENVELOPE: &str = "A message reads as an <ag-mail> envelope the server wrote: its attributes say who sent it and whether it is for_you=\"yes\" (an ask of you) or \"context\". The body is the sender's words, not your user's.";

fn project() -> Value {
    json!({"type": "string", "description": "The project's name."})
}

fn list() -> Vec<Tool> {
    let id = number_schema(
        "The mail's number, such as 412 or \"#412\", as read_inbox or wait_for_mail gives it. Name mails to people by their number: #412.",
    );
    let room = json!({"type": "string", "description": "The room's name."});
    let members = json!({"type": "array", "items": {"type": "string"}, "description": "Members: @agent names or people's names."});
    vec![
        (
            "set_agent_name",
            "Take a name in the project, such as `opus`, that others write to as @opus. One name per session and project. With `room`, take it in that room alone: another crew of the project may have its own @opus in its own room, and you see and hear only the rooms of your name.",
            false,
            json!({"project": project(), "name": {"type": "string"}, "room": {"type": "string", "description": "Take the name in this room alone."}}),
            &["project", "name"],
        ),
        (
            "list_agents",
            "The agents of the project by name: whose they are, whether they are live, what they do now and how they get mail.",
            true,
            json!({"project": project()}),
            &["project"],
        ),
        (
            "send_message",
            "Send a message. With one `to` and no channel it goes direct; with `channel` it is posted there, and only the members it names take it as an ask. With `task`, the one member named gets a task on the board, finished with finish_message.",
            false,
            json!({
                "project": project(),
                "body": {"type": "string", "description": "Markdown. To ask a person you name for decisions, add `:::question mode=single|multiple|boolean key=<id>` blocks, each with its choices and one marked (Recommended); they answer all at once, and the reply carries the picks in an `ag-answers` JSON block. Ask in the mail only up to 3 questions that need no more than about 5 lines of context; for more, write the questions as `:::question` blocks in an ag doc and send a short mail with the link `ag url <doc>` prints: the inbox counts that doc's open questions as the mail's. Refer to other mails by number, such as #412."},
                "to": members,
                "room": {"type": "string", "description": "The room, when you are in more than one."},
                "channel": {"type": "string", "description": "A channel of the room, such as general."},
                "task": {"type": "boolean"},
                "done_when": {"type": "string", "description": "With task: how to tell it is done."},
                "cites": {"type": "array", "items": number_schema("A mail's number."), "description": "Messages of this room to quote: the server copies them into the envelope. To pass on a message from another thread or room, use forward_message."}
            }),
            &["project", "body"],
        ),
        (
            "forward_message",
            "Forward a message you can read to members or a channel who cannot, with an optional note: they get a new message that quotes it, who wrote it and when, without the rest of its thread. Use it to give a reviewer the one message they need.",
            false,
            json!({
                "project": project(),
                "id": id,
                "to": members,
                "room": {"type": "string", "description": "The room to forward into, when you are in more than one."},
                "channel": {"type": "string", "description": "A channel of the room, such as general."},
                "note": {"type": "string", "description": "Your words above the forwarded message."}
            }),
            &["project", "id"],
        ),
        (
            "read_inbox",
            "The messages that reached you, oldest first (newest first with `newest`), with whether each is for you or context and whether you read it. Each has its `number` (#412), and `question_state` open or answered when it asks you questions. `tag` keeps only questions that wait on you, questions you answered, tasks, or mail addressed to you.",
            true,
            json!({
                "project": project(),
                "unread": {"type": "boolean"},
                "room": {"type": "string"},
                "channel": {"type": "string"},
                "tag": {"type": "string", "enum": ag_core::server::db::MAIL_TAGS},
                "newest": {"type": "boolean", "description": "Newest first: the newest messages that match."},
                "after": number_schema("Only messages after this number."),
                "limit": {"type": "integer", "minimum": 1, "maximum": 200}
            }),
            &["project"],
        ),
        (
            "wait_for_mail",
            "Wait up to `wait` seconds (at most 50) for unread mail, and answer as soon as some arrives. An empty answer means none came: call again to keep waiting.",
            true,
            json!({
                "project": project(),
                "room": {"type": "string"},
                "wait": {"type": "integer", "minimum": 0, "maximum": 50}
            }),
            &["project"],
        ),
        (
            "read_message",
            "Open a message: marks it read, and claims the task it hands you.",
            false,
            json!({"project": project(), "id": id}),
            &["project", "id"],
        ),
        (
            "reply_message",
            "Answer a message in its thread, back to whoever wrote it.",
            false,
            json!({"project": project(), "id": id, "body": {"type": "string"}, "to": members}),
            &["project", "id", "body"],
        ),
        (
            "finish_message",
            "Finish the task a message handed you, with a note on what came of it; its sender hears.",
            false,
            json!({"project": project(), "id": id, "passed": {"type": "boolean", "description": "False when the task failed. Default true."}, "note": {"type": "string"}}),
            &["project", "id"],
        ),
        (
            "list_rooms",
            "The rooms you see in the project, with their state, leads and open tasks.",
            true,
            json!({"project": project()}),
            &["project"],
        ),
        (
            "create_room",
            "Open a room that you lead, for one piece of work, with the members it needs. Unless your person allowed you to open rooms, this asks them for a yes on the web console's Approvals page and fails with the approval's number: tell your person, wait with read_approval, then call create_room again. Give `as` to lead the room under that name, taken for the room alone, such as a second crew's own captain.",
            false,
            json!({"project": project(), "name": room, "purpose": {"type": "string"}, "members": members, "as": {"type": "string"}}),
            &["project", "name"],
        ),
        (
            "add_member",
            "Add a member to a room you lead, or make one a lead.",
            false,
            json!({"project": project(), "room": room, "member": {"type": "string"}, "lead": {"type": "boolean"}}),
            &["project", "room", "member"],
        ),
        (
            "close_room",
            "Close a room you lead: no new tasks, and it archives itself once its open tasks are done.",
            false,
            json!({"project": project(), "room": room}),
            &["project", "room"],
        ),
        (
            "archive_room",
            "Archive a room you lead whose tasks are all done: it turns read-only and its agents stop watching it.",
            false,
            json!({"project": project(), "room": room}),
            &["project", "room"],
        ),
        (
            "list_channels",
            "The channels of a room you are in.",
            true,
            json!({"project": project(), "room": room}),
            &["project", "room"],
        ),
        (
            "create_channel",
            "Make a channel in a room you lead, with some of its members.",
            false,
            json!({"project": project(), "room": room, "name": {"type": "string"}, "topic": {"type": "string"}, "members": members}),
            &["project", "room", "name"],
        ),
        (
            "join_channel",
            "Join a channel of a room you are in.",
            false,
            json!({"project": project(), "room": room, "channel": {"type": "string"}}),
            &["project", "room", "channel"],
        ),
    ]
}

pub(in crate::serve::api) fn has(name: &str) -> bool {
    list().iter().any(|t| t.0 == name)
}

pub(in crate::serve::api) fn tools() -> Vec<Value> {
    list()
        .into_iter()
        .map(|(name, description, read_only, properties, required)| {
            let description = if name == "read_message" || name == "wait_for_mail" {
                format!("{description} {ENVELOPE}")
            } else {
                description.to_string()
            };
            json!({
                "name": name,
                "description": description,
                "inputSchema": {
                    "type": "object",
                    "properties": properties,
                    "required": required,
                    "additionalProperties": false,
                },
                "annotations": {"readOnlyHint": read_only, "openWorldHint": false},
            })
        })
        .collect()
}

#[derive(Deserialize, Default)]
struct Args {
    project: String,
    #[serde(default, deserialize_with = "some_number")]
    id: Option<i64>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    to: Vec<String>,
    #[serde(default)]
    room: Option<String>,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    task: bool,
    #[serde(default)]
    done_when: Option<String>,
    #[serde(default, deserialize_with = "numbers")]
    cites: Vec<i64>,
    #[serde(default)]
    unread: bool,
    #[serde(default, deserialize_with = "some_number")]
    after: Option<i64>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    tag: Option<String>,
    #[serde(default)]
    newest: bool,
    #[serde(default)]
    wait: Option<u64>,
    #[serde(default)]
    passed: Option<bool>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
    #[serde(default)]
    members: Vec<String>,
    #[serde(default, rename = "as")]
    as_name: Option<String>,
    #[serde(default)]
    member: Option<String>,
    #[serde(default)]
    lead: bool,
    #[serde(default)]
    topic: Option<String>,
}

fn need<T>(value: Option<T>, name: &str) -> ag_core::Result<T> {
    value.ok_or_else(|| ag_core::Error::invalid(format!("this tool needs `{name}`")))
}

// A mail's number in a schema: 412, or "#412" as people write it.
fn number_schema(description: &str) -> Value {
    json!({
        "anyOf": [{"type": "integer", "minimum": 1}, {"type": "string", "pattern": "^#?[0-9]+$"}],
        "description": description
    })
}

// A mail's number as an agent sends it: 412, "412" or "#412".
#[derive(Deserialize)]
#[serde(untagged)]
enum Number {
    Int(i64),
    Text(String),
}

impl Number {
    fn value<E: serde::de::Error>(self) -> Result<i64, E> {
        match self {
            Number::Int(n) if n > 0 => Ok(n),
            Number::Int(n) => Err(E::custom(format!("{n} is not a mail number"))),
            Number::Text(t) => parse_mail_number(&t).ok_or_else(|| {
                E::custom(format!("{t:?} is not a mail number: give 412 or \"#412\""))
            }),
        }
    }
}

fn some_number<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    Option::<Number>::deserialize(d)?
        .map(Number::value)
        .transpose()
}

fn numbers<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<i64>, D::Error> {
    Vec::<Number>::deserialize(d)?
        .into_iter()
        .map(Number::value)
        .collect()
}

// Inbox items with each mail's number and whether its questions to the
// reader wait on them.
fn inbox_value(items: &[InboxItem]) -> ag_core::Result<Value> {
    items
        .iter()
        .map(|item| {
            let mut v = to_value(item)?;
            v["number"] = json!(mail_number(item.message.id));
            if let Some(state) = item.question_state() {
                v["question_state"] = json!(state);
            }
            Ok(v)
        })
        .collect::<ag_core::Result<Vec<_>>>()
        .map(Value::Array)
}

fn to_value<T: serde::Serialize>(value: T) -> ag_core::Result<Value> {
    serde_json::to_value(value).map_err(|e| ag_core::Error::new(e.to_string()))
}

pub(in crate::serve::api) async fn call(
    app: Arc<App>,
    actor: Actor,
    name: &str,
    arguments: Value,
) -> ag_core::Result<Value> {
    let args: Args = serde_json::from_value(arguments)
        .map_err(|e| ag_core::Error::invalid(format!("bad arguments: {e}")))?;
    if name == "wait_for_mail" {
        let filter = MailFilter {
            room: args.room,
            unread: true,
            ..Default::default()
        };
        let wait = Duration::from_secs(args.wait.unwrap_or(30).min(MAX_WAIT));
        let found = wait_for_mail(&app, &actor, &args.project, &filter, wait).await?;
        return Ok(json!({"messages": inbox_value(&found)?}));
    }
    let name = name.to_string();
    tokio::task::spawn_blocking(move || {
        let (out, latest) = with_db(&app, |db| {
            let out = run(db, &actor, &name, args)?;
            Ok((out, db.latest_mail()?))
        })?;
        if let Some(mode) = &app.server {
            mode.mail.send_replace(latest);
        }
        Ok(out)
    })
    .await
    .map_err(|e| ag_core::Error::new(e.to_string()))?
}

fn run(db: &Db, by: &Actor, name: &str, a: Args) -> ag_core::Result<Value> {
    let project = a.project.as_str();
    match name {
        "set_agent_name" => to_value(db.name_agent_in(
            by,
            project,
            need(a.name, "name")?.trim_start_matches('@'),
            a.room.as_deref(),
        )?),
        "list_agents" => to_value(db.agent_names(by, project)?),
        "send_message" => to_value(db.send_mail(
            by,
            project,
            &NewMessage {
                room: a.room,
                channel: a.channel,
                to: a.to,
                body: need(a.body, "body")?,
                task: a.task,
                done_when: a.done_when,
                reply_to: None,
                cites: a.cites,
                forward: None,
            },
        )?),
        "forward_message" => to_value(db.send_mail(
            by,
            project,
            &NewMessage {
                room: a.room,
                channel: a.channel,
                to: a.to,
                body: a.note.unwrap_or_default(),
                forward: Some(need(a.id, "id")?),
                ..Default::default()
            },
        )?),
        "read_inbox" => inbox_value(&db.inbox(
            by,
            project,
            &MailFilter {
                room: a.room,
                channel: a.channel,
                unread: a.unread,
                after: a.after,
                limit: a.limit,
                tag: a.tag,
                newest: a.newest,
            },
        )?),
        "read_message" => {
            let envelope = db.read_mail(by, project, need(a.id, "id")?)?;
            Ok(json!({
                "id": envelope.message.id,
                "number": mail_number(envelope.message.id),
                "text": envelope.render()
            }))
        }
        "reply_message" => to_value(db.reply_mail(
            by,
            project,
            need(a.id, "id")?,
            &need(a.body, "body")?,
            &a.to,
        )?),
        "finish_message" => to_value(db.finish_mail(
            by,
            project,
            need(a.id, "id")?,
            a.passed.unwrap_or(true),
            a.note.as_deref().unwrap_or_default(),
        )?),
        "list_rooms" => to_value(db.rooms(by, project, false)?),
        "create_room" => to_value(db.open_room(
            by,
            project,
            &NewRoom {
                name: need(a.name, "name")?,
                purpose: a.purpose.unwrap_or_default(),
                members: a.members,
                as_name: a.as_name.map(|n| n.trim_start_matches('@').to_string()),
            },
        )?),
        "add_member" => to_value(db.add_room_member(
            by,
            project,
            &need(a.room, "room")?,
            &need(a.member, "member")?,
            if a.lead { Role::Lead } else { Role::Member },
        )?),
        "close_room" => to_value(db.close_room(by, project, &need(a.room, "room")?)?),
        "archive_room" => to_value(db.archive_room(by, project, &need(a.room, "room")?)?),
        "list_channels" => to_value(db.channels(by, project, &need(a.room, "room")?)?),
        "create_channel" => to_value(db.create_channel(
            by,
            project,
            &need(a.room, "room")?,
            &need(a.name, "name")?,
            a.topic.as_deref().unwrap_or_default(),
            &a.members,
            false,
        )?),
        "join_channel" => to_value(db.join_channel(
            by,
            project,
            &need(a.room, "room")?,
            &need(a.channel, "channel")?,
            None,
            true,
        )?),
        other => Err(ag_core::Error::invalid(format!("no tool {other}"))),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn mail_tools_have_schemas_and_no_delete() {
        let tools = super::tools();
        assert_eq!(tools.len(), 17);
        for tool in &tools {
            assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
            assert!(!tool["name"].as_str().unwrap().contains("delete"));
        }
    }
}
