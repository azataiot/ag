// A person's notes, over the API. Every route reads and writes the notes of
// the person whose token came with the request, and no one else's: there is
// no route to another person's notes, an admin's token included.
//
// Only a person's own token reaches them. An agent session's token is
// refused, so an agent reads a note only when the person hands it over.

use super::{WRITE_TURN, base_of, blocking, failed, problem, reader, writer};
use crate::serve::{App, Shared, Viewer};
use ag_core::notes::{self, index};
use ag_core::remote::NoteWritten;
use ag_core::server::actor::Actor;
use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const SEARCH_LIMIT: usize = 50;
const HISTORY_LIMIT: usize = 100;

pub(super) fn mount(router: Router<Arc<App>>, at: &dyn Fn(&str) -> String) -> Router<Arc<App>> {
    router
        .route(&at("/u/notes"), get(list))
        .route(&at("/u/notes/{name}"), get(read).put(write).delete(remove))
        .route(&at("/u/notes/{name}/rename"), post(rename))
        .route(&at("/u/notes/{name}/history"), get(history))
        .route(&at("/u/notes/{name}/restore"), post(restore))
}

// A person's own token: an agent session reaches no notes through the API.
fn own(actor: Actor) -> Result<Actor, Response> {
    if actor.agent.is_some() {
        return Err(problem(
            StatusCode::FORBIDDEN,
            "notes belong to a person: an agent session's token does not reach them",
        ));
    }
    Ok(actor)
}

fn reading(viewer: Viewer) -> Result<Actor, Response> {
    own(reader(viewer)?)
}

fn writing(viewer: Viewer, headers: &HeaderMap) -> Result<Actor, Response> {
    own(writer(viewer, headers)?)
}

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    tag: Option<String>,
}

#[derive(Serialize)]
struct Listed {
    notes: Vec<index::Row>,
}

#[derive(Serialize)]
struct Found {
    hits: Vec<index::Hit>,
}

async fn list(State(app): Shared, viewer: Viewer, Query(query): Query<ListQuery>) -> Response {
    let actor = match reading(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let owner = actor.person_id;
        let q = query.q.as_deref().map(str::trim).unwrap_or_default();
        if !q.is_empty() {
            return match index::search(&app.home, owner, q, SEARCH_LIMIT) {
                Ok(hits) => Json(Found { hits }).into_response(),
                Err(e) => failed(&app, &e),
            };
        }
        let tag = query.tag.as_deref().filter(|t| !t.is_empty());
        match index::list(&app.home, owner, tag) {
            Ok(notes) => Json(Listed { notes }).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

#[derive(Deserialize)]
struct ReadQuery {
    #[serde(default)]
    at: Option<String>,
}

async fn read(
    State(app): Shared,
    viewer: Viewer,
    Path(name): Path<String>,
    Query(query): Query<ReadQuery>,
) -> Response {
    let actor = match reading(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let found = match query.at.as_deref() {
            Some(at) => notes::read_at(&app.home, actor.person_id, &name, at),
            None => notes::read(&app.home, actor.person_id, &name),
        };
        match found {
            Ok(note) => Json(note).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

#[derive(Deserialize)]
pub(in crate::serve) struct NoteWrite {
    pub(in crate::serve) text: String,
    #[serde(default)]
    pub(in crate::serve) base: Option<String>,
}

fn written_of(written: notes::Written) -> NoteWritten {
    NoteWritten {
        name: written.name,
        revision: written.revision,
        created: written.created,
        changed: written.changed,
    }
}

// Records a change to a person's notes in the history and the event log, and
// keeps their rows in the index current.
fn recorded(app: &App, actor: &Actor, action: &str, name: &str, path: &std::path::Path) {
    app.wrote(&Viewer(Some(actor.clone())), action, path);
    if let Err(e) = index::update(&app.home, actor.person_id, name) {
        eprintln!("ag: cannot index the note {name}: {e}");
    }
}

// Writes a note and records it, as the API and the web view both do.
pub(in crate::serve) fn put(
    app: &App,
    actor: &Actor,
    name: &str,
    input: &NoteWrite,
) -> ag_core::Result<NoteWritten> {
    let diagrams = crate::mermaid::check(&input.text);
    if let Some(refused) = crate::mermaid::refusal(name, &diagrams) {
        return Err(ag_core::Error::invalid(refused));
    }
    let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let written = notes::put(
        &app.home,
        actor.person_id,
        name,
        &input.text,
        base_of(input.base.as_deref()),
    )?;
    if written.changed {
        let action = if written.created {
            "note.create"
        } else {
            "note.write"
        };
        recorded(app, actor, action, &written.name, &written.file);
    }
    Ok(written_of(written))
}

fn written_response(app: &App, written: ag_core::Result<NoteWritten>) -> Response {
    match written {
        Ok(written) => {
            let status = if written.created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            (status, Json(written)).into_response()
        }
        Err(e) => failed(app, &e),
    }
}

async fn write(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(input): Json<NoteWrite>,
) -> Response {
    let actor = match writing(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || written_response(&app, put(&app, &actor, &name, &input))).await
}

#[derive(Deserialize)]
struct RemoveQuery {
    #[serde(default)]
    base: Option<String>,
}

async fn remove(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(name): Path<String>,
    Query(query): Query<RemoveQuery>,
) -> Response {
    let actor = match writing(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        match notes::remove(&app.home, actor.person_id, &name, query.base.as_deref()) {
            Ok(removed) => {
                recorded(&app, &actor, "note.remove", &removed.name, &removed.file);
                Json(written_of(removed)).into_response()
            }
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

#[derive(Deserialize)]
struct RenameInput {
    to: String,
}

#[derive(Serialize)]
struct RenameOutput {
    from: String,
    to: String,
}

async fn rename(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(input): Json<RenameInput>,
) -> Response {
    let actor = match writing(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        match notes::rename(&app.home, actor.person_id, &name, &input.to) {
            Ok(renamed) => {
                let folder = renamed.folder.join(&renamed.to);
                recorded(&app, &actor, "note.rename", &renamed.to, &folder);
                if let Err(e) = index::update(&app.home, actor.person_id, &renamed.from) {
                    eprintln!("ag: cannot index the note {}: {e}", renamed.from);
                }
                Json(RenameOutput {
                    from: renamed.from,
                    to: renamed.to,
                })
                .into_response()
            }
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

#[derive(Serialize)]
struct History {
    changes: Vec<notes::Change>,
}

async fn history(State(app): Shared, viewer: Viewer, Path(name): Path<String>) -> Response {
    let actor = match reading(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match notes::history(&app.home, actor.person_id, &name, HISTORY_LIMIT) {
            Ok(changes) => Json(History { changes }).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

#[derive(Deserialize)]
struct RestoreInput {
    at: String,
}

async fn restore(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(input): Json<RestoreInput>,
) -> Response {
    let actor = match writing(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let restored = notes::restore(&app.home, actor.person_id, &name, &input.at).map(|w| {
            if w.changed {
                recorded(&app, &actor, "note.restore", &w.name, &w.file);
            }
            written_of(w)
        });
        written_response(&app, restored)
    })
    .await
}
