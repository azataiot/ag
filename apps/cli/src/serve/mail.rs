// The mailroom in the browser: a project's rooms with their state, the
// channels and direct threads in them, who answers to which @name, and the
// mail itself. People read all of a project's mail here, write in any room,
// and open, close, archive, delete and restore rooms. Every write is a form
// post from this site's own pages, made as the signed-in person, never as an
// agent.

mod doc_asks;
pub(super) mod log;
mod threads;

use super::api::notes as notes_api;
use super::{App, Shared, Viewer, blocking, home_crumb, project_crumb, render, same_origin};
use crate::view::{self, Ago, Badge, Crumb, Layout, NoteChip};
use ag_core::docs;
use ag_core::search::Catalog;
use ag_core::server::Actor;
use ag_core::server::db::{
    AgentName, ChannelKind, Db, Level, MailFilter, Message, MessageKind, NewMessage, NewRoom,
    Receipt, Role, Room, RoomState, channel_label,
};
use ag_core::{ErrorKind, Home};
use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use doc_asks::{DocAsk, DocAsks};
use serde::Deserialize;
use threads::{Item, Sort};

// How many messages a view shows, newest last.
const SHOWN: usize = 100;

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
    // The sender's notes it referenced, as copied when it was sent.
    notes: Vec<NoteChip>,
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

// A note a message referenced, as its sender's copy: a chip that opens the
// text it had when the message was sent.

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
    title: String,
    id: String,
    threads: Vec<ThreadRow>,
    // A group of the list's grouping: it folds, and counts what is unread.
    group: bool,
    unread: usize,
}

// One choice of a filter's or an order's picker.
pub(super) struct Opt {
    value: String,
    label: String,
    on: bool,
}

// The rooms of one project, for the room picker.
pub(super) struct RoomGroup {
    project: String,
    rooms: Vec<Opt>,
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
    // The room and channel the page shows, if any.
    room: Option<RoomRow>,
    channel: Option<String>,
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
    // The pickers: project, room, tag and grouping.
    project_opts: Vec<Opt>,
    room_opts: Vec<RoomGroup>,
    tag_opts: Vec<Opt>,
    group_opts: Vec<Opt>,
    tag: Option<&'static str>,
    group: Option<&'static str>,
    // A project, room or tag narrows the list, and where to drop them.
    filtered: bool,
    clear_href: String,
    list_href: String,
    // Where the order form posts: the page's own address.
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
    // The list's order: newest, number, oldest, unread, room or sender.
    #[serde(default)]
    sort: Option<String>,
    // A tag the conversations carry: questions, answered, new or task.
    #[serde(default)]
    tag: Option<String>,
    // Groups for the list: by project or by room.
    #[serde(default)]
    group: Option<String>,
    // A message whose conversation is open to read.
    #[serde(default)]
    m: Option<i64>,
}

// A tag a conversation carries in the list, as its badges show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tag {
    // Questions in it wait on the viewer's answers.
    Questions,
    // It asked the viewer questions, and they answered them all.
    Answered,
    // Mail addressed to the viewer that they have not read.
    New,
    // It hands a task.
    Task,
}

impl Tag {
    const ALL: [Tag; 4] = [Tag::Questions, Tag::Answered, Tag::New, Tag::Task];

    fn parse(value: Option<&str>) -> Option<Tag> {
        Tag::ALL
            .into_iter()
            .find(|t| Some(t.key()) == value.map(str::trim))
    }

    fn key(self) -> &'static str {
        match self {
            Tag::Questions => "questions",
            Tag::Answered => "answered",
            Tag::New => "new",
            Tag::Task => "task",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Tag::Questions => "Open questions",
            Tag::Answered => "Answered",
            Tag::New => "New for you",
            Tag::Task => "Tasks",
        }
    }
}

// How the list is grouped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Group {
    Project,
    Room,
}

impl Group {
    const ALL: [Group; 2] = [Group::Project, Group::Room];

    fn parse(value: Option<&str>) -> Option<Group> {
        Group::ALL
            .into_iter()
            .find(|g| Some(g.key()) == value.map(str::trim))
    }

    fn key(self) -> &'static str {
        match self {
            Group::Project => "project",
            Group::Room => "room",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Group::Project => "Group by project",
            Group::Room => "Group by room",
        }
    }
}

// What the filter form sends besides a view: the project picked, and the
// project and room the page showed, so a new project drops the old room
// and a new room drops the old channel.
#[derive(Deserialize, Default)]
pub(super) struct Picked {
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    was_project: Option<String>,
    #[serde(default)]
    was_room: Option<String>,
}

// The cookie that keeps the order and grouping a person last picked, so
// Mail opens the way they left it. The address still wins.
const VIEW_COOKIE: &str = "ag_mail_view";

// A group's id in the page, for its heading and for remembering it folded:
// "g-" and its name, with what an id cannot hold as "-".
fn group_id(name: &str) -> String {
    let mut id = String::from("g-");
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            id.push(c.to_ascii_lowercase());
        } else if !id.ends_with('-') {
            id.push('-');
        }
    }
    id
}

// Fills an order and a grouping the address leaves out from the cookie:
// "number.room", or "newest.none" for the defaults.
fn remembered(headers: &HeaderMap, shown: &mut View) {
    let Some(value) = super::identity::cookies_named(headers, VIEW_COOKIE).next() else {
        return;
    };
    let (sort, group) = value.split_once('.').unwrap_or((value, ""));
    if shown.sort.is_none() && Sort::ALL.iter().any(|s| s.key() == sort) {
        shown.sort = Some(sort.to_string());
    }
    if shown.group.is_none() {
        shown.group = Group::parse(Some(group)).map(|g| g.key().to_string());
    }
}

impl View {
    fn order(&self) -> Sort {
        Sort::parse(self.sort.as_deref())
    }

    fn tagged(&self) -> Option<Tag> {
        Tag::parse(self.tag.as_deref())
    }

    fn grouping(&self) -> Option<Group> {
        Group::parse(self.group.as_deref())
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
            tag: self.tag.clone(),
            group: self.group.clone(),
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
        if let Some(tag) = self.tagged() {
            add("tag", tag.key());
        }
        let order = self.order();
        if order != Sort::Newest {
            add("sort", order.key());
        }
        if let Some(group) = self.grouping() {
            add("group", group.key());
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
        notes: Vec::new(),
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
pub(super) fn initial(author: &str) -> String {
    author
        .trim_start_matches('@')
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".to_string())
}

// The same colour for a name everywhere, a project's in the sidebar too.
pub(super) fn tone(name: &str) -> &'static str {
    const TONES: [&str; 7] = ["k0", "k1", "k2", "k3", "k4", "k5", "k6"];
    let mut h: i32 = 0;
    for unit in name.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    TONES[(h.unsigned_abs() % 7) as usize]
}

// The projects whose mail the viewer reads, with how much waits unread.
pub(super) fn unread_total(app: &App, viewer: &Viewer) -> ag_core::Result<i64> {
    let mode = &app.server;
    let Ok(by) = person(viewer) else {
        return Ok(0);
    };
    let reach = app.reach(viewer)?;
    let projects = reach.readable(docs::projects(&app.home)?);
    let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut total = 0;
    for project in projects {
        total += db.unread_mail(by, &project)?;
    }
    Ok(total)
}

// A conversation with mail that waits on the viewer.
#[derive(Clone)]
pub(super) struct Waiting {
    pub(super) project: String,
    pub(super) room: String,
    pub(super) subject: String,
    // The message that the conversation starts with.
    pub(super) thread: i64,
    // Its oldest message that waits, with its text, and who wrote the newest
    // of them, when.
    pub(super) first: i64,
    pub(super) body: String,
    pub(super) author: String,
    pub(super) at: i64,
    // Questions in it that wait on the viewer's answers.
    pub(super) questions: i64,
    pub(super) unread: bool,
    pub(super) task: bool,
    pub(super) messages: Vec<Pointer>,
}

// What one waiting message points at.
#[derive(Clone)]
pub(super) struct Pointer {
    // It asks the viewer something in its own text.
    pub(super) asks: bool,
    // The docs of its project it links, and those that ask the viewer.
    pub(super) docs: Vec<String>,
    pub(super) asking: Vec<String>,
    pub(super) approvals: Vec<i64>,
}

impl Waiting {
    pub(super) fn href(&self) -> String {
        let (project, id) = (&self.project, self.first);
        format!("/p/{project}/mail?m={id}#m{id}")
    }
}

// The approvals a mail links by their address, or by their former place on
// the Approvals page.
fn linked_approvals(body: &str) -> Vec<i64> {
    body.split("/approvals")
        .skip(1)
        .filter_map(|rest| rest.strip_prefix("#a").or(rest.strip_prefix('/')))
        .filter_map(|rest| {
            let digits = rest.find(|c: char| !c.is_ascii_digit());
            rest[..digits.unwrap_or(rest.len())].parse().ok()
        })
        .collect()
}

// Mail that could not be read: of one project, or none for all of the mail.
pub(super) type Lost = (Option<String>, String);

// The conversations that wait on the viewer, by the same rule as the page's
// Needs you, over all of their mail, and what could not be read. Only a
// person has mail that waits here.
pub(super) fn waiting(
    db: &Db,
    home: &Home,
    catalog: Option<&Catalog>,
    by: &Actor,
) -> (Vec<Waiting>, Vec<Lost>) {
    if by.agent.is_some() {
        return (Vec::new(), Vec::new());
    }
    let mut failed = Vec::new();
    let mut asks = DocAsks::new(home, catalog);
    let open = |m: &Message| asks.of(&m.body, &m.project).iter().any(|d| d.open > 0);
    let found = match db.waiting_mail(by, open) {
        Ok(found) => found,
        Err(e) => return (Vec::new(), vec![(None, e.to_string())]),
    };
    let now = view::now();
    let mut waits: Vec<Waiting> = Vec::new();
    let mut slot: std::collections::HashMap<i64, usize> = std::collections::HashMap::new();
    for (m, first) in &found {
        let row = match message_row(db, &mut asks, now, &by.person, m, false) {
            Ok(row) => row,
            Err(e) => {
                let why = format!("{} #{}: {e}", m.project, m.id);
                failed.push((Some(m.project.clone()), why));
                continue;
            }
        };
        let mut row = [row];
        mark_needs(&mut row);
        let [row] = row;
        if !row.needs {
            continue;
        }
        let pointer = Pointer {
            asks: !row.answered && row.questions > 0,
            docs: asks.names(&m.body, &m.project),
            asking: row
                .docs
                .iter()
                .filter(|d| d.open > 0)
                .map(|d| d.name.clone())
                .collect(),
            approvals: linked_approvals(&m.body),
        };
        let at = *slot.entry(first.id).or_insert_with(|| {
            waits.push(Waiting {
                project: m.project.clone(),
                room: m.room.clone(),
                subject: threads::subject(&first.body),
                thread: first.id,
                first: m.id,
                body: m.body.clone(),
                author: String::new(),
                at: 0,
                questions: 0,
                unread: false,
                task: false,
                messages: Vec::new(),
            });
            waits.len() - 1
        });
        let thread = &mut waits[at];
        // A doc that more than one message links asks once.
        let known = |name: &String| thread.messages.iter().any(|p| p.asking.contains(name));
        let in_docs = row.docs.iter().filter(|d| !known(&d.name)).map(|d| d.open);
        let asked = in_docs.sum::<i64>() + if pointer.asks { row.questions } else { 0 };
        thread.author = m.author.clone();
        thread.at = m.created_at;
        thread.questions += asked;
        thread.unread |= row.unread;
        thread.task |= row.unread && row.task.is_some();
        thread.messages.push(pointer);
    }
    failed.extend(asks.unread.into_iter().map(|(p, why)| (Some(p), why)));
    (waits, failed)
}

// The most messages the inbox of every project reads, newest kept.
const SHOWN_ALL: usize = 300;

// Mail opens on one inbox: every project's conversations, newest first,
// with what waits on the viewer above the rest. Projects and rooms filter
// it; none is a door to go through first.
pub(super) async fn index(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Query(mut shown): Query<View>,
    Query(picked): Query<Picked>,
) -> Response {
    // The filter form sends its project and room here, and the page that
    // shows them is the project's own.
    if picked.project.is_some() {
        return super::identity::see_other(&filtered(shown, &picked).href(), None);
    }
    shown.scope = None;
    remembered(&headers, &mut shown);
    blocking(move || render_page(&app, &viewer, &shown, None)).await
}

// The view the filter form asks for. In every project's inbox a room
// comes as "project/room", which picks its project too.
fn filtered(shown: View, picked: &Picked) -> View {
    let some = |s: Option<&String>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let was_project = some(picked.was_project.as_ref());
    let was_room = some(picked.was_room.as_ref());
    let mut project = some(picked.project.as_ref());
    let mut room = some(shown.room.as_ref());
    match room.as_deref().and_then(|r| r.split_once('/')) {
        Some((p, r)) => {
            let (p, r) = (p.to_string(), r.to_string());
            match &project {
                None => {
                    project = Some(p);
                    room = Some(r);
                }
                Some(chosen) if *chosen == p => room = Some(r),
                Some(_) => room = None,
            }
        }
        None if project != was_project => room = None,
        None => {}
    }
    // A name the server would refuse in its path leaves the project out.
    let project = project.filter(|p| docs::check_part(p).is_ok());
    let channel = if project == was_project && room == was_room {
        some(shown.channel.as_ref())
    } else {
        None
    };
    View {
        scope: project,
        room,
        channel,
        m: None,
        ..shown
    }
}

// The same inbox, filtered to one project, where its rooms are steered.
pub(super) async fn page(
    State(app): Shared,
    viewer: Viewer,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(mut shown): Query<View>,
) -> Response {
    shown.scope = Some(project);
    remembered(&headers, &mut shown);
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
    super::side::load();
    let mode = &app.server;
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
        let (place, mut found): (&'static str, Vec<Message>) = match here {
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
        // A conversation the address names is read whole, in the room and
        // the channel that the list shows: it may have begun before the
        // messages that the list goes back to.
        if let Some(id) = shown.m {
            let read = sources
                .iter()
                .filter(|s| scope.as_deref().is_none_or(|p| p == s.name))
                .map(|s| db.conversation(&by, &s.name, id))
                .find(|read| !matches!(read, Err(e) if e.kind() == ErrorKind::NotFound));
            if let Some(read) = read {
                let have: std::collections::HashSet<i64> = found.iter().map(|m| m.id).collect();
                found.extend(read?.into_iter().filter(|m| {
                    !have.contains(&m.id)
                        && picked.is_none_or(|r| r.name == m.room)
                        && channel.as_ref().is_none_or(|c| *c == m.channel)
                }));
                found.sort_by_key(|m| m.id);
            }
        }
        let view = shown.showing().unwrap_or(place);
        let mut rows = Vec::new();
        let catalog = Catalog::open(&app.home)
            .inspect_err(|e| eprintln!("ag: cannot read the docs that mail links: {e}"))
            .ok();
        let mut asks = DocAsks::new(&app.home, catalog.as_ref());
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
        let answered_of = |t: &threads::Thread| {
            t.members.iter().any(|&i| rows[i].asked())
                && t.members.iter().all(|&i| rows[i].open_questions() == 0)
        };
        let new_of = |t: &threads::Thread| {
            t.members
                .iter()
                .any(|&i| rows[i].for_you && rows[i].unread && !rows[i].closed)
        };
        let task_of = |t: &threads::Thread| t.members.iter().any(|&i| rows[i].task.is_some());
        let tagged = |t: &threads::Thread, tag: Tag| match tag {
            Tag::Questions => asks_of(t),
            Tag::Answered => answered_of(t),
            Tag::New => new_of(t),
            Tag::Task => task_of(t),
        };
        let shown_tab: Vec<usize> = (0..convs.len())
            .filter(|&i| match shown.showing() {
                Some("unread") => unread_of(&convs[i]),
                Some("needs") => needs_of(&convs[i]),
                Some("questions") => asks_of(&convs[i]),
                _ => true,
            })
            .collect();
        // Each tag counts what the tab shows, so its number is what picking
        // it leaves.
        let tag_counts: Vec<(Tag, usize)> = Tag::ALL
            .iter()
            .map(|&tag| {
                let n = shown_tab
                    .iter()
                    .filter(|&&i| tagged(&convs[i], tag))
                    .count();
                (tag, n)
            })
            .collect();
        let tag = shown.tagged();
        let mut display: Vec<usize> = shown_tab
            .into_iter()
            .filter(|&i| tag.is_none_or(|tag| tagged(&convs[i], tag)))
            .collect();
        let grouping = shown.grouping();
        // In the default order what waits on the viewer comes first; the
        // sort is stable, so each part stays newest first. An order the
        // viewer picks, a tag and groups keep their own order instead.
        let pin = shown.showing().is_none()
            && tag.is_none()
            && grouping.is_none()
            && order == Sort::Newest;
        if pin {
            display.sort_by_key(|&i| !needs_of(&convs[i]));
        }
        let pinned = if pin {
            display.iter().filter(|&&i| needs_of(&convs[i])).count()
        } else {
            0
        };
        let every = scope.is_none();
        // A conversation's group: its project, or its room ("project ·
        // room" when the list shows every project).
        let group_of = |ci: usize| {
            let root = &rows[convs[ci].root()];
            match grouping {
                Some(Group::Project) => root.project.clone(),
                Some(Group::Room) if every => format!("{} · {}", root.project, root.room),
                Some(Group::Room) => root.room.clone(),
                None => String::new(),
            }
        };
        // Groups come in the order their first conversation does, and each
        // keeps the list's order inside, so Previous and Next follow what
        // the page shows.
        let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
        if grouping.is_some() {
            for &ci in &display {
                let key = group_of(ci);
                match groups.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, members)) => members.push(ci),
                    None => groups.push((key, vec![ci])),
                }
            }
            display = groups.iter().flat_map(|(_, m)| m.iter().copied()).collect();
        }
        let needs = convs.iter().filter(|t| needs_of(t)).count();
        let unread_threads = convs.iter().filter(|t| unread_of(t)).count();
        let asking = convs.iter().filter(|t| asks_of(t)).count();
        let open_at = shown.m.and_then(|id| {
            convs
                .iter()
                .position(|t| t.members.iter().any(|&i| rows[i].id == id))
        });
        let row_of = |ci: usize| thread_row(shown, &rows, &convs[ci], every, open_at == Some(ci));
        let title = match (tag, view) {
            (Some(tag), _) => tag.label(),
            (None, "unread") => "Unread",
            (None, "needs") => "Needs you",
            (None, "questions") => "Open questions",
            (None, "room") => "Mail in this room",
            (None, "channel") => "Mail in this channel",
            _ => "All mail",
        };
        let section = |title: &str, id: &str, members: &[usize]| Section {
            title: title.to_string(),
            id: id.to_string(),
            threads: members.iter().map(|&i| row_of(i)).collect(),
            group: false,
            unread: members.iter().filter(|&&i| unread_of(&convs[i])).count(),
        };
        let sections = if grouping.is_some() {
            groups
                .iter()
                .map(|(key, members)| Section {
                    group: true,
                    ..section(key, &group_id(key), members)
                })
                .collect()
        } else if pinned > 0 && pinned < display.len() {
            vec![
                section("Needs you", "needs-you", &display[..pinned]),
                section("Everything else", "everything-else", &display[pinned..]),
            ]
        } else {
            vec![section(
                if pinned > 0 { "Needs you" } else { title },
                "conversations",
                &display,
            )]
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
                    m.notes = noted(&db, &by, &project, m)?;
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
        let project_opts = sources
            .iter()
            .filter(|s| !s.live.is_empty() || s.unread > 0 || scope.as_deref() == Some(&s.name))
            .map(|s| Opt {
                value: s.name.clone(),
                label: if s.unread > 0 {
                    format!("{} ({} unread)", s.name, s.unread)
                } else {
                    s.name.clone()
                },
                on: scope.as_deref() == Some(&s.name),
            })
            .collect();
        // In one project its rooms go by name, its deleted ones too; across
        // projects a room is "project/room", which picks its project.
        let room_opts = sources
            .iter()
            .filter(|s| scope.as_deref().is_none_or(|p| p == s.name))
            .map(|s| RoomGroup {
                project: s.name.clone(),
                rooms: s
                    .live
                    .iter()
                    .chain(gone.iter().filter(|_| scope.is_some()))
                    .map(|r| Opt {
                        value: if every {
                            format!("{}/{}", s.name, r.name)
                        } else {
                            r.name.clone()
                        },
                        label: match r.state {
                            RoomState::Open => r.name.clone(),
                            RoomState::Closing => format!("{} (closing)", r.name),
                            RoomState::Archived => format!("{} (archived)", r.name),
                            RoomState::Deleted => format!("{} (deleted)", r.name),
                        },
                        on: picked_name == Some(r.name.as_str()),
                    })
                    .collect(),
            })
            .filter(|g| !g.rooms.is_empty())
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
            None => Layout::new("Mail", vec![home_crumb(), Crumb::here("Mail")]).headed(),
        }
        .with_section("mail");
        Ok(MailPage {
            layout,
            unread,
            needs,
            me,
            view,
            tabs,
            room: picked
                .map(|r| room_row(now, r, true, shown.to(Some(&r.name), None, None).href())),
            channel: channel.clone(),
            writable,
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
            project_opts,
            room_opts,
            tag_opts: tag_counts
                .iter()
                .map(|&(t, n)| Opt {
                    value: t.key().to_string(),
                    label: format!("{} ({n})", t.label()),
                    on: tag == Some(t),
                })
                .collect(),
            group_opts: Group::ALL
                .iter()
                .map(|&g| Opt {
                    value: g.key().to_string(),
                    label: g.label().to_string(),
                    on: grouping == Some(g),
                })
                .collect(),
            tag: tag.map(Tag::key),
            group: grouping.map(Group::key),
            filtered: scope.is_some() || tag.is_some(),
            clear_href: View {
                show: shown.show.clone(),
                sort: shown.sort.clone(),
                group: shown.group.clone(),
                ..View::default()
            }
            .href(),
            list_href: shown.reading(None).href(),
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

// The copies of the sender's notes one message carries.
fn noted(db: &Db, by: &Actor, project: &str, m: &MessageRow) -> ag_core::Result<Vec<NoteChip>> {
    Ok(db
        .mail_notes(by, project, m.id)?
        .iter()
        .map(|n| NoteChip::of(n, &format!("m{}", m.id)))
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
    back_tag: String,
    #[serde(default)]
    back_group: String,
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
        tag: some(&form.back_tag),
        group: some(&form.back_group),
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
    let mode = &app.server;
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
                    notes: notes_api::copies(&app.home, by, &form.body)?,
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
                    notes: notes_api::copies(&app.home, by, &form.body)?,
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
            "back_tag" => &mut form.back_tag,
            "back_group" => &mut form.back_group,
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
                let notes = notes_api::copies(&app.home, by, &form.body)?;
                let sent = db.reply_mail_with(
                    by,
                    &project,
                    id,
                    form.body.trim_end(),
                    &names(&form.to),
                    notes,
                )?;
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
                        notes: notes_api::copies(&app.home, by, &form.body)?,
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
