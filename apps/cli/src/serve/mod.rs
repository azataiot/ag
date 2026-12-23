mod agent_feedback;
mod api;
mod approvals;
mod docs;
mod feedback;
mod grants;
mod identity;
mod inbox;
mod inspector;
mod legacy;
mod mail;
mod memory;
mod nav;
mod notes_page;
mod notifications;
mod notify;
mod pages;
mod push;
mod runs;
mod search;
mod sessions;
mod settings;
pub(crate) mod side;
mod sign_in;
mod skills;
mod split;
mod tags_page;
mod tasks;
pub(crate) mod vault_pages;
mod work;

use crate::view::{Crumb, Layout};
use ag_core::{ErrorKind, Home};
use askama::Template;
use axum::Router;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub(crate) use identity::Viewer;

pub(crate) fn serve(
    home: Home,
    listen: &str,
    allow_hosts: &[String],
    pages_host: Option<&str>,
    server: ag_core::server::Server,
) -> ag_core::Result<()> {
    // The web view is an ag server's only: it knows who writes from each
    // request's token.
    let server = Arc::new(identity::ServerMode::open(server)?);
    seed_ag_skill(&home);
    index_at_start(&home)?;
    let legacy = mount_legacy(server.server.root())?;
    crate::view::set_legacy_mode(!legacy.is_empty());
    let pages_host = pages_host
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty());
    if let Some(ref ph) = pages_host
        && (ph.contains("://") || ph.contains(['/', '?', '#', ' ', '@']))
    {
        return Err(ag_core::Error::invalid(format!(
            "--pages-host {ph:?} must be a host name (with optional port) and no scheme or path"
        )));
    }
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind(listen).await?;
        let local = listener.local_addr()?;
        let mut hosts = allow_hosts.to_vec();
        hosts.push(local.to_string());
        if let Some(ref ph) = pages_host
            && hosts.iter().any(|h| h.eq_ignore_ascii_case(ph))
        {
            return Err(ag_core::Error::new(format!(
                "--pages-host {ph:?} must differ from --listen and --allow-host so pages run on their own origin"
            )));
        }
        println!("listening on {local}");
        eprintln!("ag: every request needs a person's or an agent session's token");
        let hosts = Arc::new(hosts);
        let pages_host_mw = Arc::new(pages_host.clone());
        let app = Arc::new(App {
            home,
            listen: local.to_string(),
            pages_host,
            server: server.clone(),
            times_cache: Mutex::new(None),
            link_cache: Mutex::default(),
            unindexed: Mutex::default(),
            legacy,
        });
        push::spawn(app.clone());
        let routes = Router::new()
            .route("/", get(docs::index))
            .route("/ui-feedback", get(feedback::index).post(feedback::save))
            .route("/ui-feedback/target/{id}", get(feedback::target))
            .route(pages::PIERRE, get(pages::pierre_asset))
            .route(pages::MERMAID, get(pages::mermaid_asset))
            .route("/assets/react-grab-0.2.0.mjs", get(async |headers: HeaderMap| {
                pages::javascript_asset(headers, include_bytes!("../../assets/react-grab-0.2.0.mjs.gz")).await
            }))
            .route("/work", get(work::overview))
            .route("/work/tasks", get(tasks::list))
            .route("/work/sessions", get(sessions::list))
            .route("/work/sessions/{id}", get(sessions::page))
            .route("/work/sessions/{id}/end", get(sessions::ask_end).post(sessions::end))
            .route("/work/runs", get(runs::list))
            .route("/board", get(async |q: RawQuery| work::moved(work::View::Overview, q)))
            .route("/tasks", get(async |q: RawQuery| work::moved(work::View::Tasks, q)))
            .route("/agents", get(async |q: RawQuery| work::moved(work::View::Sessions, q)))
            .route("/runs", get(async |q: RawQuery| work::moved(work::View::Runs, q)))
            .route("/p/{project}/tasks/{id}", get(tasks::page))
            .route("/p/{project}/tasks/{id}/{action}", post(tasks::on_task))
            .route("/p/{project}/runs/{id}", get(runs::page))
            .route("/p/{project}/runs/{id}/log", get(runs::log))
            .route("/p/{project}/runs/{id}/stop", post(runs::stop))
            .route("/feedback", get(agent_feedback::page))
            .route("/feedback/{id}/{action}", post(agent_feedback::change))
            .route("/tags", get(tags_page::page))
            .route("/approvals", get(approvals::page))
            .route("/approvals/rules", get(approvals::rules))
            .route("/approvals/rules/{project}", post(approvals::set_rules))
            .route("/approvals/{id}", get(approvals::one))
            .route("/approvals/{id}/{action}", post(approvals::decide))
            .route("/notifications", get(notifications::page))
            .route("/notifications/settings", post(notifications::save))
            .route("/notifications/push", post(notifications::add))
            .route("/notifications/push/key", get(notifications::key))
            .route("/notifications/push/state", post(notifications::state))
            .route("/notifications/push/remove", post(notifications::remove))
            .route("/notifications/push/forget", post(notifications::forget))
            .route("/notifications/push/test", post(notifications::test))
            .route("/sw.js", get(notifications::service_worker))
            .route("/manifest.webmanifest", get(notifications::manifest))
            .route("/icon.svg", get(notifications::icon))
            .route("/mail", get(mail::index).post(mail::send_any))
            .route("/p/{project}/mail", get(mail::page).post(mail::send))
            .route("/p/{project}/mail/rooms", post(mail::open_room))
            .route(
                "/p/{project}/mail/rooms/{room}/log",
                get(mail::log::page).post(mail::log::add),
            )
            .route("/p/{project}/mail/rooms/{room}/{action}", post(mail::on_room))
            .route(
                "/p/{project}/mail/log/{id}/{action}",
                post(mail::log::on_entry),
            )
            .route("/p/{project}/mail/{id}/{action}", post(mail::on_message))
            .route("/memory", get(memory::index))
            .route("/u/memory/{*path}", get(memory::note).post(memory::save))
            .route("/p/{project}/memory/{*path}", get(memory::note).post(memory::save))
            .route("/notes", get(notes_page::index).post(notes_page::create))
            .route("/notes/{name}", get(notes_page::note).post(notes_page::save))
            .route("/suggest/notes", get(notes_page::suggest))
            .route("/agents/{id}/end", post(sessions::end))
            .route("/secrets", get(vault_pages::secrets))
            .route("/admin", get(vault_pages::admin))
            .route("/settings", get(settings::page))
            .route("/skills", get(skills::page))
            .route("/skills/new", get(skills::start))
            .route("/u/skills/{name}", get(skills::editor).post(skills::save))
            .route("/p/{project}/skills/{name}", get(skills::editor).post(skills::save))
            .route("/u/skills/{name}/preview", post(skills::preview))
            .route("/p/{project}/skills/{name}/preview", post(skills::preview))
            .route("/u/skills/{name}/delete", post(skills::delete))
            .route("/p/{project}/skills/{name}/delete", post(skills::delete))
            .route("/u/installs/{name}", post(skills::install))
            .route("/p/{project}/installs", post(skills::install))
            .route("/p/{project}/installs/{name}", post(skills::install))
            .route("/nav", get(nav::nav))
            .route("/events", get(nav::events))
            .route("/search", get(search::search_page))
            .route("/search/results", get(search::search_results))
            .route("/p/{project}", get(docs::project))
            .route("/p/{project}/docs/{doc}/preview/{*asset}", get(inspector::project_preview))
            .route("/p/{project}/docs/{doc}/connections", get(inspector::project_connections))
            .route("/u/docs/{doc}/preview/{*asset}", get(inspector::user_preview))
            .route("/u/docs/{doc}/connections", get(inspector::user_connections))
            .route("/p/{project}/sheets/{sheet}", get(docs::sheet))
            .route("/p/{project}/pages/{page}", get(pages::page_slash))
            .route("/p/{project}/pages/{page}/", get(pages::page_index))
            .route("/p/{project}/pages/{page}/{*asset}", get(pages::page_asset));
        let routes = api::mount(routes);
        let routes = if app.legacy.is_empty() { routes } else { legacy::mount(routes) };
        let mut routes = docs::mount(routes, "/p/{project}/docs/{doc}");
        routes = docs::mount(routes, "/u/docs/{doc}");
        for asset in crate::assets::all() {
            routes = routes.route(
                &asset.href,
                get(async move |headers: HeaderMap| asset.serve(&headers)),
            );
        }
        let routes = routes.with_state(app.clone());
        let listen: Arc<str> = Arc::from(app.listen.as_str());
        let home = Arc::new(app.home.clone());
        let grant_mode = server.clone();
        let require_pages_host = pages_host_mw.clone();
        let routes = routes.layer(axum::middleware::from_fn(move |req, next| {
            let (mode, home, listen) = (server.clone(), home.clone(), listen.clone());
            let pages_host = require_pages_host.clone();
            async move { identity::require(mode, home, listen, pages_host, req, next).await }
        }));
        let app = routes
            .layer(axum::middleware::from_fn(move |req, next| {
                let hosts = hosts.clone();
                let pages_host = pages_host_mw.clone();
                async move { known_host(hosts, pages_host, req, next).await }
            }))
            .layer(axum::middleware::from_fn(security_headers));
        // Before the router: a granted address reaches its page's route.
        let app = tower::Layer::layer(
            &axum::middleware::from_fn(move |req, next| {
                let grants = grant_mode.grants.clone();
                async move { grants::unwrap(grants, req, next).await }
            }),
            app,
        );
        axum::serve(
            listener,
            axum::ServiceExt::<axum::extract::Request>::into_make_service(app),
        )
        .await?;
        Ok(())
    })
}

// The skills built into ag go into a server's hub the first time, and
// follow ag's updates while no one has changed them. A failure here only
// leaves the hub without one.
fn seed_ag_skill(home: &Home) {
    use ag_core::server::history;
    for name in ag_core::hub::BUILTINS {
        let seeded = match ag_core::hub::seed_builtin_named(home, name) {
            Ok(Some(seeded)) => seeded,
            Ok(None) => continue,
            Err(e) => {
                eprintln!("ag: cannot add the {name} skill to the hub: {e}");
                continue;
            }
        };
        let action = match seeded {
            ag_core::hub::Seeded::Added => "skill.builtin",
            ag_core::hub::Seeded::Updated => "skill.builtin.update",
        };
        let subject = format!("{action} skills/{name}");
        if let Err(e) = history::commit(&home.root, &history::Author::Server, &subject) {
            eprintln!("ag: cannot record {subject} in the history: {e}");
        }
    }
}

// An ag server is the only writer of its docs, so one walk at its start
// fills the search index and the catalog, and each write keeps them current
// from then on. Files changed by hand need `ag server reindex`.
fn index_at_start(home: &Home) -> ag_core::Result<()> {
    let started = std::time::Instant::now();
    let rebuilt = ag_core::search::rebuild(home)?;
    for line in &rebuilt.unreadable {
        eprintln!("ag: index: cannot read {}", shown(home, line));
    }
    eprintln!(
        "ag: indexed {} docs in {:.1} s",
        rebuilt.docs,
        started.elapsed().as_secs_f64()
    );
    let notes = ag_core::notes::index::rebuild(home)?;
    if notes > 0 {
        eprintln!("ag: indexed {notes} notes");
    }
    Ok(())
}

// The old stores of `[legacy] stores`, each said once at start. One that
// cannot be mounted is named and left out; the server still starts.
fn mount_legacy(root: &std::path::Path) -> ag_core::Result<Vec<ag_core::legacy::Store>> {
    let (stores, problems) = ag_core::legacy::configured(root)?;
    for problem in problems {
        eprintln!("ag: legacy: {problem}");
    }
    for store in &stores {
        eprintln!(
            "ag: legacy: {} is read-only at /legacy/{}",
            store.home.root.display(),
            store.label
        );
    }
    Ok(stores)
}

type TimesCache = Option<(Option<String>, Arc<HashMap<String, i64>>)>;

struct App {
    home: Home,
    listen: String,
    pages_host: Option<String>,
    server: Arc<identity::ServerMode>,
    times_cache: Mutex<TimesCache>,
    link_cache: Mutex<ag_core::docs::MarkdownLinkCache>,
    // The docs that the index did not take after a write, by their folder.
    unindexed: Mutex<std::collections::BTreeMap<String, Unindexed>>,
    // The old stores an ag server shows read-only, apart from its own docs.
    legacy: Vec<ag_core::legacy::Store>,
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Clone)]
struct Unindexed {
    project: Option<String>,
    why: String,
    // Milliseconds since the epoch, to tell a rebuild that came after it.
    at: i64,
}

impl App {
    // The author that a comment, reply or round from this request records.
    // Every request past sign-in has a viewer, so an empty author is only
    // a public route that does not write.
    fn author(&self, viewer: &Viewer) -> String {
        viewer
            .0
            .as_ref()
            .map(|actor| actor.comment_author())
            .unwrap_or_default()
    }

    // After a write: the server records it in its history and log, and
    // keeps its search index current. The change feed that live pages
    // follow moves after every request that writes, in identity::require.
    fn wrote(&self, viewer: &Viewer, action: &str, path: &std::path::Path) {
        let Some(actor) = &viewer.0 else {
            eprintln!("ag: a write without a viewer was not recorded");
            return;
        };
        self.wrote_by(
            actor,
            &ag_core::server::history::Author::Actor(actor),
            action,
            path,
        );
    }

    // Records a write whose history names another author than the actor,
    // such as an agent's proposal that the actor accepted.
    fn wrote_by(
        &self,
        actor: &ag_core::server::actor::Actor,
        author: &ag_core::server::history::Author,
        action: &str,
        path: &std::path::Path,
    ) {
        let target = path
            .strip_prefix(&self.home.root)
            .unwrap_or(path)
            .display()
            .to_string();
        // The history comes first: the next commit takes every file that is
        // there, so a stop before this one would give the write another author.
        let commit = self.server.commit(author, &format!("{action} {target}"));
        let indexed = ag_core::search::index_written(&self.home, path);
        if let Err(e) = &indexed {
            eprintln!("ag: cannot index {target}: {e}");
        }
        if let Some((folder, project, _)) = ag_core::search::written_doc(&self.home, path) {
            let mut behind = self.unindexed.lock().unwrap_or_else(|e| e.into_inner());
            match indexed {
                Ok(_) => drop(behind.remove(&folder)),
                Err(e) => {
                    let missed = Unindexed {
                        project,
                        why: format!("{target} is not in the index: {e}"),
                        at: now_millis(),
                    };
                    behind.insert(folder, missed);
                }
            }
        }
        // This moves the state of the server, so it comes last: a page of the
        // new state then has the doc.
        self.server
            .publish(actor, action, &target, commit.as_deref());
    }

    // The docs that the index may lack, by their folder. Asked before the
    // first read of a catalog: a doc leaves here when the index has it, and
    // the catalog may be older than that.
    fn missed(&self) -> Vec<(String, Unindexed)> {
        let missed = self.unindexed.lock().unwrap_or_else(|e| e.into_inner());
        missed.clone().into_iter().collect()
    }

    // The projects this request may see.
    fn reach(&self, viewer: &Viewer) -> ag_core::Result<ag_core::server::db::Reach> {
        match &viewer.0 {
            Some(actor) => self.server.reach(actor),
            None => Err(ag_core::Error::permission("this request needs a token")),
        }
    }

    // The server keeps its index current as it writes, so it searches
    // without walking the doc folders. Each tag the search names, in its
    // text as `#name` or in the filter, counts as the tag an alias points
    // at, so #osx finds the docs tagged #macos.
    fn search(
        &self,
        text: &str,
        limit: usize,
        filter: &ag_core::search::Filter,
    ) -> ag_core::Result<Vec<ag_core::search::Hit>> {
        let (words, named) = ag_core::search::query_tags(text);
        if named.is_empty() && filter.tags.is_empty() {
            return ag_core::search::search_indexed(&self.home, text, limit, filter);
        }
        let mut wanted = named;
        for tag in &filter.tags {
            wanted.push(ag_core::tags::normalize(tag)?);
        }
        let tags = {
            let db = self.server.db.lock().unwrap_or_else(|e| e.into_inner());
            db.search_tags(&wanted)?
        };
        let filter = ag_core::search::Filter {
            tags,
            ..filter.clone()
        };
        ag_core::search::search_indexed(&self.home, &words, limit, &filter)
    }

    // The tag vocabulary, for the chips a page shows. A page still shows
    // when the database cannot be read, with plain chips.
    fn tag_look(&self) -> crate::view::TagLook {
        let db = self.server.db.lock().unwrap_or_else(|e| e.into_inner());
        crate::view::TagLook::of(db.tags().unwrap_or_default())
    }

    // When a doc last changed: the catalog's time, else the newest commit
    // of its folder in the server's history.
    fn changed_at(&self, doc: &ag_core::docs::Doc, unread: &mut Vec<String>) -> i64 {
        let (project, name) = ag_core::docs::stored_names(&self.home, doc);
        let scope = match &project {
            Some(p) => ag_core::docs::Scope::Project(p),
            None => ag_core::docs::Scope::User,
        };
        if let Ok(Some(row)) = ag_core::search::row(&self.home, scope, &name) {
            return row.changed_at;
        }
        let times = self.commit_times(unread);
        ag_core::docs::changed_at(&self.home, doc, &times)
    }

    fn fail(&self, status: StatusCode, message: &str) -> Response {
        fail(status, &shown(&self.home, message))
    }

    fn fail_error(&self, e: &ag_core::Error) -> Response {
        let status = match e.kind() {
            ErrorKind::NotFound => StatusCode::NOT_FOUND,
            ErrorKind::Conflict => StatusCode::CONFLICT,
            ErrorKind::Invalid => StatusCode::BAD_REQUEST,
            ErrorKind::Permission | ErrorKind::Other => StatusCode::INTERNAL_SERVER_ERROR,
        };
        self.fail(status, &e.to_string())
    }

    // Caches full-history commit times by the history's HEAD commit id so
    // repeated page loads skip `git log`.
    fn commit_times(&self, unread: &mut Vec<String>) -> Arc<HashMap<String, i64>> {
        let history_error = |e: ag_core::Error, unread: &mut Vec<String>| {
            eprintln!("ag: cannot read the store history: {e}");
            unread.push(
                "the change times, since git could not read the store history (the server log has the error), so the order may be wrong"
                    .to_string(),
            );
            Arc::new(HashMap::new())
        };
        let head = match ag_core::git::head_id(&self.home.root) {
            Ok(head) => head,
            Err(e) => return history_error(e, unread),
        };
        if let Ok(guard) = self.times_cache.lock()
            && let Some((cached_head, cached)) = guard.as_ref()
            && *cached_head == head
        {
            return cached.clone();
        }
        match ag_core::docs::commit_times(&self.home) {
            Ok(times) => {
                let arc = Arc::new(times);
                if let Ok(mut guard) = self.times_cache.lock() {
                    *guard = Some((head, arc.clone()));
                }
                arc
            }
            Err(e) => history_error(e, unread),
        }
    }
}

type Shared = State<Arc<App>>;

async fn blocking<F>(work: F) -> Response
where
    F: FnOnce() -> Response + Send + 'static,
{
    tokio::task::spawn_blocking(side::carry(work))
        .await
        .unwrap_or_else(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))
}

pub(super) fn stream_file(path: &std::path::Path) -> ag_core::Result<(u64, axum::body::Body)> {
    const CHUNK: usize = 64 * 1024;
    let file = std::fs::File::open(path).map_err(|e| ag_core::Error::io(path, e))?;
    let meta = file.metadata().map_err(|e| ag_core::Error::io(path, e))?;
    if meta.is_dir() {
        return Err(ag_core::Error::io(
            path,
            std::io::Error::from(std::io::ErrorKind::IsADirectory),
        ));
    }
    if !meta.is_file() {
        return Err(ag_core::Error::invalid(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    let len = meta.len();
    if len == 0 {
        return Ok((0, axum::body::Body::empty()));
    }
    let reader = tokio::io::AsyncReadExt::take(tokio::fs::File::from_std(file), len);
    let stream = futures_util::stream::try_unfold(reader, |mut reader| async move {
        let remaining = reader.limit();
        if remaining == 0 {
            return Ok::<_, std::io::Error>(None);
        }
        let cap = usize::try_from(remaining).map_or(CHUNK, |r| r.min(CHUNK));
        let mut buf = bytes::BytesMut::with_capacity(cap);
        let n = tokio::io::AsyncReadExt::read_buf(&mut reader, &mut buf).await?;
        if n == 0 {
            Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "file truncated while streaming",
            ))
        } else {
            Ok(Some((buf.freeze(), reader)))
        }
    });
    Ok((len, axum::body::Body::from_stream(stream)))
}

// Non-page app routes must not be framed by another site: framing would let
// a foreign page clickjack write forms with this server's own Origin. Routes
// that already set a sandbox CSP (doc files) keep it.
async fn security_headers(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let is_page = pages::is_page_route(req.uri().path());
    let mut response = next.run(req).await;
    if !is_page {
        let headers = response.headers_mut();
        headers
            .entry(header::X_FRAME_OPTIONS)
            .or_insert(HeaderValue::from_static("DENY"));
        headers
            .entry(header::CONTENT_SECURITY_POLICY)
            .or_insert(HeaderValue::from_static(
                "frame-ancestors 'none'; script-src 'self' 'wasm-unsafe-eval'",
            ));
        headers
            .entry(header::X_CONTENT_TYPE_OPTIONS)
            .or_insert(HeaderValue::from_static("nosniff"));
        headers
            .entry(header::REFERRER_POLICY)
            .or_insert(HeaderValue::from_static("same-origin"));
    }
    response
}

// Only the configured names and the listen address are answered. A hostile
// domain pointed at this address by DNS sends its own Host and is refused.
// When --pages-host is set, that host serves only /p/<project>/pages/... and
// refuses every other route.
async fn known_host(
    hosts: Arc<Vec<String>>,
    pages_host: Arc<Option<String>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let host = req
        .headers()
        .get("host")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    if let Some(ph) = pages_host.as_deref()
        && host.eq_ignore_ascii_case(ph)
    {
        if pages::is_page_route(req.uri().path()) {
            return next.run(req).await;
        }
        return fail(StatusCode::NOT_FOUND, "only pages live on this host");
    }
    if hosts.iter().any(|h| h.eq_ignore_ascii_case(host)) {
        next.run(req).await
    } else {
        fail(StatusCode::MISDIRECTED_REQUEST, "unknown host")
    }
}

// A comment may only come from a page of this server. A foreign site open
// in the same browser sends its own Origin and is refused. A named host is
// reached only through the TLS proxy, so a plain http page of that name is
// not this server's and is refused too. The listen address itself is plain
// http.
fn same_origin(headers: &HeaderMap, listen: &str) -> bool {
    let host = headers.get("host").and_then(|h| h.to_str().ok());
    let origin = headers.get("origin").and_then(|o| o.to_str().ok());
    match (host, origin) {
        (Some(host), Some(origin)) => {
            let scheme = if host.eq_ignore_ascii_case(listen) {
                "http://"
            } else {
                "https://"
            };
            origin
                .strip_prefix(scheme)
                .is_some_and(|h| h.eq_ignore_ascii_case(host))
        }
        _ => false,
    }
}

// Every message for the browser passes here. A path shows from the store
// root, so the server's folder layout never reaches the page.
fn shown(home: &Home, message: &str) -> String {
    let root = home.root.display().to_string();
    message
        .replace(&format!("{root}/"), "")
        .replace(&root, "the store")
}

fn render(page: impl Template) -> Response {
    match page.render() {
        Ok(html) => Html(html).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Template)]
#[template(path = "error.html")]
struct ErrorPage {
    layout: Layout,
    code: u16,
    message: String,
}

fn fail(status: StatusCode, message: &str) -> Response {
    let reason = status.canonical_reason().unwrap_or("error");
    let page = ErrorPage {
        layout: Layout::new(reason, vec![home_crumb(), Crumb::here(reason)]),
        code: status.as_u16(),
        message: message.to_string(),
    };
    (status, render(page)).into_response()
}

fn home_crumb() -> Crumb {
    Crumb::link("ag", "/".to_string())
}

fn project_crumb(project: &str) -> Crumb {
    Crumb::link(project, format!("/p/{project}"))
}

const QUERY_VALUE_SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.');

// Only letters, digits and `-_.` pass into a link's query as they are.
fn query_value(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, QUERY_VALUE_SET).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encoders_preserve_exact_unreserved_sets() {
        assert_eq!(query_value("a-b_c.1~ /?&é"), "a-b_c.1%7E%20%2F%3F%26%C3%A9");
        assert_eq!(
            docs::href_path("dir/a-b_c.1~ #?é"),
            "dir/a-b_c.1~%20%23%3F%C3%A9"
        );
    }
}
