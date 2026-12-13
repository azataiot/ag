// The skills hub in the browser. The Skills page lists the hub's skills,
// which of them every agent gets, each project's own skills and the hub
// skills it installs, and which versions each machine holds. A skill opens
// in an editor, where a person changes its files with a live check, sees
// what changed against the version they opened, and walks its history.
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

pub(super) struct SkillRow {
    name: String,
    href: String,
    description: String,
}

pub(super) struct HubRow {
    row: SkillRow,
    global: bool,
    // The projects that install it, for a skill not every agent gets.
    installed_in: Vec<String>,
    // Machines that hold it, and how many of them hold an older version.
    machines: usize,
    behind: usize,
}

pub(super) struct ProjectSkills {
    name: String,
    own: Vec<SkillRow>,
    installed: Vec<SkillRow>,
    // Hub skills it could install: neither global nor installed yet.
    more: Vec<String>,
    may_write: bool,
}

pub(super) struct MachineRow {
    machine: String,
    person: String,
    scope: String,
    skills: usize,
    behind: usize,
    when: Ago,
}

// What one machine holds for one scope.
#[derive(Default)]
struct Held {
    skills: BTreeSet<String>,
    // How many of them are older than the hub's.
    old: usize,
    at: i64,
}

#[derive(Template)]
#[template(path = "skills.html")]
struct SkillsPage {
    layout: Layout,
    hub: Vec<HubRow>,
    // No list of global skills yet: every hub skill goes to every agent.
    all_global: bool,
    projects: Vec<ProjectSkills>,
    machines: Vec<MachineRow>,
    // Where the viewer may start a skill: "" for the hub, then projects.
    writable: Vec<String>,
    unread: Vec<String>,
    error: Option<String>,
}

fn rows(
    app: &App,
    scope: Scope,
    unread: &mut Vec<String>,
) -> (Vec<SkillRow>, BTreeMap<String, String>) {
    let mut revisions = BTreeMap::new();
    let found = match ag_core::kit::read_skills(&app.home, scope) {
        Ok(found) => found,
        Err(e) => {
            unread.push(super::shown(&app.home, &e.to_string()));
            return (Vec::new(), revisions);
        }
    };
    for skipped in found.skipped {
        unread.push(super::shown(&app.home, &skipped));
    }
    let project = match scope {
        Scope::Project(p) => Some(p),
        Scope::User => None,
    };
    let rows = found
        .skills
        .iter()
        .map(|s| {
            let revision = s
                .revision
                .clone()
                .unwrap_or_else(|| hub::skill_revision(&s.files));
            revisions.insert(s.name.clone(), revision);
            SkillRow {
                name: s.name.clone(),
                href: skill_href(project, &s.name),
                description: hub::describe(&s.files).unwrap_or_default(),
            }
        })
        .collect();
    (rows, revisions)
}

fn render_hub(app: &App, viewer: &Viewer, error: Option<String>) -> Response {
    let Some(mode) = &app.server else {
        return app.fail(StatusCode::NOT_FOUND, NOT_HERE);
    };
    let reach = match app.reach(viewer) {
        Ok(reach) => reach,
        Err(e) => return app.fail_error(&e),
    };
    let mut unread = Vec::new();
    let (hub_rows, hub_revisions) = rows(app, Scope::User, &mut unread);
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
    let mut projects = Vec::new();
    let mut revisions: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    revisions.insert(String::new(), hub_revisions);
    let mut installs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in &names {
        let scope = Scope::Project(name);
        let (own, own_revisions) = rows(app, scope, &mut unread);
        let installed_names = hub::read_manifest(&app.home, scope)
            .ok()
            .flatten()
            .unwrap_or_default();
        let mut project_revisions = own_revisions;
        let installed = installed_names
            .iter()
            .filter_map(|n| hub_rows.iter().find(|r| &r.name == n))
            .map(|r| {
                if let Some(rev) = revisions[""].get(&r.name) {
                    project_revisions
                        .entry(r.name.clone())
                        .or_insert_with(|| rev.clone());
                }
                SkillRow {
                    name: r.name.clone(),
                    href: r.href.clone(),
                    description: r.description.clone(),
                }
            })
            .collect();
        for n in &installed_names {
            installs.entry(n.clone()).or_default().push(name.clone());
        }
        let more = hub_rows
            .iter()
            .map(|r| r.name.clone())
            .filter(|n| !installed_names.contains(n))
            .filter(|n| global.as_ref().is_some_and(|g| !g.contains(n)))
            .collect();
        revisions.insert(name.clone(), project_revisions);
        projects.push(ProjectSkills {
            name: name.clone(),
            own,
            installed,
            more,
            may_write: reach.can(name, Level::Write),
        });
    }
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
    // of them are older than the hub's, and when it last fetched.
    let mut grouped: BTreeMap<(String, String, String), Held> = BTreeMap::new();
    let mut per_skill: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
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
        if from_hub {
            let seen = per_skill.entry(s.skill.clone()).or_default();
            let machine = format!("{}/{}", s.person, s.machine);
            seen.0.insert(machine.clone());
            if old {
                seen.1.insert(machine);
            }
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
    let hub = hub_rows
        .into_iter()
        .map(|row| {
            let (machines, behind) = per_skill
                .get(&row.name)
                .map_or((0, 0), |(all, old)| (all.len(), old.len()));
            HubRow {
                global: global.as_ref().is_none_or(|g| g.contains(&row.name)),
                installed_in: installs.get(&row.name).cloned().unwrap_or_default(),
                machines,
                behind,
                row,
            }
        })
        .collect();
    let mut writable = vec![String::new()];
    writable.extend(names.iter().filter(|p| reach.can(p, Level::Write)).cloned());
    let layout =
        Layout::new("Skills", vec![home_crumb(), Crumb::here("Skills")]).with_section("skills");
    let mut response = render(SkillsPage {
        layout,
        hub,
        all_global: global.is_none(),
        projects,
        machines,
        writable,
        unread,
        error: error.clone(),
    });
    if error.is_some() {
        *response.status_mut() = StatusCode::CONFLICT;
    }
    response
}

pub(super) async fn page(State(app): Shared, viewer: Viewer) -> Response {
    blocking(move || render_hub(&app, &viewer, None)).await
}

#[derive(Deserialize)]
pub(super) struct NewQuery {
    #[serde(default)]
    name: String,
    // A project's name, or empty for the hub.
    #[serde(default, rename = "where")]
    at: String,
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
        let name = q.name.trim().to_string();
        let project = (!q.at.is_empty()).then_some(q.at.clone());
        let problem = if name.is_empty() {
            Some("give the skill a name".to_string())
        } else {
            hub::name_problem(&name)
        };
        if let Some(problem) = problem {
            return render_hub(&app, &viewer, Some(problem));
        }
        if let Some(p) = &project {
            let allowed = app
                .reach(&viewer)
                .is_ok_and(|reach| reach.can(p, Level::Write));
            if ag_core::docs::check_part(p).is_err() || !allowed {
                return render_hub(
                    &app,
                    &viewer,
                    Some(format!("you may not write in a project named {p}")),
                );
            }
        }
        let href = skill_href(project.as_deref(), &name);
        match hub::read_skill(&app.home, scope_of(project.as_deref()), &name) {
            Ok(_) => Redirect::to(&href).into_response(),
            Err(_) => Redirect::to(&format!("{href}?new=1")).into_response(),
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

fn delete_reach(app: &App, viewer: &Viewer, project: Option<&str>, name: &str) -> DeleteReach {
    let Some(mode) = &app.server else {
        return DeleteReach::default();
    };
    let reads = app.reach(viewer).ok();
    let mut reach = DeleteReach::default();
    if project.is_none() {
        reach.global = hub::read_manifest(&app.home, Scope::User)
            .ok()
            .flatten()
            .is_none_or(|g| g.iter().any(|n| n == name));
        reach.installed_in = ag_core::docs::projects(&app.home)
            .unwrap_or_default()
            .into_iter()
            .filter(|p| reads.as_ref().is_some_and(|r| r.reads(p)))
            .filter(|p| {
                hub::read_manifest(&app.home, Scope::Project(p))
                    .ok()
                    .flatten()
                    .is_some_and(|i| i.iter().any(|n| n == name))
            })
            .collect();
    }
    let syncs = {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        db.skill_syncs().unwrap_or_default()
    };
    let scope = project.unwrap_or("");
    let machines: BTreeSet<(String, String)> = syncs
        .into_iter()
        .filter(|s| s.skill == name)
        .filter(|s| {
            s.scope == scope || (project.is_none() && reach.installed_in.contains(&s.scope))
        })
        .map(|s| (s.person, s.machine))
        .collect();
    reach.machines = machines.len();
    reach
}

#[derive(Template)]
#[template(path = "skill.html")]
struct EditorPage {
    layout: Layout,
    name: String,
    project: Option<String>,
    revision: Option<String>,
    // The data as JSON, safe inside a script element.
    data: String,
    script: &'static str,
}

#[derive(Deserialize, Default)]
pub(super) struct EditorQuery {
    #[serde(default)]
    new: Option<String>,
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
        let page = skill_href(project.as_deref(), &name);
        let reach = if revision.is_some() {
            delete_reach(&app, &viewer, project.as_deref(), &name)
        } else {
            DeleteReach::default()
        };
        let data = EditorData {
            name: name.clone(),
            project: project.clone(),
            revision: revision.clone(),
            files,
            api: format!("{}{page}", super::api::PREFIX),
            page,
            wasm: &crate::assets::SKILLCHECK_WASM.href,
            reach,
        };
        let mut crumbs = vec![home_crumb(), Crumb::link("Skills", "/skills".to_string())];
        if let Some(p) = &project {
            crumbs.push(Crumb::link(p, format!("/skills#p-{p}")));
        }
        crumbs.push(Crumb::here(&name));
        let layout = Layout::new(&name, crumbs).with_section("skills");
        render(EditorPage {
            layout,
            name,
            project,
            revision: revision.as_deref().map(short),
            data: script_json(&data),
            script: &crate::assets::SKILL_EDITOR_JS.href,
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
        let back = match &project {
            Some(p) => format!("/skills#p-{p}"),
            None => format!("/skills#s-{name}"),
        };
        match hub_api::set_install(&app, &actor, project.as_deref(), &name, yes) {
            Ok(Outcome::Done(_)) => Redirect::to(&back).into_response(),
            Ok(Outcome::Waiting(approval)) => {
                render_hub(&app, &viewer, Some(hub_api::waiting_message(&approval)))
            }
            Err(e) => render_hub(&app, &viewer, Some(super::shown(&app.home, &e.to_string()))),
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
