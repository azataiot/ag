use super::docs::{doc_page, href_path};
use super::{App, Shared, Viewer, blocking};
use ag_core::docs::{Doc, Scope};
use ag_core::{Error, Result, docs, sheets};
use axum::Json;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use percent_encoding::percent_decode_str;
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::Read;
use url::Url;

pub(super) async fn project_preview(
    State(app): Shared,
    viewer: Viewer,
    Path((project, name, asset)): Path<(String, String, String)>,
) -> Response {
    blocking(move || doc_page(&app, &viewer, Scope::Project(&project), &name, Some(&asset))).await
}

pub(super) async fn user_preview(
    State(app): Shared,
    viewer: Viewer,
    Path((name, asset)): Path<(String, String)>,
) -> Response {
    blocking(move || doc_page(&app, &viewer, Scope::User, &name, Some(&asset))).await
}

// How much of a source a page shows.
const SOURCE_LINES: usize = 500;

pub(super) struct FilePreview {
    pub path: String,
    pub download: String,
    pub format: String,
    pub bytes: u64,
    pub image: bool,
    pub binary: bool,
    pub partial: bool,
    pub table: bool,
    pub rows: Vec<Vec<String>>,
    pub lines: Vec<String>,
    // A markdown file as a doc, and its frontmatter as it is written.
    pub html: Option<String>,
    pub front: String,
    // The hash of the bytes that this preview shows, when it read all of them.
    pub sha: Option<String>,
    // The lines that the page does not show.
    pub hidden: Vec<docs::HiddenLine>,
    // An image whose bytes are not one, so no browser shows them.
    pub broken: bool,
}

impl FilePreview {
    // Why a person cannot approve the file by its page, when that does not
    // show all of it.
    pub fn no_approval(&self) -> Option<String> {
        let path = &self.path;
        if self.broken {
            return Some(format!(
                "{path} is not the {} image that its name says, so it cannot be approved here.",
                self.format.to_uppercase()
            ));
        }
        if self.partial || self.binary || self.sha.is_none() {
            return Some(format!(
                "{path} does not show in full on its page, so it cannot be approved here."
            ));
        }
        None
    }

    pub fn read(doc: &Doc, rel: &str, scope: &Scope) -> Result<Self> {
        let path = docs::asset(doc, rel)?;
        let file = std::fs::File::open(&path).map_err(|e| Error::io(&path, e))?;
        let bytes = file.metadata().map_err(|e| Error::io(&path, e))?.len();
        let format = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("file")
            .to_ascii_lowercase();
        let markdown = matches!(format.as_str(), "md" | "markdown");
        // The page of a markdown file is where a person approves it.
        let limit: u64 = if markdown { 1024 * 1024 } else { 64 * 1024 };
        let mut preview = Self {
            path: rel.to_owned(),
            download: format!("{}/{}/files/{}", scope.web_path(), doc.name, href_path(rel)),
            bytes,
            image: docs::is_image(rel),
            binary: false,
            partial: false,
            table: matches!(format.as_str(), "csv" | "tsv"),
            format,
            rows: Vec::new(),
            lines: Vec::new(),
            html: None,
            front: String::new(),
            sha: None,
            hidden: Vec::new(),
            broken: false,
        };
        let mut buf = Vec::new();
        let limit = if preview.image { u64::MAX - 1 } else { limit };
        file.take(limit + 1)
            .read_to_end(&mut buf)
            .map_err(|e| Error::io(&path, e))?;
        if preview.image {
            preview.sha = Some(docs::bytes_hash(&buf));
            preview.broken = !docs::is_picture(rel, &buf);
            // The page shows the source of a drawing too, which is text.
            if preview.format == "svg"
                && let Ok(text) = std::str::from_utf8(&buf)
            {
                preview.show_lines(text);
            }
            return Ok(preview);
        }
        preview.partial = buf.len() as u64 > limit;
        preview.sha = (!preview.partial).then(|| docs::bytes_hash(&buf));
        buf.truncate(limit as usize);
        let text = match std::str::from_utf8(&buf) {
            Ok(text) => Some(text),
            Err(e) if preview.partial && e.error_len().is_none() => {
                std::str::from_utf8(&buf[..e.valid_up_to()]).ok()
            }
            _ => None,
        };
        let Some(text) = text.filter(|s| {
            !s.contains('\0')
                && !matches!(
                    preview.format.as_str(),
                    "xlsx" | "xls" | "zip" | "pdf" | "docx" | "pptx"
                )
        }) else {
            preview.binary = true;
            preview.partial = false;
            return Ok(preview);
        };
        if preview.table {
            let mut rows = sheets::parse_delimited(
                text,
                if preview.format == "csv" { ',' } else { '\t' },
                !preview.partial,
            );
            preview.partial |= rows.len() > 50;
            rows.truncate(50);
            for row in &mut rows {
                preview.partial |= row.len() > 16;
                row.truncate(16);
            }
            let letters =
                |text: &str| -> String { text.chars().filter(|c| c.is_alphanumeric()).collect() };
            let shown: String = rows.iter().flatten().map(|cell| letters(cell)).collect();
            preview.hidden = if shown == letters(text) {
                docs::hidden_in_source(text)
            } else {
                docs::all_lines(text)
            };
            preview.rows = rows;
        } else if markdown && !preview.partial {
            let body = docs::body(text);
            preview.front = text[..text.len() - body.len()].trim().to_string();
            let html = docs::render_markdown(text);
            preview.hidden = docs::hidden_in_file(text, &html);
            preview.html = Some(html);
        } else {
            preview.show_lines(text);
        }
        Ok(preview)
    }

    fn show_lines(&mut self, text: &str) {
        self.lines = text.lines().take(SOURCE_LINES).map(String::from).collect();
        self.partial |= text.lines().nth(SOURCE_LINES).is_some();
        self.hidden = docs::hidden_in_source(text);
    }
}

#[derive(Serialize)]
struct Edge {
    href: String,
    label: String,
}

#[derive(Default, Serialize)]
struct Connections {
    incoming: Vec<Edge>,
    outgoing: Vec<Edge>,
    external: Vec<Edge>,
    incomplete: bool,
}

pub(super) async fn project_connections(
    State(app): Shared,
    viewer: Viewer,
    Path((project, name)): Path<(String, String)>,
) -> Response {
    blocking(move || graph(&app, &viewer, Scope::Project(&project), &name)).await
}
pub(super) async fn user_connections(
    State(app): Shared,
    viewer: Viewer,
    Path(name): Path<String>,
) -> Response {
    blocking(move || graph(&app, &viewer, Scope::User, &name)).await
}
fn graph(app: &App, viewer: &Viewer, scope: Scope, name: &str) -> Response {
    match connections(app, viewer, scope, name) {
        Ok(graph) => Json(graph).into_response(),
        Err(e) => app.fail_error(&e),
    }
}

fn attachment_path(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix("/u/docs/").or_else(|| {
        let (_, rest) = path.strip_prefix("/p/")?.split_once('/')?;
        rest.strip_prefix("docs/")
    })?;
    let (_, resource) = rest.split_once('/')?;
    let rel = resource
        .strip_prefix("files/")
        .or_else(|| resource.strip_prefix("preview/"))?;
    Some((path.strip_suffix(resource)?.strip_suffix('/')?, rel))
}

fn connections(app: &App, viewer: &Viewer, scope: Scope, name: &str) -> Result<Connections> {
    let current = docs::find(&app.home, scope, name)?;
    let here = format!("{}/{}", scope.web_path(), href_path(&current.name));
    let origin = Url::parse(app.home.web_url()?.as_deref().unwrap_or("http://localhost"))
        .map_err(|e| Error::invalid(e.to_string()))?;
    let projects = app.reach(viewer)?.readable(docs::projects(&app.home)?);
    let mut graph = Connections::default();
    let mut documents = BTreeMap::new();
    for scope in std::iter::once(Scope::User).chain(projects.iter().map(|p| Scope::Project(p))) {
        let listed = docs::docs(&app.home, scope)?;
        graph.incomplete |= !listed.unreadable.is_empty();
        let prefix = scope.web_path();
        for doc in listed.items {
            documents.insert(
                format!("{prefix}/{}", href_path(&doc.name)),
                (prefix.clone(), doc),
            );
        }
    }
    let mut outgoing = BTreeMap::new();
    let mut external = BTreeMap::new();
    let paths: std::collections::HashSet<_> = documents
        .values()
        .map(|(_, doc)| doc.path.as_path())
        .collect();
    let identities: Vec<_> = documents
        .values()
        .map(|(_, doc)| docs::MarkdownLinkCache::identity(doc).ok())
        .collect();
    let mut cached_links: Vec<Option<docs::CachedLinks>> = vec![None; documents.len()];
    let mut missing = Vec::new();
    {
        let mut cache = app
            .link_cache
            .lock()
            .map_err(|_| Error::new("document link cache is unavailable"))?;
        cache.retain(|path| paths.contains(path));
        for (idx, ((_, doc), identity)) in documents.values().zip(&identities).enumerate() {
            match identity {
                Some(id) => {
                    if let Some(entry) = cache.get(&doc.path, *id) {
                        cached_links[idx] = Some(entry);
                    } else {
                        missing.push(idx);
                    }
                }
                None => graph.incomplete = true,
            }
        }
    }
    let mut parsed_entries = Vec::new();
    let doc_list: Vec<_> = documents.iter().collect();
    for idx in missing {
        let (_, (_, doc)) = doc_list[idx];
        match docs::MarkdownLinkCache::parse(doc) {
            Ok(entry) => {
                parsed_entries.push((doc.path.clone(), entry.clone()));
                cached_links[idx] = Some(entry);
            }
            Err(_) => graph.incomplete = true,
        }
    }
    if !parsed_entries.is_empty() {
        let mut cache = app
            .link_cache
            .lock()
            .map_err(|_| Error::new("document link cache is unavailable"))?;
        for (path, entry) in parsed_entries {
            cache.insert(path, entry);
        }
    }
    for ((source, (prefix, doc)), entry) in doc_list.into_iter().zip(cached_links) {
        let Some(entry) = entry else {
            continue;
        };
        let destinations = entry.resolve(doc, prefix);
        let base = origin
            .join(source)
            .map_err(|e| Error::invalid(e.to_string()))?;
        for dest in destinations {
            let Ok(url) = base.join(&dest) else { continue };
            if url.origin() != origin.origin() {
                if source == &here && matches!(url.scheme(), "https" | "http" | "mailto") {
                    external.insert(url.to_string(), url.as_str().to_owned());
                }
                continue;
            }
            let path = url.path().trim_end_matches('/');
            if path == source {
                continue;
            }
            if path == here && source != &here {
                graph.incoming.push(Edge {
                    href: source.clone(),
                    label: doc.title(),
                });
                break;
            }
            if source != &here {
                continue;
            }
            if let Some((_, target)) = documents.get(path) {
                outgoing.insert(path.to_owned(), target.title());
            } else if let Some((owner, encoded)) = attachment_path(path) {
                if let Some((_, target)) = documents.get(owner)
                    && let Ok(rel) = percent_decode_str(encoded).decode_utf8()
                    && docs::asset(target, &rel).is_ok()
                {
                    outgoing.insert(
                        format!("{owner}/preview/{}", href_path(&rel)),
                        rel.into_owned(),
                    );
                }
            } else if let Ok(docs::Route::Sheet { project, name }) = docs::Route::parse(path)
                && sheets::find(&app.home, &project, &name).is_ok()
            {
                outgoing.insert(path.to_owned(), name);
            }
        }
    }
    let edges = |map: BTreeMap<String, String>| {
        map.into_iter()
            .map(|(href, label)| Edge { href, label })
            .collect()
    };
    graph.outgoing = edges(outgoing);
    graph.external = edges(external);
    Ok(graph)
}
