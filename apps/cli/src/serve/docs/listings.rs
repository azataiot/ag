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
#[derive(Clone)]
struct Entry {
    project: Option<String>,
    name: String,
    title: String,
    kind: String,
    status: String,
    work: String,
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
            work: field("work"),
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
            work: row.work,
            disposition: row.disposition,
            linked: row.projects,
            open: row.open,
            waiting: row.waiting,
            at: row.changed_at,
        }
    }

    // Where the doc sits in a list, as the catalog orders it.
    fn cursor(&self) -> search::Cursor {
        search::Cursor::of(self.project.as_deref(), &self.name, self.at)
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
            "work" => &self.work,
            "disposition" => &self.disposition,
            _ => "",
        }
    }

    fn is_finished(&self) -> bool {
        docs::is_finished(&self.status, &self.work, &self.disposition)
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
            work: view::work_badge(&self.work),
            context,
            reason,
            reason_kind,
            linked: false,
            disposition: Some(self.disposition.clone()).filter(|d| !d.is_empty()),
            open: self.open,
            when: view::ago(now, self.at),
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

// A list shows the newest PAGE docs, and "Load older" the next PAGE. A
// window named by `through` (as the page's script keeps it in the address
// after loading older rows) shows every row down to that one, up to WINDOW.
const PAGE: usize = 100;
const WINDOW: usize = 1000;

// The rows that a list page shows: after `before`, and down to `through`.
struct Window {
    before: Option<search::Cursor>,
    through: Option<search::Cursor>,
}

impl Window {
    fn of(query: &HashMap<String, String>) -> Result<Window, String> {
        let cursor = |key: &str| match query.get(key).filter(|v| !v.is_empty()) {
            None => Ok(None),
            Some(v) => search::Cursor::parse(v)
                .map(Some)
                .ok_or_else(|| format!("{key}={v:?} is not a place in a doc list")),
        };
        Ok(Window {
            before: cursor("before")?,
            through: cursor("through")?,
        })
    }

    fn limit(&self) -> usize {
        if self.through.is_some() { WINDOW } else { PAGE }
    }

    // A store's web view holds every doc already, so it pages in memory.
    fn cut(&self, mut list: Vec<Entry>) -> (Vec<Entry>, Option<search::Cursor>) {
        list.sort_by_cached_key(Entry::cursor);
        list.retain(|e| self.before.as_ref().is_none_or(|b| e.cursor() > *b));
        let shown = list
            .iter()
            .take_while(|e| self.through.as_ref().is_none_or(|t| e.cursor() <= *t))
            .count()
            .min(self.limit());
        let more = list.len() > shown;
        list.truncate(shown);
        let older = more.then(|| list.last().map(Entry::cursor)).flatten();
        (list, older)
    }
}

// What the inbox shows, from the catalog or from the doc folders.
#[derive(Default)]
struct Inbox {
    needs: Vec<Entry>,
    cards: Vec<ProjectCard>,
    user: Vec<Entry>,
    total: usize,
    page: Vec<Entry>,
    older: Option<search::Cursor>,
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
    // "Load older" after the recent docs, and the place of the last one.
    older: Option<String>,
    last: String,
    projects: Vec<ProjectCard>,
    user_docs: Vec<Row>,
    doc_total: usize,
    empty_store: bool,
    unread: Vec<String>,
}

pub(in crate::serve) async fn index(
    State(app): Shared,
    viewer: Viewer,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    blocking(move || render_index(&app, &viewer, &query)).await
}

fn render_index(app: &App, viewer: &Viewer, query: &HashMap<String, String>) -> Response {
    let window = match Window::of(query) {
        Ok(window) => window,
        Err(e) => return app.fail(StatusCode::BAD_REQUEST, &e),
    };
    let projects = docs::projects(&app.home).and_then(|all| Ok(app.reach(viewer)?.readable(all)));
    let projects = match projects {
        Ok(projects) => projects,
        Err(e) => return app.fail(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let now = view::now();
    let mut unread = Vec::new();
    for p in docs::unservable_projects(&app.home).unwrap_or_default() {
        unread.push(format!(
            "project {p:?}: a project name with characters other than letters, digits, `.`, `_` and `-` has no page"
        ));
    }
    let inbox = if app.server.is_some() {
        inbox_of_catalog(app, &projects, &window, now, &mut unread)
    } else {
        inbox_of_folders(app, &projects, &window, now, &mut unread)
    };
    let user_docs = inbox
        .user
        .iter()
        .map(|e| {
            let linked = &e.linked;
            e.row(now, (!linked.is_empty()).then(|| linked.join(", ")), false)
        })
        .collect();
    let needs: Vec<Row> = inbox
        .needs
        .iter()
        .map(|e| e.row(now, Some(e.context()), true))
        .collect();
    let has_approval = needs.iter().any(|r| r.reason_kind == "approval");
    let has_agent = needs.iter().any(|r| r.reason_kind == "agent");
    let needs_filters = has_approval && has_agent;
    let recent = inbox
        .page
        .iter()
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
        older: inbox
            .older
            .map(|c| format!("?before={}", query_value(&c.to_string()))),
        last: inbox
            .page
            .last()
            .map(|e| e.cursor().to_string())
            .unwrap_or_default(),
        empty_store: inbox.total == 0 && inbox.cards.is_empty() && unread.is_empty(),
        doc_total: inbox.total,
        projects: inbox.cards,
        user_docs,
        unread: in_store(&app.home, unread),
    })
}

// An ag server reads the inbox from its catalog: the docs that wait on
// someone, a count for each project and one page of the newest docs, and
// never every row.
fn inbox_of_catalog(
    app: &App,
    projects: &[String],
    window: &Window,
    now: i64,
    unread: &mut Vec<String>,
) -> Inbox {
    let read = || -> ag_core::Result<Inbox> {
        let catalog = search::Catalog::open(&app.home)?;
        let listing = search::Listing::Inbox(projects);
        let counts = catalog.by_project(projects)?;
        let cards = projects
            .iter()
            .map(|p| {
                let count = counts.get(p).copied().unwrap_or_default();
                ProjectCard {
                    name: p.clone(),
                    docs: count.docs,
                    open: count.open,
                    when: count.at.map(|t| view::ago(now, t)),
                }
            })
            .collect();
        let page = catalog.page(
            listing,
            &search::ListFilter::default(),
            window.before.as_ref(),
            window.through.as_ref(),
            window.limit(),
        )?;
        let mut user: Vec<Entry> = search::rows(&app.home, Scope::User)?
            .into_iter()
            .map(Entry::of_row)
            .collect();
        newest_first(&mut user);
        Ok(Inbox {
            needs: catalog
                .needs(listing)?
                .into_iter()
                .map(Entry::of_row)
                .collect(),
            cards,
            user,
            total: catalog.count(listing, &search::ListFilter::default())?.docs,
            page: page.rows.into_iter().map(Entry::of_row).collect(),
            older: page.older,
        })
    };
    read().unwrap_or_else(|e| {
        unread.push(format!("the doc list: {e}"));
        Inbox::default()
    })
}

// A store's web view reads each doc and its comments.
fn inbox_of_folders(
    app: &App,
    projects: &[String],
    window: &Window,
    now: i64,
    unread: &mut Vec<String>,
) -> Inbox {
    let mut all = Vec::new();
    let mut cards = Vec::new();
    let mut times = None;
    let mut user = scope_entries(app, Scope::User, &mut times, unread);
    for p in projects {
        let list = scope_entries(app, Scope::Project(p), &mut times, unread);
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
    let user_copy: Vec<Entry> = user.iter().map(Entry::clone).collect();
    all.extend(user);
    let total = all.len();
    let mut needs: Vec<Entry> = all
        .iter()
        .filter(|e| e.needs_owner())
        .map(Entry::clone)
        .collect();
    needs.sort_by_cached_key(Entry::cursor);
    let (page, older) = window.cut(all);
    Inbox {
        needs,
        cards,
        user: user_copy,
        total,
        page,
        older,
    }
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
    // An ag server patches the page live.
    live: bool,
    name: String,
    doc_total: usize,
    open: usize,
    type_chips: Vec<Chip>,
    status_chips: Vec<Chip>,
    work_chips: Vec<Chip>,
    disposition_chips: Vec<Chip>,
    filtered: bool,
    docs: Vec<Row>,
    // How many docs the filters choose, of which `docs` is one page.
    matching: usize,
    older: Option<String>,
    last: String,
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

// The chips of one filter, from the values that the docs use. `hides` says
// that some doc is finished, so the active filter leaves one out.
fn chips<'a>(
    values: impl Iterator<Item = &'a str>,
    hides: bool,
    filter: &HashMap<String, String>,
    key: &str,
) -> Vec<Chip> {
    let grouped = key == "status";
    let mut values: Vec<&str> = values
        .filter(|v| !v.is_empty() && !(grouped && docs::same_value(v, ACTIVE)))
        .collect();
    values.sort_unstable_by_key(|v| v.to_ascii_lowercase());
    values.dedup_by(|a, b| docs::same_value(a, b));
    let hides = grouped && hides;
    // A disposition or a work can hide its docs, so one value in use is
    // enough for chips.
    let needed = if matches!(key, "disposition" | "work") {
        1
    } else {
        2
    };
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
                on: chosen == Some(ACTIVE) || chosen.is_none() && !chooses_finished(filter),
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

// A chosen disposition or work shows its docs, finished or not, as in
// `ag search`, unless a status is chosen too.
fn chooses_finished(filter: &HashMap<String, String>) -> bool {
    filter.contains_key("disposition") || filter.contains_key("work")
}

fn with_value(filter: &HashMap<String, String>, key: &str, value: &str) -> String {
    let mut href = other_filter(filter, key);
    href.push_str(if href == "?" { "" } else { "&" });
    href.push_str(&format!("{key}={}", query_value(value)));
    href
}

// The filters of the project page as the catalog reads them; `shows` is
// the same choice for a store's web view.
fn list_filter(filter: &HashMap<String, String>) -> search::ListFilter {
    let status = match filter.get("status").map(String::as_str) {
        None if chooses_finished(filter) => search::Status::Any,
        None | Some(ACTIVE) => search::Status::Active,
        Some(ANY) => search::Status::Any,
        Some(want) => search::Status::Is(want.to_string()),
    };
    search::ListFilter {
        kind: filter.get("type").cloned(),
        disposition: filter.get("disposition").cloned(),
        work: filter.get("work").cloned(),
        status,
    }
}

fn shows(entry: &Entry, filter: &HashMap<String, String>) -> bool {
    let same = |key: &str| {
        filter
            .get(key)
            .is_none_or(|want| docs::same_value(entry.meta(key), want))
    };
    let status = entry.meta("status");
    let status_shown = match filter.get("status").map(String::as_str) {
        None if chooses_finished(filter) => true,
        None | Some(ACTIVE) => !entry.is_finished(),
        Some(ANY) => true,
        Some(want) => docs::same_value(status, want),
    };
    same("type") && same("disposition") && same("work") && status_shown
}

// A chip changes one filter and keeps the other.
fn other_filter(filter: &HashMap<String, String>, key: &str) -> String {
    let keep: Vec<String> = ["type", "status", "work", "disposition"]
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

// The docs of a project's page: the counts, the chips, and one page of
// the docs that the filters choose, newest first.
#[derive(Default)]
struct ProjectDocs {
    total: usize,
    open: usize,
    type_chips: Vec<Chip>,
    status_chips: Vec<Chip>,
    work_chips: Vec<Chip>,
    disposition_chips: Vec<Chip>,
    matching: usize,
    page: Vec<Entry>,
    older: Option<search::Cursor>,
}

fn project_of_catalog(
    app: &App,
    project: &str,
    filter: &HashMap<String, String>,
    window: &Window,
) -> ag_core::Result<ProjectDocs> {
    let catalog = search::Catalog::open(&app.home)?;
    let listing = search::Listing::Project(project);
    let all = catalog.count(listing, &search::ListFilter::default())?;
    let values = catalog.values(listing)?;
    let chosen = list_filter(filter);
    let page = catalog.page(
        listing,
        &chosen,
        window.before.as_ref(),
        window.through.as_ref(),
        window.limit(),
    )?;
    let hides = values
        .states
        .iter()
        .any(|(s, w, d)| docs::is_finished(s, w, d));
    Ok(ProjectDocs {
        total: all.docs,
        open: all.open,
        type_chips: chips(
            values.kinds.iter().map(String::as_str),
            false,
            filter,
            "type",
        ),
        status_chips: chips(
            values.states.iter().map(|(s, _, _)| s.as_str()),
            hides,
            filter,
            "status",
        ),
        work_chips: chips(
            values.states.iter().map(|(_, w, _)| w.as_str()),
            false,
            filter,
            "work",
        ),
        disposition_chips: chips(
            values.states.iter().map(|(_, _, d)| d.as_str()),
            false,
            filter,
            "disposition",
        ),
        matching: catalog.count(listing, &chosen)?.docs,
        page: page.rows.into_iter().map(Entry::of_row).collect(),
        older: page.older,
    })
}

fn project_of_folders(
    app: &App,
    project: &str,
    filter: &HashMap<String, String>,
    window: &Window,
    unread: &mut Vec<String>,
) -> ProjectDocs {
    let mut times = None;
    let own = scope_entries(app, Scope::Project(project), &mut times, unread);
    // An unreadable user doc cannot say which projects it links, so every
    // project page names it.
    let linked: Vec<Entry> = scope_entries(app, Scope::User, &mut times, unread)
        .into_iter()
        .filter(|e| e.linked.iter().any(|p| p == project))
        .collect();
    let all: Vec<Entry> = own.into_iter().chain(linked).collect();
    let hides = all.iter().any(Entry::is_finished);
    let chips_of =
        |key: &str, hides: bool| chips(all.iter().map(|e| e.meta(key)), hides, filter, key);
    let (type_chips, status_chips, work_chips, disposition_chips) = (
        chips_of("type", false),
        chips_of("status", hides),
        chips_of("work", false),
        chips_of("disposition", false),
    );
    let total = all.len();
    let open = all.iter().map(|e| e.open).sum();
    let chosen: Vec<Entry> = all.into_iter().filter(|e| shows(e, filter)).collect();
    let matching = chosen.len();
    let (page, older) = window.cut(chosen);
    ProjectDocs {
        total,
        open,
        type_chips,
        status_chips,
        work_chips,
        disposition_chips,
        matching,
        page,
        older,
    }
}

fn render_project(app: &App, project: String, filter: HashMap<String, String>) -> Response {
    // A missing project is an error page, not an empty list.
    if let Err(e) = docs::docs_dir_of(&app.home, &project) {
        return app.fail_error(&e);
    }
    let window = match Window::of(&filter) {
        Ok(window) => window,
        Err(e) => return app.fail(StatusCode::BAD_REQUEST, &e),
    };
    let now = view::now();
    let mut unread = Vec::new();
    let listed_docs = if app.server.is_some() {
        project_of_catalog(app, &project, &filter, &window).unwrap_or_else(|e| {
            unread.push(format!("the doc list: {e}"));
            ProjectDocs::default()
        })
    } else {
        project_of_folders(app, &project, &filter, &window, &mut unread)
    };
    let rows: Vec<Row> = listed_docs
        .page
        .iter()
        .map(|e| {
            let mut row = e.row(now, None, false);
            row.linked = e.project.is_none();
            row
        })
        .collect();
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
        live: app.server.is_some(),
        secret_names,
        filtered: listed_docs.total > 0
            && (filter.contains_key("type")
                || chooses_finished(&filter)
                || filter.get("status").is_none_or(|s| s != ANY)),
        older: listed_docs
            .older
            .map(|c| with_value(&filter, "before", &c.to_string())),
        last: listed_docs
            .page
            .last()
            .map(|e| e.cursor().to_string())
            .unwrap_or_default(),
        type_chips: listed_docs.type_chips,
        status_chips: listed_docs.status_chips,
        work_chips: listed_docs.work_chips,
        disposition_chips: listed_docs.disposition_chips,
        docs: rows,
        matching: listed_docs.matching,
        sheets,
        pages,
        pages_base: app
            .pages_host
            .as_deref()
            .map(pages_origin)
            .unwrap_or_default(),
        datasets,
        doc_total: listed_docs.total,
        open: listed_docs.open,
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
