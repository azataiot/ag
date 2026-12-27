// Approvals over the API. An agent session asks for a yes in a project, and
// a person approves or denies it; the agent waits for the answer by reading
// its question with `?wait=`. `GET /approvals` lists the questions of every
// project the caller reads, the open ones by default.

use super::{blocking, failed, reader, writer};
use crate::serve::{App, Shared, Viewer};
use ag_core::gate::Rules;
use ag_core::server::Actor;
use ag_core::server::db::{Approval, ApprovalFilter, ApprovalKind, Db, NewApproval};
use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use std::sync::Arc;
use std::time::{Duration, Instant};

// How long a read waits for a person's answer, at most.
pub(super) const MAX_WAIT: u64 = 50;

pub(super) fn mount(router: Router<Arc<App>>, at: &dyn Fn(&str) -> String) -> Router<Arc<App>> {
    router
        .route(&at("/approvals"), get(list_all))
        .route(&at("/approvals/{id}"), get(show_by_number))
        .route(&at("/u/approvals/{id}"), get(show_own))
        .route(&at("/u/approvals/{id}/request"), get(show_own_request))
        .route(&at("/u/approvals/{id}/{action}"), post(act_on_own))
        .route(&at("/p/{project}/approvals"), get(list_project).post(ask))
        .route(&at("/p/{project}/approvals/{id}"), get(show_one))
        .route(
            &at("/p/{project}/approvals/{id}/request"),
            get(show_request),
        )
        .route(&at("/p/{project}/approvals/{id}/{action}"), post(act_on))
        .route(
            &at("/p/{project}/approval-rules"),
            get(show_rules).put(set_rules),
        )
}

pub(super) const ACTIONS: [&str; 5] = ["approve", "always", "deny", "use", "withdraw"];

#[derive(Deserialize, Default)]
pub(super) struct ListQuery {
    #[serde(default)]
    pub(super) state: Option<String>,
}

#[derive(Deserialize, Default)]
pub(super) struct ShowQuery {
    // Seconds to wait while the question is pending.
    #[serde(default)]
    pub(super) wait: Option<u64>,
}

#[derive(Deserialize, Default)]
pub(super) struct Decision {
    #[serde(default)]
    pub(super) note: Option<String>,
}

pub(in crate::serve) fn with_db<T>(
    app: &App,
    work: impl FnOnce(&Db) -> ag_core::Result<T>,
) -> ag_core::Result<T> {
    let mode = &app.server;
    let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
    work(&db)
}

// The approvals of one project, or of every project the viewer reads.
pub(super) fn list(
    app: &App,
    viewer: &Viewer,
    project: Option<&str>,
    state: Option<&str>,
) -> ag_core::Result<Vec<Approval>> {
    let filter = ApprovalFilter::parse(state.unwrap_or_default())?;
    let reach = app.reach(viewer)?;
    let gone = super::doc_requests::gone(&app.home, &app.server)?;
    with_db(app, |db| {
        let found = match project {
            Some(project) => db.approvals(Some(&[project.to_string()]), filter),
            None => db.approvals(None, filter),
        }?;
        Ok(found
            .into_iter()
            .filter(|a| !gone.contains_key(&a.id))
            .filter(|a| reach.reads_queue(&a.project) && may_see(db, viewer.0.as_ref(), a))
            .collect())
    })
}

// A proposed change to a note and a question about a doc in the user scope
// are their person's alone: nobody else sees them, in a list or by number.
pub(in crate::serve) fn may_see(db: &Db, by: Option<&Actor>, approval: &Approval) -> bool {
    match by {
        Some(by) => db.may_see_approval(by, approval),
        None => !matches!(approval.kind, ApprovalKind::Note | ApprovalKind::Doc),
    }
}

// What a question about a doc in the user scope has in place of a project.
// It is its person's alone, which `may_see` checks.
pub(super) const OWN: &str = "";

pub(super) fn of_project(
    db: &Db,
    by: Option<&Actor>,
    project: &str,
    id: i64,
) -> ag_core::Result<Approval> {
    let approval = db.approval(id)?;
    if approval.project != project || !may_see(db, by, &approval) {
        return Err(ag_core::Error::not_found(if project == OWN {
            format!("no approval {id} about a doc of your own: name its project")
        } else {
            format!("no approval {id} in the project {project}")
        }));
    }
    Ok(approval)
}

pub(super) fn act(
    app: &App,
    actor: &Actor,
    project: &str,
    id: i64,
    action: &str,
    note: Option<&str>,
) -> ag_core::Result<Approval> {
    let note = note.filter(|n| !n.trim().is_empty());
    // A proposed tag is decided with the docs that carry it, which need
    // the write turn and the database by turns.
    let question = with_db(app, |db| of_project(db, Some(actor), project, id))?;
    if question.kind == ApprovalKind::Note {
        // A proposed note is written by its proposal, which keeps the text.
        let proposal = with_db(app, |db| db.note_proposal_of(actor, question.id))?;
        match action {
            "approve" => {
                let how = ag_core::remote::NoteAcceptance {
                    note: note.map(str::to_string),
                    ..Default::default()
                };
                super::note_proposals::accept(app, actor, proposal.id, &how)?
            }
            "deny" => super::note_proposals::decline(app, actor, proposal.id, note)?,
            other => {
                return Err(ag_core::Error::invalid(format!(
                    "a proposed note change is accepted or declined, not {other}"
                )));
            }
        };
        return with_db(app, |db| db.approval(id));
    }
    if question.kind == ApprovalKind::Doc {
        let request = with_db(app, |db| db.doc_request(id))?;
        if action != "withdraw" {
            return Err(ag_core::Error::permission(format!(
                "a person approves a doc on its page, where its text shows: {}",
                request.page()
            )));
        }
        super::doc_requests::take_back(app, actor, &request)?;
        return with_db(app, |db| db.approval(id));
    }
    if question.kind == ApprovalKind::Tag {
        let viewer = Viewer(Some(actor.clone()));
        return match action {
            "approve" => super::tags::decide_question(app, &viewer, &question, true, note),
            "deny" => super::tags::decide_question(app, &viewer, &question, false, note),
            other => Err(ag_core::Error::invalid(format!(
                "a proposed tag is approved or denied, not {other}"
            ))),
        };
    }
    with_db(app, |db| {
        of_project(db, Some(actor), project, id)?;
        match action {
            "approve" => db.decide_approval(actor, id, true, note),
            "always" => db.approve_room_always(actor, id, note),
            "deny" => db.decide_approval(actor, id, false, note),
            "use" => db.use_approval(actor, id),
            "withdraw" => Err(ag_core::Error::invalid(
                "only a question about a doc is taken back",
            )),
            other => Err(ag_core::Error::not_found(format!(
                "no approval action {other}: use {}",
                ACTIONS.join(", ")
            ))),
        }
    })
}

// Reads a question, and while it is pending, looks again every half a
// second until `wait` runs out, so the database is free between looks.
pub(super) async fn wait_for(
    app: &Arc<App>,
    by: Option<&Actor>,
    project: &str,
    id: i64,
    wait: Duration,
) -> ag_core::Result<Approval> {
    let until = Instant::now() + wait;
    loop {
        let looked = {
            let (app, project, by) = (app.clone(), project.to_string(), by.cloned());
            tokio::task::spawn_blocking(move || {
                with_db(&app, |db| of_project(db, by.as_ref(), &project, id))
            })
            .await
            .map_err(|e| ag_core::Error::new(e.to_string()))?
        }?;
        if looked.state != ag_core::server::db::ApprovalState::Pending || Instant::now() >= until {
            return Ok(looked);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

// The list as this client can read it.
fn listed(
    app: &App,
    viewer: &Viewer,
    headers: &HeaderMap,
    project: Option<&str>,
    state: Option<&str>,
) -> ag_core::Result<Vec<Approval>> {
    let client = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let mut found = list(app, viewer, project, state)?;
    if !ag_core::remote::reads_doc_approvals(client) {
        found.retain(|a| a.kind != ApprovalKind::Doc);
    }
    Ok(found)
}

async fn list_all(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Query(q): Query<ListQuery>,
) -> Response {
    if let Err(response) = reader(viewer.clone()) {
        return response;
    }
    blocking(
        move || match listed(&app, &viewer, &headers, None, q.state.as_deref()) {
            Ok(found) => Json(found).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn list_project(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(project): Path<String>,
    Query(q): Query<ListQuery>,
) -> Response {
    if let Err(response) = reader(viewer.clone()) {
        return response;
    }
    blocking(
        move || match listed(&app, &viewer, &headers, Some(&project), q.state.as_deref()) {
            Ok(found) => Json(found).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn ask(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(project): Path<String>,
    Json(input): Json<NewApproval>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match with_db(&app, |db| db.ask_approval(&actor, &project, &input)) {
            Ok(approval) => (StatusCode::CREATED, Json(approval)).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

// A question by its number alone, from any project that the caller reads,
// and one about a doc that is gone, which no list has.
async fn show_by_number(State(app): Shared, viewer: Viewer, Path(id): Path<i64>) -> Response {
    let actor = match reader(viewer.clone()) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let found = app.reach(&viewer).and_then(|reach| {
            with_db(&app, |db| {
                let none =
                    || ag_core::Error::not_found(format!("no approval {id} that you can read"));
                let approval = db.approval(id).map_err(|e| match e.kind() {
                    ag_core::ErrorKind::NotFound => none(),
                    _ => e,
                })?;
                if !reach.reads_queue(&approval.project) || !may_see(db, Some(&actor), &approval) {
                    return Err(none());
                }
                Ok(approval)
            })
        });
        match found {
            Ok(approval) => Json(approval).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn show_one(
    State(app): Shared,
    viewer: Viewer,
    Path((project, id)): Path<(String, i64)>,
    Query(q): Query<ShowQuery>,
) -> Response {
    show(app, viewer, &project, id, q).await
}

async fn show_own(
    State(app): Shared,
    viewer: Viewer,
    Path(id): Path<i64>,
    Query(q): Query<ShowQuery>,
) -> Response {
    show(app, viewer, OWN, id, q).await
}

async fn show(app: Arc<App>, viewer: Viewer, project: &str, id: i64, q: ShowQuery) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let wait = Duration::from_secs(q.wait.unwrap_or(0).min(MAX_WAIT));
    match wait_for(&app, Some(&actor), project, id, wait).await {
        Ok(approval) => Json(approval).into_response(),
        Err(e) => failed(&app, &e),
    }
}

// The request on a doc that a question holds, and whether its yes counts
// for the files as they are now.
async fn show_request(
    State(app): Shared,
    viewer: Viewer,
    Path((project, id)): Path<(String, i64)>,
) -> Response {
    request(app, viewer, project, id).await
}

async fn show_own_request(State(app): Shared, viewer: Viewer, Path(id): Path<i64>) -> Response {
    request(app, viewer, OWN.to_string(), id).await
}

async fn request(app: Arc<App>, viewer: Viewer, project: String, id: i64) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let found = with_db(&app, |db| {
            of_project(db, Some(&actor), &project, id)?;
            db.doc_request(id)
        });
        match found.and_then(|request| super::doc_requests::now(&app, request)) {
            Ok(request) => Json(request).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn act_on(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, id, action)): Path<(String, i64, String)>,
    input: Option<Json<Decision>>,
) -> Response {
    act_in(app, viewer, headers, (project, id, action), input).await
}

async fn act_on_own(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((id, action)): Path<(i64, String)>,
    input: Option<Json<Decision>>,
) -> Response {
    act_in(app, viewer, headers, (OWN.to_string(), id, action), input).await
}

async fn act_in(
    app: Arc<App>,
    viewer: Viewer,
    headers: HeaderMap,
    (project, id, action): (String, i64, String),
    input: Option<Json<Decision>>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let input = input.map(|Json(input)| input).unwrap_or_default();
    blocking(
        move || match act(&app, &actor, &project, id, &action, input.note.as_deref()) {
            Ok(approval) => Json(approval).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

// A project's approval rules: what makes its agents wait for a yes. Anyone
// who reads the project reads them, so an agent's guard knows what to ask.
async fn show_rules(State(app): Shared, viewer: Viewer, Path(project): Path<String>) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match with_db(&app, |db| db.approval_rules(&actor, &project)) {
            Ok(rules) => Json(rules).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

// Sets them, all at once: only a person's token does, never an agent's.
async fn set_rules(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(project): Path<String>,
    Json(input): Json<Rules>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match with_db(&app, |db| db.set_approval_rules(&actor, &project, &input)) {
            Ok(rules) => Json(rules).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}
