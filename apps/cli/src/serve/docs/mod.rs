mod diff;
mod listings;
mod page;
mod requests;
mod writes;

pub(super) use listings::{
    Entry, OWN_DOCS, Shelf, Sight, index, project, render_index, render_sheet, sheet,
};
pub(super) use page::{doc_file, doc_page};

use super::{App, shown};
use ag_core::docs::Scope;
use ag_core::{Home, comments, docs};
use axum::Router;
use axum::routing::{get, post};
use serde::Deserialize;
use std::sync::Arc;

pub(super) fn mount(router: Router<Arc<App>>, prefix: &str) -> Router<Arc<App>> {
    router
        .route(prefix, get(page::doc).post(writes::comment))
        .route(&format!("{prefix}/send"), post(writes::send))
        .route(&format!("{prefix}/decide"), post(writes::decide))
        .route(&format!("{prefix}/reopen"), post(writes::reopen))
        .route(&format!("{prefix}/reply"), post(writes::reply_comment))
        .route(
            &format!("{prefix}/comment/{{id}}/edit"),
            post(writes::edit_comment),
        )
        .route(
            &format!("{prefix}/comment/{{id}}/delete"),
            post(writes::delete_comment),
        )
        .route(&format!("{prefix}/question"), post(writes::answer_question))
        .route(&format!("{prefix}/diff"), get(diff::doc_diff))
        .route(&format!("{prefix}/rev"), get(diff::doc_rev))
        .route(&format!("{prefix}/files/{{*asset}}"), get(page::doc_asset))
}

#[derive(Deserialize)]
struct DocPath {
    #[serde(default)]
    project: Option<String>,
    doc: String,
}

impl DocPath {
    fn scope(&self) -> Scope<'_> {
        self.project.as_deref().map_or(Scope::User, Scope::Project)
    }

    fn back(&self) -> String {
        format!("{}/{}", self.scope().web_path(), self.doc)
    }
}

#[derive(Deserialize)]
struct DocAssetPath {
    #[serde(default)]
    project: Option<String>,
    doc: String,
    asset: String,
}

impl DocAssetPath {
    fn scope(&self) -> Scope<'_> {
        self.project.as_deref().map_or(Scope::User, Scope::Project)
    }
}

#[derive(Deserialize)]
struct DocCommentPath {
    #[serde(default)]
    project: Option<String>,
    doc: String,
    id: String,
}

impl DocCommentPath {
    fn scope(&self) -> Scope<'_> {
        self.project.as_deref().map_or(Scope::User, Scope::Project)
    }

    fn back(&self) -> String {
        format!("{}/{}", self.scope().web_path(), self.doc)
    }
}

fn loaded_of(doc: &docs::Doc, unread: &mut Vec<String>) -> comments::Loaded {
    match comments::load(&doc.comments_dir()) {
        Ok(mut loaded) => {
            unread.append(&mut loaded.unreadable);
            loaded
        }
        Err(e) => {
            unread.push(format!("comments of {}: {e}", doc.name));
            comments::Loaded::default()
        }
    }
}

fn in_store(home: &Home, unread: Vec<String>) -> Vec<String> {
    unread.iter().map(|u| shown(home, u)).collect()
}

const HREF_PATH_SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~')
    .remove(b'/');

// A file name can hold a space, `#` or `?`, so each byte outside the
// unreserved set is escaped. The slashes between folders stay.
pub(in crate::serve) fn href_path(rel: &str) -> String {
    percent_encoding::utf8_percent_encode(rel, HREF_PATH_SET).to_string()
}
