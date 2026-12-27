// Approval requests on docs: what an agent asks a person to approve in a doc,
// and what the person answers on the doc's page. A yes is for the bytes of
// each named file that the page showed. The server compares their hashes
// under the write turn. Each answer and each withdrawal is written in one
// order: the round of the doc, which alone says what holds, then the status
// line, then the row of the request. So a stop in between never leaves a yes
// that the person took back, and a second press ends what is left.

use super::approvals::with_db;
use super::{WRITE_TURN, scope_of};
use crate::serve::identity::ServerMode;
use crate::serve::inspector::FilePreview;
use crate::serve::{App, Viewer};
use ag_core::comments::{self, Decision, GivenAnswer, Loaded, RequestAnswer, SeenFile};
use ag_core::docs::{self, Base, Doc, INDEX, Scope};
use ag_core::remote::{DocAsk, Requests};
use ag_core::review::{FileState, RequestNow};
use ag_core::server::Actor;
use ag_core::server::db::{DocRequest, NewDocRequest};
use ag_core::{Error, ErrorKind, Home, Result, review};
use std::collections::HashMap;

pub(in crate::serve) struct Answer<'a> {
    // None answers the status `awaiting_approval` of a doc with no request.
    pub(in crate::serve) request: Option<i64>,
    pub(in crate::serve) decision: Decision,
    pub(in crate::serve) note: &'a str,
    // The hash of each file as the page showed it, in the request's order.
    pub(in crate::serve) seen: Vec<&'a str>,
    // What the card asked, as `question_key` names it.
    pub(in crate::serve) asked: &'a str,
}

// What a page has in place of the hash of a file that is gone. Such a file is
// only sent back.
pub(in crate::serve) const GONE: &str = "-";

fn person(viewer: &Viewer) -> Result<&Actor> {
    match &viewer.0 {
        Some(actor) if actor.agent.is_none() => Ok(actor),
        _ => Err(Error::permission(
            "only a person answers an approval request, signed in as themselves",
        )),
    }
}

// An agent asks for approval of files of a doc, in the queue of the doc's
// project, or for a doc in the user scope of the project the agent works in.
pub(super) fn ask(
    app: &App,
    actor: &Actor,
    project: Option<&str>,
    name: &str,
    ask: &DocAsk,
) -> Result<RequestNow> {
    let Some(session) = actor.session_id() else {
        return Err(Error::invalid(
            "only an agent session asks for approval of a doc: a person answers on its page",
        ));
    };
    let queue = queue_of(app, session, project)?.ok_or_else(|| {
        Error::invalid(format!(
            "this session works in no project, so no queue can hold its question. `ag docs status {name} awaiting_approval --user` asks for the doc's own text"
        ))
    })?;
    let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    ask_in_turn(app, actor, project, &queue, name, ask)
}

// The project whose queue holds a question about a doc of `project`, or of
// the user scope when that is None.
fn queue_of(app: &App, session: &str, project: Option<&str>) -> Result<Option<String>> {
    match project {
        Some(project) => Ok(Some(project.to_string())),
        None => Ok(with_db(app, |db| db.session(session))?.project),
    }
}

// The caller holds the write turn.
fn ask_in_turn(
    app: &App,
    actor: &Actor,
    project: Option<&str>,
    queue: &str,
    name: &str,
    ask: &DocAsk,
) -> Result<RequestNow> {
    let scope = scope_of(project);
    let doc = docs::find(&app.home, scope, name)?;
    let status = doc.meta.get("status").map_or("", String::as_str);
    if CLOSED.contains(&status) {
        return Err(Error::conflict(format!(
            "{name} is {status}, so there is nothing to approve in it"
        )));
    }
    if doc.meta.get("work").map(String::as_str) == Some("dropped") {
        return Err(Error::conflict(format!(
            "the work of {name} is dropped, so there is nothing to approve in it"
        )));
    }
    let paths = if ask.files.is_empty() {
        vec![INDEX.to_string()]
    } else {
        ask.files.clone()
    };
    let there = docs::files(&doc)?;
    if let Some(missing) = paths.iter().find(|p| *p != INDEX && !there.contains(p)) {
        return Err(Error::not_found(format!(
            "{name} has no file {missing}. It has: {INDEX}{}",
            there.iter().map(|f| format!(", {f}")).collect::<String>()
        )));
    }
    let loaded = comments::load(&doc.comments_dir())?;
    if paths
        .iter()
        .all(|p| review::file_state(&doc, &loaded, p) == FileState::Approved)
    {
        return Err(Error::conflict(format!(
            "{} of {name} is approved already, and that approval holds: go on",
            paths.join(", ")
        )));
    }
    let files = paths
        .iter()
        .map(|p| Ok((p.clone(), docs::file_hash(&doc, p)?)))
        .collect::<Result<Vec<_>>>()?;
    let label = match ask.label.as_deref().map(str::trim) {
        Some(label) if !label.is_empty() => label.to_string(),
        _ => label_of(&doc, &paths),
    };
    let request = with_db(app, |db| {
        db.ask_doc_request(
            actor,
            queue,
            &NewDocRequest {
                user: project.is_none(),
                doc: doc.name.clone(),
                label,
                why: ask.why.clone(),
                files,
            },
        )
    })?;
    if request.names(INDEX) && docs::BEFORE_DECISION.contains(&status) {
        let viewer = Viewer(Some(actor.clone()));
        move_status(app, &viewer, scope, &doc, "awaiting_approval")?;
    }
    Ok(review::request_now(&doc, &loaded, request))
}

// The status of a doc whose text nobody decides on any more.
const CLOSED: [&str; 2] = ["declined", "superseded"];

// What a new status line does to the questions of a doc. An agent that sets
// `awaiting_approval` asks for the doc's own text, as it did before there
// were requests. A doc that goes back from there to discussion asks for its
// text no more, and one that is declined, replaced or dropped asks nothing.
// `before` is the status that the write replaced. The caller holds the write
// turn. The text is written already, so a failure here stays in the log: the
// status alone still gives the page its Approve.
pub(super) fn follow_status(
    app: &App,
    viewer: &Viewer,
    project: Option<&str>,
    doc: &Doc,
    before: &str,
) {
    if let Err(e) = try_follow_status(app, viewer, project, doc, before) {
        eprintln!(
            "ag: the requests of {} do not follow its status: {e}",
            doc.name
        );
    }
}

fn try_follow_status(
    app: &App,
    viewer: &Viewer,
    project: Option<&str>,
    doc: &Doc,
    before: &str,
) -> Result<()> {
    let Some(actor) = &viewer.0 else {
        return Ok(());
    };
    let meta = docs::frontmatter(&docs::read(doc)?);
    let status = meta.get("status").map_or("", String::as_str);
    let ends = if CLOSED.contains(&status) {
        Some((format!("the doc became {status}"), false))
    } else if meta.get("work").map(String::as_str) == Some("dropped") {
        Some(("the work was dropped".to_string(), false))
    } else if before == "awaiting_approval" && ["draft", "in_discussion"].contains(&status) {
        Some((format!("the doc went back to {status}"), true))
    } else {
        None
    };
    if let Some((why, of_text)) = ends {
        return with_db(app, |db| {
            for request in db.doc_requests(project, &doc.name)? {
                if request.is_open() && (!of_text || request.names(INDEX)) {
                    db.close_doc_request(actor, &request, &why)?;
                }
            }
            Ok(())
        });
    }
    if status == "awaiting_approval"
        && let Some(queue) = queue_to_ask(app, viewer, project)?
    {
        ask_for_text(app, actor, project, &queue, &doc.name)?;
    }
    Ok(())
}

// The queue for a question of this caller, when it is an agent session that
// has one.
fn queue_to_ask(app: &App, viewer: &Viewer, project: Option<&str>) -> Result<Option<String>> {
    match viewer.0.as_ref().and_then(Actor::session_id) {
        Some(session) => queue_of(app, session, project),
        None => Ok(None),
    }
}

// Asks for the doc's own text, unless an open question does. The caller holds
// the write turn.
fn ask_for_text(
    app: &App,
    actor: &Actor,
    project: Option<&str>,
    queue: &str,
    name: &str,
) -> Result<()> {
    if !asks_for_text(app, project, name)? {
        ask_in_turn(app, actor, project, queue, name, &DocAsk::default())?;
    }
    Ok(())
}

// An agent that sets `awaiting_approval` on an approved doc whose text the
// approval does not cover asks for that text, and the status line stays
// `approved`. This gives the queue of that question, before the write.
pub(super) fn asks_anew(
    app: &App,
    viewer: &Viewer,
    project: Option<&str>,
    doc: &Doc,
    text: &str,
) -> Result<Option<String>> {
    let loaded = comments::load(&doc.comments_dir())?;
    if review::approval_covers(&loaded, text) {
        return Ok(None);
    }
    queue_to_ask(app, viewer, project)
}

pub(super) fn ask_anew(
    app: &App,
    viewer: &Viewer,
    project: Option<&str>,
    queue: &str,
    name: &str,
) -> Result<()> {
    match &viewer.0 {
        Some(actor) => ask_for_text(app, actor, project, queue, name),
        None => Ok(()),
    }
}

// An `ag` from before requests waits for an approval and cannot ask for one,
// so its wait on an approved doc with another text asks. The wait goes on
// when this fails, so that stays in the log.
pub(super) fn ask_by_wait(app: &App, viewer: &Viewer, project: Option<&str>, name: &str) {
    let ask = || {
        let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let doc = docs::find(&app.home, scope_of(project), name)?;
        let loaded = comments::load(&doc.comments_dir())?;
        if doc.meta.get("status").map(String::as_str) == Some("approved")
            && review::approval_is_stale(&doc, &loaded)
            && let Some(queue) = queue_to_ask(app, viewer, project)?
        {
            ask_anew(app, viewer, project, &queue, name)?;
        }
        Ok::<_, Error>(())
    };
    if let Err(e) = ask() {
        eprintln!("ag: no request for the text of {name}: {e}");
    }
}

fn label_of(doc: &Doc, paths: &[String]) -> String {
    let each: Vec<&str> = paths
        .iter()
        .map(|p| match p.as_str() {
            INDEX => doc.meta.get("type").map_or("doc", String::as_str),
            other => other.rsplit('/').next().unwrap_or(other),
        })
        .collect();
    each.join(", ")
}

// Takes a question back, from an agent or a person. The doc is no longer
// ready for a decision when it was about the doc's own text. The row ends
// last, so a second call ends what a stop left.
pub(super) fn take_back(app: &App, actor: &Actor, request: &DocRequest) -> Result<()> {
    let scope = request.scope();
    let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let request = with_db(app, |db| db.check_may_take_back(actor, request.id))?;
    let doc = match docs::find(&app.home, scope, &request.doc) {
        Ok(doc) => Some(doc),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    if let Some(doc) = doc.filter(|_| request.names(INDEX)) {
        let project = (!request.user).then_some(request.project.as_str());
        let others = with_db(app, |db| db.doc_requests(project, &doc.name))?
            .iter()
            .any(|r| r.id != request.id && r.is_open() && r.names(INDEX));
        let waits = doc.meta.get("status").map(String::as_str) == Some("awaiting_approval");
        if waits && !others {
            let viewer = Viewer(Some(actor.clone()));
            move_status(app, &viewer, scope, &doc, "in_discussion")?;
        }
    }
    with_db(app, |db| db.take_back_doc_request(actor, request.id))?;
    Ok(())
}

// Whether an open request names the doc's own text.
fn asks_for_text(app: &App, project: Option<&str>, name: &str) -> Result<bool> {
    let requests = with_db(app, |db| db.doc_requests(project, name))?;
    Ok(requests.iter().any(|r| r.is_open() && r.names(INDEX)))
}

// The open questions about a doc that is not there, by number, each with the
// address of that doc. They keep their rows, since a doc can come back from
// the history, and wait in no list or count. A doc that only cannot be read
// for now is still there. The caller does not hold the database.
pub(in crate::serve) fn gone(home: &Home, mode: &ServerMode) -> Result<HashMap<i64, String>> {
    let open = {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        db.open_doc_requests()?
    };
    let is_gone = |r: &DocRequest| {
        docs::find(home, r.scope(), &r.doc).is_err_and(|e| e.kind() == ErrorKind::NotFound)
    };
    Ok(open
        .iter()
        .filter(|r| is_gone(r))
        .map(|r| (r.id, r.page()))
        .collect())
}

// A request with what became of its files.
pub(super) fn now(app: &App, request: DocRequest) -> Result<RequestNow> {
    match docs::find(&app.home, request.scope(), &request.doc) {
        Ok(doc) => {
            let loaded = comments::load(&doc.comments_dir())?;
            Ok(review::request_now(&doc, &loaded, request))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(RequestNow {
            holds: false,
            gaps: vec![format!("the doc {} is gone", request.doc)],
            request,
        }),
        Err(e) => Err(e),
    }
}

// The requests of a doc that this caller may see, and whether its page asks
// for an approval now.
pub(super) fn of_doc(
    app: &App,
    actor: &Actor,
    project: Option<&str>,
    name: &str,
) -> Result<Requests> {
    let doc = match docs::find(&app.home, scope_of(project), name) {
        Ok(doc) => doc,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Requests::default()),
        Err(e) => return Err(e),
    };
    let requests = with_db(app, |db| {
        let mut seen = Vec::new();
        for request in db.doc_requests(project, &doc.name)? {
            if db.may_see_approval(actor, &db.approval(request.id)?) {
                seen.push(request);
            }
        }
        Ok(seen)
    })?;
    let waits = doc.meta.get("status").map(String::as_str) == Some("awaiting_approval");
    let loaded = comments::load(&doc.comments_dir())?;
    Ok(Requests {
        open: waits || requests.iter().any(DocRequest::is_open),
        all: requests
            .into_iter()
            .map(|r| review::request_now(&doc, &loaded, r))
            .collect(),
    })
}

fn is_about(request: &DocRequest, project: Option<&str>, doc: &Doc) -> bool {
    let scope = match project {
        Some(project) => !request.user && request.project == project,
        None => request.user,
    };
    scope && request.doc == doc.name
}

pub(in crate::serve) fn answer(
    app: &App,
    viewer: &Viewer,
    project: Option<&str>,
    name: &str,
    answer: &Answer,
) -> Result<()> {
    let actor = person(viewer)?;
    let scope = scope_of(project);
    let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let doc = docs::find(&app.home, scope, name)?;
    let request = match answer.request {
        Some(id) => {
            let request = with_db(app, |db| {
                db.check_may_answer(actor, id)?;
                db.doc_request(id)
            })?;
            if !is_about(&request, project, &doc) {
                return Err(Error::not_found(format!(
                    "request {id} is not about the doc {name}"
                )));
            }
            Some(request)
        }
        None => None,
    };
    if answer.decision == Decision::Withdraw {
        let Some(request) = request else {
            return Err(Error::invalid(
                "name the request whose approval to withdraw",
            ));
        };
        let files = write_withdrawal(app, viewer, &doc, &request, answer.note)?;
        if files.iter().any(|f| f.path == INDEX) {
            move_status(app, viewer, scope, &doc, "in_discussion")?;
        }
        with_db(app, |db| {
            db.withdraw_doc_approval(actor, request.id, Some(answer.note))
        })?;
        return Ok(());
    }
    if answer.decision == Decision::SendBack && answer.note.trim().is_empty() {
        return Err(Error::invalid(
            "say in a note what has to change before you approve it",
        ));
    }
    let paths: Vec<&str> = match &request {
        Some(request) if request.is_open() => {
            request.files.iter().map(|f| f.path.as_str()).collect()
        }
        Some(request) => {
            return Err(Error::conflict(format!(
                "request {} is already {}: reload the page",
                request.id,
                request.outcome()
            )));
        }
        None => {
            check_status_asks(app, project, &doc)?;
            vec![INDEX]
        }
    };
    let dir = doc.comments_dir();
    check_question(&comments::load(&dir)?, &doc, request.as_ref(), answer)?;
    if answer.seen.len() != paths.len() {
        return Err(Error::conflict(
            "this page does not name each file of the request: reload it",
        ));
    }
    let mut files = Vec::new();
    for (path, seen) in paths.into_iter().zip(&answer.seen) {
        let sha = match docs::file_hash(&doc, path) {
            Err(e) if e.kind() == ErrorKind::NotFound && answer.decision == Decision::SendBack => {
                GONE.to_string()
            }
            found => found?,
        };
        let changed = || {
            Error::conflict(format!(
                "{path} changed since this page was opened: reload it and read the new text before you answer"
            ))
        };
        if sha != *seen {
            return Err(changed());
        }
        if answer.decision == Decision::Approve && path != INDEX {
            let shown = FilePreview::read(&doc, path, &scope)?;
            if let Some(why) = shown.no_approval() {
                return Err(Error::conflict(why));
            }
            if shown.sha.as_ref() != Some(&sha) {
                return Err(changed());
            }
        }
        files.push(SeenFile {
            path: path.to_string(),
            sha,
        });
    }
    let yes = answer.decision == Decision::Approve;
    let blob = docs::blob(&doc)?;
    let subject = docs::file_hash(&doc, INDEX)?;
    let on_doc = files.iter().any(|f| f.path == INDEX);
    let hashes: Vec<(String, String)> = files
        .iter()
        .map(|f| (f.path.clone(), f.sha.clone()))
        .collect();
    match &request {
        Some(request) => comments::send_decision(
            &dir,
            &app.author(viewer),
            &blob,
            &subject,
            GivenAnswer {
                request: RequestAnswer {
                    id: request.id,
                    label: request.label.clone(),
                    decision: answer.decision,
                },
                asked_at: request.created_at,
                files,
                note: answer.note,
            },
        )?,
        None => comments::send_verdict(
            &dir,
            &app.author(viewer),
            &blob,
            &subject,
            if yes { "approve" } else { "request_changes" },
            answer.note,
        )?,
    };
    app.wrote(viewer, "review.round", &dir);
    if on_doc {
        let status = if yes { "approved" } else { "in_discussion" };
        move_status(app, viewer, scope, &doc, status)?;
    }
    if let Some(request) = &request {
        with_db(app, |db| {
            db.settle_doc_request(actor, request.id, yes, Some(answer.note), &hashes)
        })?;
    }
    if on_doc && !yes {
        let before = doc.meta.get("status").map_or("", String::as_str);
        follow_status(app, viewer, project, &doc, before);
    }
    Ok(())
}

// Names what a card asks, for a request or for the status alone. The page,
// its poll for changes and the answer all use this one.
pub(in crate::serve) fn question_of(
    loaded: &Loaded,
    doc: &Doc,
    request: Option<&DocRequest>,
) -> String {
    match request {
        Some(r) => {
            let paths: Vec<&str> = r.files.iter().map(|f| f.path.as_str()).collect();
            review::question_key(loaded, &r.label, &r.why, &paths)
        }
        None => review::question_key(loaded, text_label(doc), "", &[INDEX]),
    }
}

// What the doc's own text is called when only its status asks for it.
pub(in crate::serve) fn text_label(doc: &Doc) -> &str {
    doc.meta.get("type").map_or("doc", String::as_str)
}

// An answer is for the question on the card that the person saw, with the
// decisions that stood then. Asking again keeps the number of a request.
fn check_question(
    loaded: &Loaded,
    doc: &Doc,
    request: Option<&DocRequest>,
    answer: &Answer,
) -> Result<()> {
    let is_it = |loaded: &Loaded| question_of(loaded, doc, request) == answer.asked;
    if is_it(loaded) {
        return Ok(());
    }
    let paths: Vec<&str> = match request {
        Some(r) => r.files.iter().map(|f| f.path.as_str()).collect(),
        None => vec![INDEX],
    };
    let mut before = Loaded {
        rounds: loaded.rounds.clone(),
        ..Loaded::default()
    };
    // This very answer, from a press that stopped before the end.
    let of = request.map(|r| (r.id, r.created_at));
    if let Some(own) = comments::repeats(loaded, of, answer.decision, &paths, answer.note) {
        before.rounds.retain(|r| r.id != own.id);
        if is_it(&before) {
            return Ok(());
        }
    }
    before.rounds.clone_from(&loaded.rounds);
    while before.rounds.pop().is_some() {
        if is_it(&before) {
            return Err(Error::conflict(format!(
                "a later answer on {} came after this page was opened: reload it and read that answer first",
                paths.join(", ")
            )));
        }
    }
    Err(Error::conflict(
        "the question changed since this page was opened: reload it and read what the agent asks now",
    ))
}

// A doc from before requests, or one whose status a person set, asks for its
// own text by the status `awaiting_approval` alone.
fn check_status_asks(app: &App, project: Option<&str>, doc: &Doc) -> Result<()> {
    if !docs::same_value(
        doc.meta.get("status").map_or("", String::as_str),
        "awaiting_approval",
    ) {
        return Err(Error::conflict(format!(
            "no agent asks for approval of {} now: reload the page",
            doc.name
        )));
    }
    if asks_for_text(app, project, &doc.name)? {
        return Err(Error::conflict(
            "an agent asked for this approval since the page was opened: reload it",
        ));
    }
    Ok(())
}

// Writes the round that takes back the yes on a request, for the files that
// no later answer decided on. The caller holds the write turn, moves the
// doc's status after it and ends the row last.
fn write_withdrawal(
    app: &App,
    viewer: &Viewer,
    doc: &Doc,
    request: &DocRequest,
    note: &str,
) -> Result<Vec<SeenFile>> {
    if request.outcome() != "approved" {
        return Err(Error::conflict(format!(
            "request {} is {}, not approved: reload the page",
            request.id,
            request.outcome()
        )));
    }
    let dir = doc.comments_dir();
    let loaded = comments::load(&dir)?;
    let files: Vec<SeenFile> = request
        .files
        .iter()
        .filter(|f| review::answered_by(&loaded, &f.path, request))
        .map(|f| SeenFile {
            path: f.path.clone(),
            sha: f.decided.clone().unwrap_or_else(|| f.asked.clone()),
        })
        .collect();
    if files.is_empty() {
        return Err(Error::conflict(format!(
            "a later answer replaced the approval of request {}: reload the page",
            request.id
        )));
    }
    comments::send_decision(
        &dir,
        &app.author(viewer),
        &docs::blob(doc)?,
        &docs::file_hash(doc, INDEX)?,
        GivenAnswer {
            request: RequestAnswer {
                id: request.id,
                label: request.label.clone(),
                decision: Decision::Withdraw,
            },
            asked_at: request.created_at,
            files: files.clone(),
            note,
        },
    )?;
    app.wrote(viewer, "review.round", &dir);
    Ok(files)
}

// The approved request whose answer is the latest decision on the doc's own
// text. A round has only its number, which a database from a backup can give
// to another question, so the row itself has to fit the round.
fn yes_on_text(
    app: &App,
    actor: &Actor,
    project: Option<&str>,
    doc: &Doc,
    loaded: &Loaded,
) -> Result<Option<DocRequest>> {
    let answer = comments::decision_on(loaded, INDEX).and_then(|(r, _)| r.request.as_ref());
    let Some(id) = answer.map(|r| r.id) else {
        return Ok(None);
    };
    let found = with_db(app, |db| {
        db.check_may_answer(actor, id)?;
        db.doc_request(id)
    });
    match found {
        Ok(request) => Ok(Some(request).filter(|r| {
            is_about(r, project, doc)
                && r.outcome() == "approved"
                && review::answered_by(loaded, INDEX, r)
        })),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::Permission) => Ok(None),
        Err(e) => Err(e),
    }
}

// The owner takes an approved doc back to a status from before the decision,
// or declines it. The status line is text that anyone can write, so the round
// that takes the approval back comes before it, and an agent cannot set
// `approved` again. It answers the request that the approval came from, when
// there was one. `end_withdrawal` goes after the status line.
pub(super) fn withdraw_text(
    app: &App,
    viewer: &Viewer,
    project: Option<&str>,
    doc: &Doc,
    note: &str,
) -> Result<()> {
    let actor = person(viewer)?;
    let dir = doc.comments_dir();
    let loaded = comments::load(&dir)?;
    if let Some(request) = yes_on_text(app, actor, project, doc, &loaded)? {
        write_withdrawal(app, viewer, doc, &request, note)?;
        return Ok(());
    }
    comments::send_reopen(
        &dir,
        &app.author(viewer),
        &docs::blob(doc)?,
        &docs::file_hash(doc, INDEX)?,
        note,
    )?;
    app.wrote(viewer, "review.round", &dir);
    Ok(())
}

// Ends the row of an approval of the doc's own text that a round took back,
// and says whether there was one.
pub(super) fn end_withdrawal(
    app: &App,
    viewer: &Viewer,
    project: Option<&str>,
    doc: &Doc,
) -> Result<bool> {
    let actor = person(viewer)?;
    let loaded = comments::load(&doc.comments_dir())?;
    let Some((round, Decision::Withdraw)) = comments::decision_on(&loaded, INDEX) else {
        return Ok(false);
    };
    let Some(request) = yes_on_text(app, actor, project, doc, &loaded)? else {
        return Ok(false);
    };
    with_db(app, |db| {
        db.withdraw_doc_approval(actor, request.id, Some(round.own_note()))
    })?;
    Ok(true)
}

// Moves the status with an answer on the doc's own text. A status that is
// not part of a review, such as `superseded`, stays, as does a doc with none.
fn move_status(app: &App, viewer: &Viewer, scope: Scope, doc: &Doc, to: &str) -> Result<()> {
    let text = docs::read(doc)?;
    let now = docs::frontmatter(&text)
        .get("status")
        .cloned()
        .unwrap_or_default();
    if now == to || !(docs::BEFORE_DECISION.contains(&now.as_str()) || now == "approved") {
        return Ok(());
    }
    let updated = docs::with_state(&text, Some(to), None)?;
    let revision = docs::revision(&text);
    let put = docs::put(
        &app.home,
        scope,
        &doc.name,
        &updated,
        Base::Revision(&revision),
    )?;
    if put.changed {
        app.wrote(viewer, "doc.state", &put.doc.path);
    }
    Ok(())
}
