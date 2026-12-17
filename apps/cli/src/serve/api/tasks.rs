// The tasks of each project, over the API: list them, add one, and claim,
// release, hand off, finish or reopen one. The routes under a project need
// access to it, as every project route does: reading to look, writing to
// change. `GET /tasks` lists the tasks of every project the caller reads.

use super::{blocking, failed, reader, writer};
use crate::serve::{App, Shared, Viewer};
use ag_core::server::Actor;
use ag_core::server::db::{Level, Task, TaskFilter, TaskStep};
use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub(super) fn mount(router: Router<Arc<App>>, at: &dyn Fn(&str) -> String) -> Router<Arc<App>> {
    router
        .route(&at("/tasks"), get(list_all))
        .route(&at("/p/{project}/tasks"), get(list_project).post(add_one))
        .route(&at("/p/{project}/tasks/{id}"), get(show_one))
        .route(&at("/p/{project}/tasks/{id}/{action}"), post(act_on))
}

pub(super) const ACTIONS: [&str; 5] = ["claim", "release", "hand", "done", "reopen"];

#[derive(Deserialize, Default)]
pub(super) struct ListQuery {
    #[serde(default)]
    pub(super) state: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct NewTask {
    pub(super) title: String,
    #[serde(default)]
    pub(super) body: String,
    // Its tags, checked as every tag write is.
    #[serde(default)]
    pub(super) tags: Vec<String>,
}

#[derive(Deserialize, Default)]
pub(in crate::serve) struct TaskAction {
    // The person a hand-off names; none hands it to anyone.
    #[serde(default)]
    pub(in crate::serve) to: Option<String>,
    #[serde(default)]
    pub(in crate::serve) note: Option<String>,
}

#[derive(Serialize)]
pub(in crate::serve) struct TaskView {
    #[serde(flatten)]
    pub(in crate::serve) task: Task,
    pub(in crate::serve) steps: Vec<TaskStep>,
}

fn with_db<T>(
    app: &App,
    work: impl FnOnce(&ag_core::server::db::Db) -> ag_core::Result<T>,
) -> ag_core::Result<T> {
    let mode = &app.server;
    let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
    work(&db)
}

// The tasks of one project, or of every project the viewer reads.
pub(in crate::serve) fn list(
    app: &App,
    viewer: &Viewer,
    project: Option<&str>,
    state: Option<&str>,
) -> ag_core::Result<Vec<Task>> {
    let filter = TaskFilter::parse(state.unwrap_or_default())?;
    let reach = app.reach(viewer)?;
    let found = with_db(app, |db| match project {
        Some(project) => db.tasks(Some(&[project.to_string()]), filter),
        None => db.tasks(None, filter),
    })?;
    Ok(found
        .into_iter()
        .filter(|t| reach.can(&t.project, Level::Read))
        .collect())
}

pub(super) fn add(
    app: &App,
    actor: &Actor,
    project: &str,
    input: &NewTask,
) -> ag_core::Result<Task> {
    with_db(app, |db| {
        // The tags are checked first, so a refused tag adds no task.
        let tags = db.check_tags(actor, &input.tags, &[])?;
        let task = db.add_task(actor, project, &input.title, &input.body)?;
        if tags.is_empty() {
            return Ok(task);
        }
        db.set_task_tags(actor, task.id, &tags)?;
        db.task(task.id)
    })
}

pub(in crate::serve) fn show(app: &App, project: &str, id: i64) -> ag_core::Result<TaskView> {
    with_db(app, |db| {
        let task = of_project(db, project, id)?;
        Ok(TaskView {
            steps: db.task_steps(id)?,
            task,
        })
    })
}

fn of_project(db: &ag_core::server::db::Db, project: &str, id: i64) -> ag_core::Result<Task> {
    let task = db.task(id)?;
    if task.project != project {
        return Err(ag_core::Error::not_found(format!(
            "no task {id} in the project {project}"
        )));
    }
    Ok(task)
}

pub(in crate::serve) fn act(
    app: &App,
    actor: &Actor,
    project: &str,
    id: i64,
    action: &str,
    input: &TaskAction,
) -> ag_core::Result<Task> {
    let note = input.note.as_deref().filter(|n| !n.trim().is_empty());
    with_db(app, |db| {
        of_project(db, project, id)?;
        match action {
            "claim" => db.claim_task(actor, id),
            "release" => db.release_task(actor, id, note),
            "hand" => db.hand_off_task(actor, id, input.to.as_deref(), note),
            "done" => db.finish_task(actor, id, note),
            "reopen" => db.reopen_task(actor, id, note),
            other => Err(ag_core::Error::not_found(format!(
                "no task action {other}: use {}",
                ACTIONS.join(", ")
            ))),
        }
    })
}

async fn list_all(State(app): Shared, viewer: Viewer, Query(q): Query<ListQuery>) -> Response {
    if let Err(response) = reader(viewer.clone()) {
        return response;
    }
    blocking(
        move || match list(&app, &viewer, None, q.state.as_deref()) {
            Ok(found) => Json(found).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn list_project(
    State(app): Shared,
    viewer: Viewer,
    Path(project): Path<String>,
    Query(q): Query<ListQuery>,
) -> Response {
    if let Err(response) = reader(viewer.clone()) {
        return response;
    }
    blocking(
        move || match list(&app, &viewer, Some(&project), q.state.as_deref()) {
            Ok(found) => Json(found).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn add_one(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(project): Path<String>,
    Json(input): Json<NewTask>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || match add(&app, &actor, &project, &input) {
        Ok(task) => (StatusCode::CREATED, Json(task)).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

async fn show_one(
    State(app): Shared,
    viewer: Viewer,
    Path((project, id)): Path<(String, i64)>,
) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    blocking(move || match show(&app, &project, id) {
        Ok(view) => Json(view).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

async fn act_on(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, id, action)): Path<(String, i64, String)>,
    input: Option<Json<TaskAction>>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let input = input.map(|Json(input)| input).unwrap_or_default();
    blocking(
        move || match act(&app, &actor, &project, id, &action, &input) {
            Ok(task) => Json(task).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}
