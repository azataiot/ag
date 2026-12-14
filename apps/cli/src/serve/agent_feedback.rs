// The feedback page: what agents (and people) report about ag itself, a
// bug, a missing command or wrong docs, newest first, with chips to narrow
// it by state, kind and project. A person marks an item handled or
// dismissed with an optional note, or opens it again. Each change is a form
// post from this page, checked as one of this site's own pages, and it is
// the signed-in person's, never an agent's.
//
// This is not the "UI feedback" view (`/ui-feedback`), where people comment
// on the web view's own screens.

use super::api::feedback::{self as api, ListQuery, StateChange};
use super::{App, Shared, Viewer, blocking, home_crumb, render, same_origin};
use crate::view::{self, Ago, Badge, Crumb, Layout};
use ag_core::ErrorKind;
use ag_core::server::db::{Feedback, FeedbackKind, FeedbackState};
use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

// Closed items pile up; the page shows this many of them at most.
const CLOSED_SHOWN: usize = 100;

pub(super) struct FeedbackRow {
    pub(super) id: i64,
    pub(super) title: String,
    pub(super) kind: &'static str,
    pub(super) about: String,
    pub(super) project: Option<String>,
    pub(super) sent_by: String,
    pub(super) badge: Badge,
    pub(super) open: bool,
    pub(super) count: i64,
    pub(super) when: Ago,
    // "ag 0.17.1 over MCP": what sent it.
    pub(super) through: String,
    pub(super) body: String,
    // Who handled or dismissed it, and their note.
    pub(super) answer: Option<String>,
}

pub(super) struct Chip {
    pub(super) label: String,
    pub(super) href: String,
    pub(super) on: bool,
}

#[derive(Template)]
#[template(path = "agent-feedback.html")]
struct FeedbackPage {
    layout: Layout,
    items: Vec<FeedbackRow>,
    // How many more closed items there are than the page shows.
    hidden: usize,
    // Open items in all, whatever the chips pick.
    open_total: usize,
    states: Vec<Chip>,
    kinds: Vec<Chip>,
    projects: Vec<Chip>,
    // "open", "handled", "dismissed" or "all".
    state: String,
    // Only a person changes an item's state.
    may_change: bool,
    error: Option<String>,
}

#[derive(Deserialize, Default)]
pub(super) struct ChangeForm {
    #[serde(default)]
    note: String,
}

fn badge(state: FeedbackState) -> Badge {
    let class = match state {
        FeedbackState::Open => "attn",
        FeedbackState::Handled => "ok",
        FeedbackState::Dismissed => "no",
    };
    Badge {
        label: state.as_str().to_string(),
        class,
    }
}

fn row(now: i64, f: &Feedback) -> FeedbackRow {
    let via = match f.via {
        ag_core::server::db::FeedbackVia::Cli => "the CLI",
        ag_core::server::db::FeedbackVia::Mcp => "MCP",
        ag_core::server::db::FeedbackVia::Api => "the API",
    };
    let through = if f.version.is_empty() {
        format!("over {via}")
    } else {
        format!("ag {} over {via}", f.version)
    };
    let answer = f.handled_by.as_ref().map(|who| match &f.note {
        Some(note) => format!("{who}: {note}"),
        None => who.clone(),
    });
    FeedbackRow {
        id: f.id,
        title: f.title.clone(),
        kind: f.kind.label(),
        about: f.about.clone(),
        project: f.project.clone(),
        sent_by: f.sent_by.clone(),
        badge: badge(f.state),
        open: f.state == FeedbackState::Open,
        count: f.count,
        when: view::ago(now, f.last_at),
        through,
        body: f.body.clone(),
        answer,
    }
}

// The page's own address for a pick of chips; an empty part is left out.
fn href(state: &str, kind: &str, project: &str) -> String {
    let mut parts = Vec::new();
    if state != "open" {
        parts.push(format!("state={state}"));
    }
    if !kind.is_empty() {
        parts.push(format!("kind={kind}"));
    }
    if !project.is_empty() {
        // Project names are plain words, as in the tasks page's chips.
        parts.push(format!("project={project}"));
    }
    if parts.is_empty() {
        "/feedback".to_string()
    } else {
        format!("/feedback?{}", parts.join("&"))
    }
}

// Open items the viewer may read: the sidebar's count.
pub(super) fn open_count(app: &App, viewer: &Viewer) -> ag_core::Result<usize> {
    Ok(api::list(app, viewer, &ListQuery::default())?.len())
}

pub(super) async fn page(
    State(app): Shared,
    viewer: Viewer,
    Query(query): Query<ListQuery>,
) -> Response {
    blocking(move || render_page(&app, &viewer, &query, None)).await
}

fn render_page(app: &App, viewer: &Viewer, query: &ListQuery, error: Option<String>) -> Response {
    if app.server.is_none() {
        return app.fail(
            StatusCode::NOT_FOUND,
            "feedback lives on an ag server, and this is a store's web view",
        );
    }
    let state = query
        .state
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("open")
        .to_string();
    let kind = query.kind.clone().unwrap_or_default();
    let project = query.project.clone().unwrap_or_default();
    let found = match api::list(app, viewer, query) {
        Ok(found) => found,
        Err(e) if e.kind() == ErrorKind::Invalid => {
            return app.fail(StatusCode::BAD_REQUEST, &e.to_string());
        }
        Err(e) => return app.fail_error(&e),
    };
    // Every item the viewer reads, for the counts and the project chips.
    let all = match api::list(
        app,
        viewer,
        &ListQuery {
            state: Some("all".to_string()),
            ..ListQuery::default()
        },
    ) {
        Ok(all) => all,
        Err(e) => return app.fail_error(&e),
    };
    let open_total = all
        .iter()
        .filter(|f| f.state == FeedbackState::Open)
        .count();
    let now = view::now();
    let (open, closed): (Vec<&Feedback>, Vec<&Feedback>) =
        found.iter().partition(|f| f.state == FeedbackState::Open);
    let hidden = closed.len().saturating_sub(CLOSED_SHOWN);
    let items = open
        .into_iter()
        .chain(closed.into_iter().take(CLOSED_SHOWN))
        .map(|f| row(now, f))
        .collect();

    let states = [
        ("open", "Open"),
        ("handled", "Handled"),
        ("dismissed", "Dismissed"),
        ("all", "All"),
    ]
    .into_iter()
    .map(|(s, label)| Chip {
        label: label.to_string(),
        href: href(s, &kind, &project),
        on: state == s,
    })
    .collect();
    let kinds = std::iter::once(Chip {
        label: "All kinds".to_string(),
        href: href(&state, "", &project),
        on: kind.is_empty(),
    })
    .chain(FeedbackKind::ALL.into_iter().map(|k| Chip {
        label: k.label().to_string(),
        href: href(&state, k.as_str(), &project),
        on: kind == k.as_str(),
    }))
    .collect();
    let mut named: Vec<String> = all.iter().filter_map(|f| f.project.clone()).collect();
    named.sort();
    named.dedup();
    let projects = if named.is_empty() && project.is_empty() {
        Vec::new()
    } else {
        std::iter::once(Chip {
            label: "All projects".to_string(),
            href: href(&state, &kind, ""),
            on: project.is_empty(),
        })
        .chain(named.into_iter().map(|p| Chip {
            href: href(&state, &kind, &p),
            on: project == p,
            label: p,
        }))
        .collect()
    };

    let may_change = viewer.0.as_ref().is_some_and(|by| by.agent.is_none());
    let layout = Layout::new("Feedback", vec![home_crumb(), Crumb::here("Feedback")])
        .with_badge(open_total)
        .with_section("feedback");
    let mut response = render(FeedbackPage {
        layout,
        items,
        hidden,
        open_total,
        states,
        kinds,
        projects,
        state,
        may_change,
        error: error.clone(),
    });
    if error.is_some() {
        *response.status_mut() = StatusCode::CONFLICT;
    }
    response
}

// A person marks an item handled or dismissed, or opens it again, from the
// page's form. The store refuses an agent's session.
pub(super) async fn change(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((id, action)): Path<(i64, String)>,
    Form(input): Form<ChangeForm>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return (
            StatusCode::FORBIDDEN,
            "Feedback is marked only from this site's own pages.",
        )
            .into_response();
    }
    if !api::ACTIONS.contains(&action.as_str()) {
        return app.fail(
            StatusCode::NOT_FOUND,
            "no such change: handle, dismiss or reopen",
        );
    }
    blocking(move || {
        let Some(actor) = viewer.0.clone() else {
            return app.fail(StatusCode::UNAUTHORIZED, "sign in to mark feedback");
        };
        let note = input.note.trim();
        let changed = api::act(
            &app,
            &actor,
            id,
            &action,
            &StateChange {
                note: (!note.is_empty()).then(|| note.to_string()),
            },
        );
        match changed {
            Ok(_) => Redirect::to(&format!("/feedback#f{id}")).into_response(),
            // An item someone else marked meanwhile shows the page again
            // with why; anything else is an error page.
            Err(e) if matches!(e.kind(), ErrorKind::Conflict | ErrorKind::Invalid) => render_page(
                &app,
                &viewer,
                &ListQuery::default(),
                Some(super::shown(&app.home, &e.to_string())),
            ),
            Err(e) if e.kind() == ErrorKind::Permission => {
                app.fail(StatusCode::FORBIDDEN, &e.to_string())
            }
            Err(e) => app.fail_error(&e),
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::href;

    #[test]
    fn the_address_keeps_only_what_was_picked() {
        assert_eq!(href("open", "", ""), "/feedback");
        assert_eq!(href("all", "bug", ""), "/feedback?state=all&kind=bug");
        assert_eq!(href("open", "", "demo"), "/feedback?project=demo");
    }
}
