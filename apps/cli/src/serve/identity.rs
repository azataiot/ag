// Who sends a request to an ag server. Every request carries a token: a
// person's or an agent session's as a bearer header, or the cookie of a
// browser that signed in. A browser signs in once with a link that ends in
// `?ag_token=<a person's token>`: the server makes the browser a sign-in of
// its own, sets it as a cookie and sends the browser on without the token,
// so the token does not stay in the address bar or the history.

use super::{fail, grants, side, sign_in};
use ag_core::Home;
use ag_core::server::db::{Level, Reach};
use ag_core::server::{Actor, Db, Server, db::WEB_TTL, history};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const COOKIE: &str = "ag_session";
const QUERIES: [&str; 2] = ["ag_token", "az_token"];

// The person or agent behind a request, when the web view is an ag server.
#[derive(Clone, Default)]
pub(crate) struct Viewer(pub(crate) Option<Actor>);

impl<S: Send + Sync> FromRequestParts<S> for Viewer {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(parts
            .extensions
            .get::<Viewer>()
            .cloned()
            .unwrap_or_default())
    }
}

pub(super) struct ServerMode {
    pub(super) server: Server,
    pub(super) db: Mutex<Db>,
    // The newest message id: waiters on mail wake when it moves.
    pub(super) mail: tokio::sync::watch::Sender<i64>,
    // What sandboxed pages may load without the sign-in cookie.
    pub(super) grants: Arc<super::grants::Grants>,
    // Moves after every request that may have written: the console's live
    // streams wake on it.
    pub(super) changed: tokio::sync::watch::Sender<u64>,
    started: i64,
    // How many writes to the folder are done, with a line in the log or
    // without one.
    written: AtomicU64,
}

// What one look at the database says of a reader.
pub(super) struct Look {
    pub(super) state: ag_core::Result<String>,
    pub(super) reach: Reach,
    // How many questions they may decide.
    pub(super) to_decide: ag_core::Result<usize>,
}

impl ServerMode {
    pub(super) fn open(server: Server) -> ag_core::Result<ServerMode> {
        let db = server.open()?;
        let (mail, _) = tokio::sync::watch::channel(db.latest_mail()?);
        Ok(ServerMode {
            server,
            db: Mutex::new(db),
            mail,
            grants: Arc::default(),
            changed: tokio::sync::watch::channel(0).0,
            started: super::now_millis(),
            written: AtomicU64::new(0),
        })
    }

    // The state of the server, which moves with each write. A page and the
    // events after it name the state they speak of, so a tab sees what it
    // missed. The start of this server is part of it: the counts begin again
    // with each one. So is what the viewer may know of the runners, and which
    // questions they may decide, since a runner that goes away and a question
    // that lapses write nothing.
    pub(super) fn state(&self, home: &Home, viewer: &Viewer) -> ag_core::Result<String> {
        self.look(home, viewer)?.state
    }

    // The state, with what the viewer reaches and may decide, under one lock.
    pub(super) fn look(&self, home: &Home, viewer: &Viewer) -> ag_core::Result<Look> {
        let Some(actor) = &viewer.0 else {
            return Err(ag_core::Error::permission("this request needs a token"));
        };
        let gone = super::api::doc_requests::gone(home, self);
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        // The writes are counted first: one that comes meanwhile from another
        // process moves the next state.
        let generation = db.generation();
        let written = self.written.load(Ordering::Relaxed);
        let reach = db.reach(actor)?;
        let to_decide = db.approvals_to_decide(actor, &reach).and_then(|mut ids| {
            let gone = gone?;
            ids.retain(|id| !gone.contains_key(id));
            Ok(ids)
        });
        let state = generation.and_then(|(writes, version)| {
            let runners = super::api::runs::pulse(&db, viewer, &reach)?;
            let mut asked = DefaultHasher::new();
            to_decide.as_ref().ok().hash(&mut asked);
            db.lapsing_approvals(&reach).ok().hash(&mut asked);
            Ok(format!(
                "{}.{writes}.{version}.{written}.{runners:x}.{:x}",
                self.started,
                asked.finish()
            ))
        });
        Ok(Look {
            state,
            reach,
            to_decide: to_decide.map(|ids| ids.len()),
        })
    }

    // What an actor reaches. A database that cannot answer reaches nothing.
    pub(super) fn reach(&self, actor: &Actor) -> ag_core::Result<Reach> {
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        db.reach(actor)
    }

    fn authenticate(&self, token: &str) -> Option<Actor> {
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        match db.authenticate(token) {
            Ok(actor) => actor,
            Err(e) => {
                eprintln!("ag: cannot check a token: {e}");
                None
            }
        }
    }

    fn actor_of(&self, headers: &HeaderMap) -> Option<Actor> {
        self.signed_in(headers).map(|(_, actor)| actor)
    }

    // The token a request signs in with, a bearer header or the cookie,
    // and the actor behind it.
    fn signed_in(&self, headers: &HeaderMap) -> Option<(String, Actor)> {
        let check = |t: &str| self.authenticate(t).map(|a| (t.to_string(), a));
        let bearer = headers
            .get_all(header::AUTHORIZATION)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(bearer_token)
            .find_map(check);
        bearer.or_else(|| {
            cookies_named(headers, COOKIE)
                .collect::<Vec<_>>()
                .into_iter()
                .find_map(check)
        })
    }

    // A write goes into the history: one commit, whose author is usually the
    // actor in the log, and can be another, such as an agent's proposal that
    // the actor accepted.
    pub(super) fn commit(&self, author: &history::Author, subject: &str) -> Option<String> {
        history::commit(self.server.root(), author, subject).unwrap_or_else(|e| {
            eprintln!("ag: cannot record {subject} in the history: {e}");
            None
        })
    }

    // A write gets its line in the log and moves the state, which it does
    // also when the log cannot take the line.
    pub(super) fn publish(&self, actor: &Actor, action: &str, target: &str, commit: Option<&str>) {
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = db.record(actor, action, target, commit) {
            eprintln!("ag: cannot log {action} {target}: {e}");
        }
        self.written.fetch_add(1, Ordering::Relaxed);
    }
}

fn refused() -> Response {
    let mut response = fail(
        StatusCode::UNAUTHORIZED,
        "this ag server needs a token: open a page once with ?ag_token=<your token> added to the address, or send the token as a bearer header",
    );
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer realm=\"ag\""),
    );
    response
}

pub(super) fn bearer_token(value: &str) -> Option<&str> {
    let (scheme, rest) = value.trim().split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| rest.trim())
        .filter(|t| !t.is_empty())
}

pub(super) fn cookies_named<'a>(
    headers: &'a HeaderMap,
    cookie: &'a str,
) -> impl Iterator<Item = &'a str> + 'a {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(move |pair| {
            let (name, value) = pair.trim().split_once('=')?;
            (name == cookie).then_some(value)
        })
}

// The token of a sign-in link, under any of the query names given, and the
// address without it: the server takes `ag_token` and the former
// `az_token`.
fn login_link_named(uri: &Uri, names: &[&str]) -> Option<(String, String)> {
    let query = uri.query()?;
    let mut token = None;
    let mut kept = Vec::new();
    for pair in query.split('&') {
        match pair.split_once('=') {
            Some((name, value)) if names.contains(&name) => {
                token = Some(
                    percent_encoding::percent_decode_str(value)
                        .decode_utf8_lossy()
                        .into_owned(),
                );
            }
            _ if names.contains(&pair) => token = Some(String::new()),
            _ => kept.push(pair),
        }
    }
    let token = token?;
    let mut target = uri.path().to_string();
    if !kept.is_empty() {
        target.push('?');
        target.push_str(&kept.join("&"));
    }
    Some((token, target))
}

// A browser drops a Secure cookie that a plain http page sets, and then the
// sign-in link leads straight back to 401. So the cookie is Secure only
// when the TLS proxy says that the request came over https.
fn secure_request(headers: &HeaderMap) -> bool {
    let x_forwarded = headers
        .get_all("x-forwarded-proto")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .next()
        .is_some_and(|p| p.trim().eq_ignore_ascii_case("https"));
    let forwarded = headers
        .get_all(header::FORWARDED)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .next()
        .is_some_and(|hop| {
            hop.split(';').any(|pair| {
                pair.trim().split_once('=').is_some_and(|(k, v)| {
                    k.trim().eq_ignore_ascii_case("proto")
                        && v.trim().trim_matches('"').eq_ignore_ascii_case("https")
                })
            })
        });
    x_forwarded || forwarded
}

pub(super) fn see_other(target: &str, cookie: Option<&str>) -> Response {
    let Ok(location) = HeaderValue::from_str(target) else {
        return refused();
    };
    let mut response = StatusCode::SEE_OTHER.into_response();
    let headers = response.headers_mut();
    headers.insert(header::LOCATION, location);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Some(cookie) = cookie {
        let Ok(cookie) = HeaderValue::from_str(cookie) else {
            return refused();
        };
        headers.insert(header::SET_COOKIE, cookie);
    }
    response
}

// The cookie of a browser that signed in, Secure when the proxy says the
// request came over https.
fn session_cookie(value: &str, headers: &HeaderMap) -> String {
    let extra = if secure_request(headers) {
        "; Secure"
    } else {
        ""
    };
    format!("{COOKIE}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={WEB_TTL}{extra}")
}

// A browser that asks for a page gets the sign-in form. Any other client
// gets the plain refusal.
fn refused_for(method: &Method, uri: &axum::http::Uri, headers: &HeaderMap) -> Response {
    if matches!(*method, Method::GET | Method::HEAD) && sign_in::wants_html(headers) {
        sign_in::wall(uri)
    } else {
        refused()
    }
}

async fn sign_in_page(
    mode: Arc<ServerMode>,
    listen: &str,
    req: axum::extract::Request,
) -> Response {
    let headers = req.headers().clone();
    match sign_in::read(req, listen).await {
        sign_in::Request::Show(next) => {
            let (work, seen) = (mode.clone(), headers.clone());
            let signed_in = tokio::task::spawn_blocking(move || work.actor_of(&seen).is_some())
                .await
                .unwrap_or(false);
            if signed_in {
                see_other(&next, None)
            } else {
                sign_in::show(next)
            }
        }
        sign_in::Request::Check(form) => {
            let next = form.next();
            let given = form.token.trim().to_string();
            // Ok(None) is a token that signs no browser in. An error is the
            // server's own fault, so the form does not blame the token.
            let made = tokio::task::spawn_blocking(move || {
                let Some(person) = mode.authenticate(&given).filter(|a| a.agent.is_none()) else {
                    return Ok(None);
                };
                let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
                db.add_web_token(&person)
                    .map(Some)
                    .map_err(|e| e.to_string())
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            match made {
                Ok(Some(value)) => see_other(&next, Some(&session_cookie(&value, &headers))),
                Ok(None) => sign_in::not_accepted(next),
                Err(e) => {
                    eprintln!("ag: cannot sign a browser in: {e}");
                    fail(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "The server cannot sign you in now. Try again later.",
                    )
                }
            }
        }
        sign_in::Request::Refused(response) => response,
    }
}

pub(super) async fn require(
    mode: Arc<ServerMode>,
    home: Arc<ag_core::Home>,
    listen: Arc<str>,
    pages_host: Arc<Option<String>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if sign_in::is_public(req.method(), req.uri().path()) {
        return next.run(req).await;
    }
    if req.uri().path() == sign_in::PATH {
        return sign_in_page(mode, &listen, req).await;
    }
    let login = matches!(*req.method(), Method::GET | Method::HEAD)
        .then(|| login_link_named(req.uri(), &QUERIES))
        .flatten();
    if let Some((token, target)) = login {
        let work = mode.clone();
        let headers = req.headers().clone();
        let signed_in = tokio::task::spawn_blocking(move || {
            let person = work.authenticate(&token).filter(|a| a.agent.is_none());
            match person {
                Some(person) => {
                    let db = work.db.lock().unwrap_or_else(|e| e.into_inner());
                    db.add_web_token(&person).ok().map(Some)
                }
                // A stale link still shows the page to a browser that
                // already holds its cookie.
                None => work.actor_of(&headers).map(|_| None),
            }
        })
        .await
        .ok()
        .flatten();
        return match signed_in {
            Some(Some(value)) => see_other(&target, Some(&session_cookie(&value, req.headers()))),
            Some(None) => see_other(&target, None),
            None => refused_for(req.method(), req.uri(), req.headers()),
        };
    }
    let work = mode.clone();
    let headers = req.headers().clone();
    // A page's load through a grant carries the sign-in that opened the
    // page, when the request has none of its own.
    let granted = req.extensions().get::<grants::Granted>().cloned();
    let uri = req.uri().clone();
    let page = side::on_a_page(req.method(), uri.path());
    let signed_in = tokio::task::spawn_blocking(move || {
        let own = work.signed_in(&headers).map(|(c, a)| (Some(c), a));
        let (own, actor) = own.or_else(|| {
            let granted = granted?;
            work.authenticate(&granted.0).map(|a| (None, a))
        })?;
        let who = actor.clone();
        let side = side::Source::new(move || side::of(&home, &work, &who, &uri));
        if page {
            side.get();
        }
        Some((own, actor, side))
    })
    .await
    .ok()
    .flatten();
    let Some((own, actor, side)) = signed_in else {
        return refused_for(req.method(), req.uri(), req.headers());
    };
    side::around(side, admit(mode, pages_host, own, actor, req, next)).await
}

// Answers a request whose sender is known, when they may make it. `own` is
// the credential that the request itself carried.
async fn admit(
    mode: Arc<ServerMode>,
    pages_host: Arc<Option<String>>,
    own: Option<String>,
    actor: Actor,
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    // A page or an API route of one project needs access to it: reading
    // for a look, writing for anything else.
    if let Some(project) = project_of(req.uri().path()) {
        let need = if matches!(*req.method(), Method::GET | Method::HEAD) {
            Level::Read
        } else {
            Level::Write
        };
        let (work, who, name) = (mode.clone(), actor.clone(), project.clone());
        let allowed = tokio::task::spawn_blocking(move || {
            work.reach(&who).map(|reach| reach.can(&name, need))
        })
        .await;
        match allowed {
            Ok(Ok(true)) => {}
            Ok(Ok(false)) => {
                let what = match need {
                    Level::Read => "read",
                    Level::Write => "write in",
                };
                let message = format!("{} may not {what} the project {project}", actor.person);
                // The API answers in JSON, so `ag` can say why it was refused.
                if req.uri().path().starts_with(super::api::PREFIX) {
                    return super::api::problem(StatusCode::FORBIDDEN, message);
                }
                return fail(StatusCode::FORBIDDEN, &message);
            }
            _ => {
                return fail(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "cannot check who may reach this project",
                );
            }
        }
    }
    // A browser that opens a sandboxed page goes on to it under a grant,
    // so the page's images and scripts load without the cookie.
    if let Some(credential) = own
        && matches!(*req.method(), Method::GET | Method::HEAD)
        && grants::navigates(req.headers())
        && grants::wants_grant(req.uri().path())
        && !on_host(req.headers(), pages_host.as_deref())
    {
        let path = req.uri().path();
        let current = req
            .extensions()
            .get::<grants::Via>()
            .and_then(|via| mode.grants.credential(&via.0, path))
            .is_some_and(|c| c == credential);
        if !current {
            let scope = grants::scope_of(path).unwrap_or(path);
            return match mode.grants.grant(&credential, scope) {
                Some(id) => grants::send_on(&id, req.uri()),
                None => fail(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "cannot grant the page its files",
                ),
            };
        }
    }
    req.extensions_mut().insert(Viewer(Some(actor)));
    let writes = !matches!(*req.method(), Method::GET | Method::HEAD);
    let response = next.run(req).await;
    if writes {
        mode.changed.send_modify(|n| *n = n.wrapping_add(1));
    }
    response
}

// Whether a request came to the given host.
fn on_host(headers: &HeaderMap, host: Option<&str>) -> bool {
    host.is_some_and(|wanted| {
        headers
            .get(header::HOST)
            .and_then(|h| h.to_str().ok())
            .is_some_and(|h| h.eq_ignore_ascii_case(wanted))
    })
}

// The project a path belongs to: `/p/<project>/…` for a page,
// `/api/v1/p/<project>/…` for the API and `/legacy/<store>/p/<project>/…`
// for an old store's copy, with the name decoded as the router decodes it.
// An old store's project counts as the server's project of that name, so
// a closed project stays closed in its old copy, and an import into it
// needs write access.
fn project_of(path: &str) -> Option<String> {
    let rest = match path.strip_prefix("/legacy/") {
        Some(legacy) => &legacy[legacy.find('/')?..],
        None => path.strip_prefix(super::api::PREFIX).unwrap_or(path),
    };
    let rest = rest.strip_prefix("/p/")?;
    let raw = rest.split('/').next().unwrap_or_default();
    let name = percent_encoding::percent_decode_str(raw)
        .decode_utf8_lossy()
        .into_owned();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_request_the_proxy_marks_https_gets_a_secure_cookie() {
        let plain = HeaderMap::new();
        assert!(!secure_request(&plain));
        let mut https = HeaderMap::new();
        https.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        assert!(secure_request(&https));
        let mut http = HeaderMap::new();
        http.insert("x-forwarded-proto", HeaderValue::from_static("http"));
        assert!(!secure_request(&http));
        let mut forwarded = HeaderMap::new();
        forwarded.insert(
            header::FORWARDED,
            HeaderValue::from_static("for=10.0.0.1;Proto=\"https\";host=ag.example"),
        );
        assert!(secure_request(&forwarded));
    }

    #[test]
    fn the_login_link_drops_only_the_token() {
        let uri: Uri = "/p/a?x=1&ag_token=abc%2Dd&y=2".parse().unwrap();
        assert_eq!(
            login_link_named(&uri, &QUERIES),
            Some(("abc-d".to_string(), "/p/a?x=1&y=2".to_string()))
        );
        let uri: Uri = "/?az_token=abc".parse().unwrap();
        assert_eq!(
            login_link_named(&uri, &QUERIES),
            Some(("abc".to_string(), "/".to_string()))
        );
        let uri: Uri = "/p/a?x=1".parse().unwrap();
        assert_eq!(login_link_named(&uri, &QUERIES), None);
    }

    #[test]
    fn a_bearer_header_names_its_token() {
        assert_eq!(bearer_token("bearer abc"), Some("abc"));
        assert_eq!(bearer_token("Bearer  abc "), Some("abc"));
        assert_eq!(bearer_token("Basic abc"), None);
        assert_eq!(bearer_token("Bearer "), None);
    }

    #[test]
    fn a_path_names_its_project() {
        assert_eq!(project_of("/p/myapp").as_deref(), Some("myapp"));
        assert_eq!(project_of("/p/myapp/docs/plan").as_deref(), Some("myapp"));
        assert_eq!(
            project_of("/api/v1/p/my%61pp/docs/plan").as_deref(),
            Some("myapp")
        );
        assert_eq!(project_of("/u/docs/plan"), None);
        assert_eq!(
            project_of("/legacy/a3t/p/myapp/docs/plan").as_deref(),
            Some("myapp")
        );
        assert_eq!(project_of("/legacy/a3t/u/docs/plan"), None);
        assert_eq!(project_of("/legacy"), None);
        assert_eq!(project_of("/api/v1/search"), None);
        assert_eq!(project_of("/p/"), None);
        assert_eq!(project_of("/pages/x"), None);
    }
}
