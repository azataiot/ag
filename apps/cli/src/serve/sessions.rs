// The agent sessions of Work: those that work now and those seen lately, in
// the projects the viewer reads, and one session's page. Each shows its name
// in mail, its harness, the person who started it, the machine, branch and
// worktree its hooks named, what its hooks last said, the tasks it holds and
// the rooms its name was taken for. A person ends a session of their own
// that still counts as working, such as one that stopped without ending and
// holds a mail name the agent's next session wants. That takes two steps:
// the session's page leads to one that says what End does, and the server
// refuses a post that does not confirm the session by its id.

use super::approvals::ApprovalRow;
use super::work::{self, Head, View, Work};
use super::{App, Shared, Viewer, blocking, home_crumb, project_crumb, render, same_origin};
use crate::view::{self, Ago, Badge, Crumb, Layout};
use ag_core::ErrorKind;
use ag_core::server::db::{AgentName, Reach, Session, Task, TaskState};
use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

// How far back the page looks for sessions that stopped, and how many.
const LATELY: i64 = 24 * 3600;
const LATELY_SHOWN: usize = 50;

pub(super) struct TaskRef {
    pub(super) id: i64,
    pub(super) title: String,
    pub(super) project: String,
}

pub(super) struct RoomRef {
    pub(super) project: String,
    pub(super) name: String,
    pub(super) href: String,
}

// Why a session cannot go on, as far as ag knows, and where to answer it.
pub(super) struct Reason {
    pub(super) text: String,
    pub(super) href: Option<String>,
}

pub(super) struct SessionRow {
    pub(super) id: String,
    // The @name it writes as in mail, or its harness's name before it took one.
    pub(super) name: String,
    pub(super) harness: String,
    pub(super) person: String,
    pub(super) machine: String,
    // Where it works, or else where it took its name.
    pub(super) project: Option<String>,
    pub(super) mail: Option<String>,
    pub(super) branch: Option<String>,
    pub(super) worktree: Option<String>,
    pub(super) badge: Badge,
    pub(super) note: Option<String>,
    pub(super) reason: Option<Reason>,
    // How long it has been blocked, since the answer to a block may not
    // reach ag.
    pub(super) blocked_for: Option<String>,
    pub(super) seen: Ago,
    pub(super) started: Ago,
    pub(super) ended: Option<Ago>,
    // None when the tasks could not be read.
    pub(super) tasks: Option<Vec<TaskRef>>,
    pub(super) rooms: Vec<RoomRef>,
    // What its name leaves out, where the rows of a page differ in it.
    pub(super) about: String,
    // Another row has its name, so its person and its machine show.
    pub(super) namesake: bool,
    // Another row looks the same, so this one shows its id.
    pub(super) twin: bool,
    // The viewer started it and it still works, so they may end it.
    pub(super) may_end: bool,
}

const UNKNOWN: &str = "state not known";

impl SessionRow {
    // Its hooks have not said what it does.
    pub(super) fn is_unknown(&self) -> bool {
        self.badge.label == UNKNOWN
    }

    pub(super) fn is_blocked(&self) -> bool {
        self.badge.label == "blocked"
    }

    // False too when no one can say, so such a session never folds away.
    pub(super) fn has_no_task(&self) -> bool {
        self.tasks.as_ref().is_some_and(Vec::is_empty)
    }

    // The room it stands under in its project.
    pub(super) fn room(&self) -> Option<&RoomRef> {
        self.rooms
            .iter()
            .find(|r| Some(&r.project) == self.project.as_ref())
    }
}

// Two sessions of one name differ in their person or their machine, and else
// only in their id.
pub(super) fn tell_apart<'a>(rows: impl IntoIterator<Item = &'a mut SessionRow>) {
    let mut rows: Vec<&mut SessionRow> = rows.into_iter().collect();
    let several = |of: fn(&SessionRow) -> &str| {
        let all: HashSet<&str> = rows.iter().map(|r| of(r)).collect();
        all.len() > 1
    };
    let (people, machines) = (several(|r| &r.person), several(|r| &r.machine));
    let mut names: HashMap<String, usize> = HashMap::new();
    let mut looks: HashMap<(String, String), usize> = HashMap::new();
    for row in &mut rows {
        let harness = (row.name != row.harness).then(|| row.harness.clone());
        let person = people.then(|| format!("started by {}", row.person));
        let machine = machines.then(|| format!("on {}", row.machine));
        let said: Vec<String> = [harness, person, machine].into_iter().flatten().collect();
        row.about = said.join(", ");
        *names.entry(row.name.clone()).or_default() += 1;
        *looks
            .entry((row.name.clone(), row.about.clone()))
            .or_default() += 1;
    }
    for row in rows {
        row.namesake = names[&row.name] > 1;
        row.twin = looks[&(row.name.clone(), row.about.clone())] > 1;
    }
}

fn mail_href(project: &str, room: Option<&str>) -> String {
    let mut href = format!("/p/{project}/mail");
    if let Some(room) = room {
        href.push_str("?room=");
        href.push_str(
            &percent_encoding::utf8_percent_encode(room, percent_encoding::NON_ALPHANUMERIC)
                .to_string(),
        );
    }
    href
}

// What a session's hooks last said. A session that has said nothing itself has
// the state of the name it holds.
struct Said<'a> {
    state: Option<&'a str>,
    note: Option<&'a str>,
    at: Option<i64>,
}

impl<'a> Said<'a> {
    fn of(session: &'a Session, name: Option<&'a AgentName>) -> Said<'a> {
        match (&session.state, name) {
            (Some(state), _) => Said {
                state: Some(state),
                note: session.state_note.as_deref(),
                at: session.state_at,
            },
            (None, Some(name)) => Said {
                state: name.state.as_deref(),
                note: name.state_note.as_deref(),
                at: name.state_at,
            },
            (None, None) => Said {
                state: None,
                note: None,
                at: None,
            },
        }
    }
}

// What a session's hooks last said, or, without that, whether it ended.
fn badge(working: bool, session: &Session, said: &Said) -> Badge {
    let said = said.state.filter(|_| working);
    let (label, class) = match (said, working, session.ended_at) {
        (Some("working"), _, _) => ("working", "ok"),
        (Some("idle"), _, _) => ("idle", "draft"),
        (Some("blocked"), _, _) => ("blocked", "attn"),
        (Some("gone"), _, _) => ("gone", "no"),
        (Some(other), _, _) => (other, "draft"),
        (None, true, _) => (UNKNOWN, "draft"),
        (None, false, Some(_)) => ("ended", "draft"),
        (None, false, None) => ("quiet", "draft"),
    };
    Badge {
        label: label.to_string(),
        class,
    }
}

// What the rows of sessions are made of. Tasks or approvals that could not
// be read are none, and the rows then say that they do not know.
pub(super) struct Parts<'a> {
    pub(super) now: i64,
    pub(super) viewer: &'a Viewer,
    pub(super) reach: &'a Reach,
    pub(super) names: Vec<AgentName>,
    pub(super) tasks: Option<&'a [Task]>,
    pub(super) approvals: Option<&'a [ApprovalRow]>,
}

impl Parts<'_> {
    fn reason(&self, session: &Session, note: Option<&str>) -> Reason {
        let asks = self
            .approvals
            .and_then(|all| all.iter().find(|a| a.session == session.id));
        if let Some(a) = asks {
            return Reason {
                text: format!("waits for a yes: {}", a.subject.title),
                href: Some(super::approvals::href(a.id)),
            };
        }
        let text = match (note, self.approvals) {
            (Some(note), _) => note,
            (None, Some(_)) => "no reason given",
            (None, None) => "the reason could not be read",
        };
        Reason {
            text: text.to_string(),
            href: None,
        }
    }

    fn row(&self, s: &Session, working: bool) -> SessionRow {
        let (own, closed): (Vec<&AgentName>, Vec<&AgentName>) = self
            .names
            .iter()
            .filter(|n| n.session.as_deref() == Some(s.id.as_str()))
            .partition(|n| self.reach.reads(&n.project));
        // The name it goes by: the one it holds in the project it works in,
        // else any it holds.
        let main = own
            .iter()
            .find(|n| Some(&n.project) == s.project.as_ref())
            .or(own.first())
            .copied();
        let mut rooms: Vec<RoomRef> = own
            .iter()
            .filter_map(|n| {
                n.room.as_ref().map(|r| RoomRef {
                    project: n.project.clone(),
                    name: r.clone(),
                    href: mail_href(&n.project, Some(r)),
                })
            })
            .collect();
        // The room of the name it goes by comes first.
        rooms.sort_by_key(|r| {
            main.is_none_or(|n| n.project != r.project || n.room.as_ref() != Some(&r.name))
        });
        let said = Said::of(s, main);
        let badge = badge(working, s, &said);
        // Its words may be about a project that the viewer may not read.
        let theirs = main.is_some() || (closed.is_empty() && s.project.is_some());
        let note = said
            .note
            .filter(|n| working && theirs && !n.trim().is_empty())
            .map(str::to_string);
        let blocked = badge.label == "blocked";
        // Only a person ends sessions here, and only their own.
        let me = self.viewer.0.as_ref().filter(|by| by.agent.is_none());
        SessionRow {
            id: s.id.clone(),
            name: main.map_or_else(|| s.agent.clone(), |n| format!("@{}", n.name)),
            harness: s.agent.clone(),
            person: s.person.clone(),
            machine: s.machine.clone(),
            project: s.project.clone().or(main.map(|n| n.project.clone())),
            mail: main
                .map(|n| mail_href(&n.project, n.room.as_deref()))
                .or_else(|| s.project.as_deref().map(|p| mail_href(p, None))),
            branch: match (&s.branch, &s.head) {
                (Some(b), Some(h)) => Some(format!("{b}@{}", h.get(..7).unwrap_or(h))),
                (b, h) => b.clone().or(h.clone()),
            },
            worktree: s.worktree.clone(),
            reason: blocked.then(|| self.reason(s, note.as_deref())),
            note: note.filter(|_| !blocked),
            blocked_for: said
                .at
                .filter(|_| blocked)
                .and_then(|at| since(self.now, at)),
            badge,
            seen: view::ago(self.now, s.last_seen_at),
            started: view::ago(self.now, s.started_at),
            ended: s.ended_at.map(|at| view::ago(self.now, at)),
            tasks: self.tasks.map(|all| {
                all.iter()
                    .filter(|t| {
                        t.state == TaskState::Claimed
                            && t.holder_session.as_deref() == Some(s.id.as_str())
                    })
                    .map(|t| TaskRef {
                        id: t.id,
                        title: t.title.clone(),
                        project: t.project.clone(),
                    })
                    .collect()
            }),
            rooms,
            about: String::new(),
            namesake: false,
            twin: false,
            may_end: working && me.is_some_and(|by| by.person == s.person),
        }
    }
}

// "for 8 min", "for 2h" or "since 3 Dec"; nothing in the first minute.
fn since(now: i64, at: i64) -> Option<String> {
    let ago = view::ago(now, at).short;
    match now - at {
        ..60 => None,
        gap @ 60..3600 => Some(format!("for {} min", gap / 60)),
        3600..604_800 => Some(format!("for {ago}")),
        _ => Some(format!("since {ago}")),
    }
}

fn visible(reach: &Reach, session: &Session) -> bool {
    session.project.as_ref().is_none_or(|p| reach.reads(p))
}

pub(super) struct Found {
    pub(super) working: Vec<SessionRow>,
    pub(super) lately: Vec<SessionRow>,
}

// The sessions the viewer reads, the one seen last first.
pub(super) fn read(
    app: &App,
    viewer: &Viewer,
    reach: &Reach,
    tasks: Option<&[Task]>,
    approvals: Option<&[ApprovalRow]>,
) -> ag_core::Result<Found> {
    let now = view::now();
    let (working, recent, names) = {
        let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
        (
            db.working_sessions()?,
            db.recent_sessions(now - LATELY, LATELY_SHOWN)?,
            db.held_agent_names()?,
        )
    };
    let parts = Parts {
        now,
        viewer,
        reach,
        names,
        tasks,
        approvals,
    };
    let works: HashSet<&str> = working.iter().map(|s| s.id.as_str()).collect();
    Ok(Found {
        working: working
            .iter()
            .filter(|s| visible(reach, s))
            .map(|s| parts.row(s, true))
            .collect(),
        lately: recent
            .iter()
            .filter(|s| !works.contains(s.id.as_str()) && visible(reach, s))
            .map(|s| parts.row(s, false))
            .collect(),
    })
}

// How many sessions Work lists as blocked, for the Inbox.
pub(super) fn blocked(app: &App, viewer: &Viewer) -> ag_core::Result<usize> {
    let found = read(app, viewer, &app.reach(viewer)?, None, None)?;
    Ok(found.working.iter().filter(|s| s.is_blocked()).count())
}

#[derive(Template)]
#[template(path = "sessions.html")]
struct SessionsPage {
    layout: Layout,
    head: Head,
    found: Option<Found>,
}

pub(super) async fn list(
    State(app): Shared,
    viewer: Viewer,
    Query(query): Query<work::ViewQuery>,
) -> Response {
    blocking(move || {
        let mut work = match Work::read(&app, &viewer, query.project) {
            Ok(work) => work,
            Err(response) => return response,
        };
        let mut found = work.sessions.take();
        if let Some(found) = &mut found {
            tell_apart(found.working.iter_mut().chain(&mut found.lately));
        }
        let (layout, head) = work.head(View::Sessions);
        render(SessionsPage {
            layout,
            head,
            found,
        })
    })
    .await
}

#[derive(Template)]
#[template(path = "session.html")]
struct SessionPage {
    layout: Layout,
    s: SessionRow,
}

#[derive(Template)]
#[template(path = "session-end.html")]
struct EndPage {
    layout: Layout,
    s: SessionRow,
    // A post that did not confirm this session ended nothing.
    refused: bool,
}

// One session the viewer reads. One they may not read is not there.
fn one(app: &App, viewer: &Viewer, id: &str) -> ag_core::Result<SessionRow> {
    let reach = app.reach(viewer)?;
    let tasks = super::api::tasks::list(app, viewer, None, None)?;
    let (approvals, _) = super::approvals::rows(app, viewer, None)?;
    let (session, working, names) = {
        let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
        let session = db.session(id)?;
        let working = db.working_sessions()?.iter().any(|s| s.id == id);
        (session, working, db.held_agent_names()?)
    };
    if !visible(&reach, &session) {
        return Err(ag_core::Error::not_found(format!("no session {id}")));
    }
    let parts = Parts {
        now: view::now(),
        viewer,
        reach: &reach,
        names,
        tasks: Some(&tasks),
        approvals: Some(&approvals),
    };
    Ok(parts.row(&session, working))
}

fn crumbs(s: &SessionRow) -> Vec<Crumb> {
    let mut crumbs = vec![home_crumb()];
    crumbs.extend(s.project.as_deref().map(project_crumb));
    crumbs.push(Crumb::link(
        View::Sessions.name(),
        View::Sessions.href(s.project.as_deref()),
    ));
    crumbs
}

pub(super) async fn page(State(app): Shared, viewer: Viewer, Path(id): Path<String>) -> Response {
    blocking(move || {
        let s = match one(&app, &viewer, &id) {
            Ok(s) => s,
            Err(e) => return app.fail_error(&e),
        };
        let mut crumbs = crumbs(&s);
        crumbs.push(Crumb::here(&s.name));
        render(SessionPage {
            layout: Layout::new(&s.name, crumbs).with_section(View::Sessions.section()),
            s,
        })
    })
    .await
}

fn render_end(s: SessionRow, refused: bool) -> Response {
    super::side::load();
    let mut crumbs = crumbs(&s);
    crumbs.push(Crumb::link(&s.name, format!("/work/sessions/{}", s.id)));
    crumbs.push(Crumb::here("End"));
    let mut response = render(EndPage {
        layout: Layout::new(&format!("End {}", s.name), crumbs)
            .with_section(View::Sessions.section()),
        s,
        refused,
    });
    if refused {
        *response.status_mut() = StatusCode::BAD_REQUEST;
    }
    response
}

const NOT_YOURS: &str = "only the person who started a session ends it";

// Asks whether to end a session, and says what that does.
pub(super) async fn ask_end(
    State(app): Shared,
    viewer: Viewer,
    Path(id): Path<String>,
) -> Response {
    blocking(move || match one(&app, &viewer, &id) {
        Ok(s) if s.may_end => render_end(s, false),
        Ok(s) if s.ended.is_some() => {
            Redirect::to(&format!("/work/sessions/{}", s.id)).into_response()
        }
        Ok(_) => app.fail(StatusCode::FORBIDDEN, NOT_YOURS),
        Err(e) => app.fail_error(&e),
    })
    .await
}

#[derive(Deserialize)]
pub(super) struct EndForm {
    // The id of the session that the person confirmed.
    #[serde(default)]
    confirm: String,
}

// A person ends one of their own sessions: its token dies and the names it
// held are free for their next session.
pub(super) async fn end(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(input): Form<EndForm>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return (
            StatusCode::FORBIDDEN,
            "A session is ended only from this site's own pages.",
        )
            .into_response();
    }
    blocking(move || {
        let Some(actor) = viewer.0.clone().filter(|by| by.agent.is_none()) else {
            return app.fail(StatusCode::UNAUTHORIZED, "sign in to end a session");
        };
        let s = match one(&app, &viewer, &id) {
            Ok(s) => s,
            Err(e) => return app.fail_error(&e),
        };
        if s.person != actor.person {
            return app.fail(StatusCode::FORBIDDEN, NOT_YOURS);
        }
        let done = Redirect::to(&format!("/work/sessions/{}", s.id)).into_response();
        if s.ended.is_some() {
            return done;
        }
        if input.confirm != s.id {
            return render_end(s, true);
        }
        let ended = {
            let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
            db.end_session(&actor, &id)
                .and_then(|()| db.record(&actor, "session.end", &id, None))
        };
        match ended {
            Ok(()) => done,
            Err(e) if e.kind() == ErrorKind::Permission => {
                app.fail(StatusCode::FORBIDDEN, &e.to_string())
            }
            Err(e) => app.fail_error(&e),
        }
    })
    .await
}
