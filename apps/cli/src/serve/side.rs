// The sidebar's projects, which the server writes into every page, so the
// list is there before the page's script runs, and without one. They are
// read once for each request, when its sender is known, and travel with
// the request to where its page is laid out.

use super::identity::{ServerMode, Viewer};
use ag_core::server::Actor;
use ag_core::{Home, docs};
use axum::http::Uri;
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Side {
    pub(crate) projects: Vec<SideProject>,
    // The page knows its projects, even when there are none.
    pub(crate) known: bool,
    pub(crate) failed: bool,
    // The state of the server before the page was read, or empty when it is
    // not known. A page that hears of another one fetches itself again.
    pub(crate) state: String,
}

pub(crate) struct SideProject {
    pub(crate) name: String,
    pub(crate) title: String,
    // The page is one of this project's.
    pub(crate) here: bool,
}

tokio::task_local! {
    static SIDE: Arc<Side>;
}

// The sidebar of the request being answered, and an empty one outside of a
// request, which the page's script fills.
pub(crate) fn current() -> Arc<Side> {
    SIDE.try_with(Arc::clone).unwrap_or_default()
}

pub(super) async fn around<F: Future>(side: Side, answer: F) -> F::Output {
    SIDE.scope(Arc::new(side), answer).await
}

// Work for another thread that lays out a page of the current request.
pub(super) fn carry<T>(work: impl FnOnce() -> T) -> impl FnOnce() -> T {
    let side = current();
    move || SIDE.sync_scope(side, work)
}

pub(super) fn of(home: &Home, mode: &ServerMode, actor: &Actor, uri: &Uri) -> Side {
    let path = uri.path();
    if path.starts_with(super::api::PREFIX)
        || path.starts_with("/assets/")
        || matches!(path, "/nav" | "/events")
    {
        return Side::default();
    }
    let state = mode
        .state(&Viewer(Some(actor.clone())))
        .unwrap_or_else(|e| {
            eprintln!("ag: cannot read the state of the server: {e}");
            String::new()
        });
    let read = docs::projects(home).and_then(|all| Ok(mode.reach(actor)?.readable(all)));
    let projects = match read {
        Ok(projects) => projects,
        Err(e) => {
            eprintln!("ag: cannot read the projects for the sidebar: {e}");
            return Side {
                failed: true,
                state,
                ..Side::default()
            };
        }
    };
    let here = here(uri);
    Side {
        known: true,
        failed: false,
        state,
        projects: projects
            .into_iter()
            .enumerate()
            .map(|(i, name)| SideProject {
                title: if i < 9 {
                    format!("{name} (G {})", i + 1)
                } else {
                    name.clone()
                },
                here: here.as_deref() == Some(name.as_str()),
                name,
            })
            .collect(),
    }
}

// The project whose page this is: its own pages, and its work.
fn here(uri: &Uri) -> Option<String> {
    let decoded = |raw: &str| {
        percent_encoding::percent_decode_str(raw)
            .decode_utf8_lossy()
            .into_owned()
    };
    if let Some(rest) = uri.path().strip_prefix("/p/") {
        return rest.split('/').next().map(decoded);
    }
    if uri.path() != "/work" && !uri.path().starts_with("/work/") {
        return None;
    }
    uri.query()?
        .split('&')
        .find_map(|pair| pair.strip_prefix("project="))
        .map(decoded)
}
