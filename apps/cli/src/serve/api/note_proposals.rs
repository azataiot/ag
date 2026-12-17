// Proposals on a person's notes, over the API. An agent session never
// writes a note: it proposes new text for a note its person referenced in
// a prompt of that session, or a new note, and the proposal waits as a
// `note` question for that person alone. The person reads it with a word
// diff against the note as it is now, then accepts it, edits it first, or
// declines it. The server writes the accepted text itself, so the agent's
// session need not still run, and the history names both: "claude, started
// by Ana, on dev, accepted by Ana".

use super::{WRITE_TURN, blocking, failed, problem, reader, writer};
use crate::serve::{App, Shared};
use ag_core::docs::Base;
use ag_core::notes::{self, diff, index};
use ag_core::remote::{NewNoteProposal, NoteAcceptance, NoteProposalView};
use ag_core::server::actor::Actor;
use ag_core::server::db::{Db, NoteProposal};
use ag_core::server::history::Author;
use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub(super) fn mount(router: Router<Arc<App>>, at: &dyn Fn(&str) -> String) -> Router<Arc<App>> {
    router
        .route(&at("/u/notes/{name}/proposals"), post(proposed))
        .route(&at("/u/note-proposals"), get(list))
        .route(&at("/u/note-proposals/{id}"), get(show))
        .route(&at("/u/note-proposals/approval/{approval}"), get(show_of))
        .route(&at("/u/note-proposals/{id}/accept"), post(accepted))
        .route(&at("/u/note-proposals/{id}/decline"), post(declined))
}

fn with_db<T>(app: &App, work: impl FnOnce(&Db) -> ag_core::Result<T>) -> ag_core::Result<T> {
    let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
    work(&db)
}

// An agent session proposes. A revision names the revision it read, and
// only a note this session may read; a new note names none, and is
// accepted only if its person wants it, whatever the name holds by then.
pub(in crate::serve) fn propose(
    app: &App,
    actor: &Actor,
    name: &str,
    input: &NewNoteProposal,
) -> ag_core::Result<NoteProposal> {
    if actor.agent.is_none() {
        return Err(ag_core::Error::invalid(
            "a person writes their own note, with `ag note edit`: only an agent proposes a change",
        ));
    }
    notes::check_name(name)?;
    notes::check_text(&input.text)?;
    let diagrams = crate::mermaid::check(&input.text);
    if let Some(refused) = crate::mermaid::refusal(name, &diagrams) {
        return Err(ag_core::Error::invalid(refused));
    }
    let name = match input.base.as_deref() {
        Some(_) => {
            // The note as this session may read it: a name it was not
            // granted is refused as a read would be.
            super::notes::granted_note(app, actor, name)?.name
        }
        None => name.to_string(),
    };
    with_db(app, |db| {
        db.propose_note(
            actor,
            &input.project,
            &name,
            input.base.as_deref(),
            &input.text,
            &input.reason,
        )
    })
}

// A proposal as `actor` reads it. Its person also gets the note as it is
// now and the word diff to the proposed text; an agent session gets its
// own proposal alone.
pub(in crate::serve) fn view(app: &App, actor: &Actor, proposal: NoteProposal) -> NoteProposalView {
    if actor.agent.is_some() {
        return NoteProposalView {
            proposal,
            current: None,
            changed: false,
            diff: Vec::new(),
        };
    }
    let current = notes::read(&app.home, actor.person_id, &proposal.name).ok();
    let changed = changed_since(&proposal, current.as_ref());
    let before = current
        .as_ref()
        .map(|n| n.text.as_str())
        .unwrap_or_default();
    NoteProposalView {
        diff: diff::words(before, &proposal.text),
        changed,
        current,
        proposal,
    }
}

// Whether the note is not as the agent read it: changed or removed since,
// or, for a new note, a note by that name there now.
fn changed_since(proposal: &NoteProposal, current: Option<&notes::Note>) -> bool {
    match (&proposal.base, current) {
        (Some(base), Some(now)) => now.revision != *base,
        (Some(_), None) => true,
        (None, Some(_)) => true,
        (None, None) => false,
    }
}

pub(in crate::serve) fn view_of_approval(
    app: &App,
    actor: &Actor,
    approval: i64,
) -> ag_core::Result<NoteProposalView> {
    let proposal = with_db(app, |db| db.note_proposal_of(actor, approval))?;
    Ok(view(app, actor, proposal))
}

// The person accepts a proposal, as it is or with their own text, and the
// server writes the note. A note that changed since the agent read it is
// replaced only when `confirm` says so.
pub(in crate::serve) fn accept(
    app: &App,
    actor: &Actor,
    id: i64,
    how: &NoteAcceptance,
) -> ag_core::Result<NoteProposal> {
    let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let proposal = with_db(app, |db| {
        db.check_may_settle(actor, id)?;
        db.note_proposal(actor, id)
    })?;
    let owner = actor.person_id;
    let current = notes::read(&app.home, owner, &proposal.name).ok();
    if changed_since(&proposal, current.as_ref()) && !how.confirm {
        let why = match (&proposal.base, &current) {
            (Some(_), Some(_)) => {
                format!("the note {} changed since the agent read it", proposal.name)
            }
            (Some(_), None) => format!("the note {} is gone now", proposal.name),
            _ => format!("a note named {} is there now", proposal.name),
        };
        return Err(ag_core::Error::conflict(format!(
            "{why}: accepting replaces what is there now, so confirm it \
             (`ag note accept {id} --yes`, or tick the box on the approvals page)"
        )));
    }
    let text = how.text.as_deref().unwrap_or(&proposal.text);
    let edited = text != proposal.text;
    let name = current
        .as_ref()
        .map(|n| n.name.clone())
        .unwrap_or_else(|| proposal.name.clone());
    let diagrams = crate::mermaid::check(text);
    if let Some(refused) = crate::mermaid::refusal(&name, &diagrams) {
        return Err(ag_core::Error::invalid(refused));
    }
    let text = super::notes::checked_text(app, actor, &name, text)?;
    let base = match &current {
        Some(note) => Base::Revision(&note.revision),
        None => Base::New,
    };
    let written = notes::put(&app.home, owner, &name, &text, base)?;
    if written.changed {
        let action = if written.created {
            "note.create"
        } else {
            "note.write"
        };
        let author = Author::Accepted {
            proposer: &proposal.proposed_by,
            by: actor,
        };
        app.wrote_by(actor, &author, action, &written.file);
        if let Err(e) = index::update(&app.home, owner, &written.name) {
            eprintln!("ag: cannot index the note {}: {e}", written.name);
        }
    }
    with_db(app, |db| {
        db.settle_note_proposal(
            actor,
            id,
            Some((&written.revision, edited)),
            how.note.as_deref(),
        )
    })
}

pub(in crate::serve) fn decline(
    app: &App,
    actor: &Actor,
    id: i64,
    note: Option<&str>,
) -> ag_core::Result<NoteProposal> {
    with_db(app, |db| db.settle_note_proposal(actor, id, None, note))
}

async fn proposed(
    State(app): Shared,
    viewer: crate::serve::Viewer,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(input): Json<NewNoteProposal>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || match propose(&app, &actor, &name, &input) {
        Ok(proposal) => (StatusCode::CREATED, Json(proposal)).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default)]
    all: bool,
}

#[derive(Serialize)]
struct Listed {
    proposals: Vec<NoteProposal>,
}

async fn list(
    State(app): Shared,
    viewer: crate::serve::Viewer,
    Query(query): Query<ListQuery>,
) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match with_db(&app, |db| db.note_proposals(&actor, query.all)) {
            Ok(proposals) => Json(Listed { proposals }).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn show(State(app): Shared, viewer: crate::serve::Viewer, Path(id): Path<i64>) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match with_db(&app, |db| db.note_proposal(&actor, id)) {
            Ok(proposal) => Json(view(&app, &actor, proposal)).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn show_of(
    State(app): Shared,
    viewer: crate::serve::Viewer,
    Path(approval): Path<i64>,
) -> Response {
    let actor = match reader(viewer) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || match view_of_approval(&app, &actor, approval) {
        Ok(found) => Json(found).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

// A person's own token decides; an agent session's is refused.
fn person(viewer: crate::serve::Viewer, headers: &HeaderMap) -> Result<Actor, Response> {
    let actor = writer(viewer, headers)?;
    if actor.agent.is_some() {
        return Err(problem(
            StatusCode::FORBIDDEN,
            "an agent never accepts a change to a note: its person does",
        ));
    }
    Ok(actor)
}

async fn accepted(
    State(app): Shared,
    viewer: crate::serve::Viewer,
    headers: HeaderMap,
    Path(id): Path<i64>,
    input: Option<Json<NoteAcceptance>>,
) -> Response {
    let actor = match person(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let how = input.map(|Json(how)| how).unwrap_or_default();
    blocking(move || match accept(&app, &actor, id, &how) {
        Ok(proposal) => Json(proposal).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

#[derive(Deserialize, Default)]
struct Decline {
    #[serde(default)]
    note: Option<String>,
}

async fn declined(
    State(app): Shared,
    viewer: crate::serve::Viewer,
    headers: HeaderMap,
    Path(id): Path<i64>,
    input: Option<Json<Decline>>,
) -> Response {
    let actor = match person(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let input = input.map(|Json(input)| input).unwrap_or_default();
    blocking(
        move || match decline(&app, &actor, id, input.note.as_deref()) {
            Ok(proposal) => Json(proposal).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}
