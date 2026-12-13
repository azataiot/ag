use super::{Shared, Viewer, home_crumb, render, shown};
use crate::view::{self, Crumb, Layout};
use ag_core::search;
use askama::Template;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const SEARCH_LIMIT: usize = 20;

#[derive(Deserialize)]
pub(super) struct SearchQuery {
    #[serde(default)]
    q: String,
}

// The index is SQLite and may wait on another writer, so it runs off the
// async workers.
async fn find(
    app: &Arc<super::App>,
    viewer: Viewer,
    text: &str,
) -> ag_core::Result<Vec<search::Hit>> {
    let app = app.clone();
    let text = text.to_string();
    tokio::task::spawn_blocking(move || {
        let filter = search::Filter {
            hidden: app.reach(&viewer)?.hidden(),
            ..search::Filter::everything()
        };
        search::search(&app.home, &text, SEARCH_LIMIT, &filter)
    })
    .await
    .map_err(|e| ag_core::Error::new(e.to_string()))?
}

struct SearchRow {
    href: String,
    title: String,
    place: String,
    kind: view::Kind,
    status: Option<view::Badge>,
    snippet: Vec<search::Segment>,
}

#[derive(Template)]
#[template(path = "search.html")]
struct SearchPage {
    layout: Layout,
    q: String,
    hits: Vec<SearchRow>,
}

pub(super) async fn search_page(
    State(app): Shared,
    viewer: Viewer,
    Query(query): Query<SearchQuery>,
) -> Response {
    let q = query.q.trim().to_string();
    let hits = match find(&app, viewer, &q).await {
        Ok(hits) => hits,
        Err(e) => return app.fail(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let hits = hits
        .into_iter()
        .map(|h| SearchRow {
            place: h.place(),
            kind: view::kind(&h.kind),
            status: view::doc_badge(&h.status),
            href: h.url,
            title: h.title,
            snippet: h.snippet,
        })
        .collect();
    render(SearchPage {
        layout: Layout::new("Search", vec![home_crumb(), Crumb::here("Search")])
            .with_section("search"),
        q,
        hits,
    })
}

#[derive(Serialize)]
struct Found {
    url: String,
    title: String,
    place: String,
    kind: String,
    kind_letter: String,
    kind_class: &'static str,
    status: String,
    snippet: Vec<Part>,
}

#[derive(Serialize)]
struct Part {
    text: String,
    matched: bool,
}

#[derive(Serialize)]
struct Results {
    hits: Vec<Found>,
}

pub(super) async fn search_results(
    State(app): Shared,
    viewer: Viewer,
    Query(query): Query<SearchQuery>,
) -> Response {
    let hits = match find(&app, viewer, &query.q).await {
        Ok(hits) => hits,
        Err(e) => {
            let message = shown(&app.home, &e.to_string());
            return (StatusCode::INTERNAL_SERVER_ERROR, message).into_response();
        }
    };
    let hits = hits
        .into_iter()
        .map(|h| {
            let kind = view::kind(&h.kind);
            Found {
                place: h.place(),
                url: h.url,
                title: h.title,
                kind: kind.label,
                kind_letter: kind.letter,
                kind_class: kind.class,
                status: h.status.replace('_', " "),
                snippet: h
                    .snippet
                    .into_iter()
                    .map(|s| Part {
                        text: s.text,
                        matched: s.matched,
                    })
                    .collect(),
            }
        })
        .collect();
    axum::Json(Results { hits }).into_response()
}
