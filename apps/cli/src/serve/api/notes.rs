// A person's notes, over the API. Every route reads and writes the notes of
// the person whose token came with the request, and no one else's: there is
// no route to another person's notes, an admin's token included.
//
// Only a person's own token writes, searches and reads every note. An
// agent session reads a note only after its person referenced it as
// [[name]] in a prompt of that session, which `POST /notes/expand` grants,
// and lists only those; each such read is in the server's log.

use super::{WRITE_TURN, base_of, blocking, failed, problem, reader, writer};
use crate::serve::{App, Shared, Viewer};
use ag_core::docs::Base;
use ag_core::notes::{self, index, refs};
use ag_core::remote::{ExpandedNote, Expansion, NoteWritten};
use ag_core::server::actor::Actor;
use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const SEARCH_LIMIT: usize = 50;
const HISTORY_LIMIT: usize = 100;

pub(super) fn mount(router: Router<Arc<App>>, at: &dyn Fn(&str) -> String) -> Router<Arc<App>> {
    router
        .route(&at("/u/notes"), get(list))
        .route(&at("/u/notes/{name}"), get(read).put(write).delete(remove))
        .route(&at("/u/notes/{name}/rename"), post(rename))
        .route(&at("/u/notes/{name}/history"), get(history))
        .route(&at("/u/notes/{name}/restore"), post(restore))
        .route(&at("/notes/expand"), post(expand))
}

fn with_db<T>(
    app: &App,
    work: impl FnOnce(&ag_core::server::db::Db) -> ag_core::Result<T>,
) -> ag_core::Result<T> {
    let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
    work(&db)
}

// The event log names a note by its place on the server.
fn target(owner: i64, name: &str) -> String {
    format!("notes/{owner}/{name}")
}

fn not_granted(name: &str) -> ag_core::Error {
    ag_core::Error::permission(format!(
        "this agent session may not read the note {name}: a session reads a note only after its person references it as [[{name}]] in a prompt of that session"
    ))
}

// A person's own token: an agent session reaches no notes through the API.
fn own(actor: Actor) -> Result<Actor, Response> {
    if actor.agent.is_some() {
        return Err(problem(
            StatusCode::FORBIDDEN,
            "notes belong to a person: an agent session's token does not reach them",
        ));
    }
    Ok(actor)
}

fn reading(viewer: Viewer) -> Result<Actor, Response> {
    own(reader(viewer)?)
}

fn writing(viewer: Viewer, headers: &HeaderMap) -> Result<Actor, Response> {
    own(writer(viewer, headers)?)
}

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    tag: Option<String>,
}

#[derive(Serialize)]
struct Listed {
    notes: Vec<index::Row>,
}

#[derive(Serialize)]
struct Found {
    hits: Vec<index::Hit>,
}

// An agent session lists only the notes it was granted, and searches none.
async fn list(State(app): Shared, viewer: Viewer, Query(query): Query<ListQuery>) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let owner = actor.person_id;
        let q = query.q.as_deref().map(str::trim).unwrap_or_default();
        if actor.agent.is_some() {
            if !q.is_empty() {
                return problem(
                    StatusCode::FORBIDDEN,
                    "an agent session does not search its person's notes: it reads those referenced in its prompts",
                );
            }
            let tags = match tag_filter(&app, query.tag.as_deref()) {
                Ok(tags) => tags,
                Err(e) => return failed(&app, &e),
            };
            return match granted_rows(&app, &actor, &tags) {
                Ok(notes) => Json(Listed { notes }).into_response(),
                Err(e) => failed(&app, &e),
            };
        }
        if !q.is_empty() {
            let (words, tags) = search_words(q);
            let found = tag_filter(&app, query.tag.as_deref()).and_then(|mut wanted| {
                for tag in tags_meant(&app, &tags)? {
                    if !wanted.contains(&tag) {
                        wanted.push(tag);
                    }
                }
                index::search(&app.home, owner, &words, &wanted, SEARCH_LIMIT)
            });
            return match found {
                Ok(hits) => Json(Found { hits }).into_response(),
                Err(e) => failed(&app, &e),
            };
        }
        let listed = tag_filter(&app, query.tag.as_deref())
            .and_then(|tags| index::list(&app.home, owner, &tags));
        match listed {
            Ok(notes) => Json(Listed { notes }).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

// A search's words apart from its `#tag` words, which filter by tag.
pub(in crate::serve) fn search_words(q: &str) -> (String, Vec<String>) {
    let mut words = Vec::new();
    let mut tags = Vec::new();
    for word in q.split_whitespace() {
        match word.strip_prefix('#') {
            Some(tag) if !tag.is_empty() => tags.push(tag.to_string()),
            _ => words.push(word),
        }
    }
    (words.join(" "), tags)
}

// Each tag as the tag it means, so `#MacOS` and an alias of #macos both
// find the notes tagged #macos.
pub(in crate::serve) fn tags_meant(app: &App, names: &[String]) -> ag_core::Result<Vec<String>> {
    let mut tags: Vec<String> = Vec::new();
    for name in names {
        let tag = ag_core::tags::normalize(name)?;
        let tag = with_db(app, |db| db.resolve_tag(&tag))?.unwrap_or(tag);
        if !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    Ok(tags)
}

// The `?tag=` filter of a list, as the tag it means.
pub(in crate::serve) fn tag_filter(app: &App, tag: Option<&str>) -> ag_core::Result<Vec<String>> {
    match tag.map(str::trim).filter(|t| !t.is_empty()) {
        Some(tag) => tags_meant(app, &[tag.to_string()]),
        None => Ok(Vec::new()),
    }
}

// The index rows of the notes an agent session was granted.
pub(in crate::serve) fn granted_rows(
    app: &App,
    actor: &Actor,
    tags: &[String],
) -> ag_core::Result<Vec<index::Row>> {
    let granted = with_db(app, |db| db.granted_notes(actor))?;
    Ok(index::list(&app.home, actor.person_id, tags)?
        .into_iter()
        .filter(|row| granted.contains(&row.name))
        .collect())
}

// A note as an agent session reads it: only one it was granted, now, and
// the read goes in the log.
pub(in crate::serve) fn granted_note(
    app: &App,
    actor: &Actor,
    name: &str,
) -> ag_core::Result<notes::Note> {
    notes::check_name(name)?;
    let owner = actor.person_id;
    let resolved = notes::resolve(&app.home, owner, name)?;
    if !with_db(app, |db| db.may_read_note(actor, &[name, &resolved]))? {
        return Err(not_granted(name));
    }
    let note = notes::read(&app.home, owner, &resolved)?;
    with_db(app, |db| {
        db.record(actor, "note.read", &target(owner, &note.name), None)
    })?;
    Ok(note)
}

#[derive(Deserialize)]
struct ReadQuery {
    #[serde(default)]
    at: Option<String>,
}

async fn read(
    State(app): Shared,
    viewer: Viewer,
    Path(name): Path<String>,
    Query(query): Query<ReadQuery>,
) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let found = match (query.at.as_deref(), actor.agent.is_some()) {
            (Some(_), true) => {
                return problem(
                    StatusCode::FORBIDDEN,
                    "an agent session reads a note as it is now, not its history",
                );
            }
            (None, true) => granted_note(&app, &actor, &name),
            (Some(at), false) => notes::read_at(&app.home, actor.person_id, &name, at),
            (None, false) => notes::read(&app.home, actor.person_id, &name),
        };
        match found {
            Ok(note) => Json(note).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

#[derive(Deserialize)]
pub(in crate::serve) struct NoteWrite {
    pub(in crate::serve) text: String,
    #[serde(default)]
    pub(in crate::serve) base: Option<String>,
}

fn written_of(written: notes::Written) -> NoteWritten {
    NoteWritten {
        name: written.name,
        revision: written.revision,
        created: written.created,
        changed: written.changed,
    }
}

// Records a change to a person's notes in the history and the event log, and
// keeps their rows in the index current.
fn recorded(app: &App, actor: &Actor, action: &str, name: &str, path: &std::path::Path) {
    app.wrote(&Viewer(Some(actor.clone())), action, path);
    if let Err(e) = index::update(&app.home, actor.person_id, name) {
        eprintln!("ag: cannot index the note {name}: {e}");
    }
}

// The text a note write saves: its `tags:` checked against the tag list,
// as a doc's are, with every name as the tag it means. A tag the note had
// already passes, so a note that keeps a retired tag can still be written.
pub(super) fn checked_text(
    app: &App,
    actor: &Actor,
    name: &str,
    text: &str,
) -> ag_core::Result<String> {
    let wanted = ag_core::tags::doc_tags(text);
    if wanted.is_empty() {
        return Ok(text.to_string());
    }
    let before = match notes::read(&app.home, actor.person_id, name) {
        Ok(note) => ag_core::tags::doc_tags(&note.text),
        Err(_) => Vec::new(),
    };
    let tags = with_db(app, |db| db.check_tags(actor, &wanted, &before))
        .map_err(|e| ag_core::Error::invalid(format!("{name}: {e}")))?;
    if tags == wanted {
        return Ok(text.to_string());
    }
    Ok(ag_core::tags::with_doc_tags(text, &tags))
}

// Writes a note and records it, as the API and the web view both do.
pub(in crate::serve) fn put(
    app: &App,
    actor: &Actor,
    name: &str,
    input: &NoteWrite,
) -> ag_core::Result<NoteWritten> {
    let diagrams = crate::mermaid::check(&input.text);
    if let Some(refused) = crate::mermaid::refusal(name, &diagrams) {
        return Err(ag_core::Error::invalid(refused));
    }
    let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let text = checked_text(app, actor, name, &input.text)?;
    let written = notes::put(
        &app.home,
        actor.person_id,
        name,
        &text,
        base_of(input.base.as_deref()),
    )?;
    if written.changed {
        let action = if written.created {
            "note.create"
        } else {
            "note.write"
        };
        recorded(app, actor, action, &written.name, &written.file);
    }
    Ok(written_of(written))
}

// Renames a tag in every person's notes, as a rename does in docs, so a
// note keeps meaning the same tag. The caller holds the write turn. Gives
// how many of the caller's own notes changed: a person counts only theirs.
pub(in crate::serve) fn rename_tag(
    app: &App,
    viewer: &Viewer,
    actor: &Actor,
    from: &str,
    to: &str,
) -> usize {
    let owners = match notes::owners(&app.home) {
        Ok(owners) => owners,
        Err(e) => {
            eprintln!("ag: #{from} stays in notes for now: {e}");
            return 0;
        }
    };
    let mut mine = 0;
    for owner in owners {
        let Ok(names) = notes::names(&app.home, owner) else {
            continue;
        };
        for name in names {
            let Ok(note) = notes::read(&app.home, owner, &name) else {
                continue;
            };
            let before = ag_core::tags::doc_tags(&note.text);
            let Some(tags) = ag_core::tags::renamed(&before, from, Some(to)) else {
                continue;
            };
            let text = ag_core::tags::with_doc_tags(&note.text, &tags);
            let base = Base::Revision(&note.revision);
            match notes::put(&app.home, owner, &note.name, &text, base) {
                Ok(written) if written.changed => {
                    app.wrote(viewer, "note.tag", &written.file);
                    if let Err(e) = index::update(&app.home, owner, &written.name) {
                        eprintln!("ag: cannot index the note {}: {e}", written.name);
                    }
                    if owner == actor.person_id {
                        mine += 1;
                    }
                }
                Ok(_) => {}
                Err(e) => eprintln!("ag: #{from} stays on a note for now: {e}"),
            }
        }
    }
    mine
}

fn written_response(app: &App, written: ag_core::Result<NoteWritten>) -> Response {
    match written {
        Ok(written) => {
            let status = if written.created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            (status, Json(written)).into_response()
        }
        Err(e) => failed(app, &e),
    }
}

async fn write(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(input): Json<NoteWrite>,
) -> Response {
    let actor = match writing(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || written_response(&app, put(&app, &actor, &name, &input))).await
}

#[derive(Deserialize)]
struct RemoveQuery {
    #[serde(default)]
    base: Option<String>,
}

async fn remove(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(name): Path<String>,
    Query(query): Query<RemoveQuery>,
) -> Response {
    let actor = match writing(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        match notes::remove(&app.home, actor.person_id, &name, query.base.as_deref()) {
            Ok(removed) => {
                recorded(&app, &actor, "note.remove", &removed.name, &removed.file);
                Json(written_of(removed)).into_response()
            }
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

#[derive(Deserialize)]
struct RenameInput {
    to: String,
}

#[derive(Serialize)]
struct RenameOutput {
    from: String,
    to: String,
}

async fn rename(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(input): Json<RenameInput>,
) -> Response {
    let actor = match writing(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        match notes::rename(&app.home, actor.person_id, &name, &input.to) {
            Ok(renamed) => {
                let folder = renamed.folder.join(&renamed.to);
                recorded(&app, &actor, "note.rename", &renamed.to, &folder);
                if let Err(e) = index::update(&app.home, actor.person_id, &renamed.from) {
                    eprintln!("ag: cannot index the note {}: {e}", renamed.from);
                }
                Json(RenameOutput {
                    from: renamed.from,
                    to: renamed.to,
                })
                .into_response()
            }
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

#[derive(Serialize)]
struct History {
    changes: Vec<notes::Change>,
}

async fn history(State(app): Shared, viewer: Viewer, Path(name): Path<String>) -> Response {
    let actor = match reading(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match notes::history(&app.home, actor.person_id, &name, HISTORY_LIMIT) {
            Ok(changes) => Json(History { changes }).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

#[derive(Deserialize)]
struct RestoreInput {
    at: String,
}

async fn restore(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(input): Json<RestoreInput>,
) -> Response {
    let actor = match writing(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let restored = notes::restore(&app.home, actor.person_id, &name, &input.at).map(|w| {
            if w.changed {
                recorded(&app, &actor, "note.restore", &w.name, &w.file);
            }
            written_of(w)
        });
        written_response(&app, restored)
    })
    .await
}

#[derive(Deserialize)]
struct ExpandInput {
    text: String,
}

// The most text one expansion takes: a long prompt, not a file.
const MAX_EXPAND: usize = 1024 * 1024;

// Expands the references to the caller's notes in a text. An agent
// session's call also grants that session each note it referenced, for the
// rest of the session, and the log says which.
async fn expand(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Json(input): Json<ExpandInput>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    if input.text.len() > MAX_EXPAND {
        return problem(
            StatusCode::PAYLOAD_TOO_LARGE,
            "a text to expand is at most 1 MiB",
        );
    }
    blocking(move || match expansion(&app, &actor, &input.text) {
        Ok(expansion) => Json(expansion).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

pub(in crate::serve) fn expansion(
    app: &App,
    actor: &Actor,
    text: &str,
) -> ag_core::Result<Expansion> {
    let owner = actor.person_id;
    let found = refs::find(&app.home, owner, text)?;
    if actor.agent.is_some() && !found.is_empty() {
        let names: Vec<String> = found.iter().map(|f| f.note.name.clone()).collect();
        with_db(app, |db| {
            db.grant_notes(actor, &names)?;
            for name in &names {
                db.record(actor, "note.grant", &target(owner, name), None)?;
            }
            Ok(())
        })?;
    }
    let envelopes: Vec<String> = found
        .iter()
        .map(|f| refs::envelope(&f.note, &actor.person, &f.referenced))
        .collect();
    let context = if envelopes.is_empty() {
        String::new()
    } else {
        let mut parts = vec![refs::intro(&actor.person)];
        parts.extend(envelopes.iter().cloned());
        parts.join("\n\n")
    };
    Ok(Expansion {
        text: refs::expanded(text, &envelopes),
        context,
        notes: found
            .into_iter()
            .map(|f| ExpandedNote {
                name: f.note.name,
                revision: f.note.revision,
                referenced: f.referenced,
            })
            .collect(),
    })
}

/// Copies of the notes a person's text references, for a message or a
/// comment they send: readers get the copy, never the notes. An agent's
/// text references none, so one agent cannot pass a note on.
pub(in crate::serve) fn copies(
    home: &ag_core::Home,
    by: &Actor,
    text: &str,
) -> ag_core::Result<Vec<refs::NoteCopy>> {
    if by.agent.is_some() || !text.contains("[[") {
        return Ok(Vec::new());
    }
    refs::copies(home, by.person_id, &by.person, text)
}
