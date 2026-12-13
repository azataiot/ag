// The approvals page: the questions agents ask people, with a yes and a no
// for each one the viewer may decide, then the ones answered lately. A
// decision is a form post from this page, checked as one of this site's own
// pages, and it is the signed-in person's, never an agent's.

use super::{App, Shared, Viewer, blocking, home_crumb, render, same_origin};
use crate::view::{self, Ago, Badge, Crumb, Layout};
use ag_core::ErrorKind;
use ag_core::server::db::{Approval, ApprovalFilter, ApprovalState, Db, Level};
use askama::Template;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

const ANSWERED_SHOWN: usize = 20;

pub(super) struct ApprovalRow {
    pub(super) id: i64,
    pub(super) what: String,
    // The rest of a subject that runs over more than one line.
    pub(super) more: Option<String>,
    pub(super) details: String,
    pub(super) project: String,
    pub(super) kind: &'static str,
    pub(super) badge: Badge,
    pub(super) asked_by: String,
    pub(super) when: Ago,
    // Who decided it, and their note.
    pub(super) answer: Option<String>,
    pub(super) may_decide: bool,
    // Who decides it, for a viewer who may not.
    pub(super) decider: String,
}

#[derive(Template)]
#[template(path = "approvals.html")]
struct ApprovalsPage {
    layout: Layout,
    open: Vec<ApprovalRow>,
    answered: Vec<ApprovalRow>,
    // A message after a decision that the server refused.
    error: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct DecideForm {
    #[serde(default)]
    note: String,
}

fn badge(state: ApprovalState) -> Badge {
    let class = match state {
        ApprovalState::Pending => "attn",
        ApprovalState::Approved => "draft",
        ApprovalState::Used => "ok",
        ApprovalState::Denied | ApprovalState::Expired => "no",
    };
    Badge {
        label: state.as_str().to_string(),
        class,
    }
}

pub(super) fn row(db: &Db, viewer: &Viewer, now: i64, a: &Approval) -> ApprovalRow {
    let mut lines = a.subject.lines();
    lines.next();
    let more = lines.collect::<Vec<_>>().join("\n");
    let answer = a.decided_by.as_ref().map(|who| match &a.note {
        Some(note) => format!("{who}: {note}"),
        None => who.clone(),
    });
    ApprovalRow {
        id: a.id,
        what: a.what(),
        more: (!more.trim().is_empty()).then_some(more),
        details: a.details.clone(),
        project: a.project.clone(),
        kind: a.kind.as_str(),
        badge: badge(a.state),
        asked_by: a.asked_by.clone(),
        when: view::ago(now, a.decided_at.unwrap_or(a.created_at)),
        answer,
        may_decide: viewer
            .0
            .as_ref()
            .is_some_and(|by| db.may_decide_approval(by, a)),
        decider: match a.kind {
            ag_core::server::db::ApprovalKind::Secret
            | ag_core::server::db::ApprovalKind::Skill => a.person.clone(),
            _ => format!("anyone who writes in {}", a.project),
        },
    }
}

// The open questions the viewer reads, newest first, and the ones answered
// lately.
pub(super) fn rows(
    app: &App,
    viewer: &Viewer,
    project: Option<&str>,
) -> ag_core::Result<(Vec<ApprovalRow>, Vec<ApprovalRow>)> {
    let Some(mode) = &app.server else {
        return Ok((Vec::new(), Vec::new()));
    };
    let reach = app.reach(viewer)?;
    let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
    let found = db.approvals(None, ApprovalFilter::All)?;
    let now = view::now();
    let (open, answered): (Vec<&Approval>, Vec<&Approval>) = found
        .iter()
        .filter(|a| reach.can(&a.project, Level::Read))
        .filter(|a| project.is_none_or(|p| p == a.project))
        .partition(|a| !a.state.is_final());
    Ok((
        open.into_iter().map(|a| row(&db, viewer, now, a)).collect(),
        answered
            .into_iter()
            .take(ANSWERED_SHOWN)
            .map(|a| row(&db, viewer, now, a))
            .collect(),
    ))
}

pub(super) async fn page(State(app): Shared, viewer: Viewer) -> Response {
    blocking(move || render_page(&app, &viewer, None)).await
}

fn render_page(app: &App, viewer: &Viewer, error: Option<String>) -> Response {
    if app.server.is_none() {
        return app.fail(
            StatusCode::NOT_FOUND,
            "approvals live on an ag server, and this is a store's web view",
        );
    }
    let (open, answered) = match rows(app, viewer, None) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let waiting = open.iter().filter(|r| r.may_decide).count();
    let layout = Layout::new("Approvals", vec![home_crumb(), Crumb::here("Approvals")])
        .with_badge(waiting)
        .with_section("approvals");
    let mut response = render(ApprovalsPage {
        layout,
        open,
        answered,
        error: error.clone(),
    });
    if error.is_some() {
        *response.status_mut() = StatusCode::CONFLICT;
    }
    response
}

pub(super) async fn decide(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((id, action)): Path<(i64, String)>,
    Form(input): Form<DecideForm>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return (
            StatusCode::FORBIDDEN,
            "Approvals are decided only from this site's own pages.",
        )
            .into_response();
    }
    let yes = match action.as_str() {
        "approve" => true,
        "deny" => false,
        _ => return app.fail(StatusCode::NOT_FOUND, "no such answer: approve or deny"),
    };
    blocking(move || {
        let Some(mode) = &app.server else {
            return app.fail(
                StatusCode::NOT_FOUND,
                "approvals live on an ag server, and this is a store's web view",
            );
        };
        let Some(actor) = viewer.0.clone() else {
            return app.fail(StatusCode::UNAUTHORIZED, "sign in to answer");
        };
        let note = input.note.trim();
        let decided = {
            let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
            db.decide_approval(&actor, id, yes, (!note.is_empty()).then_some(note))
        };
        match decided {
            Ok(_) => Redirect::to(&format!("/approvals#a{id}")).into_response(),
            // A question that was answered or lapsed meanwhile shows the
            // page again with why; anything else is an error page.
            Err(e) if matches!(e.kind(), ErrorKind::Conflict | ErrorKind::Invalid) => {
                render_page(&app, &viewer, Some(super::shown(&app.home, &e.to_string())))
            }
            Err(e) if e.kind() == ErrorKind::Permission => {
                app.fail(StatusCode::FORBIDDEN, &e.to_string())
            }
            Err(e) => app.fail_error(&e),
        }
    })
    .await
}
