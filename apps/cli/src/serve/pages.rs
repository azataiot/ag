use super::{App, Shared, blocking, fail};
use ag_core::{docs, pages};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};

pub(super) const MERMAID: &str = "/assets/mermaid-11.17.2.min.js";
pub(super) const PIERRE: &str = "/assets/pierre-diffs-1.7.2-r2.mjs";
pub(super) async fn pierre_asset(headers: HeaderMap) -> Response {
    javascript_asset(
        headers,
        include_bytes!("../../assets/pierre-diffs-1.7.2.mjs.gz"),
    )
    .await
}
pub(super) const PAGE_SANDBOX_CSP: &str = "sandbox allow-scripts allow-forms allow-popups";

pub(super) fn is_page_route(path: &str) -> bool {
    let mut parts = path.split('/').filter(|p| !p.is_empty());
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some("p"), Some(_), Some("pages"), Some(_))
    )
}

pub(super) fn pages_origin(host: &str) -> String {
    let hostname = match host.rsplit_once(':') {
        Some((h, _)) if !host.ends_with(']') => h,
        _ => host,
    };
    let scheme = if matches!(hostname, "localhost" | "127.0.0.1" | "[::1]") {
        "http://"
    } else {
        "https://"
    };
    format!("{scheme}{host}")
}

pub(super) async fn mermaid_asset(headers: HeaderMap) -> Response {
    javascript_asset(headers, crate::mermaid::GZ).await
}

pub(super) async fn javascript_asset(headers: HeaderMap, bytes: &'static [u8]) -> Response {
    if crate::assets::accepts_gzip(&headers) {
        return (
            [
                (
                    axum::http::header::CONTENT_TYPE,
                    "text/javascript; charset=utf-8",
                ),
                (axum::http::header::CONTENT_ENCODING, "gzip"),
                (axum::http::header::VARY, "Accept-Encoding"),
                (
                    axum::http::header::CACHE_CONTROL,
                    "public, max-age=31536000, immutable",
                ),
                (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            bytes,
        )
            .into_response();
    }
    blocking(move || {
        let mut decoder = flate2::read::GzDecoder::new(bytes);
        let mut raw = Vec::new();
        if std::io::Read::read_to_end(&mut decoder, &mut raw).is_err() {
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "cannot decompress script",
            );
        }
        (
            [
                (
                    axum::http::header::CONTENT_TYPE,
                    "text/javascript; charset=utf-8",
                ),
                (axum::http::header::VARY, "Accept-Encoding"),
                (
                    axum::http::header::CACHE_CONTROL,
                    "public, max-age=31536000, immutable",
                ),
                (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            raw,
        )
            .into_response()
    })
    .await
}

fn redirect_to_pages_host(
    app: &App,
    headers: &HeaderMap,
    project: &str,
    name: &str,
    asset: &str,
) -> Option<Response> {
    let ph = app.pages_host.as_deref()?;
    let host = headers
        .get("host")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    if host.eq_ignore_ascii_case(ph) {
        return None;
    }
    if docs::check_part(project).is_err()
        || docs::check_part(name).is_err()
        || (!asset.is_empty() && asset.split('/').any(|p| docs::check_part(p).is_err()))
    {
        return Some(fail(StatusCode::NOT_FOUND, "not a page name"));
    }
    let origin = pages_origin(ph);
    let target = if asset.is_empty() {
        format!("{origin}/p/{project}/pages/{name}/")
    } else {
        format!("{origin}/p/{project}/pages/{name}/{asset}")
    };
    Some(Redirect::permanent(&target).into_response())
}

// Relative asset links in a page resolve only under a trailing slash.
pub(super) async fn page_slash(
    State(app): Shared,
    headers: HeaderMap,
    Path((project, name)): Path<(String, String)>,
) -> Response {
    if let Some(resp) = redirect_to_pages_host(&app, &headers, &project, &name, "") {
        return resp;
    }
    if docs::check_part(&project).is_err() || docs::check_part(&name).is_err() {
        super::side::load();
        return fail(StatusCode::NOT_FOUND, "not a page name");
    }
    Redirect::permanent(&format!("/p/{project}/pages/{name}/")).into_response()
}

pub(super) async fn page_index(
    State(app): Shared,
    headers: HeaderMap,
    Path((project, name)): Path<(String, String)>,
) -> Response {
    if let Some(resp) = redirect_to_pages_host(&app, &headers, &project, &name, "") {
        return resp;
    }
    blocking(move || page_file(&app, &headers, &project, &name, "")).await
}

pub(super) async fn page_asset(
    State(app): Shared,
    headers: HeaderMap,
    Path((project, name, asset)): Path<(String, String, String)>,
) -> Response {
    if let Some(resp) = redirect_to_pages_host(&app, &headers, &project, &name, &asset) {
        return resp;
    }
    blocking(move || page_file(&app, &headers, &project, &name, &asset)).await
}

// Pages served from the main origin run inside a CSP sandbox so scripts
// cannot call same-origin endpoints. On a dedicated --pages-host origin they
// run unsandboxed with native fetch() and module support.
fn page_file(app: &App, headers: &HeaderMap, project: &str, name: &str, asset: &str) -> Response {
    let (len, body) = match pages::resolve(&app.home, project, name, asset)
        .and_then(|path| super::stream_file(&path))
    {
        Ok(file) => file,
        Err(e) => return app.fail_error(&e),
    };
    let kind = content_type(if asset.is_empty() {
        "index.html"
    } else {
        asset
    });
    let on_pages_host = app.pages_host.as_deref().is_some_and(|ph| {
        headers
            .get("host")
            .and_then(|h| h.to_str().ok())
            .is_some_and(|h| h.eq_ignore_ascii_case(ph))
    });
    if on_pages_host {
        (
            [
                (axum::http::header::CONTENT_TYPE, kind.to_string()),
                (axum::http::header::CONTENT_LENGTH, len.to_string()),
                (
                    axum::http::header::X_CONTENT_TYPE_OPTIONS,
                    "nosniff".to_string(),
                ),
            ],
            body,
        )
            .into_response()
    } else {
        (
            [
                (axum::http::header::CONTENT_TYPE, kind.to_string()),
                (axum::http::header::CONTENT_LENGTH, len.to_string()),
                (
                    axum::http::header::X_CONTENT_TYPE_OPTIONS,
                    "nosniff".to_string(),
                ),
                (
                    axum::http::header::CONTENT_SECURITY_POLICY,
                    PAGE_SANDBOX_CSP.to_string(),
                ),
            ],
            body,
        )
            .into_response()
    }
}

pub(super) fn content_type(path: &str) -> &'static str {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        Some("csv") => "text/csv; charset=utf-8",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}
