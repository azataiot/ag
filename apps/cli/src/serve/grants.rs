// Grants for the loads of a sandboxed page.
//
// A page on the main host, and the HTML file of a doc, runs in a CSP
// sandbox without `allow-same-origin`, so its scripts cannot act as the
// person who opened it. The page then has no origin of its own, and the
// browser treats each image, style sheet and script it loads as a
// cross-site request: the sign-in cookie, which is SameSite=Lax, stays
// behind and the server answers 401. Every image of the page is broken.
//
// So a signed-in browser that opens such a page is sent to the same address
// under `/grant/<grant>/`, and the relative links of the page resolve under
// that prefix too. The grant stands for the sign-in that opened the page,
// for reads of that page's own folder alone: the request is checked as if
// it carried that sign-in, project access included, so a sign-out or a lost
// access ends the grant too. A grant does not open a page by itself: a
// browser that opens a granted address with no sign-in of its own is asked
// to sign in, so a copied address shows nothing to another person. Grants
// live in the server's memory and end at its restart or after `TTL`.
//
// The sandbox stays as it was: the grant is not a cookie, the page's
// scripts cannot read it any more than its address, and it writes nothing.

use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use ring::rand::{SecureRandom, SystemRandom};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(super) const PREFIX: &str = "/grant/";
const TTL: Duration = Duration::from_secs(12 * 60 * 60);
// A grant with less time left than this is not handed out again.
const RENEW: Duration = Duration::from_secs(60 * 60);
// The most grants held at once; past it the oldest go first.
const MAX: usize = 4096;

struct Grant {
    credential: String,
    scope: String,
    expires: Instant,
}

#[derive(Default)]
pub(super) struct Grants {
    held: Mutex<HashMap<String, Grant>>,
}

// The sign-in a request came with through a grant: the router's auth
// check takes it in place of a cookie.
#[derive(Clone)]
pub(super) struct Granted(pub(super) String);

// Marks a request that came through `/grant/<grant>/`, with the grant
// it named, so the auth check does not send it on to another grant.
#[derive(Clone)]
pub(super) struct Via(pub(super) String);

impl Grants {
    // A grant of `scope` for a sign-in: the one it already holds while it
    // has time left, or a new one.
    pub(super) fn grant(&self, credential: &str, scope: &str) -> Option<String> {
        let now = Instant::now();
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        held.retain(|_, g| g.expires > now);
        if let Some((id, _)) = held.iter().find(|(_, g)| {
            g.credential == credential && g.scope == scope && g.expires > now + RENEW
        }) {
            return Some(id.clone());
        }
        while held.len() >= MAX {
            let oldest = held
                .iter()
                .min_by_key(|(_, g)| g.expires)
                .map(|(id, _)| id.clone())?;
            held.remove(&oldest);
        }
        let mut bytes = [0u8; 32];
        SystemRandom::new().fill(&mut bytes).ok()?;
        let id = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, bytes);
        held.insert(
            id.clone(),
            Grant {
                credential: credential.to_string(),
                scope: scope.to_string(),
                expires: now + TTL,
            },
        );
        Some(id)
    }

    // The sign-in behind a grant, when the grant still stands and covers
    // `path`.
    pub(super) fn credential(&self, id: &str, path: &str) -> Option<String> {
        let held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let grant = held.get(id)?;
        (grant.expires > Instant::now() && scope_of(path) == Some(grant.scope.as_str()))
            .then(|| grant.credential.clone())
    }
}

// The folder a grant covers, for an address that a sandboxed page loads
// from: a page's folder or a doc's files, of the server or of an old store.
pub(super) fn scope_of(path: &str) -> Option<&str> {
    let parts: Vec<&str> = path.split('/').collect();
    // parts[0] is the empty start of the path.
    if parts.first() != Some(&"") {
        return None;
    }
    let start = if parts.get(1) == Some(&"legacy") {
        3
    } else {
        1
    };
    let rest = parts.get(start..)?;
    // How many parts of `rest` the folder takes.
    let taken = match rest {
        ["p", project, "pages", page, _, ..] if named(&[project, page]) => 4,
        ["p", project, "docs", doc, "files", _, ..] if named(&[project, doc]) => 5,
        ["u", "docs", doc, "files", _, ..] if named(&[doc]) => 4,
        _ => return None,
    };
    if start == 3 && !named(&[parts[2]]) {
        return None;
    }
    let len: usize = parts[..start + taken].iter().map(|p| p.len() + 1).sum();
    Some(&path[..len])
}

fn named(parts: &[&str]) -> bool {
    parts.iter().all(|p| ag_core::docs::check_part(p).is_ok())
}

// A document that runs in the sandbox and loads files of its folder: a
// page's index or one of its HTML files, or the HTML file of a doc.
pub(super) fn wants_grant(path: &str) -> bool {
    let Some(scope) = scope_of(path) else {
        return false;
    };
    let file = &path[scope.len()..];
    let html = file.rsplit_once('.').is_some_and(|(_, ext)| {
        ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm")
    });
    html || (file.is_empty() || file.ends_with('/')) && scope.contains("/pages/")
}

// A browser that navigates: it sends Sec-Fetch-Mode: navigate. A script
// or the ag client does not, and gets the page as it asked.
pub(super) fn navigates(headers: &HeaderMap) -> bool {
    headers
        .get("sec-fetch-mode")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("navigate"))
}

// A browser that opens the address itself, as a top-level page.
fn opens_a_document(headers: &HeaderMap) -> bool {
    headers
        .get("sec-fetch-dest")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("document"))
}

// The granted address of a path and query.
pub(super) fn address(id: &str, uri: &Uri) -> String {
    let pq = uri.path_and_query().map_or("/", |p| p.as_str());
    format!("{PREFIX}{id}{pq}")
}

// Splits `/grant/<grant>/rest` into the grant and `/rest`.
fn split(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix(PREFIX)?;
    let slash = rest.find('/')?;
    let (id, rest) = rest.split_at(slash);
    (!id.is_empty()).then_some((id, rest))
}

// Runs before the router: takes `/grant/<grant>/` off the address, so the
// request reaches the page's own route, and hands the router the sign-in
// behind the grant when the grant covers that address.
pub(super) async fn unwrap(
    grants: std::sync::Arc<Grants>,
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let Some((id, rest)) = split(req.uri().path()) else {
        return next.run(req).await;
    };
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return super::fail(StatusCode::METHOD_NOT_ALLOWED, "a grant only reads");
    }
    let (id, rest) = (id.to_string(), rest.to_string());
    let pq = match req.uri().query() {
        Some(q) => format!("{rest}?{q}"),
        None => rest.clone(),
    };
    let Ok(uri) = pq.parse::<Uri>() else {
        return super::fail(StatusCode::NOT_FOUND, "not an address");
    };
    // A grant covers the folders of sandboxed pages alone: any other
    // address goes back to its own.
    if scope_of(&rest).is_none() {
        return super::identity::see_other(&pq, None);
    }
    let credential = grants
        .credential(&id, &rest)
        .filter(|_| !opens_a_document(req.headers()));
    *req.uri_mut() = uri;
    req.extensions_mut().insert(Via(id));
    if let Some(credential) = credential {
        req.extensions_mut().insert(Granted(credential));
    }
    let mut response = next.run(req).await;
    // The grant is in the page's address: it goes to no other site.
    response
        .headers_mut()
        .entry(header::REFERRER_POLICY)
        .or_insert(axum::http::HeaderValue::from_static("no-referrer"));
    response
}

// Sends a browser to the granted address of the page it opened.
pub(super) fn send_on(id: &str, uri: &Uri) -> Response {
    let target = address(id, uri);
    let Ok(location) = axum::http::HeaderValue::from_str(&target) else {
        return super::fail(StatusCode::NOT_FOUND, "not an address");
    };
    let mut response = StatusCode::SEE_OTHER.into_response();
    let headers = response.headers_mut();
    headers.insert(header::LOCATION, location);
    headers.insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        axum::http::HeaderValue::from_static("no-referrer"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grant_covers_the_folder_of_a_page_or_of_a_docs_files() {
        assert_eq!(
            scope_of("/p/demo/pages/maps/img/a.png"),
            Some("/p/demo/pages/maps/")
        );
        assert_eq!(scope_of("/p/demo/pages/maps/"), Some("/p/demo/pages/maps/"));
        assert_eq!(scope_of("/p/demo/pages/maps"), None);
        assert_eq!(
            scope_of("/p/demo/docs/plan/files/maps.html"),
            Some("/p/demo/docs/plan/files/")
        );
        assert_eq!(
            scope_of("/u/docs/plan/files/a.png"),
            Some("/u/docs/plan/files/")
        );
        assert_eq!(
            scope_of("/legacy/old/p/demo/pages/site/a.png"),
            Some("/legacy/old/p/demo/pages/site/")
        );
        assert_eq!(scope_of("/p/demo/docs/plan"), None);
        assert_eq!(scope_of("/p/demo/mail"), None);
        assert_eq!(scope_of("/p/../pages/x/a.png"), None);
        assert_eq!(scope_of("/p/demo/pages/../a.png"), None);
    }

    #[test]
    fn only_an_html_document_of_a_sandboxed_folder_asks_for_a_grant() {
        assert!(wants_grant("/p/demo/pages/maps/"));
        assert!(wants_grant("/p/demo/pages/maps/sub/page.html"));
        assert!(wants_grant("/p/demo/docs/plan/files/maps.html"));
        assert!(!wants_grant("/p/demo/docs/plan/files/"));
        assert!(!wants_grant("/p/demo/pages/maps/a.png"));
        assert!(!wants_grant("/p/demo/docs/plan"));
    }

    #[test]
    fn a_grant_reads_its_own_folder_alone_and_is_handed_out_again() {
        let grants = Grants::default();
        let id = grants.grant("session", "/p/demo/pages/maps/").unwrap();
        assert_eq!(
            grants.grant("session", "/p/demo/pages/maps/").as_deref(),
            Some(id.as_str())
        );
        assert_ne!(
            grants.grant("other", "/p/demo/pages/maps/").as_deref(),
            Some(id.as_str())
        );
        assert_eq!(
            grants
                .credential(&id, "/p/demo/pages/maps/a.png")
                .as_deref(),
            Some("session")
        );
        assert_eq!(grants.credential(&id, "/p/demo/pages/other/a.png"), None);
        assert_eq!(grants.credential(&id, "/p/demo/mail"), None);
        assert_eq!(grants.credential("nope", "/p/demo/pages/maps/a.png"), None);
    }

    #[test]
    fn a_grant_address_splits_into_the_grant_and_the_page() {
        assert_eq!(
            split("/grant/abc/p/demo/pages/maps/a.png"),
            Some(("abc", "/p/demo/pages/maps/a.png"))
        );
        assert_eq!(split("/grant//p/demo"), None);
        assert_eq!(split("/grant/abc"), None);
        assert_eq!(split("/p/demo"), None);
    }
}
