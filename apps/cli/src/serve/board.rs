// The board: who works on what. It shows the agent sessions that work now
// and where, with the tasks each one holds, then the runs that runners do or
// wait to do, the questions agents wait on, the tasks that are claimed, open and done lately, and the
// runners, in the projects the viewer reads.

use super::{App, Shared, Viewer, blocking, home_crumb, project_crumb, render};
use crate::view::{self, Ago, Badge, Crumb, Layout};
use ag_core::server::db::{Level, Run, RunFilter, RunState, Task, TaskFilter, TaskState};
use askama::Template;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde::Deserialize;

const DONE_SHOWN: usize = 10;
const ENDED_SHOWN: usize = 10;

#[derive(Deserialize)]
pub(super) struct BoardQuery {
    #[serde(default)]
    project: Option<String>,
}

struct SessionRow {
    id: String,
    name: String,
    badge: Badge,
    actor: view::Who,
    project: Option<String>,
    branch: Option<String>,
    worktree: Option<String>,
    seen: Ago,
    tasks: Vec<TaskRef>,
}

impl SessionRow {
    // Its person and its machine, where the list needs them.
    fn apart(&self) -> Option<&str> {
        self.actor.shown.split_once(", ").map(|(_, rest)| rest)
    }
}

struct TaskRef {
    id: i64,
    title: String,
    project: String,
}

// A task's row, here and on the tasks page: it links to the task's page.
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

// A run's row, here, on the runs page and on its task's page: it links to
// the run's page.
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

struct RunnerRow {
    name: String,
    person: String,
    harnesses: String,
    projects: String,
    seen: Ago,
}

#[derive(Template)]
#[template(path = "board.html")]
struct BoardPage {
    layout: Layout,
    project: Option<String>,
    working: Vec<SessionRow>,
    claimed: Vec<TaskRow>,
    open: Vec<TaskRow>,
    done: Vec<TaskRow>,
    runs: Vec<RunRow>,
    ended: Vec<RunRow>,
    runners: Vec<RunnerRow>,
    // The questions agents wait on, and how many of them this viewer may
    // answer.
    approvals: Vec<super::approvals::ApprovalRow>,
    to_answer: usize,
    // The projects the viewer reads, to narrow the board to one.
    projects: Vec<String>,
}

pub(super) async fn board(
    State(app): Shared,
    viewer: Viewer,
    Query(query): Query<BoardQuery>,
) -> Response {
    blocking(move || render_board(&app, &viewer, query.project)).await
}

fn render_board(app: &App, viewer: &Viewer, project: Option<String>) -> Response {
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
    let wanted = |p: &str| project.as_deref().is_none_or(|want| want == p);
    let sessions = match crate::serve::api::working(app, viewer) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let mut named = match super::agents::named(app, viewer) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let tasks = {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        db.tasks(None, TaskFilter::All)
    };
    let tasks: Vec<Task> = match tasks {
        Ok(found) => found
            .into_iter()
            .filter(|t| reach.can(&t.project, Level::Read) && wanted(&t.project))
            .collect(),
        Err(e) => return app.fail_error(&e),
    };
    let found = {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        db.runs(None, RunFilter::All)
            .and_then(|runs| db.runners().map(|runners| (runs, runners)))
    };
    let (runs, runners): (Vec<Run>, _) = match found {
        Ok((runs, runners)) => (
            runs.into_iter()
                .filter(|r| reach.can(&r.project, Level::Read) && wanted(&r.project))
                .collect(),
            runners,
        ),
        Err(e) => return app.fail_error(&e),
    };
    let mut approvals = match super::approvals::rows(app, viewer, project.as_deref()) {
        Ok((open, _)) => open,
        Err(e) => return app.fail_error(&e),
    };
    let to_answer = approvals.iter().filter(|a| a.may_decide).count();
    let now = view::now();
    let mut working: Vec<SessionRow> = sessions
        .into_iter()
        .filter(|s| project.is_none() || s.project.as_deref().is_some_and(wanted))
        .map(|s| {
            let (name, badge) = named.remove(&s.id).unwrap_or_else(|| {
                let badge = Badge {
                    label: "working".to_string(),
                    class: "ok",
                };
                let agent = s.actor.split(',').next().unwrap_or_default();
                (agent.to_string(), badge)
            });
            SessionRow {
                name,
                badge,
                tasks: tasks
                    .iter()
                    .filter(|t| {
                        t.state == TaskState::Claimed && t.holder_session.as_deref() == Some(&s.id)
                    })
                    .map(|t| TaskRef {
                        id: t.id,
                        title: t.title.clone(),
                        project: t.project.clone(),
                    })
                    .collect(),
                seen: view::ago(now, s.last_seen_at),
                id: s.id,
                actor: view::Who::new(s.actor),
                project: s.project,
                branch: match (s.branch, s.head) {
                    (Some(b), Some(h)) => Some(format!("{b}@{}", h.get(..7).unwrap_or(&h))),
                    (b, h) => b.or(h),
                },
                worktree: s.worktree,
            }
        })
        .collect();
    let look = app.tag_look();
    let row = |t: &Task| task_row(now, t, &look);
    let mut claimed: Vec<TaskRow> = tasks
        .iter()
        .filter(|t| t.state == TaskState::Claimed)
        .map(row)
        .collect();
    let mut open: Vec<TaskRow> = tasks
        .iter()
        .filter(|t| t.state == TaskState::Open)
        .map(row)
        .collect();
    let mut done: Vec<TaskRow> = tasks
        .iter()
        .filter(|t| t.state == TaskState::Done)
        .take(DONE_SHOWN)
        .map(row)
        .collect();
    let (ended, runs): (Vec<&Run>, Vec<&Run>) = runs.iter().partition(|r| r.state.ended());
    let mut runs: Vec<RunRow> = runs.into_iter().map(|r| run_row(now, r)).collect();
    let mut ended: Vec<RunRow> = ended
        .into_iter()
        .take(ENDED_SHOWN)
        .map(|r| run_row(now, r))
        .collect();
    // A runner shows when it may work in a project the viewer reads.
    let runners = runners
        .into_iter()
        .filter(|r| {
            r.projects
                .iter()
                .any(|p| reach.can(p, Level::Read) && wanted(p))
        })
        .map(|r| RunnerRow {
            harnesses: r.harnesses.join(", "),
            projects: r.projects.join(", "),
            seen: view::ago(now, r.last_seen_at),
            name: r.name,
            person: r.person,
        })
        .collect();
    let mut crumbs = vec![home_crumb()];
    if let Some(p) = &project {
        crumbs.push(project_crumb(p));
    }
    crumbs.push(Crumb::here("Board"));
    view::tell_apart(working.iter_mut().map(|s| &mut s.actor));
    let work = [&mut claimed, &mut open, &mut done].into_iter().flatten();
    let runs_all = runs.iter_mut().chain(&mut ended);
    view::tell_apart(
        approvals
            .iter_mut()
            .map(|a| &mut a.asked_by)
            .chain(work.map(|t| &mut t.who))
            .chain(runs_all.map(|r| &mut r.who)),
    );
    render(BoardPage {
        layout: Layout::new("Board", crumbs).with_section("board").headed(),
        project,
        working,
        claimed,
        open,
        done,
        runs,
        ended,
        runners,
        approvals,
        to_answer,
        projects,
    })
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
