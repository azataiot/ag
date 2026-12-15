// The notifications page of an ag server's web view: a person picks what
// they hear about, turns web push on in a browser of theirs, sends a test,
// and removes a browser. Every write is the signed-in person's and comes
// from a page of this server. The service worker and the web manifest are
// served here too, to anyone, as they hold nothing of a person's.

use super::push::{self, NewSubscription};
use super::{App, Shared, Viewer, blocking, home_crumb, render, same_origin};
use crate::view::{self, Ago, Crumb, Layout};
use ag_core::server::Actor;
use ag_core::server::db::{MailNotify, NotifyChange};
use askama::Template;
use axum::Json;
use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

const SERVICE_WORKER: &str = include_str!("../../templates/sw.js");

pub(super) struct Browser {
    pub(super) id: String,
    pub(super) name: &'static str,
    pub(super) service: String,
    pub(super) when: Ago,
}

#[derive(Template)]
#[template(path = "notifications.html")]
struct NotificationsPage {
    layout: Layout,
    mail: &'static str,
    approvals: bool,
    browsers: Vec<Browser>,
    saved: bool,
    error: Option<String>,
    script_href: &'static str,
}

#[derive(Deserialize, Default)]
pub(super) struct PageQuery {
    #[serde(default)]
    saved: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct SettingsForm {
    #[serde(default)]
    mail: String,
    #[serde(default)]
    approvals: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Endpoint {
    endpoint: String,
}

#[derive(Deserialize)]
pub(super) struct ForgetForm {
    id: String,
}

fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

fn from_error(e: &ag_core::Error) -> Response {
    let status = match e.kind() {
        ag_core::ErrorKind::Invalid => StatusCode::BAD_REQUEST,
        ag_core::ErrorKind::Permission => StatusCode::FORBIDDEN,
        ag_core::ErrorKind::NotFound => StatusCode::NOT_FOUND,
        _ => StatusCode::BAD_GATEWAY,
    };
    json_error(status, &e.to_string())
}

// The person behind a request on a server, or the answer that refuses it.
fn person(app: &App, viewer: &Viewer) -> Result<Actor, Response> {
    if app.server.is_none() {
        return Err(app.fail(
            StatusCode::NOT_FOUND,
            "notifications come from an ag server, and this is a store's web view",
        ));
    }
    super::notify::person(viewer)
        .cloned()
        .map_err(|e| app.fail(StatusCode::FORBIDDEN, &e.to_string()))
}

// What a push service's host says about the browser behind it.
fn browser_of(endpoint: &str) -> (&'static str, String) {
    let host = url::Url::parse(endpoint)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default();
    let name = if host.ends_with("push.apple.com") {
        "Safari"
    } else if host.ends_with("googleapis.com") {
        "Chrome"
    } else if host.ends_with("mozilla.com") {
        "Firefox"
    } else if host.ends_with("notify.windows.com") {
        "Edge"
    } else {
        "A browser"
    };
    (name, host)
}

pub(super) async fn page(
    State(app): Shared,
    viewer: Viewer,
    Query(query): Query<PageQuery>,
) -> Response {
    blocking(move || render_page(&app, &viewer, query.saved.is_some(), None)).await
}

fn render_page(app: &App, viewer: &Viewer, saved: bool, error: Option<String>) -> Response {
    let by = match person(app, viewer) {
        Ok(by) => by,
        Err(answer) => return answer,
    };
    let Some(mode) = &app.server else {
        return app.fail(StatusCode::NOT_FOUND, "no server");
    };
    let (prefs, subs) = {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        match (
            db.notify_prefs(&by),
            push::subscriptions(&db, Some(by.person_id)),
        ) {
            (Ok(prefs), Ok(subs)) => (prefs, subs),
            (Err(e), _) | (_, Err(e)) => return app.fail_error(&e),
        }
    };
    let now = view::now();
    let browsers = subs
        .into_iter()
        .map(|(key, sub)| {
            let (name, service) = browser_of(&sub.endpoint);
            Browser {
                id: key.rsplit('.').next().unwrap_or_default().to_string(),
                name,
                service,
                when: view::ago(now, sub.created_at),
            }
        })
        .collect();
    let layout = Layout::new(
        "Notifications",
        vec![home_crumb(), Crumb::here("Notifications")],
    )
    .with_section("notifications");
    let mut response = render(NotificationsPage {
        layout,
        mail: prefs.mail.as_str(),
        approvals: prefs.approvals,
        browsers,
        saved,
        error: error.clone(),
        script_href: &crate::assets::NOTIFY_JS.href,
    });
    if error.is_some() {
        *response.status_mut() = StatusCode::BAD_REQUEST;
    }
    response
}

pub(super) async fn save(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Form(form): Form<SettingsForm>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return app.fail(
            StatusCode::FORBIDDEN,
            "this form only works from ag's own pages",
        );
    }
    blocking(move || {
        let by = match person(&app, &viewer) {
            Ok(by) => by,
            Err(answer) => return answer,
        };
        let Ok(mail) = MailNotify::parse(&form.mail) else {
            return render_page(
                &app,
                &viewer,
                false,
                Some("Pick which mail you hear about.".into()),
            );
        };
        let change = NotifyChange {
            mail: Some(mail),
            approvals: Some(form.approvals.is_some()),
        };
        let Some(mode) = &app.server else {
            return app.fail(StatusCode::NOT_FOUND, "no server");
        };
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        match db.set_notify_prefs(&by, &change) {
            Ok(_) => Redirect::to("/notifications?saved=1").into_response(),
            Err(e) => app.fail_error(&e),
        }
    })
    .await
}

// The server's public key, which a browser subscribes with.
pub(super) async fn key(State(app): Shared, viewer: Viewer) -> Response {
    blocking(move || {
        if let Err(answer) = person(&app, &viewer) {
            return answer;
        }
        let Some(mode) = &app.server else {
            return json_error(StatusCode::NOT_FOUND, "no server");
        };
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        match push::Vapid::load(&db) {
            Ok(vapid) => Json(serde_json::json!({ "key": vapid.public_key() })).into_response(),
            Err(e) => from_error(&e),
        }
    })
    .await
}

fn origin_of(headers: &HeaderMap) -> String {
    headers
        .get(header::ORIGIN)
        .and_then(|o| o.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

pub(super) async fn add(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Json(new): Json<NewSubscription>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return json_error(StatusCode::FORBIDDEN, "this only works from ag's own pages");
    }
    let origin = origin_of(&headers);
    blocking(move || {
        let by = match person(&app, &viewer) {
            Ok(by) => by,
            Err(answer) => return answer,
        };
        let Some(mode) = &app.server else {
            return json_error(StatusCode::NOT_FOUND, "no server");
        };
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        match push::subscribe(&db, &by, new, &origin) {
            Ok(()) => Json(serde_json::json!({ "subscribed": true })).into_response(),
            Err(e) => from_error(&e),
        }
    })
    .await
}

pub(super) async fn remove(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Json(gone): Json<Endpoint>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return json_error(StatusCode::FORBIDDEN, "this only works from ag's own pages");
    }
    blocking(move || {
        let by = match person(&app, &viewer) {
            Ok(by) => by,
            Err(answer) => return answer,
        };
        let Some(mode) = &app.server else {
            return json_error(StatusCode::NOT_FOUND, "no server");
        };
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        match push::unsubscribe(&db, &by, &gone.endpoint) {
            Ok(()) => Json(serde_json::json!({ "subscribed": false })).into_response(),
            Err(e) => from_error(&e),
        }
    })
    .await
}

// Whether the server keeps this browser's subscription.
pub(super) async fn state(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Json(asked): Json<Endpoint>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return json_error(StatusCode::FORBIDDEN, "this only works from ag's own pages");
    }
    blocking(move || {
        let by = match person(&app, &viewer) {
            Ok(by) => by,
            Err(answer) => return answer,
        };
        let Some(mode) = &app.server else {
            return json_error(StatusCode::NOT_FOUND, "no server");
        };
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        match push::is_subscribed(&db, &by, &asked.endpoint) {
            Ok(known) => Json(serde_json::json!({ "subscribed": known })).into_response(),
            Err(e) => from_error(&e),
        }
    })
    .await
}

pub(super) async fn test(State(app): Shared, viewer: Viewer, headers: HeaderMap) -> Response {
    if !same_origin(&headers, &app.listen) {
        return json_error(StatusCode::FORBIDDEN, "this only works from ag's own pages");
    }
    blocking(move || {
        let by = match person(&app, &viewer) {
            Ok(by) => by,
            Err(answer) => return answer,
        };
        match push::test(&app, &by) {
            Ok(delivered) => Json(serde_json::json!({ "delivered": delivered })).into_response(),
            Err(e) => from_error(&e),
        }
    })
    .await
}

// Removes one of the person's browsers from the list on the page.
pub(super) async fn forget(
    State(app): Shared,
    viewer: Viewer,
    headers: HeaderMap,
    Form(form): Form<ForgetForm>,
) -> Response {
    if !same_origin(&headers, &app.listen) {
        return app.fail(
            StatusCode::FORBIDDEN,
            "this form only works from ag's own pages",
        );
    }
    blocking(move || {
        let by = match person(&app, &viewer) {
            Ok(by) => by,
            Err(answer) => return answer,
        };
        let Some(mode) = &app.server else {
            return app.fail(StatusCode::NOT_FOUND, "no server");
        };
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        match push::forget(&db, &by, &form.id) {
            Ok(()) => Redirect::to("/notifications").into_response(),
            Err(e) => app.fail_error(&e),
        }
    })
    .await
}

// The service worker, at the root so its scope is the whole web view.
pub(super) async fn service_worker() -> Response {
    let mut response = SERVICE_WORKER.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/javascript; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

// What lets a phone add the web view to its Home Screen as an app, the way
// iOS needs it before a page may ask for notifications.
pub(super) async fn manifest() -> Response {
    let body = serde_json::json!({
        "name": "ag",
        "short_name": "ag",
        "start_url": "/",
        "scope": "/",
        "display": "standalone",
        "background_color": "#111317",
        "theme_color": "#111317",
        "icons": [{"src": "/icon.svg", "sizes": "any", "type": "image/svg+xml"}],
    });
    let mut response = body.to_string().into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/manifest+json"),
    );
    response
}

pub(super) async fn icon() -> Response {
    let svg = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'><rect width='32' height='32' rx='8' fill='#16181d'/><text x='16' y='21.5' font-family='-apple-system,Helvetica,sans-serif' font-size='14' font-weight='700' fill='white' text-anchor='middle'>ag</text></svg>";
    let mut response = svg.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("image/svg+xml"),
    );
    response
}

pub(super) fn is_public(path: &str) -> bool {
    matches!(path, "/sw.js" | "/manifest.webmanifest" | "/icon.svg")
}

#[cfg(test)]
mod tests {
    use super::browser_of;

    #[test]
    fn a_push_service_names_its_browser() {
        assert_eq!(browser_of("https://web.push.apple.com/abc").0, "Safari");
        assert_eq!(
            browser_of("https://fcm.googleapis.com/fcm/send/x").0,
            "Chrome"
        );
        assert_eq!(
            browser_of("https://updates.push.services.mozilla.com/wpush/v2/x").0,
            "Firefox"
        );
        assert_eq!(browser_of("https://push.example.com/x").0, "A browser");
    }
}
