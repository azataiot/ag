// The mailroom in the browser: a project's rooms with their state, the
// channels and direct threads in them, who answers to which @name, and the
// mail itself. People read all of a project's mail here, write in any room,
// and open, close, archive, delete and restore rooms. Every write is a form
// post from this site's own pages, made as the signed-in person, never as an
// agent.

mod doc_asks;
pub(super) mod log;
mod threads;

use super::{App, Shared, Viewer, blocking, home_crumb, project_crumb, render, same_origin};
use crate::view::{self, Ago, Badge, Crumb, Layout};
use ag_core::ErrorKind;
use ag_core::docs;
use ag_core::server::Actor;
use ag_core::server::db::{
    AgentName, ChannelKind, Db, Level, MailFilter, Message, MessageKind, NewMessage, NewRoom,
    Receipt, Role, Room, RoomState, channel_label,
};
use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use doc_asks::{DocAsk, DocAsks};
use serde::Deserialize;
use threads::{Item, Sort};

// How many messages a view shows, newest last.
const SHOWN: usize = 100;

// A project in the filter row: its name, how much waits unread in it, and
// the view of its mail.
pub(super) struct ProjectChip {
    name: String,
    unread: i64,
    href: String,
    on: bool,
}

pub(super) struct RoomRow {
    name: String,
    purpose: String,
    badge: Badge,
    state: &'static str,
    // Members, leads first, with "lead" after a lead's name.
    members: String,
    open_tasks: i64,
    when: Ago,
    // When a deleted room's mail is gone for good.
    purge: Option<Ago>,
    deleted_by: Option<String>,
    // How many agent replies in a row the room takes with no person, and
    // whether that is the server's default.
    hops: i64,
    hops_default: bool,
    on: bool,
    // The room's view, in the list's order.
    href: String,
}

pub(super) struct ChannelRow {
    label: String,
    name: String,
    href: String,
    topic: String,
    direct: bool,
    people_only: bool,
    on: bool,
}

pub(super) struct AgentRow {
    name: String,
    person: String,
    live: bool,
    state: String,
    note: Option<String>,
    wake: String,
    where_: String,
    when: Option<Ago>,
}

pub(super) struct MessageRow {
    id: i64,
    // The project the message is in: the inbox shows every project's mail.
    project: String,
    // The body as HTML, for the reading view.
    html: String,
    // Its plain text, for a message shown folded.
    snippet: String,
    // Shown open in the reading view.
    open: bool,
    // The author's first letter and the colour of their mark.
    initial: String,
    tone: &'static str,
    // The page marks it read once it is shown; a task handed to the
    // viewer waits for their own Mark read, which claims it.
    auto_read: bool,
    // The messages it quotes or forwards, copied for its readers.
    quoted: Vec<Quoted>,
    // It asks the viewer questions they may answer here.
    asks: bool,
    // How many questions it asks the viewer, in any room.
    questions: i64,
    // The viewer answered them, and the reply that holds the answers.
    answered: bool,
    answer: Option<i64>,
    // The docs it links that ask the viewer questions, when it is to them:
    // the way to ask what needs more context than a mail.
    docs: Vec<DocAsk>,
    // It waits on the viewer: unread and for them, or questions to them
    // not answered yet.
    needs: bool,
    room: String,
    label: String,
    author: String,
    author_kind: String,
    to: String,
    badge: Option<Badge>,
    task: Option<i64>,
    reply_to: Option<i64>,
    body: String,
    when: Ago,
    // Who it reached: read, delivered and how, or not yet.
    receipts: String,
    // Not read yet by the viewer.
    unread: bool,
    // It names the viewer, or is direct to them.
    for_you: bool,
    // A room that takes no new mail: archived or deleted.
    closed: bool,
}

// A message that another quotes or forwards, shown inside it.
pub(super) struct Quoted {
    id: i64,
    forwarded: bool,
    author: String,
    room: String,
    label: String,
    when: Ago,
    html: String,
}

// One conversation in the list: a message and the replies to it.
pub(super) struct ThreadRow {
    root: i64,
    href: String,
    // Who wrote in it, first writer first.
    senders: String,
    count: usize,
    // Where it is: "room", or "project · room" when the list shows every
    // project.
    place: String,
    room: String,
    label: String,
    subject: String,
    snippet: String,
    when: Ago,
    unread: bool,
    task: bool,
    // It waits on the viewer.
    needs: bool,
    // Questions in it that wait on the viewer's answers.
    open_questions: i64,
    // It asked the viewer questions, and they answered them all.
    answered: bool,
    // It is the conversation open to read.
    on: bool,
}

// A heading in the list and the conversations under it.
pub(super) struct Section {
    title: &'static str,
    id: &'static str,
    threads: Vec<ThreadRow>,
}

pub(super) struct SortChoice {
    key: &'static str,
    label: &'static str,
    on: bool,
}

// A view chip: Inbox, Needs you, Unread.
pub(super) struct Tab {
    label: &'static str,
    n: usize,
    href: String,
    on: bool,
}

// A room the viewer may write in, for the compose form.
pub(super) struct Writable {
    project: String,
    room: String,
    on: bool,
}

// One conversation, open to read.
pub(super) struct Reading {
    // The message the address names.
    focus: i64,
    project: String,
    project_href: String,
    subject: String,
    room: String,
    room_href: String,
    label: String,
    label_href: Option<String>,
    pos: usize,
    total: usize,
    prev: Option<String>,
    next: Option<String>,
    messages: Vec<MessageRow>,
    // A reply answers the newest message.
    reply_to: i64,
    reply_author: String,
    closed: bool,
    // The viewer may write in its project.
    may_write: bool,
    // Rooms of its project a message may be forwarded to.
    forward_rooms: Vec<String>,
}

#[derive(Template)]
#[template(path = "mail.html")]
struct MailPage {
    layout: Layout,
    // The project the page is about, or none for every project's mail.
    scope: Option<String>,
    me: String,
    unread: i64,
    // Conversations that wait on the viewer.
    needs: usize,
    view: &'static str,
    tabs: Vec<Tab>,
    projects: Vec<ProjectChip>,
    all_projects_href: String,
    // The room and channel the page shows, if any.
    room: Option<RoomRow>,
    channel: Option<String>,
    rooms: Vec<RoomRow>,
    all_rooms_href: String,
    deleted: Vec<RoomRow>,
    channels: Vec<ChannelRow>,
    agents: Vec<AgentRow>,
    sections: Vec<Section>,
    threads: usize,
    reading: Option<Reading>,
    // Why the conversation the address names is not shown.
    note: Option<String>,
    sort: &'static str,
    sorts: Vec<SortChoice>,
    list_href: String,
    // Where the order form posts: the page's own address.
    base_href: String,
    has_mermaid: bool,
    mermaid: &'static str,
    mail_script_href: &'static str,
    // Rooms that take mail, for the compose form.
    writable: Vec<Writable>,
    // The viewer may steer the project's rooms.
    may_write: bool,
    // A message after a write the server refused.
    error: Option<String>,
}

#[derive(Deserialize, Default, Clone)]
pub(super) struct View {
    // The project the page is about: set from the address's path, never
    // from its query.
    #[serde(skip)]
    scope: Option<String>,
    #[serde(default)]
    room: Option<String>,
    #[serde(default)]
    channel: Option<String>,
    // "unread" for the viewer's own unread mail, "needs" for what waits
    // on them, "questions" for questions they have not answered.
    #[serde(default)]
    show: Option<String>,
    // The list's order: newest, oldest, unread, room or sender.
    #[serde(default)]
    sort: Option<String>,
    // A message whose conversation is open to read.
    #[serde(default)]
    m: Option<i64>,
}

impl View {
    fn order(&self) -> Sort {
        Sort::parse(self.sort.as_deref())
    }

    fn showing(&self) -> Option<&'static str> {
        match self.show.as_deref() {
            Some("unread") => Some("unread"),
            Some("needs") => Some("needs"),
            Some("questions") => Some("questions"),
            _ => None,
        }
    }

    // Another view in the same project and order.
    fn to(&self, room: Option<&str>, channel: Option<&str>, show: Option<&str>) -> View {
        View {
            scope: self.scope.clone(),
            room: room.map(str::to_string),
            channel: channel.map(str::to_string),
            show: show.map(str::to_string),
            sort: self.sort.clone(),
            m: None,
        }
    }

    // The same filters and order in another project, or in every project.
    fn within(&self, scope: Option<&str>) -> View {
        View {
            scope: scope.map(str::to_string),
            room: None,
            channel: None,
            show: self.show.clone(),
            sort: self.sort.clone(),
            m: None,
        }
    }

    // This view with a conversation open, or with none.
    fn reading(&self, m: Option<i64>) -> View {
        View { m, ..self.clone() }
    }

    // The page's own address for this view, from names the server checked.
    fn href(&self) -> String {
        let mut out = match &self.scope {
            Some(project) => format!("/p/{project}/mail"),
            None => "/mail".to_string(),
        };
        let mut sep = '?';
        let mut add = |key: &str, value: &str| {
            out.push(sep);
            out.push_str(key);
            out.push('=');
            out.push_str(
                &percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC)
                    .to_string(),
            );
            sep = '&';
        };
        if self.scope.is_some() {
            if let Some(room) = &self.room {
                add("room", room);
            }
            if let Some(channel) = &self.channel {
                add("channel", channel);
            }
        }
        if let Some(show) = self.showing() {
            add("show", show);
        }
        let order = self.order();
        if order != Sort::Newest {
            add("sort", order.key());
        }
        if let Some(m) = self.m {
            add("m", &m.to_string());
        }
        out
    }
}

fn person(viewer: &Viewer) -> Result<&Actor, (StatusCode, &'static str)> {
    match &viewer.0 {
        Some(actor) if actor.agent.is_none() => Ok(actor),
        Some(_) => Err((
            StatusCode::FORBIDDEN,
            "the mailroom page is for people; an agent reads its mail with ag mail",
        )),
        None => Err((StatusCode::UNAUTHORIZED, "sign in to read mail")),
    }
}

fn room_badge(state: RoomState) -> Badge {
    let class = match state {
        RoomState::Open => "ok",
        RoomState::Closing => "attn",
        RoomState::Archived => "draft",
        RoomState::Deleted => "no",
    };
    Badge {
        label: state.as_str().to_string(),
        class,
    }
}

fn room_row(now: i64, room: &Room, on: bool, href: String) -> RoomRow {
    let mut members: Vec<String> = room
        .members
        .iter()
        .filter(|m| m.role == Role::Lead)
        .map(|m| format!("{} (lead)", m.member))
        .collect();
    members.extend(
        room.members
            .iter()
            .filter(|m| m.role != Role::Lead)
            .map(|m| m.member.clone()),
    );
    RoomRow {
        name: room.name.clone(),
        purpose: room.purpose.clone(),
        badge: room_badge(room.state),
        state: room.state.as_str(),
        members: members.join(", "),
        open_tasks: room.open_tasks,
        when: view::ago(now, room.updated_at),
        purge: room.purge_at.map(|at| view::ago(now, at)),
        deleted_by: room.deleted_by.clone(),
        hops: room.hop_limit(),
        hops_default: room.max_hops.is_none(),
        on,
        href,
    }
}

fn agent_row(now: i64, a: &AgentName) -> AgentRow {
    let mut place = Vec::new();
    if let Some(harness) = &a.harness {
        place.push(harness.clone());
    }
    if let Some(machine) = &a.machine {
        place.push(format!("on {machine}"));
    }
    let wake = match (a.wake.as_str(), &a.rex_block) {
        ("rex", Some(block)) => format!("wakes by rex in {block}"),
        ("pull", _) => "reads when it asks".to_string(),
        (route, _) => format!("wakes by {route}"),
    };
    AgentRow {
        name: match &a.room {
            Some(room) => format!("@{} in {room}", a.name),
            None => format!("@{}", a.name),
        },
        person: a.person.clone(),
        live: a.live,
        state: a.state.clone().unwrap_or_else(|| {
            if a.live {
                "live".to_string()
            } else {
                "away".to_string()
            }
        }),
        note: a.state_note.clone(),
        wake,
        where_: place.join(" "),
        when: a.state_at.map(|at| view::ago(now, at)),
    }
}

// "read by @codex · delivered to @lead by hook · not yet @qa", for people
// to see where a message went.
fn receipts_line(receipts: &[Receipt]) -> String {
    let mut read = Vec::new();
    let mut delivered = Vec::new();
    let mut waiting = Vec::new();
    for r in receipts {
        if r.read_at.is_some() {
            read.push(r.member.clone());
        } else if r.delivered_at.is_some() {
            match &r.via {
                Some(via) => delivered.push(format!("{} by {via}", r.member)),
                None => delivered.push(r.member.clone()),
            }
        } else if r.addressed {
            waiting.push(r.member.clone());
        }
    }
    let mut parts = Vec::new();
    if !read.is_empty() {
        parts.push(format!("read by {}", read.join(", ")));
    }
    if !delivered.is_empty() {
        parts.push(format!("delivered to {}", delivered.join(", ")));
    }
    if !waiting.is_empty() {
        parts.push(format!("not yet {}", waiting.join(", ")));
    }
    parts.join(" · ")
}

fn message_row(
    db: &Db,
    asks: &mut DocAsks,
    now: i64,
    me: &str,
    m: &Message,
    closed: bool,
) -> ag_core::Result<MessageRow> {
    let receipts = db.receipts(m.id)?;
    let mine = receipts.iter().find(|r| r.member == me);
    let to_me = m.to.iter().any(|t| t == me);
    Ok(MessageRow {
        id: m.id,
        project: m.project.clone(),
        html: String::new(),
        snippet: String::new(),
        open: false,
        initial: initial(&m.author),
        tone: tone(&m.author),
        auto_read: false,
        quoted: Vec::new(),
        asks: false,
        questions: if to_me { m.questions } else { 0 },
        answered: mine.is_some_and(|r| r.answered_at.is_some()),
        answer: mine.and_then(|r| r.answer),
        docs: if to_me {
            asks.of(&m.body, &m.project)
        } else {
            Vec::new()
        },
        needs: false,
        room: m.room.clone(),
        label: channel_label(m),
        author: m.author.clone(),
        author_kind: m.author_kind.clone(),
        to: m.to.join(" "),
        badge: kind_badge(m.kind),
        task: m.task,
        reply_to: m.reply_to,
        body: m.body.clone(),
        when: view::ago(now, m.created_at),
        receipts: receipts_line(&receipts),
        unread: mine.is_some_and(|r| r.read_at.is_none()),
        for_you: mine.is_some_and(|r| r.addressed),
        closed,
    })
}

// "@codex" as "C", for the mark beside a message.
fn initial(author: &str) -> String {
    author
        .trim_start_matches('@')
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".to_string())
}

// The same colour for a name everywhere, as the sidebar gives projects.
fn tone(name: &str) -> &'static str {
    const TONES: [&str; 7] = ["k0", "k1", "k2", "k3", "k4", "k5", "k6"];
    let mut h: i32 = 0;
    for unit in name.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    TONES[(h.unsigned_abs() % 7) as usize]
}

// The projects whose mail the viewer reads, with how much waits unread.
pub(super) fn unread_total(app: &App, viewer: &Viewer) -> ag_core::Result<i64> {
    let (Some(mode), Ok(by)) = (&app.server, person(viewer)) else {
        return Ok(0);
    };
    let reach = app.reach(viewer)?;
    let projects = reach.readable(docs::projects(&app.home)?);
    let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut total = 0;
    for project in projects {
        total += db.unread_mail(by, &project).unwrap_or(0);
    }
    Ok(total)
}

// The most messages the inbox of every project reads, newest kept.
const SHOWN_ALL: usize = 300;

// Mail opens on one inbox: every project's conversations, newest first,
// with what waits on the viewer above the rest. Projects and rooms filter
// it; none is a door to go through first.
pub(super) async fn index(
    State(app): Shared,
    viewer: Viewer,
    Query(mut shown): Query<View>,
) -> Response {
    shown.scope = None;
    blocking(move || render_page(&app, &viewer, &shown, None)).await
}

fn no_server(app: &App) -> Response {
    app.fail(
        StatusCode::NOT_FOUND,
        "mail lives on an ag server, and this is a store's web view",
    )
}

// The same inbox, filtered to one project, where its rooms are steered.
pub(super) async fn page(
    State(app): Shared,
    viewer: Viewer,
    Path(project): Path<String>,
    Query(mut shown): Query<View>,
) -> Response {
    shown.scope = Some(project);
    blocking(move || render_page(&app, &viewer, &shown, None)).await
}

// What the page reads of one project.
struct Source {
    name: String,
    me: String,
    live: Vec<Room>,
    unread: i64,
    may_write: bool,
}

fn me_in<'a>(sources: &'a [Source], project: &str, fallback: &'a str) -> &'a str {
    sources
        .iter()
        .find(|s| s.name == project)
        .map_or(fallback, |s| s.me.as_str())
}

// Which messages wait on the viewer: unread mail for them, and questions
// to them not answered yet, in a room that still takes mail.
fn mark_needs(rows: &mut [MessageRow]) {
    for row in rows.iter_mut() {
        row.asks = !row.closed && row.questions > 0;
        row.needs = (!row.closed && row.for_you && row.unread) || row.open_questions() > 0;
    }
}

impl MessageRow {
    // The questions to the viewer that wait on an answer: its own until
    // they are answered, and those still open in the docs it links. A room
    // that takes no mail asks nothing.
    fn open_questions(&self) -> i64 {
        if self.closed {
            return 0;
        }
        let own = if self.answered { 0 } else { self.questions };
        own + self.docs.iter().map(|d| d.open).sum::<i64>()
    }

    // It asked the viewer something, in the mail or in a doc it links.
    fn asked(&self) -> bool {
        self.questions > 0 || !self.docs.is_empty()
    }
}

fn render_page(app: &App, viewer: &Viewer, shown: &View, error: Option<String>) -> Response {
    let Some(mode) = &app.server else {
        return no_server(app);
    };
    let by = match person(viewer) {
        Ok(by) => by.clone(),
        Err((status, why)) => return app.fail(status, why),
    };
    let scope = shown.scope.clone();
    let built = (|| -> ag_core::Result<MailPage> {
        let reach = app.reach(viewer)?;
        if let Some(project) = &scope {
            docs::check_part(project)?;
            if !reach.can(project, Level::Read) {
                return Err(ag_core::Error::not_found(format!("no project {project}")));
            }
        }
        let mut readable = reach.readable(docs::projects(&app.home)?);
        if let Some(project) = &scope
            && !readable.contains(project)
        {
            readable.push(project.clone());
        }
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        let now = view::now();
        let mut sources = Vec::new();
        for name in readable {
            sources.push(Source {
                me: db.mail_self(&by, &name)?,
                live: db.rooms(&by, &name, false)?,
                unread: db.unread_mail(&by, &name)?,
                may_write: reach.can(&name, Level::Write),
                name,
            });
        }
        let here = scope
            .as_deref()
            .and_then(|p| sources.iter().find(|s| s.name == p));
        let gone = match &scope {
            Some(project) => db.rooms(&by, project, true)?,
            None => Vec::new(),
        };
        let me = here.map_or_else(|| by.person.clone(), |s| s.me.clone());
        let picked = here.and_then(|src| {
            shown
                .room
                .as_deref()
                .and_then(|name| src.live.iter().chain(gone.iter()).find(|r| r.name == name))
        });
        if here.is_some() && shown.room.is_some() && picked.is_none() {
            return Err(ag_core::Error::not_found(format!(
                "no room {} in {}",
                shown.room.as_deref().unwrap_or_default(),
                scope.as_deref().unwrap_or_default()
            )));
        }
        let channels = match (here, picked) {
            (Some(src), Some(room)) if room.state != RoomState::Deleted => {
                db.channels(&by, &src.name, &room.name)?
            }
            _ => Vec::new(),
        };
        let channel = here
            .and(shown.channel.as_deref())
            .map(|c| c.trim_start_matches('#').to_string());
        if let Some(name) = &channel
            && !channels.iter().any(|c| &c.name == name)
        {
            return Err(ag_core::Error::not_found(format!(
                "no channel #{name} in {}",
                picked.map(|r| r.name.as_str()).unwrap_or("this project")
            )));
        }
        let limit = MailFilter {
            limit: Some(SHOWN),
            ..MailFilter::default()
        };
        let closed_room = |project: &str, name: &str| {
            let deleted = gone.iter().filter(|_| scope.as_deref() == Some(project));
            sources
                .iter()
                .filter(|s| s.name == project)
                .flat_map(|s| s.live.iter())
                .chain(deleted)
                .find(|r| r.name == name)
                .is_none_or(|r| matches!(r.state, RoomState::Archived | RoomState::Deleted))
        };
        let (place, found): (&'static str, Vec<Message>) = match here {
            Some(src) => {
                let project = src.name.as_str();
                if let (Some(room), Some(channel)) = (picked, &channel) {
                    (
                        "channel",
                        db.channel_mail(&by, project, &room.name, channel, &limit)?,
                    )
                } else if let Some(room) = picked {
                    let filter = MailFilter {
                        room: Some(room.name.clone()),
                        ..limit.clone()
                    };
                    if room.state == RoomState::Deleted {
                        ("room", Vec::new())
                    } else {
                        ("room", db.all_mail(&by, project, &filter)?)
                    }
                } else {
                    ("all", db.all_mail(&by, project, &limit)?)
                }
            }
            None => {
                let mut all = Vec::new();
                for src in sources.iter().filter(|s| !s.live.is_empty()) {
                    all.extend(db.all_mail(&by, &src.name, &limit)?);
                }
                all.sort_by_key(|m| m.id);
                let extra = all.len().saturating_sub(SHOWN_ALL);
                all.drain(..extra);
                ("all", all)
            }
        };
        let view = shown.showing().unwrap_or(place);
        let mut rows = Vec::new();
        let mut asks = DocAsks::new(&app.home);
        for m in &found {
            let at = me_in(&sources, &m.project, &me);
            rows.push(message_row(
                &db,
                &mut asks,
                now,
                at,
                m,
                closed_room(&m.project, &m.room),
            )?);
        }
        mark_needs(&mut rows);
        let items: Vec<Item> = rows
            .iter()
            .map(|r| Item {
                id: r.id,
                reply_to: r.reply_to,
                room: if scope.is_some() {
                    r.room.clone()
                } else {
                    format!("{}/{}", r.project, r.room)
                },
                author: r.author.clone(),
                unread: r.unread,
            })
            .collect();
        let order = shown.order();
        let mut convs = threads::group(&items);
        threads::sort(&mut convs, &items, order);
        let needs_of = |t: &threads::Thread| t.members.iter().any(|&i| rows[i].needs);
        let unread_of = |t: &threads::Thread| t.members.iter().any(|&i| rows[i].unread);
        let asks_of = |t: &threads::Thread| t.members.iter().any(|&i| rows[i].open_questions() > 0);
        let mut display: Vec<usize> = (0..convs.len())
            .filter(|&i| match shown.showing() {
                Some("unread") => unread_of(&convs[i]),
                Some("needs") => needs_of(&convs[i]),
                Some("questions") => asks_of(&convs[i]),
                _ => true,
            })
            .collect();
        // In the default order what waits on the viewer comes first; the
        // sort is stable, so each part stays newest first.
        let pin = shown.showing().is_none() && order == Sort::Newest;
        if pin {
            display.sort_by_key(|&i| !needs_of(&convs[i]));
        }
        let pinned = if pin {
            display.iter().filter(|&&i| needs_of(&convs[i])).count()
        } else {
            0
        };
        let needs = convs.iter().filter(|t| needs_of(t)).count();
        let unread_threads = convs.iter().filter(|t| unread_of(t)).count();
        let asking = convs.iter().filter(|t| asks_of(t)).count();
        let open_at = shown.m.and_then(|id| {
            convs
                .iter()
                .position(|t| t.members.iter().any(|&i| rows[i].id == id))
        });
        let every = scope.is_none();
        let row_of = |ci: usize| thread_row(shown, &rows, &convs[ci], every, open_at == Some(ci));
        let title = match view {
            "unread" => "Unread",
            "needs" => "Needs you",
            "questions" => "Open questions",
            "room" => "Mail in this room",
            "channel" => "Mail in this channel",
            _ => "All mail",
        };
        let sections = if pinned > 0 && pinned < display.len() {
            vec![
                Section {
                    title: "Needs you",
                    id: "needs-you",
                    threads: display[..pinned].iter().map(|&i| row_of(i)).collect(),
                },
                Section {
                    title: "Everything else",
                    id: "everything-else",
                    threads: display[pinned..].iter().map(|&i| row_of(i)).collect(),
                },
            ]
        } else {
            vec![Section {
                title: if pinned > 0 { "Needs you" } else { title },
                id: "conversations",
                threads: display.iter().map(|&i| row_of(i)).collect(),
            }]
        };
        let (reading, note) = match (shown.m, open_at) {
            (None, _) => (None, None),
            (Some(_), Some(ci)) => {
                let at = display.iter().position(|&i| i == ci);
                let project = rows[convs[ci].root()].project.clone();
                let src = sources.iter().find(|s| s.name == project);
                let mut reading =
                    read_conversation(shown, at, &display, ci, &convs, rows, &found, &me);
                reading.may_write = src.is_some_and(|s| s.may_write);
                reading.forward_rooms = src
                    .map(|s| {
                        s.live
                            .iter()
                            .filter(|r| matches!(r.state, RoomState::Open | RoomState::Closing))
                            .map(|r| r.name.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                for m in reading.messages.iter_mut().filter(|m| m.open) {
                    m.quoted = quoted(&db, &by, &project, now, m)?;
                }
                (Some(reading), None)
            }
            (Some(id), None) => (
                None,
                Some(format!(
                    "Message #{id} is not among the newest {} messages here.",
                    if every { SHOWN_ALL } else { SHOWN }
                )),
            ),
        };
        let has_mermaid = reading.as_ref().is_some_and(|r| {
            r.messages
                .iter()
                .any(|m| m.html.contains("language-mermaid"))
        });
        let agents = match &scope {
            Some(project) => db
                .agent_names(&by, project)?
                .iter()
                .map(|a| agent_row(now, a))
                .collect(),
            None => Vec::new(),
        };
        let picked_name = picked.map(|r| r.name.as_str());
        let tab = |label, n, show: Option<&str>| Tab {
            label,
            n,
            href: shown.to(picked_name, channel.as_deref(), show).href(),
            on: shown.showing() == show,
        };
        let tabs = vec![
            tab("Inbox", 0, None),
            tab("Needs you", needs, Some("needs")),
            tab("Open questions", asking, Some("questions")),
            tab("Unread", unread_threads, Some("unread")),
        ];
        let open_room = |r: &&Room| matches!(r.state, RoomState::Open | RoomState::Closing);
        let writable = sources
            .iter()
            .filter(|s| s.may_write && scope.as_deref().is_none_or(|p| p == s.name))
            .flat_map(|s| {
                s.live.iter().filter(open_room).map(|r| Writable {
                    project: s.name.clone(),
                    room: r.name.clone(),
                    on: picked_name == Some(r.name.as_str()),
                })
            })
            .collect();
        let projects = sources
            .iter()
            .filter(|s| !s.live.is_empty() || s.unread > 0 || scope.as_deref() == Some(&s.name))
            .map(|s| ProjectChip {
                name: s.name.clone(),
                unread: s.unread,
                href: shown.within(Some(&s.name)).href(),
                on: scope.as_deref() == Some(&s.name),
            })
            .collect();
        let room_href = |name: &str| shown.to(Some(name), None, shown.showing()).href();
        let unread = match here {
            Some(src) => src.unread,
            None => sources.iter().map(|s| s.unread).sum(),
        };
        let layout = match &scope {
            Some(project) => Layout::new(
                &format!("Mail in {project}"),
                vec![home_crumb(), project_crumb(project), Crumb::here("Mail")],
            ),
            None => Layout::new("Mail", vec![home_crumb(), Crumb::here("Mail")]),
        }
        .with_section("mail");
        Ok(MailPage {
            layout,
            unread,
            needs,
            me,
            view,
            tabs,
            projects,
            all_projects_href: shown.within(None).href(),
            room: picked
                .map(|r| room_row(now, r, true, shown.to(Some(&r.name), None, None).href())),
            channel: channel.clone(),
            writable,
            rooms: here
                .map(|src| {
                    src.live
                        .iter()
                        .map(|r| {
                            room_row(
                                now,
                                r,
                                picked_name == Some(r.name.as_str()),
                                room_href(&r.name),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default(),
            all_rooms_href: shown.to(None, None, shown.showing()).href(),
            deleted: gone
                .iter()
                .map(|r| {
                    room_row(
                        now,
                        r,
                        picked_name == Some(r.name.as_str()),
                        room_href(&r.name),
                    )
                })
                .collect(),
            channels: channels
                .iter()
                .map(|c| ChannelRow {
                    label: match c.kind {
                        ChannelKind::Channel => format!("#{}", c.name),
                        ChannelKind::Direct => c.name.replace('+', " + "),
                    },
                    name: c.name.clone(),
                    href: shown
                        .to(Some(&c.room), Some(&c.name), shown.showing())
                        .href(),
                    topic: c.topic.clone(),
                    direct: c.kind == ChannelKind::Direct,
                    people_only: c.people_only,
                    on: channel.as_deref() == Some(c.name.as_str()),
                })
                .collect(),
            agents,
            threads: display.len(),
            sections,
            reading,
            note,
            sort: order.key(),
            sorts: Sort::ALL
                .iter()
                .map(|&s| SortChoice {
                    key: s.key(),
                    label: s.label(),
                    on: s == order,
                })
                .collect(),
            list_href: shown.reading(None).href(),
            base_href: View {
                scope: scope.clone(),
                ..View::default()
            }
            .href(),
            has_mermaid,
            mermaid: super::pages::MERMAID,
            mail_script_href: &crate::assets::MAIL_JS.href,
            may_write: here.is_some_and(|s| s.may_write),
            scope: scope.clone(),
            error: error.clone(),
        })
    })();
    match built {
        Ok(mut page) => {
            page.layout = page.layout.with_badge(page.unread as usize);
            let mut response = render(page);
            if error.is_some() {
                *response.status_mut() = StatusCode::CONFLICT;
            }
            response
        }
        Err(e) => app.fail_error(&e),
    }
}

// A conversation's row in the list.
fn thread_row(
    shown: &View,
    rows: &[MessageRow],
    t: &threads::Thread,
    every: bool,
    on: bool,
) -> ThreadRow {
    let root = &rows[t.root()];
    let latest = &rows[t.latest()];
    let mut senders: Vec<&str> = Vec::new();
    for &i in &t.members {
        let author = rows[i].author.as_str();
        if !senders.contains(&author) {
            senders.push(author);
        }
    }
    let mut who = senders
        .iter()
        .take(3)
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    if senders.len() > 3 {
        who.push_str(&format!(" +{}", senders.len() - 3));
    }
    let members = || t.members.iter().map(|&i| &rows[i]);
    ThreadRow {
        root: root.id,
        href: shown.reading(Some(root.id)).href(),
        senders: who,
        count: t.members.len(),
        place: if every {
            format!("{} · {}", root.project, root.room)
        } else {
            root.room.clone()
        },
        room: root.room.clone(),
        label: root.label.clone(),
        subject: threads::subject(&root.body),
        snippet: if t.members.len() == 1 {
            threads::snippet(&root.body, true)
        } else {
            threads::snippet(&latest.body, false)
        },
        when: Ago {
            short: latest.when.short.clone(),
            full: latest.when.full.clone(),
        },
        unread: members().any(|m| m.unread),
        task: members().any(|m| m.task.is_some()),
        needs: members().any(|m| m.needs),
        open_questions: members().map(MessageRow::open_questions).sum(),
        answered: members().any(MessageRow::asked) && members().all(|m| m.open_questions() == 0),
        on,
    }
}

// The messages one message quotes or forwards, rendered as it is.
fn quoted(
    db: &Db,
    by: &Actor,
    project: &str,
    now: i64,
    m: &MessageRow,
) -> ag_core::Result<Vec<Quoted>> {
    Ok(db
        .cited_mail(by, project, m.id)?
        .into_iter()
        .map(|c| Quoted {
            forwarded: m.body.contains(&format!("Forwarded #{} from", c.id)),
            html: docs::render_mail(&c.body, &format!("m{}q{}", m.id, c.id)),
            id: c.id,
            label: channel_label(&c),
            author: c.author,
            room: c.room,
            when: view::ago(now, c.created_at),
        })
        .collect())
}

// A project's own view, with nothing picked.
fn in_project(project: &str) -> View {
    View {
        scope: Some(project.to_string()),
        ..View::default()
    }
}

// The conversation `ci` open to read, at `at` in the list's order when the
// list shows it, with the message the address names open and the rest
// folded unless unread or newest.
#[allow(clippy::too_many_arguments)]
fn read_conversation(
    shown: &View,
    at: Option<usize>,
    order: &[usize],
    ci: usize,
    convs: &[threads::Thread],
    rows: Vec<MessageRow>,
    found: &[Message],
    me: &str,
) -> Reading {
    // The message asked for: it is in this conversation.
    let focus = shown.m.unwrap_or_default();
    let t = &convs[ci];
    let first = &found[t.root()];
    let latest = &rows[t.latest()];
    let open_at = |n: usize| shown.reading(Some(rows[convs[order[n]].root()].id)).href();
    let prev = at.and_then(|a| a.checked_sub(1)).map(open_at);
    let next = at.and_then(|a| (a + 1 < order.len()).then(|| open_at(a + 1)));
    let subject = threads::subject(&rows[t.root()].body);
    let label = rows[t.root()].label.clone();
    let (reply_to, reply_author, closed) = (latest.id, latest.author.clone(), latest.closed);
    let project = first.project.clone();
    let room = first.room.clone();
    let home = in_project(&project);
    let room_href = home.to(Some(&room), None, None).href();
    let label_href = (!first.channel.is_empty())
        .then(|| home.to(Some(&room), Some(&first.channel), None).href());
    let last = t.members.len() - 1;
    let mut slots: Vec<Option<MessageRow>> = rows.into_iter().map(Some).collect();
    let messages = t
        .members
        .iter()
        .enumerate()
        .filter_map(|(n, &i)| {
            slots[i].take().map(|mut m| {
                // Questions for the viewer show as choices to pick, with
                // their last answers picked again.
                let prior = found
                    .iter()
                    .rev()
                    .filter(|r| {
                        Some(r.id) == m.answer || (r.reply_to == Some(m.id) && r.author == me)
                    })
                    .filter_map(|r| docs::answers_in(&r.body))
                    .find(|sheet| sheet.message == m.id)
                    .map(|sheet| sheet.answers)
                    .unwrap_or_default();
                let form = format!("ag_answer-{}", m.id);
                m.html = docs::render_mail_questions(
                    &m.body,
                    &format!("m{}", m.id),
                    m.asks.then_some(form.as_str()),
                    &prior,
                );
                m.snippet = threads::snippet(&m.body, false);
                m.open = m.id == focus || m.unread || n == last;
                m.auto_read = m.unread && !(m.task.is_some() && m.for_you);
                m
            })
        })
        .collect();
    Reading {
        focus,
        project_href: home.href(),
        project,
        subject,
        room,
        room_href,
        label,
        label_href,
        pos: at.map_or(0, |a| a + 1),
        total: order.len(),
        prev,
        next,
        messages,
        reply_to,
        reply_author,
        closed,
        may_write: false,
        forward_rooms: Vec::new(),
    }
}

#[derive(Deserialize, Default)]
pub(super) struct SendForm {
    #[serde(default)]
    room: String,
    #[serde(default)]
    channel: String,
    #[serde(default)]
    to: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    task: Option<String>,
    // From the inbox of every project: "project/room".
    #[serde(default, rename = "where")]
    where_: String,
    // The view to come back to.
    #[serde(default)]
    back_room: String,
    #[serde(default)]
    back_channel: String,
    #[serde(default)]
    back_show: String,
    #[serde(default)]
    back_sort: String,
    #[serde(default)]
    back_m: String,
    // Back to the inbox of every project, not the project's own view.
    #[serde(default)]
    back_all: String,
}

#[derive(Deserialize)]
pub(super) struct RoomForm {
    #[serde(default)]
    name: String,
    #[serde(default)]
    purpose: String,
    #[serde(default)]
    members: String,
    // A delete types the room's name to confirm it.
    #[serde(default)]
    confirm: String,
    // The room's limit on agent replies in a row: a number, or empty for
    // the default.
    #[serde(default)]
    hops: String,
}

// "@codex, @qa Ana" as a list of members.
fn names(text: &str) -> Vec<String> {
    text.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn back(form: &SendForm, project: &str) -> View {
    let some = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_string());
    View {
        scope: form.back_all.trim().is_empty().then(|| project.to_string()),
        room: some(&form.back_room),
        channel: some(&form.back_channel),
        show: some(&form.back_show),
        sort: some(&form.back_sort),
        m: form.back_m.trim().parse().ok(),
    }
}

// Runs one write as the signed-in person, wakes whoever waits on mail,
// and goes back to the page; a write the server refuses shows the page
// again with why.
fn write<F>(app: &App, viewer: &Viewer, shown: View, anchor: F) -> Response
where
    F: FnOnce(&Db, &Actor) -> ag_core::Result<Option<String>>,
{
    let Some(mode) = &app.server else {
        return no_server(app);
    };
    let by = match person(viewer) {
        Ok(by) => by.clone(),
        Err((status, why)) => return app.fail(status, why),
    };
    let done = {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        anchor(&db, &by).and_then(|at| Ok((at, db.latest_mail()?)))
    };
    match done {
        Ok((at, latest)) => {
            mode.mail.send_replace(latest);
            let mut href = shown.href();
            match at {
                // A whole address to go to instead.
                Some(at) if at.starts_with('@') => href = at[1..].to_string(),
                Some(at) => {
                    href.push('#');
                    href.push_str(&at);
                }
                None => {}
            }
            Redirect::to(&href).into_response()
        }
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::Conflict | ErrorKind::Invalid | ErrorKind::Permission
            ) =>
        {
            render_page(
                app,
                viewer,
                &shown,
                Some(super::shown(&app.home, &e.to_string())),
            )
        }
        Err(e) => app.fail_error(&e),
    }
}

fn foreign() -> Response {
    (
        StatusCode::FORBIDDEN,
        "Mail is written only from this site's own pages.",
    )
        .into_response()
}

pub(super) async fn send(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(project): Path<String>,
    Form(form): Form<SendForm>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return foreign();
    }
    blocking(move || {
        let shown = back(&form, &project);
        write(&app, &viewer, shown, |db, by| {
            let some = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_string());
            let sent = db.send_mail(
                by,
                &project,
                &NewMessage {
                    room: some(&form.room),
                    channel: some(&form.channel),
                    to: names(&form.to),
                    body: form.body.trim_end().to_string(),
                    task: form.task.is_some(),
                    ..NewMessage::default()
                },
            )?;
            Ok(Some(format!("m{}", sent.id)))
        })
    })
    .await
}

// A message written from the inbox of every project: its room names the
// project too, as "project/room".
pub(super) async fn send_any(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Form(form): Form<SendForm>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return foreign();
    }
    blocking(move || {
        let Some((project, room)) = form.where_.trim().split_once('/') else {
            return app.fail(StatusCode::BAD_REQUEST, "pick a room to write in");
        };
        let (project, room) = (project.trim().to_string(), room.trim().to_string());
        let shown = View::default();
        write(&app, &viewer, shown, |db, by| {
            let sent = db.send_mail(
                by,
                &project,
                &NewMessage {
                    room: (!room.is_empty()).then(|| room.clone()),
                    to: names(&form.to),
                    body: form.body.trim_end().to_string(),
                    task: form.task.is_some(),
                    ..NewMessage::default()
                },
            )?;
            Ok(Some(format!("@/mail?m={}#m{}", sent.id, sent.id)))
        })
    })
    .await
}

// The form's fields, taken by hand: an answer form names its fields
// after the questions it answers.
fn send_form(pairs: &[(String, String)]) -> SendForm {
    let mut form = SendForm::default();
    for (name, value) in pairs {
        let field = match name.as_str() {
            "room" => &mut form.room,
            "channel" => &mut form.channel,
            "to" => &mut form.to,
            "body" => &mut form.body,
            "back_room" => &mut form.back_room,
            "back_channel" => &mut form.back_channel,
            "back_show" => &mut form.back_show,
            "back_sort" => &mut form.back_sort,
            "back_m" => &mut form.back_m,
            "back_all" => &mut form.back_all,
            "task" => {
                form.task = Some(value.clone());
                continue;
            }
            _ => continue,
        };
        *field = value.clone();
    }
    form
}

pub(super) async fn on_message(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, id, action)): Path<(String, i64, String)>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return foreign();
    }
    let form = send_form(&pairs);
    blocking(move || {
        let shown = back(&form, &project);
        match action.as_str() {
            "reply" => write(&app, &viewer, shown, |db, by| {
                let sent =
                    db.reply_mail(by, &project, id, form.body.trim_end(), &names(&form.to))?;
                Ok(Some(format!("m{}", sent.id)))
            }),
            "read" => write(&app, &viewer, shown, |db, by| {
                db.read_mail(by, &project, id)?;
                Ok(Some(format!("m{id}")))
            }),
            "forward" => write(&app, &viewer, shown.clone(), |db, by| {
                let sent = db.send_mail(
                    by,
                    &project,
                    &NewMessage {
                        room: Some(form.room.trim().to_string()).filter(|r| !r.is_empty()),
                        channel: Some(form.channel.trim().trim_start_matches('#').to_string())
                            .filter(|c| !c.is_empty()),
                        to: names(&form.to),
                        body: form.body.trim_end().to_string(),
                        forward: Some(id),
                        ..NewMessage::default()
                    },
                )?;
                // Open what was sent: it starts a conversation of its own.
                let at = View {
                    m: Some(sent.id),
                    ..shown
                };
                Ok(Some(format!("@{}#m{}", at.href(), sent.id)))
            }),
            "answer" => write(&app, &viewer, shown, |db, by| {
                let answers = docs::answers_from_form(&pairs);
                let sent = db.answer_mail(by, &project, id, &answers)?;
                Ok(Some(format!("m{}", sent.id)))
            }),
            _ => app.fail(
                StatusCode::NOT_FOUND,
                "no such action: reply, read, answer or forward",
            ),
        }
    })
    .await
}

pub(super) async fn open_room(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(project): Path<String>,
    Form(form): Form<RoomForm>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return foreign();
    }
    blocking(move || {
        let name = form.name.trim().to_string();
        let shown = View {
            scope: Some(project.clone()),
            room: Some(name.clone()),
            ..View::default()
        };
        write(&app, &viewer, shown, |db, by| {
            db.open_room(
                by,
                &project,
                &NewRoom {
                    name: name.clone(),
                    purpose: form.purpose.trim().to_string(),
                    members: names(&form.members),
                    as_name: None,
                },
            )?;
            Ok(None)
        })
    })
    .await
}

pub(super) async fn on_room(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, room, action)): Path<(String, String, String)>,
    Form(form): Form<RoomForm>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return foreign();
    }
    blocking(move || {
        let shown = View {
            scope: Some(project.clone()),
            room: Some(room.clone()),
            ..View::default()
        };
        let act = |f: fn(&Db, &Actor, &str, &str) -> ag_core::Result<Room>| {
            let room = room.clone();
            let project = project.clone();
            move |db: &Db, by: &Actor| f(db, by, &project, &room).map(|_| None)
        };
        match action.as_str() {
            "close" => write(&app, &viewer, shown, act(Db::close_room)),
            "archive" => write(&app, &viewer, shown, act(Db::archive_room)),
            "reopen" => write(&app, &viewer, shown, act(Db::reopen_room)),
            "restore" => write(&app, &viewer, shown, act(Db::restore_room)),
            // A deleted room's page shows when its mail goes for good,
            // with its restore.
            "delete" => write(&app, &viewer, shown, |db, by| {
                db.delete_room(by, &project, &room, form.confirm.trim())?;
                Ok(None)
            }),
            "hops" => write(&app, &viewer, shown, |db, by| {
                let hops = match form.hops.trim() {
                    "" => None,
                    n => Some(n.parse::<i64>().map_err(|_| {
                        ag_core::Error::invalid(format!(
                            "a room's limit on agent replies in a row is a number, not {n:?}"
                        ))
                    })?),
                };
                db.set_room_hops(by, &project, &room, hops)?;
                Ok(None)
            }),
            _ => app.fail(
                StatusCode::NOT_FOUND,
                "no such action: close, archive, reopen, delete, restore or hops",
            ),
        }
    })
    .await
}

// The kind of message, for its badge: a note needs none.
fn kind_badge(kind: MessageKind) -> Option<Badge> {
    match kind {
        MessageKind::Task => Some(Badge {
            label: "task".to_string(),
            class: "attn",
        }),
        MessageKind::System => Some(Badge {
            label: "ag".to_string(),
            class: "draft",
        }),
        MessageKind::Note => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receipt(
        member: &str,
        addressed: bool,
        delivered: bool,
        via: Option<&str>,
        read: bool,
    ) -> Receipt {
        Receipt {
            member: member.to_string(),
            addressed,
            delivered_at: delivered.then_some(1),
            via: via.map(str::to_string),
            read_at: read.then_some(2),
            answered_at: None,
            answer: None,
        }
    }

    #[test]
    fn receipts_say_who_read_who_got_it_and_who_waits() {
        let line = receipts_line(&[
            receipt("@codex", true, true, Some("read"), true),
            receipt("@lead", false, true, Some("hook"), false),
            receipt("@qa", true, false, None, false),
            receipt("Ana", false, false, None, false),
        ]);
        assert_eq!(
            line,
            "read by @codex · delivered to @lead by hook · not yet @qa"
        );
    }

    #[test]
    fn members_split_on_commas_and_spaces() {
        assert_eq!(names("@codex, @qa  Ana"), vec!["@codex", "@qa", "Ana"]);
        assert!(names(" , ").is_empty());
    }

    #[test]
    fn a_view_names_its_room_and_channel_in_its_address() {
        let view = View {
            scope: Some("demo".to_string()),
            room: Some("fix".to_string()),
            channel: Some("@a+@b".to_string()),
            ..View::default()
        };
        assert_eq!(view.href(), "/p/demo/mail?room=fix&channel=%40a%2B%40b");
        let home = View {
            scope: Some("demo".to_string()),
            ..View::default()
        };
        assert_eq!(home.href(), "/p/demo/mail");
        assert_eq!(View::default().href(), "/mail");
    }
}
