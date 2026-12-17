// Tags over the API: the vocabulary, which a person shapes, and the tags
// on docs and tasks, which anyone who may write the item changes. Tags are
// global, so the vocabulary routes sit outside every project; the routes
// that tag a doc, a task, a sheet or a page sit under its project and need
// writing there.
//
// A doc keeps its tags in its own frontmatter, `tags: [macos, rust]`, so a
// write of its text is checked here too, before it is saved, and a rename
// of a tag rewrites the `tags:` line of every doc that carries it.

use super::{WRITE_TURN, blocking, failed, reader, scope_of, writer};
use crate::serve::{App, Shared, Viewer};
use ag_core::docs::{self, Base, Scope};
use ag_core::server::Actor;
use ag_core::server::db::{Db, Proposed, Tag, TagDecision, TagProposal, Tagged};
use ag_core::tags as names;
use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub(super) fn mount(router: Router<Arc<App>>, at: &dyn Fn(&str) -> String) -> Router<Arc<App>> {
    router
        .route(&at("/tags"), get(list).post(add))
        .route(&at("/tags/{tag}"), get(show).put(describe))
        .route(&at("/tags/{tag}/aliases"), post(alias))
        .route(
            &at("/tags/{tag}/aliases/{alias}"),
            axum::routing::delete(unalias),
        )
        .route(&at("/tags/{tag}/rename"), post(rename))
        .route(&at("/tags/{tag}/retire"), post(retire))
        .route(&at("/tags/proposals"), get(open).post(proposed))
        .route(&at("/tags/{tag}/approve"), post(approve))
        .route(&at("/tags/{tag}/decline"), post(decline))
        .route(&at("/p/{project}/docs/{doc}/tags"), put(project_doc))
        .route(&at("/u/docs/{doc}/tags"), put(user_doc))
        .route(&at("/p/{project}/tasks/{id}/tags"), put(task))
        .route(&at("/p/{project}/sheets/{sheet}/tags"), put(sheet))
        .route(&at("/p/{project}/pages/{page}/tags"), put(page))
}

fn with_db<T>(app: &App, work: impl FnOnce(&Db) -> ag_core::Result<T>) -> ag_core::Result<T> {
    let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
    work(&db)
}

#[derive(Deserialize)]
pub(in crate::serve) struct NewTag {
    pub(in crate::serve) name: String,
    #[serde(default)]
    pub(in crate::serve) description: String,
}

#[derive(Deserialize)]
struct Description {
    description: String,
}

#[derive(Deserialize)]
struct NewAlias {
    alias: String,
}

#[derive(Deserialize)]
struct RenameTo {
    to: String,
}

// A change to an item's tags: `tags` sets them all; otherwise `remove`
// takes some off and `add` puts some on, after the ones it has.
#[derive(Deserialize, Default)]
pub(in crate::serve) struct TagChange {
    #[serde(default)]
    pub(in crate::serve) tags: Option<Vec<String>>,
    #[serde(default)]
    pub(in crate::serve) add: Vec<String>,
    #[serde(default)]
    pub(in crate::serve) remove: Vec<String>,
}

impl TagChange {
    fn apply(&self, current: &[String]) -> Vec<String> {
        match &self.tags {
            Some(tags) => tags.clone(),
            None => names::Change {
                add: self.add.clone(),
                remove: self.remove.clone(),
            }
            .apply(current),
        }
    }
}

#[derive(Serialize)]
pub(in crate::serve) struct DocTagged {
    pub(in crate::serve) tags: Vec<String>,
    pub(in crate::serve) revision: String,
    pub(in crate::serve) changed: bool,
}

#[derive(Serialize)]
struct RenameDone {
    from: String,
    to: String,
    merged: bool,
    // The docs whose `tags:` line now names the new tag.
    docs: usize,
}

// The text a doc write saves: its `tags:` checked against the vocabulary,
// with every name as the tag it means. A tag the doc had already passes,
// so a doc that keeps a retired tag can still be written. A text whose
// tags need no change is saved as it came.
pub(super) fn checked_doc_text(
    app: &App,
    viewer: &Viewer,
    project: Option<&str>,
    name: &str,
    text: &str,
) -> ag_core::Result<String> {
    let wanted = names::doc_tags(text);
    let before = match docs::find(&app.home, scope_of(project), name) {
        Ok(doc) => names::doc_tags(&docs::read(&doc)?),
        Err(_) => Vec::new(),
    };
    if wanted.is_empty() {
        return Ok(text.to_string());
    }
    let actor = actor_of(viewer)?;
    let tags = with_db(app, |db| db.check_tags(actor, &wanted, &before))
        .map_err(|e| ag_core::Error::invalid(format!("{name}: {e}")))?;
    if tags == wanted {
        return Ok(text.to_string());
    }
    Ok(names::with_doc_tags(text, &tags))
}

fn actor_of(viewer: &Viewer) -> ag_core::Result<&Actor> {
    viewer
        .0
        .as_ref()
        .ok_or_else(|| ag_core::Error::permission("this write needs a token"))
}

// Changes one doc's tags, and only its `tags:` line.
pub(in crate::serve) fn tag_doc(
    app: &App,
    viewer: &Viewer,
    project: Option<&str>,
    name: &str,
    change: &TagChange,
) -> ag_core::Result<DocTagged> {
    let actor = actor_of(viewer)?;
    let scope = scope_of(project);
    let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let doc = docs::find(&app.home, scope, name).map_err(|e| docs::rules_not_doc(name, e))?;
    let text = docs::read(&doc)?;
    let before = names::doc_tags(&text);
    let tags = with_db(app, |db| {
        db.check_tags(actor, &change.apply(&before), &before)
    })?;
    let updated = names::with_doc_tags(&text, &tags);
    let put = docs::put(
        &app.home,
        scope,
        name,
        &updated,
        Base::Revision(&docs::revision(&text)),
    )?;
    if put.changed {
        app.wrote(viewer, "doc.tag", &put.doc.path);
    }
    Ok(DocTagged {
        tags,
        revision: put.revision,
        changed: put.changed,
    })
}

// Renames a tag everywhere: the vocabulary, tasks, and the `tags:` line of
// every doc in every scope that carries it, each as its own write in the
// doc's history.
fn rename_everywhere(
    app: &App,
    viewer: &Viewer,
    from: &str,
    to: &str,
) -> ag_core::Result<RenameDone> {
    let actor = actor_of(viewer)?;
    let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let renamed = with_db(app, |db| db.rename_tag(actor, from, to))?;
    let docs = retag_docs(app, viewer, &renamed.from, Some(&renamed.to))?;
    Ok(RenameDone {
        from: renamed.from,
        to: renamed.to,
        merged: renamed.merged,
        docs,
    })
}

// Moves a tag on every doc in every scope that carries it to another tag,
// or with none takes it off them, each doc as its own write in its history.
// The caller holds the write turn. Answers how many docs changed.
fn retag_docs(app: &App, viewer: &Viewer, from: &str, to: Option<&str>) -> ag_core::Result<usize> {
    let mut scopes: Vec<Option<String>> = vec![None];
    scopes.extend(docs::projects(&app.home)?.into_iter().map(Some));
    let mut moved = 0;
    for project in &scopes {
        let scope = match project {
            Some(p) => Scope::Project(p),
            None => Scope::User,
        };
        let Ok(listing) = docs::docs(&app.home, scope) else {
            continue;
        };
        for doc in listing.items {
            let Ok(text) = docs::read(&doc) else {
                continue;
            };
            let before = names::doc_tags(&text);
            let carries = before
                .iter()
                .any(|t| names::normalize(t).is_ok_and(|t| t == from));
            if !carries {
                continue;
            }
            let mut tags: Vec<String> = Vec::new();
            for tag in &before {
                let tag = match names::normalize(tag) {
                    Ok(t) if t == from => match to {
                        Some(to) => to.to_string(),
                        None => continue,
                    },
                    Ok(t) => t,
                    Err(_) => tag.clone(),
                };
                if !tags.contains(&tag) {
                    tags.push(tag);
                }
            }
            let updated = names::with_doc_tags(&text, &tags);
            match docs::put(
                &app.home,
                scope,
                &doc.name,
                &updated,
                Base::Revision(&docs::revision(&text)),
            ) {
                Ok(put) if put.changed => {
                    app.wrote(viewer, "doc.tag", &put.doc.path);
                    moved += 1;
                }
                Ok(_) => {}
                Err(e) => eprintln!("ag: #{from} stays on {} for now: {e}", doc.path.display()),
            }
        }
    }
    Ok(moved)
}

// What deciding a proposed tag did, for the answer.
#[derive(Serialize)]
pub(in crate::serve) struct Decided {
    pub(in crate::serve) from: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::serve) to: Option<String>,
    // The docs whose `tags:` line changed.
    pub(in crate::serve) docs: usize,
    pub(in crate::serve) approval: ag_core::server::db::Approval,
}

// A person decides a proposed tag; the docs that carry it follow, moved to
// the tag it became or, when it was declined, taken off.
pub(in crate::serve) fn decide(
    app: &App,
    viewer: &Viewer,
    tag: &str,
    decision: &TagDecision,
    note: Option<&str>,
) -> ag_core::Result<Decided> {
    let actor = actor_of(viewer)?;
    let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let decided = with_db(app, |db| db.decide_tag(actor, tag, decision, note))?;
    let docs = if decided.to.as_deref() == Some(decided.from.as_str()) {
        0
    } else {
        retag_docs(app, viewer, &decided.from, decided.to.as_deref())?
    };
    Ok(Decided {
        from: decided.from,
        to: decided.to,
        docs,
        approval: decided.approval,
    })
}

// Decides the tag a question in the approvals queue proposes: a yes
// approves it as it was proposed, a no declines it.
pub(in crate::serve) fn decide_question(
    app: &App,
    viewer: &Viewer,
    approval: &ag_core::server::db::Approval,
    yes: bool,
    note: Option<&str>,
) -> ag_core::Result<ag_core::server::db::Approval> {
    let tag = approval.subject.trim_start_matches('#');
    let decision = if yes {
        TagDecision::Approve
    } else {
        TagDecision::Decline
    };
    Ok(decide(app, viewer, tag, &decision, note)?.approval)
}

pub(in crate::serve) fn propose(
    app: &App,
    actor: &Actor,
    project: &str,
    name: &str,
    reason: &str,
) -> ag_core::Result<Proposed> {
    with_db(app, |db| db.propose_tag(actor, project, name, reason))
}

pub(in crate::serve) fn proposals(app: &App) -> ag_core::Result<Vec<TagProposal>> {
    with_db(app, |db| db.tag_proposals())
}

pub(in crate::serve) fn tag_task(
    app: &App,
    actor: &Actor,
    project: &str,
    id: i64,
    change: &TagChange,
) -> ag_core::Result<Tagged> {
    with_db(app, |db| {
        let task = db.task(id)?;
        if task.project != project {
            return Err(ag_core::Error::not_found(format!(
                "no task {id} in the project {project}"
            )));
        }
        db.set_task_tags(actor, id, &change.apply(&task.tags))
    })
}

/// The tags a filter names, each as the tag it stands for: an alias gives
/// its tag. An item passes when it carries every one.
pub(in crate::serve) fn filter_tags(app: &App, names: &[String]) -> ag_core::Result<Vec<String>> {
    with_db(app, |db| db.search_tags(names))
}

/// Changes the tags of a sheet or a page, which must be there: its tags
/// live in the server's `item_tags`, by the name it is stored under.
pub(in crate::serve) fn tag_item(
    app: &App,
    actor: &Actor,
    project: &str,
    kind: &str,
    name: &str,
    change: &TagChange,
) -> ag_core::Result<Tagged> {
    let name = match kind {
        "sheet" => ag_core::sheets::find(&app.home, project, name)?.name,
        "page" => ag_core::pages::list(&app.home, project)?
            .items
            .into_iter()
            .find(|p| p.name == name)
            .map(|p| p.name)
            .ok_or_else(|| ag_core::Error::not_found(format!("{project} has no page {name:?}")))?,
        _ => {
            return Err(ag_core::Error::invalid(
                "tags go on a doc, a task, a sheet or a page",
            ));
        }
    };
    with_db(app, |db| {
        let had = db.item_tags(kind, project, &name)?;
        db.set_item_tags(actor, kind, project, &name, &change.apply(&had))
    })
}

/// Every tag, each with how many docs, tasks, sheets and pages carry it in
/// the projects the viewer reads: docs from the search index, the rest
/// from the server.
pub(in crate::serve) fn list_tags(app: &App, viewer: &Viewer) -> ag_core::Result<Vec<Tag>> {
    let reach = app.reach(viewer)?;
    let docs = ag_core::search::tag_counts(&app.home)?;
    let (mut tags, items) = with_db(app, |db| Ok((db.tags()?, db.tag_item_counts()?)))?;
    for tag in &mut tags {
        tag.docs = docs
            .iter()
            .filter(|(project, name, _)| {
                name == &tag.name && project.as_deref().is_none_or(|p| reach.reads(p))
            })
            .map(|(_, _, n)| n)
            .sum();
        let carried = |of: &str| -> usize {
            items
                .iter()
                .filter(|(kind, project, name, _)| {
                    kind == of && name == &tag.name && reach.reads(project)
                })
                .map(|(_, _, _, n)| n)
                .sum()
        };
        tag.tasks = carried("task");
        tag.sheets = carried("sheet");
        tag.pages = carried("page");
    }
    Ok(tags)
}

async fn list(State(app): Shared, viewer: Viewer) -> Response {
    let viewer = match reader(viewer) {
        Ok(actor) => Viewer(Some(actor)),
        Err(response) => return response,
    };
    blocking(move || match list_tags(&app, &viewer) {
        Ok(tags) => Json(tags).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

async fn show(State(app): Shared, viewer: Viewer, Path(tag): Path<String>) -> Response {
    let viewer = match reader(viewer) {
        Ok(actor) => Viewer(Some(actor)),
        Err(response) => return response,
    };
    blocking(move || {
        let found =
            with_db(&app, |db| Ok(db.resolve_tag(&tag)?.unwrap_or(tag.clone()))).and_then(|name| {
                list_tags(&app, &viewer)?
                    .into_iter()
                    .find(|t| t.name == name)
                    .ok_or_else(|| ag_core::Error::not_found(format!("#{name} is not a tag")))
            });
        match found {
            Ok(tag) => Json(tag).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn add(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Json(input): Json<NewTag>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        match with_db(&app, |db| {
            db.add_tag(&actor, &input.name, &input.description)
        }) {
            Ok(tag) => (StatusCode::CREATED, Json(tag)).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn describe(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(tag): Path<String>,
    Json(input): Json<Description>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match with_db(&app, |db| db.describe_tag(&actor, &tag, &input.description)) {
            Ok(tag) => Json(tag).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn alias(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(tag): Path<String>,
    Json(input): Json<NewAlias>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match with_db(&app, |db| db.alias_tag(&actor, &input.alias, &tag)) {
            Ok(tag) => Json(tag).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn unalias(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((_tag, alias)): Path<(String, String)>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match with_db(&app, |db| db.remove_alias(&actor, &alias)) {
            Ok(tag) => Json(tag).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn rename(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(tag): Path<String>,
    Json(input): Json<RenameTo>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match rename_everywhere(&app, &Viewer(Some(actor)), &tag, &input.to) {
            Ok(done) => Json(done).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn retire(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(tag): Path<String>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match with_db(&app, |db| db.retire_tag(&actor, &tag)) {
            Ok(tag) => Json(tag).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

#[derive(Deserialize)]
struct DocPath {
    project: String,
    doc: String,
}

async fn project_doc(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(path): Path<DocPath>,
    Json(change): Json<TagChange>,
) -> Response {
    doc_write(app, viewer, headers, Some(path.project), path.doc, change).await
}

async fn user_doc(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(doc): Path<String>,
    Json(change): Json<TagChange>,
) -> Response {
    doc_write(app, viewer, headers, None, doc, change).await
}

async fn doc_write(
    app: Arc<App>,
    viewer: Viewer,
    headers: HeaderMap,
    project: Option<String>,
    name: String,
    change: TagChange,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        match tag_doc(
            &app,
            &Viewer(Some(actor)),
            project.as_deref(),
            &name,
            &change,
        ) {
            Ok(tagged) => Json(tagged).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn task(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, id)): Path<(String, i64)>,
    Json(change): Json<TagChange>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match tag_task(&app, &actor, &project, id, &change) {
            Ok(tagged) => Json(tagged).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn sheet(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, name)): Path<(String, String)>,
    Json(change): Json<TagChange>,
) -> Response {
    item(app, viewer, headers, project, "sheet", name, change).await
}

async fn page(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path((project, name)): Path<(String, String)>,
    Json(change): Json<TagChange>,
) -> Response {
    item(app, viewer, headers, project, "page", name, change).await
}

async fn item(
    app: Arc<App>,
    viewer: Viewer,
    headers: HeaderMap,
    project: String,
    kind: &'static str,
    name: String,
    change: TagChange,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match tag_item(&app, &actor, &project, kind, &name, &change) {
            Ok(tagged) => Json(tagged).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

#[derive(Deserialize)]
struct Proposal {
    name: String,
    reason: String,
    project: String,
}

// A proposal's decision: approve it as proposed, as an alias of a tag in
// use, or under another name.
#[derive(Deserialize, Default)]
pub(in crate::serve) struct Approve {
    #[serde(default)]
    pub(in crate::serve) alias_of: Option<String>,
    #[serde(default)]
    pub(in crate::serve) rename_to: Option<String>,
    #[serde(default)]
    pub(in crate::serve) note: Option<String>,
}

impl Approve {
    pub(in crate::serve) fn decision(&self) -> ag_core::Result<TagDecision> {
        let pick = |s: &Option<String>| s.clone().filter(|s| !s.trim().is_empty());
        match (pick(&self.alias_of), pick(&self.rename_to)) {
            (Some(_), Some(_)) => Err(ag_core::Error::invalid(
                "approve a tag as an alias or under another name, not both",
            )),
            (Some(tag), None) => Ok(TagDecision::AliasOf(tag)),
            (None, Some(name)) => Ok(TagDecision::RenameTo(name)),
            (None, None) => Ok(TagDecision::Approve),
        }
    }
}

#[derive(Deserialize, Default)]
struct Decline {
    #[serde(default)]
    note: Option<String>,
}

async fn open(State(app): Shared, viewer: Viewer) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    blocking(move || match proposals(&app) {
        Ok(found) => Json(found).into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}

async fn proposed(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Json(input): Json<Proposal>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(
        move || match propose(&app, &actor, &input.project, &input.name, &input.reason) {
            Ok(done) if done.existing => Json(done).into_response(),
            Ok(done) => (StatusCode::CREATED, Json(done)).into_response(),
            Err(e) => failed(&app, &e),
        },
    )
    .await
}

async fn approve(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(tag): Path<String>,
    Json(input): Json<Approve>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let done = input.decision().and_then(|decision| {
            decide(
                &app,
                &Viewer(Some(actor)),
                &tag,
                &decision,
                input.note.as_deref(),
            )
        });
        match done {
            Ok(done) => Json(done).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn decline(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(tag): Path<String>,
    Json(input): Json<Decline>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        match decide(
            &app,
            &Viewer(Some(actor)),
            &tag,
            &TagDecision::Decline,
            input.note.as_deref(),
        ) {
            Ok(done) => Json(done).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}
