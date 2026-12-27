// The approvals page: the questions agents ask people in a list, and beside it
// the one that is open, with a yes and a no when the viewer may decide it.
// Each project's approval rules are a tab of it, with a form for a person who
// writes there.
// A decision or a change of rules is a form post from this page, checked as
// one of this site's own pages, and it is the signed-in person's, never an
// agent's.

use super::api::doc_requests::gone;
use super::split::{self, Left, Mark};
use super::{App, Shared, Viewer, blocking, home_crumb, inbox, render, same_origin, side};
use crate::view::{self, Ago, Crumb, Layout};
use ag_core::ErrorKind;
use ag_core::gate::Rules;
use ag_core::server::Actor;
use ag_core::server::db::{
    Approval, ApprovalFilter, ApprovalKind, ApprovalState, Db, DocRequest, Level, Reach,
};
use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use std::collections::HashMap;

const ANSWERED_SHOWN: usize = 20;
// An answer stays under the questions that wait for this long.
const LATELY: i64 = 24 * 3600;

pub(super) struct ApprovalRow {
    pub(super) id: i64,
    // What a yes lets happen, in the words of a notice.
    pub(super) what: String,
    pub(super) subject: Subject,
    // All of it.
    pub(super) ask: String,
    pub(super) details: String,
    // Empty for a question about a doc in the user scope.
    pub(super) project: String,
    pub(super) place: String,
    pub(super) place_mark: side::Mark,
    // The agent session that asks.
    pub(super) session: String,
    pub(super) kind: &'static str,
    pub(super) heading: &'static str,
    pub(super) state: ApprovalState,
    pub(super) mark: Mark,
    // The color of a question that waits is for those who may answer it.
    pub(super) ground: &'static str,
    // The agent by its name in the crew. A list shortens it.
    pub(super) asked_by: view::Who,
    pub(super) asked: Ago,
    // When it was decided or lapsed, or else asked.
    pub(super) when: Ago,
    at: i64,
    // What expires first is at the top, and then the newest.
    order: (i64, std::cmp::Reverse<i64>),
    pub(super) left: Option<Left>,
    // Who decided it, and their note.
    pub(super) answer: Option<String>,
    pub(super) may_decide: bool,
    // Who decides it, for a viewer who may not.
    pub(super) decider: String,
    // A proposed tag that still waits: its chip and the agents' reasons.
    pub(super) tag: Option<TagCard>,
    // A proposed change to one of the viewer's notes, as a word diff.
    pub(super) note: Option<NoteChange>,
    // The doc that a doc question is about.
    pub(super) doc: Option<DocQuestion>,
}

// A question about files of a doc. A list only leads to it: the yes is given
// on the doc's page, beside the text that it is for.
pub(super) struct DocQuestion {
    pub(super) request: DocRequest,
    pub(super) title: String,
}

impl DocQuestion {
    // The caller may hold the database, and this reads nothing from disk.
    pub(super) fn of(db: &Db, a: &Approval) -> Option<DocQuestion> {
        if a.kind != ApprovalKind::Doc {
            return None;
        }
        let request = db.doc_request(a.id).ok()?;
        Some(DocQuestion {
            title: request.doc.clone(),
            request,
        })
    }

    // Puts the title of the doc in place of its name.
    pub(super) fn read_title(&mut self, app: &App) {
        let r = &self.request;
        if let Ok(doc) = ag_core::docs::find(&app.home, r.scope(), &r.doc) {
            self.title = doc.title();
        }
    }

    pub(super) fn href(&self) -> String {
        format!("{}#a3t_request-{}", self.request.page(), self.request.id)
    }

    pub(super) fn subject(&self) -> Subject {
        Subject {
            title: format!("Approve this {}?", self.request.label),
            line: Some(self.title.clone()),
            exact: false,
        }
    }

    pub(super) fn files(&self) -> Vec<(String, String)> {
        let page = self.request.page();
        self.request
            .files
            .iter()
            .map(|f| match f.path.as_str() {
                ag_core::docs::INDEX => (self.title.clone(), page.clone()),
                path => (
                    path.to_string(),
                    format!("{page}/preview/{}", super::docs::href_path(path)),
                ),
            })
            .collect()
    }
}

// What a row calls a question: a command as the agent sent it, or else what
// a yes lets happen. A script has no line that says it all, so it is called
// one, with the first line that does something under it.
pub(super) struct Subject {
    pub(super) title: String,
    pub(super) line: Option<String>,
    // The title is a command.
    pub(super) exact: bool,
}

impl Subject {
    pub(super) fn of(a: &Approval) -> Subject {
        let exact = matches!(a.kind, ApprovalKind::Merge | ApprovalKind::Step);
        let lines: Vec<&str> = a.subject.trim_end().lines().collect();
        match lines[..] {
            [_, _, ..] if exact => {
                let sets_up = |l: &&&str| {
                    let l = l.trim_start();
                    l.is_empty() || l.starts_with('#') || l.starts_with("set -")
                };
                let line = lines.iter().find(|l| !sets_up(l)).unwrap_or(&lines[0]);
                Subject {
                    title: format!("Script, {} lines", lines.len()),
                    line: Some(line.to_string()),
                    exact: false,
                }
            }
            _ => Subject {
                title: match exact {
                    true => lines.first().unwrap_or(&"").to_string(),
                    false => a.what(),
                },
                line: None,
                exact,
            },
        }
    }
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

// The part of the page that shows.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Waiting,
    Answered,
    Rules,
}

struct Group {
    id: &'static str,
    title: &'static str,
    rows: Vec<ApprovalRow>,
}

#[derive(Template)]
#[template(path = "approvals.html")]
struct ApprovalsPage<'a> {
    layout: Layout,
    split_script: &'static str,
    tab: Tab,
    // How many the viewer may decide, as the sidebar counts them.
    waiting: usize,
    groups: &'a [Group],
    // The question in the pane.
    open: Option<&'a ApprovalRow>,
    // The address names a question, so a narrow window shows it.
    reading: bool,
    // It names one that is not here.
    missing: Option<i64>,
    // The question that was answered to come here, and how it stands.
    answered: Option<String>,
    rules: Vec<RulesRow>,
    // Why the server refused an answer or a change of rules.
    error: Option<String>,
}

impl ApprovalsPage<'_> {
    fn is_open(&self, id: &i64) -> bool {
        self.open.is_some_and(|o| o.id == *id)
    }
}

#[derive(Deserialize)]
pub(super) struct Asked {
    #[serde(default)]
    show: String,
    answered: Option<i64>,
}

// What a request for the page asks to see.
#[derive(Default)]
struct Sight {
    tab: Tab,
    id: Option<i64>,
    answered: Option<i64>,
    error: Option<String>,
}

// Where a question is on the web.
pub(super) fn href(id: i64) -> String {
    format!("/approvals/{id}")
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
    // The page that the answer came from, "inbox" or this one.
    #[serde(default)]
    from: String,
    // The state of the question on the page that the answer was given on.
    #[serde(default)]
    seen: String,
}

fn mark(kind: ApprovalKind, state: ApprovalState) -> Mark {
    let (icon, word, class) = match state {
        ApprovalState::Denied if kind == ApprovalKind::Doc => ("cross", "sent back", "no"),
        ApprovalState::Expired if kind == ApprovalKind::Doc => ("dash", "closed", "over"),
        ApprovalState::Pending => ("clock", "waits", "attn"),
        ApprovalState::Approved => ("check", "approved", "ok"),
        ApprovalState::Used => ("check", "approved and used", "ok"),
        ApprovalState::Denied => ("cross", "denied", "no"),
        ApprovalState::Expired => ("dash", "expired", "over"),
    };
    Mark { icon, word, class }
}

fn heading(kind: ApprovalKind) -> &'static str {
    match kind {
        ApprovalKind::Merge => "Wants to merge",
        ApprovalKind::Step => "Wants to run a command",
        ApprovalKind::Secret => "Wants to use secrets",
        ApprovalKind::Skill => "Wants to change shared skills and rules",
        ApprovalKind::Room => "Wants to open a mail room",
        ApprovalKind::Tag => "Wants to add a tag",
        ApprovalKind::Note => "Wants to change your note",
        ApprovalKind::Doc => "Wants your approval of a doc",
        ApprovalKind::Other => "Asks what this ag does not know",
    }
}

// Where a question belongs, as a list names it.
pub(super) fn place(project: &str) -> &str {
    if project.is_empty() {
        super::docs::OWN_DOCS
    } else {
        project
    }
}

pub(super) fn row(db: &Db, viewer: &Viewer, now: i64, a: &Approval) -> ApprovalRow {
    let expires = (a.state == ApprovalState::Pending && !a.is_lasting()).then_some(a.expires_at);
    let lapsed = a.state == ApprovalState::Expired && a.expires_at <= now;
    let at = a
        .decided_at
        .unwrap_or(if lapsed { a.expires_at } else { a.created_at });
    let may_decide = viewer
        .0
        .as_ref()
        .is_some_and(|by| db.may_decide_approval(by, a));
    let doc = DocQuestion::of(db, a);
    let answer = a.decided_by.as_ref().map(|who| match &a.note {
        Some(note) => format!("{who}: {note}"),
        None => who.clone(),
    });
    let doc_is_private = doc.as_ref().is_some_and(|d| d.request.user);
    ApprovalRow {
        id: a.id,
        what: a.what(),
        subject: Subject::of(a),
        doc,
        ask: a.subject.trim_end().to_string(),
        details: a.details.clone(),
        place_mark: side::Mark::of(place(&a.project)),
        place: place(&a.project).to_string(),
        project: a.project.clone(),
        session: a.session.clone(),
        kind: a.kind.as_str(),
        heading: heading(a.kind),
        state: a.state,
        mark: mark(a.kind, a.state),
        ground: match a.state {
            ApprovalState::Pending if !may_decide => "over",
            state => mark(a.kind, state).class,
        },
        asked_by: asker(db, a),
        asked: view::ago(now, a.created_at),
        when: view::ago(now, at),
        at,
        order: order(a),
        left: expires.map(|at| Left::of(now, at)),
        answer,
        may_decide,
        decider: match a.kind {
            ag_core::server::db::ApprovalKind::Secret
            | ag_core::server::db::ApprovalKind::Skill
            | ag_core::server::db::ApprovalKind::Room => a.person.clone(),
            ag_core::server::db::ApprovalKind::Tag => db
                .tag_deciders(a.id)
                .map(|people| people.join(" or "))
                .unwrap_or_else(|_| a.person.clone()),
            ag_core::server::db::ApprovalKind::Note => a.person.clone(),
            ApprovalKind::Doc if doc_is_private => a.person.clone(),
            _ => format!("anyone who writes in {}", a.project),
        },
        tag: tag_card(db, now, a),
        note: None,
    }
}

fn order(a: &Approval) -> (i64, std::cmp::Reverse<i64>) {
    let expires = if a.is_lasting() {
        i64::MAX
    } else {
        a.expires_at
    };
    (expires, std::cmp::Reverse(a.id))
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
    let gone = gone(&app.home, mode)?;
    let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
    // All of the open ones, and the newest of those that are over.
    let mut found = db.approvals(None, ApprovalFilter::Open)?;
    found.retain(|a| !gone.contains_key(&a.id));
    found.extend(
        db.approvals(None, ApprovalFilter::All)?
            .into_iter()
            .filter(|a| a.state.is_final()),
    );
    let now = view::now();
    let shown: Vec<&Approval> = found
        .iter()
        .filter(|a| reach.reads_queue(&a.project))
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
    let (mut open, mut answered): (Vec<ApprovalRow>, Vec<ApprovalRow>) = (open, answered);
    for row in open.iter_mut().filter(|r| r.kind == "note") {
        row.note = note_change(app, viewer, row.id);
    }
    for row in open.iter_mut().chain(&mut answered) {
        row.name_doc(app);
    }
    Ok((open, answered))
}

impl ApprovalRow {
    fn name_doc(&mut self, app: &App) {
        if let Some(doc) = &mut self.doc {
            doc.read_title(app);
            self.subject = doc.subject();
        }
    }
}

// The questions that wait for this person's yes or no, newest first.
// `gone` has those about a doc that is not there.
pub(super) fn to_decide(
    db: &Db,
    reach: &Reach,
    by: &Actor,
    gone: &HashMap<i64, String>,
) -> ag_core::Result<Vec<Approval>> {
    let mut found = Vec::new();
    for approval in db.approvals(None, ApprovalFilter::Open)? {
        if !gone.contains_key(&approval.id)
            && reach.reads_queue(&approval.project)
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

pub(super) async fn page(
    State(app): Shared,
    viewer: Viewer,
    Query(asked): Query<Asked>,
) -> Response {
    let sight = Sight::of(asked, None);
    blocking(move || render_page(&app, &viewer, sight)).await
}

pub(super) async fn one(
    State(app): Shared,
    viewer: Viewer,
    Path(id): Path<i64>,
    Query(asked): Query<Asked>,
) -> Response {
    let sight = Sight::of(asked, Some(id));
    blocking(move || render_page(&app, &viewer, sight)).await
}

pub(super) async fn rules(State(app): Shared, viewer: Viewer) -> Response {
    let sight = Sight {
        tab: Tab::Rules,
        ..Sight::default()
    };
    blocking(move || render_page(&app, &viewer, sight)).await
}

impl Sight {
    fn of(asked: Asked, id: Option<i64>) -> Sight {
        Sight {
            tab: match asked.show.as_str() {
                "answered" => Tab::Answered,
                _ => Tab::Waiting,
            },
            id,
            answered: asked.answered,
            error: None,
        }
    }
}

// A question that the viewer sees, however old it is.
fn seen(db: &Db, reach: &Reach, viewer: &Viewer, id: i64) -> ag_core::Result<Option<Approval>> {
    match db.approval(id) {
        Ok(a) => Ok(Some(a).filter(|a| {
            reach.reads_queue(&a.project)
                && super::api::approvals::may_see(db, viewer.0.as_ref(), a)
        })),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

// How a question that was just answered stands, in words.
pub(super) fn answer_given(app: &App, viewer: &Viewer, id: i64) -> ag_core::Result<Option<String>> {
    let reach = app.reach(viewer)?;
    let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
    let found = seen(&db, &reach, viewer, id)?;
    Ok(found.map(|a| {
        let word = mark(a.kind, a.state).word;
        format!("#{id} is {word}: {}", Subject::of(&a).title)
    }))
}

// One question in full, with its note change.
pub(super) fn in_full(app: &App, viewer: &Viewer, id: i64) -> ag_core::Result<Option<ApprovalRow>> {
    let reach = app.reach(viewer)?;
    let found = {
        let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
        seen(&db, &reach, viewer, id)?.map(|a| row(&db, viewer, view::now(), &a))
    };
    Ok(found.map(|mut row| {
        if row.kind == "note" && row.state == ApprovalState::Pending {
            row.note = note_change(app, viewer, id);
        }
        row.name_doc(app);
        row
    }))
}

// The list of a tab: what waits for the viewer, what waits for others and
// what was answered.
fn groups(tab: Tab, open: Vec<ApprovalRow>, answered: Vec<ApprovalRow>, now: i64) -> Vec<Group> {
    let mut groups = Vec::new();
    let mut add = |id, title, mut rows: Vec<ApprovalRow>| {
        if !rows.is_empty() {
            view::tell_apart(rows.iter_mut().map(|r| &mut r.asked_by));
            groups.push(Group { id, title, rows });
        }
    };
    if tab == Tab::Waiting {
        let (mut mine, mut theirs): (Vec<_>, Vec<_>) = open.into_iter().partition(|r| r.may_decide);
        mine.sort_by_key(|r| r.order);
        theirs.sort_by_key(|r| r.order);
        add("open", "Waiting for your yes", mine);
        add("others", "For someone else to answer", theirs);
    }
    let lately = |r: &ApprovalRow| {
        tab == Tab::Answered || r.state == ApprovalState::Approved || now - r.at < LATELY
    };
    let mut answered: Vec<_> = answered.into_iter().filter(lately).collect();
    answered.sort_by_key(|r| std::cmp::Reverse(r.at));
    add("answered", "Answered lately", answered);
    groups
}

fn render_page(app: &App, viewer: &Viewer, sight: Sight) -> Response {
    side::load();
    match lay_out(app, viewer, sight) {
        Ok(page) => page,
        Err(e) => app.fail_error(&e),
    }
}

fn lay_out(app: &App, viewer: &Viewer, sight: Sight) -> ag_core::Result<Response> {
    let (open, answered) = rows(app, viewer, None)?;
    let waiting = open.iter().filter(|r| r.may_decide).count();
    let groups = match sight.tab {
        Tab::Rules => Vec::new(),
        tab => groups(tab, open, answered, view::now()),
    };
    let first = groups
        .iter()
        .filter(|g| sight.tab == Tab::Answered || g.id != "answered")
        .find_map(|g| g.rows.first());
    let shown = match sight.id.or(first.map(|r| r.id)) {
        Some(id) => in_full(app, viewer, id)?,
        None => None,
    };
    let missing = sight.id.filter(|_| shown.is_none());
    let refused = sight.error.is_some();
    let layout = Layout::new("Approvals", vec![home_crumb(), Crumb::here("Approvals")])
        .with_badge(waiting)
        .with_section("approvals")
        .headed();
    let mut response = render(ApprovalsPage {
        layout,
        split_script: &crate::assets::SPLIT_JS.href,
        tab: sight.tab,
        waiting,
        groups: &groups,
        open: shown.as_ref(),
        reading: sight.id.is_some(),
        missing,
        answered: match sight.answered {
            Some(id) => answer_given(app, viewer, id)?,
            None => None,
        },
        rules: match sight.tab {
            Tab::Rules => rules_rows(app, viewer)?,
            _ => Vec::new(),
        },
        error: sight.error,
    });
    if refused {
        *response.status_mut() = StatusCode::CONFLICT;
    } else if missing.is_some() {
        *response.status_mut() = StatusCode::NOT_FOUND;
    }
    Ok(response)
}

// The questions that the viewer may decide, in the order of the page.
fn queue(app: &App, viewer: &Viewer) -> ag_core::Result<Vec<i64>> {
    let Some(by) = &viewer.0 else {
        return Ok(Vec::new());
    };
    let reach = app.reach(viewer)?;
    let gone = gone(&app.home, &app.server)?;
    let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut found = to_decide(&db, &reach, by, &gone)?;
    found.sort_by_key(order);
    Ok(found.iter().map(|a| a.id).collect())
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
        // The answer is to the question as it stood on the person's page.
        let now = question.as_ref().map(|a| a.state.as_str()).unwrap_or("gone");
        let moved = !input.seen.is_empty() && input.seen != now;
        let in_inbox = input.from == "inbox";
        let next = match in_inbox {
            true => inbox::after(&app, &viewer, id).map(|key| match key {
                Some(key) => format!("{}&", inbox::address(&key)),
                None => "/?".to_string(),
            }),
            false => queue(&app, &viewer).map(|all| match split::after(&all, &id) {
                Some(next) => format!("{}?", href(next)),
                None => "/approvals?".to_string(),
            }),
        };
        let tag_question = question.filter(|a| a.kind == ag_core::server::db::ApprovalKind::Tag);
        let to = input.to.trim().trim_start_matches('#').to_string();
        let decided = if moved {
            Err(ag_core::Error::conflict(format!(
                "approval {id} is {now} now, so your answer did not count"
            )))
        } else if kind == Some(ag_core::server::db::ApprovalKind::Note) {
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
            Ok(_) => {
                // The answer counts, so a list that cannot be read is no
                // failure of it.
                let next = next.unwrap_or_else(|_| match in_inbox {
                    true => "/?".to_string(),
                    false => "/approvals?".to_string(),
                });
                Redirect::to(&format!("{next}answered={id}")).into_response()
            }
            // A question that was answered or lapsed meanwhile shows the
            // page again with why; anything else is an error page.
            Err(e) if matches!(e.kind(), ErrorKind::Conflict | ErrorKind::Invalid) => {
                let error = Some(super::shown(&app.home, &e.to_string()));
                if in_inbox {
                    let sight = super::docs::Sight {
                        on: Some(inbox::approval_key(id)),
                        error,
                        ..Default::default()
                    };
                    return super::docs::render_index(&app, &viewer, sight);
                }
                let sight = Sight {
                    id: Some(id),
                    error,
                    ..Sight::default()
                };
                render_page(&app, &viewer, sight)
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
            Ok(_) => Redirect::to(&format!("/approvals/rules#rules-{project}")).into_response(),
            Err(e) if e.kind() == ErrorKind::Invalid => {
                let sight = Sight {
                    tab: Tab::Rules,
                    error: Some(super::shown(&app.home, &e.to_string())),
                    ..Sight::default()
                };
                render_page(&app, &viewer, sight)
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
