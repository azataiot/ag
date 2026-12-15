// A person's notifications over the API. `GET /notify?after=<cursor>&wait=`
// answers with what came since the cursor, waiting up to `wait` seconds
// when nothing has; `ag mail watch` holds it open and shows each notice on
// the desktop. `GET` and `PUT /notify/settings` read and change what counts.
// Only a person's own token reads them, never an agent session's.

use super::approvals::MAX_WAIT;
use super::{blocking, failed, mode, reader, writer};
use crate::serve::{App, Shared, Viewer};
use ag_core::server::db::{NoticeCursor, NotifyChange};
use axum::Json;
use axum::Router;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::Deserialize;
use std::sync::Arc;
use std::time::{Duration, Instant};

// A write from another process, such as `ag server` commands on the same
// machine, does not wake a waiter: it is seen within this long.
const QUIET: Duration = Duration::from_secs(10);
// Writes come in bursts; a waiter looks once the burst settles.
const SETTLE: Duration = Duration::from_millis(250);

pub(super) fn mount(router: Router<Arc<App>>, at: &dyn Fn(&str) -> String) -> Router<Arc<App>> {
    router
        .route(&at("/notify"), get(notices))
        .route(&at("/notify/settings"), get(settings).put(change))
}

#[derive(Deserialize, Default)]
struct NoticeQuery {
    #[serde(default)]
    after: Option<String>,
    #[serde(default)]
    wait: Option<u64>,
}

async fn notices(State(app): Shared, viewer: Viewer, Query(q): Query<NoticeQuery>) -> Response {
    let actor = match reader(viewer.clone()) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let server = match mode(&app) {
        Ok(server) => server,
        Err(response) => return response,
    };
    let after = match q.after.as_deref().map(NoticeCursor::parse).transpose() {
        Ok(after) => after,
        Err(e) => return failed(&app, &e),
    };
    let viewer = Viewer(Some(actor));
    let until = Instant::now() + Duration::from_secs(q.wait.unwrap_or(0).min(MAX_WAIT));
    // Subscribed before the first look, so a write between a look and the
    // wait still wakes it.
    let mut woken = server.changed.subscribe();
    loop {
        let looked = {
            let (app, viewer) = (app.clone(), viewer.clone());
            tokio::task::spawn_blocking(move || crate::serve::notify::since(&app, &viewer, after))
                .await
        };
        let found = match looked {
            Ok(Ok(found)) => found,
            Ok(Err(e)) => return failed(&app, &e),
            Err(e) => return failed(&app, &ag_core::Error::new(e.to_string())),
        };
        let left = until.saturating_duration_since(Instant::now());
        // With no cursor the answer is only where it stands, at once.
        if !found.notices.is_empty() || after.is_none() || left.is_zero() {
            return Json(found).into_response();
        }
        tokio::select! {
            woke = woken.changed() => {
                if woke.is_err() {
                    return Json(found).into_response();
                }
                tokio::time::sleep(SETTLE).await;
            }
            _ = tokio::time::sleep(left.min(QUIET)) => {}
        }
    }
}

async fn settings(State(app): Shared, viewer: Viewer) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match super::approvals::with_db(&app, |db| db.notify_prefs(&actor)) {
            Ok(prefs) => Json(prefs).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn change(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Json(input): Json<NotifyChange>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        match super::approvals::with_db(&app, |db| db.set_notify_prefs(&actor, &input)) {
            Ok(prefs) => Json(prefs).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}
