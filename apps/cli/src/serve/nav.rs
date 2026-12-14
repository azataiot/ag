// What the console's sidebar shows: the projects the viewer reads and, on
// an ag server, how much waits or works now. Pages fetch it after they
// paint, so no page waits on it. On an ag server each tab then holds one
// event stream, which sends the sidebar again when it changes and tells a
// live page to patch its rows.

use super::{App, Shared, Viewer, blocking};
use ag_core::docs;
use ag_core::server::db::{Level, RunFilter, TaskFilter, TaskState};
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use std::sync::Arc;
use std::time::Duration;

// A write from another process, such as `ag server` on the same machine,
// does not wake the stream: it is seen within this long.
const QUIET: Duration = Duration::from_secs(15);
// Writes come in bursts: the stream waits this long after one before it
// looks, so a burst costs one look.
const SETTLE: Duration = Duration::from_millis(300);

#[derive(Serialize, PartialEq)]
struct Nav {
    server: bool,
    projects: Vec<String>,
    counts: Option<Counts>,
}

#[derive(Serialize, Default, PartialEq)]
struct Counts {
    // Questions agents wait on that this viewer may answer.
    approvals: usize,
    working: usize,
    claimed: usize,
    open: usize,
    runs: usize,
    // Mail that waits unread for the viewer.
    mail: i64,
    // Open feedback on ag that the viewer may read.
    feedback: usize,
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
                feedback: super::agent_feedback::open_count(app, viewer)?,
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

// One stream per tab: `nav` carries the sidebar whenever it differs from
// what the tab has, and `changed` says that something was written, so a
// live page fetches itself and patches the rows that differ.
pub(super) async fn events(State(app): Shared, viewer: Viewer) -> Response {
    let Some(mode) = app.server.clone() else {
        return app.fail(StatusCode::NOT_FOUND, "live events come from an ag server");
    };
    let mut woken = mode.changed.subscribe();
    let (send, receive) = tokio::sync::mpsc::channel::<Event>(4);
    tokio::spawn(async move {
        let mut seen: Option<(u64, i64)> = None;
        let mut sent: Option<Nav> = None;
        loop {
            let looked = {
                let (app, viewer, mode) = (app.clone(), viewer.clone(), mode.clone());
                tokio::task::spawn_blocking(move || look(&app, &viewer, &mode, seen)).await
            };
            match looked {
                Ok(Ok(Some((generation, nav)))) => {
                    let first = seen.is_none();
                    seen = Some(generation);
                    if sent.as_ref() != Some(&nav) {
                        let Ok(event) = Event::default().event("nav").json_data(&nav) else {
                            return;
                        };
                        if send.send(event).await.is_err() {
                            return;
                        }
                        sent = Some(nav);
                    }
                    if !first {
                        let event = Event::default()
                            .event("changed")
                            .data(format!("{}.{}", generation.0, generation.1));
                        if send.send(event).await.is_err() {
                            return;
                        }
                    }
                }
                Ok(Ok(None)) => {}
                // A viewer who lost access, or a database that cannot
                // answer: the tab falls back to what it has.
                Ok(Err(_)) | Err(_) => return,
            }
            tokio::select! {
                woke = woken.changed() => {
                    if woke.is_err() {
                        return;
                    }
                    tokio::time::sleep(SETTLE).await;
                }
                _ = tokio::time::sleep(QUIET) => {}
                _ = send.closed() => return,
            }
        }
    });
    let events = futures_util::stream::unfold(receive, |mut receive| async move {
        receive
            .recv()
            .await
            .map(|event| (Ok::<_, std::convert::Infallible>(event), receive))
    });
    (
        [(header::CACHE_CONTROL, "no-store")],
        Sse::new(events).keep_alive(KeepAlive::default()),
    )
        .into_response()
}

// The sidebar, when the database moved since `seen`.
fn look(
    app: &App,
    viewer: &Viewer,
    mode: &Arc<super::identity::ServerMode>,
    seen: Option<(u64, i64)>,
) -> ag_core::Result<Option<((u64, i64), Nav)>> {
    let generation = {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        db.generation()?
    };
    if seen == Some(generation) {
        return Ok(None);
    }
    Ok(Some((generation, find(app, viewer)?)))
}
