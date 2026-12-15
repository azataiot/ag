// The skills hub in the browser. One page lists every skill the person
// reads, the hub's and each project's, with a search and a filter for the
// hub or a project. A skill opens beside the list, in an editor where a
// person changes its files with a live check, sees what changed against the
// version they opened, walks its history, and, for a hub skill, sets who
// gets it. With nothing open, the page says how skills reach agents and
// which versions each machine holds.
//
// Every write goes through the same functions as the API, the CLI and the
// MCP tools, names the version it was based on, and is the signed-in
// person's. A write is a post from this site's own pages, and a project's
// paths let the server check that the person may write in it.

use super::api::hub::{self as hub_api, Outcome};
use super::{App, Shared, Viewer, blocking, home_crumb, render, same_origin};
use crate::view::{self, Ago, Crumb, Layout};
use ag_core::docs::Scope;
use ag_core::hub;
use ag_core::kit::SkillFile;
use ag_core::server::db::Level;
use askama::Template;
use axum::Json;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const NOT_HERE: &str = "the skills hub lives on an ag server, and this is a store's web view";

type Parts = Path<BTreeMap<String, String>>;

fn part(parts: &Parts, key: &str) -> Option<String> {
    parts.0.get(key).cloned()
}

fn scope_of(project: Option<&str>) -> Scope<'_> {
    match project {
        Some(p) => Scope::Project(p),
        None => Scope::User,
    }
}

// The page of a skill, and where its versions are read through the API.
pub(super) fn skill_href(project: Option<&str>, name: &str) -> String {
    match project {
        Some(p) => format!("/p/{p}/skills/{name}"),
        None => format!("/u/skills/{name}"),
    }
}

fn short(revision: &str) -> String {
    revision.chars().take(12).collect()
}

// One skill in the list. A hub skill is listed once, however many projects
// get it; a project's own skill is listed under its project.
pub(super) struct Item {
    name: String,
    // Its page, with the list's filter and search kept.
    href: String,
    description: String,
    // The project it belongs to, or empty for a hub skill.
    scope: String,
    // For a hub skill: whether every agent gets it, else the projects
    // that install it.
    global: bool,
    installed_in: Vec<String>,
    // Machines that hold it, and how many of them hold an older version.
    machines: usize,
    behind: usize,
    // The filters it shows under, space-separated: "hub" or projects.
    under: String,
    // What the search box matches, in lower case.
    words: String,
    shown: bool,
    open: bool,
}

impl Item {
    fn hub(&self) -> bool {
        self.scope.is_empty()
    }
}

// A chip above the list: all skills, the hub's, or what a project's
// agents get.
pub(super) struct Filter {
    key: String,
    label: String,
    count: usize,
    href: String,
    on: bool,
}

pub(super) struct MachineRow {
    machine: String,
    person: String,
    scope: String,
    skills: usize,
    behind: usize,
    when: Ago,
}

// A project in the open hub skill's "who gets it" panel.
pub(super) struct ReachRow {
    project: String,
    installed: bool,
    may_write: bool,
}

// What one machine holds for one scope.
#[derive(Default)]
struct Held {
    skills: BTreeSet<String>,
    // How many of them are older than the hub's.
    old: usize,
    at: i64,
}

// The list beside every Skills page, with what the overview shows.
pub(super) struct Listing {
    items: Vec<Item>,
    filters: Vec<Filter>,
    // The filter on: "" for all, "hub", or a project.
    at: String,
    q: String,
    shown: usize,
    // No list of global skills yet: every hub skill goes to every agent.
    all_global: bool,
    // Where the viewer may start a skill: "" for the hub, then projects.
    writable: Vec<String>,
    // Where a new skill starts unless the person picks another place.
    start_at: String,
    machines: Vec<MachineRow>,
    // The projects the viewer reads, and whether they may write in each.
    projects: Vec<(String, bool)>,
    unread: Vec<String>,
}

impl Listing {
    // The list's filter and search, as a query to keep on a link.
    fn keep(&self) -> String {
        keep(&self.at, &self.q)
    }

    fn back_href(&self) -> String {
        format!("/skills{}", self.keep())
    }
}

fn keep(at: &str, q: &str) -> String {
    let mut parts = Vec::new();
    if !at.is_empty() {
        parts.push(format!("in={}", super::query_value(at)));
    }
    if !q.is_empty() {
        parts.push(format!("q={}", super::query_value(q)));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("?{}", parts.join("&"))
    }
}

// Whether a skill matches the search: every word of it, in its name, its
// description or where it lives.
fn matches(words: &str, q: &str) -> bool {
    q.split_whitespace()
        .all(|w| words.contains(&w.to_lowercase()))
}

struct Found {
    name: String,
    description: String,
}

fn found(
    app: &App,
    scope: Scope,
    unread: &mut Vec<String>,
) -> (Vec<Found>, BTreeMap<String, String>) {
    let mut revisions = BTreeMap::new();
    let read = match ag_core::kit::read_skills(&app.home, scope) {
        Ok(read) => read,
        Err(e) => {
            unread.push(super::shown(&app.home, &e.to_string()));
            return (Vec::new(), revisions);
        }
    };
    for skipped in read.skipped {
        unread.push(super::shown(&app.home, &skipped));
    }
    let rows = read
        .skills
        .iter()
        .map(|s| {
            let revision = s
                .revision
                .clone()
                .unwrap_or_else(|| hub::skill_revision(&s.files));
            revisions.insert(s.name.clone(), revision);
            Found {
                name: s.name.clone(),
                description: hub::describe(&s.files).unwrap_or_default(),
            }
        })
        .collect();
    (rows, revisions)
}

// Every skill the viewer reads, with the list's filter and search applied.
// `open` names the skill whose page this is.
fn listing(
    app: &App,
    viewer: &Viewer,
    at: &str,
    q: &str,
    open: Option<(Option<&str>, &str)>,
) -> Result<Listing, Response> {
    let Some(mode) = &app.server else {
        return Err(app.fail(StatusCode::NOT_FOUND, NOT_HERE));
    };
    let reach = match app.reach(viewer) {
        Ok(reach) => reach,
        Err(e) => return Err(app.fail_error(&e)),
    };
    let mut unread = Vec::new();
    let (hub_found, hub_revisions) = found(app, Scope::User, &mut unread);
    let global = match hub::read_manifest(&app.home, Scope::User) {
        Ok(found) => found,
        Err(e) => {
            unread.push(super::shown(&app.home, &e.to_string()));
            None
        }
    };
    let names: Vec<String> = ag_core::docs::projects(&app.home)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| reach.reads(p))
        .collect();
    let mut revisions: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut installs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut own: Vec<(String, Found)> = Vec::new();
    for name in &names {
        let scope = Scope::Project(name);
        let (rows, mut project_revisions) = found(app, scope, &mut unread);
        let installed = hub::read_manifest(&app.home, scope)
            .ok()
            .flatten()
            .unwrap_or_default();
        for n in &installed {
            if let Some(rev) = hub_revisions.get(n) {
                project_revisions
                    .entry(n.clone())
                    .or_insert_with(|| rev.clone());
            }
            if hub_found.iter().any(|f| &f.name == n) {
                installs.entry(n.clone()).or_default().push(name.clone());
            }
        }
        revisions.insert(name.clone(), project_revisions);
        own.extend(rows.into_iter().map(|f| (name.clone(), f)));
    }
    revisions.insert(String::new(), hub_revisions);
    let syncs = {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        db.skill_syncs().unwrap_or_else(|e| {
            unread.push(format!("which versions the machines hold: {e}"));
            Vec::new()
        })
    };
    let syncs: Vec<_> = syncs
        .into_iter()
        .filter(|s| s.scope.is_empty() || reach.reads(&s.scope))
        .collect();
    // One row per machine and scope: how many skills it holds, how many
    // of them are older than the hub's, and when it last fetched. Per
    // skill: the machines that hold it, and those with an older version.
    let mut grouped: BTreeMap<(String, String, String), Held> = BTreeMap::new();
    let mut per_skill: BTreeMap<(String, String), (BTreeSet<String>, BTreeSet<String>)> =
        BTreeMap::new();
    for s in &syncs {
        let current = revisions.get(&s.scope).and_then(|r| r.get(&s.skill));
        let old = current.is_some_and(|c| *c != s.revision);
        let entry = grouped
            .entry((s.machine.clone(), s.person.clone(), s.scope.clone()))
            .or_default();
        entry.skills.insert(s.skill.clone());
        entry.old += usize::from(old);
        entry.at = entry.at.max(s.synced_at);
        // A hub skill reaches a machine through the hub, or through a
        // project that installs it.
        let from_hub = s.scope.is_empty()
            || installs
                .get(&s.skill)
                .is_some_and(|ps| ps.contains(&s.scope));
        let owner = if from_hub {
            String::new()
        } else {
            s.scope.clone()
        };
        let seen = per_skill.entry((owner, s.skill.clone())).or_default();
        let machine = format!("{}/{}", s.person, s.machine);
        seen.0.insert(machine.clone());
        if old {
            seen.1.insert(machine);
        }
    }
    let now = view::now();
    let machines = grouped
        .into_iter()
        .map(|((machine, person, scope), held)| MachineRow {
            machine,
            person,
            scope: if scope.is_empty() {
                "the hub".to_string()
            } else {
                scope
            },
            skills: held.skills.len(),
            behind: held.old,
            when: view::ago(now, held.at),
        })
        .collect();
    let q = q.trim().to_string();
    let known = at.is_empty() || at == "hub" || names.iter().any(|n| n == at);
    let at = if known { at.to_string() } else { String::new() };
    let kept = keep(&at, &q);
    let item = |scope: &str, f: Found| {
        let project = (!scope.is_empty()).then_some(scope);
        let is_global = project.is_none() && global.as_ref().is_none_or(|g| g.contains(&f.name));
        let installed_in = if project.is_none() {
            installs.get(&f.name).cloned().unwrap_or_default()
        } else {
            Vec::new()
        };
        let under = match project {
            Some(p) => p.to_string(),
            None if is_global => std::iter::once("hub".to_string())
                .chain(names.iter().cloned())
                .collect::<Vec<_>>()
                .join(" "),
            None => std::iter::once("hub".to_string())
                .chain(installed_in.iter().cloned())
                .collect::<Vec<_>>()
                .join(" "),
        };
        let (machines, behind) = per_skill
            .get(&(scope.to_string(), f.name.clone()))
            .map_or((0, 0), |(all, old)| (all.len(), old.len()));
        let words = format!("{} {} {}", f.name, f.description, scope).to_lowercase();
        let shown = (at.is_empty() || under.split(' ').any(|u| u == at)) && matches(&words, &q);
        let open = open.is_some_and(|(p, n)| p == project && n == f.name);
        Item {
            href: format!("{}{kept}", skill_href(project, &f.name)),
            name: f.name,
            description: f.description,
            scope: scope.to_string(),
            global: is_global,
            installed_in,
            machines,
            behind,
            under,
            words,
            shown,
            open,
        }
    };
    let mut items: Vec<Item> = hub_found.into_iter().map(|f| item("", f)).collect();
    items.extend(own.into_iter().map(|(p, f)| item(&p, f)));
    items.sort_by(|a, b| a.name.cmp(&b.name).then(a.scope.cmp(&b.scope)));
    let filter = |key: &str, label: &str| {
        let count = items
            .iter()
            .filter(|i| key.is_empty() || i.under.split(' ').any(|u| u == key))
            .count();
        Filter {
            key: key.to_string(),
            label: label.to_string(),
            count,
            href: format!("/skills{}", keep(key, &q)),
            on: at == key,
        }
    };
    let mut filters = vec![filter("", "All"), filter("hub", "Hub")];
    filters.extend(names.iter().map(|n| filter(n, n)));
    let shown = items.iter().filter(|i| i.shown).count();
    let mut writable = vec![String::new()];
    writable.extend(names.iter().filter(|p| reach.can(p, Level::Write)).cloned());
    let start_at = if writable.contains(&at) {
        at.clone()
    } else {
        String::new()
    };
    let projects = names
        .iter()
        .map(|p| (p.clone(), reach.can(p, Level::Write)))
        .collect();
    Ok(Listing {
        items,
        filters,
        at,
        q,
        shown,
        all_global: global.is_none(),
        writable,
        start_at,
        machines,
        projects,
        unread,
    })
}

#[derive(Template)]
#[template(path = "skills.html")]
struct SkillsPage {
    layout: Layout,
    list: Listing,
    error: Option<String>,
    // The name a failed start asked for, to try again.
    asked: String,
    list_script: &'static str,
}

#[derive(Deserialize, Default)]
pub(super) struct ListQuery {
    // The filter: "hub" or a project.
    #[serde(default, rename = "in")]
    at: String,
    #[serde(default)]
    q: String,
}

fn render_hub(
    app: &App,
    viewer: &Viewer,
    query: &ListQuery,
    error: Option<String>,
    asked: &str,
) -> Response {
    let list = match listing(app, viewer, &query.at, &query.q, None) {
        Ok(list) => list,
        Err(response) => return response,
    };
    let layout =
        Layout::new("Skills", vec![home_crumb(), Crumb::here("Skills")]).with_section("skills");
    let mut response = render(SkillsPage {
        layout,
        list,
        error: error.clone(),
        asked: asked.to_string(),
        list_script: &crate::assets::SKILLS_JS.href,
    });
    if error.is_some() {
        *response.status_mut() = StatusCode::CONFLICT;
    }
    response
}

pub(super) async fn page(
    State(app): Shared,
    viewer: Viewer,
    Query(query): Query<ListQuery>,
) -> Response {
    blocking(move || render_hub(&app, &viewer, &query, None, "")).await
}

#[derive(Deserialize)]
pub(super) struct NewQuery {
    #[serde(default)]
    name: String,
    // A project's name, or empty for the hub.
    #[serde(default, rename = "where")]
    at: String,
    // The list's filter and search, kept on the editor's page.
    #[serde(default, rename = "in")]
    list_at: String,
    #[serde(default)]
    q: String,
}

// Starts a skill from the Skills page: its editor opens with a SKILL.md
// to fill in, and nothing is written until the person saves it.
pub(super) async fn start(
    State(app): Shared,
    viewer: Viewer,
    Query(q): Query<NewQuery>,
) -> Response {
    blocking(move || {
        if app.server.is_none() {
            return app.fail(StatusCode::NOT_FOUND, NOT_HERE);
        }
        let list = ListQuery {
            at: q.list_at.clone(),
            q: q.q.clone(),
        };
        let name = q.name.trim().to_string();
        let project = (!q.at.is_empty()).then_some(q.at.clone());
        let problem = if name.is_empty() {
            Some("give the skill a name".to_string())
        } else {
            hub::name_problem(&name)
        };
        if let Some(problem) = problem {
            return render_hub(&app, &viewer, &list, Some(problem), &name);
        }
        if let Some(p) = &project {
            let allowed = app
                .reach(&viewer)
                .is_ok_and(|reach| reach.can(p, Level::Write));
            if ag_core::docs::check_part(p).is_err() || !allowed {
                return render_hub(
                    &app,
                    &viewer,
                    &list,
                    Some(format!("you may not write in a project named {p}")),
                    &name,
                );
            }
        }
        let href = skill_href(project.as_deref(), &name);
        let kept = keep(&list.at, list.q.trim());
        match hub::read_skill(&app.home, scope_of(project.as_deref()), &name) {
            Ok(_) => Redirect::to(&format!("{href}{kept}")).into_response(),
            Err(_) => {
                let rest = if kept.is_empty() {
                    String::new()
                } else {
                    format!("&{}", &kept[1..])
                };
                Redirect::to(&format!("{href}?new=1{rest}")).into_response()
            }
        }
    })
    .await
}

// What the editor's script starts from.
#[derive(Serialize)]
struct EditorData {
    name: String,
    project: Option<String>,
    revision: Option<String>,
    files: Vec<SkillFile>,
    // Where the editor saves, deletes, and reads history and versions.
    page: String,
    api: String,
    // Where the editor goes once the skill is deleted: the list, with its
    // filter and search kept.
    list: String,
    wasm: &'static str,
    // What deleting it would reach, for the delete dialog to say.
    reach: DeleteReach,
}

// Who has the skill: for a hub skill, whether every agent gets it and the
// projects that install it; for any skill, how many machines hold it.
#[derive(Serialize, Default)]
struct DeleteReach {
    global: bool,
    installed_in: Vec<String>,
    machines: usize,
}

#[derive(Template)]
#[template(path = "skill.html")]
struct EditorPage {
    layout: Layout,
    list: Listing,
    name: String,
    project: Option<String>,
    revision: Option<String>,
    // For a hub skill: whether every agent gets it, and per project
    // whether it is installed there.
    global: bool,
    installed_in: Vec<String>,
    reach: Vec<ReachRow>,
    machines: usize,
    behind: usize,
    may_write: bool,
    // The data as JSON, safe inside a script element.
    data: String,
    script: &'static str,
    list_script: &'static str,
}

#[derive(Deserialize, Default)]
pub(super) struct EditorQuery {
    #[serde(default)]
    new: Option<String>,
    #[serde(default, rename = "in")]
    at: String,
    #[serde(default)]
    q: String,
}

fn starter(name: &str) -> Vec<SkillFile> {
    let title: String = name
        .split('-')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ");
    vec![SkillFile {
        path: "SKILL.md".to_string(),
        text: format!("---\nname: {name}\ndescription: \n---\n\n# {title}\n\n"),
        executable: false,
    }]
}

// JSON for a script element: no `<`, `>` or `&` reaches the HTML parser.
fn script_json(value: &impl Serialize) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "null".to_string())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}

pub(super) async fn editor(
    State(app): Shared,
    viewer: Viewer,
    parts: Parts,
    Query(q): Query<EditorQuery>,
) -> Response {
    let project = part(&parts, "project");
    let name = part(&parts, "name").unwrap_or_default();
    blocking(move || {
        if app.server.is_none() {
            return app.fail(StatusCode::NOT_FOUND, NOT_HERE);
        }
        let scope = scope_of(project.as_deref());
        if let Err(e) = hub_api::known(&app, scope).and_then(|()| ag_core::docs::check_part(&name))
        {
            return app.fail_error(&e);
        }
        let (files, revision) = match hub::read_skill(&app.home, scope, &name) {
            Ok(skill) => {
                let revision = skill
                    .revision
                    .clone()
                    .unwrap_or_else(|| hub::skill_revision(&skill.files));
                (skill.files, Some(revision))
            }
            Err(e) if e.kind() == ag_core::ErrorKind::NotFound && q.new.is_some() => {
                (starter(&name), None)
            }
            Err(e) if e.kind() == ag_core::ErrorKind::NotFound => {
                return app.fail(
                    StatusCode::NOT_FOUND,
                    &format!("there is no skill named {name} here: start one from the Skills page"),
                );
            }
            Err(e) => return app.fail_error(&e),
        };
        let list = match listing(
            &app,
            &viewer,
            &q.at,
            &q.q,
            Some((project.as_deref(), &name)),
        ) {
            Ok(list) => list,
            Err(response) => return response,
        };
        let item = list.items.iter().find(|i| i.open);
        let global = item.is_some_and(|i| i.global);
        let installed_in = item.map(|i| i.installed_in.clone()).unwrap_or_default();
        let (machines, behind) = item.map_or((0, 0), |i| (i.machines, i.behind));
        let reach_rows = if project.is_none() && revision.is_some() {
            list.projects
                .iter()
                .map(|(p, may_write)| ReachRow {
                    project: p.clone(),
                    installed: installed_in.contains(p),
                    may_write: *may_write,
                })
                .collect()
        } else {
            Vec::new()
        };
        let may_write = match &project {
            Some(p) => list.projects.iter().any(|(n, w)| n == p && *w),
            None => true,
        };
        let page = skill_href(project.as_deref(), &name);
        let reach = if revision.is_some() {
            DeleteReach {
                global: project.is_none() && global,
                installed_in: installed_in.clone(),
                machines,
            }
        } else {
            DeleteReach::default()
        };
        let data = EditorData {
            name: name.clone(),
            project: project.clone(),
            revision: revision.clone(),
            files,
            api: format!("{}{page}", super::api::PREFIX),
            list: list.back_href(),
            page,
            wasm: &crate::assets::SKILLCHECK_WASM.href,
            reach,
        };
        let mut crumbs = vec![home_crumb(), Crumb::link("Skills", list.back_href())];
        if let Some(p) = &project {
            crumbs.push(Crumb::link(p, format!("/skills{}", keep(p, ""))));
        }
        crumbs.push(Crumb::here(&name));
        let layout = Layout::new(&name, crumbs).with_section("skills");
        render(EditorPage {
            layout,
            list,
            name,
            project,
            revision: revision.as_deref().map(short),
            global,
            installed_in,
            reach: reach_rows,
            machines,
            behind,
            may_write,
            data: script_json(&data),
            script: &crate::assets::SKILL_EDITOR_JS.href,
            list_script: &crate::assets::SKILLS_JS.href,
        })
    })
    .await
}

fn refused(app: &App, headers: &HeaderMap, viewer: &Viewer) -> Option<Response> {
    if app.server.is_none() {
        return Some(super::api::problem(StatusCode::NOT_FOUND, NOT_HERE));
    }
    if !same_origin(headers, &app.listen) {
        return Some(super::api::problem(
            StatusCode::FORBIDDEN,
            "skills are written only from this site's own pages",
        ));
    }
    if viewer.0.is_none() {
        return Some(super::api::problem(
            StatusCode::UNAUTHORIZED,
            "sign in to write skills",
        ));
    }
    None
}

#[derive(Deserialize)]
pub(super) struct SaveBody {
    files: Vec<SkillFile>,
    // The revision the editor opened, or none for a new skill.
    #[serde(default)]
    base: Option<String>,
}

#[derive(Serialize)]
struct Saved {
    revision: String,
    created: bool,
    changed: bool,
    warnings: Vec<String>,
}

pub(super) async fn save(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    parts: Parts,
    Json(body): Json<SaveBody>,
) -> Response {
    if let Some(no) = refused(&app, &headers, &viewer) {
        return no;
    }
    let project = part(&parts, "project");
    let name = part(&parts, "name").unwrap_or_default();
    blocking(move || {
        let Some(actor) = viewer.0.clone() else {
            return super::api::problem(StatusCode::UNAUTHORIZED, "sign in to write skills");
        };
        let base = body.base.as_deref().unwrap_or("new");
        match hub_api::put_skill(
            &app,
            &actor,
            project.as_deref(),
            &name,
            &body.files,
            Some(base),
        ) {
            Ok(Outcome::Done(w)) => {
                let status = if w.created {
                    StatusCode::CREATED
                } else {
                    StatusCode::OK
                };
                let saved = Saved {
                    revision: w.revision,
                    created: w.created,
                    changed: w.changed,
                    warnings: w.warnings,
                };
                (status, Json(saved)).into_response()
            }
            Ok(Outcome::Waiting(approval)) => hub_api::waiting_response(*approval),
            Err(e) => super::api::failed(&app, &e),
        }
    })
    .await
}

#[derive(Deserialize)]
pub(super) struct DeleteBody {
    base: String,
    // The skill's name, typed in full to confirm the delete.
    #[serde(default)]
    confirm: String,
}

pub(super) async fn delete(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    parts: Parts,
    Json(body): Json<DeleteBody>,
) -> Response {
    if let Some(no) = refused(&app, &headers, &viewer) {
        return no;
    }
    let project = part(&parts, "project");
    let name = part(&parts, "name").unwrap_or_default();
    if body.confirm.trim() != name {
        return super::api::problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("type the skill's name, {name}, to delete it"),
        );
    }
    blocking(move || {
        let Some(actor) = viewer.0.clone() else {
            return super::api::problem(StatusCode::UNAUTHORIZED, "sign in to write skills");
        };
        match hub_api::remove_skill(&app, &actor, project.as_deref(), &name, Some(&body.base)) {
            Ok(Outcome::Done(())) => StatusCode::NO_CONTENT.into_response(),
            Ok(Outcome::Waiting(approval)) => hub_api::waiting_response(*approval),
            Err(e) => super::api::failed(&app, &e),
        }
    })
    .await
}

#[derive(Deserialize)]
pub(super) struct PreviewBody {
    // The file's path in the skill, such as SKILL.md or reference.md.
    #[serde(default)]
    path: String,
    text: String,
}

#[derive(Serialize)]
struct Preview {
    // The file as HTML: raw HTML in it is shown as text and never runs.
    html: String,
    name: Option<String>,
    description: Option<String>,
    // The frontmatter's other fields, in their order.
    fields: Vec<(String, String)>,
}

// The most text a preview renders: more than any skill file should hold.
const PREVIEW_MAX: usize = 1024 * 1024;

// What a Markdown file of the skill looks like: the editor's preview. It
// writes nothing, so any person or agent who may read the skill may ask.
pub(super) async fn preview(
    State(app): Shared,
    headers: HeaderMap,
    parts: Parts,
    Json(body): Json<PreviewBody>,
) -> Response {
    if app.server.is_none() {
        return super::api::problem(StatusCode::NOT_FOUND, NOT_HERE);
    }
    if !same_origin(&headers, &app.listen) {
        return super::api::problem(
            StatusCode::FORBIDDEN,
            "previews are made only for this site's own pages",
        );
    }
    if body.text.len() > PREVIEW_MAX {
        return super::api::problem(
            StatusCode::PAYLOAD_TOO_LARGE,
            "the file is too long to preview",
        );
    }
    let project = part(&parts, "project");
    let name = part(&parts, "name").unwrap_or_default();
    blocking(move || {
        let scope = scope_of(project.as_deref());
        if let Err(e) = hub_api::known(&app, scope).and_then(|()| ag_core::docs::check_part(&name))
        {
            return super::api::failed(&app, &e);
        }
        (StatusCode::OK, Json(preview_of(&body.path, &body.text))).into_response()
    })
    .await
}

fn preview_of(path: &str, text: &str) -> Preview {
    let meta = ag_core::docs::frontmatter(text);
    let (name, description) = if path == "SKILL.md" {
        hub::name_and_description(text)
    } else {
        (meta.get("name").cloned(), meta.get("description").cloned())
    };
    // A value in a `>` or `|` block reads as its marker here: left out.
    let fields = meta
        .into_iter()
        .filter(|(k, _)| k != "name" && k != "description")
        .filter(|(_, v)| !v.starts_with(['>', '|']))
        .collect();
    Preview {
        html: ag_core::docs::render_markdown(text),
        name: name.filter(|n| !n.trim().is_empty()),
        description: description.filter(|d| !d.trim().is_empty()),
        fields,
    }
}

#[derive(Deserialize)]
pub(super) struct InstallForm {
    // "yes" to give it, anything else to take it away.
    on: String,
    // The skill, when the path does not name it.
    #[serde(default)]
    name: Option<String>,
    // The list's filter and search, kept on the way back.
    #[serde(default, rename = "in")]
    at: String,
    #[serde(default)]
    q: String,
}

// Gives a hub skill to every agent or to one project's agents, or takes it
// back, from a button on the Skills page.
pub(super) async fn install(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    parts: Parts,
    Form(form): Form<InstallForm>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return (
            StatusCode::FORBIDDEN,
            "Skills are installed only from this site's own pages.",
        )
            .into_response();
    }
    let project = part(&parts, "project");
    let name = part(&parts, "name")
        .or(form.name.clone())
        .unwrap_or_default();
    blocking(move || {
        if app.server.is_none() {
            return app.fail(StatusCode::NOT_FOUND, NOT_HERE);
        }
        let Some(actor) = viewer.0.clone() else {
            return app.fail(StatusCode::UNAUTHORIZED, "sign in to install skills");
        };
        let yes = form.on == "yes";
        // Back to the hub skill's page, where who gets it is set, with the
        // list's filter and search kept.
        // Back to the skill, with "Who gets it" open on the change.
        let back = format!(
            "{}{}#reach",
            skill_href(None, &name),
            keep(&form.at, form.q.trim())
        );
        let list = ListQuery {
            at: form.at.clone(),
            q: form.q.clone(),
        };
        match hub_api::set_install(&app, &actor, project.as_deref(), &name, yes) {
            Ok(Outcome::Done(_)) => Redirect::to(&back).into_response(),
            Ok(Outcome::Waiting(approval)) => render_hub(
                &app,
                &viewer,
                &list,
                Some(hub_api::waiting_message(&approval)),
                "",
            ),
            Err(e) => render_hub(
                &app,
                &viewer,
                &list,
                Some(super::shown(&app.home, &e.to_string())),
                "",
            ),
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_skill_starts_with_a_title_from_its_name() {
        let files = starter("code-review");
        assert_eq!(files[0].path, "SKILL.md");
        assert!(files[0].text.starts_with("---\nname: code-review\n"));
        assert!(files[0].text.contains("# Code Review\n"));
    }

    #[test]
    fn a_preview_reads_the_frontmatter_and_renders_the_rest() {
        let text = "---\nname: greet\ndescription: >\n  Greets people\n  by name.\nlicense: MIT\nmetadata:\n  owner: ana\n---\n\n# Greet\n\n<b>hi</b>\n";
        let shown = preview_of("SKILL.md", text);
        assert_eq!(shown.name.as_deref(), Some("greet"));
        assert_eq!(shown.description.as_deref(), Some("Greets people by name."));
        assert_eq!(
            shown.fields,
            vec![("license".to_string(), "MIT".to_string())]
        );
        assert!(shown.html.contains("<h1 id=\"greet\""), "{}", shown.html);
        assert!(
            shown.html.contains("&lt;b&gt;hi&lt;/b&gt;"),
            "{}",
            shown.html
        );
        assert!(!shown.html.contains("license"), "{}", shown.html);

        let other = preview_of("reference.md", "# Reference\n");
        assert_eq!(other.name, None);
        assert!(other.fields.is_empty());
    }

    #[test]
    fn data_for_a_script_cannot_close_it() {
        let text = script_json(&"</script><b>&");
        assert!(!text.contains('<') && !text.contains('>') && !text.contains('&'));
        let back: String = serde_json::from_str(&text).unwrap();
        assert_eq!(back, "</script><b>&");
    }
}
