// The sign-in page of a web view that needs a token. A browser that asks for
// a page without one gets a form for the token and a line on where to get
// it. The form posts to /sign-in, which sets the same cookie as a login link.
// Any other client still gets the plain refusal.

use super::{home_crumb, render, same_origin};
use crate::view::{Crumb, Layout};
use askama::Template;
use axum::extract::FromRequest;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

pub(super) const PATH: &str = "/sign-in";
const MAX_NEXT: usize = 2048;
const TOKEN_QUERIES: [&str; 2] = ["ag_token", "az_token"];

// Which web view asks, for the help line on where a token comes from.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Server,
    Serve,
}

#[derive(Template)]
#[template(path = "sign-in.html")]
struct SignInPage {
    layout: Layout,
    next: String,
    error: Option<&'static str>,
    server: bool,
}

#[derive(Deserialize)]
pub(super) struct Form {
    #[serde(default)]
    pub(super) token: String,
    #[serde(default)]
    next: String,
}

impl Form {
    pub(super) fn next(&self) -> String {
        safe_next(&self.next)
    }
}

// The bundled scripts, styles and fonts hold no data of the store, and the
// sign-in page needs them before a browser holds a token.
pub(super) fn is_public(method: &Method, path: &str) -> bool {
    matches!(*method, Method::GET | Method::HEAD)
        && (path.starts_with("/assets/") || super::notifications::is_public(path))
}

// A browser names text/html in Accept with a weight above zero. A wildcard
// does not count, so a script that sends */* keeps the plain refusal.
pub(super) fn wants_html(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|range| {
            let mut parts = range.split(';').map(str::trim);
            let html = parts
                .next()
                .is_some_and(|kind| kind.eq_ignore_ascii_case("text/html"));
            let refused = parts.any(|param| {
                param
                    .split_once('=')
                    .filter(|(name, _)| name.trim().eq_ignore_ascii_case("q"))
                    .and_then(|(_, weight)| weight.trim().parse::<f32>().ok())
                    .is_some_and(|weight| weight <= 0.0)
            });
            html && !refused
        })
}

// Only a path of this server: a full address, a protocol-relative one or a
// backslash that a browser reads as a slash leads to the start page. A token
// of a login link is dropped, so the page never writes one back.
fn safe_next(raw: &str) -> String {
    let local = raw.starts_with('/')
        && !raw.starts_with("//")
        && !raw.starts_with("/\\")
        && raw.len() <= MAX_NEXT
        && !raw.chars().any(char::is_control);
    if local {
        drop_tokens(raw)
    } else {
        "/".to_string()
    }
}

fn drop_tokens(raw: &str) -> String {
    let (rest, fragment) = raw
        .split_once('#')
        .map_or((raw, None), |(r, f)| (r, Some(f)));
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter(|pair| {
            let name = pair.split_once('=').map_or(*pair, |(name, _)| name);
            let name = percent_encoding::percent_decode_str(&name.replace('+', " "))
                .decode_utf8_lossy()
                .into_owned();
            !TOKEN_QUERIES.contains(&name.as_str())
        })
        .collect();
    let mut next = path.to_string();
    if !kept.is_empty() {
        next.push('?');
        next.push_str(&kept.join("&"));
    }
    if let Some(fragment) = fragment {
        next.push('#');
        next.push_str(fragment);
    }
    next
}

fn query_next(uri: &Uri) -> String {
    let next = uri
        .query()
        .unwrap_or_default()
        .split('&')
        .find_map(|pair| pair.strip_prefix("next="))
        .map(|v| {
            percent_encoding::percent_decode_str(&v.replace('+', " "))
                .decode_utf8_lossy()
                .into_owned()
        })
        .unwrap_or_default();
    safe_next(&next)
}

fn page(status: StatusCode, next: String, error: Option<&'static str>, kind: Kind) -> Response {
    let page = SignInPage {
        layout: Layout::new("Sign in", vec![home_crumb(), Crumb::here("Sign in")]),
        next,
        error,
        server: kind == Kind::Server,
    };
    let mut response = (status, render(page)).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if status == StatusCode::UNAUTHORIZED {
        headers.insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"ag\""),
        );
    }
    response
}

// The answer to a browser that asked for a page without a token: the form,
// with the page it asked for as the place to return to.
pub(super) fn wall(uri: &Uri, kind: Kind) -> Response {
    page(StatusCode::UNAUTHORIZED, return_to(uri), None, kind)
}

// The address that was asked for, without a token of a login link, so a
// wrong token is never written into the page.
fn return_to(uri: &Uri) -> String {
    safe_next(uri.path_and_query().map_or("/", |p| p.as_str()))
}

pub(super) fn not_accepted(next: String, kind: Kind) -> Response {
    page(
        StatusCode::UNAUTHORIZED,
        next,
        Some("That token was not accepted. Check it and try again."),
        kind,
    )
}

// What a request to /sign-in asks for.
pub(super) enum Request {
    // GET: show the form. A browser that is already signed in goes on.
    Show(String),
    // POST: check the token of the form.
    Check(Form),
    Refused(Response),
}

pub(super) async fn read(req: axum::extract::Request, listen: &str) -> Request {
    match *req.method() {
        Method::GET | Method::HEAD => Request::Show(query_next(req.uri())),
        Method::POST => {
            if !same_origin(req.headers(), listen) {
                return Request::Refused(
                    (
                        StatusCode::FORBIDDEN,
                        "a sign-in from another site is refused",
                    )
                        .into_response(),
                );
            }
            match axum::Form::<Form>::from_request(req, &()).await {
                Ok(axum::Form(form)) => Request::Check(form),
                Err(e) => Request::Refused(e.into_response()),
            }
        }
        _ => Request::Refused(StatusCode::METHOD_NOT_ALLOWED.into_response()),
    }
}

pub(super) fn show(next: String, kind: Kind) -> Response {
    page(StatusCode::OK, next, None, kind)
}

#[cfg(test)]
mod tests {
    use super::{return_to, safe_next, wants_html};
    use axum::http::{HeaderMap, HeaderValue, header};

    #[test]
    fn an_explicit_place_to_return_to_drops_a_token_too() {
        assert_eq!(
            safe_next("/p/demo?ag_token=agp_other&tab=2"),
            "/p/demo?tab=2"
        );
        assert_eq!(safe_next("/p/demo?az_token=x"), "/p/demo");
        assert_eq!(safe_next("/p/demo?ag_token"), "/p/demo");
    }

    #[test]
    fn only_an_accept_that_takes_html_is_a_browser() {
        let accepts = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::ACCEPT, HeaderValue::from_str(value).unwrap());
            wants_html(&headers)
        };
        assert!(accepts("text/html,application/xhtml+xml;q=0.9"));
        assert!(accepts("Text/HTML"));
        assert!(accepts("application/json, text/html;q=0.5"));
        assert!(!accepts("text/html;q=0"));
        assert!(!accepts("text/html; q=0.0, application/json"));
        assert!(!accepts("application/json"));
        assert!(!accepts("*/*"));
        assert!(!wants_html(&HeaderMap::new()));
    }

    #[test]
    fn the_place_to_return_to_drops_a_token_of_the_address() {
        let uri: axum::http::Uri = "/p/demo/docs/plan?ag_token=agp_wrong&tab=2&az_token=x"
            .parse()
            .unwrap();
        assert_eq!(return_to(&uri), "/p/demo/docs/plan?tab=2");
        let bare: axum::http::Uri = "/p/demo?ag_token=agp_wrong".parse().unwrap();
        assert_eq!(return_to(&bare), "/p/demo");
    }

    #[test]
    fn only_a_local_path_is_a_place_to_return_to() {
        assert_eq!(safe_next("/p/demo/docs/plan?x=1"), "/p/demo/docs/plan?x=1");
        for away in [
            "",
            "p/demo",
            "//evil.example",
            "/\\evil.example",
            "https://evil.example/",
            "/a\r\nSet-Cookie: x=1",
        ] {
            assert_eq!(safe_next(away), "/", "{away:?}");
        }
    }
}
