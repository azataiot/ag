use super::{DocCommentPath, DocPath, href_path};
use crate::serve::api::doc_requests::{self, Answer};
use crate::serve::{App, Shared, Viewer, blocking, fail, same_origin};
use ag_core::comments::Decision;
use ag_core::docs::Scope;
use ag_core::{ErrorKind, comments, docs};
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct NewComment {
    #[serde(default)]
    id: String,
    #[serde(default)]
    quote: String,
    #[serde(default)]
    before: String,
    #[serde(default)]
    after: String,
    #[serde(default)]
    nth: Option<u32>,
    #[serde(default)]
    section: String,
    #[serde(default)]
    intent: String,
    body: String,
}

#[derive(Deserialize)]
pub(super) struct ReplyForm {
    to: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    body: String,
}

#[derive(Deserialize)]
pub(super) struct EditForm {
    body: String,
}

#[derive(Deserialize, Default)]
struct SendForm {
    #[serde(default)]
    verdict: String,
    #[serde(default)]
    note: String,
    // The review subject of the text the page showed. A round sent on a
    // page opened before the doc changed would approve a text the owner
    // never read, so it is refused.
    #[serde(default)]
    subject: String,
}

pub(super) async fn comment(
    State(app): Shared,
    viewer: Viewer,
    Path(path): Path<DocPath>,
    headers: HeaderMap,
    Form(input): Form<NewComment>,
) -> Response {
    let back = path.back();
    blocking(move || {
        add_comment(
            &app,
            &viewer,
            path.scope(),
            &path.doc,
            &headers,
            &input,
            &back,
        )
    })
    .await
}

fn add_comment(
    app: &App,
    viewer: &Viewer,
    scope: Scope,
    name: &str,
    headers: &HeaderMap,
    input: &NewComment,
    back: &str,
) -> Response {
    if !same_origin(headers, &app.listen) {
        return fail(
            StatusCode::FORBIDDEN,
            "comments come only from this site's own pages",
        );
    }
    let found = match docs::find(&app.home, scope, name) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let id = if comments::check_id(&input.id).is_ok() {
        input.id.clone()
    } else {
        comments::new_id()
    };
    let anchor = comments::Anchor {
        ui_target: None,
        before: (!input.before.trim().is_empty()).then(|| input.before.clone()),
        after: (!input.after.trim().is_empty()).then(|| input.after.clone()),
        nth: input.nth,
        section: (!input.section.trim().is_empty()).then(|| input.section.clone()),
        intent: (!input.intent.trim().is_empty()).then(|| input.intent.clone()),
    };
    let notes = match noted(app, viewer, &input.body) {
        Ok(notes) => notes,
        Err(e) => return app.fail_error(&e),
    };
    if let Err(e) = comments::add_noted(
        &found.comments_dir(),
        &id,
        &app.author(viewer),
        &input.quote,
        &input.body,
        anchor,
        notes,
    ) {
        return app.fail(StatusCode::BAD_REQUEST, &e.to_string());
    }
    app.wrote(viewer, "comment.add", &found.comments_dir());
    Redirect::to(&format!("{back}#{id}")).into_response()
}

// The person's notes that a comment or reply written here references,
// copied into it as they are now.
fn noted(
    app: &App,
    viewer: &Viewer,
    text: &str,
) -> ag_core::Result<Vec<ag_core::notes::refs::NoteCopy>> {
    match &viewer.0 {
        Some(actor) => crate::serve::api::notes::copies(&app.home, actor, text),
        None => Ok(Vec::new()),
    }
}

pub(super) async fn reply_comment(
    State(app): Shared,
    viewer: Viewer,
    Path(path): Path<DocPath>,
    headers: HeaderMap,
    Form(input): Form<ReplyForm>,
) -> Response {
    let back = path.back();
    blocking(move || {
        handle_reply(
            &app,
            &viewer,
            path.scope(),
            &path.doc,
            &headers,
            &input,
            &back,
        )
    })
    .await
}

fn handle_reply(
    app: &App,
    viewer: &Viewer,
    scope: Scope,
    name: &str,
    headers: &HeaderMap,
    input: &ReplyForm,
    back: &str,
) -> Response {
    if !same_origin(headers, &app.listen) {
        return fail(
            StatusCode::FORBIDDEN,
            "replies come only from this site's own pages",
        );
    }
    let found = match docs::find(&app.home, scope, name) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let status = if input.status.trim().is_empty() {
        "open"
    } else {
        input.status.trim()
    };
    let body = input.body.trim();
    if body.is_empty() && status == "open" {
        let already_open = comments::load(&found.comments_dir())
            .ok()
            .and_then(|l| l.threads.into_iter().find(|t| t.id == input.to))
            .is_some_and(|t| t.status == "open");
        if already_open {
            return app.fail(StatusCode::BAD_REQUEST, "a reply needs a text");
        }
    }
    let notes = match noted(app, viewer, body) {
        Ok(notes) => notes,
        Err(e) => return app.fail_error(&e),
    };
    if let Err(e) = comments::reply_noted(
        &found.comments_dir(),
        &input.to,
        &app.author(viewer),
        None,
        status,
        body,
        notes,
    ) {
        return app.fail(StatusCode::BAD_REQUEST, &e.to_string());
    }
    app.wrote(viewer, "comment.reply", &found.comments_dir());
    Redirect::to(&format!("{back}#{}", input.to)).into_response()
}

pub(super) async fn edit_comment(
    State(app): Shared,
    viewer: Viewer,
    Path(path): Path<DocCommentPath>,
    headers: HeaderMap,
    Form(input): Form<EditForm>,
) -> Response {
    let back = path.back();
    blocking(move || handle_edit(&app, &viewer, &path, &headers, &input.body, &back)).await
}

fn handle_edit(
    app: &App,
    viewer: &Viewer,
    path: &DocCommentPath,
    headers: &HeaderMap,
    body: &str,
    back: &str,
) -> Response {
    if !same_origin(headers, &app.listen) {
        return fail(
            StatusCode::FORBIDDEN,
            "edits come only from this site's own pages",
        );
    }
    let (scope, name, id) = (path.scope(), path.doc.as_str(), path.id.as_str());
    let found = match docs::find(&app.home, scope, name) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let notes = match noted(app, viewer, body) {
        Ok(notes) => notes,
        Err(e) => return app.fail_error(&e),
    };
    if let Err(e) =
        comments::edit_noted(&found.comments_dir(), id, &app.author(viewer), body, notes)
    {
        return app.fail(StatusCode::BAD_REQUEST, &e.to_string());
    }
    app.wrote(viewer, "comment.edit", &found.comments_dir());
    Redirect::to(&format!("{back}#{id}")).into_response()
}

pub(super) async fn delete_comment(
    State(app): Shared,
    viewer: Viewer,
    Path(path): Path<DocCommentPath>,
    headers: HeaderMap,
) -> Response {
    let back = path.back();
    blocking(move || {
        handle_delete(
            &app,
            &viewer,
            path.scope(),
            &path.doc,
            &path.id,
            &headers,
            &back,
        )
    })
    .await
}

fn handle_delete(
    app: &App,
    viewer: &Viewer,
    scope: Scope,
    name: &str,
    id: &str,
    headers: &HeaderMap,
    back: &str,
) -> Response {
    if !same_origin(headers, &app.listen) {
        return fail(
            StatusCode::FORBIDDEN,
            "deletes come only from this site's own pages",
        );
    }
    let found = match docs::find(&app.home, scope, name) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    if let Err(e) = comments::delete(&found.comments_dir(), id, &app.author(viewer)) {
        return app.fail(StatusCode::BAD_REQUEST, &e.to_string());
    }
    app.wrote(viewer, "comment.delete", &found.comments_dir());
    Redirect::to(&format!("{back}#a3t_comments")).into_response()
}

pub(super) async fn answer_question(
    State(app): Shared,
    viewer: Viewer,
    Path(path): Path<DocPath>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let back = path.back();
    blocking(move || {
        handle_question(
            &app,
            &viewer,
            path.scope(),
            &path.doc,
            &headers,
            &body,
            &back,
        )
    })
    .await
}

fn handle_question(
    app: &App,
    viewer: &Viewer,
    scope: Scope,
    name: &str,
    headers: &HeaderMap,
    body: &str,
    back: &str,
) -> Response {
    if !same_origin(headers, &app.listen) {
        return fail(
            StatusCode::FORBIDDEN,
            "answers come only from this site's own pages",
        );
    }
    let found = match docs::find(&app.home, scope, name) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    let mut question = String::new();
    let mut choices = Vec::new();
    let mut custom_selected = false;
    let mut custom_text = String::new();
    let mut note = String::new();
    for (k, v) in url::form_urlencoded::parse(body.as_bytes()) {
        match k.as_ref() {
            "question" => question = v.into_owned(),
            "choices" if v.is_empty() => {
                if custom_selected {
                    return app.fail(
                        StatusCode::BAD_REQUEST,
                        "Select the custom answer only once.",
                    );
                }
                custom_selected = true;
            }
            "choices" => choices.push(v.into_owned()),
            "custom_choice" => custom_text = v.into_owned(),
            "note" => note = v.into_owned(),
            _ => {}
        }
    }
    let text = match docs::read(&found) {
        Ok(text) => text,
        Err(e) => return app.fail_error(&e),
    };
    let parsed = docs::document_questions(&text);
    let Some(block) = parsed.blocks.iter().find(|q| q.key == question) else {
        return app.fail(
            StatusCode::BAD_REQUEST,
            "This question has changed. Reload the document.",
        );
    };
    if !block.valid {
        return app.fail(
            StatusCode::BAD_REQUEST,
            "This question needs a correction by its author.",
        );
    }
    let distinct: std::collections::BTreeSet<_> = choices.iter().collect();
    let custom_choice = custom_selected.then(|| custom_text.trim());
    let count = choices.len() + usize::from(custom_selected);
    if distinct.len() != choices.len()
        || (custom_selected && block.options.is_empty())
        || (!block.multi && count > 1)
        || (block.typed && count == 0)
        || choices
            .iter()
            .any(|choice| !block.options.iter().any(|opt| &opt.label == choice))
    {
        return app.fail(
            StatusCode::BAD_REQUEST,
            "Choose a current option or write your own answer.",
        );
    }
    let loaded = match comments::load(&found.comments_dir()) {
        Ok(loaded) => loaded,
        Err(e) => return app.fail_error(&e),
    };
    let previous = loaded
        .questions
        .iter()
        .find(|answer| answer.question == question);
    if !previous.is_some_and(|a| {
        a.listed_choices() == choices
            && a.custom_choice.as_deref() == custom_choice
            && a.note == note.trim()
    }) && let Err(e) = comments::answer_question_with_custom(
        &found.comments_dir(),
        &question,
        &app.author(viewer),
        choices,
        custom_choice,
        &note,
    ) {
        return app.fail(StatusCode::BAD_REQUEST, &e.to_string());
    }
    let target = if previous.is_some() {
        format!("a3t_question-{question}")
    } else {
        docs::next_question(&parsed.blocks, &loaded.questions, Some(&question))
            .filter(|q| q.key != question)
            .map_or_else(
                || "a3t_review-questions".to_string(),
                |q| format!("a3t_question-{}", q.key),
            )
    };
    app.wrote(viewer, "question.answer", &found.comments_dir());
    Redirect::to(&format!("{back}#{target}")).into_response()
}

fn parse_send_form(body: &str) -> SendForm {
    let mut form = SendForm::default();
    for (k, v) in url::form_urlencoded::parse(body.as_bytes()) {
        match k.as_ref() {
            "verdict" => form.verdict = v.into_owned(),
            "note" => form.note = v.into_owned(),
            "subject" => form.subject = v.into_owned(),
            _ => {}
        }
    }
    form
}

#[derive(Deserialize)]
pub(super) struct ReopenForm {
    #[serde(default)]
    note: String,
    // The review subject of the text the page showed, as for a round.
    #[serde(default)]
    subject: String,
}

// The owner's Reopen on an approved doc: back to `in_discussion`, with a
// round that takes the approval back. Only a person does it, never an
// agent's session.
pub(super) async fn reopen(
    State(app): Shared,
    viewer: Viewer,
    Path(path): Path<DocPath>,
    headers: HeaderMap,
    Form(input): Form<ReopenForm>,
) -> Response {
    let back = path.back();
    blocking(move || {
        if !same_origin(&headers, &app.listen) {
            return fail(
                StatusCode::FORBIDDEN,
                "a doc is reopened only from this site's own pages",
            );
        }
        if viewer.0.as_ref().is_none_or(|actor| actor.agent.is_some()) {
            return fail(
                StatusCode::FORBIDDEN,
                "only the doc's owner reopens it, signed in as themselves",
            );
        }
        let found = match docs::find(&app.home, path.scope(), &path.doc) {
            Ok(found) => found,
            Err(e) => return app.fail_error(&e),
        };
        let subject = match docs::read(&found).map(|text| docs::review_subject(&text)) {
            Ok(subject) => subject,
            Err(e) => return app.fail_error(&e),
        };
        if !input.subject.is_empty() && input.subject != subject {
            return app.fail(
                StatusCode::CONFLICT,
                "the doc changed since this page was opened: reload it before you reopen it",
            );
        }
        match crate::serve::api::reopen_doc(
            &app,
            viewer,
            path.project.as_deref(),
            &path.doc,
            &input.note,
        ) {
            Ok(_) => Redirect::to(&format!("{back}#a3t_comments")).into_response(),
            Err(e) => app.fail_error(&e),
        }
    })
    .await
}

#[derive(Deserialize)]
pub(super) struct DecideForm {
    // The number of the request, or empty for a doc that asks for its own
    // text by its status alone.
    #[serde(default)]
    request: String,
    decision: Decision,
    #[serde(default)]
    note: String,
    // The hash of each file as the page showed it, with a space between.
    #[serde(default)]
    seen: String,
    // What the card asked, as the page named it.
    #[serde(default)]
    asked: String,
    // The file whose page the answer came from.
    #[serde(default)]
    view: String,
}

// A person's answer to an approval request, or the approval they take back.
pub(super) async fn decide(
    State(app): Shared,
    viewer: Viewer,
    Path(path): Path<DocPath>,
    headers: HeaderMap,
    Form(input): Form<DecideForm>,
) -> Response {
    blocking(move || {
        if !same_origin(&headers, &app.listen) {
            return fail(
                StatusCode::FORBIDDEN,
                "a request is answered only from this site's own pages",
            );
        }
        let request = match input.request.trim() {
            "" => None,
            id => match id.parse() {
                Ok(id) => Some(id),
                Err(_) => return fail(StatusCode::BAD_REQUEST, "that is no request number"),
            },
        };
        let answer = Answer {
            request,
            decision: input.decision,
            note: &input.note,
            seen: input.seen.split_whitespace().collect(),
            asked: &input.asked,
        };
        let project = path.project.as_deref();
        if let Err(e) = doc_requests::answer(&app, &viewer, project, &path.doc, &answer) {
            return match e.kind() {
                ErrorKind::Permission => app.fail(StatusCode::FORBIDDEN, &e.to_string()),
                _ => app.fail_error(&e),
            };
        }
        let back = path.back();
        let back = match docs::check_file_path(&input.view) {
            Ok(()) => format!("{back}/preview/{}", href_path(&input.view)),
            Err(_) => back,
        };
        Redirect::to(&back).into_response()
    })
    .await
}

pub(super) async fn send(
    State(app): Shared,
    viewer: Viewer,
    Path(path): Path<DocPath>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let back = path.back();
    let input = parse_send_form(&body);
    blocking(move || {
        send_round(
            &app,
            &viewer,
            path.scope(),
            &path.doc,
            &headers,
            &input,
            &back,
        )
    })
    .await
}

fn send_round(
    app: &App,
    viewer: &Viewer,
    scope: Scope,
    name: &str,
    headers: &HeaderMap,
    input: &SendForm,
    back: &str,
) -> Response {
    if !same_origin(headers, &app.listen) {
        return fail(
            StatusCode::FORBIDDEN,
            "a round is sent only from this site's own pages",
        );
    }
    if viewer.0.as_ref().is_none_or(|actor| actor.agent.is_some()) {
        return fail(
            StatusCode::FORBIDDEN,
            "only a person sends a review round, signed in as themselves",
        );
    }
    let found = match docs::find(&app.home, scope, name) {
        Ok(found) => found,
        Err(e) => return app.fail_error(&e),
    };
    // An approval answers a request, on the card that names it.
    if !["", comments::FEEDBACK].contains(&input.verdict.trim()) {
        return app.fail(
            StatusCode::BAD_REQUEST,
            "Send carries your comments and answers and decides nothing: reload the page to answer an approval request on it",
        );
    }
    let subject = match docs::read(&found).map(|text| docs::review_subject(&text)) {
        Ok(subject) => subject,
        Err(e) => return app.fail_error(&e),
    };
    if !input.subject.is_empty() && input.subject != subject {
        return app.fail(
            StatusCode::CONFLICT,
            "the doc changed since this page was opened: reload it and read the new text before you send",
        );
    }
    let sent = docs::blob(&found).and_then(|blob| {
        comments::send_verdict(
            &found.comments_dir(),
            &app.author(viewer),
            &blob,
            &subject,
            comments::FEEDBACK,
            &input.note,
        )
    });
    if let Err(e) = sent {
        return app.fail(StatusCode::BAD_REQUEST, &e.to_string());
    }
    app.wrote(viewer, "review.round", &found.comments_dir());
    Redirect::to(&format!("{back}#a3t_comments")).into_response()
}
