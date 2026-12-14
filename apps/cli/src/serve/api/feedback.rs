// Feedback on ag itself, over the API: an agent or a person sends what is
// wrong or missing in ag, and people list it and mark it handled,
// dismissed or open again. Feedback is the server's, not a project's, so
// these routes sit outside /p/: an item about a project the caller cannot
// read is left out, as if it were not there.

use super::{blocking, failed, reader, writer};
use crate::serve::{App, Shared, Viewer};
use ag_core::server::Actor;
use ag_core::server::db::{
    Db, Feedback, FeedbackFilter, FeedbackKind, FeedbackState, FeedbackVia, NewFeedback,
};
use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use std::sync::Arc;

pub(super) fn mount(router: Router<Arc<App>>, at: &dyn Fn(&str) -> String) -> Router<Arc<App>> {
    router
        .route(&at("/feedback"), get(list_all).post(send_one))
        .route(&at("/feedback/{id}"), get(show_one))
        .route(&at("/feedback/{id}/{action}"), post(act_on))
}

pub(in crate::serve) const ACTIONS: [&str; 3] = ["handle", "dismiss", "reopen"];

#[derive(Deserialize, Default)]
pub(in crate::serve) struct ListQuery {
    #[serde(default)]
    pub(in crate::serve) state: Option<String>,
    #[serde(default)]
    pub(in crate::serve) kind: Option<String>,
    #[serde(default)]
    pub(in crate::serve) project: Option<String>,
}

// What a client sends: the feedback, and how it came. Only the CLI and a
// plain API call name themselves; the MCP tools set their own.
#[derive(Deserialize)]
struct Sent {
    #[serde(flatten)]
    feedback: NewFeedback,
    #[serde(default)]
    via: Option<String>,
}

#[derive(Deserialize, Default)]
pub(in crate::serve) struct StateChange {
    #[serde(default)]
    pub(in crate::serve) note: Option<String>,
}

pub(in crate::serve) fn with_db<T>(
    app: &App,
    work: impl FnOnce(&Db) -> ag_core::Result<T>,
) -> ag_core::Result<T> {
    let Some(mode) = &app.server else {
        return Err(ag_core::Error::not_found(
            "feedback lives on an ag server, and this is a store's web view",
        ));
    };
    let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
    work(&db)
}

// The items a viewer may see: those about no project, or about one they read.
pub(in crate::serve) fn list(
    app: &App,
    viewer: &Viewer,
    query: &ListQuery,
) -> ag_core::Result<Vec<Feedback>> {
    let filter = FeedbackFilter::parse(query.state.as_deref().unwrap_or_default())?;
    let kind = match query.kind.as_deref().filter(|k| !k.is_empty()) {
        Some(kind) => Some(FeedbackKind::parse(kind)?),
        None => None,
    };
    let project = query.project.as_deref().filter(|p| !p.is_empty());
    let reach = app.reach(viewer)?;
    let found = with_db(app, |db| db.feedback(filter))?;
    Ok(found
        .into_iter()
        .filter(|f| f.project.as_deref().is_none_or(|p| reach.reads(p)))
        .filter(|f| kind.is_none_or(|k| f.kind == k))
        .filter(|f| project.is_none_or(|p| f.project.as_deref() == Some(p)))
        .collect())
}

pub(in crate::serve) fn show(app: &App, viewer: &Viewer, id: i64) -> ag_core::Result<Feedback> {
    let item = with_db(app, |db| db.feedback_item(id))?;
    match &item.project {
        Some(project) if !app.reach(viewer)?.reads(project) => {
            Err(ag_core::Error::not_found(format!("no feedback {id}")))
        }
        _ => Ok(item),
    }
}

pub(in crate::serve) fn send(
    app: &App,
    actor: &Actor,
    input: &NewFeedback,
    via: FeedbackVia,
) -> ag_core::Result<Feedback> {
    // Feedback about a project names one the sender reaches.
    if let Some(project) = input.project.as_deref().filter(|p| !p.trim().is_empty())
        && !app
            .reach(&Viewer(Some(actor.clone())))?
            .reads(project.trim())
    {
        return Err(ag_core::Error::permission(format!(
            "{} may not read the project {project}",
            actor.person
        )));
    }
    with_db(app, |db| db.send_feedback(actor, input, via))
}

pub(in crate::serve) fn act(
    app: &App,
    actor: &Actor,
    id: i64,
    action: &str,
    input: &StateChange,
) -> ag_core::Result<Feedback> {
    let state = match action {
        "handle" => FeedbackState::Handled,
        "dismiss" => FeedbackState::Dismissed,
        "reopen" => FeedbackState::Open,
        other => {
            return Err(ag_core::Error::not_found(format!(
                "no feedback action {other}: use {}",
                ACTIONS.join(", ")
            )));
        }
    };
    show(app, &Viewer(Some(actor.clone())), id)?;
    with_db(app, |db| {
        db.set_feedback_state(actor, id, state, input.note.as_deref())
    })
}

async fn list_all(State(app): Shared, viewer: Viewer, Query(q): Query<ListQuery>) -> Response {
    if let Err(response) = reader(viewer.clone()) {
        return response;
    }
    blocking(move || match list(&app, &viewer, &q) {
        Ok(found) => Json(found).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

async fn send_one(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Json(input): Json<Sent>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let via = match input.via.as_deref() {
        Some("cli") => FeedbackVia::Cli,
        None | Some("") | Some("api") => FeedbackVia::Api,
        Some(other) => {
            return super::problem(
                StatusCode::BAD_REQUEST,
                format!("{other:?} is not how feedback comes: use cli or api"),
            );
        }
    };
    blocking(move || match send(&app, &actor, &input.feedback, via) {
        Ok(item) => (StatusCode::CREATED, Json(item)).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

async fn show_one(State(app): Shared, viewer: Viewer, Path(id): Path<i64>) -> Response {
    if let Err(response) = reader(viewer.clone()) {
        return response;
    }
    blocking(move || match show(&app, &viewer, id) {
        Ok(item) => Json(item).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

async fn act_on(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((id, action)): Path<(i64, String)>,
    body: Option<Json<StateChange>>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let input = body.map(|Json(b)| b).unwrap_or_default();
    blocking(move || match act(&app, &actor, id, &action, &input) {
        Ok(item) => Json(item).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}
