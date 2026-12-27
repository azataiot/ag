// The ag server's JSON API, for the CLI and agents. Each route answers as
// the person or agent session that the request's token names.
//
// A write takes its token from the Authorization header only, never from a
// browser's sign-in cookie, so a page on another site cannot write through
// a browser that is signed in here.

use super::identity::ServerMode;
use super::{App, Shared, Viewer};
use ag_core::comments::Loaded;
use ag_core::docs::{self, Base, Scope};
use ag_core::memory::files;
use ag_core::server::Actor;
use ag_core::server::db::{DEFAULT_AGENT_TTL, Level, NewSession, Place, Session};
use ag_core::{ErrorKind, search};
use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub(super) mod approvals;
mod data;
pub(super) mod doc_requests;
pub(in crate::serve) use data::tags_of;
pub(super) mod feedback;
pub(super) mod hub;
mod kit;
mod mail;
mod mcp;
pub(super) mod memory;
pub(super) mod note_proposals;
pub(super) mod notes;
mod notify;
mod review;
pub(super) mod runs;
mod settings;
pub(super) mod tags;
pub(super) mod tasks;
mod vault;

pub(super) const PREFIX: &str = "/api/v1";
const SEARCH_LIMIT: usize = 50;

// The most a request body may hold where a route sets nothing larger:
// axum's own default.
const BODY_LIMIT: usize = 2 * 1024 * 1024;

// An attach carries its files in base64, a third larger than their bytes,
// with room for the JSON around them.
const DOC_FILES_BODY_LIMIT: usize = (docs::ATTACH_LIMIT as usize) / 3 * 4 + 1024 * 1024;

pub(super) fn mount(router: Router<Arc<App>>) -> Router<Arc<App>> {
    let at = |path: &str| format!("{PREFIX}{path}");
    let router = router
        .route(&at("/whoami"), get(whoami))
        .route(&at("/sessions"), post(start_session).get(sessions))
        .route(
            &at("/sessions/{id}"),
            delete(end_session).put(place_session),
        )
        .route(&at("/projects"), get(projects))
        .route(&at("/p/{project}/docs"), get(project_docs))
        .route(&at("/u/docs"), get(user_docs))
        .route(
            &at("/p/{project}/docs/{doc}"),
            get(read_project_doc).put(write_project_doc),
        )
        .route(&at("/u/docs/{doc}"), get(read_user_doc).put(write_user_doc))
        .route(
            &at("/p/{project}/docs/{doc}/state"),
            axum::routing::put(project_doc_state),
        )
        .route(
            &at("/u/docs/{doc}/state"),
            axum::routing::put(user_doc_state),
        )
        .route(
            &at("/p/{project}/docs/{doc}/files"),
            axum::routing::put(project_doc_files),
        )
        .route(
            &at("/u/docs/{doc}/files"),
            axum::routing::put(user_doc_files),
        )
        .route(&at("/search"), get(find));
    let router = memory::mount(router, &at);
    let router = notes::mount(router, &at);
    let router = note_proposals::mount(router, &at);
    let router = kit::mount(router, &at);
    let router = data::mount(router, &at);
    let router = hub::mount(router, &at);
    let router = tags::mount(router, &at);
    let router = tasks::mount(router, &at);
    let router = runs::mount(router, &at);
    let router = approvals::mount(router, &at);
    let router = vault::mount(router, &at);
    let router = settings::mount(router, &at);
    let router = feedback::mount(router, &at);
    let router = mail::mount(router, &at);
    let router = notify::mount(router, &at);
    let router = mcp::mount(router);
    let router = review::mount(router, &at("/p/{project}/docs/{doc}"));
    review::mount(router, &at("/u/docs/{doc}")).layer(axum::middleware::from_fn(limit_body))
}

// The most an API route takes in one request body.
fn body_limit_of(route: &str, path: &str) -> usize {
    match route.strip_prefix(PREFIX) {
        Some("/p/{project}/secrets-rotate" | "/u/secrets-rotate") => vault::ROTATE_BODY_LIMIT,
        Some("/p/{project}/pages/{page}") => data::PAGE_BODY_LIMIT,
        Some("/p/{project}/skills/{name}" | "/u/skills/{name}") => hub::SKILL_BODY_LIMIT,
        Some("/p/{project}/docs/{doc}/files" | "/u/docs/{doc}/files") => DOC_FILES_BODY_LIMIT,
        Some("/u/memory/{*path}")
            if path
                .strip_prefix(PREFIX)
                .and_then(|p| p.strip_prefix("/u/memory/"))
                .is_some_and(files::large_codex_file) =>
        {
            files::CODEX_FILE_BODY_LIMIT as usize
        }
        _ => BODY_LIMIT,
    }
}

// Sets each API route's body limit, and refuses a body that its
// Content-Length already puts over it before reading any of it. A client
// that sent `Expect: 100-continue` then gets the 413 and its reason, where
// one still sending would only see the connection close.
async fn limit_body(
    matched: Option<axum::extract::MatchedPath>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    use tower::{Layer, ServiceExt};
    let Some(limit) = matched
        .as_ref()
        .filter(|m| m.as_str().starts_with(PREFIX))
        .map(|m| body_limit_of(m.as_str(), req.uri().path()))
    else {
        return next.run(req).await;
    };
    let length = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if let Some(length) = length
        && length > limit as u64
    {
        return problem(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "this request is {}, over the {} the server takes for it",
                megabytes(length),
                megabytes(limit as u64)
            ),
        );
    }
    match axum::extract::DefaultBodyLimit::max(limit)
        .layer(next)
        .oneshot(req)
        .await
    {
        Ok(response) => response,
        Err(never) => match never {},
    }
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

#[derive(Serialize)]
struct Problem {
    error: String,
}

pub(super) fn problem(status: StatusCode, message: impl Into<String>) -> Response {
    (
        status,
        Json(Problem {
            error: message.into(),
        }),
    )
        .into_response()
}

pub(super) fn failed(app: &App, e: &ag_core::Error) -> Response {
    let status = match e.kind() {
        ErrorKind::NotFound => StatusCode::NOT_FOUND,
        ErrorKind::Conflict => StatusCode::CONFLICT,
        ErrorKind::Invalid => StatusCode::BAD_REQUEST,
        ErrorKind::Permission => StatusCode::FORBIDDEN,
        ErrorKind::Other => StatusCode::INTERNAL_SERVER_ERROR,
    };
    problem(status, super::shown(&app.home, &e.to_string()))
}

async fn blocking<F>(work: F) -> Response
where
    F: FnOnce() -> Response + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|e| problem(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

// The actor of a request that may read.
fn reader(viewer: Viewer) -> Result<Actor, Response> {
    viewer
        .0
        .ok_or_else(|| problem(StatusCode::UNAUTHORIZED, "this request needs a token"))
}

// The actor of a request that may write: its token came in a header.
fn writer(viewer: Viewer, headers: &HeaderMap) -> Result<Actor, Response> {
    let actor = reader(viewer)?;
    if !headers.contains_key(header::AUTHORIZATION) {
        return Err(problem(
            StatusCode::FORBIDDEN,
            "a write through the API needs the token as a bearer header",
        ));
    }
    Ok(actor)
}

#[derive(Serialize)]
struct Whoami {
    person: String,
    agent: Option<String>,
    machine: Option<String>,
    session: Option<String>,
    // How the server names this actor in its history and log.
    actor: String,
    // The author name that comments and replies from this actor record.
    author: String,
}

async fn whoami(viewer: Viewer) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let seat = actor.agent.as_ref();
    Json(Whoami {
        person: actor.person.clone(),
        agent: seat.map(|s| s.name.clone()),
        machine: seat.map(|s| s.machine.clone()),
        session: seat.map(|s| s.session.clone()),
        actor: actor.to_string(),
        author: actor.comment_author(),
    })
    .into_response()
}

#[derive(Deserialize)]
struct SessionRequest {
    agent: String,
    machine: String,
    #[serde(default)]
    harness_session: Option<String>,
    #[serde(default)]
    project: Option<String>,
    // Seconds the session's token lives.
    #[serde(default)]
    ttl: Option<i64>,
}

#[derive(Serialize)]
struct SessionStarted {
    session: String,
    // Shown once: the server keeps only its digest.
    token: String,
    expires_at: i64,
    actor: String,
}

#[derive(Serialize)]
pub(super) struct SessionView {
    pub(super) id: String,
    // How the history names the session's agent.
    pub(super) actor: String,
    pub(super) person: String,
    pub(super) agent: String,
    pub(super) machine: String,
    harness_session: Option<String>,
    pub(super) project: Option<String>,
    pub(super) worktree: Option<String>,
    pub(super) branch: Option<String>,
    pub(super) head: Option<String>,
    pub(super) started_at: i64,
    pub(super) last_seen_at: i64,
    placed_at: Option<i64>,
    ended_at: Option<i64>,
}

impl From<Session> for SessionView {
    fn from(s: Session) -> Self {
        SessionView {
            actor: format!("{}, started by {}, on {}", s.agent, s.person, s.machine),
            id: s.id,
            person: s.person,
            agent: s.agent,
            machine: s.machine,
            harness_session: s.harness_session,
            project: s.project,
            worktree: s.worktree,
            branch: s.branch,
            head: s.head,
            started_at: s.started_at,
            last_seen_at: s.last_seen_at,
            placed_at: s.placed_at,
            ended_at: s.ended_at,
        }
    }
}

// The agent sessions that still work, and where, as far as their hooks
// said. A session in a project the reader cannot reach is left out.
pub(super) fn working(app: &App, viewer: &Viewer) -> ag_core::Result<Vec<SessionView>> {
    let mode = &app.server;
    let hidden = app.reach(viewer)?.hidden();
    let sessions = mode
        .db
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .working_sessions()?;
    Ok(sessions
        .into_iter()
        .filter(|s| s.project.as_ref().is_none_or(|p| !hidden.contains(p)))
        .map(SessionView::from)
        .collect())
}

async fn sessions(State(app): Shared, viewer: Viewer) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || match working(&app, &Viewer(Some(actor))) {
        Ok(found) => Json(found).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

// An agent session says where it works: its hooks call this when the
// session starts and when each turn ends. `current` names the session of
// the token that asks.
async fn place_session(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(place): Json<Place>,
) -> Response {
    let (actor, mode) = match writer_on(&app, viewer, &headers) {
        Ok(found) => found,
        Err(response) => return response,
    };
    if id != "current" && actor.session_id() != Some(id.as_str()) {
        return problem(
            StatusCode::FORBIDDEN,
            "only a session says where it works: use `current` with its own token",
        );
    }
    blocking(move || {
        if let Some(project) = &place.project {
            match mode.reach(&actor) {
                Ok(reach) if reach.can(project, Level::Read) => {}
                Ok(_) => {
                    return problem(
                        StatusCode::FORBIDDEN,
                        format!("{} may not read in the project {project}", actor.person),
                    );
                }
                Err(e) => return failed(&app, &e),
            }
        }
        let placed = mode
            .db
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .place(&actor, &place);
        match placed {
            Ok(session) => Json(SessionView::from(session)).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

// The actor and the server of a write request.
fn writer_on(
    app: &App,
    viewer: Viewer,
    headers: &HeaderMap,
) -> Result<(Actor, Arc<ServerMode>), Response> {
    Ok((writer(viewer, headers)?, app.server.clone()))
}

// A person's token starts an agent session: the hook of an agent's session
// asks for one, and the agent then writes with the session's own token.
async fn start_session(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Json(input): Json<SessionRequest>,
) -> Response {
    let (actor, mode) = match writer_on(&app, viewer, &headers) {
        Ok(found) => found,
        Err(response) => return response,
    };
    blocking(move || {
        let new = NewSession {
            agent: input.agent,
            machine: input.machine,
            harness_session: input.harness_session,
            project: input.project,
            ttl: input.ttl,
        };
        let ttl = new.ttl.unwrap_or(DEFAULT_AGENT_TTL);
        let started = {
            let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
            db.start_session(&actor, &new).and_then(|(session, token)| {
                db.record(&actor, "session.start", &session.id, None)?;
                Ok((session, token))
            })
        };
        match started {
            Ok((session, token)) => (
                StatusCode::CREATED,
                Json(SessionStarted {
                    expires_at: session.started_at + ttl,
                    actor: format!(
                        "{}, started by {}, on {}",
                        session.agent, session.person, session.machine
                    ),
                    session: session.id,
                    token,
                }),
            )
                .into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

// `current` names the session of the token that asks.
async fn end_session(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (actor, mode) = match writer_on(&app, viewer, &headers) {
        Ok(found) => found,
        Err(response) => return response,
    };
    blocking(move || {
        let id = if id == "current" {
            match actor.session_id() {
                Some(own) => own.to_string(),
                None => {
                    return problem(
                        StatusCode::BAD_REQUEST,
                        "a person's token has no current session: name the session",
                    );
                }
            }
        } else {
            id
        };
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        let ended = db
            .end_session(&actor, &id)
            .and_then(|()| db.record(&actor, "session.end", &id, None))
            .and_then(|()| db.session(&id));
        match ended {
            Ok(session) => Json(SessionView::from(session)).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn projects(State(app): Shared, viewer: Viewer) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let names = docs::projects(&app.home)
            .and_then(|all| Ok(app.reach(&Viewer(Some(actor)))?.readable(all)));
        match names {
            Ok(names) => Json(names).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

#[derive(Serialize)]
struct DocEntry {
    name: String,
    title: String,
    kind: Option<String>,
    status: Option<String>,
    // The tags its `tags:` line names.
    tags: Vec<String>,
    // The SHA-256 of the doc's text, as a read returns it, so a mirror
    // fetches only the docs whose revision changed.
    revision: String,
    // Seconds since the epoch.
    changed_at: i64,
}

#[derive(Serialize)]
struct DocList {
    docs: Vec<DocEntry>,
    // Entries the server could not read, so a short list is never taken
    // for a whole one.
    unreadable: Vec<String>,
}

async fn project_docs(State(app): Shared, viewer: Viewer, Path(project): Path<String>) -> Response {
    list(app, viewer, Some(project)).await
}

async fn user_docs(State(app): Shared, viewer: Viewer) -> Response {
    list(app, viewer, None).await
}

async fn list(app: Arc<App>, viewer: Viewer, project: Option<String>) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    blocking(move || match doc_list(&app, project.as_deref()) {
        Ok(listed) => Json(listed).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

// The server's catalog answers without opening any doc. A project that does
// not exist is still an error, not an empty list.
fn doc_list(app: &App, project: Option<&str>) -> ag_core::Result<DocList> {
    if let Some(project) = project {
        docs::docs_dir_of(&app.home, project)?;
    }
    let scope = scope_of(project);
    let missed = app.missed();
    let catalog = search::Catalog::open(&app.home)?;
    let unread = catalog.scope_unread(scope)?;
    let rows = catalog.scope_rows(scope)?;
    let built_at = catalog.built_at()?;
    let no_row = |folder: &str| {
        rows.iter()
            .all(|r| !folder.ends_with(&format!("/{}", r.name)))
    };
    // A machine deletes its copy of each doc that a list leaves out.
    let mut hides: Vec<&str> = unread
        .iter()
        .filter(|u| u.hides)
        .map(|u| u.why.as_str())
        .collect();
    hides.extend(
        missed
            .iter()
            .filter(|(_, m)| m.project.as_deref() == project && m.at >= built_at)
            .filter(|(folder, _)| no_row(folder))
            .map(|(_, m)| m.why.as_str()),
    );
    if !hides.is_empty() {
        return Err(ag_core::Error::new(format!(
            "the server cannot read some docs here, so it cannot list them all: {}",
            hides.join("; ")
        )));
    }
    let mut docs: Vec<DocEntry> = rows
        .into_iter()
        .map(|r| DocEntry {
            title: r.title,
            kind: Some(r.kind).filter(|k| !k.is_empty()),
            status: Some(r.status).filter(|s| !s.is_empty()),
            tags: r.tags,
            revision: r.revision,
            changed_at: r.changed_at,
            name: r.name,
        })
        .collect();
    docs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(DocList {
        docs,
        unreadable: unread
            .iter()
            .map(|u| super::shown(&app.home, &u.why))
            .collect(),
    })
}

fn scope_of(project: Option<&str>) -> Scope<'_> {
    match project {
        Some(project) => Scope::Project(project),
        None => Scope::User,
    }
}

#[derive(Serialize)]
struct DocText {
    project: Option<String>,
    name: String,
    title: String,
    // The SHA-256 of the text, which a write names to say what it read.
    revision: String,
    text: String,
}

#[derive(Deserialize)]
struct DocPath {
    project: String,
    doc: String,
}

async fn read_project_doc(
    State(app): Shared,
    viewer: Viewer,
    Path(path): Path<DocPath>,
) -> Response {
    read(app, viewer, Some(path.project), path.doc).await
}

async fn read_user_doc(State(app): Shared, viewer: Viewer, Path(doc): Path<String>) -> Response {
    read(app, viewer, None, doc).await
}

async fn read(app: Arc<App>, viewer: Viewer, project: Option<String>, name: String) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    blocking(move || match doc_text(&app, project.as_deref(), &name) {
        Ok(found) => Json(found).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

fn doc_text(app: &App, project: Option<&str>, name: &str) -> ag_core::Result<DocText> {
    let doc =
        docs::find(&app.home, scope_of(project), name).map_err(|e| docs::rules_not_doc(name, e))?;
    let text = docs::read(&doc)?;
    let (project, name) = docs::stored_names(&app.home, &doc);
    Ok(DocText {
        project,
        name,
        title: doc.title(),
        revision: docs::revision(&text),
        text,
    })
}

#[derive(Deserialize)]
struct DocWrite {
    text: String,
    // The revision the writer read, or "new" for a doc that must not be
    // there yet. Left out, the write replaces whatever is there.
    #[serde(default)]
    base: Option<String>,
}

#[derive(Serialize)]
struct DocWritten {
    revision: String,
    created: bool,
    changed: bool,
}

async fn write_project_doc(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(path): Path<DocPath>,
    Json(input): Json<DocWrite>,
) -> Response {
    write(app, viewer, headers, Some(path.project), path.doc, input).await
}

async fn write_user_doc(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(doc): Path<String>,
    Json(input): Json<DocWrite>,
) -> Response {
    write(app, viewer, headers, None, doc, input).await
}

// One write at a time, so two writers who name the same revision cannot
// both pass the check.
pub(super) static WRITE_TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

async fn write(
    app: Arc<App>,
    viewer: Viewer,
    headers: HeaderMap,
    project: Option<String>,
    name: String,
    input: DocWrite,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match put_doc(&app, Viewer(Some(actor)), project.as_deref(), &name, &input) {
            Ok(written) => {
                let status = if written.created {
                    StatusCode::CREATED
                } else {
                    StatusCode::OK
                };
                (status, Json(written)).into_response()
            }
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

// "new" names a doc that must not be there yet; no base writes over
// whatever is there.
fn base_of(base: Option<&str>) -> Base<'_> {
    match base {
        None => Base::Any,
        Some("new") => Base::New,
        Some(revision) => Base::Revision(revision),
    }
}

fn put_doc(
    app: &App,
    viewer: Viewer,
    project: Option<&str>,
    name: &str,
    input: &DocWrite,
) -> ag_core::Result<DocWritten> {
    // A diagram that does not parse is refused before anything is written,
    // so the agent learns it while it still has the text in hand.
    let diagrams = crate::mermaid::check(&input.text);
    if let Some(refused) = crate::mermaid::refusal(name, &diagrams) {
        return Err(ag_core::Error::invalid(refused));
    }
    for why in &diagrams.unchecked {
        eprintln!("ag: {name}: {why}; written without that check");
    }
    let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let mut text = tags::checked_doc_text(app, &viewer, project, name, &input.text)?;
    let base = base_of(input.base.as_deref());
    let mut asks = false;
    let mut withdraws = false;
    let mut before = String::new();
    let mut loaded = Loaded::default();
    match docs::find(&app.home, scope_of(project), name) {
        Ok(doc) => {
            let now = docs::read(&doc)?;
            before = status_of(&now);
            loaded = ag_core::comments::load(&doc.comments_dir())?;
            if by_agent(&viewer) {
                if before == "approved" && status_of(&text) == "awaiting_approval" {
                    asks = doc_requests::asks_anew(&viewer, &doc, &text)?;
                }
                if asks {
                    text = docs::with_state(&text, Some("approved"), None)?;
                }
                docs::check_reopen(name, Some(&now), &text)?;
            } else {
                withdraws = takes_back(&loaded, &now, &text);
                // The round goes first, so a write that `put` refuses must
                // not get that far.
                if withdraws && base.allows(&now) {
                    docs::check_status(name, &text, Some(&now))?;
                    doc_requests::withdraw_text(app, &viewer, project, &doc, "")?;
                }
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let approves =
        !docs::same_value(&before, "approved") && docs::same_value(&status_of(&text), "approved");
    if by_agent(&viewer) && approves && !ag_core::review::approval_covers(&loaded, &text) {
        return Err(no_approval(name));
    }
    let put = docs::put(&app.home, scope_of(project), name, &text, base)?;
    if put.changed {
        let action = if put.created {
            "doc.create"
        } else {
            "doc.write"
        };
        app.wrote(&viewer, action, &put.doc.path);
    }
    if withdraws || !by_agent(&viewer) && goes_back(&text) {
        doc_requests::end_withdrawal(app, &viewer, project, &put.doc)?;
    }
    if asks {
        doc_requests::ask_anew(app, &viewer, project, name)?;
    } else {
        doc_requests::follow_status(app, &viewer, project, &put.doc, &before);
    }
    Ok(DocWritten {
        revision: put.revision,
        created: put.created,
        changed: put.changed,
    })
}

async fn project_doc_files(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(path): Path<DocPath>,
    Json(input): Json<ag_core::remote::PageUpload>,
) -> Response {
    attach(app, viewer, headers, Some(path.project), path.doc, input).await
}

async fn user_doc_files(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(doc): Path<String>,
    Json(input): Json<ag_core::remote::PageUpload>,
) -> Response {
    attach(app, viewer, headers, None, doc, input).await
}

async fn attach(
    app: Arc<App>,
    viewer: Viewer,
    headers: HeaderMap,
    project: Option<String>,
    name: String,
    input: ag_core::remote::PageUpload,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let attached = input.files().and_then(|files| {
            attach_doc_files(&app, Viewer(Some(actor)), project.as_deref(), &name, &files)
        });
        match attached {
            Ok(written) => Json(written).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

// Puts files into a doc's folder beside its text, such as the images that
// its text links, for an agent whose files are on another machine. The
// answer gives each file's address on the server.
pub(super) fn attach_doc_files(
    app: &App,
    viewer: Viewer,
    project: Option<&str>,
    name: &str,
    files: &[docs::AttachFile],
) -> ag_core::Result<ag_core::remote::DocFilesWritten> {
    let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let scope = scope_of(project);
    let attached = docs::attach(&app.home, scope, name, files)?;
    if attached.files.iter().any(|f| f.changed) {
        app.wrote(&viewer, "doc.attach", attached.doc.dir());
    }
    let page = format!("{}/{}", scope.web_path(), attached.doc.name);
    Ok(ag_core::remote::DocFilesWritten {
        files: attached
            .files
            .into_iter()
            .map(|f| ag_core::remote::DocFileWritten {
                url: format!("{page}/{}/{}", docs::FILES, super::docs::href_path(&f.path)),
                path: f.path,
                bytes: f.bytes,
                changed: f.changed,
            })
            .collect(),
    })
}

#[derive(Deserialize)]
pub(super) struct StateWrite {
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    work: Option<String>,
}

#[derive(Serialize)]
pub(super) struct StateWritten {
    status: String,
    work: String,
    revision: String,
    changed: bool,
}

async fn project_doc_state(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(path): Path<DocPath>,
    Json(input): Json<StateWrite>,
) -> Response {
    state_write(app, viewer, headers, Some(path.project), path.doc, input).await
}

async fn user_doc_state(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(doc): Path<String>,
    Json(input): Json<StateWrite>,
) -> Response {
    state_write(app, viewer, headers, None, doc, input).await
}

async fn state_write(
    app: Arc<App>,
    viewer: Viewer,
    headers: HeaderMap,
    project: Option<String>,
    name: String,
    input: StateWrite,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        match set_doc_state(
            &app,
            Viewer(Some(actor)),
            project.as_deref(),
            &name,
            input.status.as_deref(),
            input.work.as_deref(),
        ) {
            Ok(written) => Json(written).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

// Whether an agent's session writes, rather than a person with their own
// token. Only a person reopens a doc they approved.
fn by_agent(viewer: &Viewer) -> bool {
    viewer.0.as_ref().is_some_and(|actor| actor.agent.is_some())
}

fn status_of(text: &str) -> String {
    docs::frontmatter(text).remove("status").unwrap_or_default()
}

// Whether this text has a status that no approval of it goes with.
fn goes_back(text: &str) -> bool {
    let status = status_of(text);
    ["", "declined"].contains(&status.as_str()) || docs::BEFORE_DECISION.contains(&&*status)
}

// Whether the owner takes the approval back with this write of the text. The
// approval can outlive its status line, such as on a doc that became
// `superseded`, so the rounds say whether one stands.
fn takes_back(loaded: &Loaded, before: &str, after: &str) -> bool {
    let was = status_of(before);
    was != status_of(after)
        && goes_back(after)
        && (was == "approved" || ag_core::review::approval_stands(loaded))
}

fn no_approval(name: &str) -> ag_core::Error {
    ag_core::Error::permission(format!(
        "{name} has no approval of its text now: only the owner's Approve in the web view makes it approved"
    ))
}

// Sets one doc's `status:`, its `work:` or both, and nothing else. Only the
// owner's Approve in the web view makes a doc approved, so `approved` is
// taken only while an approval of the doc's text now holds. An agent does
// not set an approved doc back to a status from before the decision. The doc's
// diagrams are not checked again: the text around them does not change.
pub(super) fn set_doc_state(
    app: &App,
    viewer: Viewer,
    project: Option<&str>,
    name: &str,
    status: Option<&str>,
    work: Option<&str>,
) -> ag_core::Result<StateWritten> {
    write_state(app, viewer, project, name, status, work, "")
}

// The owner reopens an approved doc: it goes back to `in_discussion`, with a
// round that takes the approval back, so the doc is approved again only by
// a new Approve. `note` is what that round tells the agents. A doc that left
// its review, such as a `superseded` one, stays there without the approval.
pub(super) fn reopen_doc(
    app: &App,
    viewer: Viewer,
    project: Option<&str>,
    name: &str,
    note: &str,
) -> ag_core::Result<StateWritten> {
    let turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let doc =
        docs::find(&app.home, scope_of(project), name).map_err(|e| docs::rules_not_doc(name, e))?;
    if doc.meta.get("status").map(String::as_str) != Some("approved") {
        let stands =
            ag_core::review::approval_stands(&ag_core::comments::load(&doc.comments_dir())?);
        if stands {
            doc_requests::withdraw_text(app, &viewer, project, &doc, note)?;
        }
        // Also the end of a reopen that stopped before it.
        if doc_requests::end_withdrawal(app, &viewer, project, &doc)? || stands {
            return Ok(state_written(&docs::read(&doc)?, false));
        }
        return Err(ag_core::Error::invalid(format!(
            "{name} is not approved: only an approved doc is reopened"
        )));
    }
    drop(turn);
    write_state(
        app,
        viewer,
        project,
        name,
        Some("in_discussion"),
        None,
        note,
    )
}

fn write_state(
    app: &App,
    viewer: Viewer,
    project: Option<&str>,
    name: &str,
    status: Option<&str>,
    work: Option<&str>,
    note: &str,
) -> ag_core::Result<StateWritten> {
    let status = status.map(str::trim).filter(|s| !s.is_empty());
    let work = work.map(str::trim).filter(|s| !s.is_empty());
    let scope = scope_of(project);
    let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let doc = docs::find(&app.home, scope, name).map_err(|e| docs::rules_not_doc(name, e))?;
    let text = docs::read(&doc)?;
    let before = status_of(&text);
    let asks = by_agent(&viewer)
        && before == "approved"
        && status == Some("awaiting_approval")
        && doc_requests::asks_anew(&viewer, &doc, &text)?;
    // The question is the request, and the status line stays.
    let status = status.filter(|_| !asks);
    let updated = if asks && work.is_none() {
        text.clone()
    } else {
        docs::with_state(&text, status, work)?
    };
    if by_agent(&viewer) {
        docs::check_reopen(name, Some(&text), &updated)?;
    }
    let loaded = ag_core::comments::load(&doc.comments_dir())?;
    if status == Some("approved")
        && before != "approved"
        && !ag_core::review::approval_holds(&doc, &loaded)
    {
        return Err(no_approval(name));
    }
    let by_person = !by_agent(&viewer);
    if by_person && takes_back(&loaded, &text, &updated) {
        doc_requests::withdraw_text(app, &viewer, project, &doc, note)?;
    }
    let revision = docs::revision(&text);
    let put = docs::put(&app.home, scope, name, &updated, Base::Revision(&revision))?;
    if put.changed {
        app.wrote(&viewer, "doc.state", &put.doc.path);
    }
    if by_person && status.is_some() && goes_back(&updated) {
        doc_requests::end_withdrawal(app, &viewer, project, &put.doc)?;
    }
    if asks {
        doc_requests::ask_anew(app, &viewer, project, name)?;
    } else {
        doc_requests::follow_status(app, &viewer, project, &put.doc, &before);
    }
    Ok(state_written(&updated, put.changed))
}

fn state_written(text: &str, changed: bool) -> StateWritten {
    let meta = docs::frontmatter(text);
    let field = |k: &str| meta.get(k).cloned().unwrap_or_default();
    StateWritten {
        status: field("status"),
        work: field("work"),
        revision: docs::revision(text),
        changed,
    }
}

#[derive(Deserialize)]
struct SearchQuery {
    // The words to find; a `#name` in them keeps only the docs tagged so.
    #[serde(default)]
    q: String,
    // Tags every hit carries, apart from the words: `macos,rust`.
    #[serde(default)]
    tags: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    kind: Option<String>,
    // Retired with the field. An older ag still sends it.
    #[serde(default)]
    disposition: Option<String>,
    // Finished docs too.
    #[serde(default)]
    all: bool,
}

#[derive(Serialize)]
struct Found {
    project: Option<String>,
    name: String,
    title: String,
    kind: String,
    status: String,
    url: String,
    // The doc's words around the match, with each matched word in [ and ].
    snippet: String,
    // The doc's tags, as its `tags:` line names them.
    tags: Vec<String>,
}

async fn find(State(app): Shared, viewer: Viewer, Query(query): Query<SearchQuery>) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || match found(&app, &Viewer(Some(actor)), &query) {
        Ok(hits) => Json(hits).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

fn found(app: &App, viewer: &Viewer, query: &SearchQuery) -> ag_core::Result<Vec<Found>> {
    if query.disposition.is_some() {
        return Err(ag_core::Error::invalid(crate::NO_DISPOSITION));
    }
    let tags: Vec<String> = query
        .tags
        .iter()
        .flat_map(|list| list.split(','))
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| t.trim_start_matches('#').to_string())
        .collect();
    let filter = search::Filter {
        kind: query.kind.clone(),
        all: query.all,
        hidden: app.reach(viewer)?.hidden(),
        tags,
    };
    let limit = query.limit.unwrap_or(20).clamp(1, SEARCH_LIMIT);
    let hits = app.search(&query.q, limit, &filter)?;
    Ok(hits
        .into_iter()
        .map(|h| Found {
            snippet: h
                .snippet
                .iter()
                .map(|s| {
                    if s.matched {
                        format!("[{}]", s.text)
                    } else {
                        s.text.clone()
                    }
                })
                .collect(),
            project: h.project,
            name: h.name,
            title: h.title,
            kind: h.kind,
            status: h.status,
            url: h.url,
            tags: h.tags,
        })
        .collect())
}
