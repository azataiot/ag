// The agents' memory in the browser. The Memory page lists the notes of the
// user scope and of each project the viewer reads; a note opens with its
// text, its history and a form that edits it. A past version opens from the
// history, and can be saved again as the current one.
//
// Every write goes through the same function as the API and MCP, names the
// revision it was based on so a newer version is never overwritten, and is
// recorded in the server's history as the signed-in person's. A write is a
// post from this site's own pages, and a project's paths let the server
// check that the person may write in it. The user scope is the server's
// own `memory/` folder: the API reads and writes it for anyone who signs
// in, and so does this page.

use super::api::memory::{self as memory_api, NoteWrite};
use super::{App, Shared, Viewer, blocking, home_crumb, render, same_origin};
use crate::view::{self, Ago, Crumb, Layout};
use ag_core::docs::Scope;
use ag_core::notes;
use ag_core::server::db::Level;
use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use std::collections::BTreeMap;

const NOT_HERE: &str = "memory notes live on an ag server, and this is a store's web view";
const HISTORY_SHOWN: usize = 50;
const SNIPPET: usize = 140;

type Parts = Path<BTreeMap<String, String>>;

fn scope_of(project: Option<&str>) -> Scope<'_> {
    match project {
        Some(p) => Scope::Project(p),
        None => Scope::User,
    }
}

// A note's page. The path holds only letters, digits, `._-` and `/`.
fn note_href(project: Option<&str>, path: &str) -> String {
    match project {
        Some(p) => format!("/p/{p}/memory/{path}"),
        None => format!("/u/memory/{path}"),
    }
}

struct NoteRow {
    path: String,
    href: String,
    snippet: String,
}

struct ProjectNotes {
    name: String,
    notes: Vec<NoteRow>,
}

#[derive(Template)]
#[template(path = "memory.html")]
struct MemoryPage {
    layout: Layout,
    own: Vec<NoteRow>,
    projects: Vec<ProjectNotes>,
    // Projects the viewer reads that hold no notes yet.
    empty: Vec<String>,
    unread: Vec<String>,
}

// The first line of a note that says something: a heading or a sentence.
fn snippet(text: &str) -> String {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let mut first = lines.next().unwrap_or_default();
    if first == "---" {
        // Past the frontmatter.
        let mut rest = lines.skip_while(|l| *l != "---");
        rest.next();
        first = rest.next().unwrap_or_default();
    }
    let line = first.trim_start_matches('#').trim();
    match line.char_indices().nth(SNIPPET) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_string(),
    }
}

fn rows(app: &App, project: Option<&str>, unread: &mut Vec<String>) -> Vec<NoteRow> {
    let found = match notes::list(&app.home, scope_of(project)) {
        Ok(found) => found,
        Err(e) => {
            unread.push(super::shown(&app.home, &e.to_string()));
            return Vec::new();
        }
    };
    let label = project.unwrap_or("notes outside projects");
    unread.extend(found.skipped.iter().map(|s| format!("{label}: {s}")));
    found
        .notes
        .into_iter()
        .map(|n| NoteRow {
            href: note_href(project, &n.path),
            snippet: snippet(&n.text),
            path: n.path,
        })
        .collect()
}

pub(super) async fn index(State(app): Shared, viewer: Viewer) -> Response {
    blocking(move || {
        if app.server.is_none() {
            return app.fail(StatusCode::NOT_FOUND, NOT_HERE);
        }
        let reach = match app.reach(&viewer) {
            Ok(reach) => reach,
            Err(e) => return app.fail_error(&e),
        };
        let names = match ag_core::docs::projects(&app.home) {
            Ok(all) => reach.readable(all),
            Err(e) => return app.fail_error(&e),
        };
        let mut unread = Vec::new();
        let own = rows(&app, None, &mut unread);
        let mut projects = Vec::new();
        let mut empty = Vec::new();
        for name in names {
            let notes = rows(&app, Some(&name), &mut unread);
            if notes.is_empty() {
                empty.push(name);
            } else {
                projects.push(ProjectNotes { name, notes });
            }
        }
        let layout =
            Layout::new("Memory", vec![home_crumb(), Crumb::here("Memory")]).with_section("memory");
        render(MemoryPage {
            layout,
            own,
            projects,
            empty,
            unread,
        })
    })
    .await
}

struct Change {
    commit: String,
    short: String,
    author: String,
    what: String,
    when: Ago,
    href: String,
}

#[derive(Template)]
#[template(path = "memory-note.html")]
struct NotePage {
    layout: Layout,
    project: Option<String>,
    path: String,
    href: String,
    // The note as it reads now, or at the commit that `at` names.
    html: String,
    at: Option<Change>,
    history: Vec<Change>,
    may_write: bool,
    // What the edit form holds, and the revision it was based on.
    draft: String,
    base: String,
    // Why the last save was refused: the form opens with the text kept.
    error: Option<String>,
}

#[derive(Deserialize, Default)]
pub(super) struct NoteQuery {
    #[serde(default)]
    at: Option<String>,
}

fn what(subject: &str) -> String {
    match subject.split(' ').next().unwrap_or_default() {
        "memory.create" => "created".to_string(),
        "memory.write" => "changed".to_string(),
        other => other.to_string(),
    }
}

fn changes(app: &App, project: Option<&str>, path: &str) -> ag_core::Result<Vec<Change>> {
    let now = view::now();
    let href = note_href(project, path);
    Ok(
        notes::history(&app.home, scope_of(project), path, HISTORY_SHOWN)?
            .into_iter()
            .map(|c| Change {
                short: c.commit.chars().take(7).collect(),
                href: format!("{href}?at={}", c.commit),
                author: c.author,
                what: what(&c.subject),
                when: view::ago(now, c.at),
                commit: c.commit,
            })
            .collect(),
    )
}

// The page of a note. With a draft, the edit form opens holding it, under
// the reason it was refused.
fn render_note(
    app: &App,
    viewer: &Viewer,
    project: Option<&str>,
    path: &str,
    at: Option<&str>,
    refused: Option<(StatusCode, String, String)>,
) -> Response {
    if app.server.is_none() {
        return app.fail(StatusCode::NOT_FOUND, NOT_HERE);
    }
    let may_write = match (project, app.reach(viewer)) {
        (_, Err(e)) => return app.fail_error(&e),
        (Some(p), Ok(reach)) => reach.can(p, Level::Write),
        (None, Ok(_)) => true,
    };
    let scope = scope_of(project);
    let current = match notes::read(&app.home, scope, path) {
        Ok(note) => note,
        Err(e) => return app.fail_error(&e),
    };
    let history = match changes(app, project, path) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let (shown, at) = match at {
        Some(commit) => match notes::read_at(&app.home, scope, path, commit) {
            Ok(old) => {
                let href = format!("{}?at={commit}", note_href(project, path));
                let change = match history.iter().find(|c| c.commit.starts_with(commit)) {
                    Some(c) => Change {
                        commit: c.commit.clone(),
                        short: c.short.clone(),
                        author: c.author.clone(),
                        what: c.what.clone(),
                        when: Ago {
                            short: c.when.short.clone(),
                            full: c.when.full.clone(),
                        },
                        href,
                    },
                    // A commit of the store that did not change this note.
                    None => Change {
                        commit: commit.to_string(),
                        short: commit.chars().take(7).collect(),
                        author: String::new(),
                        what: String::new(),
                        when: Ago {
                            short: String::new(),
                            full: String::new(),
                        },
                        href,
                    },
                };
                (old.text, Some(change))
            }
            Err(e) => return app.fail_error(&e),
        },
        None => (current.text.clone(), None),
    };
    let (status, error, draft) = match refused {
        Some((status, why, draft)) => (status, Some(why), draft),
        None => (StatusCode::OK, None, shown.clone()),
    };
    let mut crumbs = vec![home_crumb(), Crumb::link("Memory", "/memory".to_string())];
    match project {
        Some(p) => crumbs.push(Crumb::link(p, format!("/memory#p-{p}"))),
        None => crumbs.push(Crumb::link(
            "Notes outside projects",
            "/memory#own".to_string(),
        )),
    }
    crumbs.push(Crumb::here(path));
    let layout = Layout::new(path, crumbs).with_section("memory");
    let mut response = render(NotePage {
        layout,
        project: project.map(str::to_string),
        path: path.to_string(),
        href: note_href(project, path),
        html: ag_core::docs::render_markdown(&shown),
        at,
        history,
        may_write,
        draft,
        base: current.revision,
        error,
    });
    *response.status_mut() = status;
    response
}

pub(super) async fn note(
    State(app): Shared,
    viewer: Viewer,
    Path(parts): Parts,
    Query(q): Query<NoteQuery>,
) -> Response {
    blocking(move || {
        let project = parts.get("project").map(String::as_str);
        let path = parts.get("path").map(String::as_str).unwrap_or_default();
        let at = q.at.as_deref().filter(|a| !a.is_empty());
        render_note(&app, &viewer, project, path, at, None)
    })
    .await
}

#[derive(Deserialize)]
pub(super) struct EditForm {
    text: String,
    // The revision of the note the form opened with.
    #[serde(default)]
    base: String,
}

pub(super) async fn save(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(parts): Path<BTreeMap<String, String>>,
    Form(form): Form<EditForm>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return (
            StatusCode::FORBIDDEN,
            "Notes are written only from this site's own pages.",
        )
            .into_response();
    }
    blocking(move || {
        if app.server.is_none() {
            return app.fail(StatusCode::NOT_FOUND, NOT_HERE);
        }
        if viewer.0.is_none() {
            return app.fail(StatusCode::UNAUTHORIZED, "sign in to write notes");
        }
        let project = parts.get("project").map(String::as_str);
        let path = parts.get("path").map(String::as_str).unwrap_or_default();
        // A browser sends a textarea's lines with CRLF.
        let text = form.text.replace("\r\n", "\n");
        let input = NoteWrite {
            text: text.clone(),
            base: Some(form.base.clone()).filter(|b| !b.is_empty()),
        };
        if input.base.is_none() {
            return app.fail(
                StatusCode::BAD_REQUEST,
                "the form names no version it was based on: open the note again",
            );
        }
        match memory_api::put(&app, viewer.clone(), project, path, &input) {
            Ok(_) => Redirect::to(&note_href(project, path)).into_response(),
            Err(e) => {
                let status = match e.kind() {
                    ag_core::ErrorKind::Conflict => StatusCode::CONFLICT,
                    ag_core::ErrorKind::Invalid => StatusCode::BAD_REQUEST,
                    ag_core::ErrorKind::NotFound => StatusCode::NOT_FOUND,
                    ag_core::ErrorKind::Permission => StatusCode::FORBIDDEN,
                    ag_core::ErrorKind::Other => StatusCode::INTERNAL_SERVER_ERROR,
                };
                if status == StatusCode::NOT_FOUND {
                    return app.fail_error(&e);
                }
                let why = super::shown(&app.home, &e.to_string());
                render_note(
                    &app,
                    &viewer,
                    project,
                    path,
                    None,
                    Some((status, why, text)),
                )
            }
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snippet_is_the_first_line_past_the_frontmatter() {
        assert_eq!(snippet("# Plan\n\nShip it.\n"), "Plan");
        assert_eq!(
            snippet("---\nname: x\n---\n\nShip Friday.\n"),
            "Ship Friday."
        );
        assert_eq!(snippet(""), "");
        let long = "a".repeat(SNIPPET + 10);
        assert_eq!(snippet(&long).chars().count(), SNIPPET + 1);
    }
}
