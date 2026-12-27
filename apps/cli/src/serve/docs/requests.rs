// The approval requests of a doc as its page shows them: a card for each open
// one, the way to it from the header, and how each file stands. A card holds
// the hash of each file as this page read it, and the yes counts for those
// bytes alone.

use super::href_path;
use crate::serve::api::approvals::{may_see, with_db};
use crate::serve::api::doc_requests::{GONE, question_of, text_label};
use crate::serve::inspector::FilePreview;
use crate::serve::{App, Viewer, approvals};
use crate::view::{self, Ago, Who};
use ag_core::comments::Loaded;
use ag_core::docs::{self, Doc, HiddenLine, INDEX, Scope};
use ag_core::review::{self, FileState};
use ag_core::server::db::{ApprovalFilter, ApprovalKind, DocRequest, Level};
use ag_core::{ErrorKind, Result};
use std::collections::{BTreeMap, HashSet};

pub(super) struct Card {
    // The number of the request, or "text" for a doc that asks for its own
    // text by its status alone.
    pub(super) key: String,
    // The number in the form, empty for the status.
    pub(super) request: String,
    // What it asks, as `question_of` names it.
    pub(super) asked: String,
    pub(super) label: String,
    pub(super) question: String,
    pub(super) asked_by: Option<Who>,
    pub(super) when: Option<Ago>,
    pub(super) why: String,
    pub(super) files: Vec<CardFile>,
    // Why no Approve can be given here.
    pub(super) blocked: Option<String>,
    pub(super) may_answer: bool,
    // Who answers it, for a viewer who may not.
    pub(super) decider: String,
    // The page that the answer comes back to, when that is a file's.
    pub(super) view: String,
}

pub(super) struct CardFile {
    pub(super) path: String,
    pub(super) name: String,
    pub(super) href: String,
    pub(super) sha: String,
    pub(super) changed: bool,
    // The lines that a yes covers and the page does not show.
    pub(super) hidden: Vec<HiddenLine>,
    // The address of the bytes of an image. Only the browser can tell that it
    // draws them, so a card with one has no Approve before its script asked.
    pub(super) picture: Option<String>,
}

impl Card {
    pub(super) fn seen(&self) -> String {
        let shas: Vec<&str> = self.files.iter().map(|f| f.sha.as_str()).collect();
        shas.join(" ")
    }

    pub(super) fn may_approve(&self) -> bool {
        self.may_answer && self.blocked.is_none()
    }

    pub(super) fn has_picture(&self) -> bool {
        self.files.iter().any(|f| f.picture.is_some())
    }
}

// What the header and the bar of a phone offer for one request.
pub(super) struct Way {
    pub(super) label: String,
    pub(super) href: String,
}

// How a file stands, as a mark beside its name.
pub(super) struct Mark {
    pub(super) class: &'static str,
    pub(super) word: &'static str,
}

impl Mark {
    fn of(state: FileState) -> Option<Mark> {
        let class = match state {
            FileState::Undecided => return None,
            FileState::Approved => "ok",
            FileState::Edited => "attn",
            FileState::SentBack | FileState::Withdrawn => "no",
        };
        Some(Mark {
            class,
            word: state.as_str(),
        })
    }
}

// The approval of a file that its page can take back.
pub(super) struct TakeBack {
    pub(super) request: i64,
    // Every file that the same yes covers.
    pub(super) files: String,
}

#[derive(Default)]
pub(super) struct Asks {
    // The cards of this page.
    pub(super) cards: Vec<Card>,
    // The open requests that this viewer may answer, on this page or not.
    pub(super) ways: Vec<Way>,
    // The open requests, each with what it asks, so a page can tell that one
    // came or changed.
    pub(super) open: String,
    pub(super) marks: BTreeMap<String, Mark>,
    pub(super) take_back: Option<TakeBack>,
    // Linked docs with a request of their own: title and address.
    pub(super) also: Vec<(String, String)>,
}

impl Asks {
    // The one request that this page answers from its header: every file it
    // names is the text on this page.
    pub(super) fn direct(&self) -> Option<&Card> {
        match (&self.ways[..], &self.cards[..]) {
            ([_], cards) => cards.iter().find(|c| {
                c.may_approve()
                    && c.files.len() == 1
                    && c.files[0].path == if c.view.is_empty() { INDEX } else { &c.view }
            }),
            _ => None,
        }
    }

    pub(super) fn mark(&self, path: &str) -> Option<&Mark> {
        self.marks.get(path)
    }
}

pub(super) struct Page<'a> {
    pub(super) scope: Scope<'a>,
    pub(super) doc: &'a Doc,
    pub(super) loaded: &'a Loaded,
    // The hash of the doc's text that this page shows.
    pub(super) subject: &'a str,
    // That text, and its body as the page renders it, before its questions.
    pub(super) text: &'a str,
    pub(super) html: &'a str,
    pub(super) preview: Option<&'a FilePreview>,
    // Whether the status alone asks for the doc's text, when no request does.
    pub(super) waits: bool,
}

struct Found {
    request: DocRequest,
    asker: Who,
    may_answer: bool,
}

// The open requests of a doc, as `Asks::open` holds them.
pub(super) fn open_now(
    app: &App,
    viewer: &Viewer,
    scope: Scope,
    doc: &Doc,
    loaded: &Loaded,
) -> Result<String> {
    let found = with_db(app, |db| {
        let mut open = Vec::new();
        for request in db.doc_requests(project_of(scope), &doc.name)? {
            if request.is_open() && may_see(db, viewer.0.as_ref(), &db.approval(request.id)?) {
                open.push(request);
            }
        }
        Ok(open)
    })?;
    Ok(named(doc, loaded, found.iter()))
}

fn named<'a>(doc: &Doc, loaded: &Loaded, open: impl Iterator<Item = &'a DocRequest>) -> String {
    let all: Vec<String> = open
        .map(|r| format!("{}:{}", r.id, question_of(loaded, doc, Some(r))))
        .collect();
    all.join(" ")
}

fn project_of(scope: Scope<'_>) -> Option<&str> {
    match scope {
        Scope::Project(project) => Some(project),
        Scope::User => None,
    }
}

pub(super) fn of_page(app: &App, viewer: &Viewer, page: &Page) -> Result<Asks> {
    let project = project_of(page.scope);
    let doc_url = format!("{}/{}", page.scope.web_path(), page.doc.name);
    let by = viewer.0.as_ref();
    let person = by.is_some_and(|actor| actor.agent.is_none());
    let writes = person
        && match project {
            Some(project) => app.reach(viewer)?.can(project, Level::Write),
            None => true,
        };
    let mut asks = Asks::default();
    let shown_file = page.preview.map(|f| f.path.as_str());

    // An approval that this page can take back, or whose end is not written.
    let decided = |request: &DocRequest| {
        request.outcome() == "approved"
            && shown_file.is_some_and(|path| review::answered_by(page.loaded, path, request))
    };
    // A question that this viewer does not see still asks for the text, so
    // the status asks for nothing more.
    let (found, text_asked, back) = with_db(app, |db| {
        let (mut found, mut text_asked, mut back) = (Vec::new(), false, None);
        for request in db.doc_requests(project, &page.doc.name)? {
            let may_answer = by.is_some_and(|by| db.check_may_answer(by, request.id).is_ok());
            if !request.is_open() {
                if may_answer && decided(&request) {
                    back = Some(request);
                }
                continue;
            }
            text_asked |= request.names(INDEX);
            let approval = db.approval(request.id)?;
            if may_see(db, by, &approval) {
                found.push(Found {
                    asker: approvals::asker(db, &approval),
                    may_answer,
                    request,
                });
            }
        }
        Ok((found, text_asked, back))
    })?;

    for path in review::decided_files(page.loaded) {
        let state = review::file_state(page.doc, page.loaded, &path);
        if let Some(mark) = Mark::of(state) {
            asks.marks.insert(path, mark);
        }
    }
    asks.take_back = back.map(|request| TakeBack {
        request: request.id,
        files: request
            .files
            .iter()
            .map(|f| f.path.as_str())
            .filter(|p| review::answered_by(page.loaded, p, &request))
            .collect::<Vec<_>>()
            .join(", "),
    });

    asks.open = named(page.doc, page.loaded, found.iter().map(|f| &f.request));
    let mut add = |card: Card| {
        let here = shown_file.is_none_or(|path| card.files.iter().any(|f| f.path == path));
        if card.may_answer {
            let on = if here { "" } else { doc_url.as_str() };
            asks.ways.push(Way {
                label: card.label.clone(),
                href: format!("{on}#a3t_request-{}", card.key),
            });
        }
        if here {
            asks.cards.push(card);
        }
    };
    let view = shown_file.unwrap_or("").to_string();
    if page.waits && !text_asked {
        let label = text_label(page.doc);
        add(Card {
            key: "text".to_string(),
            request: String::new(),
            asked: question_of(page.loaded, page.doc, None),
            question: format!("Do you approve this {label}?"),
            label: label.to_string(),
            asked_by: None,
            when: None,
            why: String::new(),
            files: vec![text_of(page, &doc_url, false)],
            blocked: None,
            may_answer: writes,
            decider: decider(project),
            view: view.clone(),
        });
    }
    let now = view::now();
    for Found {
        request,
        asker,
        may_answer,
    } in found
    {
        let (files, blocked) = files_of(page, &doc_url, &request)?;
        add(Card {
            key: request.id.to_string(),
            request: request.id.to_string(),
            asked: question_of(page.loaded, page.doc, Some(&request)),
            question: request.question(),
            asked_by: Some(asker),
            when: Some(view::ago(now, request.created_at)),
            files,
            blocked,
            may_answer,
            decider: match request.user {
                true => request.person,
                false => decider(project),
            },
            label: request.label,
            why: request.why,
            view: view.clone(),
        });
    }
    asks.also = also_waits(app, viewer, page, &doc_url)?;
    Ok(asks)
}

fn decider(project: Option<&str>) -> String {
    match project {
        Some(project) => format!("anyone who writes in {project}"),
        None => "a person".to_string(),
    }
}

fn text_of(page: &Page, doc_url: &str, changed: bool) -> CardFile {
    CardFile {
        path: INDEX.to_string(),
        name: page.doc.title(),
        href: doc_url.to_string(),
        sha: page.subject.to_string(),
        changed,
        hidden: docs::hidden_in_doc(page.text, page.html, &page.loaded.questions),
        picture: None,
    }
}

fn files_of(
    page: &Page,
    doc_url: &str,
    request: &DocRequest,
) -> Result<(Vec<CardFile>, Option<String>)> {
    let mut blocked = None;
    let mut files = Vec::new();
    for file in &request.files {
        if file.path == INDEX {
            files.push(text_of(page, doc_url, file.asked != page.subject));
            continue;
        }
        let read;
        let shown = match page.preview.filter(|f| f.path == file.path) {
            Some(shown) => Some(shown),
            None => match FilePreview::read(page.doc, &file.path, &page.scope) {
                Ok(found) => {
                    read = found;
                    Some(&read)
                }
                Err(e) if e.kind() == ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            },
        };
        match shown {
            None => {
                blocked = Some(format!(
                    "{} is not in this doc any more, so you can only send it back.",
                    file.path
                ));
            }
            Some(shown) => blocked = shown.no_approval().or(blocked),
        }
        let sha = match shown {
            None => GONE.to_string(),
            Some(shown) => match &shown.sha {
                Some(sha) => sha.clone(),
                None => docs::file_hash(page.doc, &file.path)?,
            },
        };
        files.push(CardFile {
            name: file.path.clone(),
            href: format!("{doc_url}/preview/{}", href_path(&file.path)),
            changed: sha != file.asked,
            hidden: shown.map_or_else(Vec::new, |shown| shown.hidden.clone()),
            picture: shown
                .filter(|shown| shown.image)
                .map(|shown| format!("{}?sha={sha}", shown.download)),
            path: file.path.clone(),
            sha,
        });
    }
    Ok((files, blocked))
}

// The docs that this one links to and that have an open request of their own.
fn also_waits(
    app: &App,
    viewer: &Viewer,
    page: &Page,
    doc_url: &str,
) -> Result<Vec<(String, String)>> {
    let reach = app.reach(viewer)?;
    let mut others: Vec<DocRequest> = with_db(app, |db| {
        let mut others = Vec::new();
        for approval in db.approvals(None, ApprovalFilter::Open)? {
            if approval.kind == ApprovalKind::Doc
                && reach.reads_queue(&approval.project)
                && may_see(db, viewer.0.as_ref(), &approval)
            {
                others.push(db.doc_request(approval.id)?);
            }
        }
        Ok(others)
    })?;
    others.retain(|r| r.is_open() && r.page() != doc_url);
    others.sort_by_key(DocRequest::page);
    others.dedup_by_key(|r| r.page());
    if others.is_empty() {
        return Ok(Vec::new());
    }
    let links = linked(page.doc, &page.scope, doc_url);
    Ok(others
        .iter()
        .filter(|r| {
            let own = r.page();
            links
                .iter()
                .any(|l| *l == own || l.starts_with(&format!("{own}/")))
        })
        .filter_map(|r| {
            let title = match docs::find(&app.home, r.scope(), &r.doc) {
                Ok(doc) => doc.title(),
                Err(e) if e.kind() == ErrorKind::NotFound => return None,
                Err(_) => r.doc.clone(),
            };
            Some((title, format!("{}#a3t_requests", r.page())))
        })
        .collect())
}

fn linked(doc: &Doc, scope: &Scope, doc_url: &str) -> HashSet<String> {
    let base = url::Url::parse(&format!("http://localhost{doc_url}"));
    let links = docs::MarkdownLinkCache::parse(doc).map(|l| l.resolve(doc, &scope.web_path()));
    let (Ok(base), Ok(links)) = (base, links) else {
        return HashSet::new();
    };
    links
        .iter()
        .filter_map(|link| base.join(link).ok())
        .filter(|url| url.origin() == base.origin())
        .map(|url| url.path().trim_end_matches('/').to_string())
        .collect()
}
