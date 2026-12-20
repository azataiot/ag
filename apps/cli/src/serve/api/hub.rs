// The skills hub over the API: one skill at a time, its history, which hub
// skills are global or installed in a project, and which versions each
// machine runs. The web editor, `ag skills` and the MCP tools all write
// through here, so the server stays the one place a skill is written.
//
// An agent may change its project's skills. A change to a hub skill, the
// hub's global list or the global rules reaches every agent of every
// project, so an agent's change waits for a yes from the person whose agent
// it is, through the approvals of the session's project.

use super::approvals::with_db;
use super::{WRITE_TURN, base_of, blocking, failed, problem, reader, scope_of, writer};
use crate::serve::{App, Shared, Viewer};
use ag_core::docs::Scope;
use ag_core::hub;
use ag_core::kit::{self, SkillFile};
use ag_core::server::Actor;
use ag_core::server::db::{Approval, ApprovalKind, ApprovalState, NewApproval};
use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

const MAX_DETAILS: usize = 3_800;
const HISTORY_LIMIT: usize = 100;

// The most a skill's write takes in one request body: the largest skill
// that `hub::check_files` lets through, with every byte of it written the
// longest way JSON may write one (`\u001f`, six bytes), and room for the
// paths and the fields around them. So any skill the hub would keep fits
// in one push, and a skill too large is refused by the hub's own words.
pub(super) const SKILL_BODY_LIMIT: usize = 6 * hub::MAX_SKILL as usize + 1024 * 1024;

pub(super) fn mount(router: Router<Arc<App>>, at: &dyn Fn(&str) -> String) -> Router<Arc<App>> {
    router
        .route(
            &at("/u/skills/{name}"),
            get(read_skill).put(write_skill).delete(delete_skill),
        )
        .route(
            &at("/p/{project}/skills/{name}"),
            get(read_skill).put(write_skill).delete(delete_skill),
        )
        .route(&at("/u/skills/{name}/history"), get(history))
        .route(&at("/p/{project}/skills/{name}/history"), get(history))
        .route(&at("/u/skills/{name}/at/{commit}"), get(skill_at))
        .route(&at("/p/{project}/skills/{name}/at/{commit}"), get(skill_at))
        .route(&at("/u/installs/{name}"), put(install).delete(uninstall))
        .route(
            &at("/p/{project}/installs/{name}"),
            put(install).delete(uninstall),
        )
        .route(&at("/skills/synced"), post(synced).get(syncs))
}

type Parts = Path<BTreeMap<String, String>>;

fn part(parts: &Parts, key: &str) -> Option<String> {
    parts.0.get(key).cloned()
}

pub(in crate::serve) fn known(app: &App, scope: Scope) -> ag_core::Result<()> {
    if let Scope::Project(p) = scope {
        ag_core::docs::check_part(p)?;
        if !app.home.project(p).is_dir() {
            return Err(ag_core::Error::not_found(format!("no project named {p}")));
        }
    }
    Ok(())
}

// What a write came to: done, or waiting for a person's yes.
pub(in crate::serve) enum Outcome<T> {
    Done(T),
    Waiting(Box<Approval>),
}

#[derive(Serialize)]
struct WaitingBody {
    error: String,
    approval: Approval,
}

pub(in crate::serve) fn waiting_response(approval: Approval) -> Response {
    let error = waiting_message(&approval);
    (StatusCode::ACCEPTED, Json(WaitingBody { error, approval })).into_response()
}

pub(in crate::serve) fn waiting_message(approval: &Approval) -> String {
    match approval.state {
        ApprovalState::Denied => format!(
            "{} said no to this change (approval {}): leave it, or ask them about it",
            approval.decided_by.as_deref().unwrap_or("a person"),
            approval.id
        ),
        _ => format!(
            "this changes what every agent reads, so it waits for {}'s yes: approval {} in {}. Send the same change again once they approve it",
            approval.person, approval.id, approval.project
        ),
    }
}

// Lets a person through. An agent's global change goes through once its
// person has said yes to this exact change, and asks them otherwise.
pub(super) fn gate(
    app: &App,
    actor: &Actor,
    subject: String,
    details: String,
) -> ag_core::Result<Option<Approval>> {
    let Some(session) = actor.session_id() else {
        return Ok(None);
    };
    with_db(app, |db| {
        let Some(project) = db.session(session)?.project else {
            return Err(ag_core::Error::permission(
                "a change to what every agent reads needs a person's yes, and this session names no project to ask in: ask a person to make it",
            ));
        };
        let asked = db.ask_approval(
            actor,
            &project,
            &NewApproval {
                kind: Some(ApprovalKind::Skill),
                subject,
                details,
                consume: true,
                ..Default::default()
            },
        )?;
        if asked.state == ApprovalState::Used {
            Ok(None)
        } else {
            Ok(Some(asked))
        }
    })
}

fn short(revision: &str) -> &str {
    &revision[..revision.len().min(12)]
}

#[derive(Serialize)]
pub(in crate::serve) struct SkillWritten {
    pub(in crate::serve) name: String,
    pub(in crate::serve) revision: String,
    pub(in crate::serve) created: bool,
    pub(in crate::serve) changed: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(in crate::serve) warnings: Vec<String>,
}

// Writes one whole skill, for the API and the MCP tools alike.
pub(in crate::serve) fn put_skill(
    app: &App,
    actor: &Actor,
    project: Option<&str>,
    name: &str,
    files: &[SkillFile],
    base: Option<&str>,
) -> ag_core::Result<Outcome<SkillWritten>> {
    let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let scope = scope_of(project);
    known(app, scope)?;
    // Check first, so no one is asked to approve a skill that cannot be.
    hub::check_files(name, files)?;
    hub::check_base_now(&app.home, scope, name, base_of(base))?;
    if matches!(scope, Scope::User) && actor.agent.is_some() {
        let before = hub::read_skill(&app.home, scope, name).ok();
        let after = kit::Skill {
            name: name.to_string(),
            files: files.to_vec(),
            revision: None,
        };
        if before.as_ref().map(|s| hub::skill_revision(&s.files))
            != Some(hub::skill_revision(files))
        {
            let revision = hub::skill_revision(files);
            let verb = if before.is_some() { "change" } else { "add" };
            let subject = format!(
                "{verb} the global skill {name}, to version {}",
                short(&revision)
            );
            let details = hub::diff(before.as_ref(), Some(&after), MAX_DETAILS);
            if let Some(waiting) = gate(app, actor, subject, details)? {
                return Ok(Outcome::Waiting(Box::new(waiting)));
            }
        }
    }
    let written = hub::write_skill(&app.home, scope, name, files, base_of(base))?;
    if written.changed {
        app.wrote(&Viewer(Some(actor.clone())), "skill.write", &written.dir);
    }
    Ok(Outcome::Done(SkillWritten {
        name: name.to_string(),
        revision: written.revision,
        created: written.created,
        changed: written.changed,
        warnings: written.warnings,
    }))
}

pub(in crate::serve) fn remove_skill(
    app: &App,
    actor: &Actor,
    project: Option<&str>,
    name: &str,
    base: Option<&str>,
) -> ag_core::Result<Outcome<()>> {
    let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let scope = scope_of(project);
    known(app, scope)?;
    let before = hub::read_skill(&app.home, scope, name)?;
    if base_of(base) == ag_core::docs::Base::New {
        return Err(ag_core::Error::conflict(format!(
            "the skill {name} is there: read it before you delete it"
        )));
    }
    hub::check_base_now(&app.home, scope, name, base_of(base))?;
    if matches!(scope, Scope::User) && actor.agent.is_some() {
        let revision = before.revision.clone().unwrap_or_default();
        let subject = format!(
            "delete the global skill {name}, at version {}",
            short(&revision)
        );
        let details = hub::diff(Some(&before), None, MAX_DETAILS);
        if let Some(waiting) = gate(app, actor, subject, details)? {
            return Ok(Outcome::Waiting(Box::new(waiting)));
        }
    }
    let at = hub::delete_skill(&app.home, scope, name, base_of(base))?;
    app.wrote(&Viewer(Some(actor.clone())), "skill.delete", &at);
    Ok(Outcome::Done(()))
}

#[derive(Serialize)]
pub(in crate::serve) struct InstallDone {
    pub(in crate::serve) changed: bool,
}

pub(in crate::serve) fn set_install(
    app: &App,
    actor: &Actor,
    project: Option<&str>,
    name: &str,
    yes: bool,
) -> ag_core::Result<Outcome<InstallDone>> {
    let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let scope = scope_of(project);
    known(app, scope)?;
    if matches!(scope, Scope::User) && actor.agent.is_some() {
        let now = hub::global_names(&app.home)?.iter().any(|n| n == name);
        if now != yes {
            let subject = if yes {
                format!("give every agent the hub skill {name}")
            } else {
                format!("take the hub skill {name} from every agent")
            };
            if let Some(waiting) = gate(app, actor, subject, String::new())? {
                return Ok(Outcome::Waiting(Box::new(waiting)));
            }
        }
    }
    let done = hub::install(&app.home, scope, name, yes)?;
    if done.changed {
        let action = if yes {
            "skill.install"
        } else {
            "skill.uninstall"
        };
        app.wrote(&Viewer(Some(actor.clone())), action, &done.file);
    }
    Ok(Outcome::Done(InstallDone {
        changed: done.changed,
    }))
}

fn answer<T: Serialize>(app: &App, done: ag_core::Result<Outcome<T>>, created: bool) -> Response {
    match done {
        Ok(Outcome::Done(body)) => {
            let status = if created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            (status, Json(body)).into_response()
        }
        Ok(Outcome::Waiting(approval)) => waiting_response(*approval),
        Err(e) => failed(app, &e),
    }
}

async fn read_skill(State(app): Shared, viewer: Viewer, parts: Parts) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    let project = part(&parts, "project");
    let name = part(&parts, "name").unwrap_or_default();
    blocking(move || {
        let scope = scope_of(project.as_deref());
        match known(&app, scope).and_then(|()| hub::read_skill(&app.home, scope, &name)) {
            Ok(skill) => Json(skill).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

#[derive(Deserialize)]
struct SkillWrite {
    files: Vec<SkillFile>,
    #[serde(default)]
    base: Option<String>,
}

async fn write_skill(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    parts: Parts,
    Json(input): Json<SkillWrite>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let project = part(&parts, "project");
    let name = part(&parts, "name").unwrap_or_default();
    blocking(move || {
        let done = put_skill(
            &app,
            &actor,
            project.as_deref(),
            &name,
            &input.files,
            input.base.as_deref(),
        );
        let created = matches!(&done, Ok(Outcome::Done(w)) if w.created);
        answer(&app, done, created)
    })
    .await
}

#[derive(Deserialize, Default)]
struct BaseQuery {
    #[serde(default)]
    base: Option<String>,
}

async fn delete_skill(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    parts: Parts,
    Query(q): Query<BaseQuery>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let project = part(&parts, "project");
    let name = part(&parts, "name").unwrap_or_default();
    blocking(move || {
        let done = remove_skill(&app, &actor, project.as_deref(), &name, q.base.as_deref());
        match done {
            Ok(Outcome::Done(())) => StatusCode::NO_CONTENT.into_response(),
            other => answer(&app, other, false),
        }
    })
    .await
}

#[derive(Deserialize, Default)]
struct HistoryQuery {
    #[serde(default)]
    limit: Option<usize>,
}

async fn history(
    State(app): Shared,
    viewer: Viewer,
    parts: Parts,
    Query(q): Query<HistoryQuery>,
) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    let project = part(&parts, "project");
    let name = part(&parts, "name").unwrap_or_default();
    blocking(move || {
        let scope = scope_of(project.as_deref());
        let limit = q.limit.unwrap_or(HISTORY_LIMIT);
        match known(&app, scope).and_then(|()| hub::history(&app.home, scope, &name, limit)) {
            Ok(changes) => Json(changes).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn skill_at(State(app): Shared, viewer: Viewer, parts: Parts) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    let project = part(&parts, "project");
    let name = part(&parts, "name").unwrap_or_default();
    let commit = part(&parts, "commit").unwrap_or_default();
    blocking(move || {
        let scope = scope_of(project.as_deref());
        match known(&app, scope).and_then(|()| hub::skill_at(&app.home, scope, &name, &commit)) {
            Ok(skill) => Json(skill).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn install(State(app): Shared, viewer: Viewer, headers: HeaderMap, parts: Parts) -> Response {
    installs(app, viewer, headers, parts, true).await
}

async fn uninstall(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    parts: Parts,
) -> Response {
    installs(app, viewer, headers, parts, false).await
}

async fn installs(
    app: Arc<App>,
    viewer: Viewer,
    headers: HeaderMap,
    parts: Parts,
    yes: bool,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let project = part(&parts, "project");
    let name = part(&parts, "name").unwrap_or_default();
    blocking(move || {
        let done = set_install(&app, &actor, project.as_deref(), &name, yes);
        answer(&app, done, false)
    })
    .await
}

#[derive(Deserialize)]
struct SyncedSkill {
    name: String,
    revision: String,
}

#[derive(Deserialize)]
struct Synced {
    // The machine's name. An agent's session names its own.
    #[serde(default)]
    machine: Option<String>,
    // A project, or none for the hub.
    #[serde(default)]
    project: Option<String>,
    skills: Vec<SyncedSkill>,
}

// A machine says which skills it holds now, after it fetched them.
async fn synced(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Json(input): Json<Synced>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let machine = actor
        .agent
        .as_ref()
        .map(|seat| seat.machine.clone())
        .or(input.machine);
    let Some(machine) = machine else {
        return problem(
            StatusCode::BAD_REQUEST,
            "say which machine holds these skills",
        );
    };
    if let Some(project) = &input.project {
        let can = app
            .reach(&Viewer(Some(actor.clone())))
            .is_ok_and(|reach| reach.reads(project));
        if !can {
            return problem(
                StatusCode::FORBIDDEN,
                format!("{} may not read {project}", actor.person),
            );
        }
    }
    blocking(move || {
        let skills: Vec<(String, String)> = input
            .skills
            .into_iter()
            .map(|s| (s.name, s.revision))
            .collect();
        let scope = input.project.unwrap_or_default();
        match with_db(&app, |db| {
            db.record_skill_syncs(&actor, &machine, &scope, &skills)
        }) {
            Ok(()) => StatusCode::NO_CONTENT.into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

// Which versions each machine runs, for the projects the viewer reads.
async fn syncs(State(app): Shared, viewer: Viewer) -> Response {
    if let Err(response) = reader(viewer.clone()) {
        return response;
    }
    blocking(move || {
        let found = app.reach(&viewer).and_then(|reach| {
            with_db(&app, |db| db.skill_syncs()).map(|all| {
                all.into_iter()
                    .filter(|s| s.scope.is_empty() || reach.reads(&s.scope))
                    .collect::<Vec<_>>()
            })
        });
        match found {
            Ok(all) => Json(all).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}
