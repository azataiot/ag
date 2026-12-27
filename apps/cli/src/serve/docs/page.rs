use super::requests::{self, Asks};
use super::{DocAssetPath, DocPath, href_path, in_store, loaded_of};
use crate::serve::inspector::FilePreview;
use crate::serve::pages::{MERMAID, PIERRE, content_type};
use crate::serve::{App, Shared, Viewer, blocking, home_crumb, project_crumb, render};
use crate::view::{self, Ago, Crumb, Layout, MetaField, RoundView, ThreadView};
use ag_core::docs::Scope;
use ag_core::{comments, diff, docs, provenance};
use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

pub(super) async fn doc(State(app): Shared, viewer: Viewer, Path(path): Path<DocPath>) -> Response {
    blocking(move || doc_page(&app, &viewer, path.scope(), &path.doc, None)).await
}

#[derive(Deserialize)]
pub(super) struct AssetQuery {
    // The hash of the bytes that the page means. A picture is read after its
    // page, so it could be another one by then.
    sha: Option<String>,
}

pub(super) async fn doc_asset(
    State(app): Shared,
    Path(path): Path<DocAssetPath>,
    Query(query): Query<AssetQuery>,
) -> Response {
    blocking(move || match &query.sha {
        Some(sha) => file_as_shown(&app, path.scope(), &path.doc, &path.asset, sha),
        None => doc_file(&app, &app.home, path.scope(), &path.doc, &path.asset),
    })
    .await
}

fn file_as_shown(app: &App, scope: Scope, name: &str, asset: &str, sha: &str) -> Response {
    let read = docs::find(&app.home, scope, name)
        .and_then(|doc| docs::asset(&doc, asset))
        .and_then(|path| std::fs::read(&path).map_err(|e| ag_core::Error::io(&path, e)));
    match read {
        Ok(bytes) if docs::bytes_hash(&bytes) == sha => {
            file_response(asset, bytes.len() as u64, axum::body::Body::from(bytes))
        }
        Ok(_) => app.fail(
            StatusCode::CONFLICT,
            "this file changed since its page was opened: reload the page",
        ),
        Err(e) => app.fail_error(&e),
    }
}

// Every file of a doc folder runs in a sandbox, so its scripts never reach
// the origin of the web view. An SVG can carry a script too. An HTML view
// may run its own scripts there. Any other file is a download. An old
// store's doc files go the same way, from that store.
pub(in crate::serve) fn doc_file(
    app: &App,
    home: &ag_core::Home,
    scope: Scope,
    name: &str,
    asset: &str,
) -> Response {
    let (len, body) = match docs::find(home, scope, name)
        .and_then(|doc| docs::asset(&doc, asset))
        .and_then(|path| crate::serve::stream_file(&path))
    {
        Ok(file) => file,
        Err(e) => return app.fail_error(&e),
    };
    file_response(asset, len, body)
}

fn file_response(asset: &str, len: u64, body: axum::body::Body) -> Response {
    use axum::http::header;
    let kind = content_type(asset);
    let csp = if kind.starts_with("text/html") {
        "sandbox allow-scripts allow-forms allow-popups"
    } else {
        "sandbox"
    };
    let mut response = (
        [
            (header::CONTENT_TYPE, kind.to_string()),
            (header::CONTENT_LENGTH, len.to_string()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
            (header::CONTENT_SECURITY_POLICY, csp.to_string()),
        ],
        body,
    )
        .into_response();
    if !kind.starts_with("text/html") && !docs::is_image(asset) {
        response.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            axum::http::HeaderValue::from_static("attachment"),
        );
    }
    response
}

struct RevisionLink {
    commit: String,
    short: String,
    when: Ago,
}

struct FileLink {
    name: String,
    href: String,
}

struct DataLink {
    name: String,
    href: Option<String>,
}

struct ProjectLink {
    name: String,
    known: bool,
}

#[derive(Template)]
#[template(path = "doc.html")]
struct DocPage {
    finished: bool,
    // The approvals that agents ask for: with none, the page offers none.
    asks: Asks,
    layout: Layout,
    title: String,
    kind: view::Kind,
    status: Option<view::Badge>,
    work: Option<view::Badge>,
    tags: Vec<view::TagChip>,
    when: Option<Ago>,
    imported_from: Option<String>,
    sent: bool,
    // A decision waits for an agent to read it: no other one can be sent.
    deciding: bool,
    doc_url: String,
    decide_url: String,
    send_url: String,
    // The comments and answers a plain Send would carry.
    pending: usize,
    // The owner takes an approval back: shown on an approved doc, posts to
    // `reopen_url`.
    reopen: bool,
    // The doc was edited after the owner approved it.
    stale: bool,
    reopen_title: &'static str,
    reopen_url: String,
    reply_url: String,
    question_url: String,
    ui_queue: bool,
    diff_url: String,
    rev_url: String,
    blob: String,
    // The text the page shows, which a round sent from it approves.
    subject: String,
    projects: Vec<ProjectLink>,
    meta_fields: Vec<MetaField>,
    handoff: Option<view::Handoff>,
    open: usize,
    unanswered_questions: usize,
    first_question: Option<String>,
    has_questions: bool,
    headings: Vec<docs::Heading>,
    preview: Option<FilePreview>,
    revisions: Vec<RevisionLink>,
    rounds: Vec<RoundView>,
    latest_diff_blob: String,
    latest_diff_round: usize,
    diff_added: usize,
    diff_removed: usize,
    html: String,
    has_heading: bool,
    has_mermaid: bool,
    mermaid: &'static str,
    pierre: Option<&'static str>,
    inspector_script_href: &'static str,
    doc_script_href: &'static str,
    threads: Vec<ThreadView>,
    files: Vec<FileLink>,
    datasets: Vec<DataLink>,
    comment_id: String,
    unread: Vec<String>,
}

pub(in crate::serve) fn doc_page(
    app: &App,
    viewer: &Viewer,
    scope: Scope,
    name: &str,
    asset: Option<&str>,
) -> Response {
    let author = app.author(viewer);
    let found = match docs::find(&app.home, scope, name) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let preview = match asset
        .map(|rel| FilePreview::read(&found, rel, &scope))
        .transpose()
    {
        Ok(preview) => preview,
        Err(e) => return app.fail_error(&e),
    };
    let text = match docs::read(&found) {
        Ok(text) => text,
        Err(e) => return app.fail(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let now = view::now();
    let mut unread = Vec::new();
    let loaded = loaded_of(&found, &mut unread);
    let sent = ag_core::review::is_sent(&found, &loaded);
    let deciding = ag_core::review::is_deciding(&found, &loaded);
    let subject = docs::review_subject(&text);
    let stale = ag_core::review::approval_is_stale(&found, &loaded);
    let open = loaded.threads.iter().filter(|t| t.is_open()).count();
    let pending = if sent {
        comments::unsent(&loaded)
    } else {
        open + comments::unsent_answers(&loaded)
    };
    let mut threads = loaded.threads.clone();
    threads.sort_by_key(|t| !t.is_open());
    let title = found.title();
    let doc_url = format!("{}/{}", scope.web_path(), found.name);
    let send_url = format!("{doc_url}/send");
    let decide_url = format!("{doc_url}/decide");
    let reopen_url = format!("{doc_url}/reopen");
    let reply_url = format!("{doc_url}/reply");
    let question_url = format!("{doc_url}/question");
    let diff_url = format!("{doc_url}/diff");
    let rev_url = format!("{doc_url}/rev");
    let blob = docs::blob(&found).unwrap_or_default();

    // A user doc names its projects. A name with no project folder stays
    // plain text, so the page never links to a project that does not exist.
    let (crumbs, projects) = match scope {
        Scope::Project(p) => (
            vec![home_crumb(), project_crumb(p), Crumb::here(&title)],
            Vec::new(),
        ),
        Scope::User => {
            let known = docs::projects(&app.home).unwrap_or_else(|e| {
                unread.push(format!("the project list: {e}"));
                Vec::new()
            });
            let links = docs::linked_projects(&found)
                .into_iter()
                .map(|p| ProjectLink {
                    known: known.contains(&p),
                    name: p,
                })
                .collect();
            (
                vec![
                    home_crumb(),
                    Crumb::link(super::listings::OWN_DOCS, "/#yours".to_string()),
                    Crumb::here(&title),
                ],
                links,
            )
        }
    };

    let rendered = docs::render_rich(&text, &scope.web_path(), &found);
    let unanswered_questions = rendered
        .questions
        .iter()
        .filter(|q| !loaded.questions.iter().any(|a| a.question == q.key))
        .count();
    let html = docs::render_questions_into_html(
        &rendered.html,
        &rendered.questions,
        &loaded.questions,
        &question_url,
    );

    let rounds: Vec<RoundView> = loaded
        .rounds
        .iter()
        .enumerate()
        .map(|(idx, r)| view::round_view(now, idx + 1, r))
        .collect();

    let mut latest_diff_blob = String::new();
    let mut latest_diff_round = 0;
    let mut diff_added = 0;
    let mut diff_removed = 0;
    if let Some(prev) = rounds
        .iter()
        .rev()
        .find(|r| !r.blob.is_empty() && r.blob != blob)
        && let Ok(old_text) = docs::read_blob(&app.home, &prev.blob)
    {
        let stats = diff::stats(&old_text, &text);
        if stats.changed() {
            latest_diff_blob = prev.blob.clone();
            latest_diff_round = prev.number;
            diff_added = stats.added;
            diff_removed = stats.removed;
        }
    }

    let mut meta_fields: Vec<MetaField> = view::path_row(&app.home.root, &found.path)
        .into_iter()
        .collect();
    let handoff = match provenance::latest(&found.provenance_dir()) {
        Ok(records) => {
            unread.extend(records.unreadable);
            records.latest.map(|record| {
                let on_disk = docs::blob(&found).unwrap_or_default();
                view::handoff(&record, &on_disk)
            })
        }
        Err(e) => {
            unread.push(format!("the hand-off records: {e}"));
            None
        }
    };
    if let Some(h) = &handoff {
        meta_fields.extend(h.rows());
    }
    let revisions = match ag_core::search::history(&app.home, &found) {
        Ok(history) => {
            meta_fields.extend(view::history_rows(
                &history,
                found.meta.contains_key("imported_from"),
            ));
            history
                .commits
                .into_iter()
                .map(|(commit, at)| RevisionLink {
                    short: commit.chars().take(8).collect(),
                    commit,
                    when: view::ago(now, at),
                })
                .collect()
        }
        Err(e) => {
            unread.push(format!("the history of the doc: {e}"));
            Vec::new()
        }
    };
    meta_fields.extend(found.meta.iter().map(|(k, v)| MetaField::new(k, v.clone())));

    let files = docs::files(&found)
        .unwrap_or_else(|e| {
            unread.push(format!("the files of the doc: {e}"));
            Vec::new()
        })
        .into_iter()
        .map(|rel| FileLink {
            href: format!("{doc_url}/preview/{}", href_path(&rel)),
            name: rel,
        })
        .collect();
    // Datasets belong to a project, so a user doc names them as plain text.
    let datasets = docs::datasets(&found)
        .into_iter()
        .map(|name| DataLink {
            href: match scope {
                Scope::Project(p) => Some(format!("/p/{p}#data-{name}")),
                Scope::User => None,
            },
            name,
        })
        .collect();

    let meta = |key: &str| found.meta.get(key).map(String::as_str).unwrap_or("");
    let ui_queue = matches!(scope, Scope::User) && ag_core::ui_feedback::is_queue(&found);
    let asks = requests::of_page(
        app,
        viewer,
        &requests::Page {
            scope,
            doc: &found,
            loaded: &loaded,
            subject: &subject,
            text: &text,
            html: &rendered.html,
            preview: preview.as_ref(),
            waits: !ui_queue && !deciding && docs::same_value(meta("status"), "awaiting_approval"),
        },
    );
    let asks = match asks {
        Ok(asks) => asks,
        Err(e) => return app.fail_error(&e),
    };
    let (stored_project, stored_name) = docs::stored_names(&app.home, &found);
    let prompt = view::doc_prompt(&title, stored_project.as_deref(), &stored_name);
    let page_title = preview
        .as_ref()
        .map_or_else(|| title.clone(), |file| format!("{} · {title}", file.path));
    let file_html = preview.as_ref().and_then(|f| f.html.as_deref());
    let has_mermaid = [Some(html.as_str()), file_html]
        .into_iter()
        .flatten()
        .any(|html| html.contains("language-mermaid"));
    render(DocPage {
        finished: found.is_finished(),
        asks,
        layout: Layout::new(&page_title, crumbs).with_agent_prompt(prompt),
        kind: view::kind(meta("type")),
        status: view::doc_badge(meta("status")),
        work: view::work_badge(meta("work")),
        tags: app.tag_look().chips(&ag_core::tags::doc_tags(&text)),
        when: Some(view::ago(now, app.changed_at(&found, &mut unread))),
        sent,
        deciding,
        doc_url,
        decide_url,
        send_url,
        pending,
        stale,
        reopen: !ui_queue
            && (docs::same_value(meta("status"), "approved")
                || ag_core::review::approval_stands(&loaded)),
        reopen_title: if docs::same_value(meta("status"), "approved") {
            "Take your approval back and move the doc to in_discussion"
        } else {
            "Take your approval back"
        },
        reopen_url,
        reply_url,
        question_url,
        ui_queue,
        diff_url,
        rev_url,
        blob,
        subject,
        imported_from: found
            .meta
            .get("imported_from")
            .and_then(|from| from.split_once(':'))
            .map(|(tool, _)| tool.to_string()),
        projects,
        meta_fields,
        handoff,
        open,
        unanswered_questions,
        first_question: docs::next_question(&rendered.questions, &loaded.questions, None)
            .map(|q| q.key.clone()),
        has_questions: !rendered.questions.is_empty(),
        preview,
        revisions,
        headings: rendered.headings,
        rounds,
        latest_diff_blob,
        latest_diff_round,
        diff_added,
        diff_removed,
        has_heading: html.trim_start().starts_with("<h1"),
        has_mermaid,
        mermaid: MERMAID,
        pierre: html
            .contains(" data-pierre-patch><div class=\"code-head\">")
            .then_some(PIERRE),
        inspector_script_href: &crate::assets::INSPECTOR_JS.href,
        doc_script_href: &crate::assets::DOC_JS.href,
        html,
        threads: threads
            .iter()
            .map(|t| view::thread_view(now, &author, t))
            .collect(),
        files,
        datasets,
        comment_id: comments::new_id(),
        unread: in_store(&app.home, unread),
        title,
    })
}
