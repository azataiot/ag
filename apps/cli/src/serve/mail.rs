// The mailroom in the browser: a project's rooms with their state, the
// channels and direct threads in them, who answers to which @name, and the
// mail itself. People read all of a project's mail here, write in any room,
// and open, close, archive, delete and restore rooms. Every write is a form
// post from this site's own pages, made as the signed-in person, never as an
// agent.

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
use serde::Deserialize;
use threads::{Item, Sort};

// How many messages a view shows, newest last.
const SHOWN: usize = 100;

pub(super) struct ProjectRow {
    name: String,
    unread: i64,
    rooms: usize,
    open: usize,
}

#[derive(Template)]
#[template(path = "mail-index.html")]
struct IndexPage {
    layout: Layout,
    projects: Vec<ProjectRow>,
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
    // The viewer answered them before.
    answered: bool,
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
    room: String,
    label: String,
    subject: String,
    snippet: String,
    when: Ago,
    unread: bool,
    for_you: bool,
    task: bool,
}

pub(super) struct SortChoice {
    key: &'static str,
    label: &'static str,
    on: bool,
}

// One conversation, open to read.
pub(super) struct Reading {
    // The message the address names.
    focus: i64,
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
}

#[derive(Template)]
#[template(path = "mail.html")]
struct ProjectPage {
    layout: Layout,
    project: String,
    me: String,
    unread: i64,
    view: &'static str,
    // The room and channel the page shows, if any.
    room: Option<RoomRow>,
    channel: Option<String>,
    rooms: Vec<RoomRow>,
    deleted: Vec<RoomRow>,
    channels: Vec<ChannelRow>,
    agents: Vec<AgentRow>,
    threads: Vec<ThreadRow>,
    // How many messages the conversations hold.
    shown: usize,
    reading: Option<Reading>,
    // Why the conversation the address names is not shown.
    note: Option<String>,
    sort: &'static str,
    sorts: Vec<SortChoice>,
    all_href: String,
    unread_href: String,
    list_href: String,
    has_mermaid: bool,
    mermaid: &'static str,
    mail_script_href: &'static str,
    // Rooms that take mail, for the compose form.
    writable: Vec<String>,
    may_write: bool,
    // A message after a write the server refused.
    error: Option<String>,
}

#[derive(Deserialize, Default, Clone)]
pub(super) struct View {
    #[serde(default)]
    room: Option<String>,
    #[serde(default)]
    channel: Option<String>,
    // "unread" for the viewer's own unread mail.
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

    // Another view in the same order.
    fn to(&self, room: Option<&str>, channel: Option<&str>, show: Option<&str>) -> View {
        View {
            room: room.map(str::to_string),
            channel: channel.map(str::to_string),
            show: show.map(str::to_string),
            sort: self.sort.clone(),
            m: None,
        }
    }

    // This view with a conversation open, or with none.
    fn reading(&self, m: Option<i64>) -> View {
        View { m, ..self.clone() }
    }

    // The page's own address for this view, from names the server checked.
    fn href(&self, project: &str) -> String {
        let mut out = format!("/p/{project}/mail");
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
        if let Some(room) = &self.room {
            add("room", room);
        }
        if let Some(channel) = &self.channel {
            add("channel", channel);
        }
        if self.show.as_deref() == Some("unread") {
            add("show", "unread");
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
    now: i64,
    me: &str,
    m: &Message,
    closed: bool,
) -> ag_core::Result<MessageRow> {
    let receipts = db.receipts(m.id)?;
    let mine = receipts.iter().find(|r| r.member == me);
    Ok(MessageRow {
        id: m.id,
        html: String::new(),
        snippet: String::new(),
        open: false,
        initial: initial(&m.author),
        tone: tone(&m.author),
        auto_read: false,
        quoted: Vec::new(),
        asks: false,
        answered: false,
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

pub(super) async fn index(State(app): Shared, viewer: Viewer) -> Response {
    blocking(move || {
        let Some(mode) = &app.server else {
            return no_server(&app);
        };
        let by = match person(&viewer) {
            Ok(by) => by.clone(),
            Err((status, why)) => return app.fail(status, why),
        };
        let found = (|| -> ag_core::Result<Vec<ProjectRow>> {
            let reach = app.reach(&viewer)?;
            let projects = reach.readable(docs::projects(&app.home)?);
            let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
            let mut rows = Vec::new();
            for name in projects {
                let rooms = db.rooms(&by, &name, false)?;
                rows.push(ProjectRow {
                    unread: db.unread_mail(&by, &name)?,
                    open: rooms
                        .iter()
                        .filter(|r| matches!(r.state, RoomState::Open | RoomState::Closing))
                        .count(),
                    rooms: rooms.len(),
                    name,
                });
            }
            Ok(rows)
        })();
        let projects = match found {
            Ok(rows) => rows,
            Err(e) => return app.fail_error(&e),
        };
        let unread: i64 = projects.iter().map(|p| p.unread).sum();
        let layout = Layout::new("Mail", vec![home_crumb(), Crumb::here("Mail")])
            .with_badge(unread as usize)
            .with_section("mail");
        render(IndexPage { layout, projects })
    })
    .await
}

fn no_server(app: &App) -> Response {
    app.fail(
        StatusCode::NOT_FOUND,
        "mail lives on an ag server, and this is a store's web view",
    )
}

pub(super) async fn page(
    State(app): Shared,
    viewer: Viewer,
    Path(project): Path<String>,
    Query(shown): Query<View>,
) -> Response {
    blocking(move || render_page(&app, &viewer, &project, &shown, None)).await
}

fn render_page(
    app: &App,
    viewer: &Viewer,
    project: &str,
    shown: &View,
    error: Option<String>,
) -> Response {
    let Some(mode) = &app.server else {
        return no_server(app);
    };
    let by = match person(viewer) {
        Ok(by) => by.clone(),
        Err((status, why)) => return app.fail(status, why),
    };
    let built = (|| -> ag_core::Result<ProjectPage> {
        docs::check_part(project)?;
        let reach = app.reach(viewer)?;
        if !reach.can(project, Level::Read) {
            return Err(ag_core::Error::not_found(format!("no project {project}")));
        }
        let may_write = reach.can(project, Level::Write);
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        let now = view::now();
        let me = db.mail_self(&by, project)?;
        let live = db.rooms(&by, project, false)?;
        let gone = db.rooms(&by, project, true)?;
        let picked = shown
            .room
            .as_deref()
            .and_then(|name| live.iter().chain(gone.iter()).find(|r| r.name == name));
        if shown.room.is_some() && picked.is_none() {
            return Err(ag_core::Error::not_found(format!(
                "no room {} in {project}",
                shown.room.as_deref().unwrap_or_default()
            )));
        }
        let channels = match picked {
            Some(room) if room.state != RoomState::Deleted => {
                db.channels(&by, project, &room.name)?
            }
            _ => Vec::new(),
        };
        let channel = shown
            .channel
            .as_deref()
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
        let closed_room = |name: &str| {
            live.iter()
                .chain(gone.iter())
                .find(|r| r.name == name)
                .is_none_or(|r| matches!(r.state, RoomState::Archived | RoomState::Deleted))
        };
        let (view, found): (&'static str, Vec<Message>) = if shown.show.as_deref() == Some("unread")
        {
            let items = db.inbox(
                &by,
                project,
                &MailFilter {
                    unread: true,
                    ..limit.clone()
                },
            )?;
            ("unread", items.into_iter().map(|i| i.message).collect())
        } else if let (Some(room), Some(channel)) = (picked, &channel) {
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
        };
        let mut rows = Vec::new();
        for m in &found {
            rows.push(message_row(&db, now, &me, m, closed_room(&m.room))?);
        }
        let items: Vec<Item> = rows
            .iter()
            .map(|r| Item {
                id: r.id,
                reply_to: r.reply_to,
                room: r.room.clone(),
                author: r.author.clone(),
                unread: r.unread,
            })
            .collect();
        let order = shown.order();
        let mut convs = threads::group(&items);
        threads::sort(&mut convs, &items, order);
        let thread_rows: Vec<ThreadRow> = convs
            .iter()
            .map(|t| thread_row(project, shown, &rows, t))
            .collect();
        let count = rows.len();
        let (reading, note) = match shown.m {
            None => (None, None),
            Some(id) => match convs
                .iter()
                .position(|t| t.members.iter().any(|&i| rows[i].id == id))
            {
                Some(at) => {
                    let mut reading =
                        read_conversation(project, shown, at, &convs, rows, &found, &me);
                    for m in reading.messages.iter_mut().filter(|m| m.open) {
                        m.quoted = quoted(&db, &by, project, now, m)?;
                    }
                    (Some(reading), None)
                }
                None => (
                    None,
                    Some(format!(
                        "Message #{id} is not among the newest {SHOWN} messages here."
                    )),
                ),
            },
        };
        let has_mermaid = reading.as_ref().is_some_and(|r| {
            r.messages
                .iter()
                .any(|m| m.html.contains("language-mermaid"))
        });
        let agents = db
            .agent_names(&by, project)?
            .iter()
            .map(|a| agent_row(now, a))
            .collect();
        Ok(ProjectPage {
            layout: Layout::new(
                &format!("Mail in {project}"),
                vec![home_crumb(), project_crumb(project), Crumb::here("Mail")],
            )
            .with_section("mail"),
            project: project.to_string(),
            unread: db.unread_mail(&by, project)?,
            me,
            view,
            room: picked.map(|r| {
                room_row(
                    now,
                    r,
                    true,
                    shown.to(Some(&r.name), None, None).href(project),
                )
            }),
            channel: channel.clone(),
            writable: live
                .iter()
                .filter(|r| matches!(r.state, RoomState::Open | RoomState::Closing))
                .map(|r| r.name.clone())
                .collect(),
            rooms: live
                .iter()
                .map(|r| {
                    room_row(
                        now,
                        r,
                        picked.is_some_and(|p| p.id == r.id),
                        shown.to(Some(&r.name), None, None).href(project),
                    )
                })
                .collect(),
            deleted: gone
                .iter()
                .map(|r| {
                    room_row(
                        now,
                        r,
                        picked.is_some_and(|p| p.id == r.id),
                        shown.to(Some(&r.name), None, None).href(project),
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
                    href: shown.to(Some(&c.room), Some(&c.name), None).href(project),
                    topic: c.topic.clone(),
                    direct: c.kind == ChannelKind::Direct,
                    people_only: c.people_only,
                    on: channel.as_deref() == Some(c.name.as_str()),
                })
                .collect(),
            agents,
            threads: thread_rows,
            shown: count,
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
            all_href: shown.to(None, None, None).href(project),
            unread_href: shown.to(None, None, Some("unread")).href(project),
            list_href: shown.reading(None).href(project),
            has_mermaid,
            mermaid: super::pages::MERMAID,
            mail_script_href: &crate::assets::MAIL_JS.href,
            may_write,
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
fn thread_row(project: &str, shown: &View, rows: &[MessageRow], t: &threads::Thread) -> ThreadRow {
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
        href: shown.reading(Some(root.id)).href(project),
        senders: who,
        count: t.members.len(),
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
        for_you: members().any(|m| m.for_you),
        task: members().any(|m| m.task.is_some()),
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

// The conversation at `at` in the list, open to read, with the message
// the address names open and the rest folded unless unread or newest.
fn read_conversation(
    project: &str,
    shown: &View,
    at: usize,
    convs: &[threads::Thread],
    rows: Vec<MessageRow>,
    found: &[Message],
    me: &str,
) -> Reading {
    // The message asked for: it is in this conversation.
    let focus = shown.m.unwrap_or_default();
    let t = &convs[at];
    let first = &found[t.root()];
    let latest = &rows[t.latest()];
    let open_at = |n: usize| shown.reading(Some(rows[convs[n].root()].id)).href(project);
    let prev = at.checked_sub(1).map(open_at);
    let next = (at + 1 < convs.len()).then(|| open_at(at + 1));
    let subject = threads::subject(&rows[t.root()].body);
    let label = rows[t.root()].label.clone();
    let (reply_to, reply_author, closed) = (latest.id, latest.author.clone(), latest.closed);
    let room = first.room.clone();
    let room_href = shown.to(Some(&room), None, None).href(project);
    let label_href = (!first.channel.is_empty()).then(|| {
        shown
            .to(Some(&room), Some(&first.channel), None)
            .href(project)
    });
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
                let asked = !docs::mail_questions(&m.body).0.is_empty();
                m.asks = asked && !m.closed && found[i].to.iter().any(|t| t == me);
                let prior = found
                    .iter()
                    .rev()
                    .filter(|r| r.reply_to == Some(m.id) && r.author == me)
                    .filter_map(|r| docs::answers_in(&r.body))
                    .find(|sheet| sheet.message == m.id)
                    .map(|sheet| sheet.answers)
                    .unwrap_or_default();
                m.answered = !prior.is_empty();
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
        subject,
        room,
        room_href,
        label,
        label_href,
        pos: at + 1,
        total: convs.len(),
        prev,
        next,
        messages,
        reply_to,
        reply_author,
        closed,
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

fn back(form: &SendForm) -> View {
    let some = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_string());
    View {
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
fn write<F>(app: &App, viewer: &Viewer, project: &str, shown: View, anchor: F) -> Response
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
            let mut href = shown.href(project);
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
                project,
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
        let shown = back(&form);
        write(&app, &viewer, &project, shown, |db, by| {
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
        let shown = back(&form);
        match action.as_str() {
            "reply" => write(&app, &viewer, &project, shown, |db, by| {
                let sent =
                    db.reply_mail(by, &project, id, form.body.trim_end(), &names(&form.to))?;
                Ok(Some(format!("m{}", sent.id)))
            }),
            "read" => write(&app, &viewer, &project, shown, |db, by| {
                db.read_mail(by, &project, id)?;
                Ok(Some(format!("m{id}")))
            }),
            "forward" => write(&app, &viewer, &project, shown.clone(), |db, by| {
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
                Ok(Some(format!("@{}#m{}", at.href(&project), sent.id)))
            }),
            "answer" => write(&app, &viewer, &project, shown, |db, by| {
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
            room: Some(name.clone()),
            ..View::default()
        };
        write(&app, &viewer, &project, shown, |db, by| {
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
            room: Some(room.clone()),
            ..View::default()
        };
        let act = |f: fn(&Db, &Actor, &str, &str) -> ag_core::Result<Room>| {
            let room = room.clone();
            let project = project.clone();
            move |db: &Db, by: &Actor| f(db, by, &project, &room).map(|_| None)
        };
        match action.as_str() {
            "close" => write(&app, &viewer, &project, shown, act(Db::close_room)),
            "archive" => write(&app, &viewer, &project, shown, act(Db::archive_room)),
            "reopen" => write(&app, &viewer, &project, shown, act(Db::reopen_room)),
            "restore" => write(&app, &viewer, &project, shown, act(Db::restore_room)),
            // A deleted room's page shows when its mail goes for good,
            // with its restore.
            "delete" => write(&app, &viewer, &project, shown, |db, by| {
                db.delete_room(by, &project, &room, form.confirm.trim())?;
                Ok(None)
            }),
            "hops" => write(&app, &viewer, &project, shown, |db, by| {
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
            room: Some("fix".to_string()),
            channel: Some("@a+@b".to_string()),
            ..View::default()
        };
        assert_eq!(
            view.href("demo"),
            "/p/demo/mail?room=fix&channel=%40a%2B%40b"
        );
        assert_eq!(View::default().href("demo"), "/p/demo/mail");
    }
}
