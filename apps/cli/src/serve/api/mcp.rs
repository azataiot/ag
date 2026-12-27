// The ag server as an MCP server, over Streamable HTTP at `/mcp`: search,
// docs, comments, review rounds, memory files, skills and the notes a
// person referenced, as tools an agent calls.
//
// An agent's MCP client sends a token as a bearer header. A person's token
// starts an agent session when the client initializes: the session's id
// comes back as the `Mcp-Session-Id`, and later requests that name it act
// as that agent, so every write records "claude, started by Ana, on dev".
// An agent session's own token acts as its agent from the first request.
//
// A request is answered with one JSON message, except a tool call that is
// still running after a second, such as `wait_for_review`, from a client
// that accepts `text/event-stream`: that answer becomes an event stream
// that carries progress notifications while the tool runs, keeps a proxy
// from closing the quiet connection, and ends with the result. The server
// sends no messages of its own, so a GET is refused, as the transport
// allows.

use super::approvals;
use super::feedback;
use super::hub::{self as skill_hub, Outcome};
use super::kit;
use super::memory::{self, MemoryWrite};
use super::review::{self, NewComment, NewReply, Target};
use super::runs;
use super::tasks::{self, NewTask, TaskAction};
use super::{
    DocWrite, SearchQuery, attach_doc_files, doc_list, doc_text, found, put_doc, scope_of,
    set_doc_state, writer,
};
use crate::serve::{App, Shared, Viewer};
use ag_core::memory::files;
use ag_core::server::Actor;
use ag_core::server::db::{
    ApprovalKind, FeedbackVia, Level, NewApproval, NewFeedback, NewRun, NewSession, SecretScope,
};
use axum::Json;
use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

pub(super) const PATH: &str = "/mcp";
const SESSION_HEADER: &str = "mcp-session-id";
const VERSION_HEADER: &str = "mcp-protocol-version";
// Newest first: the server answers a client in the version it asked for
// when it knows it, else in the newest.
const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const DEFAULT_MACHINE: &str = "mcp";
// A tool call that runs longer than this answers as an event stream, when
// the client takes one.
const STREAM_AFTER: Duration = Duration::from_secs(1);
// How often a streamed call reports progress to a client that asked for it,
// and how often a quiet stream sends a comment so no proxy closes it.
const PROGRESS_EVERY: Duration = Duration::from_secs(3);
const KEEP_ALIVE: Duration = Duration::from_secs(15);

pub(super) fn mount(router: Router<Arc<App>>) -> Router<Arc<App>> {
    router.route(PATH, post(handle).get(no_stream).delete(close))
}

async fn no_stream() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [("allow", "POST, DELETE")],
        "this MCP server sends no messages of its own: POST each request, and accept text/event-stream to see a long tool call's progress",
    )
        .into_response()
}

#[derive(Deserialize)]
struct Where {
    // The machine the client runs on, for the agent session it starts:
    // `/mcp?machine=dev`.
    #[serde(default)]
    machine: Option<String>,
}

fn rpc_error(id: &Value, code: i64, message: impl Into<String>) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.into()}})
}

fn rpc_result(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn answer(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

async fn handle(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Query(place): Query<Where>,
    body: axum::body::Bytes,
) -> Response {
    // A browser that is signed in here cannot reach the tools: they take
    // the token from the Authorization header only.
    let person_or_agent = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let server = app.server.clone();
    if let Some(version) = headers.get(VERSION_HEADER).and_then(|v| v.to_str().ok())
        && !VERSIONS.contains(&version)
    {
        return answer(
            StatusCode::BAD_REQUEST,
            rpc_error(
                &Value::Null,
                -32600,
                format!("unsupported MCP version {version}"),
            ),
        );
    }
    let message: Value = match serde_json::from_slice(&body) {
        Ok(message) => message,
        Err(e) => {
            return answer(
                StatusCode::BAD_REQUEST,
                rpc_error(&Value::Null, -32700, format!("not JSON: {e}")),
            );
        }
    };
    let Some(object) = message.as_object() else {
        return answer(
            StatusCode::BAD_REQUEST,
            rpc_error(
                &Value::Null,
                -32600,
                "send one JSON-RPC message per request",
            ),
        );
    };
    let method = object.get("method").and_then(Value::as_str);
    let Some(id) = object.get("id").cloned() else {
        // A notification, or a response to a request this server never
        // makes: nothing to answer.
        return StatusCode::ACCEPTED.into_response();
    };
    let Some(method) = method else {
        return answer(StatusCode::BAD_REQUEST, rpc_error(&id, -32600, "no method"));
    };
    let params = object.get("params").cloned().unwrap_or(Value::Null);

    if method == "initialize" {
        let asked = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let version = VERSIONS
            .iter()
            .find(|v| **v == asked)
            .copied()
            .unwrap_or(VERSIONS[0]);
        let client = params
            .pointer("/clientInfo/name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let started = if person_or_agent.agent.is_some() {
            Ok((person_or_agent.clone(), None))
        } else {
            let machine = place.machine.unwrap_or_else(|| DEFAULT_MACHINE.to_string());
            let by = person_or_agent.clone();
            let work = server.clone();
            tokio::task::spawn_blocking(move || {
                let db = work.db.lock().unwrap_or_else(|e| e.into_inner());
                let new = NewSession {
                    agent: agent_name(&client),
                    machine,
                    harness_session: None,
                    project: None,
                    ttl: None,
                };
                let (session, _token) = db.start_session(&by, &new)?;
                db.record(&by, "session.start", &session.id, None)?;
                let actor = db
                    .seat_for(&by, &session.id)?
                    .ok_or_else(|| ag_core::Error::new("the new agent session is not there"))?;
                Ok((actor, Some(session.id)))
            })
            .await
            .unwrap_or_else(|e| Err(ag_core::Error::new(e.to_string())))
        };
        let (actor, session) = match started {
            Ok(started) => started,
            Err(e) => {
                return answer(
                    StatusCode::OK,
                    rpc_error(&id, -32603, crate::serve::shown(&app.home, &e.to_string())),
                );
            }
        };
        let result = json!({
            "protocolVersion": version,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "ag", "version": env!("CARGO_PKG_VERSION")},
            "instructions": format!(
                "The ag server holds docs, their review comments and agents' memory files. \
                 You act as {actor}. Read a doc before you write it, and pass the revision \
                 you read as `base`, so a newer edit is never overwritten. A doc without \
                 `project` is the person's own."
            ),
        });
        let mut response = answer(StatusCode::OK, rpc_result(&id, result));
        if let Some(session) = session
            && let Ok(value) = HeaderValue::from_str(&session)
        {
            response.headers_mut().insert(SESSION_HEADER, value);
        }
        return response;
    }

    // Every later request acts as the agent of the session it names.
    let actor = match seat(&server, &person_or_agent, &headers).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let result = match method {
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools()})),
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
            let token = params.pointer("/_meta/progressToken").cloned();
            let work = app.clone();
            let mut running =
                tokio::spawn(async move { call(work, actor, &name, arguments).await });
            let joined = if takes_stream(&headers) {
                match tokio::time::timeout(STREAM_AFTER, &mut running).await {
                    Ok(joined) => joined,
                    Err(_still_running) => return stream(app, id, running, token),
                }
            } else {
                running.await
            };
            tool_answer(&app, joined)
        }
        _ => Err((-32601, format!("no method {method}"))),
    };
    answer(StatusCode::OK, reply(&id, result))
}

type Running = tokio::task::JoinHandle<Result<ag_core::Result<Value>, Unknown>>;

// Whether the client takes an event stream as the answer to a POST.
fn takes_stream(headers: &HeaderMap) -> bool {
    headers
        .get_all("accept")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|kind| {
            kind.split(';')
                .next()
                .is_some_and(|k| k.trim().eq_ignore_ascii_case("text/event-stream"))
        })
}

// The result of a tool call, or the JSON-RPC error of a call that named no
// tool or failed to run.
fn tool_answer(
    app: &App,
    joined: Result<Result<ag_core::Result<Value>, Unknown>, tokio::task::JoinError>,
) -> Result<Value, (i64, String)> {
    match joined {
        Ok(Ok(Ok(value))) => Ok(json!({
            "content": [{"type": "text", "text": pretty(&value)}],
            "structuredContent": wrap(value),
            "isError": false,
        })),
        // A tool that ran and failed tells the agent why, so it can
        // read again or fix its call.
        Ok(Ok(Err(e))) => Ok(json!({
            "content": [{"type": "text", "text": crate::serve::shown(&app.home, &e.to_string())}],
            "isError": true,
        })),
        Ok(Err(Unknown(message))) => Err((-32602, message)),
        Err(e) => Err((-32603, e.to_string())),
    }
}

fn reply(id: &Value, answer: Result<Value, (i64, String)>) -> Value {
    match answer {
        Ok(value) => rpc_result(id, value),
        Err((code, message)) => rpc_error(id, code, message),
    }
}

// Answers a tool call that is still running as an event stream: progress
// for a client that sent a progress token, then the result. A client that
// goes away stops the call.
fn stream(app: Arc<App>, id: Value, mut running: Running, token: Option<Value>) -> Response {
    let (send, receive) = tokio::sync::mpsc::channel::<Event>(4);
    tokio::spawn(async move {
        let started = tokio::time::Instant::now();
        let mut ticks = tokio::time::interval_at(started + PROGRESS_EVERY, PROGRESS_EVERY);
        let mut progress = 0u64;
        loop {
            tokio::select! {
                joined = &mut running => {
                    let message = reply(&id, tool_answer(&app, joined));
                    let _ = send.send(Event::default().data(message.to_string())).await;
                    break;
                }
                _ = ticks.tick() => {
                    if send.is_closed() {
                        running.abort();
                        break;
                    }
                    let Some(token) = &token else { continue };
                    progress += 1;
                    let note = json!({
                        "jsonrpc": "2.0",
                        "method": "notifications/progress",
                        "params": {
                            "progressToken": token,
                            "progress": progress,
                            "message": format!("still running after {}s", started.elapsed().as_secs()),
                        },
                    });
                    if send.send(Event::default().data(note.to_string())).await.is_err() {
                        running.abort();
                        break;
                    }
                }
            }
        }
    });
    let events = futures_util::stream::unfold(receive, |mut receive| async move {
        receive
            .recv()
            .await
            .map(|event| (Ok::<_, std::convert::Infallible>(event), receive))
    });
    Sse::new(events)
        .keep_alive(KeepAlive::new().interval(KEEP_ALIVE))
        .into_response()
}

// The actor of a request after `initialize`. A person's request that names
// a session acts as its agent; a session that ended or expired is not
// found, which tells the client to initialize again.
async fn seat(
    server: &Arc<crate::serve::identity::ServerMode>,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<Actor, Response> {
    let named = headers
        .get(SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let Some(session) = named else {
        return Ok(actor.clone());
    };
    if actor.agent.is_some() {
        return Ok(actor.clone());
    }
    let (work, by) = (server.clone(), actor.clone());
    let found = tokio::task::spawn_blocking(move || {
        let db = work.db.lock().unwrap_or_else(|e| e.into_inner());
        db.seat_for(&by, &session)
    })
    .await;
    match found {
        Ok(Ok(Some(agent))) => Ok(agent),
        Ok(Ok(None)) => Err(answer(
            StatusCode::NOT_FOUND,
            rpc_error(
                &Value::Null,
                -32001,
                "this MCP session ended: initialize again",
            ),
        )),
        Ok(Err(e)) => Err(answer(
            StatusCode::INTERNAL_SERVER_ERROR,
            rpc_error(&Value::Null, -32603, e.to_string()),
        )),
        Err(e) => Err(answer(
            StatusCode::INTERNAL_SERVER_ERROR,
            rpc_error(&Value::Null, -32603, e.to_string()),
        )),
    }
}

// A client ends its session: the agent session's token is revoked.
async fn close(State(app): Shared, viewer: Viewer, headers: HeaderMap) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let server = app.server.clone();
    let Some(session) = headers
        .get(SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let ended = tokio::task::spawn_blocking(move || {
        let db = server.db.lock().unwrap_or_else(|e| e.into_inner());
        db.end_session(&actor, &session)?;
        db.record(&actor, "session.end", &session, None)
    })
    .await;
    match ended {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) if e.kind() == ag_core::ErrorKind::Permission => {
            StatusCode::FORBIDDEN.into_response()
        }
        Ok(Err(e)) if e.kind() == ag_core::ErrorKind::NotFound => {
            StatusCode::NOT_FOUND.into_response()
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

// The agent an MCP client is, from the name it gives: the names `ag`
// detects for a shell, else a name made from the client's own.
fn agent_name(client: &str) -> String {
    let lower = client.to_ascii_lowercase();
    for (sign, name) in [
        ("claude", "claude"),
        ("codex", "codex"),
        ("grok", "grok"),
        ("antigravity", "agy"),
    ] {
        if lower.contains(sign) {
            return name.to_string();
        }
    }
    let made: String = lower
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .trim_matches('-')
        .chars()
        .take(20)
        .collect();
    let made = made.trim_end_matches('-').to_string();
    if ag_core::server::actor::check_agent_name(&made).is_ok() {
        made
    } else {
        "mcp".to_string()
    }
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

// Structured content is an object: a list comes back under `items`.
fn wrap(value: Value) -> Value {
    if value.is_object() {
        value
    } else {
        json!({ "items": value })
    }
}

struct Unknown(String);

#[derive(Deserialize)]
struct Args {
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    doc: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    all: bool,
    #[serde(default)]
    text: Option<String>,
    // A file's bytes in standard base64.
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    quote: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    round: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    work: Option<String>,
    #[serde(default)]
    wait: Option<u64>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    task: Option<i64>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    machine: Option<String>,
    #[serde(default)]
    run: Option<i64>,
    #[serde(default)]
    from: Option<i64>,
    #[serde(default)]
    subject: Option<String>,
    #[serde(default)]
    details: Option<String>,
    #[serde(default)]
    approval: Option<i64>,
    #[serde(default)]
    env: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    files: Option<Vec<ag_core::kit::SkillFile>>,
    #[serde(default)]
    installed: Option<bool>,
    #[serde(default)]
    commit: Option<String>,
    #[serde(default)]
    about: Option<String>,
    #[serde(default)]
    expires: Option<String>,
    #[serde(default)]
    expires_in: Option<String>,
    #[serde(default)]
    never: bool,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    add: Vec<String>,
    #[serde(default)]
    remove: Vec<String>,
    #[serde(default)]
    sheet: Option<String>,
    #[serde(default)]
    page: Option<String>,
    #[serde(default)]
    paths: Option<Vec<String>>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    why: Option<String>,
}

fn need<T>(value: Option<T>, name: &str) -> ag_core::Result<T> {
    value.ok_or_else(|| ag_core::Error::invalid(format!("this tool needs `{name}`")))
}

fn to_value<T: serde::Serialize>(value: T) -> ag_core::Result<Value> {
    serde_json::to_value(value).map_err(|e| ag_core::Error::new(e.to_string()))
}

async fn call(
    app: Arc<App>,
    actor: Actor,
    name: &str,
    arguments: Value,
) -> Result<ag_core::Result<Value>, Unknown> {
    if super::mail::mcp::has(name) {
        return Ok(super::mail::mcp::call(app, actor, name, arguments).await);
    }
    if !TOOLS.iter().any(|t| t.0 == name) {
        return Err(Unknown(format!("no tool {name}")));
    }
    let args: Args = match serde_json::from_value(arguments) {
        Ok(args) => args,
        Err(e) => return Ok(Err(ag_core::Error::invalid(format!("bad arguments: {e}")))),
    };
    // A tool on one project needs access to it: reading for a read-only
    // tool, writing for the rest.
    if let Some(project) = args.project.clone() {
        // Feedback only names the project it came from: reading it is
        // enough to send some.
        let read_only = TOOLS.iter().any(|t| t.0 == name && t.2) || name == "send_feedback";
        let need = if read_only { Level::Read } else { Level::Write };
        let (work, who) = (app.clone(), actor.clone());
        let checked = tokio::task::spawn_blocking(move || {
            let reach = work.reach(&Viewer(Some(who.clone())))?;
            if reach.can(&project, need) {
                return Ok(());
            }
            Err(ag_core::Error::permission(match need {
                Level::Read => format!("{} may not read the project {project}", who.person),
                Level::Write => format!("{} may not write in the project {project}", who.person),
            }))
        })
        .await
        .unwrap_or_else(|e| Err(ag_core::Error::new(e.to_string())));
        if let Err(e) = checked {
            return Ok(Err(e));
        }
    }
    // Asking for a yes, and reading one, wait for the person's answer
    // without holding the database.
    if name == "request_approval" || name == "read_approval" {
        return Ok(approval_call(app, actor, name, args).await);
    }
    if name == "wait_for_review" {
        let target = match need(args.doc, "doc") {
            Ok(doc) => Arc::new(Target {
                project: args.project,
                doc,
            }),
            Err(e) => return Ok(Err(e)),
        };
        return Ok(
            review::wait_for(app, actor, target, args.wait.unwrap_or(30))
                .await
                .and_then(to_value),
        );
    }
    let name = name.to_string();
    let ran = tokio::task::spawn_blocking(move || run(&app, actor, &name, args)).await;
    Ok(ran.unwrap_or_else(|e| Err(ag_core::Error::new(e.to_string()))))
}

async fn approval_call(
    app: Arc<App>,
    actor: Actor,
    name: &str,
    args: Args,
) -> ag_core::Result<Value> {
    let project = match args.project.clone() {
        None if name == "read_approval" => approvals::OWN.to_string(),
        named => need(named, "project")?,
    };
    let wait = Duration::from_secs(args.wait.unwrap_or(30).min(approvals::MAX_WAIT));
    let id = if name == "request_approval" {
        let ask = NewApproval {
            kind: Some(ApprovalKind::parse(&need(args.kind, "kind")?)?),
            subject: need(args.subject, "subject")?,
            details: args.details.unwrap_or_default(),
            ttl: None,
            consume: false,
        };
        let (work, project, asker) = (app.clone(), project.clone(), actor.clone());
        let asked = tokio::task::spawn_blocking(move || {
            approvals::with_db(&work, |db| db.ask_approval(&asker, &project, &ask))
        })
        .await
        .map_err(|e| ag_core::Error::new(e.to_string()))??;
        asked.id
    } else {
        need(args.approval, "approval")?
    };
    to_value(approvals::wait_for(&app, Some(&actor), &project, id, wait).await?)
}

fn run(app: &App, actor: Actor, name: &str, args: Args) -> ag_core::Result<Value> {
    let project = args.project.as_deref();
    let target = || -> ag_core::Result<Target> {
        Ok(Target {
            project: args.project.clone(),
            doc: need(args.doc.clone(), "doc")?,
        })
    };
    match name {
        "whoami" => Ok(json!({
            "person": actor.person,
            "agent": actor.agent.as_ref().map(|seat| seat.name.clone()),
            "machine": actor.agent.as_ref().map(|seat| seat.machine.clone()),
            "actor": actor.to_string(),
            "author": actor.comment_author(),
        })),
        "list_projects" => to_value(
            app.reach(&Viewer(Some(actor.clone())))?
                .readable(ag_core::docs::projects(&app.home)?),
        ),
        "search" => to_value(found(
            app,
            &Viewer(Some(actor.clone())),
            &SearchQuery {
                q: match (args.query, &args.tags) {
                    (Some(q), _) => q,
                    (None, Some(tags)) if !tags.is_empty() => String::new(),
                    (None, _) => need(None, "query")?,
                },
                tags: args.tags.map(|tags| tags.join(",")),
                limit: args.limit,
                kind: args.kind,
                disposition: None,
                all: args.all,
            },
        )?),
        "list_docs" => {
            let mut listed = doc_list(app, project)?;
            let wanted = super::tags::filter_tags(app, args.tags.as_deref().unwrap_or_default())?;
            if !wanted.is_empty() {
                let carried = |tags: &[String]| super::tags::filter_tags(app, tags);
                let mut kept = Vec::new();
                for doc in listed.docs {
                    let has = carried(&doc.tags)?;
                    if wanted.iter().all(|t| has.contains(t)) {
                        kept.push(doc);
                    }
                }
                listed.docs = kept;
            }
            to_value(listed)
        }
        "read_doc" => to_value(doc_text(app, project, &need(args.doc, "doc")?)?),
        "write_doc" => to_value(put_doc(
            app,
            Viewer(Some(actor)),
            project,
            &need(args.doc, "doc")?,
            &DocWrite {
                text: need(args.text, "text")?,
                base: args.base,
            },
        )?),
        "attach_doc_file" => {
            use base64::Engine;
            let path = need(args.path, "path")?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(need(args.content, "content")?.trim().as_bytes())
                .map_err(|e| {
                    ag_core::Error::invalid(format!("`content` is not standard base64: {e}"))
                })?;
            to_value(attach_doc_files(
                app,
                Viewer(Some(actor)),
                project,
                &need(args.doc, "doc")?,
                &[ag_core::docs::AttachFile { path, bytes }],
            )?)
        }
        "set_doc_status" => to_value(set_doc_state(
            app,
            Viewer(Some(actor)),
            project,
            &need(args.doc, "doc")?,
            args.status.as_deref(),
            args.work.as_deref(),
        )?),
        "request_doc_approval" => to_value(super::doc_requests::ask(
            app,
            &actor,
            project,
            &need(args.doc, "doc")?,
            &ag_core::remote::DocAsk {
                files: args.paths.unwrap_or_default(),
                label: args.label,
                why: args.why.unwrap_or_default(),
            },
        )?),
        "read_rules" => to_value(kit::rules_of(app, project)?),
        "write_rules" => skill_outcome(kit::put_rules(
            app,
            &actor,
            project,
            &need(args.text, "text")?,
            args.base.as_deref(),
        )?),
        "list_comments" => to_value(review::comments_of(app, &target()?)?),
        "add_comment" => to_value(review::add_comment(
            app,
            actor,
            &target()?,
            NewComment {
                id: None,
                quote: args.quote.unwrap_or_default(),
                body: need(args.body, "body")?,
            },
        )?),
        "reply_comment" => to_value(review::reply_to(
            app,
            actor,
            &target()?,
            need(args.id, "id")?,
            &NewReply {
                status: need(args.status, "status")?,
                body: args.body.unwrap_or_default(),
            },
        )?),
        "finish_review" => to_value(review::answer(
            app,
            actor,
            &target()?,
            args.round.as_deref(),
        )?),
        "read_memory" => match args.path {
            Some(path) => to_value(files::read(&app.home, scope_of(project), &path)?),
            None => to_value(files::list(&app.home, scope_of(project))?),
        },
        "write_memory" => to_value(memory::put(
            app,
            Viewer(Some(actor)),
            project,
            &need(args.path, "path")?,
            &MemoryWrite {
                text: need(args.text, "text")?,
                base: args.base,
            },
        )?),
        "read_note" => to_value(super::notes::granted_note(
            app,
            &actor,
            &need(args.name, "name")?,
        )?),
        "list_notes" => to_value(json!({
            "notes": super::notes::granted_rows(app, &actor, &[])?,
        })),
        "propose_note_revision" => to_value(super::note_proposals::propose(
            app,
            &actor,
            &need(args.name, "name")?,
            &ag_core::remote::NewNoteProposal {
                project: need(args.project.clone(), "project")?,
                text: need(args.text, "text")?,
                base: Some(need(args.base, "base")?),
                reason: need(args.reason, "reason")?,
            },
        )?),
        "propose_note" => to_value(super::note_proposals::propose(
            app,
            &actor,
            &need(args.name, "name")?,
            &ag_core::remote::NewNoteProposal {
                project: need(args.project.clone(), "project")?,
                text: need(args.text, "text")?,
                base: None,
                reason: need(args.reason, "reason")?,
            },
        )?),
        "list_tasks" => {
            let mut found = tasks::list(app, &Viewer(Some(actor)), project, args.state.as_deref())?;
            let wanted = super::tags::filter_tags(app, args.tags.as_deref().unwrap_or_default())?;
            found.retain(|t| wanted.iter().all(|w| t.tags.contains(w)));
            to_value(found)
        }
        "add_task" => to_value(tasks::add(
            app,
            &actor,
            &need(args.project.clone(), "project")?,
            &NewTask {
                title: need(args.title, "title")?,
                body: args.body.unwrap_or_default(),
                tags: args.tags.unwrap_or_default(),
            },
        )?),
        "list_tags" => to_value(json!({
            "tags": super::tags::list_tags(app, &Viewer(Some(actor.clone())))?,
            "proposals": super::tags::proposals(app)?,
        })),
        "propose_tag" => to_value(super::tags::propose(
            app,
            &actor,
            &need(args.project.clone(), "project")?,
            &need(args.name, "name")?,
            &need(args.reason, "reason")?,
        )?),
        "tag_item" => {
            let change = super::tags::TagChange {
                tags: args.tags,
                add: args.add,
                remove: args.remove,
            };
            let sheet_or_page = match (args.sheet, args.page) {
                (Some(sheet), None) => Some(("sheet", sheet)),
                (None, Some(page)) => Some(("page", page)),
                (None, None) => None,
                _ => {
                    return Err(ag_core::Error::invalid(
                        "tag_item takes a `doc`, a `task`, a `sheet` or a `page`, one of them",
                    ));
                }
            };
            match (args.doc, args.task) {
                (None, None) if sheet_or_page.is_some() => {
                    let (kind, name) = sheet_or_page.unwrap_or_default();
                    to_value(super::tags::tag_item(
                        app,
                        &actor,
                        &need(args.project.clone(), "project")?,
                        kind,
                        &name,
                        &change,
                    )?)
                }
                (Some(doc), None) if sheet_or_page.is_none() => to_value(super::tags::tag_doc(
                    app,
                    &Viewer(Some(actor)),
                    project,
                    &doc,
                    &change,
                )?),
                (None, Some(task)) if sheet_or_page.is_none() => to_value(super::tags::tag_task(
                    app,
                    &actor,
                    &need(args.project.clone(), "project")?,
                    task,
                    &change,
                )?),
                _ => Err(ag_core::Error::invalid(
                    "tag_item takes a `doc`, a `task`, a `sheet` or a `page`, one of them",
                )),
            }
        }
        "claim_task" | "release_task" | "hand_off_task" | "finish_task" | "reopen_task" => {
            let action = match name {
                "claim_task" => "claim",
                "release_task" => "release",
                "hand_off_task" => "hand",
                "reopen_task" => "reopen",
                _ => "done",
            };
            to_value(tasks::act(
                app,
                &actor,
                &need(args.project.clone(), "project")?,
                need(args.task, "task")?,
                action,
                &TaskAction {
                    to: args.to,
                    note: args.note,
                },
            )?)
        }
        "list_runs" => to_value(runs::list(
            app,
            &Viewer(Some(actor)),
            project,
            args.state.as_deref(),
        )?),
        "start_run" => to_value(runs::with_db(app, |db| {
            db.start_run(
                &actor,
                &NewRun {
                    project: need(args.project.clone(), "project")?,
                    prompt: args.prompt,
                    task: args.task,
                    harness: args.agent,
                    machine: args.machine,
                },
            )
        })?),
        "read_run" => {
            let id = need(args.run, "run")?;
            let run = runs::one(app, &actor, id)?;
            // The output shows only to the run's person and their agents.
            let log = runs::with_db(app, |db| db.run_log(&actor, id, args.from.unwrap_or(0))).ok();
            Ok(json!({"run": to_value(run)?, "log": to_value(log)?}))
        }
        "stop_run" => {
            let id = need(args.run, "run")?;
            to_value(runs::with_db(app, |db| db.stop_run(&actor, id))?)
        }
        "send_feedback" => to_value(feedback::send(
            app,
            &actor,
            &NewFeedback {
                kind: args.kind,
                title: need(args.title, "title")?,
                body: args.body.unwrap_or_default(),
                about: args.about.unwrap_or_default(),
                project: args.project.clone(),
                version: env!("CARGO_PKG_VERSION").to_string(),
            },
            FeedbackVia::Mcp,
        )?),
        "list_feedback" => to_value(feedback::list(
            app,
            &Viewer(Some(actor)),
            &feedback::ListQuery {
                state: args.state,
                kind: args.kind,
                project: args.project.clone(),
            },
        )?),
        "list_approvals" => to_value(approvals::list(
            app,
            &Viewer(Some(actor)),
            project,
            args.state.as_deref(),
        )?),
        "list_secrets" => {
            let scope = match &project {
                Some(p) => SecretScope::project(p)?,
                None => SecretScope::person(&actor.person)?,
            };
            let listed = approvals::with_db(app, |db| {
                db.list_secrets(&actor, &scope, args.env.as_deref())
            })?;
            let now = ag_core::server::db::now();
            let rows = crate::serve::vault_pages::secret_rows(&listed.versions, now);
            Ok(json!({
                "scope": listed.scope,
                "secrets": rows.iter().map(|r| json!({
                    "env": r.env,
                    "name": r.name,
                    "state": r.badge.label,
                    "versions": r.versions,
                    "by": r.by,
                    "expires_at": r.expiry.as_ref().map(|e| ag_core::secrets::expiry::iso(e.at)),
                    "expiry": r.expiry.as_ref().map(|e| e.state.as_str()),
                })).collect::<Vec<_>>(),
            }))
        }
        "set_secret_expiry" => {
            let scope = match &project {
                Some(p) => SecretScope::project(p)?,
                None => SecretScope::person(&actor.person)?,
            };
            let env = match (&project, args.env) {
                (_, Some(env)) => env,
                (Some(_), None) => ag_core::secrets::store::BASE.to_string(),
                (None, None) => ag_core::server::db::GLOBAL.to_string(),
            };
            let change = ag_core::server::db::ExpiryChange {
                version: None,
                expiry: ag_core::secrets::expiry::ExpiryInput {
                    expires_at: None,
                    expires: args.expires,
                    expires_in: args.expires_in,
                    never: args.never,
                },
            };
            let name = need(args.name, "name")?;
            let set = approvals::with_db(app, |db| {
                db.set_secret_expiry(&actor, &scope, &env, &name, &change)
            })?;
            Ok(json!({
                "env": set.env,
                "name": set.name,
                "version": set.version,
                "expires_at": set.expires_at.map(ag_core::secrets::expiry::iso),
                "expiry": set.expires_at.map(|at| {
                    ag_core::secrets::expiry::State::of(at, ag_core::server::db::now()).as_str()
                }),
            }))
        }
        "list_skills" => {
            let scope = scope_of(project);
            skill_hub::known(app, scope)?;
            to_value(ag_core::hub::read_index(&app.home, scope)?)
        }
        "read_skill" => {
            let scope = scope_of(project);
            skill_hub::known(app, scope)?;
            let name = need(args.name, "name")?;
            match args.commit {
                Some(commit) => to_value(ag_core::hub::skill_at(&app.home, scope, &name, &commit)?),
                None => to_value(ag_core::hub::read_skill(&app.home, scope, &name)?),
            }
        }
        "skill_history" => {
            let scope = scope_of(project);
            skill_hub::known(app, scope)?;
            let limit = args.limit.unwrap_or(50).clamp(1, 100);
            to_value(ag_core::hub::history(
                &app.home,
                scope,
                &need(args.name, "name")?,
                limit,
            )?)
        }
        "write_skill" => {
            let name = need(args.name, "name")?;
            let files = match (args.files, args.text) {
                (Some(files), None) => files,
                (None, Some(text)) => {
                    with_skill_md(app, project, &name, args.base.as_deref(), text)?
                }
                _ => {
                    return Err(ag_core::Error::invalid(
                        "pass `files` for the whole skill, or `text` for its SKILL.md alone",
                    ));
                }
            };
            skill_outcome(skill_hub::put_skill(
                app,
                &actor,
                project,
                &name,
                &files,
                Some(&need(args.base, "base")?),
            )?)
        }
        "delete_skill" => skill_outcome(skill_hub::remove_skill(
            app,
            &actor,
            project,
            &need(args.name, "name")?,
            Some(&need(args.base, "base")?),
        )?),
        "install_skill" => skill_outcome(skill_hub::set_install(
            app,
            &actor,
            project,
            &need(args.name, "name")?,
            args.installed.unwrap_or(true),
        )?),
        other => Err(ag_core::Error::invalid(format!("no tool {other}"))),
    }
}

// A new SKILL.md, with the skill's other files as they are: what an agent
// most often changes, without sending every file back.
fn with_skill_md(
    app: &App,
    project: Option<&str>,
    name: &str,
    base: Option<&str>,
    text: String,
) -> ag_core::Result<Vec<ag_core::kit::SkillFile>> {
    let mut files = match base {
        Some("new") | None => Vec::new(),
        Some(_) => ag_core::hub::read_skill(&app.home, scope_of(project), name)?.files,
    };
    files.retain(|f| f.path != "SKILL.md");
    files.insert(
        0,
        ag_core::kit::SkillFile {
            path: "SKILL.md".to_string(),
            text,
            executable: false,
        },
    );
    Ok(files)
}

// A write that waits for a person's yes is no failure: the agent learns
// which question to follow with read_approval, and sends the same write
// again once it is approved.
fn skill_outcome<T: serde::Serialize>(outcome: Outcome<T>) -> ag_core::Result<Value> {
    match outcome {
        Outcome::Done(done) => {
            let mut value = to_value(done)?;
            if let Some(object) = value.as_object_mut() {
                object.insert("state".to_string(), json!("done"));
                Ok(value)
            } else {
                Ok(json!({ "state": "done" }))
            }
        }
        Outcome::Waiting(approval) => Ok(json!({
            "state": "waiting",
            "message": skill_hub::waiting_message(&approval),
            "approval": to_value(*approval)?,
        })),
    }
}

// name, description, read only, properties, required
type Tool = (
    &'static str,
    &'static str,
    bool,
    &'static str,
    &'static [&'static str],
);

const TAG_FILTER: &str = r#""tags": {"type": "array", "items": {"type": "string"}, "description": "Keep only what carries every one of these tags, as list_tags gives them; an alias finds its tag."}"#;
const PROJECT: &str = r#""project": {"type": "string", "description": "The project's name. Leave it out for the person's own docs or memory."}"#;
const DOC: &str = r#""doc": {"type": "string", "description": "The doc's name, as list_docs or search gives it."}"#;

const TOOLS: [Tool; 49] = [
    (
        "whoami",
        "Who this connection acts as: the person, and the agent and machine when it is an agent session.",
        true,
        "",
        &[],
    ),
    (
        "list_projects",
        "The projects on the ag server.",
        true,
        "",
        &[],
    ),
    (
        "search",
        "Search every doc's words. A #name in the query, or a name in tags, keeps only the docs with that tag; several tags must all match. Each hit has its project, name, title, tags and a snippet with matched words in [ and ].",
        true,
        r#""query": {"type": "string", "description": "Words to find, and #tags to filter by, such as dock #macos."}, "tags": {"type": "array", "items": {"type": "string"}, "description": "Tags every hit carries, as list_tags gives them."}, "limit": {"type": "integer", "minimum": 1, "maximum": 50}, "kind": {"type": "string", "description": "Only docs of this type, such as plan or research."}, "all": {"type": "boolean", "description": "Finished docs too."}"#,
        &[],
    ),
    (
        "list_docs",
        "The docs of a project, or the person's own, with their titles, kinds, statuses and tags. `tags` keeps only the docs that carry every one of them.",
        true,
        r#"PROJECT, TAG_FILTER"#,
        &[],
    ),
    (
        "read_doc",
        "A doc's whole markdown text and its revision. Pass the revision as `base` when you write the doc.",
        true,
        "PROJECT, DOC",
        &["doc"],
    ),
    (
        "write_doc",
        "Write a doc's whole markdown text. Pass `base`: the revision you read, or \"new\" for a doc that must not exist yet. A doc that changed since you read it is refused: read it again and merge. A mermaid diagram that does not parse is refused too, with its line and the parser's error: fix it and write again. A frontmatter `type:`, what the doc is, must be one of plan, chain, research, report, reference, runbook, domain, system, note or viewer-feedback. A frontmatter `status:`, where the doc stands, must be one of draft, in_discussion, awaiting_approval, approved, declined or superseded; keep any other text under `_status:`. A frontmatter `work:`, where the work it describes stands, must be one of none, todo, in_progress, in_review, done or dropped.",
        false,
        r#"PROJECT, DOC, "text": {"type": "string"}, "base": {"type": "string"}"#,
        &["doc", "text"],
    ),
    (
        "attach_doc_file",
        "Put one file into a doc's folder beside its text, such as an image the text links: `![map](maps/o1.png)` in the doc shows the file attached at path `maps/o1.png`. Write the doc first. `content` is the file's bytes in standard base64; one call takes about 1.4 MB of file, and `ag docs attach` takes larger files and whole folders. A file at the same path is replaced. The answer gives the file's address on the server.",
        false,
        r#"PROJECT, DOC, "path": {"type": "string", "description": "The file's path in the doc's folder, such as maps/o1.png: letters, digits, `.`, `_` and `-` between `/`. Not index.md, comments/ or provenance/."}, "content": {"type": "string", "description": "The file's bytes in standard base64."}"#,
        &["doc", "path", "content"],
    ),
    (
        "set_doc_status",
        "Set where a doc stands, `status`, where its work stands, `work`, or both, and change nothing else. Status: in_discussion while agents still shape the doc, awaiting_approval when it is ready for the owner's decision; only the owner's Approve makes a doc approved. Building or finishing an approved doc is not a status: keep it approved and set work. An approved doc is never set back to draft, in_discussion or awaiting_approval: that is refused, and only the owner reopens it, which takes the approval back; declined and superseded stay open. A project's own chain of states maps onto the two: proposed is awaiting_approval, accepted is approved, implementing is work in_progress, done is work done. Work: in_progress when the work starts, in_review while it waits on a review such as a pull request, done when it has landed, such as when the pull request merged; none for a doc with nothing to build.",
        false,
        r#"PROJECT, DOC, "status": {"type": "string", "enum": ["draft", "in_discussion", "awaiting_approval", "approved", "declined", "superseded"]}, "work": {"type": "string", "enum": ["none", "todo", "in_progress", "in_review", "done", "dropped"]}"#,
        &["doc"],
    ),
    (
        "request_doc_approval",
        "Ask a person to approve one thing in a doc: the doc's own text, or files beside it such as a spec or a decision record. Ask one question for each thing, when it is ready. The question waits on the doc's page, where the person reads and answers; wait_for_review brings the answer, with every request of the doc and whether its yes `holds`. A yes covers only the files that the request named, as the person read them: a file changed after it needs a new request. Asking again for the same files updates the open question. Never approve it yourself: only a person can.",
        false,
        r#"PROJECT, DOC, "paths": {"type": "array", "items": {"type": "string"}, "description": "The files to approve, as paths in the doc's folder, such as adr/001.md. Leave it out for the doc's own text, index.md."}, "label": {"type": "string", "description": "The thing in the question 'Do you approve this ...?', such as storage decision. Without it, the doc's type or the file's name."}, "why": {"type": "string", "description": "Why you need the yes, in a sentence or two."}"#,
        &["doc"],
    ),
    (
        "read_rules",
        "The rules every agent reads: a project's AGENTS.md, or with no project the global rules. Answers the text and its revision; both are null when there are no rules yet. Pass the revision as `base` when you write them.",
        true,
        r#""project": {"type": "string", "description": "The project whose AGENTS.md it is. Leave it out for the global rules."}"#,
        &[],
    ),
    (
        "write_rules",
        "Write a project's AGENTS.md, or with no project the global rules, whole. Pass `base`: the revision you read, or \"new\" when there are no rules yet. Rules that changed since you read them are refused: read them again and merge. A change to the global rules waits for your person's yes: the answer's state is waiting, with the approval to follow with read_approval; send the same write again once it is approved.",
        false,
        r#""project": {"type": "string", "description": "The project whose AGENTS.md it is. Leave it out for the global rules."}, "text": {"type": "string"}, "base": {"type": "string"}"#,
        &["text"],
    ),
    (
        "list_comments",
        "The review comments of a doc, with every reply and status.",
        true,
        "PROJECT, DOC",
        &["doc"],
    ),
    (
        "add_comment",
        "Comment on a doc, quoting the words the comment is about.",
        false,
        r#"PROJECT, DOC, "body": {"type": "string"}, "quote": {"type": "string", "description": "The words of the doc that the comment is about."}"#,
        &["doc", "body"],
    ),
    (
        "reply_comment",
        "Answer a comment and set its status.",
        false,
        r#"PROJECT, DOC, "id": {"type": "string"}, "status": {"type": "string", "enum": ["open", "addressed", "done", "declined"]}, "body": {"type": "string"}"#,
        &["doc", "id", "status"],
    ),
    (
        "wait_for_review",
        "Wait up to `wait` seconds (at most 60) for the doc's owner to send a review round. Answers state round (answer each thread, then finish_review with the round's id), ended (stop waiting) or waiting (call again), and in `requests` every approval request of the doc with its answer and whether its yes holds.",
        true,
        r#"PROJECT, DOC, "wait": {"type": "integer", "minimum": 0, "maximum": 60}"#,
        &["doc"],
    ),
    (
        "finish_review",
        "Say that a review round is answered, after replying to each of its comments. Pass `round`: the `id` of the round that you read. Without it, the oldest open round is closed, and that can be one that you did not read.",
        false,
        r#"PROJECT, DOC, "round": {"type": "string"}"#,
        &["doc"],
    ),
    (
        "read_memory",
        "Agents' memory files: every markdown file of a project's memory, or of the person's own, or one file by its path.",
        true,
        r#"PROJECT, "path": {"type": "string", "description": "One file, such as claude/plan.md. Leave it out for all."}"#,
        &[],
    ),
    (
        "write_memory",
        "Write one memory file's whole markdown. Pass `base`: the revision you read, or \"new\".",
        false,
        r#"PROJECT, "path": {"type": "string", "description": "Such as codex/notes.md: parts of letters, digits, . _ and -, ending in .md."}, "text": {"type": "string"}, "base": {"type": "string"}"#,
        &["path", "text"],
    ),
    (
        "read_note",
        "One of your person's notes, as it is now: its text, revision, title and source. You may read only the notes your person referenced as [[name]] in a prompt of this session; list_notes names them. A note changes only when your person changes it or accepts a change you proposed with propose_note_revision.",
        true,
        r#""name": {"type": "string", "description": "The note's name, as it was referenced or as list_notes gives it."}"#,
        &["name"],
    ),
    (
        "list_notes",
        "The notes of your person's that this session may read: those they referenced as [[name]] in a prompt of this session, with their titles, sources and tags.",
        true,
        "",
        &[],
    ),
    (
        "propose_note_revision",
        "Propose new text for one of your person's notes that this session may read: the whole new markdown, the revision you read and a one-line reason. You never write a note: the proposal waits in your person's approvals queue, they see it as a diff and accept, edit or decline it, and only then does the note change. Proposing the same note again, while it waits, replaces your proposal.",
        false,
        r#""project": {"type": "string", "description": "The project you work in, where the question waits."}, "name": {"type": "string", "description": "The note's name, as read_note gives it."}, "text": {"type": "string", "description": "The note's whole new markdown, its frontmatter included."}, "base": {"type": "string", "description": "The revision read_note gave you."}, "reason": {"type": "string", "description": "One line: what the change does and why."}"#,
        &["project", "name", "text", "base", "reason"],
    ),
    (
        "propose_note",
        "Propose a new note for your person, such as when they ask you to save a prompt as a note. It waits in their approvals queue until they accept, edit or decline it.",
        false,
        r#""project": {"type": "string", "description": "The project you work in, where the question waits."}, "name": {"type": "string", "description": "1 to 60 lowercase letters, digits and hyphens, such as review-prompt."}, "text": {"type": "string", "description": "The note's markdown; frontmatter may give title, source, source_author, tags and projects."}, "reason": {"type": "string", "description": "One line: why your person wants this note."}"#,
        &["project", "name", "text", "reason"],
    ),
    (
        "list_tasks",
        "The tasks of a project, or of every project you read: who holds each, who it was handed to and its last note. Without `state`, the open and claimed ones. `tags` keeps only the tasks that carry every one of them.",
        true,
        r#""project": {"type": "string", "description": "The project's name. Leave it out for every project."}, "state": {"type": "string", "enum": ["active", "open", "claimed", "done", "all"]}, TAG_FILTER"#,
        &[],
    ),
    (
        "add_task",
        "Add an open task to a project.",
        false,
        r#"TASK_PROJECT, "title": {"type": "string", "description": "One line."}, "body": {"type": "string", "description": "Markdown: what to do, and how to tell it is done."}, "tags": {"type": "array", "items": {"type": "string"}, "description": "Tags in use, as list_tags gives them."}"#,
        &["project", "title"],
    ),
    (
        "list_tags",
        "Every tag, each with what it is for, its state and its aliases, and the proposed tags that wait on a person. Use a tag in use before you propose one.",
        true,
        "",
        &[],
    ),
    (
        "propose_tag",
        "Propose a tag the list lacks, with a one-line reason. A name that is a tag in use, or an alias of one, answers that tag (`existing`): use it. `close` names a tag in use that is close to the name: use it if it fits. A new tag waits on your person's yes in the approvals queue; until then only sessions on its proposal put it on items, and another session that proposes the same name joins the proposal. A declined tag comes off every item.",
        false,
        r#""project": {"type": "string", "description": "The project you work in, where the question waits."}, "name": {"type": "string", "description": "Lowercase letters, digits and hyphens, such as macos-sonoma."}, "reason": {"type": "string", "description": "One line: what the tag is for and why the items need it."}"#,
        &["project", "name", "reason"],
    ),
    (
        "tag_item",
        "Change the tags of a doc, a task, a sheet or a page (name one of them; a task, sheet or page needs its `project`): `add` puts tags on after the ones it has, `remove` takes some off, or `tags` sets them all. An alias is saved as its tag; a name that is no tag is refused with the closest one.",
        false,
        r#"PROJECT, DOC, TASK, "sheet": {"type": "string", "description": "A sheet's name, as ag sheets list gives it."}, "page": {"type": "string", "description": "A page's name."}, "add": {"type": "array", "items": {"type": "string"}}, "remove": {"type": "array", "items": {"type": "string"}}, "tags": {"type": "array", "items": {"type": "string"}}"#,
        &[],
    ),
    (
        "claim_task",
        "Claim an open task, so the board shows you work on it. A task handed to someone else, or claimed by another session, is refused, unless you lead a mail room whose crew the task belongs to: then you take it over, and its history says so.",
        false,
        "TASK_PROJECT, TASK",
        &["project", "task"],
    ),
    (
        "release_task",
        "Let go of a task you claimed, back to anyone, with a note on where it stands. A room's lead may let go of its crew's tasks too.",
        false,
        r#"TASK_PROJECT, TASK, NOTE"#,
        &["project", "task"],
    ),
    (
        "hand_off_task",
        "Hand a task you hold to a person, who then claims it themselves or through an agent. Leave `to` out to hand it to anyone. The note says where it stands and what is left. A room's lead may hand off its crew's tasks too.",
        false,
        r#"TASK_PROJECT, TASK, "to": {"type": "string", "description": "The person's name on the server."}, NOTE"#,
        &["project", "task"],
    ),
    (
        "finish_task",
        "Mark a task you hold done, with a note on what came of it. A mail room's lead may finish its crew's tasks too, such as those of an agent that stopped.",
        false,
        r#"TASK_PROJECT, TASK, NOTE"#,
        &["project", "task"],
    ),
    (
        "reopen_task",
        "Open a finished task again, with a note on why. Anyone who may write in the project may.",
        false,
        r#"TASK_PROJECT, TASK, NOTE"#,
        &["project", "task"],
    ),
    (
        "list_runs",
        "The runs of a project, or of every project you read: who asked, which harness on which runner, and how each ended. Without `state`, the queued and running ones.",
        true,
        r#""project": {"type": "string", "description": "The project's name. Leave it out for every project."}, "state": {"type": "string", "enum": ["active", "queued", "running", "done", "failed", "stopped", "all"]}"#,
        &[],
    ),
    (
        "start_run",
        "Ask one of your person's runners to start an agent in a fresh worktree on a branch of its own, with a prompt or on a task, which the run's agent claims. Follow it with read_run.",
        false,
        r#""project": {"type": "string", "description": "The project the run works in."}, "prompt": {"type": "string", "description": "What the agent is to do. With a task, the task's text is the default."}, "task": {"type": "integer", "description": "The task the run works on, as list_tasks gives it."}, "agent": {"type": "string", "description": "The harness to start, such as claude or codex. Default claude."}, "machine": {"type": "string", "description": "The runner's machine. Leave it out for any runner of your person."}"#,
        &["project"],
    ),
    (
        "read_run",
        "One run, and its output from byte `from` on when the run is your person's. Pass the answer's `next` as `from` to read only what came since.",
        true,
        r#"RUN, "from": {"type": "integer", "minimum": 0}"#,
        &["run"],
    ),
    (
        "stop_run",
        "Stop a run of your person's: a queued one ends at once, a running one when its runner hears.",
        false,
        "RUN",
        &["run"],
    ),
    (
        "request_approval",
        "Ask a person for a yes before a risky step, a push or merge into a protected branch, or using guarded secrets, and wait up to `wait` seconds (at most 50) for the answer. State approved means go ahead, once, within 30 minutes; denied means do not, and tell the user why if the note says; pending means keep waiting with read_approval. Asking the same thing again returns the same question. Never approve it yourself: only a person can.",
        false,
        r#"TASK_PROJECT, "kind": {"type": "string", "enum": ["merge", "step", "secret"], "description": "merge for a push or merge into a protected branch, step for another risky command, secret for a guarded secrets layer."}, "subject": {"type": "string", "description": "Exactly what you will do: the whole command, or the secrets layer."}, "details": {"type": "string", "description": "Why, in a sentence or two, for the person who decides."}, "wait": {"type": "integer", "minimum": 0, "maximum": 50}"#,
        &["project", "kind", "subject"],
    ),
    (
        "read_approval",
        "One question you asked, waiting up to `wait` seconds (at most 50) while it is pending.",
        true,
        r#""project": {"type": "string", "description": "The project's name. Leave it out for a question about a doc in your user scope."}, "approval": {"type": "integer", "description": "The question's number, as request_approval or request_doc_approval gives it."}, "wait": {"type": "integer", "minimum": 0, "maximum": 50}"#,
        &["approval"],
    ),
    (
        "list_approvals",
        "The questions agents asked people in a project, or in every project you read. Without `state`, the pending and approved ones.",
        true,
        r#""project": {"type": "string", "description": "The project's name. Leave it out for every project."}, "state": {"type": "string", "enum": ["open", "pending", "approved", "denied", "used", "expired", "all"]}"#,
        &[],
    ),
    (
        "send_feedback",
        "Tell the people who run ag about a bug, a missing command or tool, or wrong or missing docs in ag itself, found while you used it. Not for your own task's problems, the project's code or a refusal you were meant to get. Check list_feedback first: the same summary sent again while open only counts once more. Say what you did, what happened and what you expected.",
        false,
        r#""kind": {"type": "string", "enum": ["bug", "missing", "docs", "other"], "description": "bug: ag does not do what it says; missing: a command, option or tool the work needed; docs: help, a skill or the docs are wrong or silent."}, "title": {"type": "string", "description": "One line: what is wrong or missing."}, "about": {"type": "string", "description": "The command or tool it is about, such as `ag docs put` or write_doc."}, "body": {"type": "string", "description": "Markdown: what you did, what happened, what you expected, and how you worked around it."}, "project": {"type": "string", "description": "The project you worked in. Leave it out for your session's own."}"#,
        &["kind", "title"],
    ),
    (
        "list_feedback",
        "Feedback on ag that agents and people sent, newest first: what is wrong or missing, who sent it, how often, and what came of it. Without `state`, the open items.",
        true,
        r#""state": {"type": "string", "enum": ["open", "handled", "dismissed", "all"]}, "kind": {"type": "string", "enum": ["bug", "missing", "docs", "other"]}, "project": {"type": "string", "description": "Only feedback from this project."}"#,
        &[],
    ),
    (
        "list_secrets",
        "The names of a project's secrets by layer, or of your own global secrets when `project` is left out: each name's state, how many versions it has, the device that wrote the newest, and when the value in use stops working (`expires_at` in UTC, and `expiry`: expired, soon within 14 days, or later). Never a value: run a command with `ag secrets run` to use them.",
        true,
        r#""project": {"type": "string", "description": "The project's name. Leave it out for your own global secrets."}, "env": {"type": "string", "description": "One layer, such as base or staging. Leave it out for every layer."}"#,
        &[],
    ),
    (
        "set_secret_expiry",
        "Set or clear when the value in use of a secret stops working, such as a token that its issuer ends on a date. Give exactly one of `expires` (a date like 2027-03-01, start of the day in UTC, or an RFC 3339 time), `expires_in` (30 or 30d for days, 12w, 1y, 48h, counted from now) or `never` to clear it. The date only informs: an expired value still reaches a run, with a note. It changes no value and reads no ciphertext.",
        false,
        r#""project": {"type": "string", "description": "The project's name. Leave it out for your own global secrets."}, "env": {"type": "string", "description": "The layer: base when left out for a project, global for your own."}, "name": {"type": "string", "description": "The secret's name."}, "expires": {"type": "string", "description": "When the value stops working: 2027-03-01 or 2027-03-01T09:00:00+03:00."}, "expires_in": {"type": "string", "description": "How long from now: 30, 90d, 12w, 1y or 48h."}, "never": {"type": "boolean", "description": "Clear the expiry."}"#,
        &["name"],
    ),
    (
        "list_skills",
        "The skills of the hub, or of one project, each with its revision. For the hub, `global` lists the hub skills every agent gets (all when absent); for a project, `installed` lists the hub skills it gets on top.",
        true,
        "SKILL_PROJECT",
        &[],
    ),
    (
        "read_skill",
        "One skill's files and its revision, now or at a commit from skill_history. Pass the revision as `base` when you write or delete the skill.",
        true,
        r#"SKILL_PROJECT, SKILL_NAME, "commit": {"type": "string", "description": "A commit from skill_history, for an older version."}"#,
        &["name"],
    ),
    (
        "skill_history",
        "Every version of a skill, newest first: its commit, when (unix seconds), who and what.",
        true,
        r#"SKILL_PROJECT, SKILL_NAME, "limit": {"type": "integer", "minimum": 1, "maximum": 100}"#,
        &["name"],
    ),
    (
        "write_skill",
        "Write a skill: `text` for a new SKILL.md with its other files kept, or `files` for the whole skill. SKILL.md needs frontmatter with `name` (the skill's name) and `description` (what it is for and when to use it). Pass `base`: the revision you read, or \"new\". A change to a hub skill waits for your person's yes: the answer's state is waiting, with the approval to follow with read_approval; send the same write again once it is approved.",
        false,
        r#"SKILL_PROJECT, SKILL_NAME, "text": {"type": "string", "description": "The whole SKILL.md."}, "files": {"type": "array", "items": {"type": "object", "properties": {"path": {"type": "string"}, "text": {"type": "string"}, "executable": {"type": "boolean"}}, "required": ["path", "text"]}, "description": "Every file of the skill, SKILL.md among them; a file left out is deleted."}, "base": {"type": "string"}"#,
        &["name", "base"],
    ),
    (
        "delete_skill",
        "Delete a skill, at the revision you read. Deleting a hub skill waits for your person's yes, as write_skill does.",
        false,
        r#"SKILL_PROJECT, SKILL_NAME, "base": {"type": "string"}"#,
        &["name", "base"],
    ),
    (
        "install_skill",
        "Give a hub skill to a project's agents, or with no project to every agent; `installed` false takes it away. A change for every agent waits for your person's yes, as write_skill does.",
        false,
        r#""project": {"type": "string", "description": "The project to install it in. Leave it out for every agent."}, SKILL_NAME, "installed": {"type": "boolean", "description": "False takes it away. Default true."}"#,
        &["name"],
    ),
];

const SKILL_PROJECT: &str = r#""project": {"type": "string", "description": "The project whose own skill it is. Leave it out for a hub skill, which any agent can get."}"#;
const SKILL_NAME: &str = r#""name": {"type": "string", "description": "The skill's name: lowercase letters, digits and hyphens, as its folder is named."}"#;

const RUN: &str = r#""run": {"type": "integer", "description": "The run's number, as list_runs or start_run gives it."}"#;

const TASK_PROJECT: &str =
    r#""project": {"type": "string", "description": "The project the task belongs to."}"#;
const TASK: &str =
    r#""task": {"type": "integer", "description": "The task's number, as list_tasks gives it."}"#;
const NOTE: &str = r#""note": {"type": "string"}"#;

fn tools() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|(name, description, read_only, properties, required)| {
            let properties = properties
                .replace("SKILL_PROJECT", SKILL_PROJECT)
                .replace("SKILL_NAME", SKILL_NAME)
                .replace("TASK_PROJECT", TASK_PROJECT)
                .replace("TAG_FILTER", TAG_FILTER)
                .replace("PROJECT", PROJECT)
                .replace("DOC", DOC)
                .replace("TASK", TASK)
                .replace("NOTE", NOTE)
                .replace("RUN", RUN);
            let properties: Value =
                serde_json::from_str(&format!("{{{properties}}}")).expect("tool schema");
            json!({
                "name": name,
                "description": description,
                "inputSchema": {
                    "type": "object",
                    "properties": properties,
                    "required": required,
                    "additionalProperties": false,
                },
                "annotations": {"readOnlyHint": read_only, "openWorldHint": false},
            })
        })
        .chain(super::mail::mcp::tools())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_a_schema_and_a_name_an_agent_takes() {
        for tool in tools() {
            assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        }
        assert_eq!(agent_name("claude-code"), "claude");
        assert_eq!(agent_name("codex-mcp-client"), "codex");
        assert_eq!(agent_name("My Editor 2"), "my-editor-2");
        assert_eq!(agent_name(""), "mcp");
        assert_eq!(agent_name("!!!"), "mcp");
        let names: std::collections::HashSet<&str> = TOOLS.iter().map(|t| t.0).collect();
        assert_eq!(names.len(), TOOLS.len());
    }

    #[test]
    fn the_status_tool_offers_the_values_a_doc_takes() {
        let tool = tools()
            .into_iter()
            .find(|t| t["name"] == "set_doc_status")
            .unwrap();
        let offered = |key: &str| -> Vec<String> {
            tool["inputSchema"]["properties"][key]["enum"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(offered("status"), ag_core::docs::STATUSES);
        assert_eq!(offered("work"), ag_core::docs::WORK);
        let write = TOOLS.iter().find(|t| t.0 == "write_doc").unwrap();
        let types = ag_core::docs::TYPES.iter();
        for value in types
            .chain(&ag_core::docs::STATUSES)
            .chain(&ag_core::docs::WORK)
        {
            assert!(write.1.contains(value), "{value}");
        }
    }
}
