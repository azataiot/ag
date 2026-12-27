// The sidebar's projects and its count of approvals, which the server writes
// into every page, so they are there before the page's script runs, and
// without one. They are read once for a request that shows a page, when its
// sender is known, and travel with the request to where the page is laid out.

use super::identity::{ServerMode, Viewer};
use ag_core::server::Actor;
use ag_core::{Home, docs};
use axum::http::{Method, Uri};
use serde::Serialize;
use std::sync::{Arc, OnceLock};

#[derive(Default)]
pub(crate) struct Side {
    pub(crate) projects: Vec<SideProject>,
    // The page knows its projects, even when there are none.
    pub(crate) known: bool,
    pub(crate) failed: bool,
    // The state of the server before the page was read, or empty when it is
    // not known. A page that hears of another one fetches itself again.
    pub(crate) state: String,
    // The questions that the viewer may decide, as the sidebar writes a
    // count, or none on a page that did not read them.
    pub(crate) approvals: Option<String>,
}

pub(crate) struct SideProject {
    pub(crate) name: String,
    pub(crate) title: String,
    pub(crate) mark: Mark,
    // The page is one of this project's.
    pub(crate) here: bool,
}

// The letter and the color that stand for a project.
#[derive(Serialize, PartialEq)]
pub(crate) struct Mark {
    pub(crate) initial: String,
    pub(crate) tone: &'static str,
}

impl Mark {
    pub(super) fn of(project: &str) -> Mark {
        Mark {
            initial: super::mail::initial(project),
            tone: super::mail::tone(project),
        }
    }
}

// The sidebar of one request, which is read one time at most.
pub(super) struct Source {
    side: OnceLock<Arc<Side>>,
    read: Box<dyn Fn() -> Side + Send + Sync>,
}

impl Source {
    pub(super) fn new(read: impl Fn() -> Side + Send + Sync + 'static) -> Arc<Source> {
        Arc::new(Source {
            side: OnceLock::new(),
            read: Box::new(read),
        })
    }

    pub(super) fn get(&self) -> &Arc<Side> {
        self.side.get_or_init(|| Arc::new((self.read)()))
    }
}

tokio::task_local! {
    static SIDE: Arc<Source>;
}

// The sidebar of the request being answered. It is empty when none was read,
// and the page's script then fills it. A page may be laid out while the
// database is locked, so nothing is read here.
pub(crate) fn current() -> Arc<Side> {
    SIDE.try_with(|source| source.side.get().cloned())
        .ok()
        .flatten()
        .unwrap_or_default()
}

// Reads the sidebar for a page that may answer a form, before the rows of the
// page. It locks the database, so its caller may not hold that.
pub(super) fn load() {
    let _ = SIDE.try_with(|source| {
        source.get();
    });
}

pub(super) async fn around<F: Future>(side: Arc<Source>, answer: F) -> F::Output {
    SIDE.scope(side, answer).await
}

// Work for another thread that lays out a page of the current request.
pub(super) fn carry<T>(work: impl FnOnce() -> T) -> impl FnOnce() -> T {
    let side = SIDE.try_with(Arc::clone).ok();
    move || match side {
        Some(side) => SIDE.sync_scope(side, work),
        None => work(),
    }
}

// Whether a request asks for a page with the sidebar. The answer to a form is
// most often a redirect, so a page that answers one calls `load` itself.
pub(super) fn on_a_page(method: &Method, path: &str) -> bool {
    if !matches!(*method, Method::GET | Method::HEAD)
        || path.starts_with(super::api::PREFIX)
        || super::grants::scope_of(path).is_some()
    {
        return false;
    }
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    !matches!(
        parts[..],
        ["assets", ..]
            | ["nav" | "events"]
            | ["search", "results"]
            | ["suggest", "notes"]
            | ["ui-feedback", "target", _]
            | ["notifications", "push", "key"]
            | ["p", _, "runs", _, "log"]
            | ["board" | "tasks" | "agents" | "runs"]
            | ["p", _, "pages", _]
            | ["legacy", _, "p", _, "pages", _]
            | [
                "p",
                _,
                "docs",
                _,
                "preview" | "connections" | "diff" | "rev",
                ..
            ]
            | [
                "u",
                "docs",
                _,
                "preview" | "connections" | "diff" | "rev",
                ..
            ]
    )
}

pub(super) fn of(home: &Home, mode: &ServerMode, actor: &Actor, uri: &Uri) -> Side {
    let look = mode.look(home, &Viewer(Some(actor.clone())));
    let state = match &look {
        Ok(look) => look.state.as_ref().cloned(),
        Err(e) => Err(e),
    }
    .unwrap_or_else(|e| {
        eprintln!("ag: cannot read the state of the server: {e}");
        String::new()
    });
    let to_decide = match &look {
        Ok(look) => look.to_decide.as_ref().copied(),
        Err(e) => Err(e),
    }
    .inspect_err(|e| eprintln!("ag: cannot count the approvals for the sidebar: {e}"));
    let approvals = Some(crate::view::side_count(
        *to_decide.as_ref().unwrap_or(&0),
        to_decide.is_err(),
    ));
    let reach = look.map(|look| look.reach);
    let read = docs::projects(home).and_then(|all| Ok(reach?.readable(all)));
    let projects = match read {
        Ok(projects) => projects,
        Err(e) => {
            eprintln!("ag: cannot read the projects for the sidebar: {e}");
            return Side {
                failed: true,
                state,
                approvals,
                ..Side::default()
            };
        }
    };
    let here = here(uri);
    Side {
        known: true,
        failed: false,
        state,
        approvals,
        projects: projects
            .into_iter()
            .enumerate()
            .map(|(i, name)| SideProject {
                title: if i < 9 {
                    format!("{name} (G {})", i + 1)
                } else {
                    name.clone()
                },
                mark: Mark::of(&name),
                here: here.as_deref() == Some(name.as_str()),
                name,
            })
            .collect(),
    }
}

// The project whose page this is: its own pages, and its work. What answers
// the form of an install is the page of the skills.
fn here(uri: &Uri) -> Option<String> {
    let decoded = |raw: &str| {
        percent_encoding::percent_decode_str(raw)
            .decode_utf8_lossy()
            .into_owned()
    };
    if let Some(rest) = uri.path().strip_prefix("/p/") {
        let mut parts = rest.split('/');
        let project = parts.next().map(decoded);
        return project.filter(|_| parts.next() != Some("installs"));
    }
    if uri.path() != "/work" && !uri.path().starts_with("/work/") {
        return None;
    }
    uri.query()?
        .split('&')
        .find_map(|pair| pair.strip_prefix("project="))
        .map(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn only_a_look_at_a_page_reads_the_sidebar_at_once() {
        for path in [
            "/",
            "/work",
            "/settings",
            "/p/demo",
            "/p/demo/docs/plan",
            "/p/demo/runs/1",
            "/p/demo/sheets/costs",
            "/u/docs/plan",
            "/legacy/old/p/demo/docs/plan",
        ] {
            assert!(on_a_page(&Method::GET, path), "{path}");
            assert!(on_a_page(&Method::HEAD, path), "{path}");
            assert!(!on_a_page(&Method::POST, path), "{path}");
        }
        for path in [
            "/api/v1/whoami",
            "/assets/style.css",
            "/nav",
            "/events",
            "/search/results",
            "/suggest/notes",
            "/ui-feedback/target/c-1",
            "/notifications/push/key",
            "/p/demo/docs/plan/files/chart.png",
            "/u/docs/plan/files/chart.png",
            "/legacy/old/p/demo/docs/plan/files/chart.png",
            "/legacy/old/p/demo/pages/report/chart.png",
            "/p/demo/docs/plan/rev",
            "/p/demo/docs/plan/diff",
            "/u/docs/plan/connections",
            "/p/demo/pages/report/",
            "/p/demo/pages/report/img/chart.png",
            "/p/demo/docs/plan/preview/img/chart.png",
            "/u/docs/plan/preview/chart.png",
            "/p/demo/runs/1/log",
            // These only lead to another address.
            "/board",
            "/tasks",
            "/agents",
            "/runs",
            "/p/demo/pages/report",
            "/legacy/old/p/demo/pages/report",
        ] {
            assert!(!on_a_page(&Method::GET, path), "{path}");
        }
    }

    #[test]
    fn a_page_is_of_one_project_or_of_none() {
        for (path, project) in [
            ("/p/demo", Some("demo")),
            ("/p/demo/docs/plan", Some("demo")),
            ("/work/tasks?project=demo", Some("demo")),
            ("/work", None),
            ("/p/demo/installs", None),
            ("/p/demo/installs/release", None),
        ] {
            let uri: Uri = path.parse().unwrap();
            assert_eq!(here(&uri).as_deref(), project, "{path}");
        }
    }

    #[test]
    fn a_layout_reads_nothing_and_a_page_that_answers_a_form_reads_once() {
        let reads = Arc::new(AtomicUsize::new(0));
        let count = reads.clone();
        let source = Source::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
            Side {
                known: true,
                ..Side::default()
            }
        });
        SIDE.sync_scope(source, || {
            assert!(!current().known);
            assert_eq!(reads.load(Ordering::Relaxed), 0);
            carry(load)();
            load();
            assert!(current().known);
            assert_eq!(reads.load(Ordering::Relaxed), 1);
        });
        load();
        assert!(!current().known);
    }
}
