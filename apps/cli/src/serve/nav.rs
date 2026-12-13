// What the console's sidebar shows: the projects the viewer reads and, on
// an ag server, how much waits or works now. Pages fetch it after they
// paint, so no page waits on it, and the sidebar polls it for the counts.

use super::{App, Shared, Viewer, blocking};
use ag_core::docs;
use ag_core::server::db::{Level, RunFilter, TaskFilter, TaskState};
use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use serde::Serialize;

#[derive(Serialize)]
struct Nav {
    server: bool,
    projects: Vec<String>,
    counts: Option<Counts>,
}

#[derive(Serialize, Default)]
struct Counts {
    // Questions agents wait on that this viewer may answer.
    approvals: usize,
    working: usize,
    claimed: usize,
    open: usize,
    runs: usize,
    // Mail that waits unread for the viewer.
    mail: i64,
}

pub(super) async fn nav(State(app): Shared, viewer: Viewer) -> Response {
    blocking(move || match find(&app, &viewer) {
        Ok(nav) => ([(header::CACHE_CONTROL, "no-store")], axum::Json(nav)).into_response(),
        Err(e) => app.fail_error(&e),
    })
    .await
}

fn find(app: &App, viewer: &Viewer) -> ag_core::Result<Nav> {
    let reach = app.reach(viewer)?;
    let projects = reach.readable(docs::projects(&app.home)?);
    let counts = match &app.server {
        Some(mode) => {
            let mut counts = Counts {
                approvals: super::approvals::rows(app, viewer, None)?
                    .0
                    .iter()
                    .filter(|a| a.may_decide)
                    .count(),
                working: super::api::working(app, viewer)?.len(),
                mail: super::mail::unread_total(app, viewer)?,
                ..Counts::default()
            };
            let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
            for t in db.tasks(None, TaskFilter::Active)? {
                if !reach.can(&t.project, Level::Read) {
                    continue;
                }
                match t.state {
                    TaskState::Claimed => counts.claimed += 1,
                    TaskState::Open => counts.open += 1,
                    TaskState::Done => {}
                }
            }
            counts.runs = db
                .runs(None, RunFilter::Active)?
                .iter()
                .filter(|r| reach.can(&r.project, Level::Read))
                .count();
            Some(counts)
        }
        None => None,
    };
    Ok(Nav {
        server: app.server.is_some(),
        projects,
        counts,
    })
}
