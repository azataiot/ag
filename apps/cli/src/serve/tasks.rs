// The tasks pages: every task of the projects the viewer reads, open,
// claimed and done, and one task's page with what it asks, who holds it,
// how it got there and the runs that worked on it. Claiming, handing off,
// finishing and reopening are form posts from the task's page, checked as
// one of this site's own pages, and they go through the same rules as the
// API's.

use super::api::tasks::{TaskAction, act};
use super::work::{Head, RunRow, TaskRow, View, ViewQuery, Work, run_row, task_badge, task_row};
use super::{App, Shared, Viewer, blocking, home_crumb, project_crumb, render, same_origin};
use crate::view::{self, Ago, Badge, Crumb, Layout};
use ag_core::ErrorKind;
use ag_core::server::Actor;
use ag_core::server::db::{Level, RunFilter, Task, TaskState};
use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

const DONE_SHOWN: usize = 50;

struct Lists {
    claimed: Vec<TaskRow>,
    open: Vec<TaskRow>,
    done: Vec<TaskRow>,
    // How many tasks are done in all, when the page shows fewer.
    done_total: usize,
}

#[derive(Template)]
#[template(path = "tasks.html")]
struct TasksPage {
    layout: Layout,
    head: Head,
    // None when they could not be read.
    lists: Option<Lists>,
}

struct StepRow {
    when: Ago,
    actor: String,
    action: &'static str,
    note: Option<String>,
}

// What the viewer may do with the task, as the store's rules have it. The
// store checks again on the post.
#[derive(Default)]
struct May {
    claim: bool,
    release: bool,
    hand: bool,
    finish: bool,
    reopen: bool,
}

#[derive(Template)]
#[template(path = "task.html")]
struct TaskPage {
    layout: Layout,
    project: String,
    id: i64,
    title: String,
    body: String,
    badge: Badge,
    tags: Vec<view::TagChip>,
    created_by: String,
    created: Ago,
    holder: Option<String>,
    claimed: Option<Ago>,
    handed_to: Option<String>,
    note: Option<String>,
    done: Option<Ago>,
    steps: Vec<StepRow>,
    runs: Vec<RunRow>,
    may: May,
    // The people a hand-off may name: those who write in the project.
    people: Vec<String>,
    // A message after an action that the server refused.
    error: Option<String>,
}

#[derive(Deserialize, Default)]
pub(super) struct ActForm {
    #[serde(default)]
    to: String,
    #[serde(default)]
    note: String,
}

pub(super) async fn list(
    State(app): Shared,
    viewer: Viewer,
    Query(query): Query<ViewQuery>,
) -> Response {
    blocking(move || {
        let work = match Work::read(&app, &viewer, query.project) {
            Ok(work) => work,
            Err(response) => return response,
        };
        let look = app.tag_look();
        let lists = work.tasks.as_deref().map(|all| lists(all, work.now, &look));
        let (layout, head) = work.head(View::Tasks);
        render(TasksPage {
            layout,
            head,
            lists,
        })
    })
    .await
}

fn lists(tasks: &[Task], now: i64, look: &view::TagLook) -> Lists {
    let of = |state: TaskState, most: usize| -> Vec<TaskRow> {
        let found = tasks.iter().filter(|t| t.state == state).take(most);
        found.map(|t| task_row(now, t, look)).collect()
    };
    let mut lists = Lists {
        claimed: of(TaskState::Claimed, usize::MAX),
        open: of(TaskState::Open, usize::MAX),
        done: of(TaskState::Done, DONE_SHOWN),
        done_total: tasks.iter().filter(|t| t.state == TaskState::Done).count(),
    };
    let all = [&mut lists.claimed, &mut lists.open, &mut lists.done];
    view::tell_apart(all.into_iter().flatten().map(|t| &mut t.who));
    lists
}

pub(super) async fn page(
    State(app): Shared,
    viewer: Viewer,
    Path((project, id)): Path<(String, i64)>,
) -> Response {
    blocking(move || render_task(&app, &viewer, &project, id, None)).await
}

fn step_label(action: &str) -> &'static str {
    match action {
        "add" => "added it",
        "claim" => "claimed it",
        "release" => "let it go",
        "hand" => "handed it off",
        "done" => "finished it",
        "reopen" => "reopened it",
        _ => "changed it",
    }
}

// Whether the viewer holds the task: a person holds what they or their
// agents claimed, an agent only what its own session claimed.
fn holds(task: &Task, by: &Actor) -> bool {
    task.holder_person.as_deref() == Some(by.person.as_str())
        && by
            .session_id()
            .is_none_or(|s| task.holder_session.as_deref() == Some(s))
}

fn may(task: &Task, by: Option<&Actor>, writes: bool) -> May {
    let Some(by) = by.filter(|_| writes) else {
        return May::default();
    };
    let open_to = task.handed_to.as_deref().is_none_or(|p| p == by.person);
    match task.state {
        TaskState::Open => May {
            claim: open_to,
            hand: true,
            finish: open_to,
            ..May::default()
        },
        TaskState::Claimed if holds(task, by) => May {
            release: true,
            hand: true,
            finish: true,
            ..May::default()
        },
        TaskState::Claimed => May::default(),
        TaskState::Done => May {
            reopen: true,
            ..May::default()
        },
    }
}

fn render_task(
    app: &App,
    viewer: &Viewer,
    project: &str,
    id: i64,
    error: Option<(StatusCode, String)>,
) -> Response {
    super::side::load();
    let mode = &app.server;
    let reach = match app.reach(viewer) {
        Ok(reach) => reach,
        Err(e) => return app.fail_error(&e),
    };
    let view = match super::api::tasks::show(app, project, id) {
        Ok(view) => view,
        Err(e) => return app.fail_error(&e),
    };
    let found = {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        db.runs(Some(&[project.to_string()]), RunFilter::All)
            .and_then(|runs| db.people().map(|people| (runs, people)))
            .map(|(runs, people)| {
                let writers = people
                    .into_iter()
                    .filter(|p| {
                        db.check_access(&Actor::person(p.id, &p.name), project, Level::Write)
                            .is_ok()
                    })
                    .map(|p| p.name)
                    .collect::<Vec<_>>();
                (runs, writers)
            })
    };
    let (runs, people) = match found {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let now = view::now();
    let task = view.task;
    let mut runs: Vec<RunRow> = runs
        .iter()
        .filter(|r| r.task == Some(id))
        .map(|r| run_row(now, r))
        .collect();
    view::tell_apart(runs.iter_mut().map(|r| &mut r.who));
    let steps = view
        .steps
        .into_iter()
        .map(|s| StepRow {
            when: view::ago(now, s.at),
            action: step_label(&s.action),
            actor: s.actor,
            note: s.note,
        })
        .collect();
    let writes = reach.can(project, Level::Write);
    let crumbs = vec![
        home_crumb(),
        project_crumb(project),
        Crumb::link("Tasks", View::Tasks.href(Some(project))),
        Crumb::here(&format!("#{id}")),
    ];
    let (status, error) = match error {
        Some((status, message)) => (Some(status), Some(message)),
        None => (None, None),
    };
    let mut response = render(TaskPage {
        layout: Layout::new(&format!("#{id} {}", task.title), crumbs).with_section("tasks"),
        project: project.to_string(),
        id,
        tags: app.tag_look().chips(&task.tags),
        body: if task.body.trim().is_empty() {
            String::new()
        } else {
            ag_core::docs::render_mail(&task.body, &format!("t{id}"))
        },
        badge: task_badge(task.state),
        created_by: task.created_by.clone(),
        created: view::ago(now, task.created_at),
        claimed: task
            .claimed_at
            .filter(|_| task.state == TaskState::Claimed)
            .map(|at| view::ago(now, at)),
        done: task.done_at.map(|at| view::ago(now, at)),
        may: may(&task, viewer.0.as_ref(), writes),
        holder: task.holder.filter(|_| task.state != TaskState::Open),
        handed_to: task.handed_to,
        note: task.note,
        title: task.title,
        steps,
        runs,
        people,
        error,
    });
    if let Some(status) = status {
        *response.status_mut() = status;
    }
    response
}

// An action from the task's page. A refusal of the store's rules shows the
// page again with why.
pub(super) async fn on_task(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, id, action)): Path<(String, i64, String)>,
    Form(input): Form<ActForm>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return (
            StatusCode::FORBIDDEN,
            "Tasks change only from this site's own pages.",
        )
            .into_response();
    }
    blocking(move || {
        let Some(actor) = viewer.0.clone() else {
            return app.fail(StatusCode::UNAUTHORIZED, "sign in to change a task");
        };
        let given = |text: &str| {
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_string())
        };
        let input = TaskAction {
            to: given(&input.to),
            note: given(&input.note),
        };
        match act(&app, &actor, &project, id, &action, &input) {
            Ok(_) => Redirect::to(&format!("/p/{project}/tasks/{id}")).into_response(),
            Err(e) => {
                let status = match e.kind() {
                    ErrorKind::Conflict => StatusCode::CONFLICT,
                    ErrorKind::Invalid => StatusCode::BAD_REQUEST,
                    ErrorKind::Permission => StatusCode::FORBIDDEN,
                    ErrorKind::NotFound => StatusCode::NOT_FOUND,
                    ErrorKind::Other => return app.fail_error(&e),
                };
                let message = super::shown(&app.home, &e.to_string());
                render_task(&app, &viewer, &project, id, Some((status, message)))
            }
        }
    })
    .await
}
