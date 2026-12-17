// A project's sheets, pages and dataset pointers over the API, and the brief
// of a doc or a sheet, so a machine with no store works with them on the
// server. Every route is under a project's path, or the user's for a doc's
// brief, so the server's access check of that project applies to it: a
// read for a GET, a write for anything else.

use super::{WRITE_TURN, blocking, failed, reader, writer};
use crate::serve::{App, Shared, Viewer, shown};
use ag_core::docs::Route;
use ag_core::remote::{
    BriefLines, DatasetFound, DatasetList, PageEntry, PageList, PageUpload, SheetEntry, SheetList,
    TabText,
};
use ag_core::{brief, datasets, pages, sheets};
use axum::Json;
use axum::Router;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use std::collections::BTreeMap;
use std::sync::Arc;

// A page comes whole in one request, its files in base64, which takes a
// third more room than the bytes; the client refuses a larger page first.
const PAGE_BODY_LIMIT: usize = (pages::UPLOAD_LIMIT as usize) / 3 * 4 + 1024 * 1024;

pub(super) fn mount(router: Router<Arc<App>>, at: &dyn Fn(&str) -> String) -> Router<Arc<App>> {
    router
        .route(&at("/p/{project}/sheets"), get(sheet_list))
        .route(
            &at("/p/{project}/sheets/{sheet}/tabs/{tab}"),
            get(read_tab).put(write_tab),
        )
        .route(&at("/p/{project}/sheets/{sheet}/brief"), get(sheet_brief))
        .route(&at("/p/{project}/pages"), get(page_list))
        .route(
            &at("/p/{project}/pages/{page}"),
            put(write_page).layer(DefaultBodyLimit::max(PAGE_BODY_LIMIT)),
        )
        .route(&at("/p/{project}/datasets"), get(dataset_list))
        .route(
            &at("/p/{project}/datasets/{dataset}"),
            get(read_dataset).put(write_dataset),
        )
        .route(&at("/p/{project}/docs/{doc}/brief"), get(doc_brief))
        .route(&at("/u/docs/{doc}/brief"), get(doc_brief))
}

type Parts = Path<BTreeMap<String, String>>;

// The tags of a project's sheets or pages, by name. A list still shows
// when the database cannot be read, only without its tags.
pub(in crate::serve) fn tags_of(
    app: &App,
    kind: &str,
    project: &str,
) -> std::collections::HashMap<String, Vec<String>> {
    let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
    db.project_item_tags(kind, project).unwrap_or_default()
}

fn part(parts: &BTreeMap<String, String>, key: &str) -> String {
    parts.get(key).cloned().unwrap_or_default()
}

// A list's unreadable entries name the server's files: they are shown
// without the server's own folder, as an error is.
fn unreadable(app: &App, bad: Vec<String>) -> Vec<String> {
    bad.iter().map(|b| shown(&app.home, b)).collect()
}

async fn sheet_list(State(app): Shared, viewer: Viewer, Path(parts): Parts) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    blocking(move || {
        let project = part(&parts, "project");
        match sheets::list(&app.home, &project) {
            Ok(listed) => {
                let mut tags = tags_of(&app, "sheet", &project);
                Json(SheetList {
                    sheets: listed
                        .items
                        .into_iter()
                        .map(|s| SheetEntry {
                            tags: tags.remove(&s.name).unwrap_or_default(),
                            name: s.name,
                            title: s.title,
                            tabs: s.tabs,
                        })
                        .collect(),
                    unreadable: unreadable(&app, listed.unreadable),
                })
                .into_response()
            }
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn read_tab(State(app): Shared, viewer: Viewer, Path(parts): Parts) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    blocking(move || {
        let (project, sheet, tab) = (
            part(&parts, "project"),
            part(&parts, "sheet"),
            part(&parts, "tab"),
        );
        match sheets::read_tab(&app.home, &project, &sheet, &tab) {
            Ok(text) => Json(TabText { text }).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn write_tab(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(parts): Parts,
    Json(input): Json<TabText>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let (project, sheet, tab) = (
            part(&parts, "project"),
            part(&parts, "sheet"),
            part(&parts, "tab"),
        );
        let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let written = sheets::set(&app.home, &project, &sheet, &tab, &input.text)
            .and_then(|()| sheets::tab_file(&app.home, &project, &sheet, &tab));
        match written {
            Ok(file) => {
                app.wrote(&Viewer(Some(actor)), "sheet.write", &file);
                StatusCode::NO_CONTENT.into_response()
            }
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn page_list(State(app): Shared, viewer: Viewer, Path(parts): Parts) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    blocking(move || {
        let project = part(&parts, "project");
        match pages::list(&app.home, &project) {
            Ok(listed) => {
                let mut tags = tags_of(&app, "page", &project);
                Json(PageList {
                    pages: listed
                        .items
                        .into_iter()
                        .map(|p| PageEntry {
                            tags: tags.remove(&p.name).unwrap_or_default(),
                            name: p.name,
                            bytes: p.bytes,
                        })
                        .collect(),
                    unreadable: unreadable(&app, listed.unreadable),
                })
                .into_response()
            }
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn write_page(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(parts): Parts,
    Json(input): Json<PageUpload>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let (project, page) = (part(&parts, "project"), part(&parts, "page"));
        let files = match input.files() {
            Ok(files) => files,
            Err(e) => return failed(&app, &e),
        };
        let bytes = files.iter().map(|f| f.bytes.len() as u64).sum();
        let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        match pages::add_files(&app.home, &project, &page, &files) {
            Ok(dir) => {
                app.wrote(&Viewer(Some(actor)), "page.write", &dir);
                let tags = tags_of(&app, "page", &project)
                    .remove(&page)
                    .unwrap_or_default();
                Json(PageEntry {
                    name: page,
                    bytes,
                    tags,
                })
                .into_response()
            }
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn dataset_list(State(app): Shared, viewer: Viewer, Path(parts): Parts) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    blocking(move || {
        let project = part(&parts, "project");
        match datasets::list(&app.home, &project) {
            Ok(listing) => Json(DatasetList {
                datasets: listing
                    .datasets
                    .into_iter()
                    .map(|d| datasets::Entry {
                        name: d.name.clone(),
                        dataset: d,
                    })
                    .collect(),
                unreadable: listing.unreadable,
            })
            .into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn read_dataset(State(app): Shared, viewer: Viewer, Path(parts): Parts) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    blocking(move || {
        let (project, name) = (part(&parts, "project"), part(&parts, "dataset"));
        match datasets::find(&app.home, &project, &name) {
            Ok(dataset) => Json(DatasetFound { dataset }).into_response(),
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn write_dataset(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Path(parts): Parts,
    Json(input): Json<datasets::Dataset>,
) -> Response {
    let actor = match writer(viewer, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let (project, name) = (part(&parts, "project"), part(&parts, "dataset"));
        let _turn = WRITE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        match datasets::put(&app.home, &project, &name, &input) {
            Ok(file) => {
                app.wrote(&Viewer(Some(actor)), "dataset.write", &file);
                StatusCode::NO_CONTENT.into_response()
            }
            Err(e) => failed(&app, &e),
        }
    })
    .await
}

async fn doc_brief(State(app): Shared, viewer: Viewer, Path(parts): Parts) -> Response {
    let route = Route::Doc {
        project: parts.get("project").cloned(),
        name: part(&parts, "doc"),
    };
    answer_brief(app, viewer, route).await
}

async fn sheet_brief(State(app): Shared, viewer: Viewer, Path(parts): Parts) -> Response {
    let route = Route::Sheet {
        project: part(&parts, "project"),
        name: part(&parts, "sheet"),
    };
    answer_brief(app, viewer, route).await
}

// The brief as the server words it: commands that fetch the files in place
// of the server's paths, and no address, which the machine adds.
async fn answer_brief(app: Arc<App>, viewer: Viewer, route: Route) -> Response {
    if let Err(response) = reader(viewer) {
        return response;
    }
    blocking(move || match brief::of_route(&app.home, &route) {
        Ok(found) => Json(BriefLines {
            lines: found.lines.iter().map(|l| shown(&app.home, l)).collect(),
            warnings: found.warnings.iter().map(|w| shown(&app.home, w)).collect(),
            path: Some(found.path),
        })
        .into_response(),
        Err(e) => failed(&app, &e),
    })
    .await
}
