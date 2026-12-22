// The rules and skills that agents read, over the API, so a machine with no
// store links them from the server. `u` holds the global rules and the hub
// skills; a project holds its own AGENTS.md and skills.

use super::hub::{Outcome, gate, waiting_response};
use super::{WRITE_TURN, base_of, blocking, failed, reader, scope_of, writer};
use crate::serve::{App, Shared, Viewer};
use ag_core::docs::Scope;
use ag_core::kit;
use ag_core::server::Actor;
use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(super) fn mount(router: Router<Arc<App>>, at: &dyn Fn(&str) -> String) -> Router<Arc<App>> {
    router
        .route(&at("/p/{project}/rules"), get(read_rules).put(write_rules))
        .route(&at("/u/rules"), get(read_rules).put(write_rules))
        .route(&at("/p/{project}/skills"), get(read_skills))
        .route(&at("/u/skills"), get(read_skills))
}

type Parts = Option<Path<BTreeMap<String, String>>>;

fn project_of(parts: Parts) -> Option<String> {
    parts.and_then(|Path(p)| p.get("project").cloned())
}

// A project route names a project the server has.
fn known(app: &App, scope: Scope) -> ag_core::Result<()> {
    match scope {
        Scope::Project(p) => {
            ag_core::docs::check_part(p)?;
            if app.home.project(p).is_dir() {
                Ok(())
            } else {
                Err(ag_core::Error::not_found(format!("no project named {p}")))
            }
        }
        Scope::User => Ok(()),
    }
}

async fn read_rules(State(app): Shared, viewer: Viewer, parts: Parts) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    let project = project_of(parts);
    blocking(move || match rules_of(&app, project.as_deref()) {
        Ok(rules) => Json(rules).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

#[derive(Deserialize)]
struct RulesWrite {
    text: String,
    #[serde(default)]
    base: Option<String>,
}

#[derive(Serialize)]
pub(in crate::serve) struct RulesWritten {
    pub revision: String,
    pub created: bool,
    pub changed: bool,
}

// A scope's rules, for a reader the caller let through.
pub(in crate::serve) fn rules_of(app: &App, project: Option<&str>) -> ag_core::Result<kit::Rules> {
    let scope = scope_of(project);
    known(app, scope)?;
    kit::read_rules(&app.home, scope)
}

// Writes a scope's rules whole, for a writer the caller let through. The
// global rules reach every agent: an agent's change to them waits for its
// person's yes, and nothing is written until then.
pub(in crate::serve) fn put_rules(
    app: &App,
    actor: &Actor,
    project: Option<&str>,
    text: &str,
    base: Option<&str>,
) -> ag_core::Result<Outcome<RulesWritten>> {
    let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let scope = scope_of(project);
    known(app, scope)?;
    if matches!(scope, Scope::User) && actor.agent.is_some() {
        let before = kit::read_rules(&app.home, scope)?;
        // Check the base first, so no one is asked to approve a change
        // that cannot be written.
        stale(&before, base)?;
        if before.text.as_deref() != Some(text) {
            let revision = ag_core::docs::revision(text);
            let subject = format!("change the global rules, to version {}", &revision[..12]);
            let details =
                ag_core::hub::text_diff("AGENTS.md", before.text.as_deref(), Some(text), 3_800);
            if let Some(waiting) = gate(app, actor, subject, details)? {
                return Ok(Outcome::Waiting(Box::new(waiting)));
            }
        }
    }
    let written = kit::write_rules(&app.home, scope, text, base_of(base))?;
    if written.changed {
        app.wrote(&Viewer(Some(actor.clone())), "rules.write", &written.file);
    }
    Ok(Outcome::Done(RulesWritten {
        revision: written.revision,
        created: written.created,
        changed: written.changed,
    }))
}

// The refusal a write against `base` gets, before anyone is asked.
fn stale(now: &kit::Rules, base: Option<&str>) -> ag_core::Result<()> {
    let refused = match (base, now.revision.as_deref()) {
        (None, _) => false,
        (Some("new"), now) => now.is_some(),
        (Some(_), None) => true,
        (Some(want), Some(now)) => want != now,
    };
    if refused {
        // kit::write_rules words each refusal.
        return Err(ag_core::Error::conflict(
            "the rules changed since you read them: read them again",
        ));
    }
    Ok(())
}

async fn write_rules(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    parts: Parts,
    Json(input): Json<RulesWrite>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let project = project_of(parts);
    blocking(move || {
        match put_rules(
            &app,
            &actor,
            project.as_deref(),
            &input.text,
            input.base.as_deref(),
        ) {
            Ok(Outcome::Done(written)) => {
                let status = if written.created {
                    StatusCode::CREATED
                } else {
                    StatusCode::OK
                };
                (status, Json(written)).into_response()
            }
            Ok(Outcome::Waiting(approval)) => waiting_response(*approval),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

#[derive(Deserialize, Default)]
struct SkillsQuery {
    // Only each skill's name and revision, and the hub's lists, so a
    // machine fetches just the skills that changed.
    #[serde(default)]
    index: bool,
}

async fn read_skills(
    State(app): Shared,
    viewer: Viewer,
    parts: Parts,
    Query(q): Query<SkillsQuery>,
) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    let project = project_of(parts);
    blocking(move || {
        // A write moves a skill's folder aside before the next one is in its
        // place, and a list read between the two would miss the skill.
        let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let scope = scope_of(project.as_deref());
        if q.index {
            return match known(&app, scope)
                .and_then(|()| ag_core::hub::read_index(&app.home, scope))
            {
                Ok(index) => Json(index).into_response(),
                Err(e) => failed(&app, &e),
            };
        }
        match known(&app, scope).and_then(|()| kit::read_skills(&app.home, scope)) {
            Ok(found) => Json(found).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}
