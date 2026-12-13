// An optional access token for the web view. Without one the server answers
// every request, as before. With one, a request passes only when it carries
// the token as a bearer header or the cookie that a login link sets.
//
// A login link is any page address with `?az_token=<token>`. The server sets
// the cookie and sends the browser on to the same address without the token,
// so the token does not stay in the address bar or the history.

use super::{fail, sign_in};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub(crate) use ag_core::signal::TOKEN_ENV as ENV;
pub(super) const QUERY: &str = "az_token";
const COOKIE: &str = "a3t_token";
const MIN_LEN: usize = 16;
const COOKIE_MAX_AGE: u32 = 365 * 24 * 60 * 60;

pub(super) struct Access {
    token: [u8; 32],
    cookie: String,
}

impl Access {
    pub(super) fn new(token: &str) -> ag_core::Result<Access> {
        if token.len() < MIN_LEN
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
        {
            return Err(ag_core::Error::invalid(format!(
                "the access token must have at least {MIN_LEN} characters, each a letter, a digit or one of -._~ (try `openssl rand -hex 32`)"
            )));
        }
        Ok(Access {
            token: digest(token.as_bytes()),
            cookie: cookie_value(token),
        })
    }

    fn token_matches(&self, candidate: &str) -> bool {
        same(&self.token, &digest(candidate.as_bytes()))
    }

    fn cookie_matches(&self, candidate: &str) -> bool {
        same(
            &digest(self.cookie.as_bytes()),
            &digest(candidate.as_bytes()),
        )
    }

    fn allows(&self, headers: &HeaderMap) -> bool {
        let bearer = headers
            .get_all(header::AUTHORIZATION)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(bearer_token)
            .any(|t| self.token_matches(t));
        bearer || cookies(headers).any(|c| self.cookie_matches(c))
    }
}

// The cookie holds a value derived from the token, not the token itself, so
// a cookie that leaks cannot be used as a bearer header.
fn cookie_value(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"a3t serve cookie\0");
    hasher.update(token.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

// Both sides are digests of the same length, so the time taken does not
// depend on where they first differ.
fn same(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let diff = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    std::hint::black_box(diff) == 0
}

pub(super) fn bearer_token(value: &str) -> Option<&str> {
    let (scheme, rest) = value.trim().split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| rest.trim())
        .filter(|t| !t.is_empty())
}

fn cookies(headers: &HeaderMap) -> impl Iterator<Item = &str> {
    cookies_named(headers, COOKIE)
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

// The query value of the login link, and the address without it.
fn login_link(uri: &Uri) -> Option<(String, String)> {
    login_link_named(uri, &[QUERY])
}

// The same, for any of the query names given: the ag server takes `ag_token`
// and the former `az_token`.
pub(super) fn login_link_named(uri: &Uri, names: &[&str]) -> Option<(String, String)> {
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

fn refused() -> Response {
    let mut response = fail(
        StatusCode::UNAUTHORIZED,
        "this web view needs its access token: open a page once with ?az_token=<token> added to the address, or send the token as a bearer header",
    );
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer realm=\"ag\""),
    );
    response
}

// A browser drops a Secure cookie that a plain http page sets, and then the
// login link leads straight back to 401. So the cookie is Secure and
// SameSite=None, which sandboxed pages also send, only when the TLS proxy
// says that the request came over https. Any other request gets a plain
// cookie and leaves SameSite to the browser.
pub(super) fn secure_request(headers: &HeaderMap) -> bool {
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

fn logged_in(access: &Access, target: &str, secure: bool) -> Response {
    let extra = if secure {
        "; Secure; SameSite=None"
    } else {
        ""
    };
    let cookie = format!(
        "{COOKIE}={}; Path=/; HttpOnly; Max-Age={COOKIE_MAX_AGE}{extra}",
        access.cookie
    );
    see_other(target, Some(&cookie))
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

pub(super) async fn require(
    access: Arc<Option<Access>>,
    listen: Arc<str>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let Some(access) = access.as_ref() else {
        return next.run(req).await;
    };
    if sign_in::is_public(req.method(), req.uri().path()) {
        return next.run(req).await;
    }
    if req.uri().path() == sign_in::PATH {
        return sign_in_page(access, &listen, req).await;
    }
    let login = matches!(*req.method(), Method::GET | Method::HEAD)
        .then(|| login_link(req.uri()))
        .flatten();
    if let Some((token, target)) = login {
        if access.token_matches(&token) {
            let secure = secure_request(req.headers());
            return logged_in(access, &target, secure);
        }
        // A stale link, such as an old bookmark after the token changed,
        // still shows the page to a browser that already holds the cookie.
        if access.allows(req.headers()) {
            return see_other(&target, None);
        }
        return refused_for(&req);
    }
    if access.allows(req.headers()) {
        next.run(req).await
    } else {
        refused_for(&req)
    }
}

// A browser that asks for a page gets the sign-in form. Any other client
// gets the plain refusal.
fn refused_for(req: &axum::extract::Request) -> Response {
    if matches!(*req.method(), Method::GET | Method::HEAD) && sign_in::wants_html(req.headers()) {
        sign_in::wall(req.uri(), sign_in::Kind::Serve)
    } else {
        refused()
    }
}

async fn sign_in_page(access: &Access, listen: &str, req: axum::extract::Request) -> Response {
    let headers = req.headers().clone();
    match sign_in::read(req, listen).await {
        sign_in::Request::Show(next) if access.allows(&headers) => see_other(&next, None),
        sign_in::Request::Show(next) => sign_in::show(next, sign_in::Kind::Serve),
        sign_in::Request::Check(form) if access.token_matches(form.token.trim()) => {
            logged_in(access, &form.next(), secure_request(&headers))
        }
        sign_in::Request::Check(form) => sign_in::not_accepted(form.next(), sign_in::Kind::Serve),
        sign_in::Request::Refused(response) => response,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "0123456789abcdef-good";

    #[test]
    fn short_or_odd_tokens_are_refused() {
        assert!(Access::new("short").is_err());
        assert!(Access::new("0123456789abcdef with space").is_err());
        assert!(Access::new("0123456789abcdef;x").is_err());
        assert!(Access::new(TOKEN).is_ok());
    }

    #[test]
    fn bearer_and_cookie_are_checked() {
        let access = Access::new(TOKEN).unwrap();
        let mut headers = HeaderMap::new();
        assert!(!access.allows(&headers));
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("bearer {TOKEN}")).unwrap(),
        );
        assert!(access.allows(&headers));
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer 0123456789abcdef-bad"),
        );
        assert!(!access.allows(&headers));
        headers.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("x=1; {COOKIE}={}", access.cookie)).unwrap(),
        );
        assert!(access.allows(&headers));
        headers.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("{COOKIE}={TOKEN}")).unwrap(),
        );
        assert!(!access.allows(&headers), "the raw token is not the cookie");
    }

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
            HeaderValue::from_static("for=10.0.0.1;Proto=\"https\";host=a3t.example"),
        );
        assert!(secure_request(&forwarded));
    }

    #[test]
    fn the_login_link_drops_only_the_token() {
        let uri: Uri = "/p/a?x=1&az_token=abc%2Dd&y=2".parse().unwrap();
        assert_eq!(
            login_link(&uri),
            Some(("abc-d".to_string(), "/p/a?x=1&y=2".to_string()))
        );
        let uri: Uri = "/?az_token=abc".parse().unwrap();
        assert_eq!(login_link(&uri), Some(("abc".to_string(), "/".to_string())));
        let uri: Uri = "/p/a?x=1".parse().unwrap();
        assert_eq!(login_link(&uri), None);
    }
}
