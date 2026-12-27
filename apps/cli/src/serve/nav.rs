// What the console's sidebar shows: the projects the viewer reads and how
// much waits or works now. Pages fetch it after they paint, so no page
// waits on it. Each tab then holds one event stream, which sends the
// sidebar again when it changes and tells a live page to patch its rows.

use super::side::Mark;
use super::{App, Shared, Viewer, blocking, inbox};
use ag_core::server::db::{Level, RunFilter, TaskFilter, TaskState};
use axum::extract::State;
use axum::http::header;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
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
    projects: Vec<String>,
    // The mark of each project, in their order.
    marks: Vec<Mark>,
    // How much waits for the viewer in each project that has some.
    waits: BTreeMap<String, usize>,
    // The projects where more may wait, since a source could not be read.
    unsure: BTreeSet<String>,
    counts: Counts,
}

// The sidebar with the state of the server it was read in, for a browser
// that has no stream.
#[derive(Serialize)]
struct Asked {
    state: String,
    #[serde(flatten)]
    nav: Nav,
}

#[derive(Serialize, Default, PartialEq)]
struct Counts {
    // What the start page lists, and whether a part of it could not be read.
    inbox: usize,
    inbox_partial: bool,
    // Questions agents wait on that this viewer may answer, or none when
    // they could not be read.
    approvals: Option<usize>,
    working: usize,
    claimed: usize,
    open: usize,
    runs: usize,
    // Mail that waits unread for the viewer, or none when it could not be read.
    mail: Option<i64>,
    // Open feedback on ag that the viewer may read.
    feedback: usize,
}

pub(super) async fn nav(State(app): Shared, viewer: Viewer) -> Response {
    let asked = move |app: &App| {
        let state = app.server.state(&app.home, &viewer)?;
        let nav = find(app, &viewer)?;
        Ok(Asked { state, nav })
    };
    blocking(move || match asked(&app) {
        Ok(nav) => ([(header::CACHE_CONTROL, "no-store")], axum::Json(nav)).into_response(),
        Err(e) => app.fail_error(&e),
    })
    .await
}

fn find(app: &App, viewer: &Viewer) -> ag_core::Result<Nav> {
    let reach = app.reach(viewer)?;
    let inbox = inbox::find(app, viewer)?;
    let mut counts = Counts {
        inbox: inbox.items.len(),
        inbox_partial: inbox.partial(),
        approvals: (!inbox.lost(inbox::APPROVALS)).then(|| inbox.approvals()),
        working: super::api::working(app, viewer)?.len(),
        mail: super::mail::unread_total(app, viewer)
            .inspect_err(|e| eprintln!("ag: cannot count the unread mail: {e}"))
            .ok(),
        feedback: super::agent_feedback::open_count(app, viewer)?,
        ..Counts::default()
    };
    let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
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
        .runs_where(RunFilter::Active, usize::MAX, |p| reach.can(p, Level::Read))?
        .len();
    Ok(Nav {
        waits: inbox.by_project(),
        unsure: inbox.unsure,
        marks: inbox.projects.iter().map(|p| Mark::of(p)).collect(),
        projects: inbox.projects,
        counts,
    })
}

// One stream per tab: `nav` carries the sidebar whenever it differs from
// what the tab has, and `changed` says that something was written, so a
// live page fetches itself and patches the rows that differ. The id of both
// is the state of the server, by which a tab that was away, or whose page
// was laid out before the stream began, sees that it missed a write.
pub(super) async fn events(State(app): Shared, viewer: Viewer) -> Response {
    let mode = app.server.clone();
    let mut woken = mode.changed.subscribe();
    let (send, receive) = tokio::sync::mpsc::channel::<Event>(4);
    tokio::spawn(async move {
        let mut seen: Option<String> = None;
        let mut sent: Option<Nav> = None;
        loop {
            let looked = {
                let (app, viewer, mode) = (app.clone(), viewer.clone(), mode.clone());
                let seen = seen.clone();
                tokio::task::spawn_blocking(move || look(&app, &viewer, &mode, seen.as_deref()))
                    .await
            };
            match looked {
                Ok(Ok(Some((id, nav)))) => {
                    let first = seen.is_none();
                    seen = Some(id.clone());
                    if sent.as_ref() != Some(&nav) {
                        let Ok(event) = Event::default().event("nav").id(&id).json_data(&nav)
                        else {
                            return;
                        };
                        if send.send(event).await.is_err() {
                            return;
                        }
                        sent = Some(nav);
                    }
                    if !first {
                        let event = Event::default().event("changed").id(&id).data(&id);
                        if send.send(event).await.is_err() {
                            return;
                        }
                    }
                }
                // Nothing moved. The tab hears from the stream all the same, so
                // one that hears nothing for long knows the line is cut.
                Ok(Ok(None)) => {
                    let event = Event::default().event("still").data("still");
                    if send.send(event).await.is_err() {
                        return;
                    }
                }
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
    seen: Option<&str>,
) -> ag_core::Result<Option<(String, Nav)>> {
    let state = mode.state(&app.home, viewer)?;
    if seen == Some(state.as_str()) {
        return Ok(None);
    }
    Ok(Some((state, find(app, viewer)?)))
}
