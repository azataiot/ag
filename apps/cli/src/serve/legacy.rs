// The Legacy section of an ag server's console: the docs, sheets and pages of
// the old stores that `[legacy] stores` mounts, read-only and always apart
// from the server's own. Nothing here writes to an old store. The Import
// button copies one old doc into a new server doc and leaves the old copy as
// it was; from then on the old copy is marked imported.

use super::{App, Shared, Viewer, blocking, home_crumb, render, same_origin};
use crate::view::{self, Crumb, Layout};
use ag_core::docs::{self, Scope};
use ag_core::legacy::{self, Store};
use ag_core::server::db::Reach;
use askama::Template;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;

pub(super) const PREFIX: &str = "/legacy";

pub(super) fn mount(router: Router<Arc<App>>) -> Router<Arc<App>> {
    router
        .route(PREFIX, get(index))
        .route("/legacy/{store}/u/docs/{doc}", get(doc))
        .route("/legacy/{store}/p/{project}/docs/{doc}", get(doc))
        .route("/legacy/{store}/u/docs/{doc}/import", post(import))
        .route(
            "/legacy/{store}/p/{project}/docs/{doc}/import",
            post(import),
        )
        .route("/legacy/{store}/u/docs/{doc}/files/{*asset}", get(doc_file))
        .route(
            "/legacy/{store}/p/{project}/docs/{doc}/files/{*asset}",
            get(doc_file),
        )
        .route("/legacy/{store}/p/{project}/sheets/{sheet}", get(sheet))
        .route("/legacy/{store}/p/{project}/pages/{page}", get(page_slash))
        .route("/legacy/{store}/p/{project}/pages/{page}/", get(page))
        .route(
            "/legacy/{store}/p/{project}/pages/{page}/{*asset}",
            get(page),
        )
}

#[derive(Deserialize)]
struct DocPath {
    store: String,
    #[serde(default)]
    project: Option<String>,
    doc: String,
    #[serde(default)]
    asset: Option<String>,
}

impl DocPath {
    fn scope(&self) -> Scope<'_> {
        self.project.as_deref().map_or(Scope::User, Scope::Project)
    }
}

#[derive(Deserialize)]
struct PagePath {
    store: String,
    project: String,
    page: String,
    #[serde(default)]
    asset: Option<String>,
}

impl App {
    fn legacy_store(&self, label: &str) -> Option<&Store> {
        self.legacy.iter().find(|s| s.label == label)
    }

    // A server's doc of the same scope and name: what an imported old doc
    // links to.
    fn server_has(&self, project: Option<&str>, name: &str) -> bool {
        let scope = project.map_or(Scope::User, Scope::Project);
        docs::find(&self.home, scope, name).is_ok()
    }
}

fn legacy_crumb() -> Crumb {
    Crumb::link("Legacy", PREFIX.to_string())
}

fn no_store(app: &App, label: &str) -> Response {
    app.fail(
        StatusCode::NOT_FOUND,
        &format!("this server mounts no old store named {label:?}"),
    )
}

struct Row {
    href: String,
    title: String,
    meta: String,
    status: Option<view::Badge>,
    // The server has its own doc of this name: the old one was imported.
    imported: bool,
}

struct Group {
    label: String,
    docs: Vec<Row>,
    sheets: Vec<Row>,
    pages: Vec<Row>,
}

struct StoreView {
    label: String,
    path: String,
    groups: Vec<Group>,
    unreadable: Vec<String>,
}

#[derive(Template)]
#[template(path = "legacy.html")]
struct IndexPage {
    layout: Layout,
    stores: Vec<StoreView>,
}

async fn index(State(app): Shared, viewer: Viewer) -> Response {
    blocking(move || {
        let reach = match app.reach(&viewer) {
            Ok(reach) => reach,
            Err(e) => return app.fail_error(&e),
        };
        let stores = app
            .legacy
            .iter()
            .map(|s| store_view(&app, s, &reach))
            .collect();
        render(IndexPage {
            layout: Layout::new("Legacy", vec![home_crumb(), Crumb::here("Legacy")])
                .with_section("legacy")
                .headed(),
            stores,
        })
    })
    .await
}

fn store_view(app: &App, store: &Store, reach: &Reach) -> StoreView {
    let mut unreadable = Vec::new();
    let mut groups: Vec<Group> = Vec::new();
    let listed = match legacy::docs(store, None) {
        Ok(listed) => listed,
        Err(e) => {
            unreadable.push(e.to_string());
            docs::Listed::default()
        }
    };
    unreadable.extend(listed.unreadable);
    let mut scopes: Vec<Option<String>> = vec![None];
    match docs::projects(&store.home) {
        Ok(projects) => scopes.extend(projects.into_iter().map(Some)),
        Err(e) => unreadable.push(e.to_string()),
    }
    for project in scopes {
        if project.as_deref().is_some_and(|p| !reach.reads(p)) {
            continue;
        }
        let docs: Vec<Row> = listed
            .items
            .iter()
            .filter(|d| d.project == project)
            .map(|d| {
                let name = &d.doc.name;
                let status = d.doc.meta.get("status").cloned().unwrap_or_default();
                let imported = app.server_has(project.as_deref(), name);
                Row {
                    href: store.web_path(project.as_deref(), name),
                    title: d.doc.title(),
                    meta: name.clone(),
                    status: view::doc_badge(&status),
                    imported,
                }
            })
            .collect();
        let (mut sheets, mut pages) = (Vec::new(), Vec::new());
        if let Some(p) = project.as_deref() {
            match ag_core::sheets::list(&store.home, p) {
                Ok(listed) => {
                    unreadable.extend(listed.unreadable);
                    sheets = listed
                        .items
                        .into_iter()
                        .map(|s| Row {
                            href: format!("/legacy/{}/p/{p}/sheets/{}", store.label, s.name),
                            meta: format!(
                                "{} {}",
                                s.tabs.len(),
                                if s.tabs.len() == 1 { "tab" } else { "tabs" }
                            ),
                            title: s.title,
                            status: None,
                            imported: false,
                        })
                        .collect();
                }
                Err(e) => unreadable.push(format!("{p}: {e}")),
            }
            match ag_core::pages::list(&store.home, p) {
                Ok(listed) => {
                    unreadable.extend(listed.unreadable);
                    pages = listed
                        .items
                        .into_iter()
                        .map(|pg| Row {
                            href: format!("/legacy/{}/p/{p}/pages/{}/", store.label, pg.name),
                            meta: format!("HTML page · {} KB", pg.bytes.div_ceil(1024)),
                            title: pg.name,
                            status: None,
                            imported: false,
                        })
                        .collect();
                }
                Err(e) => unreadable.push(format!("{p}: {e}")),
            }
        }
        if docs.is_empty() && sheets.is_empty() && pages.is_empty() {
            continue;
        }
        groups.push(Group {
            label: project.unwrap_or_else(|| "User scope".to_string()),
            docs,
            sheets,
            pages,
        });
    }
    StoreView {
        label: store.label.clone(),
        path: store.home.root.display().to_string(),
        groups,
        unreadable,
    }
}

#[derive(Template)]
#[template(path = "legacy-doc.html")]
struct DocPage {
    layout: Layout,
    title: String,
    store: String,
    path: String,
    html: String,
    // The server's doc of this name, when there is one.
    on_server: Option<String>,
    import_url: String,
    // The server has the project this doc would go into.
    can_import: bool,
    has_mermaid: bool,
    mermaid: &'static str,
    script_href: &'static str,
}

async fn doc(State(app): Shared, Path(path): Path<DocPath>) -> Response {
    blocking(move || doc_page(&app, &path)).await
}

fn doc_page(app: &App, path: &DocPath) -> Response {
    let Some(store) = app.legacy_store(&path.store) else {
        return no_store(app, &path.store);
    };
    let scope = path.scope();
    let found = match legacy::find(store, scope, &path.doc) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let text = match docs::read(&found) {
        Ok(text) => text,
        Err(e) => return app.fail_error(&e),
    };
    let base = match path.project.as_deref() {
        Some(p) => format!("/legacy/{}/p/{p}/docs", store.label),
        None => format!("/legacy/{}/u/docs", store.label),
    };
    let html = docs::render(&text, &base, &found);
    let has_mermaid = html.contains("language-mermaid");
    let title = found.title();
    let mut crumbs = vec![home_crumb(), legacy_crumb(), Crumb::here(&store.label)];
    crumbs.push(Crumb::here(path.project.as_deref().unwrap_or("User scope")));
    crumbs.push(Crumb::here(&title));
    let on_server = app
        .server_has(path.project.as_deref(), &path.doc)
        .then(|| format!("{}/{}", scope.web_path(), path.doc));
    let can_import = match path.project.as_deref() {
        Some(p) => docs::docs_dir_of(&app.home, p).is_ok(),
        None => true,
    };
    render(DocPage {
        layout: Layout::new(&title, crumbs).with_section("legacy"),
        title,
        store: store.label.clone(),
        path: found.path.display().to_string(),
        html,
        on_server,
        import_url: format!(
            "{}/import",
            store.web_path(path.project.as_deref(), &path.doc)
        ),
        can_import,
        has_mermaid,
        mermaid: super::pages::MERMAID,
        script_href: &crate::assets::LEGACY_DOC_JS.href,
    })
}

async fn import(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(path): Path<DocPath>,
) -> Response {
    blocking(move || {
        if !same_origin(&headers, &app.listen) {
            return app.fail(StatusCode::FORBIDDEN, "cross-origin import refused");
        }
        let Some(store) = app.legacy_store(&path.store) else {
            return no_store(&app, &path.store);
        };
        let scope = path.scope();
        match legacy::copy_doc(store, &app.home, scope, &path.doc) {
            Ok(made) => {
                let folder = made.parent().unwrap_or(&made).to_path_buf();
                app.wrote(&viewer, "doc.import", &folder);
                let to = format!("{}/{}", scope.web_path(), path.doc);
                Redirect::to(&to).into_response()
            }
            Err(e) => app.fail_error(&e),
        }
    })
    .await
}

// A file of an old doc's folder, sandboxed as the server's own doc files are.
async fn doc_file(State(app): Shared, Path(path): Path<DocPath>) -> Response {
    blocking(move || {
        let Some(store) = app.legacy_store(&path.store) else {
            return no_store(&app, &path.store);
        };
        super::docs::doc_file(
            &app,
            &store.home,
            path.scope(),
            &path.doc,
            path.asset.as_deref().unwrap_or_default(),
        )
    })
    .await
}

async fn sheet(
    State(app): Shared,
    Path((store, project, name)): Path<(String, String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    blocking(move || {
        let Some(old) = app.legacy_store(&store) else {
            return no_store(&app, &store);
        };
        let crumbs = vec![
            home_crumb(),
            legacy_crumb(),
            Crumb::here(&old.label),
            Crumb::here(&project),
        ];
        super::docs::render_sheet(&app, &old.home, project, name, query, crumbs, false)
    })
    .await
}

async fn page_slash(State(app): Shared, Path(path): Path<PagePath>) -> Response {
    if app.legacy_store(&path.store).is_none() {
        super::side::load();
        return no_store(&app, &path.store);
    }
    if docs::check_part(&path.project).is_err() || docs::check_part(&path.page).is_err() {
        super::side::load();
        return app.fail(StatusCode::NOT_FOUND, "not a page name");
    }
    Redirect::permanent(&format!(
        "/legacy/{}/p/{}/pages/{}/",
        path.store, path.project, path.page
    ))
    .into_response()
}

// An old page always runs in the sandbox of the main origin, never on the
// pages host: it was written for a store's own web view.
async fn page(State(app): Shared, Path(path): Path<PagePath>) -> Response {
    blocking(move || {
        let Some(store) = app.legacy_store(&path.store) else {
            return no_store(&app, &path.store);
        };
        let asset = path.asset.unwrap_or_default();
        let (len, body) =
            match ag_core::pages::resolve(&store.home, &path.project, &path.page, &asset)
                .and_then(|file| super::stream_file(&file))
            {
                Ok(file) => file,
                Err(e) => return app.fail_error(&e),
            };
        let kind = super::pages::content_type(if asset.is_empty() {
            "index.html"
        } else {
            &asset
        });
        (
            [
                (header::CONTENT_TYPE, kind.to_string()),
                (header::CONTENT_LENGTH, len.to_string()),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
                (
                    header::CONTENT_SECURITY_POLICY,
                    super::pages::PAGE_SANDBOX_CSP.to_string(),
                ),
            ],
            body,
        )
            .into_response()
    })
    .await
}

/// Search hits from the old stores, for the search page's own group.
pub(super) fn search(
    app: &App,
    text: &str,
    limit: usize,
    filter: &ag_core::search::Filter,
) -> Vec<ag_core::search::Hit> {
    let mode = &app.server;
    let dir = legacy::index_dir(mode.server.root());
    let mut hits = Vec::new();
    for store in &app.legacy {
        match legacy::search(store, &dir, text, limit, filter) {
            Ok(found) => hits.extend(found),
            Err(e) => eprintln!("ag: cannot search the old store {}: {e}", store.label),
        }
    }
    hits.truncate(limit);
    hits
}
