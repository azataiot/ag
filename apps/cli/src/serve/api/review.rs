// Comments and review rounds of a doc, over the API: what an agent reads
// and answers in place of the comment files of a store.

use super::{blocking, failed, reader, writer};
use crate::serve::{App, Shared, Viewer};
use ag_core::comments::{self, QuestionAnswer, Round, Thread};
use ag_core::docs::{self, Scope};
use ag_core::provenance;
use ag_core::remote::{DocAsk, Requests};
use ag_core::review::{self, Outcome};
use ag_core::server::Actor;
use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

// The longest one request waits for a round. A client that waits longer
// asks again.
const MAX_WAIT: u64 = 60;
// A write wakes the wait. This look finds a file that was changed by hand.
const RECHECK: Duration = Duration::from_secs(15);

pub(super) fn mount(router: Router<Arc<App>>, doc: &str) -> Router<Arc<App>> {
    router
        .route(&format!("{doc}/comments"), get(list).post(add))
        .route(&format!("{doc}/comments/{{id}}/replies"), post(reply))
        .route(&format!("{doc}/requests"), post(ask))
        .route(&format!("{doc}/review"), get(wait))
        .route(&format!("{doc}/review/done"), post(done))
        .route(&format!("{doc}/handoff"), post(handoff))
}

// The parts of a doc route: `project`, unless the doc is the user's, and
// `doc`, with `id` on a reply.
type Parts = Path<BTreeMap<String, String>>;

pub(super) struct Target {
    pub(super) project: Option<String>,
    pub(super) doc: String,
}

impl Target {
    fn of(parts: &BTreeMap<String, String>) -> Target {
        Target {
            project: parts.get("project").cloned(),
            doc: parts.get("doc").cloned().unwrap_or_default(),
        }
    }

    fn scope(&self) -> Scope<'_> {
        match &self.project {
            Some(project) => Scope::Project(project),
            None => Scope::User,
        }
    }
}

#[derive(Serialize)]
pub(super) struct Comments {
    threads: Vec<Thread>,
    questions: Vec<QuestionAnswer>,
    // Event files the server could not read, so a short list is never
    // taken for the whole one.
    unreadable: Vec<String>,
}

async fn list(State(app): Shared, viewer: Viewer, Path(parts): Parts) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    let target = Target::of(&parts);
    blocking(move || match comments_of(&app, &target) {
        Ok(found) => Json(found).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

pub(super) fn comments_of(app: &App, target: &Target) -> ag_core::Result<Comments> {
    let doc = docs::find(&app.home, target.scope(), &target.doc)?;
    let loaded = comments::load(&doc.comments_dir())?;
    Ok(Comments {
        threads: loaded.threads,
        questions: loaded.questions,
        unreadable: loaded
            .unreadable
            .iter()
            .map(|u| crate::serve::shown(&app.home, u))
            .collect(),
    })
}

#[derive(Deserialize)]
pub(super) struct NewComment {
    // A client's own id, so a comment sent again after a lost answer is
    // not added twice.
    #[serde(default)]
    pub(super) id: Option<String>,
    #[serde(default)]
    pub(super) quote: String,
    pub(super) body: String,
}

#[derive(Serialize)]
pub(super) struct Added {
    id: String,
    author: String,
}

async fn add(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(parts): Parts,
    Json(input): Json<NewComment>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let target = Target::of(&parts);
    blocking(move || match add_comment(&app, actor, &target, input) {
        Ok(added) => (StatusCode::CREATED, Json(added)).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

pub(super) fn add_comment(
    app: &App,
    actor: Actor,
    target: &Target,
    input: NewComment,
) -> ag_core::Result<Added> {
    if input.body.trim().is_empty() {
        return Err(ag_core::Error::invalid("a comment needs a body"));
    }
    let id = input.id.unwrap_or_else(comments::new_id);
    comments::check_id(&id)?;
    let author = actor.comment_author();
    let doc = docs::find(&app.home, target.scope(), &target.doc)?;
    let dir = doc.comments_dir();
    let notes = super::notes::copies(&app.home, &actor, &input.body)?;
    let id = comments::add_noted(
        &dir,
        &id,
        &author,
        &input.quote,
        &input.body,
        comments::Anchor::default(),
        notes,
    )?;
    app.wrote(&Viewer(Some(actor)), "comment.add", &dir);
    Ok(Added { id, author })
}

#[derive(Deserialize)]
pub(super) struct NewReply {
    // open, addressed, done or declined.
    pub(super) status: String,
    #[serde(default)]
    pub(super) body: String,
}

async fn reply(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(parts): Parts,
    Json(input): Json<NewReply>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let target = Target::of(&parts);
    let to = parts.get("id").cloned().unwrap_or_default();
    blocking(move || match reply_to(&app, actor, &target, to, &input) {
        Ok(added) => (StatusCode::CREATED, Json(added)).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

pub(super) fn reply_to(
    app: &App,
    actor: Actor,
    target: &Target,
    to: String,
    input: &NewReply,
) -> ag_core::Result<Added> {
    let author = actor.comment_author();
    let by = actor.detected();
    let doc = docs::find(&app.home, target.scope(), &target.doc)?;
    let dir = doc.comments_dir();
    let notes = super::notes::copies(&app.home, &actor, &input.body)?;
    comments::reply_noted(
        &dir,
        &to,
        &author,
        by.as_ref(),
        &input.status,
        &input.body,
        notes,
    )?;
    app.wrote(&Viewer(Some(actor)), "comment.reply", &dir);
    Ok(Added { id: to, author })
}

#[derive(Deserialize)]
struct WaitQuery {
    // Seconds to wait for a round before answering "waiting".
    #[serde(default)]
    wait: u64,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub(super) enum Review {
    // The owner sent the doc: answer each thread, then say done.
    Round {
        round: Box<Round>,
        threads: Vec<Thread>,
        questions: Vec<QuestionAnswer>,
        warnings: Vec<String>,
    },
    // The doc left review with this status: stop waiting.
    Ended {
        status: String,
    },
    // No round yet: ask again.
    Waiting,
}

// A look for a round, with every approval request of the doc: a round names
// one decision, and a later one may have come before the agent looked.
#[derive(Serialize)]
pub(super) struct Reviewed {
    #[serde(flatten)]
    review: Review,
    requests: Requests,
}

async fn ask(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(parts): Parts,
    Json(input): Json<DocAsk>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let target = Target::of(&parts);
    blocking(move || {
        let project = target.project.as_deref();
        match super::doc_requests::ask(&app, &actor, project, &target.doc, &input) {
            Ok(request) => (StatusCode::CREATED, Json(request)).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn wait(
    State(app): Shared,
    viewer: Viewer,
    Path(parts): Parts,
    Query(query): Query<WaitQuery>,
) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let target = Arc::new(Target::of(&parts));
    match wait_for(app.clone(), actor, target, query.wait).await {
        Ok(review) => Json(review).into_response(),
        Err(e) => failed(&app, &e),
    }
}

// Looks for a round until one comes or `wait` seconds pass, at most a
// minute.
pub(super) async fn wait_for(
    app: Arc<App>,
    actor: Actor,
    target: Arc<Target>,
    wait: u64,
) -> ag_core::Result<Reviewed> {
    let until = Instant::now() + Duration::from_secs(wait.min(MAX_WAIT));
    let mut woken = app.server.changed.subscribe();
    loop {
        let (work, look, by) = (app.clone(), target.clone(), actor.clone());
        let (checked, requests) = tokio::task::spawn_blocking(move || {
            let checked = review::check(&work.home, look.scope(), &look.doc)?;
            let requests =
                super::doc_requests::of_doc(&work, &by, look.project.as_deref(), &look.doc)?;
            Ok::<_, ag_core::Error>((checked, requests))
        })
        .await
        .map_err(|e| ag_core::Error::new(e.to_string()))??;
        let review = match checked {
            Some(Outcome::Round {
                round,
                threads,
                questions,
                warnings,
            }) => Review::Round {
                round,
                threads,
                questions,
                warnings,
            },
            // A question about another file outlives the decision on the text.
            Some(Outcome::Ended(status)) if !requests.open => Review::Ended { status },
            Some(Outcome::Ended(_)) | None => Review::Waiting,
        };
        let now = Instant::now();
        if !matches!(review, Review::Waiting) || now >= until {
            return Ok(Reviewed { review, requests });
        }
        let _ = tokio::time::timeout(RECHECK.min(until - now), woken.changed()).await;
    }
}

#[derive(Serialize)]
pub(super) struct Answered {
    round: String,
}

#[derive(Deserialize)]
struct DoneBody {
    // The round that the agent read. An older client names none.
    #[serde(default)]
    round: Option<String>,
}

async fn done(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(parts): Parts,
    body: Bytes,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let target = Target::of(&parts);
    // A client that names no round may send no body at all.
    let round = if body.is_empty() {
        None
    } else {
        match serde_json::from_slice::<DoneBody>(&body) {
            Ok(body) => body.round,
            Err(e) => return failed(&app, &ag_core::Error::invalid(e.to_string())),
        }
    };
    blocking(
        move || match answer(&app, actor, &target, round.as_deref()) {
            Ok(answered) => Json(answered).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

pub(super) fn answer(
    app: &App,
    actor: Actor,
    target: &Target,
    round: Option<&str>,
) -> ag_core::Result<Answered> {
    let author = actor.comment_author();
    let by = actor.detected();
    let (scope, doc) = (target.scope(), &target.doc);
    let round = review::done(&app.home, scope, doc, round, &author, by.as_ref())?;
    let doc = docs::find(&app.home, scope, doc)?;
    app.wrote(&Viewer(Some(actor)), "review.done", &doc.comments_dir());
    Ok(Answered { round })
}

#[derive(Serialize)]
pub(super) struct Recorded {
    // False when the latest record already showed the same state.
    recorded: bool,
}

// An agent that waits on a doc says where it works: its machine, checkout
// and branch. The doc's page shows the latest hand-off.
async fn handoff(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(parts): Parts,
    Json(input): Json<provenance::Handoff>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let target = Target::of(&parts);
    let client = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let asks = ag_core::remote::reads_doc_approvals(client);
    blocking(move || {
        let viewer = Viewer(Some(actor.clone()));
        match record_handoff(&app, actor, &target, input) {
            Ok(recorded) => {
                if !asks {
                    let project = target.project.as_deref();
                    super::doc_requests::ask_by_wait(&app, &viewer, project, &target.doc);
                }
                Json(recorded).into_response()
            }
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

pub(super) fn record_handoff(
    app: &App,
    actor: Actor,
    target: &Target,
    input: provenance::Handoff,
) -> ag_core::Result<Recorded> {
    let by = actor.detected();
    let doc = docs::find(&app.home, target.scope(), &target.doc)?;
    let written = provenance::record(&doc, input, by.as_ref())?;
    if written.is_some() {
        app.wrote(
            &Viewer(Some(actor)),
            "review.handoff",
            &doc.provenance_dir(),
        );
    }
    Ok(Recorded {
        recorded: written.is_some(),
    })
}
