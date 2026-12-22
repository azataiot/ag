use super::{Shared, Viewer, blocking, home_crumb, render, same_origin, shown};
use crate::view::{Crumb, Layout};
use ag_core::{ErrorKind, comments, ui_feedback};
use askama::Template;
use axum::Json;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::{Deserialize, Serialize};

#[derive(Template)]
#[template(path = "feedback.html")]
struct EmptyFeedback {
    layout: Layout,
}

pub(super) async fn index(State(app): Shared) -> Response {
    blocking(move || match ui_feedback::queue(&app.home) {
        Ok(Some(_)) => Redirect::to("/u/docs/ui-feedback#a3t_comments").into_response(),
        Ok(None) => render(EmptyFeedback {
            layout: Layout::new(
                "UI feedback",
                vec![home_crumb(), Crumb::here("UI feedback")],
            )
            .with_section("ui-feedback")
            .headed(),
        }),
        Err(e) => app.fail_error(&e),
    })
    .await
}

#[derive(Deserialize)]
pub(super) struct Note {
    id: String,
    body: String,
    #[serde(flatten)]
    target: ui_feedback::UiTarget,
}

#[derive(Serialize)]
struct Saved {
    id: String,
}

pub(super) async fn save(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Form(note): Form<Note>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return (
            StatusCode::FORBIDDEN,
            "Comments come only from this site's own pages.",
        )
            .into_response();
    }
    blocking(move || {
        let author = app.author(&viewer);
        match ui_feedback::save(&app.home, &note.id, &author, &note.body, note.target) {
            Ok(id) => {
                let queue = app.home.user().join("docs").join(ui_feedback::NAME);
                app.wrote(&viewer, "ui-feedback.add", &queue);
                (StatusCode::CREATED, Json(Saved { id })).into_response()
            }
            Err(e) => {
                let status = match e.kind() {
                    ErrorKind::Invalid => StatusCode::BAD_REQUEST,
                    ErrorKind::Conflict => StatusCode::CONFLICT,
                    _ => StatusCode::INTERNAL_SERVER_ERROR,
                };
                (status, shown(&app.home, &e.to_string())).into_response()
            }
        }
    })
    .await
}

pub(super) async fn target(State(app): Shared, Path(id): Path<String>) -> Response {
    blocking(move || {
        let result = ui_feedback::queue(&app.home).and_then(|doc| match doc {
            Some(doc) => comments::load(&doc.comments_dir()).map(|loaded| {
                loaded
                    .threads
                    .into_iter()
                    .find(|t| t.id == id)
                    .and_then(|t| t.ui_target)
            }),
            None => Ok(None),
        });
        match result {
            Ok(Some(target)) => Json(target).into_response(),
            Ok(None) => StatusCode::NOT_FOUND.into_response(),
            Err(e) => app.fail_error(&e),
        }
    })
    .await
}
