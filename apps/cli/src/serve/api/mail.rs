// ag mail over the API: rooms, channels, agent names and messages of a
// project. An agent waits for mail with `GET /mail?wait=`, or holds
// `GET /mail/stream` open and gets each message as it arrives. Every write
// wakes the waiters through the server's mail watch.

pub(super) mod mcp;

use super::approvals::{MAX_WAIT, with_db};
use super::{blocking, failed, problem, reader, writer};
use crate::serve::{App, Shared, Viewer};
use ag_core::server::Actor;
use ag_core::server::db::{
    Db, InboxItem, MailFilter, NewLogEntry, NewMessage, NewRoom, Role, parse_log_entry_number,
};
use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

const KEEP_ALIVE: Duration = Duration::from_secs(20);

pub(super) fn mount(router: Router<Arc<App>>, at: &dyn Fn(&str) -> String) -> Router<Arc<App>> {
    router
        .route(&at("/p/{project}/mail"), get(inbox).post(send))
        .route(&at("/p/{project}/mail/all"), get(all))
        .route(&at("/p/{project}/mail/unread"), get(unread))
        .route(&at("/p/{project}/mail/stream"), get(stream))
        .route(&at("/p/{project}/mail/delivered"), post(delivered))
        .route(&at("/p/{project}/mail/{id}/{action}"), post(on_message))
        .route(&at("/p/{project}/rooms"), get(rooms).post(open_room))
        .route(
            &at("/p/{project}/rooms/{room}"),
            get(room).delete(delete_room),
        )
        .route(&at("/p/{project}/rooms/{room}/members"), post(add_member))
        .route(
            &at("/p/{project}/rooms/{room}/members/{member}"),
            axum::routing::delete(remove_member),
        )
        .route(&at("/p/{project}/rooms/{room}/lead"), post(hand_lead))
        .route(&at("/p/{project}/rooms/{room}/hops"), put(set_hops))
        .route(
            &at("/p/{project}/rooms/{room}/channels"),
            get(channels).post(create_channel),
        )
        .route(
            &at("/p/{project}/rooms/{room}/channels/{channel}"),
            get(channel_mail),
        )
        .route(
            &at("/p/{project}/rooms/{room}/channels/{channel}/{action}"),
            post(on_channel),
        )
        .route(
            &at("/p/{project}/rooms/{room}/log"),
            get(room_log).post(add_log_entry),
        )
        .route(
            &at("/p/{project}/rooms/{room}/log/summarize"),
            post(summarize_log),
        )
        .route(&at("/p/{project}/log/mine"), get(led_logs))
        .route(&at("/p/{project}/log/{id}/{action}"), post(on_log_entry))
        .route(&at("/p/{project}/rooms/{room}/{action}"), post(on_room))
        .route(&at("/p/{project}/agents"), get(agents))
        .route(&at("/p/{project}/agents/{name}"), put(name_agent))
        .route(&at("/p/{project}/agents/{name}/rooms"), post(allow_rooms))
        .route(&at("/p/{project}/agents/{name}/wake"), put(set_wake))
        .route(&at("/agents/state"), post(set_state))
}

// Runs a write in the database, wakes whoever waits on mail, and answers
// with what it returned.
async fn write<T, F>(app: Arc<App>, actor: Actor, status: StatusCode, work: F) -> Response
where
    T: Serialize + Send + 'static,
    F: FnOnce(&Db, &Actor) -> ag_core::Result<T> + Send + 'static,
{
    blocking(move || {
        let done = with_db(&app, |db| {
            let out = work(db, &actor)?;
            Ok((out, db.latest_mail()?))
        });
        match done {
            Ok((out, latest)) => {
                app.server.mail.send_replace(latest);
                (status, Json(out)).into_response()
            }
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn read<T, F>(app: Arc<App>, actor: Actor, work: F) -> Response
where
    T: Serialize + Send + 'static,
    F: FnOnce(&Db, &Actor) -> ag_core::Result<T> + Send + 'static,
{
    blocking(move || match with_db(&app, |db| work(db, &actor)) {
        Ok(out) => Json(out).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

macro_rules! actor {
    (read $viewer:expr) => {
        match reader($viewer) {
            Ok(actor) => actor,
            Err(response) => return response,
        }
    };
    (write $viewer:expr, $headers:expr) => {
        match writer($viewer, &$headers) {
            Ok(actor) => actor,
            Err(response) => return response,
        }
    };
}

#[derive(Deserialize, Default)]
struct MailQuery {
    #[serde(default)]
    room: Option<String>,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    unread: Option<bool>,
    #[serde(default)]
    after: Option<i64>,
    #[serde(default)]
    limit: Option<usize>,
    // questions, answered, task or for-you.
    #[serde(default)]
    tag: Option<String>,
    // Newest first.
    #[serde(default)]
    newest: Option<bool>,
    // Seconds to wait when nothing matches yet.
    #[serde(default)]
    wait: Option<u64>,
}

impl MailQuery {
    fn filter(&self) -> MailFilter {
        MailFilter {
            room: self.room.clone(),
            channel: self.channel.clone(),
            unread: self.unread.unwrap_or(false),
            after: self.after,
            limit: self.limit,
            tag: self.tag.clone().filter(|t| !t.trim().is_empty()),
            newest: self.newest.unwrap_or(false),
        }
    }
}

// Reads the inbox, and while nothing matches, waits for new mail until
// `wait` runs out, so the database is free between looks.
async fn wait_for_mail(
    app: &Arc<App>,
    actor: &Actor,
    project: &str,
    filter: &MailFilter,
    wait: Duration,
) -> ag_core::Result<Vec<InboxItem>> {
    let mut watch = app.server.mail.subscribe();
    let until = tokio::time::Instant::now() + wait;
    loop {
        let found = {
            let (app, actor, project, filter) = (
                app.clone(),
                actor.clone(),
                project.to_string(),
                filter.clone(),
            );
            tokio::task::spawn_blocking(move || {
                with_db(&app, |db| db.inbox(&actor, &project, &filter))
            })
            .await
            .map_err(|e| ag_core::Error::new(e.to_string()))?
        }?;
        if !found.is_empty() || tokio::time::Instant::now() >= until {
            return Ok(found);
        }
        if tokio::time::timeout_at(until, watch.changed())
            .await
            .is_err()
        {
            // The wait ran out: look once more and answer.
            continue;
        }
    }
}

async fn inbox(
    State(app): Shared,
    viewer: Viewer,
    Path(project): Path<String>,
    Query(q): Query<MailQuery>,
) -> Response {
    let actor = actor!(read viewer);
    let wait = Duration::from_secs(q.wait.unwrap_or(0).min(MAX_WAIT));
    match wait_for_mail(&app, &actor, &project, &q.filter(), wait).await {
        Ok(found) => Json(found).into_response(),
        Err(e) => failed(&app, &e),
    }
}

// Each new message as a server-sent event named `mail`, with the inbox
// item as its data, from `after` on.
async fn stream(
    State(app): Shared,
    viewer: Viewer,
    Path(project): Path<String>,
    Query(q): Query<MailQuery>,
) -> Response {
    let actor = actor!(read viewer);
    let filter = q.filter();
    // Refuse at once what the inbox would refuse.
    let first = {
        let (app, actor, project) = (app.clone(), actor.clone(), project.clone());
        blocking(
            move || match with_db(&app, |db| db.unread_mail(&actor, &project)) {
                Ok(_) => StatusCode::OK.into_response(),
                Err(e) => failed(&app, &e),
            },
        )
        .await
    };
    if first.status() != StatusCode::OK {
        return first;
    }
    let (send, receive) = tokio::sync::mpsc::channel::<Event>(16);
    tokio::spawn(async move {
        let mut after = filter.after.unwrap_or(0);
        loop {
            // The stream walks forward from `after`, so it reads oldest
            // first whatever the address asked.
            let next = MailFilter {
                after: Some(after),
                newest: false,
                ..filter.clone()
            };
            let found =
                match wait_for_mail(&app, &actor, &project, &next, Duration::from_secs(MAX_WAIT))
                    .await
                {
                    Ok(found) => found,
                    Err(_) => break,
                };
            for item in found {
                after = after.max(item.message.id);
                let Ok(event) = Event::default()
                    .event("mail")
                    .id(item.message.id.to_string())
                    .json_data(&item)
                else {
                    continue;
                };
                if send.send(event).await.is_err() {
                    return;
                }
            }
            if send.is_closed() {
                return;
            }
        }
    });
    let events = futures_util::stream::unfold(receive, |mut receive| async move {
        receive
            .recv()
            .await
            .map(|event| (Ok::<_, std::convert::Infallible>(event), receive))
    });
    Sse::new(events)
        .keep_alive(KeepAlive::new().interval(KEEP_ALIVE))
        .into_response()
}

async fn send(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(project): Path<String>,
    Json(input): Json<NewMessage>,
) -> Response {
    let actor = actor!(write viewer, headers);
    let home = app.home.clone();
    let mut input = input;
    write(app, actor, StatusCode::CREATED, move |db, by| {
        input.notes = super::notes::copies(&home, by, &input.body)?;
        db.send_mail(by, &project, &input)
    })
    .await
}

async fn all(
    State(app): Shared,
    viewer: Viewer,
    Path(project): Path<String>,
    Query(q): Query<MailQuery>,
) -> Response {
    let actor = actor!(read viewer);
    let filter = q.filter();
    read(app, actor, move |db, by| db.all_mail(by, &project, &filter)).await
}

#[derive(Serialize)]
struct Unread {
    unread: i64,
}

async fn unread(State(app): Shared, viewer: Viewer, Path(project): Path<String>) -> Response {
    let actor = actor!(read viewer);
    read(app, actor, move |db, by| {
        Ok(Unread {
            unread: db.unread_mail(by, &project)?,
        })
    })
    .await
}

#[derive(Deserialize)]
struct Delivered {
    ids: Vec<i64>,
    via: String,
}

async fn delivered(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(project): Path<String>,
    Json(input): Json<Delivered>,
) -> Response {
    let actor = actor!(write viewer, headers);
    write(app, actor, StatusCode::OK, move |db, by| {
        db.mark_delivered(by, &project, &input.ids, &input.via)?;
        Ok(serde_json::json!({ "delivered": input.ids.len() }))
    })
    .await
}

#[derive(Deserialize, Default)]
struct MessageAction {
    #[serde(default)]
    body: String,
    #[serde(default)]
    to: Vec<String>,
    // For done: whether the task passed.
    #[serde(default)]
    passed: Option<bool>,
    #[serde(default)]
    note: String,
}

#[derive(Serialize)]
struct Opened {
    #[serde(flatten)]
    envelope: ag_core::server::db::Envelope,
    // The envelope as an agent reads it.
    text: String,
}

// read: opens a message for the caller; reply: answers it; done: finishes
// the task it handed the caller.
async fn on_message(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, id, action)): Path<(String, i64, String)>,
    input: Option<Json<MessageAction>>,
) -> Response {
    let actor = actor!(write viewer, headers);
    let input = input.map(|Json(input)| input).unwrap_or_default();
    match action.as_str() {
        "read" => {
            write(app, actor, StatusCode::OK, move |db, by| {
                let envelope = db.read_mail(by, &project, id)?;
                Ok(Opened {
                    text: envelope.render(),
                    envelope,
                })
            })
            .await
        }
        "reply" => {
            let home = app.home.clone();
            write(app, actor, StatusCode::CREATED, move |db, by| {
                let notes = super::notes::copies(&home, by, &input.body)?;
                db.reply_mail_with(by, &project, id, &input.body, &input.to, notes)
            })
            .await
        }
        "done" => {
            write(app, actor, StatusCode::OK, move |db, by| {
                db.finish_mail(by, &project, id, input.passed.unwrap_or(true), &input.note)
            })
            .await
        }
        other => problem(
            StatusCode::NOT_FOUND,
            format!("no message action {other}: use read, reply or done"),
        ),
    }
}

#[derive(Deserialize, Default)]
struct RoomsQuery {
    #[serde(default)]
    deleted: Option<bool>,
}

async fn rooms(
    State(app): Shared,
    viewer: Viewer,
    Path(project): Path<String>,
    Query(q): Query<RoomsQuery>,
) -> Response {
    let actor = actor!(read viewer);
    let deleted = q.deleted.unwrap_or(false);
    read(app, actor, move |db, by| db.rooms(by, &project, deleted)).await
}

async fn open_room(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(project): Path<String>,
    Json(input): Json<NewRoom>,
) -> Response {
    let actor = actor!(write viewer, headers);
    write(app, actor, StatusCode::CREATED, move |db, by| {
        db.open_room(by, &project, &input)
    })
    .await
}

async fn room(
    State(app): Shared,
    viewer: Viewer,
    Path((project, room)): Path<(String, String)>,
) -> Response {
    let actor = actor!(read viewer);
    read(app, actor, move |db, by| db.room(by, &project, &room)).await
}

#[derive(Deserialize, Default)]
struct Confirm {
    #[serde(default)]
    confirm: String,
}

// Only a person deletes a room, with its name typed again as `confirm`.
async fn delete_room(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, room)): Path<(String, String)>,
    Query(q): Query<Confirm>,
) -> Response {
    let actor = actor!(write viewer, headers);
    write(app, actor, StatusCode::OK, move |db, by| {
        db.delete_room(by, &project, &room, &q.confirm)
    })
    .await
}

// close, archive, reopen and restore.
async fn on_room(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, room, action)): Path<(String, String, String)>,
) -> Response {
    let actor = actor!(write viewer, headers);
    if !["close", "archive", "reopen", "restore"].contains(&action.as_str()) {
        return problem(
            StatusCode::NOT_FOUND,
            format!("no room action {action}: use close, archive, reopen or restore"),
        );
    }
    write(app, actor, StatusCode::OK, move |db, by| {
        match action.as_str() {
            "close" => db.close_room(by, &project, &room),
            "archive" => db.archive_room(by, &project, &room),
            "reopen" => db.reopen_room(by, &project, &room),
            _ => db.restore_room(by, &project, &room),
        }
    })
    .await
}

#[derive(Deserialize, Default)]
struct LogQuery {
    // With history: closed, superseded and struck entries too.
    #[serde(default)]
    all: bool,
}

// A room's captain's log, as the reader may see it.
async fn room_log(
    State(app): Shared,
    viewer: Viewer,
    Path((project, room)): Path<(String, String)>,
    Query(query): Query<LogQuery>,
) -> Response {
    let actor = actor!(read viewer);
    read(app, actor, move |db, by| {
        db.room_log(by, &project, &room, query.all)
    })
    .await
}

// The logs of the rooms this agent leads, which load into it when its
// session starts or compacts.
async fn led_logs(State(app): Shared, viewer: Viewer, Path(project): Path<String>) -> Response {
    let actor = actor!(read viewer);
    read(app, actor, move |db, by| db.led_room_logs(by, &project)).await
}

async fn add_log_entry(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, room)): Path<(String, String)>,
    Json(input): Json<NewLogEntry>,
) -> Response {
    let actor = actor!(write viewer, headers);
    write(app, actor, StatusCode::CREATED, move |db, by| {
        db.add_log_entry(by, &project, &room, &input)
    })
    .await
}

#[derive(Deserialize)]
struct Summary {
    // The entries it folds.
    replaces: Vec<i64>,
    text: String,
}

async fn summarize_log(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, room)): Path<(String, String)>,
    Json(input): Json<Summary>,
) -> Response {
    let actor = actor!(write viewer, headers);
    write(app, actor, StatusCode::CREATED, move |db, by| {
        db.summarize_log(by, &project, &room, &input.replaces, &input.text)
    })
    .await
}

#[derive(Deserialize, Default)]
struct LogChange {
    // close: how it ended; strike: why it is wrong.
    #[serde(default)]
    note: String,
    // supersede: the entry that replaces it.
    #[serde(default)]
    kind: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    cites: Vec<i64>,
}

// Changes one entry: close, supersede, strike, pin, unpin or confirm. The
// entry's number may be written 17 or L17.
async fn on_log_entry(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, id, action)): Path<(String, String, String)>,
    body: Option<Json<LogChange>>,
) -> Response {
    let actor = actor!(write viewer, headers);
    let Some(id) = parse_log_entry_number(&id) else {
        return problem(
            StatusCode::NOT_FOUND,
            format!("{id:?} is not a log entry: name one like L17"),
        );
    };
    const ACTIONS: [&str; 6] = ["close", "supersede", "strike", "pin", "unpin", "confirm"];
    if !ACTIONS.contains(&action.as_str()) {
        return problem(
            StatusCode::NOT_FOUND,
            format!("no log action {action}: use close, supersede, strike, pin, unpin or confirm"),
        );
    }
    let change = body.map(|Json(change)| change).unwrap_or_default();
    let status = if action == "supersede" {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    write(app, actor, status, move |db, by| match action.as_str() {
        "close" => db.close_log_entry(by, &project, id, &change.note),
        "supersede" => db.supersede_log_entry(
            by,
            &project,
            id,
            &NewLogEntry {
                kind: change.kind,
                text: change.text,
                cites: change.cites,
            },
        ),
        "strike" => db.strike_log_entry(by, &project, id, &change.note),
        "pin" => db.pin_log_entry(by, &project, id, true),
        "unpin" => db.pin_log_entry(by, &project, id, false),
        _ => db.confirm_log_entry(by, &project, id),
    })
    .await
}

#[derive(Deserialize)]
struct Member {
    member: String,
    #[serde(default)]
    role: Option<String>,
    // For a lead handing the role on: keep leading too.
    #[serde(default)]
    keep: bool,
}

async fn add_member(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, room)): Path<(String, String)>,
    Json(input): Json<Member>,
) -> Response {
    let actor = actor!(write viewer, headers);
    write(app, actor, StatusCode::OK, move |db, by| {
        let role = Role::parse(input.role.as_deref().unwrap_or("member"))?;
        db.add_room_member(by, &project, &room, &input.member, role)
    })
    .await
}

async fn remove_member(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, room, member)): Path<(String, String, String)>,
) -> Response {
    let actor = actor!(write viewer, headers);
    write(app, actor, StatusCode::OK, move |db, by| {
        db.remove_room_member(by, &project, &room, &member)
    })
    .await
}

async fn hand_lead(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, room)): Path<(String, String)>,
    Json(input): Json<Member>,
) -> Response {
    let actor = actor!(write viewer, headers);
    write(app, actor, StatusCode::OK, move |db, by| {
        db.hand_room_lead(by, &project, &room, &input.member, input.keep)
    })
    .await
}

#[derive(Deserialize)]
struct Hops {
    // None goes back to the default.
    #[serde(default)]
    hops: Option<i64>,
}

// A person sets the room's limit on agent replies in a row.
async fn set_hops(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, room)): Path<(String, String)>,
    Json(input): Json<Hops>,
) -> Response {
    let actor = actor!(write viewer, headers);
    write(app, actor, StatusCode::OK, move |db, by| {
        db.set_room_hops(by, &project, &room, input.hops)
    })
    .await
}

async fn channels(
    State(app): Shared,
    viewer: Viewer,
    Path((project, room)): Path<(String, String)>,
) -> Response {
    let actor = actor!(read viewer);
    read(app, actor, move |db, by| db.channels(by, &project, &room)).await
}

#[derive(Deserialize)]
struct NewChannel {
    name: String,
    #[serde(default)]
    topic: String,
    #[serde(default)]
    members: Vec<String>,
    #[serde(default)]
    people_only: bool,
}

async fn create_channel(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, room)): Path<(String, String)>,
    Json(input): Json<NewChannel>,
) -> Response {
    let actor = actor!(write viewer, headers);
    write(app, actor, StatusCode::CREATED, move |db, by| {
        db.create_channel(
            by,
            &project,
            &room,
            &input.name,
            &input.topic,
            &input.members,
            input.people_only,
        )
    })
    .await
}

async fn channel_mail(
    State(app): Shared,
    viewer: Viewer,
    Path((project, room, channel)): Path<(String, String, String)>,
    Query(q): Query<MailQuery>,
) -> Response {
    let actor = actor!(read viewer);
    let filter = q.filter();
    read(app, actor, move |db, by| {
        db.channel_mail(by, &project, &room, &channel, &filter)
    })
    .await
}

#[derive(Deserialize, Default)]
struct Joining {
    #[serde(default)]
    member: Option<String>,
}

// join or leave a channel, for the caller or, by a lead, for a member.
async fn on_channel(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, room, channel, action)): Path<(String, String, String, String)>,
    input: Option<Json<Joining>>,
) -> Response {
    let actor = actor!(write viewer, headers);
    let join = match action.as_str() {
        "join" => true,
        "leave" => false,
        other => {
            return problem(
                StatusCode::NOT_FOUND,
                format!("no channel action {other}: use join or leave"),
            );
        }
    };
    let member = input.and_then(|Json(input)| input.member);
    write(app, actor, StatusCode::OK, move |db, by| {
        db.join_channel(by, &project, &room, &channel, member.as_deref(), join)
    })
    .await
}

async fn agents(State(app): Shared, viewer: Viewer, Path(project): Path<String>) -> Response {
    let actor = actor!(read viewer);
    read(app, actor, move |db, by| db.agent_names(by, &project)).await
}

#[derive(Deserialize, Default)]
struct NameIn {
    // Take the name for this room alone.
    #[serde(default)]
    room: Option<String>,
}

// The calling agent session takes a name in the project, or in one room.
async fn name_agent(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, name)): Path<(String, String)>,
    input: Option<Json<NameIn>>,
) -> Response {
    let actor = actor!(write viewer, headers);
    let room = input.and_then(|Json(i)| i.room);
    write(app, actor, StatusCode::OK, move |db, by| {
        db.name_agent_in(by, &project, name.trim_start_matches('@'), room.as_deref())
    })
    .await
}

#[derive(Deserialize)]
struct Allow {
    allow: bool,
}

async fn allow_rooms(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, name)): Path<(String, String)>,
    Json(input): Json<Allow>,
) -> Response {
    let actor = actor!(write viewer, headers);
    write(app, actor, StatusCode::OK, move |db, by| {
        db.allow_agent_rooms(by, &project, name.trim_start_matches('@'), input.allow)
    })
    .await
}

#[derive(Deserialize)]
struct Wake {
    wake: String,
    // The Rex block a Rex wake types into.
    #[serde(default)]
    block: Option<String>,
}

async fn set_wake(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, name)): Path<(String, String)>,
    Json(input): Json<Wake>,
) -> Response {
    let actor = actor!(write viewer, headers);
    write(app, actor, StatusCode::OK, move |db, by| {
        let name = name.trim_start_matches('@');
        db.set_agent_wake(by, &project, name, &input.wake, input.block.as_deref())
    })
    .await
}

#[derive(Deserialize)]
struct AgentState {
    state: String,
    #[serde(default)]
    note: Option<String>,
    // The folder the session works in, where a runner resumes it.
    #[serde(default)]
    folder: Option<String>,
    // The number of the report, from hooks that give one.
    #[serde(default)]
    order: Option<i64>,
}

// An agent session's hooks say what it is doing.
async fn set_state(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Json(input): Json<AgentState>,
) -> Response {
    let actor = actor!(write viewer, headers);
    write(app, actor, StatusCode::OK, move |db, by| {
        let names = db.set_agent_state(
            by,
            &input.state,
            input.note.as_deref(),
            input.folder.as_deref(),
            input.order,
        )?;
        Ok(serde_json::json!({ "names": names }))
    })
    .await
}
