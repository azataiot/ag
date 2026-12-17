// A person's notes in the browser. The Notes page lists the signed-in
// person's notes, the last changed first, with a search, a filter by tag
// and a form that writes a new note. A note's page shows its text, its
// source, its history, the changes agents proposed to it, and a form that
// edits it; a past version opens from the history and can be saved again
// as the current one.
//
// Notes are a person's own: no page here reads another person's notes,
// and an agent session's token reaches none of them. Every write goes
// through the same function as the API, names the revision it was based
// on, and is a post from this site's own pages.

use super::api::notes::{self as notes_api, NoteWrite};
use super::{App, Shared, Viewer, blocking, home_crumb, render, same_origin};
use crate::view::{self, Ago, Crumb, Layout, TagChip};
use ag_core::notes::{self, index};
use ag_core::server::actor::Actor;
use ag_core::server::db::NoteProposalState;
use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;

const HISTORY_SHOWN: usize = 50;
const FOUND_SHOWN: usize = 100;

// A note's name is letters, digits and hyphens: only letters outside
// ASCII need encoding in a path.
const NAME_PART: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-');

pub(super) fn note_href(name: &str) -> String {
    format!("/notes/{}", utf8_percent_encode(name, NAME_PART))
}

fn tag_href(tag: &str) -> String {
    format!("/notes?tag={}", utf8_percent_encode(tag, NAME_PART))
}

// The person behind a request: notes are a person's own.
fn person(app: &App, viewer: &Viewer) -> Result<Actor, Response> {
    match &viewer.0 {
        Some(actor) if actor.agent.is_none() => Ok(actor.clone()),
        Some(_) => Err(app.fail(
            StatusCode::FORBIDDEN,
            "notes belong to a person: an agent session's token does not reach them",
        )),
        None => Err(app.fail(StatusCode::UNAUTHORIZED, "sign in to read your notes")),
    }
}

fn status_of(e: &ag_core::Error) -> StatusCode {
    match e.kind() {
        ag_core::ErrorKind::Conflict => StatusCode::CONFLICT,
        ag_core::ErrorKind::Invalid => StatusCode::BAD_REQUEST,
        ag_core::ErrorKind::NotFound => StatusCode::NOT_FOUND,
        ag_core::ErrorKind::Permission => StatusCode::FORBIDDEN,
        ag_core::ErrorKind::Other => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

// A source as a link when it is a web address, else as text.
pub(super) fn source_href(source: &str) -> Option<String> {
    let url = url::Url::parse(source.trim()).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.to_string())
}

struct NoteRow {
    name: String,
    title: String,
    href: String,
    source: String,
    source_author: String,
    tags: Vec<TagChip>,
    when: Ago,
    snippet: String,
}

struct TagFilter {
    name: String,
    count: usize,
    href: String,
    on: bool,
}

// What the new-note form holds: empty, or what was sent when the server
// refused it.
#[derive(Default)]
struct Draft {
    name: String,
    title: String,
    source: String,
    tags: String,
    text: String,
    error: Option<String>,
}

#[derive(Template)]
#[template(path = "notes.html")]
struct NotesPage {
    layout: Layout,
    rows: Vec<NoteRow>,
    // How many notes the person has in all.
    total: usize,
    q: String,
    tag: Option<String>,
    tags: Vec<TagFilter>,
    draft: Draft,
}

#[derive(Deserialize, Default)]
pub(super) struct ListQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    tag: Option<String>,
}

fn row_of(look: &view::TagLook, now: i64, row: index::Row, snippet: String) -> NoteRow {
    NoteRow {
        href: note_href(&row.name),
        title: row.meta.title.clone(),
        source: row.meta.source.clone(),
        source_author: row.meta.source_author.clone(),
        tags: look.chips(&row.meta.tags),
        when: view::ago(now, row.changed_at),
        snippet,
        name: row.name,
    }
}

// The rows a list shows: a search's hits, or every note with the tag.
fn listed(
    app: &App,
    actor: &Actor,
    all: &[index::Row],
    q: &str,
    tag: Option<&str>,
) -> ag_core::Result<Vec<(index::Row, String)>> {
    let mut wanted = notes_api::tag_filter(app, tag)?;
    if q.is_empty() {
        return Ok(all
            .iter()
            .filter(|r| wanted.iter().all(|t| r.meta.tags.contains(t)))
            .map(|r| (r.clone(), String::new()))
            .collect());
    }
    let (words, tags) = notes_api::search_words(q);
    for tag in notes_api::tags_meant(app, &tags)? {
        if !wanted.contains(&tag) {
            wanted.push(tag);
        }
    }
    if words.is_empty() && wanted.is_empty() {
        return Ok(Vec::new());
    }
    Ok(
        index::search(&app.home, actor.person_id, &words, &wanted, FOUND_SHOWN)?
            .into_iter()
            .map(|h| (h.row, h.snippet))
            .collect(),
    )
}

fn render_list(app: &App, actor: &Actor, query: ListQuery, draft: Draft) -> Response {
    let q = query.q.trim().to_string();
    let tag = query
        .tag
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    let all = match index::list(&app.home, actor.person_id, &[]) {
        Ok(all) => all,
        Err(e) => return app.fail_error(&e),
    };
    let found = match listed(app, actor, &all, &q, tag.as_deref()) {
        Ok(found) => found,
        Err(e) => {
            let why = super::shown(&app.home, &e.to_string());
            return app.fail(status_of(&e), &why);
        }
    };
    // The tags of the person's notes, the most used first.
    let mut counts: Vec<(String, usize)> = Vec::new();
    for row in &all {
        for t in &row.meta.tags {
            match counts.iter_mut().find(|(name, _)| name == t) {
                Some((_, n)) => *n += 1,
                None => counts.push((t.clone(), 1)),
            }
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let tags = counts
        .into_iter()
        .map(|(name, count)| {
            let on = tag.as_deref() == Some(name.as_str());
            TagFilter {
                href: if on {
                    "/notes".to_string()
                } else {
                    tag_href(&name)
                },
                on,
                count,
                name,
            }
        })
        .collect();
    let look = app.tag_look();
    let now = view::now();
    let rows = found
        .into_iter()
        .map(|(row, snippet)| row_of(&look, now, row, snippet))
        .collect();
    let status = if draft.error.is_some() {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::OK
    };
    let layout =
        Layout::new("Notes", vec![home_crumb(), Crumb::here("Notes")]).with_section("notes");
    let mut response = render(NotesPage {
        layout,
        rows,
        total: all.len(),
        q,
        tag,
        tags,
        draft,
    });
    if status != StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

pub(super) async fn index(
    State(app): Shared,
    viewer: Viewer,
    Query(query): Query<ListQuery>,
) -> Response {
    blocking(move || {
        let actor = match person(&app, &viewer) {
            Ok(actor) => actor,
            Err(response) => return response,
        };
        render_list(&app, &actor, query, Draft::default())
    })
    .await
}

#[derive(Deserialize)]
pub(super) struct NewForm {
    name: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    tags: String,
    #[serde(default)]
    text: String,
}

// The text a new note is written with: its fields as frontmatter, unless
// the text brings its own.
fn new_text(form: &NewForm) -> String {
    // A browser sends a textarea's lines with CRLF.
    let text = form.text.replace("\r\n", "\n");
    if text.starts_with("---\n") {
        return text;
    }
    let tags = form
        .tags
        .split([',', ' '])
        .map(|t| t.trim().trim_start_matches('#'))
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect();
    let meta = notes::Meta {
        title: form.title.trim().to_string(),
        source: form.source.trim().to_string(),
        tags,
        ..notes::Meta::default()
    };
    format!("{}{}", notes::frontmatter_of(&meta), text)
}

fn refused_origin() -> Response {
    (
        StatusCode::FORBIDDEN,
        "Notes are written only from this site's own pages.",
    )
        .into_response()
}

pub(super) async fn create(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Form(form): Form<NewForm>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return refused_origin();
    }
    blocking(move || {
        let actor = match person(&app, &viewer) {
            Ok(actor) => actor,
            Err(response) => return response,
        };
        let name = form.name.trim().to_lowercase();
        let input = NoteWrite {
            text: new_text(&form),
            base: Some("new".to_string()),
        };
        let written = notes::check_name(&name)
            .and_then(|()| notes_api::put(&app, &actor, &name, &input));
        match written {
            Ok(w) => Redirect::to(&note_href(&w.name)).into_response(),
            Err(e) => {
                let why = match e.kind() {
                    ag_core::ErrorKind::Conflict => format!(
                        "you have a note named {name} already: pick another name, or open {name} to change it"
                    ),
                    _ => super::shown(&app.home, &e.to_string()),
                };
                let draft = Draft {
                    name: form.name,
                    title: form.title,
                    source: form.source,
                    tags: form.tags,
                    text: form.text.replace("\r\n", "\n"),
                    error: Some(why),
                };
                render_list(&app, &actor, ListQuery::default(), draft)
            }
        }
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

struct Proposal {
    reason: String,
    by: String,
    when: Ago,
    href: String,
}

#[derive(Template)]
#[template(path = "note.html")]
struct NotePage {
    layout: Layout,
    name: String,
    title: String,
    href: String,
    source: String,
    source_href: Option<String>,
    source_author: String,
    tags: Vec<TagChip>,
    // The note as it reads now, or at the commit that `at` names.
    html: String,
    // The body alone, which Copy puts on the clipboard.
    body: String,
    reference: String,
    at: Option<Change>,
    history: Vec<Change>,
    proposals: Vec<Proposal>,
    // What the edit form holds, and the revision it was based on.
    draft: String,
    base: String,
    // Why the last save was refused: the form opens with the text kept.
    error: Option<String>,
}

fn what(subject: &str) -> String {
    match subject.split(' ').next().unwrap_or_default() {
        "note.create" => "created",
        "note.write" | "note.tag" => "changed",
        "note.restore" => "restored",
        "note.rename" => "renamed",
        "note.remove" => "removed",
        other => return other.to_string(),
    }
    .to_string()
}

fn changes(app: &App, owner: i64, name: &str) -> ag_core::Result<Vec<Change>> {
    let now = view::now();
    let href = note_href(name);
    Ok(notes::history(&app.home, owner, name, HISTORY_SHOWN)?
        .into_iter()
        .map(|c| Change {
            short: c.commit.chars().take(7).collect(),
            href: format!("{href}?at={}", c.commit),
            author: c.author,
            what: what(&c.subject),
            when: view::ago(now, c.at),
            commit: c.commit,
        })
        .collect())
}

// The changes agents proposed to a note that wait on its person.
fn proposals(app: &App, actor: &Actor, name: &str) -> ag_core::Result<Vec<Proposal>> {
    let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
    let now = view::now();
    Ok(db
        .note_proposals(actor, false)?
        .into_iter()
        .filter(|p| p.name == name && p.state == NoteProposalState::Pending)
        .map(|p| Proposal {
            reason: p.reason,
            by: p.proposed_by,
            when: view::ago(now, p.created_at),
            href: format!("/approvals#a{}", p.approval),
        })
        .collect())
}

fn render_note(
    app: &App,
    actor: &Actor,
    name: &str,
    at: Option<&str>,
    refused: Option<(StatusCode, String, String)>,
) -> Response {
    let owner = actor.person_id;
    let current = match notes::read(&app.home, owner, name) {
        Ok(note) => note,
        Err(e) => return app.fail_error(&e),
    };
    // A note's old name leads to its page under the name it has now.
    if current.name != name && refused.is_none() {
        let mut to = note_href(&current.name);
        if let Some(commit) = at {
            to.push_str(&format!("?at={commit}"));
        }
        return Redirect::to(&to).into_response();
    }
    let name = current.name.clone();
    let history = match changes(app, owner, &name) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let waiting = match proposals(app, actor, &name) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let href = note_href(&name);
    let (shown, at) = match at {
        Some(commit) => match notes::read_at(&app.home, owner, &name, commit) {
            Ok(old) => {
                let change = history.iter().find(|c| c.commit.starts_with(commit));
                let change = Change {
                    commit: change.map_or_else(|| commit.to_string(), |c| c.commit.clone()),
                    short: commit.chars().take(7).collect(),
                    author: change.map(|c| c.author.clone()).unwrap_or_default(),
                    what: change.map(|c| c.what.clone()).unwrap_or_default(),
                    when: change.map_or_else(
                        || Ago {
                            short: String::new(),
                            full: String::new(),
                        },
                        |c| Ago {
                            short: c.when.short.clone(),
                            full: c.when.full.clone(),
                        },
                    ),
                    href: format!("{href}?at={commit}"),
                };
                (old, Some(change))
            }
            Err(e) => return app.fail_error(&e),
        },
        None => (current.clone(), None),
    };
    let (status, error, draft) = match refused {
        Some((status, why, draft)) => (status, Some(why), draft),
        None => (StatusCode::OK, None, shown.text.clone()),
    };
    let heading = if shown.meta.title.is_empty() {
        name.clone()
    } else {
        shown.meta.title.clone()
    };
    let crumbs = vec![
        home_crumb(),
        Crumb::link("Notes", "/notes".to_string()),
        Crumb::here(&name),
    ];
    let layout = Layout::new(&heading, crumbs).with_section("notes");
    let mut response = render(NotePage {
        layout,
        reference: format!("[[{name}]]"),
        title: shown.meta.title.clone(),
        source_href: source_href(&shown.meta.source),
        source: shown.meta.source.clone(),
        source_author: shown.meta.source_author.clone(),
        tags: app.tag_look().chips(&shown.meta.tags),
        html: ag_core::docs::render_markdown(&shown.text),
        body: ag_core::docs::body(&shown.text).trim().to_string(),
        name,
        href,
        at,
        history,
        proposals: waiting,
        draft,
        base: current.revision,
        error,
    });
    *response.status_mut() = status;
    response
}

#[derive(Deserialize, Default)]
pub(super) struct NoteQuery {
    #[serde(default)]
    at: Option<String>,
}

pub(super) async fn note(
    State(app): Shared,
    viewer: Viewer,
    Path(name): Path<String>,
    Query(q): Query<NoteQuery>,
) -> Response {
    blocking(move || {
        let actor = match person(&app, &viewer) {
            Ok(actor) => actor,
            Err(response) => return response,
        };
        let at = q.at.as_deref().filter(|a| !a.is_empty());
        render_note(&app, &actor, &name, at, None)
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
    Path(name): Path<String>,
    Form(form): Form<EditForm>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return refused_origin();
    }
    blocking(move || {
        let actor = match person(&app, &viewer) {
            Ok(actor) => actor,
            Err(response) => return response,
        };
        let text = form.text.replace("\r\n", "\n");
        if form.base.is_empty() {
            return app.fail(
                StatusCode::BAD_REQUEST,
                "the form names no version it was based on: open the note again",
            );
        }
        let input = NoteWrite {
            text: text.clone(),
            base: Some(form.base),
        };
        match notes_api::put(&app, &actor, &name, &input) {
            Ok(w) => Redirect::to(&note_href(&w.name)).into_response(),
            Err(e) => {
                let status = status_of(&e);
                if status == StatusCode::NOT_FOUND {
                    return app.fail_error(&e);
                }
                let why = super::shown(&app.home, &e.to_string());
                render_note(&app, &actor, &name, None, Some((status, why, text)))
            }
        }
    })
    .await
}

#[derive(Deserialize, Default)]
pub(super) struct SuggestQuery {
    #[serde(default)]
    q: String,
}

#[derive(serde::Serialize)]
struct Suggested {
    name: String,
    title: String,
}

const SUGGESTED: usize = 8;

// The notes whose name starts with what follows a typed `[[`, for a
// textarea that offers them: names first, then titles that hold the
// words, the last changed first. A person's own notes only.
pub(super) async fn suggest(
    State(app): Shared,
    viewer: Viewer,
    Query(q): Query<SuggestQuery>,
) -> Response {
    let actor = match person(&app, &viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let rows = match index::list(&app.home, actor.person_id, &[]) {
            Ok(rows) => rows,
            Err(e) => return app.fail_error(&e),
        };
        let typed = q.q.trim().to_lowercase();
        let mut found: Vec<Suggested> = Vec::new();
        let by_name = rows.iter().filter(|r| r.name.starts_with(&typed));
        let by_title = rows.iter().filter(|r| {
            !typed.is_empty()
                && !r.name.starts_with(&typed)
                && r.meta.title.to_lowercase().contains(&typed)
        });
        for row in by_name.chain(by_title).take(SUGGESTED) {
            found.push(Suggested {
                name: row.name.clone(),
                title: row.meta.title.clone(),
            });
        }
        axum::Json(serde_json::json!({ "notes": found })).into_response()
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_is_a_link_only_on_the_web() {
        assert_eq!(
            source_href("https://x.com/a/status/1").as_deref(),
            Some("https://x.com/a/status/1")
        );
        assert_eq!(source_href("Thinking in Systems, p. 42"), None);
        assert_eq!(source_href("javascript:alert(1)"), None);
    }

    #[test]
    fn a_new_note_takes_its_fields_as_frontmatter() {
        let form = NewForm {
            name: "standup".into(),
            title: "Standup".into(),
            source: String::new(),
            tags: "#work, ideas".into(),
            text: "Ship it.\r\n".into(),
        };
        assert_eq!(
            new_text(&form),
            "---\ntitle: Standup\ntags: work, ideas\n---\nShip it.\n"
        );
        let own = NewForm {
            text: "---\ntitle: Mine\n---\nBody\n".into(),
            ..form
        };
        assert_eq!(new_text(&own), "---\ntitle: Mine\n---\nBody\n");
    }

    #[test]
    fn a_name_outside_ascii_is_encoded_in_its_path() {
        assert_eq!(note_href("review-prompt"), "/notes/review-prompt");
        assert_eq!(
            note_href("заметка"),
            "/notes/%D0%B7%D0%B0%D0%BC%D0%B5%D1%82%D0%BA%D0%B0"
        );
    }
}
