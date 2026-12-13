use super::{in_store, loaded_of};
use crate::serve::pages::pages_origin;
use crate::serve::{App, Shared, Viewer, blocking, home_crumb, project_crumb, query_value, render};
use crate::view::{self, Ago, Chip, Crumb, Layout, Row};
use ag_core::docs::Scope;
use ag_core::{Home, datasets, docs, pages, search, sheets};
use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use std::collections::HashMap;

fn listed<T>(
    listing: ag_core::Result<docs::Listed<T>>,
    label: &str,
    unread: &mut Vec<String>,
) -> Vec<T> {
    match listing {
        Ok(listing) => {
            unread.extend(listing.unreadable);
            listing.items
        }
        Err(e) => {
            unread.push(format!("{label}: {e}"));
            Vec::new()
        }
    }
}

// One doc in a listing. A store's web view reads it from the doc and its
// comments; an ag server reads it from its catalog, without opening a file.
struct Entry {
    project: Option<String>,
    name: String,
    title: String,
    kind: String,
    status: String,
    disposition: String,
    linked: Vec<String>,
    open: usize,
    waiting: usize,
    at: i64,
}

impl Entry {
    fn of_doc(
        home: &Home,
        doc: docs::Doc,
        project: Option<&str>,
        times: &HashMap<String, i64>,
        unread: &mut Vec<String>,
    ) -> Entry {
        let threads = loaded_of(&doc, unread).threads;
        let at = docs::changed_at(home, &doc, times);
        let field = |k: &str| {
            doc.meta
                .get(k)
                .map(|v| v.trim().to_string())
                .unwrap_or_default()
        };
        Entry {
            project: project.map(str::to_string),
            title: doc.title(),
            kind: field("type"),
            status: field("status"),
            disposition: field("disposition"),
            linked: docs::linked_projects(&doc),
            open: threads.iter().filter(|t| t.is_open()).count(),
            waiting: threads.iter().filter(|t| t.waits_on_owner()).count(),
            name: doc.name,
            at,
        }
    }

    fn of_row(row: search::DocRow) -> Entry {
        Entry {
            project: row.project,
            name: row.name,
            title: row.title,
            kind: row.kind,
            status: row.status,
            disposition: row.disposition,
            linked: row.projects,
            open: row.open,
            waiting: row.waiting,
            at: row.changed_at,
        }
    }

    fn href(&self) -> String {
        match &self.project {
            Some(p) => format!("/p/{p}/docs/{}", self.name),
            None => format!("/u/docs/{}", self.name),
        }
    }

    fn meta(&self, key: &str) -> &str {
        match key {
            "type" => &self.kind,
            "status" => &self.status,
            "disposition" => &self.disposition,
            _ => "",
        }
    }

    fn is_finished(&self) -> bool {
        docs::is_finished(&self.status, &self.disposition)
    }

    fn awaits_approval(&self) -> bool {
        self.status == "awaiting_approval"
    }

    fn needs_owner(&self) -> bool {
        self.awaits_approval() || self.waiting > 0
    }

    fn row(&self, now: i64, context: Option<String>, needs: bool) -> Row {
        let (reason, reason_kind) = match (needs, self.waiting) {
            (false, _) => (None, ""),
            (true, 0) => (Some("awaiting approval".to_string()), "approval"),
            (true, 1) => (Some("agent waits on you".to_string()), "agent"),
            (true, n) => (Some(format!("{n} agent threads wait on you")), "agent"),
        };
        Row {
            href: self.href(),
            title: self.title.clone(),
            kind: view::kind(&self.kind),
            status: view::doc_badge(&self.status),
            context,
            reason,
            reason_kind,
            linked: false,
            disposition: Some(self.disposition.clone()).filter(|d| !d.is_empty()),
            open: self.open,
            when: view::ago(now, self.at),
            at: self.at,
        }
    }

    fn context(&self) -> String {
        match &self.project {
            Some(p) => p.clone(),
            None => "your docs".to_string(),
        }
    }
}

// The docs of a scope. An ag server reads its catalog; a store's web view
// reads each doc and its comments.
fn scope_entries(
    app: &App,
    scope: Scope,
    times: &mut Option<std::sync::Arc<HashMap<String, i64>>>,
    unread: &mut Vec<String>,
) -> Vec<Entry> {
    let (project, label) = match scope {
        Scope::Project(p) => (Some(p), format!("project {p}")),
        Scope::User => (None, "your docs".to_string()),
    };
    if app.server.is_some() {
        return match search::rows(&app.home, scope) {
            Ok(rows) => rows.into_iter().map(Entry::of_row).collect(),
            Err(e) => {
                unread.push(format!("{label}: {e}"));
                Vec::new()
            }
        };
    }
    let list = listed(docs::docs(&app.home, scope), &label, unread);
    let times = times
        .get_or_insert_with(|| app.commit_times(unread))
        .clone();
    list.into_iter()
        .map(|doc| Entry::of_doc(&app.home, doc, project, &times, unread))
        .collect()
}

fn newest_first(list: &mut [Entry]) {
    list.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.name.cmp(&b.name)));
}

struct ProjectCard {
    name: String,
    docs: usize,
    open: usize,
    when: Option<Ago>,
}

#[derive(Template)]
#[template(path = "index.html")]
struct IndexPage {
    layout: Layout,
    // An ag server has a board of who works on what.
    board: bool,
    // Agents' questions that this viewer may answer.
    to_answer: usize,
    needs: Vec<Row>,
    needs_filters: bool,
    recent: Vec<Row>,
    projects: Vec<ProjectCard>,
    user_docs: Vec<Row>,
    doc_total: usize,
    empty_store: bool,
    unread: Vec<String>,
}

const RECENT: usize = 10;

pub(in crate::serve) async fn index(State(app): Shared, viewer: Viewer) -> Response {
    blocking(move || render_index(&app, &viewer)).await
}

fn render_index(app: &App, viewer: &Viewer) -> Response {
    let projects = docs::projects(&app.home).and_then(|all| Ok(app.reach(viewer)?.readable(all)));
    let projects = match projects {
        Ok(projects) => projects,
        Err(e) => return app.fail(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let now = view::now();
    let mut all = Vec::new();
    let mut cards = Vec::new();
    let mut unread = Vec::new();
    let mut times = None;
    for p in docs::unservable_projects(&app.home).unwrap_or_default() {
        unread.push(format!(
            "project {p:?}: a project name with characters other than letters, digits, `.`, `_` and `-` has no page"
        ));
    }
    let mut user = scope_entries(app, Scope::User, &mut times, &mut unread);
    for p in &projects {
        let list = scope_entries(app, Scope::Project(p), &mut times, &mut unread);
        let linked: Vec<&Entry> = user.iter().filter(|e| e.linked.contains(p)).collect();
        let shown = || list.iter().chain(linked.iter().copied());
        cards.push(ProjectCard {
            name: p.clone(),
            docs: shown().count(),
            open: shown().map(|e| e.open).sum(),
            when: shown().map(|e| e.at).max().map(|t| view::ago(now, t)),
        });
        all.extend(list);
    }
    newest_first(&mut user);
    let user_docs = user
        .iter()
        .map(|e| {
            let linked = &e.linked;
            e.row(now, (!linked.is_empty()).then(|| linked.join(", ")), false)
        })
        .collect();
    all.extend(user);
    newest_first(&mut all);
    let needs: Vec<Row> = all
        .iter()
        .filter(|e| e.needs_owner())
        .map(|e| e.row(now, Some(e.context()), true))
        .collect();
    let has_approval = needs.iter().any(|r| r.reason_kind == "approval");
    let has_agent = needs.iter().any(|r| r.reason_kind == "agent");
    let needs_filters = has_approval && has_agent;
    let recent = all
        .iter()
        .take(RECENT)
        .map(|e| e.row(now, Some(e.context()), false))
        .collect();
    render(IndexPage {
        layout: Layout::new("Inbox", vec![Crumb::here("ag")])
            .with_badge(needs.len())
            .with_section("inbox"),
        board: app.server.is_some(),
        to_answer: crate::serve::approvals::rows(app, viewer, None)
            .map(|(open, _)| open.iter().filter(|a| a.may_decide).count())
            .unwrap_or_default(),
        needs,
        needs_filters,
        recent,
        empty_store: all.is_empty() && cards.is_empty() && unread.is_empty(),
        doc_total: all.len(),
        projects: cards,
        user_docs,
        unread: in_store(&app.home, unread),
    })
}

struct DatasetRow {
    name: String,
    repo: String,
    revision: String,
    when: Option<Ago>,
}

#[derive(Template)]
#[template(path = "project.html")]
struct ProjectPage {
    layout: Layout,
    name: String,
    doc_total: usize,
    open: usize,
    type_chips: Vec<Chip>,
    status_chips: Vec<Chip>,
    disposition_chips: Vec<Chip>,
    filtered: bool,
    docs: Vec<Row>,
    sheets: Vec<sheets::Sheet>,
    pages: Vec<pages::Page>,
    pages_base: String,
    datasets: Vec<DatasetRow>,
    secret_names: Vec<String>,
    docs_unread: bool,
    unread: Vec<String>,
}

// The status filter opens on the active docs, so its "any" chip needs a
// value of its own and the plain link means "active".
const ACTIVE: &str = "active";
const ANY: &str = "any";

fn chips(list: &[Entry], filter: &HashMap<String, String>, key: &str) -> Vec<Chip> {
    let grouped = key == "status";
    let mut values: Vec<&str> = list
        .iter()
        .map(|e| e.meta(key))
        .filter(|v| !v.is_empty() && !(grouped && docs::same_value(v, ACTIVE)))
        .collect();
    values.sort_unstable_by_key(|v| v.to_ascii_lowercase());
    values.dedup_by(|a, b| docs::same_value(a, b));
    let hides = grouped && list.iter().any(Entry::is_finished);
    // A disposition can hide its docs, so one value in use is enough for chips.
    let needed = if key == "disposition" { 1 } else { 2 };
    if values.len() < needed && !filter.contains_key(key) && !hides {
        return Vec::new();
    }
    let chosen = filter.get(key).map(String::as_str);
    let mut out = if grouped {
        vec![
            Chip {
                label: ANY.to_string(),
                href: with_value(filter, key, ANY),
                on: chosen == Some(ANY),
            },
            Chip {
                label: ACTIVE.to_string(),
                href: other_filter(filter, key),
                on: chosen == Some(ACTIVE)
                    || chosen.is_none() && !filter.contains_key("disposition"),
            },
        ]
    } else {
        vec![Chip {
            label: ANY.to_string(),
            href: other_filter(filter, key),
            on: chosen.is_none(),
        }]
    };
    out.extend(values.into_iter().map(|v| Chip {
        label: v.replace('_', " "),
        href: with_value(filter, key, v),
        on: chosen.is_some_and(|c| docs::same_value(c, v)),
    }));
    out
}

fn with_value(filter: &HashMap<String, String>, key: &str, value: &str) -> String {
    let mut href = other_filter(filter, key);
    href.push_str(if href == "?" { "" } else { "&" });
    href.push_str(&format!("{key}={}", query_value(value)));
    href
}

fn shows(entry: &Entry, filter: &HashMap<String, String>) -> bool {
    let same = |key: &str| {
        filter
            .get(key)
            .is_none_or(|want| docs::same_value(entry.meta(key), want))
    };
    let status = entry.meta("status");
    // A chosen disposition shows its docs, finished or not, as in `ag search`.
    let status_shown = match filter.get("status").map(String::as_str) {
        None if filter.contains_key("disposition") => true,
        None | Some(ACTIVE) => !entry.is_finished(),
        Some(ANY) => true,
        Some(want) => docs::same_value(status, want),
    };
    same("type") && same("disposition") && status_shown
}

// A chip changes one filter and keeps the other.
fn other_filter(filter: &HashMap<String, String>, key: &str) -> String {
    let keep: Vec<String> = ["type", "status", "disposition"]
        .iter()
        .filter(|k| **k != key)
        .filter_map(|k| filter.get(*k).map(|v| format!("{k}={}", query_value(v))))
        .collect();
    format!("?{}", keep.join("&"))
}

pub(in crate::serve) async fn project(
    State(app): Shared,
    Path(project): Path<String>,
    Query(filter): Query<HashMap<String, String>>,
) -> Response {
    blocking(move || render_project(&app, project, filter)).await
}

fn render_project(app: &App, project: String, filter: HashMap<String, String>) -> Response {
    // A missing project is an error page, not an empty list.
    if let Err(e) = docs::docs_dir_of(&app.home, &project) {
        return app.fail_error(&e);
    }
    let now = view::now();
    let mut unread = Vec::new();
    let mut times = None;
    let own = scope_entries(app, Scope::Project(&project), &mut times, &mut unread);
    // An unreadable user doc cannot say which projects it links, so every
    // project page names it.
    let linked: Vec<Entry> = scope_entries(app, Scope::User, &mut times, &mut unread)
        .into_iter()
        .filter(|e| e.linked.contains(&project))
        .collect();
    let doc_total = own.len() + linked.len();
    let open = own.iter().chain(&linked).map(|e| e.open).sum();
    let mut rows: Vec<(bool, Row)> = own
        .iter()
        .map(|e| (false, e))
        .chain(linked.iter().map(|e| (true, e)))
        .filter(|(_, e)| shows(e, &filter))
        .map(|(is_linked, e)| {
            let mut row = e.row(now, None, false);
            row.linked = is_linked;
            (e.open > 0, row)
        })
        .collect();
    rows.sort_by(|(a_open, a), (b_open, b)| b_open.cmp(a_open).then(b.at.cmp(&a.at)));
    let all: Vec<Entry> = own.into_iter().chain(linked).collect();
    let docs_unread = !unread.is_empty();
    let sheets = listed(sheets::list(&app.home, &project), "sheets", &mut unread);
    let pages = listed(pages::list(&app.home, &project), "pages", &mut unread);
    let datasets = match datasets::list(&app.home, &project) {
        Ok(listing) => {
            unread.extend(listing.unreadable.iter().map(|n| format!("dataset {n}")));
            listing.datasets
        }
        Err(e) => {
            unread.push(format!("datasets: {e}"));
            Vec::new()
        }
    };
    let datasets = datasets
        .into_iter()
        .map(|d| DatasetRow {
            when: ag_core::secrets::stamp::epoch(&d.pushed_at).map(|t| view::ago(now, t)),
            revision: d.revision[..d.revision.len().min(12)].to_string(),
            name: d.name,
            repo: d.repo,
        })
        .collect();
    let secret_names = match ag_core::secrets::key_list::read(&app.home, &project) {
        Ok(list) => list.names,
        Err(e) => {
            unread.push(format!("secret names: {e}"));
            Vec::new()
        }
    };
    render(ProjectPage {
        layout: Layout::new(&project, vec![home_crumb(), Crumb::here(&project)]),
        secret_names,
        type_chips: chips(&all, &filter, "type"),
        status_chips: chips(&all, &filter, "status"),
        disposition_chips: chips(&all, &filter, "disposition"),
        filtered: !all.is_empty()
            && (filter.contains_key("type")
                || filter.contains_key("disposition")
                || filter.get("status").is_none_or(|s| s != ANY)),
        docs: rows.into_iter().map(|(_, r)| r).collect(),
        sheets,
        pages,
        pages_base: app
            .pages_host
            .as_deref()
            .map(pages_origin)
            .unwrap_or_default(),
        datasets,
        doc_total,
        open,
        name: project,
        docs_unread,
        unread: in_store(&app.home, unread),
    })
}

#[derive(Template)]
#[template(path = "sheet.html")]
struct SheetPage {
    layout: Layout,
    name: String,
    title: String,
    tab: String,
    tabs: Vec<Chip>,
    head: Vec<view::Cell>,
    rows: Vec<Vec<view::Cell>>,
}

pub(in crate::serve) async fn sheet(
    State(app): Shared,
    Path((project, name)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    blocking(move || {
        let crumbs = vec![home_crumb(), project_crumb(&project)];
        render_sheet(&app, &app.home, project, name, query, crumbs, true)
    })
    .await
}

// A sheet of the server's own store, or of an old store, which is read only
// and gets no prompt for an agent to change it.
pub(in crate::serve) fn render_sheet(
    app: &App,
    home: &Home,
    project: String,
    name: String,
    query: HashMap<String, String>,
    mut crumbs: Vec<Crumb>,
    prompt: bool,
) -> Response {
    let found = match sheets::find(home, &project, &name) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let (stored_project, stored_name) = sheets::stored_names(home, &project, &name);
    crumbs.push(Crumb::here(&found.title));
    let mut layout = Layout::new(&found.title, crumbs);
    if prompt {
        layout = layout.with_agent_prompt(view::sheet_prompt(
            &found.title,
            &stored_project,
            &stored_name,
        ));
    } else {
        layout = layout.with_section("legacy");
    }
    let Some(tab) = query
        .get("tab")
        .cloned()
        .or_else(|| found.tabs.first().cloned())
    else {
        return render(SheetPage {
            layout,
            name,
            title: found.title,
            tab: String::new(),
            tabs: Vec::new(),
            head: Vec::new(),
            rows: Vec::new(),
        });
    };
    let csv = match sheets::read_tab(home, &project, &name, &tab) {
        Ok(csv) => csv,
        Err(e) => return app.fail_error(&e),
    };
    let tabs = found
        .tabs
        .iter()
        .map(|t| Chip {
            label: t.clone(),
            href: format!("?tab={}", query_value(t)),
            on: *t == tab,
        })
        .collect();
    let (head, rows) = view::grid(sheets::parse_csv(&csv));
    render(SheetPage {
        layout,
        name,
        title: found.title,
        tab,
        tabs,
        head,
        rows,
    })
}
