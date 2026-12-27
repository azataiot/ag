use super::DocPath;
use crate::serve::{App, Shared, Viewer, blocking};
use ag_core::docs::Scope;
use ag_core::{comments, diff, docs};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
pub(super) struct DiffQuery {
    #[serde(default)]
    revision: String,
    #[serde(default)]
    from: String,
    #[serde(default)]
    mode: String,
}

#[derive(Serialize)]
struct DiffResponse {
    added: usize,
    removed: usize,
    mode: String,
    rendered: String,
    raw: String,
}

pub(super) async fn doc_diff(
    State(app): Shared,
    Path(path): Path<DocPath>,
    Query(query): Query<DiffQuery>,
) -> Response {
    blocking(move || serve_diff(&app, path.scope(), &path.doc, &query)).await
}

fn serve_diff(app: &App, scope: Scope, name: &str, query: &DiffQuery) -> Response {
    let found = match docs::find(&app.home, scope, name) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let old = if query.revision.is_empty() {
        let from = query.from.trim();
        let loaded = match comments::load(&found.comments_dir()) {
            Ok(loaded) => loaded,
            Err(e) => return app.fail(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        };
        if !loaded.rounds.iter().any(|r| r.blob == from) {
            return app.fail(StatusCode::BAD_REQUEST, "no review round matches this blob");
        }
        docs::read_blob(&app.home, from)
    } else {
        docs::revision_text(&app.home, &found, &query.revision)
    };
    let current = match docs::read(&found) {
        Ok(text) => text,
        Err(e) => return app.fail(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let old = match old {
        Ok(text) => text,
        Err(e) => return app.fail(StatusCode::BAD_REQUEST, &e.to_string()),
    };
    let computed = diff::diff_markdown(&old, &current, &scope.web_path(), &found);
    let mode = if query.mode == "raw" {
        "raw".to_string()
    } else {
        "rendered".to_string()
    };
    axum::Json(DiffResponse {
        added: computed.stats.added,
        removed: computed.stats.removed,
        mode,
        rendered: computed.rendered_html,
        raw: computed.raw_html,
    })
    .into_response()
}

#[derive(Serialize)]
struct RevResponse {
    blob: String,
    open: usize,
    sent: bool,
    round_count: usize,
    // The open approval requests, each with what it asks.
    asks: String,
}

pub(super) async fn doc_rev(
    State(app): Shared,
    viewer: Viewer,
    Path(path): Path<DocPath>,
) -> Response {
    blocking(move || serve_rev(&app, &viewer, path.scope(), &path.doc)).await
}

fn serve_rev(app: &App, viewer: &Viewer, scope: Scope, name: &str) -> Response {
    let found = match docs::find(&app.home, scope, name) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let blob = docs::blob(&found).unwrap_or_default();
    let loaded = comments::load(&found.comments_dir()).unwrap_or_default();
    let open = loaded.threads.iter().filter(|t| t.is_open()).count();
    let sent = ag_core::review::is_sent(&found, &loaded);
    let asks = match super::requests::open_now(app, viewer, scope, &found, &loaded) {
        Ok(asks) => asks,
        Err(e) => return app.fail_error(&e),
    };
    axum::Json(RevResponse {
        blob,
        open,
        sent,
        round_count: loaded.rounds.len(),
        asks,
    })
    .into_response()
}
