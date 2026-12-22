// The runs pages: the runs of the projects the viewer reads, going and
// ended, and one run's page with its prompt, where it works, how it ended
// and its output. The output shows only to the person whose run it is and
// to their agents, as over the API, and it grows while the run goes: the
// page's script asks for what came after the part it has. A stop is a form
// post from the run's page, checked as one of this site's own pages.

use super::work::{self, Head, RunRow, View, ViewQuery, Work, run_badge, run_row};
use super::{App, Shared, Viewer, blocking, home_crumb, project_crumb, render, same_origin};
use crate::view::{self, Ago, Badge, Crumb, Layout};
use ag_core::ErrorKind;
use ag_core::server::db::{MOST_RUNS, Run, RunState};
use askama::Template;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

#[derive(Deserialize, Default)]
pub(super) struct LogQuery {
    #[serde(default)]
    from: Option<i64>,
}

struct RunnerRow {
    name: String,
    person: String,
    harnesses: String,
    projects: String,
    online: bool,
    seen: Ago,
}

struct Lists {
    going: Vec<RunRow>,
    ended: Vec<RunRow>,
    // Older runs than the ones listed are left out.
    cut: bool,
    runners: Vec<RunnerRow>,
    stuck: Option<work::Stuck>,
}

#[derive(Template)]
#[template(path = "runs.html")]
struct RunsPage {
    layout: Layout,
    head: Head,
    // None when they could not be read.
    lists: Option<Lists>,
}

// The output a viewer may follow: the part the server keeps, and where the
// next part starts.
struct LogView {
    text: String,
    next: i64,
    // The server kept only the last part of a long output.
    cut: bool,
}

#[derive(Template)]
#[template(path = "run.html")]
struct RunPage {
    layout: Layout,
    project: String,
    id: i64,
    title: String,
    prompt: String,
    badge: Badge,
    state: &'static str,
    ended: bool,
    harness: String,
    person: String,
    asked_by: String,
    on: Option<String>,
    task: Option<(i64, String)>,
    branch: Option<String>,
    worktree: Option<String>,
    created: Ago,
    started: Option<Ago>,
    finished: Option<Ago>,
    exit_code: Option<i64>,
    note: Option<String>,
    stop_requested: bool,
    log: Option<LogView>,
    may_stop: bool,
    error: Option<String>,
    run_script_href: &'static str,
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
        let lists = work.runs.as_ref().map(|runs| lists(runs, &work));
        let (layout, head) = work.head(View::Runs);
        render(RunsPage {
            layout,
            head,
            lists,
        })
    })
    .await
}

fn lists(runs: &work::Runs, work: &Work) -> Lists {
    let now = work.now;
    let mut going: Vec<RunRow> = runs.going.iter().map(|r| run_row(now, r)).collect();
    let mut ended: Vec<RunRow> = runs
        .all
        .iter()
        .filter(|r| r.state.ended())
        .map(|r| run_row(now, r))
        .collect();
    view::tell_apart(going.iter_mut().chain(&mut ended).map(|r| &mut r.who));
    let project = work.project.as_ref();
    // A runner shows when it may work in a project the viewer reads.
    let runners = runs
        .runners
        .iter()
        .filter(|r| {
            r.projects
                .iter()
                .any(|p| work.reach.reads(p) && project.is_none_or(|want| want == p))
        })
        .map(|r| RunnerRow {
            name: r.name.clone(),
            person: r.person.clone(),
            harnesses: r.harnesses.join(", "),
            projects: r.projects.join(", "),
            online: r.is_online(now),
            seen: view::ago(now, r.last_seen_at),
        })
        .collect();
    Lists {
        going,
        ended,
        cut: runs.all.len() >= MOST_RUNS,
        runners,
        stuck: runs.stuck(now),
    }
}

// The run, when it belongs to the project of the address.
fn of_project(app: &App, project: &str, id: i64) -> ag_core::Result<Run> {
    let run = super::api::runs::with_db(app, |db| db.run(id))?;
    if run.project != project {
        return Err(ag_core::Error::not_found(format!(
            "no run {id} in the project {project}"
        )));
    }
    Ok(run)
}

pub(super) async fn page(
    State(app): Shared,
    viewer: Viewer,
    Path((project, id)): Path<(String, i64)>,
) -> Response {
    blocking(move || render_run(&app, &viewer, &project, id, None)).await
}

fn render_run(
    app: &App,
    viewer: &Viewer,
    project: &str,
    id: i64,
    error: Option<(StatusCode, String)>,
) -> Response {
    let mode = &app.server;
    let Some(actor) = viewer.0.as_ref() else {
        return app.fail(StatusCode::UNAUTHORIZED, "sign in to see a run");
    };
    let run = match of_project(app, project, id) {
        Ok(run) => run,
        Err(e) => return app.fail_error(&e),
    };
    let (log, task) = {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        // Someone else's run shows without its output.
        let log = match db.run_log(actor, id, 0) {
            Ok(log) => Some(LogView {
                cut: log.from > 0,
                next: log.next,
                text: log.text,
            }),
            Err(e) if e.kind() == ErrorKind::Permission => None,
            Err(e) => return app.fail_error(&e),
        };
        let task = run
            .task
            .and_then(|t| db.task(t).ok())
            .filter(|t| t.project == run.project)
            .map(|t| (t.id, t.title));
        (log, task)
    };
    let now = view::now();
    let ended = run.state.ended();
    let crumbs = vec![
        home_crumb(),
        project_crumb(project),
        Crumb::link("Runs", View::Runs.href(Some(project))),
        Crumb::here(&format!("Run {id}")),
    ];
    let title = run.prompt.lines().next().unwrap_or_default().to_string();
    let (status, error) = match error {
        Some((status, message)) => (Some(status), Some(message)),
        None => (None, None),
    };
    let mut response = render(RunPage {
        layout: Layout::new(&format!("Run {id}: {title}"), crumbs).with_section("runs"),
        project: project.to_string(),
        id,
        title,
        badge: run_badge(&run),
        state: run.state.as_str(),
        ended,
        may_stop: log.is_some() && !ended && !run.stop_requested,
        on: run.runner.clone().or(run.machine.clone()),
        created: view::ago(now, run.created_at),
        started: run.started_at.map(|at| view::ago(now, at)),
        finished: run.ended_at.map(|at| view::ago(now, at)),
        exit_code: run.exit_code,
        stop_requested: run.stop_requested && run.state == RunState::Running,
        prompt: run.prompt,
        harness: run.harness,
        person: run.person,
        asked_by: run.asked_by,
        task,
        branch: run.branch,
        worktree: run.worktree,
        note: run.note,
        log,
        error,
        run_script_href: &crate::assets::RUN_JS.href,
    });
    if let Some(status) = status {
        *response.status_mut() = status;
    }
    response
}

// The output after byte `from`, for the run page's script: the text, where
// it starts, where the next part starts, and the run's state.
pub(super) async fn log(
    State(app): Shared,
    viewer: Viewer,
    Path((project, id)): Path<(String, i64)>,
    Query(query): Query<LogQuery>,
) -> Response {
    blocking(move || {
        let Some(actor) = viewer.0.clone() else {
            return super::api::problem(StatusCode::UNAUTHORIZED, "this request needs a token");
        };
        let found = of_project(&app, &project, id).and_then(|_| {
            super::api::runs::with_db(&app, |db| db.run_log(&actor, id, query.from.unwrap_or(0)))
        });
        match found {
            Ok(log) => ([(header::CACHE_CONTROL, "no-store")], Json(log)).into_response(),
            Err(e) => super::api::failed(&app, &e),
        }
    })
    .await
}

pub(super) async fn stop(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, id)): Path<(String, i64)>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return (
            StatusCode::FORBIDDEN,
            "Runs stop only from this site's own pages.",
        )
            .into_response();
    }
    blocking(move || {
        let Some(actor) = viewer.0.clone() else {
            return app.fail(StatusCode::UNAUTHORIZED, "sign in to stop a run");
        };
        let stopped = of_project(&app, &project, id)
            .and_then(|_| super::api::runs::with_db(&app, |db| db.stop_run(&actor, id)));
        match stopped {
            Ok(_) => Redirect::to(&format!("/p/{project}/runs/{id}")).into_response(),
            Err(e) => {
                let status = match e.kind() {
                    ErrorKind::Conflict => StatusCode::CONFLICT,
                    ErrorKind::Permission => StatusCode::FORBIDDEN,
                    _ => return app.fail_error(&e),
                };
                let message = super::shown(&app.home, &e.to_string());
                render_run(&app, &viewer, &project, id, Some((status, message)))
            }
        }
    })
    .await
}
