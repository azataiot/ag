// The agents: the agent sessions that work now and those seen lately, in
// the projects the viewer reads. Each shows its name in mail, its harness,
// the person who started it, the machine, branch and worktree its hooks
// named, what its hooks last said, the tasks it holds and the rooms its
// name was taken for. A person ends a session of their own that still
// counts as working, such as one that stopped without ending and holds a
// mail name the agent's next session wants: the End button is a form post
// from this page, checked as one of this site's own pages.

use super::{App, Shared, Viewer, blocking, home_crumb, project_crumb, render, same_origin};
use crate::view::{self, Ago, Badge, Crumb, Layout};
use ag_core::ErrorKind;
use ag_core::server::db::{AgentName, Level, Session, TaskFilter, TaskState};
use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

// How far back the page looks for sessions that stopped, and how many.
const LATELY: i64 = 24 * 3600;
const LATELY_SHOWN: usize = 50;

#[derive(Deserialize)]
pub(super) struct AgentsQuery {
    #[serde(default)]
    project: Option<String>,
}

struct TaskRef {
    id: i64,
    title: String,
}

struct RoomRef {
    name: String,
    href: String,
}

struct AgentRow {
    id: String,
    // The @name it writes as in mail, or its harness's name before it took one.
    name: String,
    harness: String,
    person: String,
    machine: String,
    project: Option<String>,
    mail: Option<String>,
    branch: Option<String>,
    worktree: Option<String>,
    badge: Badge,
    note: Option<String>,
    seen: Ago,
    tasks: Vec<TaskRef>,
    rooms: Vec<RoomRef>,
    // The viewer started it and it still works, so they may end it.
    may_end: bool,
}

impl AgentRow {
    // What its name leaves out: the harness, and the person and the machine
    // where a page has several.
    fn about(&self, people: &bool, machines: &bool) -> String {
        let harness = (self.name != self.harness).then(|| self.harness.clone());
        let person = people.then(|| format!("started by {}", self.person));
        let machine = machines.then(|| format!("on {}", self.machine));
        let said: Vec<String> = [harness, person, machine].into_iter().flatten().collect();
        said.join(", ")
    }
}

#[derive(Template)]
#[template(path = "agents.html")]
struct AgentsPage {
    layout: Layout,
    project: Option<String>,
    working: Vec<AgentRow>,
    lately: Vec<AgentRow>,
    projects: Vec<String>,
    // A row names its person or its machine only when the rows differ in it.
    several_people: bool,
    several_machines: bool,
}

pub(super) async fn page(
    State(app): Shared,
    viewer: Viewer,
    Query(query): Query<AgentsQuery>,
) -> Response {
    blocking(move || render_agents(&app, &viewer, query.project)).await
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

// What a session's hooks last said, or, without that, whether it works.
fn badge(working: bool, session: &Session, name: Option<&AgentName>) -> Badge {
    let said = name.and_then(|n| n.state.as_deref()).filter(|_| working);
    let (label, class) = match (said, working, session.ended_at) {
        (Some("working"), _, _) => ("working", "ok"),
        (Some("idle"), _, _) => ("idle", "draft"),
        (Some("blocked"), _, _) => ("blocked", "attn"),
        (Some("gone"), _, _) => ("gone", "no"),
        (Some(other), _, _) => (other, "draft"),
        (None, true, _) => ("working", "ok"),
        (None, false, Some(_)) => ("ended", "draft"),
        (None, false, None) => ("quiet", "draft"),
    };
    Badge {
        label: label.to_string(),
        class,
    }
}

// The name a session goes by: the one it holds in the project it works in,
// else any it holds.
fn main_name<'a>(own: &[&'a AgentName], session: &Session) -> Option<&'a AgentName> {
    own.iter()
        .find(|n| Some(&n.project) == session.project.as_ref())
        .or(own.first())
        .copied()
}

// The name of each session that works now, and what its hooks last said.
pub(super) fn named(
    app: &App,
    viewer: &Viewer,
) -> ag_core::Result<HashMap<String, (String, Badge)>> {
    let reach = app.reach(viewer)?;
    let (sessions, names) = {
        let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
        (db.working_sessions()?, db.held_agent_names()?)
    };
    let hidden = reach.hidden();
    Ok(sessions
        .iter()
        .filter(|s| s.project.as_ref().is_none_or(|p| !hidden.contains(p)))
        .map(|s| {
            let own: Vec<&AgentName> = names
                .iter()
                .filter(|n| n.session.as_deref() == Some(s.id.as_str()) && reach.reads(&n.project))
                .collect();
            let main = main_name(&own, s);
            (s.id.clone(), (shown_name(main, s), badge(true, s, main)))
        })
        .collect())
}

// How many of the sessions that the page lists as working say they are
// blocked.
pub(super) fn blocked(app: &App, viewer: &Viewer) -> ag_core::Result<usize> {
    let named = named(app, viewer)?;
    Ok(named.values().filter(|(_, b)| b.label == "blocked").count())
}

fn shown_name(main: Option<&AgentName>, session: &Session) -> String {
    match main {
        Some(n) => format!("@{}", n.name),
        None => session.agent.clone(),
    }
}

fn render_agents(app: &App, viewer: &Viewer, project: Option<String>) -> Response {
    let mode = &app.server;
    let reach = match app.reach(viewer) {
        Ok(reach) => reach,
        Err(e) => return app.fail_error(&e),
    };
    if let Some(p) = &project
        && !reach.can(p, Level::Read)
    {
        return app.fail(
            StatusCode::FORBIDDEN,
            &format!("you may not read the project {p}"),
        );
    }
    let projects = match ag_core::docs::projects(&app.home) {
        Ok(all) => reach.readable(all),
        Err(e) => return app.fail_error(&e),
    };
    let now = view::now();
    // The same sessions the board and the API show as working.
    let found = {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        db.working_sessions().and_then(|sessions| {
            let recent = db.recent_sessions(now - LATELY, LATELY_SHOWN)?;
            let names = db.held_agent_names()?;
            let tasks = db.tasks(None, TaskFilter::Active)?;
            Ok((sessions, recent, names, tasks))
        })
    };
    let (sessions, recent, names, tasks) = match found {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let working_ids: HashSet<&str> = sessions.iter().map(|s| s.id.as_str()).collect();
    let hidden = reach.hidden();
    let visible = |s: &Session| s.project.as_ref().is_none_or(|p| !hidden.contains(p));
    let wanted = |s: &Session| project.is_none() || s.project.as_deref() == project.as_deref();
    // Only a person ends sessions here, and only their own.
    let me = viewer
        .0
        .as_ref()
        .filter(|by| by.agent.is_none())
        .map(|by| by.person.clone());
    let mut held: HashMap<&str, Vec<&AgentName>> = HashMap::new();
    for n in &names {
        if let Some(session) = n.session.as_deref()
            && reach.reads(&n.project)
        {
            held.entry(session).or_default().push(n);
        }
    }
    let row = |s: &Session, is_working: bool| {
        let own = held.get(s.id.as_str()).cloned().unwrap_or_default();
        let main = main_name(&own, s);
        let rooms = own
            .iter()
            .filter_map(|n| {
                n.room.as_ref().map(|r| RoomRef {
                    name: format!("{}/{r}", n.project),
                    href: mail_href(&n.project, Some(r)),
                })
            })
            .collect();
        AgentRow {
            id: s.id.clone(),
            name: shown_name(main, s),
            harness: s.agent.clone(),
            person: s.person.clone(),
            machine: s.machine.clone(),
            mail: main
                .map(|n| mail_href(&n.project, n.room.as_deref()))
                .or_else(|| s.project.as_deref().map(|p| mail_href(p, None))),
            project: s.project.clone(),
            branch: match (&s.branch, &s.head) {
                (Some(b), Some(h)) => Some(format!("{b}@{}", h.get(..7).unwrap_or(h))),
                (b, h) => b.clone().or(h.clone()),
            },
            worktree: s.worktree.clone(),
            badge: badge(is_working, s, main),
            note: main
                .filter(|_| is_working)
                .and_then(|n| n.state_note.clone()),
            seen: view::ago(now, s.last_seen_at),
            tasks: tasks
                .iter()
                .filter(|t| {
                    t.state == TaskState::Claimed
                        && t.holder_session.as_deref() == Some(s.id.as_str())
                        && reach.reads(&t.project)
                })
                .map(|t| TaskRef {
                    id: t.id,
                    title: t.title.clone(),
                })
                .collect(),
            rooms,
            may_end: is_working && me.as_deref() == Some(s.person.as_str()),
        }
    };
    let working_rows = sessions
        .iter()
        .filter(|s| visible(s) && wanted(s))
        .map(|s| row(s, true))
        .collect::<Vec<_>>();
    let lately = recent
        .iter()
        .filter(|s| !working_ids.contains(s.id.as_str()) && visible(s) && wanted(s))
        .map(|s| row(s, false))
        .collect::<Vec<_>>();
    let several = |of: fn(&AgentRow) -> &str| {
        let all: HashSet<&str> = working_rows.iter().chain(&lately).map(of).collect();
        all.len() > 1
    };
    let (several_people, several_machines) = (several(|a| &a.person), several(|a| &a.machine));
    let mut crumbs = vec![home_crumb()];
    if let Some(p) = &project {
        crumbs.push(project_crumb(p));
    }
    crumbs.push(Crumb::here("Agents"));
    render(AgentsPage {
        layout: Layout::new("Agents", crumbs)
            .with_section("agents")
            .headed(),
        project,
        working: working_rows,
        lately,
        projects,
        several_people,
        several_machines,
    })
}

// A person ends one of their own sessions from the page's form: its token
// dies and the names it held are free for their next session.
pub(super) async fn end(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(id): Path<String>,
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
        let ended = {
            let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
            db.end_session(&actor, &id)
                .and_then(|()| db.record(&actor, "session.end", &id, None))
        };
        match ended {
            Ok(()) => Redirect::to("/agents").into_response(),
            Err(e) if e.kind() == ErrorKind::Permission => {
                app.fail(StatusCode::FORBIDDEN, &e.to_string())
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                app.fail(StatusCode::NOT_FOUND, &e.to_string())
            }
            Err(e) => app.fail_error(&e),
        }
    })
    .await
}
