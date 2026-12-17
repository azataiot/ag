// Settings that hold for the whole server. The hub that datasets go to:
// anyone signed in reads it, since `ag data` needs it on every machine, and
// only an admin changes it.

use super::approvals::with_db;
use super::{blocking, failed, reader, writer};
use crate::serve::{App, Shared, Viewer};
use ag_core::server::db::HubChange;
use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use std::sync::Arc;

pub(super) fn mount(router: Router<Arc<App>>, at: &dyn Fn(&str) -> String) -> Router<Arc<App>> {
    router.route(&at("/settings/hub"), get(hub).put(set_hub))
}

async fn hub(State(app): Shared, viewer: Viewer) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    blocking(move || match with_db(&app, |db| db.hub_settings()) {
        Ok(settings) => Json(settings).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

async fn set_hub(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Json(input): Json<HubChange>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match with_db(&app, |db| db.set_hub_settings(&actor, &input)) {
            Ok(settings) => Json(settings).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}
