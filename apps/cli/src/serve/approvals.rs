// The approvals page: the questions agents ask people, with a yes and a no
// for each one the viewer may decide, then the ones answered lately, then
// each project's approval rules, with a form for a person who writes in it.
// A decision or a change of rules is a form post from this page, checked as
// one of this site's own pages, and it is the signed-in person's, never an
// agent's.

use super::{App, Shared, Viewer, blocking, home_crumb, render, same_origin};
use crate::view::{self, Ago, Badge, Crumb, Layout};
use ag_core::ErrorKind;
use ag_core::gate::Rules;
use ag_core::server::Actor;
use ag_core::server::db::{Approval, ApprovalFilter, ApprovalState, Db, Level, Reach};
use askama::Template;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

const ANSWERED_SHOWN: usize = 20;

pub(super) struct ApprovalRow {
    pub(super) id: i64,
    // What a yes lets happen, in the words of a notice.
    pub(super) what: String,
    // The first line of what the agent asks, as the agent sent it.
    pub(super) subject: String,
    // The rest of a subject that runs over more than one line.
    pub(super) more: Option<String>,
    pub(super) details: String,
    pub(super) project: String,
    // The agent session that asks.
    pub(super) session: String,
    pub(super) kind: &'static str,
    // What a yes does, where the kind alone does not say it.
    pub(super) does: &'static str,
    pub(super) badge: Badge,
    pub(super) asked_by: view::Who,
    pub(super) when: Ago,
    // Who decided it, and their note.
    pub(super) answer: Option<String>,
    pub(super) may_decide: bool,
    // Who decides it, for a viewer who may not.
    pub(super) decider: String,
    // A proposed tag that still waits: its chip and the agents' reasons.
    pub(super) tag: Option<TagCard>,
    // A proposed change to one of the viewer's notes, as a word diff.
    pub(super) note: Option<NoteChange>,
}

// What a person reads to decide a proposed tag, and the tags it may be
// approved as an alias of.
pub(super) struct TagCard {
    pub(super) chip: view::TagChip,
    pub(super) reasons: Vec<TagReason>,
    pub(super) tags: Vec<String>,
}

pub(super) struct TagReason {
    pub(super) by: String,
    pub(super) reason: String,
    pub(super) when: Ago,
}

// The card of a tag question that waits, or none.
fn tag_card(db: &Db, now: i64, a: &Approval) -> Option<TagCard> {
    if a.kind != ag_core::server::db::ApprovalKind::Tag || a.state != ApprovalState::Pending {
        return None;
    }
    let proposal = db
        .tag_proposals()
        .ok()?
        .into_iter()
        .find(|p| p.approval == a.id)?;
    let description = proposal
        .reasons
        .first()
        .map(|r| r.reason.clone())
        .unwrap_or_default();
    Some(TagCard {
        chip: view::TagChip {
            name: proposal.tag,
            description,
            pending: true,
        },
        reasons: proposal
            .reasons
            .into_iter()
            .map(|r| TagReason {
                by: r.by,
                reason: r.reason,
                when: view::ago(now, r.at),
            })
            .collect(),
        tags: db
            .tags()
            .unwrap_or_default()
            .into_iter()
            .filter(|t| t.state == ag_core::server::db::TagState::Approved)
            .map(|t| t.name)
            .collect(),
    })
}

pub(super) struct NoteChange {
    // Each run of words with its class: same, removed or added.
    pub(super) pieces: Vec<(&'static str, String)>,
    // The note changed, went or came since the agent read it.
    pub(super) changed: bool,
    // The proposed text, for an edit before accepting.
    pub(super) text: String,
}

// One project's approval rules as the page shows them.
pub(super) struct RulesRow {
    pub(super) project: String,
    pub(super) branches: String,
    pub(super) commands: String,
    pub(super) secrets: String,
    pub(super) green_merges: bool,
    // Who changed them last, and when.
    pub(super) changed: Option<(String, Ago)>,
    pub(super) may_change: bool,
}

impl RulesRow {
    pub(super) fn is_empty(&self) -> bool {
        self.branches.is_empty()
            && self.commands.is_empty()
            && self.secrets.is_empty()
            && !self.green_merges
    }
}

#[derive(Template)]
#[template(path = "approvals.html")]
struct ApprovalsPage {
    layout: Layout,
    open: Vec<ApprovalRow>,
    answered: Vec<ApprovalRow>,
    rules: Vec<RulesRow>,
    // A message after a decision that the server refused.
    error: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct RulesForm {
    #[serde(default)]
    branches: String,
    #[serde(default)]
    commands: String,
    #[serde(default)]
    secrets: String,
    // A checkbox: present when ticked.
    #[serde(default)]
    green_merges: Option<String>,
}

// One entry a line; blank lines and the space around an entry go.
fn entries(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

#[derive(Deserialize)]
pub(super) struct DecideForm {
    #[serde(default)]
    note: String,
    // A proposed tag approved as an alias of this tag, or under this name.
    #[serde(default)]
    to: String,
    // A note question's edited text, when the person changed it first.
    #[serde(default)]
    text: Option<String>,
    // A checkbox: present when ticked, to replace a note that changed.
    #[serde(default)]
    confirm: Option<String>,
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
    let (subject, more) = a.subject.split_once('\n').unwrap_or((&a.subject, ""));
    let answer = a.decided_by.as_ref().map(|who| match &a.note {
        Some(note) => format!("{who}: {note}"),
        None => who.clone(),
    });
    ApprovalRow {
        id: a.id,
        what: a.what(),
        subject: subject.to_string(),
        more: (!more.trim().is_empty()).then(|| more.to_string()),
        details: a.details.clone(),
        project: a.project.clone(),
        session: a.session.clone(),
        kind: a.kind.as_str(),
        does: super::inbox::kind_of(a.kind).unwrap_or(a.kind.as_str()),
        badge: badge(a.state),
        asked_by: view::Who::new(a.asked_by.clone()),
        when: view::ago(now, a.decided_at.unwrap_or(a.created_at)),
        answer,
        may_decide: viewer
            .0
            .as_ref()
            .is_some_and(|by| db.may_decide_approval(by, a)),
        decider: match a.kind {
            ag_core::server::db::ApprovalKind::Secret
            | ag_core::server::db::ApprovalKind::Skill
            | ag_core::server::db::ApprovalKind::Room => a.person.clone(),
            ag_core::server::db::ApprovalKind::Tag => db
                .tag_deciders(a.id)
                .map(|people| people.join(" or "))
                .unwrap_or_else(|_| a.person.clone()),
            ag_core::server::db::ApprovalKind::Note => a.person.clone(),
            _ => format!("anyone who writes in {}", a.project),
        },
        tag: tag_card(db, now, a),
        note: None,
    }
}

// The diff of a proposed note change, for its person alone.
fn note_change(app: &App, viewer: &Viewer, id: i64) -> Option<NoteChange> {
    use ag_core::notes::diff::Part;
    let actor = viewer.0.as_ref()?;
    let view = super::api::note_proposals::view_of_approval(app, actor, id).ok()?;
    if actor.agent.is_some() {
        return None;
    }
    let pieces = view
        .diff
        .into_iter()
        .map(|p| {
            let class = match p.part {
                Part::Same => "same",
                Part::Removed => "removed",
                Part::Added => "added",
            };
            (class, p.text)
        })
        .collect();
    Some(NoteChange {
        pieces,
        changed: view.changed,
        text: view.proposal.text,
    })
}

// The questions the viewer reads that still wait for a person's yes or no,
// newest first, and the ones answered lately. A yes the agent has not used
// yet is answered: it leads that list, and every one of them shows, since
// the agent may still use it.
pub(super) fn rows(
    app: &App,
    viewer: &Viewer,
    project: Option<&str>,
) -> ag_core::Result<(Vec<ApprovalRow>, Vec<ApprovalRow>)> {
    let mode = &app.server;
    let reach = app.reach(viewer)?;
    let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
    // All of the open ones, and the newest of those that are over.
    let mut found = db.approvals(None, ApprovalFilter::Open)?;
    found.extend(
        db.approvals(None, ApprovalFilter::All)?
            .into_iter()
            .filter(|a| a.state.is_final()),
    );
    let now = view::now();
    let shown: Vec<&Approval> = found
        .iter()
        .filter(|a| reach.can(&a.project, Level::Read))
        .filter(|a| project.is_none_or(|p| p == a.project))
        .filter(|a| super::api::approvals::may_see(&db, viewer.0.as_ref(), a))
        .collect();
    let of = |state: ApprovalState| shown.iter().filter(move |a| a.state == state);
    let open = of(ApprovalState::Pending)
        .map(|a| row(&db, viewer, now, a))
        .collect();
    let answered = of(ApprovalState::Approved)
        .chain(
            shown
                .iter()
                .filter(|a| a.state.is_final())
                .take(ANSWERED_SHOWN),
        )
        .map(|a| row(&db, viewer, now, a))
        .collect();
    drop(db);
    // A note question shows its diff while it is open: the note is read
    // from disk, so the database is free meanwhile.
    let mut open: Vec<ApprovalRow> = open;
    for row in open.iter_mut().filter(|r| r.kind == "note") {
        row.note = note_change(app, viewer, row.id);
    }
    Ok((open, answered))
}

// The questions that wait for this person's yes or no, newest first.
pub(super) fn to_decide(db: &Db, reach: &Reach, by: &Actor) -> ag_core::Result<Vec<Approval>> {
    let mut found = Vec::new();
    for approval in db.approvals(None, ApprovalFilter::Open)? {
        if reach.can(&approval.project, Level::Read)
            && db.sees_approval(by, &approval)?
            && db.decides_approval(by, &approval)?
        {
            found.push(approval);
        }
    }
    Ok(found)
}

// The agent that asks, by its name in the project's crew, or else by its
// harness, with its person and its machine.
pub(super) fn asker(db: &Db, a: &Approval) -> view::Who {
    let named = db.session_agent_name(&a.session, &a.project).ok().flatten();
    view::Who::new(match (named, a.asked_by.split_once(',')) {
        (Some(own), Some((_, rest))) => format!("@{},{rest}", own.name),
        _ => a.asked_by.clone(),
    })
}

// The approval rules of every project the viewer reads. Only a person, never
// an agent's session, gets a form, and only where they write.
fn rules_rows(app: &App, viewer: &Viewer) -> ag_core::Result<Vec<RulesRow>> {
    let mode = &app.server;
    let Some(actor) = &viewer.0 else {
        return Ok(Vec::new());
    };
    let reach = app.reach(viewer)?;
    let projects = reach.readable(ag_core::docs::projects(&app.home)?);
    let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
    let now = view::now();
    projects
        .into_iter()
        .map(|project| {
            let found = db.approval_rules(actor, &project)?;
            let changed = found
                .changed_by
                .zip(found.changed_at)
                .map(|(who, at)| (who, view::ago(now, at)));
            Ok(RulesRow {
                may_change: actor.agent.is_none() && reach.can(&project, Level::Write),
                branches: found.rules.branches.join("\n"),
                commands: found.rules.commands.join("\n"),
                secrets: found.rules.secrets.join("\n"),
                green_merges: found.rules.green_merges,
                changed,
                project,
            })
        })
        .collect()
}

pub(super) async fn page(State(app): Shared, viewer: Viewer) -> Response {
    blocking(move || render_page(&app, &viewer, None)).await
}

fn render_page(app: &App, viewer: &Viewer, error: Option<String>) -> Response {
    super::side::load();
    let (open, mut answered) = match rows(app, viewer, None) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let rules = match rules_rows(app, viewer) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    // A question that waits shows in full who asks it.
    view::tell_apart(answered.iter_mut().map(|a| &mut a.asked_by));
    let waiting = open.iter().filter(|r| r.may_decide).count();
    let layout = Layout::new("Approvals", vec![home_crumb(), Crumb::here("Approvals")])
        .with_badge(waiting)
        .with_section("approvals")
        .headed();
    let mut response = render(ApprovalsPage {
        layout,
        open,
        answered,
        rules,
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
    // "always" says yes to a room question and lets the agent open rooms
    // on its own from now on. "alias" and "rename" approve a proposed tag
    // as an alias of a tag in use, or under another name; "edit" accepts a
    // proposed note change with the person's own text.
    let (yes, always) = match action.as_str() {
        "approve" | "alias" | "rename" | "edit" => (true, false),
        "always" => (true, true),
        "deny" => (false, false),
        _ => {
            return app.fail(
                StatusCode::NOT_FOUND,
                "no such answer: approve, always, alias, rename, edit or deny",
            );
        }
    };
    blocking(move || {
        let mode = &app.server;
        let Some(actor) = viewer.0.clone() else {
            return app.fail(StatusCode::UNAUTHORIZED, "sign in to answer");
        };
        let note = input.note.trim();
        let note_given = (!note.is_empty()).then_some(note);
        let question = {
            let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
            db.approval(id)
                .ok()
                .filter(|a| super::api::approvals::may_see(&db, Some(&actor), a))
        };
        let kind = question.as_ref().map(|a| a.kind);
        let tag_question = question.filter(|a| a.kind == ag_core::server::db::ApprovalKind::Tag);
        let to = input.to.trim().trim_start_matches('#').to_string();
        let decided = if kind == Some(ag_core::server::db::ApprovalKind::Note) {
            if always || action == "alias" || action == "rename" {
                Err(ag_core::Error::invalid(
                    "a proposed note change is accepted or declined",
                ))
            } else {
                decide_note(&app, &actor, id, yes, &input, note_given)
            }
        } else if action == "edit" {
            Err(ag_core::Error::invalid("only a proposed note change is edited"))
        } else if let Some(question) = tag_question {
            let tag = question.subject.trim_start_matches('#').to_string();
            let renamed = match action.as_str() {
                "alias" => Some(ag_core::server::db::TagDecision::AliasOf(to.clone())),
                "rename" => Some(ag_core::server::db::TagDecision::RenameTo(to.clone())),
                _ => None,
            };
            if let Some(decision) = renamed {
                if to.is_empty() {
                    Err(ag_core::Error::invalid(
                        "name the tag to approve it as: a tag in use for an alias, a new name for a rename",
                    ))
                } else {
                    super::api::tags::decide(
                        &app,
                        &Viewer(Some(actor.clone())),
                        &tag,
                        &decision,
                        note_given,
                    )
                    .map(|d| d.approval)
                }
            } else if always {
                Err(ag_core::Error::invalid(
                    "a proposed tag is approved or denied, never always",
                ))
            } else {
                super::api::tags::decide_question(
                    &app,
                    &Viewer(Some(actor.clone())),
                    &question,
                    yes,
                    note_given,
                )
            }
        } else if action == "alias" || action == "rename" {
            Err(ag_core::Error::invalid(
                "only a proposed tag is approved as an alias or under another name",
            ))
        } else {
            let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
            let note = note_given;
            if always {
                db.approve_room_always(&actor, id, note)
            } else {
                db.decide_approval(&actor, id, yes, note)
            }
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

// A proposed note change, accepted as it is or with the person's own text,
// or declined. "Always" is no answer to it.
fn decide_note(
    app: &App,
    actor: &ag_core::server::Actor,
    id: i64,
    yes: bool,
    input: &DecideForm,
    note: Option<&str>,
) -> ag_core::Result<Approval> {
    let proposal = super::api::approvals::with_db(app, |db| db.note_proposal_of(actor, id))?;
    if yes {
        let how = ag_core::remote::NoteAcceptance {
            text: input.text.as_ref().map(|t| t.replace("\r\n", "\n")),
            confirm: input.confirm.is_some(),
            note: note.map(str::to_string),
        };
        super::api::note_proposals::accept(app, actor, proposal.id, &how)?;
    } else {
        super::api::note_proposals::decline(app, actor, proposal.id, note)?;
    }
    super::api::approvals::with_db(app, |db| db.approval(id))
}

// A person sets a project's approval rules from the page's form, all three
// lists at once. The store refuses an agent's session and anyone who does
// not write in the project.
pub(super) async fn set_rules(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(project): Path<String>,
    Form(input): Form<RulesForm>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return (
            StatusCode::FORBIDDEN,
            "Approval rules are changed only from this site's own pages.",
        )
            .into_response();
    }
    blocking(move || {
        let mode = &app.server;
        let Some(actor) = viewer.0.clone() else {
            return app.fail(StatusCode::UNAUTHORIZED, "sign in to change approval rules");
        };
        let rules = Rules {
            branches: entries(&input.branches),
            commands: entries(&input.commands),
            secrets: entries(&input.secrets),
            green_merges: input.green_merges.is_some(),
        };
        let set = {
            let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
            db.set_approval_rules(&actor, &project, &rules)
        };
        match set {
            Ok(_) => Redirect::to(&format!("/approvals#rules-{project}")).into_response(),
            Err(e) if e.kind() == ErrorKind::Invalid => {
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

#[cfg(test)]
mod tests {
    use super::entries;

    #[test]
    fn one_entry_a_line() {
        assert_eq!(entries(" main \r\n\n release/*\n"), ["main", "release/*"]);
        assert!(entries("  \n").is_empty());
    }
}
