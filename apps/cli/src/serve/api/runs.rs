// Runners and runs, over the API. A person's runner registers itself, waits
// for a run it can do, sends the run's output and says how it ended. Anyone
// who writes in a project asks for a run there, on their own runners; the
// list of runs shows to those who read the project, and a run's output only
// to the person whose run it is, and to their agents.

use super::{blocking, failed, reader, writer};
use crate::serve::{App, Shared, Viewer};
use crate::view;
use ag_core::server::Actor;
use ag_core::server::db::{
    BROWSER, Claimed, Db, Level, MOST_RUNS, NewRun, NewRunner, Reach, Run, RunEnd, RunFilter,
    RunState, Runner,
};
use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};

// How long a runner's claim waits for a run, at most.
const MAX_WAIT: u64 = 50;
const DEFAULT_WAIT: u64 = 20;

pub(super) fn mount(router: Router<Arc<App>>, at: &dyn Fn(&str) -> String) -> Router<Arc<App>> {
    router
        .route(&at("/runners"), get(runners).post(register))
        .route(&at("/runners/{name}/claim"), post(claim))
        .route(&at("/runs"), get(list_runs).post(ask))
        .route(&at("/runs/{id}"), get(show))
        .route(&at("/runs/{id}/log"), get(log))
        .route(&at("/runs/{id}/output"), post(output))
        .route(&at("/runs/{id}/end"), post(end))
        .route(&at("/runs/{id}/stop"), post(stop))
        .route(&at("/browser"), get(browser))
}

pub(in crate::serve) fn with_db<T>(
    app: &App,
    work: impl FnOnce(&Db) -> ag_core::Result<T>,
) -> ag_core::Result<T> {
    let mode = &app.server;
    let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
    work(&db)
}

#[derive(Deserialize, Default)]
pub(super) struct ListQuery {
    #[serde(default)]
    pub(super) state: Option<String>,
    #[serde(default)]
    pub(super) project: Option<String>,
}

#[derive(Deserialize, Default)]
struct ClaimQuery {
    #[serde(default)]
    wait: Option<u64>,
}

#[derive(Deserialize, Default)]
struct LogQuery {
    #[serde(default)]
    from: Option<i64>,
}

#[derive(Serialize)]
struct Pushed {
    stop: bool,
}

#[derive(Serialize)]
struct Browser {
    endpoint: Option<String>,
}

// The runs of one project, or of every project the viewer reads.
pub(in crate::serve) fn list(
    app: &App,
    viewer: &Viewer,
    project: Option<&str>,
    state: Option<&str>,
) -> ag_core::Result<Vec<Run>> {
    let filter = RunFilter::parse(state.unwrap_or_default())?;
    let reach = app.reach(viewer)?;
    with_db(app, |db| {
        db.runs_where(filter, MOST_RUNS, |p| {
            project.is_none_or(|want| want == p) && reach.can(p, Level::Read)
        })
    })
}

// The runners as the viewer may know them: their own, and those that serve a
// project they read. None names a project that they may not read.
pub(in crate::serve) fn known(viewer: &Viewer, reach: &Reach, all: Vec<Runner>) -> Vec<Runner> {
    all.into_iter()
        .filter_map(|mut runner| {
            runner.projects.retain(|p| reach.can(p, Level::Read));
            let own = viewer
                .0
                .as_ref()
                .is_some_and(|by| by.person == runner.person);
            (own || !runner.projects.is_empty()).then_some(runner)
        })
        .collect()
}

// The queued ones of these runs that no runner of the server that is online
// may take, whether or not the viewer may know of that runner.
pub(in crate::serve) fn alone<'a>(
    runs: &'a [Run],
    all: &[Runner],
    now: i64,
) -> impl Iterator<Item = &'a Run> {
    runs.iter()
        .filter(|r| r.state == RunState::Queued)
        .filter(move |r| !all.iter().any(|o| o.is_online(now) && o.takes(r)))
}

// Moves when time alone changes what the viewer sees of the runners: which of
// those they may know of are online, and which runs they read wait for none.
pub(in crate::serve) fn pulse(db: &Db, viewer: &Viewer, reach: &Reach) -> ag_core::Result<u64> {
    let now = view::now();
    let going = db.runs_where(RunFilter::Active, usize::MAX, |p| reach.reads(p))?;
    let all = db.runners()?;
    let alone: Vec<i64> = alone(&going, &all, now).map(|r| r.id).collect();
    let mut online: Vec<i64> = known(viewer, reach, all)
        .iter()
        .filter(|r| r.is_online(now))
        .map(|r| r.id)
        .collect();
    online.sort_unstable();
    let mut hasher = DefaultHasher::new();
    (alone, online).hash(&mut hasher);
    Ok(hasher.finish())
}

// One run, for someone who reads its project.
pub(super) fn one(app: &App, actor: &Actor, id: i64) -> ag_core::Result<Run> {
    with_db(app, |db| {
        let run = db.run(id)?;
        db.check_access(actor, &run.project, Level::Read)?;
        Ok(run)
    })
}

async fn runners(State(app): Shared, viewer: Viewer) -> Response {
    if let Err(response) = reader(viewer.clone()) {
        return response;
    }
    let found = move |app: &App| {
        let reach = app.reach(&viewer)?;
        let all = with_db(app, |db| db.runners())?;
        Ok(known(&viewer, &reach, all))
    };
    blocking(move || match found(&app) {
        Ok(found) => Json(found).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

async fn register(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Json(input): Json<NewRunner>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match with_db(&app, |db| db.register_runner(&actor, &input)) {
            Ok(runner) => Json(runner).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

// A runner waits for a run, a little at a time, so the database is free
// between looks.
async fn claim(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(name): Path<String>,
    Query(q): Query<ClaimQuery>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let wait = Duration::from_secs(q.wait.unwrap_or(DEFAULT_WAIT).min(MAX_WAIT));
    let until = Instant::now() + wait;
    loop {
        let looked = {
            let (app, actor, name) = (app.clone(), actor.clone(), name.clone());
            tokio::task::spawn_blocking(move || with_db(&app, |db| db.claim_run(&actor, &name)))
                .await
        };
        let found: Option<Claimed> = match looked {
            Ok(Ok(found)) => found,
            Ok(Err(e)) => return failed(&app, &e),
            Err(e) => return super::problem(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        };
        if let Some(claimed) = found {
            return Json(claimed).into_response();
        }
        if Instant::now() >= until {
            return StatusCode::NO_CONTENT.into_response();
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn list_runs(State(app): Shared, viewer: Viewer, Query(q): Query<ListQuery>) -> Response {
    if let Err(response) = reader(viewer.clone()) {
        return response;
    }
    blocking(
        move || match list(&app, &viewer, q.project.as_deref(), q.state.as_deref()) {
            Ok(found) => Json(found).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn ask(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Json(input): Json<NewRun>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match with_db(&app, |db| db.start_run(&actor, &input)) {
            Ok(run) => (StatusCode::CREATED, Json(run)).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn show(State(app): Shared, viewer: Viewer, Path(id): Path<i64>) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || match one(&app, &actor, id) {
        Ok(run) => Json(run).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

async fn log(
    State(app): Shared,
    viewer: Viewer,
    Path(id): Path<i64>,
    Query(q): Query<LogQuery>,
) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match with_db(&app, |db| db.run_log(&actor, id, q.from.unwrap_or(0))) {
            Ok(log) => Json(log).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn output(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(id): Path<i64>,
    body: Bytes,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match with_db(&app, |db| db.add_run_output(&actor, id, &body)) {
            Ok(stop) => Json(Pushed { stop }).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn end(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(id): Path<i64>,
    input: Option<Json<RunEnd>>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let input = input.map(|Json(input)| input).unwrap_or_default();
    blocking(
        move || match with_db(&app, |db| db.end_run(&actor, id, &input)) {
            Ok(run) => Json(run).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn stop(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || match with_db(&app, |db| db.stop_run(&actor, id)) {
        Ok(run) => Json(run).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

// Where the shared browser pool is, for agents and runners. The address
// holds no secret: each runner adds its own token.
async fn browser(State(app): Shared, viewer: Viewer) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    blocking(move || match with_db(&app, |db| db.setting(BROWSER)) {
        Ok(endpoint) => Json(Browser { endpoint }).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}
