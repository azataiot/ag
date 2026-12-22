// The agents' memory files, over the API: the markdown under `memory/` for
// the user and under a project's `memory/`, read and written whole.

use super::{WRITE_TURN, base_of, blocking, failed, reader, scope_of, writer};
use crate::serve::{App, Shared, Viewer};
use ag_core::memory::files;
use ag_core::remote::MemoryWritten;
use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::Arc;

pub(super) fn mount(router: Router<Arc<App>>, at: &dyn Fn(&str) -> String) -> Router<Arc<App>> {
    router
        .route(&at("/p/{project}/memory"), get(list))
        .route(&at("/u/memory"), get(list))
        .route(
            &at("/p/{project}/memory/{*path}"),
            get(read).put(write).delete(remove),
        )
        .route(
            &at("/u/memory/{*path}"),
            get(read).put(write).delete(remove),
        )
}

type Parts = Path<BTreeMap<String, String>>;

async fn list(State(app): Shared, viewer: Viewer, parts: Option<Parts>) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    let project = parts.and_then(|Path(p)| p.get("project").cloned());
    blocking(
        move || match files::list(&app.home, scope_of(project.as_deref())) {
            Ok(found) => Json(found).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn read(State(app): Shared, viewer: Viewer, Path(parts): Parts) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    blocking(move || {
        let project = parts.get("project").map(String::as_str);
        let path = parts.get("path").map(String::as_str).unwrap_or_default();
        match files::read(&app.home, scope_of(project), path) {
            Ok(note) => Json(note).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

#[derive(Deserialize)]
pub(in crate::serve) struct MemoryWrite {
    pub(in crate::serve) text: String,
    #[serde(default)]
    pub(in crate::serve) base: Option<String>,
}

// Writes a memory file and records it in the history, as the API, MCP and the
// web view all do.
pub(in crate::serve) fn put(
    app: &App,
    viewer: Viewer,
    project: Option<&str>,
    path: &str,
    input: &MemoryWrite,
) -> ag_core::Result<MemoryWritten> {
    let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let written = files::put(
        &app.home,
        scope_of(project),
        path,
        &input.text,
        base_of(input.base.as_deref()),
    )?;
    if written.changed {
        let action = if written.created {
            "memory.create"
        } else {
            "memory.write"
        };
        app.wrote(&viewer, action, &written.file);
    }
    Ok(MemoryWritten {
        revision: written.revision,
        created: written.created,
        changed: written.changed,
    })
}

async fn write(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(parts): Parts,
    Json(input): Json<MemoryWrite>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let project = parts.get("project").map(String::as_str);
        let path = parts.get("path").map(String::as_str).unwrap_or_default();
        match put(&app, Viewer(Some(actor)), project, path, &input) {
            Ok(written) => {
                let status = if written.created {
                    StatusCode::CREATED
                } else {
                    StatusCode::OK
                };
                (status, Json(written)).into_response()
            }
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

#[derive(Deserialize)]
struct BaseQuery {
    #[serde(default)]
    base: Option<String>,
}

async fn remove(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(parts): Parts,
    Query(q): Query<BaseQuery>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let project = parts.get("project").map(String::as_str);
        let path = parts.get("path").map(String::as_str).unwrap_or_default();
        match files::remove(
            &app.home,
            scope_of(project),
            path,
            base_of(q.base.as_deref()),
        ) {
            Ok(file) => {
                app.wrote(&Viewer(Some(actor)), "memory.delete", &file);
                StatusCode::NO_CONTENT.into_response()
            }
            Err(e) => failed(&app, &e),
        }
    })
    .await
}
