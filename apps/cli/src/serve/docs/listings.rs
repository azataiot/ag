use super::in_store;
use crate::serve::inbox::{self, Ask, Failure, Item, Need, Pane};
use crate::serve::pages::pages_origin;
use crate::serve::{App, Shared, Viewer, blocking, home_crumb, project_crumb, query_value, render};
use crate::view::{self, Ago, Chip, Crumb, Layout, Row};
use ag_core::server::db::{Level, SecretKind, SecretScope, SecretVersion, in_use};
use ag_core::{Home, datasets, docs, pages, search, sheets};
use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use std::collections::{BTreeMap, BTreeSet, HashMap};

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

// One doc in a listing, as the catalog has it, without opening a file.
#[derive(Clone)]
pub(in crate::serve) struct Entry {
    pub(in crate::serve) project: Option<String>,
    pub(in crate::serve) name: String,
    pub(in crate::serve) title: String,
    pub(in crate::serve) kind: String,
    status: String,
    work: String,
    linked: Vec<String>,
    open: usize,
    pub(in crate::serve) waiting: usize,
    pub(in crate::serve) at: i64,
    tags: Vec<String>,
}

impl Entry {
    pub(in crate::serve) fn of_row(row: search::DocRow) -> Entry {
        Entry {
            project: row.project,
            name: row.name,
            title: row.title,
            kind: row.kind,
            status: row.status,
            work: row.work,
            linked: row.projects,
            open: row.open,
            waiting: row.waiting,
            at: row.changed_at,
            tags: row.tags,
        }
    }

    // Where the doc sits in a list, as the catalog orders it.
    fn cursor(&self) -> search::Cursor {
        search::Cursor::of(self.project.as_deref(), &self.name, self.at)
    }

    pub(in crate::serve) fn href(&self) -> String {
        match &self.project {
            Some(p) => format!("/p/{p}/docs/{}", self.name),
            None => format!("/u/docs/{}", self.name),
        }
    }

    pub(in crate::serve) fn row(
        &self,
        now: i64,
        context: Option<String>,
        look: &view::TagLook,
    ) -> Row {
        Row {
            href: self.href(),
            title: self.title.clone(),
            kind: view::kind(&self.kind),
            tags: look.chips(&self.tags),
            status: view::doc_badge(&self.status),
            work: view::work_badge(&self.work),
            context,
            linked: false,
            open: self.open,
            when: view::ago(now, self.at),
        }
    }

    // What the doc says, without its frontmatter.
    pub(in crate::serve) fn text(&self, app: &App) -> ag_core::Result<String> {
        let scope = self
            .project
            .as_deref()
            .map_or(docs::Scope::User, docs::Scope::Project);
        let doc = docs::find(&app.home, scope, &self.name)?;
        Ok(docs::body(&docs::read(&doc)?).to_string())
    }

    // The project of the doc, or what stands for it in the user scope.
    pub(in crate::serve) fn context(&self) -> String {
        match &self.project {
            Some(p) => p.clone(),
            None => OWN_DOCS.to_string(),
        }
    }
}

pub(in crate::serve) const OWN_DOCS: &str = "your docs";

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
}

// The Docs page before a search: the newest docs, and the person's own.
pub(in crate::serve) struct Shelf {
    pub(in crate::serve) recent: Vec<Row>,
    // "Load older" after the recent docs, and the place of the last one.
    pub(in crate::serve) older: Option<String>,
    pub(in crate::serve) last: String,
    pub(in crate::serve) user_docs: Vec<Row>,
    // What of the docs could not be read, so the lists may miss some.
    pub(in crate::serve) unread: Vec<String>,
    pub(in crate::serve) empty_store: bool,
}

impl Shelf {
    pub(in crate::serve) fn read(
        app: &App,
        viewer: &Viewer,
        query: &HashMap<String, String>,
    ) -> Result<Shelf, Response> {
        let window = Window::of(query).map_err(|e| app.fail(StatusCode::BAD_REQUEST, &e))?;
        Shelf::of(app, viewer, &window).map_err(|e| app.fail_error(&e))
    }

    fn of(app: &App, viewer: &Viewer, window: &Window) -> ag_core::Result<Shelf> {
        let missed = app.missed();
        let projects = app.reach(viewer)?.readable(docs::projects(&app.home)?);
        let catalog = search::Catalog::open(&app.home)?;
        let listing = search::Listing::Inbox(&projects);
        let mut unread = Vec::new();
        inbox::unsure(
            &catalog,
            catalog.unread(listing),
            missed,
            &projects,
            &mut unread,
        );
        let page = catalog.page(
            listing,
            &search::ListFilter::default(),
            window.before.as_ref(),
            window.through.as_ref(),
            window.limit(),
        )?;
        let (now, look) = (view::now(), app.tag_look());
        let entries: Vec<Entry> = page.rows.into_iter().map(Entry::of_row).collect();
        let user_docs: Vec<Row> = catalog
            .scope_rows(docs::Scope::User)?
            .into_iter()
            .map(Entry::of_row)
            .map(|e| {
                let linked = &e.linked;
                e.row(now, (!linked.is_empty()).then(|| linked.join(", ")), &look)
            })
            .collect();
        Ok(Shelf {
            empty_store: projects.is_empty()
                && entries.is_empty()
                && user_docs.is_empty()
                && unread.is_empty(),
            recent: entries
                .iter()
                .map(|e| e.row(now, Some(e.context()), &look))
                .collect(),
            older: page
                .older
                .map(|c| format!("?before={}", query_value(&c.to_string()))),
            last: entries
                .last()
                .map(|e| e.cursor().to_string())
                .unwrap_or_default(),
            user_docs,
            unread: in_store(&app.home, unread),
        })
    }
}

#[derive(Template)]
#[template(path = "index.html")]
struct IndexPage {
    layout: Layout,
    split_script: &'static str,
    // The item in the pane, by its key, and whether the address names one.
    on: Option<String>,
    pane: Option<Pane>,
    reading: bool,
    // The approval that was answered to come here, and how it stands.
    answered: Option<String>,
    // Why the server refused an answer.
    error: Option<String>,
    // What waits for the viewer: what expires soon, the rest, and the docs
    // no one wrote to lately.
    soon: Vec<Need>,
    needs: Vec<Need>,
    still: Vec<Need>,
    waiting: usize,
    // The sources of it that could not be read, and why.
    failed: Vec<Failure>,
    // The kinds of item that wait, with how many of each, when there are
    // two or more.
    asks: Vec<(Ask, usize)>,
    // Agent sessions that say they are blocked, or none when that could not
    // be read.
    blocked: Option<usize>,
}

impl IndexPage {
    fn is_open(&self, key: &str) -> bool {
        self.on.as_deref() == Some(key)
    }
}

// What a request for the start page asks to see.
#[derive(Default)]
pub(in crate::serve) struct Sight {
    pub(in crate::serve) on: Option<String>,
    pub(in crate::serve) answered: Option<i64>,
    pub(in crate::serve) error: Option<String>,
}

pub(in crate::serve) async fn index(
    State(app): Shared,
    viewer: Viewer,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    // An address of the doc list that was here goes where the list is.
    let list: Vec<String> = ["before", "through"]
        .iter()
        .filter_map(|k| Some(format!("{k}={}", query_value(query.get(*k)?))))
        .collect();
    if !list.is_empty() {
        return Redirect::to(&format!("/search?{}", list.join("&"))).into_response();
    }
    let sight = Sight {
        on: query.get("on").cloned(),
        answered: query.get("answered").and_then(|id| id.parse().ok()),
        error: None,
    };
    blocking(move || render_index(&app, &viewer, sight)).await
}

pub(in crate::serve) fn render_index(app: &App, viewer: &Viewer, sight: Sight) -> Response {
    crate::serve::side::load();
    let inbox = match inbox::find(app, viewer) {
        Ok(inbox) => inbox,
        Err(e) => return app.fail_error(&e),
    };
    let now = view::now();
    let [soon, rest, still] = inbox::parts(&inbox.items, now);
    let reading = sight.on.is_some();
    let first = soon.first().or(rest.first()).map(|i| i.key());
    let on = sight.on.or(first);
    let pane = match on
        .as_deref()
        .map(|key| inbox::pane(app, viewer, &inbox, key))
    {
        Some(Err(e)) => return app.fail_error(&e),
        Some(Ok(pane)) => pane,
        None => None,
    };
    let answered = match sight
        .answered
        .map(|id| crate::serve::approvals::answer_given(app, viewer, id))
    {
        Some(Err(e)) => return app.fail_error(&e),
        Some(Ok(answered)) => answered,
        None => None,
    };
    let refused = sight.error.is_some();
    let rows = |items: Vec<&Item>| -> Vec<Need> { items.iter().map(|i| i.need(now)).collect() };
    let (soon, needs, still) = (rows(soon), rows(rest), rows(still));
    let all = || soon.iter().chain(&needs).chain(&still);
    let mut asks: Vec<(Ask, usize)> = Ask::ALL
        .into_iter()
        .map(|ask| (ask, all().filter(|n| n.ask == ask).count()))
        .filter(|(_, n)| *n > 0)
        .collect();
    if asks.len() < 2 {
        asks.clear();
    }
    let layout = Layout::new("Inbox", vec![Crumb::here("Inbox")])
        .headed()
        .with_inbox(inbox.items.len(), inbox.partial())
        .with_section("inbox");
    let failed: Vec<Failure> = inbox
        .failed
        .into_iter()
        .map(|f| Failure {
            why: in_store(&app.home, f.why),
            ..f
        })
        .collect();
    let blocked = crate::serve::sessions::blocked(app, viewer)
        .inspect_err(|e| eprintln!("ag: cannot count the blocked sessions: {e}"))
        .ok();
    let mut response = render(IndexPage {
        layout,
        split_script: &crate::assets::SPLIT_JS.href,
        on,
        pane,
        reading,
        answered,
        error: sight.error,
        waiting: inbox.items.len(),
        soon,
        needs,
        still,
        blocked,
        asks,
        failed,
    });
    if refused {
        *response.status_mut() = StatusCode::CONFLICT;
    }
    response
}

struct DatasetRow {
    name: String,
    repo: String,
    revision: String,
    when: Option<Ago>,
}

// A sheet or a page on the project page, with its tags as chips.
struct SheetRow {
    sheet: sheets::Sheet,
    tags: Vec<view::TagChip>,
}

struct PageRow {
    page: pages::Page,
    tags: Vec<view::TagChip>,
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
    work_chips: Vec<Chip>,
    filtered: bool,
    docs: Vec<Row>,
    // How many docs the filters choose, of which `docs` is one page.
    matching: usize,
    older: Option<String>,
    last: String,
    sheets: Vec<SheetRow>,
    pages: Vec<PageRow>,
    pages_base: String,
    datasets: Vec<DatasetRow>,
    secret_names: Vec<String>,
    docs_unread: bool,
    unread: Vec<String>,
}

// The status filter opens on the open docs, so its "any" chip needs a value
// of its own and the plain link means "open". "other" stands for each value
// outside a field's fixed set.
const OPEN: &str = "open";
const ANY: &str = "any";
const OTHER: &str = "other";

// The chips of one field: the values of its set that docs use, in the set's
// order, each with how many docs its link shows.
fn chips(
    catalog: &search::Catalog,
    listing: search::Listing,
    filter: &HashMap<String, String>,
    field: docs::Field,
) -> ag_core::Result<Vec<Chip>> {
    let key = field.key();
    let chosen = filter.get(key).map(String::as_str);
    let count = |value: Option<&str>| -> ag_core::Result<usize> {
        let mut filter = filter.clone();
        match value {
            Some(value) => filter.insert(key.to_string(), value.to_string()),
            None => filter.remove(key),
        };
        Ok(catalog.count(listing, &list_filter(&filter))?.docs)
    };
    let chip = |value: &str, href: String, on: bool, docs: usize| Chip {
        label: value.replace('_', " "),
        href,
        on,
        count: Some(docs),
    };
    let of_status = field == docs::Field::Status;
    let mut out = Vec::new();
    let mut hides = false;
    if of_status {
        let (any, open) = (count(Some(ANY))?, count(Some(OPEN))?);
        hides = any > open;
        let opens = chosen == Some(OPEN) || chosen.is_none() && !filter.contains_key("work");
        out.push(chip(
            ANY,
            with_value(filter, key, ANY),
            chosen == Some(ANY),
            any,
        ));
        out.push(chip(OPEN, with_value(filter, key, OPEN), opens, open));
    } else {
        let any = count(None)?;
        out.push(chip(ANY, other_filter(filter, key), chosen.is_none(), any));
    }
    let known = |value: &str| {
        field.values().iter().any(|v| docs::same_value(v, value))
            || of_status && (value == ANY || value == OPEN)
    };
    let fixed = out.len();
    for value in field.values().iter().copied().chain([OTHER]) {
        let on = match chosen {
            Some(c) if value == OTHER => !known(c),
            Some(c) => docs::same_value(c, value),
            None => false,
        };
        let docs = count(Some(value))?;
        if docs > 0 || on {
            out.push(chip(value, with_value(filter, key, value), on, docs));
        }
    }
    // A finished work hides its docs, so one value in use is enough.
    let needed = if field == docs::Field::Work { 1 } else { 2 };
    if out.len() - fixed < needed && chosen.is_none() && !hides {
        return Ok(Vec::new());
    }
    Ok(out)
}

fn with_value(filter: &HashMap<String, String>, key: &str, value: &str) -> String {
    let mut href = other_filter(filter, key);
    href.push_str(if href == "?" { "" } else { "&" });
    href.push_str(&format!("{key}={}", query_value(value)));
    href
}

fn pick(value: &str) -> search::Pick {
    match value {
        OTHER => search::Pick::Other,
        value => search::Pick::Is(value.to_string()),
    }
}

// The filters of the project page as the catalog reads them.
fn list_filter(filter: &HashMap<String, String>) -> search::ListFilter {
    let status = match filter.get("status").map(String::as_str) {
        // A chosen work shows its docs, finished or not.
        None if filter.contains_key("work") => search::Status::Any,
        None | Some(OPEN) => search::Status::Open,
        Some(ANY) => search::Status::Any,
        Some(want) => search::Status::Of(pick(want)),
    };
    search::ListFilter {
        kind: filter.get("type").map(|v| pick(v)),
        work: filter.get("work").map(|v| pick(v)),
        status,
    }
}

// A chip changes one filter and keeps the other.
fn other_filter(filter: &HashMap<String, String>, key: &str) -> String {
    let keep: Vec<String> = ["type", "status", "work"]
        .iter()
        .filter(|k| **k != key)
        .filter_map(|k| filter.get(*k).map(|v| format!("{k}={}", query_value(v))))
        .collect();
    format!("?{}", keep.join("&"))
}

pub(in crate::serve) async fn project(
    State(app): Shared,
    viewer: Viewer,
    Path(project): Path<String>,
    Query(filter): Query<HashMap<String, String>>,
) -> Response {
    blocking(move || render_project(&app, &viewer, project, filter)).await
}

// The docs of a project's page: the counts, the chips, and one page of
// the docs that the filters choose, newest first.
#[derive(Default)]
struct ProjectDocs {
    unread: Vec<String>,
    total: usize,
    open: usize,
    type_chips: Vec<Chip>,
    status_chips: Vec<Chip>,
    work_chips: Vec<Chip>,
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
    let chosen = list_filter(filter);
    let page = catalog.page(
        listing,
        &chosen,
        window.before.as_ref(),
        window.through.as_ref(),
        window.limit(),
    )?;
    let chips = |field| chips(&catalog, listing, filter, field);
    Ok(ProjectDocs {
        unread: catalog
            .unread(listing)?
            .into_iter()
            .map(|u| u.why)
            .collect(),
        total: all.docs,
        open: all.open,
        type_chips: chips(docs::Field::Type)?,
        status_chips: chips(docs::Field::Status)?,
        work_chips: chips(docs::Field::Work)?,
        matching: catalog.count(listing, &chosen)?.docs,
        page: page.rows.into_iter().map(Entry::of_row).collect(),
        older: page.older,
    })
}

// The names of the project's secrets in use, never a value, for a viewer
// who writes in the project: the server lists a project's secrets to its
// writers only, so a reader sees none.
fn secret_names(app: &App, viewer: &Viewer, project: &str) -> ag_core::Result<Vec<String>> {
    let Some(actor) = &viewer.0 else {
        return Ok(Vec::new());
    };
    if !app.reach(viewer)?.can(project, Level::Write) {
        return Ok(Vec::new());
    }
    let scope = SecretScope::project(project)?;
    let listed = {
        let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
        db.list_secrets(actor, &scope, None)?
    };
    let mut by_name: BTreeMap<(String, String), Vec<SecretVersion>> = BTreeMap::new();
    for v in listed.versions {
        by_name
            .entry((v.env.clone(), v.name.clone()))
            .or_default()
            .push(v);
    }
    let names: BTreeSet<String> = by_name
        .into_iter()
        .filter(|(_, versions)| in_use(versions).is_some_and(|v| v.kind != SecretKind::Deleted))
        .map(|((_, name), _)| name)
        .collect();
    Ok(names.into_iter().collect())
}

fn render_project(
    app: &App,
    viewer: &Viewer,
    project: String,
    filter: HashMap<String, String>,
) -> Response {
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
    let listed_docs = project_of_catalog(app, &project, &filter, &window);
    let listed_docs = listed_docs.unwrap_or_else(|e| {
        unread.push(format!("the doc list: {e}"));
        ProjectDocs::default()
    });
    unread.extend(listed_docs.unread);
    let look = app.tag_look();
    let rows: Vec<Row> = listed_docs
        .page
        .iter()
        .map(|e| {
            let mut row = e.row(now, None, &look);
            row.linked = e.project.is_none();
            row
        })
        .collect();
    let docs_unread = !unread.is_empty();
    let mut sheet_tags = crate::serve::api::tags_of(app, "sheet", &project);
    let sheets = listed(sheets::list(&app.home, &project), "sheets", &mut unread)
        .into_iter()
        .map(|sheet| SheetRow {
            tags: look.chips(&sheet_tags.remove(&sheet.name).unwrap_or_default()),
            sheet,
        })
        .collect();
    let mut page_tags = crate::serve::api::tags_of(app, "page", &project);
    let pages = listed(pages::list(&app.home, &project), "pages", &mut unread)
        .into_iter()
        .map(|page| PageRow {
            tags: look.chips(&page_tags.remove(&page.name).unwrap_or_default()),
            page,
        })
        .collect();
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
    let secret_names = match secret_names(app, viewer, &project) {
        Ok(names) => names,
        Err(e) => {
            unread.push(format!("secret names: {e}"));
            Vec::new()
        }
    };
    render(ProjectPage {
        layout: Layout::new(&project, vec![home_crumb(), Crumb::here(&project)]).headed(),
        secret_names,
        filtered: listed_docs.total > 0
            && (filter.contains_key("type")
                || filter.contains_key("work")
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
    tags: Vec<view::TagChip>,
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
    // Only the server's own sheets carry tags; an old store's have none.
    let tags = if prompt {
        let carried = crate::serve::api::tags_of(app, "sheet", &project)
            .remove(&found.name)
            .unwrap_or_default();
        app.tag_look().chips(&carried)
    } else {
        Vec::new()
    };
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
            tags,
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
            count: None,
        })
        .collect();
    let (head, rows) = view::grid(sheets::parse_csv(&csv));
    render(SheetPage {
        layout,
        name,
        title: found.title,
        tags,
        tab,
        tabs,
        head,
        rows,
    })
}
