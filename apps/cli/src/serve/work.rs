// Work: who works on what. One page with four views, Overview, Tasks,
// Sessions and Runs, of the projects the viewer reads. The Overview starts
// with the sessions that say they are blocked, then lists the others by
// project and by room. All four read the same parts here, so their counts
// agree, and a part that could not be read is named: an empty list says that
// there is nothing.

use super::approvals::ApprovalRow;
use super::inbox::{APPROVALS, Failure};
use super::sessions::{self, SessionRow};
use super::{App, Shared, Viewer, blocking, home_crumb, project_crumb, query_value, render};
use crate::view::{self, Ago, Badge, Crumb, Layout};
use ag_core::hooks_install::{Agent, mail::tells_blocked};
use ag_core::server::db::{
    Level, MOST_RUNS, Reach, Run, RunFilter, RunState, Runner, Task, TaskState,
};
use askama::Template;
use axum::extract::{Query, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{Redirect, Response};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

const SESSIONS: &str = "Sessions";
const TASKS: &str = "Tasks";
const RUNS: &str = "Runs";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum View {
    Overview,
    Tasks,
    Sessions,
    Runs,
}

impl View {
    const ALL: [View; 4] = [View::Overview, View::Tasks, View::Sessions, View::Runs];

    pub(super) fn name(self) -> &'static str {
        match self {
            View::Overview => "Overview",
            View::Tasks => TASKS,
            View::Sessions => SESSIONS,
            View::Runs => RUNS,
        }
    }

    // Its name in the navigation.
    pub(super) fn section(self) -> &'static str {
        match self {
            View::Overview => "work",
            View::Tasks => "tasks",
            View::Sessions => "sessions",
            View::Runs => "runs",
        }
    }

    fn path(self) -> &'static str {
        match self {
            View::Overview => "/work",
            View::Tasks => "/work/tasks",
            View::Sessions => "/work/sessions",
            View::Runs => "/work/runs",
        }
    }

    pub(super) fn href(self, project: Option<&str>) -> String {
        match project {
            Some(p) => format!("{}?project={}", self.path(), query_value(p)),
            None => self.path().to_string(),
        }
    }

    // The parts it shows.
    fn needs(self) -> &'static [&'static str] {
        match self {
            View::Overview => &[SESSIONS, TASKS, RUNS, APPROVALS],
            View::Tasks => &[TASKS],
            View::Sessions => &[SESSIONS, TASKS, APPROVALS],
            View::Runs => &[RUNS],
        }
    }
}

#[derive(Deserialize)]
pub(super) struct ViewQuery {
    #[serde(default)]
    pub(super) project: Option<String>,
}

// The address a view had before Work was one page: it keeps its query, and
// the browser keeps what comes after the `#`.
pub(super) fn moved(view: View, RawQuery(query): RawQuery) -> Redirect {
    match query {
        Some(q) => Redirect::temporary(&format!("{}?{q}", view.path())),
        None => Redirect::temporary(view.path()),
    }
}

pub(super) struct Tab {
    pub(super) name: &'static str,
    pub(super) href: String,
    pub(super) on: bool,
}

pub(super) struct Choice {
    pub(super) name: String,
    pub(super) href: String,
    pub(super) on: bool,
}

// What each view shows above its own part.
pub(super) struct Head {
    pub(super) project: Option<String>,
    pub(super) tabs: Vec<Tab>,
    // The projects to narrow it to, when there is a choice.
    pub(super) projects: Vec<Choice>,
    pub(super) failed: Vec<Failure>,
}

pub(super) struct Runs {
    pub(super) going: Vec<Run>,
    // The ones that ended last, and whether there are more.
    pub(super) ended: Vec<Run>,
    pub(super) cut: bool,
    // Those that the viewer may know of.
    pub(super) runners: Vec<Runner>,
    // How many queued runs no runner that is online may take.
    alone: usize,
}

// Runs that wait while no runner that is online may take them.
pub(super) struct Stuck {
    runs: usize,
    online: bool,
}

impl Stuck {
    pub(super) fn text(&self) -> String {
        let (runs, them) = match self.runs {
            1 => ("1 run is".to_string(), "it"),
            n => (format!("{n} runs are"), "them"),
        };
        if self.online {
            format!("{runs} queued and none of the runners online can take {them}")
        } else {
            format!("{runs} queued and no runner is online")
        }
    }
}

impl Runs {
    fn read(
        app: &App,
        viewer: &Viewer,
        reach: &Reach,
        only: Option<&str>,
    ) -> ag_core::Result<Runs> {
        let now = view::now();
        let wanted = |p: &str| only.is_none_or(|want| want == p) && reach.reads(p);
        let (going, mut ended, all) = super::api::runs::with_db(app, |db| {
            Ok((
                db.runs_where(RunFilter::Active, usize::MAX, wanted)?,
                db.runs_where(RunFilter::Ended, MOST_RUNS + 1, wanted)?,
                db.runners()?,
            ))
        })?;
        let cut = ended.len() > MOST_RUNS;
        ended.truncate(MOST_RUNS);
        // A runner that the viewer may not know of still takes their runs.
        let alone = going
            .iter()
            .filter(|r| r.state == RunState::Queued)
            .filter(|r| !all.iter().any(|o| o.is_online(now) && o.takes(r)))
            .count();
        Ok(Runs {
            going,
            ended,
            cut,
            runners: super::api::runs::known(viewer, reach, all),
            alone,
        })
    }

    pub(super) fn stuck(&self, now: i64) -> Option<Stuck> {
        (self.alone > 0).then(|| Stuck {
            runs: self.alone,
            online: self.runners.iter().any(|r| r.is_online(now)),
        })
    }
}

// The parts of Work, each none when it could not be read.
pub(super) struct Work {
    pub(super) now: i64,
    pub(super) project: Option<String>,
    projects: Vec<String>,
    pub(super) sessions: Option<sessions::Found>,
    pub(super) tasks: Option<Vec<Task>>,
    pub(super) runs: Option<Runs>,
    approvals: Option<Vec<ApprovalRow>>,
    failed: Vec<Failure>,
}

impl Work {
    pub(super) fn read(
        app: &App,
        viewer: &Viewer,
        project: Option<String>,
    ) -> Result<Work, Response> {
        let reach = app.reach(viewer).map_err(|e| app.fail_error(&e))?;
        if let Some(p) = &project
            && !reach.can(p, Level::Read)
        {
            return Err(app.fail(
                StatusCode::FORBIDDEN,
                &format!("you may not read the project {p}"),
            ));
        }
        let projects = ag_core::docs::projects(&app.home)
            .map(|all| reach.readable(all))
            .map_err(|e| app.fail_error(&e))?;
        let mut failed = Vec::new();
        let mut lost = |source: &'static str, e: ag_core::Error| {
            eprintln!(
                "ag: cannot read the {} for Work: {e}",
                source.to_lowercase()
            );
            failed.push(Failure {
                source,
                why: vec![super::shown(&app.home, &e.to_string())],
            });
        };
        let only = project.as_deref();
        // A session may hold a task and ask a question in another project
        // than its own, so these are narrowed after its row is made.
        let mut tasks = super::api::tasks::list(app, viewer, None, Some("all"))
            .map_err(|e| lost(TASKS, e))
            .ok();
        let mut approvals = super::approvals::rows(app, viewer, None)
            .map(|(open, _)| open)
            .map_err(|e| lost(APPROVALS, e))
            .ok();
        let mut sessions =
            sessions::read(app, viewer, &reach, tasks.as_deref(), approvals.as_deref())
                .map_err(|e| lost(SESSIONS, e))
                .ok();
        let runs = Runs::read(app, viewer, &reach, only)
            .map_err(|e| lost(RUNS, e))
            .ok();
        if let Some(p) = only {
            if let Some(tasks) = &mut tasks {
                tasks.retain(|t| t.project == p);
            }
            if let Some(approvals) = &mut approvals {
                approvals.retain(|a| a.project == p);
            }
            if let Some(found) = &mut sessions {
                let of = |s: &SessionRow| s.project.as_deref() == Some(p);
                found.working.retain(of);
                found.lately.retain(of);
            }
        }
        Ok(Work {
            now: view::now(),
            project,
            projects,
            sessions,
            tasks,
            runs,
            approvals,
            failed,
        })
    }

    pub(super) fn head(self, at: View) -> (Layout, Head) {
        let project = self.project.as_deref();
        let tabs = self.tabs(at);
        let mut crumbs = vec![home_crumb()];
        crumbs.extend(project.map(project_crumb));
        crumbs.push(Crumb::here("Work"));
        let title = match at {
            View::Overview => "Work".to_string(),
            view => format!("Work: {}", view.name()),
        };
        let layout = Layout::new(&title, crumbs)
            .headed()
            .with_section(at.section());
        let mut projects = Vec::new();
        if self.projects.len() > 1 || project.is_some() {
            projects.push(Choice {
                name: "All projects".to_string(),
                href: at.href(None),
                on: project.is_none(),
            });
            projects.extend(self.projects.iter().map(|p| Choice {
                name: p.clone(),
                href: at.href(Some(p)),
                on: project == Some(p),
            }));
        }
        let failed = self
            .failed
            .into_iter()
            .filter(|f| at.needs().contains(&f.source))
            .collect();
        let head = Head {
            project: self.project,
            tabs,
            projects,
            failed,
        };
        (layout, head)
    }

    fn tabs(&self, at: View) -> Vec<Tab> {
        View::ALL
            .into_iter()
            .map(|view| Tab {
                name: view.name(),
                href: view.href(self.project.as_deref()),
                on: view == at,
            })
            .collect()
    }
}

// The sessions of one room of a project, or those in none.
struct RoomGroup {
    room: Option<(String, String)>,
    rows: Vec<SessionRow>,
}

struct ProjectGroup {
    project: Option<String>,
    rooms: Vec<RoomGroup>,
    // How many of its sessions stand in the blocked list.
    blocked: usize,
}

impl ProjectGroup {
    // "build-room, test-room · 3 sessions, 1 blocked"
    fn about(&self) -> String {
        let rooms: Vec<&str> = self
            .rooms
            .iter()
            .filter_map(|r| r.room.as_ref().map(|(name, _)| name.as_str()))
            .collect();
        let total = self.blocked + self.rooms.iter().map(|r| r.rows.len()).sum::<usize>();
        let mut said = match total {
            1 => "1 session".to_string(),
            n => format!("{n} sessions"),
        };
        if self.blocked > 0 {
            said += &format!(", {} blocked", self.blocked);
        }
        if rooms.is_empty() {
            return said;
        }
        format!("{} · {said}", rooms.join(", "))
    }
}

// By project and then by room, each in the order of its name, with what
// belongs to none at the end.
fn grouped(rows: Vec<SessionRow>, blocked: &[SessionRow]) -> Vec<ProjectGroup> {
    type Rooms = BTreeMap<(bool, String), RoomGroup>;
    let mut found: BTreeMap<(bool, Option<String>), Rooms> = BTreeMap::new();
    for row in rows {
        let project = row.project.clone();
        let room = row.room().map(|r| (r.name.clone(), r.href.clone()));
        let name = room.as_ref().map(|(name, _)| name.clone());
        found
            .entry((project.is_none(), project))
            .or_default()
            .entry((room.is_none(), name.unwrap_or_default()))
            .or_insert_with(|| RoomGroup {
                room,
                rows: Vec::new(),
            })
            .rows
            .push(row);
    }
    found
        .into_iter()
        .map(|((_, project), rooms)| ProjectGroup {
            blocked: blocked.iter().filter(|s| s.project == project).count(),
            project,
            rooms: rooms.into_values().collect(),
        })
        .collect()
}

struct Overview {
    blocked: Vec<SessionRow>,
    groups: Vec<ProjectGroup>,
    // The sessions that hold no task, folded under one line.
    idle: Vec<SessionRow>,
    // How many sessions have not told their state.
    unknown: usize,
    // The harnesses of these sessions that never say they are blocked.
    silent: Vec<String>,
}

impl Overview {
    fn of(mut rows: Vec<SessionRow>) -> Overview {
        sessions::tell_apart(&mut rows);
        let silent: BTreeSet<String> = rows
            .iter()
            .filter(|s| !Agent::parse(&s.harness).is_ok_and(tells_blocked))
            .map(|s| s.harness.clone())
            .collect();
        let unknown = rows.iter().filter(|s| s.is_unknown()).count();
        let (blocked, rest): (Vec<_>, Vec<_>) = rows.into_iter().partition(SessionRow::is_blocked);
        let (idle, busy): (Vec<_>, Vec<_>) = rest.into_iter().partition(SessionRow::has_no_task);
        Overview {
            groups: grouped(busy, &blocked),
            blocked,
            idle,
            unknown,
            silent: silent.into_iter().collect(),
        }
    }

    fn is_empty(&self) -> bool {
        self.blocked.is_empty() && self.groups.is_empty() && self.idle.is_empty()
    }
}

#[derive(Template)]
#[template(path = "work.html")]
struct WorkPage {
    layout: Layout,
    head: Head,
    sessions: Option<Overview>,
    stuck: Option<Stuck>,
    runs_href: String,
    // How many questions wait for a yes.
    asked: usize,
}

pub(super) async fn overview(
    State(app): Shared,
    viewer: Viewer,
    Query(query): Query<ViewQuery>,
) -> Response {
    blocking(move || {
        let mut work = match Work::read(&app, &viewer, query.project) {
            Ok(work) => work,
            Err(response) => return response,
        };
        let sessions = work.sessions.take().map(|f| Overview::of(f.working));
        let stuck = work.runs.as_ref().and_then(|r| r.stuck(work.now));
        let asked = work.approvals.as_ref().map_or(0, Vec::len);
        let runs_href = format!("{}#going", View::Runs.href(work.project.as_deref()));
        let (layout, head) = work.head(View::Overview);
        render(WorkPage {
            layout,
            head,
            sessions,
            stuck,
            runs_href,
            asked,
        })
    })
    .await
}

// A task's row: it links to the task's page.
pub(super) struct TaskRow {
    pub(super) id: i64,
    pub(super) title: String,
    pub(super) project: String,
    pub(super) badge: Badge,
    pub(super) who: view::Who,
    pub(super) when: Ago,
    pub(super) note: Option<String>,
    pub(super) tags: Vec<view::TagChip>,
}

// A run's row: it links to the run's page.
pub(super) struct RunRow {
    pub(super) id: i64,
    pub(super) title: String,
    pub(super) project: String,
    pub(super) badge: Badge,
    pub(super) who: view::Who,
    pub(super) branch: Option<String>,
    pub(super) task: Option<i64>,
    pub(super) when: Ago,
    pub(super) note: Option<String>,
}

pub(super) fn run_badge(r: &Run) -> Badge {
    let class = match r.state {
        RunState::Queued => "attn",
        RunState::Running | RunState::Stopped => "draft",
        RunState::Done => "ok",
        RunState::Failed => "no",
    };
    let label = match (r.state, r.exit_code) {
        (RunState::Failed, Some(code)) => format!("failed ({code})"),
        (state, _) => state.as_str().to_string(),
    };
    Badge { label, class }
}

pub(super) fn run_who(r: &Run) -> String {
    let on = r.runner.as_deref().or(r.machine.as_deref());
    match on {
        Some(machine) => format!("{}, started by {}, on {machine}", r.harness, r.person),
        None => format!("{}, started by {}", r.harness, r.person),
    }
}

pub(super) fn run_row(now: i64, r: &Run) -> RunRow {
    RunRow {
        id: r.id,
        title: r.prompt.lines().next().unwrap_or_default().to_string(),
        project: r.project.clone(),
        badge: run_badge(r),
        who: view::Who::new(run_who(r)),
        branch: r.branch.clone(),
        task: r.task,
        when: view::ago(now, r.ended_at.or(r.started_at).unwrap_or(r.created_at)),
        note: r.note.clone(),
    }
}

pub(super) fn task_badge(state: TaskState) -> Badge {
    let (label, class) = match state {
        TaskState::Open => ("open", "draft"),
        TaskState::Claimed => ("claimed", "draft"),
        TaskState::Done => ("done", "ok"),
    };
    Badge {
        label: label.to_string(),
        class,
    }
}

pub(super) fn task_row(now: i64, t: &Task, look: &view::TagLook) -> TaskRow {
    let who = match (t.state, &t.holder, &t.handed_to) {
        (TaskState::Open, _, Some(to)) => format!("handed to {to}"),
        (TaskState::Open, _, None) => "anyone".to_string(),
        (_, Some(holder), _) => holder.clone(),
        _ => String::new(),
    };
    TaskRow {
        id: t.id,
        title: t.title.clone(),
        project: t.project.clone(),
        badge: task_badge(t.state),
        who: view::Who::new(who),
        when: view::ago(now, t.updated_at),
        note: t.note.clone(),
        tags: look.chips(&t.tags),
    }
}
