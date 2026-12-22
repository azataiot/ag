// The vault over the API: devices, and the ciphertext of secrets.
//
// A device is a machine's public keys in a card signed by its own SSH key.
// The server keeps the cards and the signatures other devices add, but it
// never holds a key and never decides trust: each machine checks the
// signatures itself. A scope is a project's secrets (`/p/{project}`) or the
// caller's own global layer (`/u`). Reading ciphertext needs write access to
// the project, uses an agent session's yes where the approval rules guard
// the layer, and is logged.

use super::approvals::with_db;
use super::{blocking, failed, reader, writer};
use crate::serve::{App, Shared, Viewer};
use ag_core::server::Actor;
use ag_core::server::db::{
    AllowChange, ExpiryChange, NewDevice, NewSecretVersion, Rotation, SecretScope,
};
use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

// The read log's length, at most.
const MAX_READS: usize = 500;

// The most one rotation request may hold. A rotation carries the new
// ciphertext of a scope's stale versions, each sealed to every device in
// base64, so a whole fleet scope passes axum's default 2 MB. ag sends a
// rotation in parts of about a megabyte, so this bounds one large version
// on its own, and a whole scope from a client that sends it in one piece.
pub(super) const ROTATE_BODY_LIMIT: usize = 64 * 1024 * 1024;

pub(super) fn mount(router: Router<Arc<App>>, at: &dyn Fn(&str) -> String) -> Router<Arc<App>> {
    let mut router = router
        .route(&at("/devices"), get(list_devices).post(add_device))
        .route(&at("/devices/{id}"), delete(revoke_device))
        .route(&at("/devices/{id}/sign"), post(vouch_device))
        .route(&at("/secrets/stale"), get(stale))
        .route(&at("/p/{project}/secrets-copy"), get(copy_check))
        .route(
            &at("/p/{project}/secrets-allow"),
            get(allowed_globals).post(change_allowed_globals),
        );
    for scope in ["/p/{project}", "/u"] {
        router = router
            .route(&at(&format!("{scope}/secrets")), get(list_secrets))
            .route(&at(&format!("{scope}/secrets/{{env}}")), get(read_secrets))
            .route(
                &at(&format!("{scope}/secrets/{{env}}/{{name}}")),
                put(put_secret),
            )
            .route(
                &at(&format!("{scope}/secrets/{{env}}/{{name}}/expiry")),
                put(set_expiry),
            )
            .route(&at(&format!("{scope}/secrets-rotate")), post(rotate))
            .route(&at(&format!("{scope}/secrets-recipients")), get(recipients))
            .route(&at(&format!("{scope}/secrets-reads")), get(reads));
    }
    router
}

type Params = Path<HashMap<String, String>>;

// The scope a path names: a project's, or the caller's own.
fn scope_of(actor: &Actor, params: &HashMap<String, String>) -> ag_core::Result<SecretScope> {
    match params.get("project") {
        Some(project) => SecretScope::project(project),
        None => SecretScope::person(&actor.person),
    }
}

fn param<'a>(params: &'a HashMap<String, String>, name: &str) -> &'a str {
    params.get(name).map(String::as_str).unwrap_or_default()
}

#[derive(Deserialize, Default)]
struct DevicesQuery {
    #[serde(default)]
    revoked: Option<bool>,
}

async fn list_devices(
    State(app): Shared,
    viewer: Viewer,
    Query(q): Query<DevicesQuery>,
) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    let revoked = q.revoked.unwrap_or(false);
    blocking(move || match with_db(&app, |db| db.devices(revoked)) {
        Ok(found) => Json(found).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

async fn add_device(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Json(input): Json<NewDevice>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match with_db(&app, |db| db.add_device(&actor, &input)) {
            Ok(device) => (StatusCode::CREATED, Json(device)).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

#[derive(Deserialize)]
struct Vouch {
    by: i64,
    signature: String,
}

async fn vouch_device(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(input): Json<Vouch>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        match with_db(&app, |db| {
            db.vouch_device(&actor, id, input.by, &input.signature)
        }) {
            Ok(device) => Json(device).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn revoke_device(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match with_db(&app, |db| db.revoke_device(&actor, id)) {
            Ok(device) => Json(device).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

#[derive(Deserialize, Default)]
struct ListQuery {
    #[serde(default)]
    env: Option<String>,
}

async fn list_secrets(
    State(app): Shared,
    viewer: Viewer,
    Path(params): Params,
    Query(q): Query<ListQuery>,
) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        match with_db(&app, |db| {
            db.list_secrets(&actor, &scope_of(&actor, &params)?, q.env.as_deref())
        }) {
            Ok(found) => Json(found).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

#[derive(Deserialize, Default)]
struct ReadQuery {
    #[serde(default)]
    machine: Option<String>,
    // The machine's own rules guard the layer, so an agent session needs
    // its yes even where the server's rules say nothing.
    #[serde(default)]
    guarded: Option<bool>,
}

async fn read_secrets(
    State(app): Shared,
    viewer: Viewer,
    Path(params): Params,
    Query(q): Query<ReadQuery>,
) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let machine = q
            .machine
            .clone()
            .or_else(|| actor.agent.as_ref().map(|a| a.machine.clone()))
            .unwrap_or_else(|| "unknown".to_string());
        match with_db(&app, |db| {
            db.read_secrets(
                &actor,
                &scope_of(&actor, &params)?,
                param(&params, "env"),
                &machine,
                q.guarded.unwrap_or(false),
            )
        }) {
            Ok(found) => Json(found).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn put_secret(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(params): Params,
    Json(input): Json<NewSecretVersion>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        if input.env != param(&params, "env") || input.name != param(&params, "name") {
            return super::problem(
                StatusCode::BAD_REQUEST,
                "the version's env and name must be the ones in the path",
            );
        }
        match with_db(&app, |db| {
            db.put_secret(&actor, &scope_of(&actor, &params)?, &input)
        }) {
            Ok(version) => (StatusCode::CREATED, Json(version)).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

// Sets or clears when a secret stops working: plain text, so no device
// signs it and no ciphertext moves.
async fn set_expiry(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(params): Params,
    Json(input): Json<ExpiryChange>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        match with_db(&app, |db| {
            db.set_secret_expiry(
                &actor,
                &scope_of(&actor, &params)?,
                param(&params, "env"),
                param(&params, "name"),
                &input,
            )
        }) {
            Ok(version) => Json(version).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn rotate(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(params): Params,
    Json(input): Json<Rotation>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        match with_db(&app, |db| {
            db.rotate_secrets(&actor, &scope_of(&actor, &params)?, &input)
        }) {
            Ok(rotated) => Json(json!({ "rotated": rotated })).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn recipients(State(app): Shared, viewer: Viewer, Path(params): Params) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        match with_db(&app, |db| {
            db.recipients(&actor, &scope_of(&actor, &params)?)
        }) {
            Ok(found) => Json(found).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

#[derive(Deserialize)]
struct CopyQuery {
    from: String,
}

// Whether a machine may copy the secrets of an old project name into this
// one: a server stage of the rename closes it to the same people and
// devices first.
async fn copy_check(
    State(app): Shared,
    viewer: Viewer,
    Path(project): Path<String>,
    Query(q): Query<CopyQuery>,
) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        match with_db(&app, |db| {
            ag_core::server::rename::copy_check(&app.home, db, &actor, &q.from, &project)
        }) {
            Ok(found) => Json(found).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

#[derive(Deserialize, Default)]
struct ReadsQuery {
    #[serde(default)]
    limit: Option<usize>,
}

async fn reads(
    State(app): Shared,
    viewer: Viewer,
    Path(params): Params,
    Query(q): Query<ReadsQuery>,
) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let limit = q.limit.unwrap_or(100).clamp(1, MAX_READS);
    blocking(move || {
        match with_db(&app, |db| {
            db.reads_of(&actor, &scope_of(&actor, &params)?, limit)
        }) {
            Ok(found) => Json(found).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn stale(State(app): Shared, viewer: Viewer) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || match with_db(&app, |db| db.stale_secrets(&actor)) {
        Ok(found) => Json(
            found
                .into_iter()
                .map(|(scope, versions)| json!({ "scope": scope, "versions": versions }))
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

// The global secrets that the caller lets a project use: each person's own
// list, since the global secrets are each person's own.
async fn allowed_globals(
    State(app): Shared,
    viewer: Viewer,
    Path(project): Path<String>,
) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match with_db(&app, |db| db.allowed_globals(&actor, &project)) {
            Ok(list) => Json(list).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

// Adds and removes names, so two machines that change the list at once
// never undo each other.
async fn change_allowed_globals(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(project): Path<String>,
    Json(input): Json<AllowChange>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        match with_db(&app, |db| {
            db.change_allowed_globals(&actor, &project, &input)
        }) {
            Ok(list) => Json(list).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}
