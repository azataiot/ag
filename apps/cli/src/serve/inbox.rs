// What waits for the viewer, from its three sources in one list: docs that
// await approval or an answer, approvals the viewer may decide, and mail
// that needs them. The start page, the sidebar's count and the page's title
// all read it here, so they agree. A source that cannot be read is named,
// since an empty list says that nothing waits.

use super::api::doc_requests::gone;
use super::approvals::{ApprovalRow, DocQuestion, Subject};
use super::docs::Entry;
use super::mail::Waiting;
use super::side::Mark;
use super::split::{self, Left};
use super::{App, Unindexed, Viewer, approvals, mail};
use crate::view::{self, Ago, Also};
use ag_core::search::{Catalog, Listing, Unread};
use ag_core::server::db::Approval;
use ag_core::{Error, docs};
use std::collections::{BTreeMap, BTreeSet};

// A doc with no write for longer than this folds under one line.
const STILL: i64 = 7 * 24 * 3600;
// What stops waiting within this long stands apart, at the top.
const SOON: i64 = 3600;

pub(super) const DOCS: &str = "Docs";
pub(super) const APPROVALS: &str = "Approvals";
pub(super) const MAIL: &str = "Mail";

// A source that could not be read, whole or in part, and why.
pub(super) struct Failure {
    pub(super) source: &'static str,
    pub(super) why: Vec<String>,
}

enum What {
    Doc(Entry),
    // With the name in the crew of the agent that asks.
    Approval(Approval, view::Who, Option<Box<DocQuestion>>),
    Mail(Waiting),
}

// What the viewer has to do about an item. Each item is one of these, so
// their counts add up to the whole.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Ask {
    Approval,
    Question,
    Review,
    Mail,
}

impl Ask {
    pub(super) const ALL: [Ask; 4] = [Ask::Approval, Ask::Question, Ask::Review, Ask::Mail];

    pub(super) fn word(self) -> &'static str {
        match self {
            Ask::Approval => "approval",
            Ask::Question => "question",
            Ask::Review => "review",
            Ask::Mail => "mail",
        }
    }

    pub(super) fn one(self) -> &'static str {
        match self {
            Ask::Approval => "Approval",
            Ask::Question => "Question",
            Ask::Review => "Review",
            Ask::Mail => "Mail",
        }
    }

    pub(super) fn many(self) -> &'static str {
        match self {
            Ask::Approval => "Approvals",
            Ask::Question => "Questions",
            Ask::Review => "Reviews",
            Ask::Mail => "Mail",
        }
    }
}

// One row of the start page.
pub(super) struct Need {
    pub(super) ask: Ask,
    // The name of the item in the address of the page, and that address.
    pub(super) key: String,
    pub(super) href: String,
    // The page of its own that a doc or a mail has.
    pub(super) page: Option<String>,
    pub(super) icon: &'static str,
    pub(super) subject: Subject,
    pub(super) project: String,
    pub(super) mark: Mark,
    // The rest of where it comes from.
    pub(super) from: Vec<String>,
    pub(super) when: Ago,
    // How long it still waits, when it does not wait for ever.
    pub(super) left: Option<Left>,
    // Links of their own under the row.
    pub(super) also: Vec<Also>,
}

// The start of a doc or a mail, for the pane beside the list. It is read and
// answered on its own page.
pub(super) struct Preview {
    pub(super) need: Need,
    pub(super) page: String,
    pub(super) action: &'static str,
    // The questions in it, when all of them wait.
    pub(super) questions: Vec<Question>,
    pub(super) html: String,
    pub(super) more: bool,
}

pub(super) struct Question {
    pub(super) prompt: String,
    pub(super) options: String,
}

// What the pane shows: a question to answer here, or the start of an item.
pub(super) enum Pane {
    Approval(Box<ApprovalRow>),
    Preview(Box<Preview>),
}

// How much of a text the pane shows, in letters.
const START: usize = 1200;

pub(super) fn approval_key(id: i64) -> String {
    format!("a{id}")
}

// Where an item is open beside the list.
pub(super) fn address(key: &str) -> String {
    format!("/?on={}", super::query_value(key))
}

impl Need {
    // The color of its tile: what lapses without an answer stands out.
    pub(super) fn ground(&self) -> &'static str {
        match self.ask {
            Ask::Approval => "attn",
            _ => "",
        }
    }
}

pub(super) struct Item {
    what: What,
    // Mail that only points at this item, so it has no row of its own.
    mail: Vec<Waiting>,
    // A doc that could not be read in full, so more may wait in it.
    unsure: bool,
}

#[derive(Default)]
pub(super) struct Inbox {
    // The projects that the viewer reads.
    pub(super) projects: Vec<String>,
    pub(super) items: Vec<Item>,
    pub(super) failed: Vec<Failure>,
    // The projects of which more may wait than `items` holds.
    pub(super) unsure: BTreeSet<String>,
}

impl Item {
    fn of(what: What) -> Item {
        Item {
            what,
            mail: Vec::new(),
            unsure: false,
        }
    }

    pub(super) fn key(&self) -> String {
        match &self.what {
            What::Doc(d) => d.href().trim_start_matches('/').to_string(),
            What::Approval(a, ..) => approval_key(a.id),
            What::Mail(m) => format!("m{}", m.thread),
        }
    }

    // When it last moved, with the mail that points at it.
    fn at(&self) -> i64 {
        let own = match &self.what {
            What::Doc(d) => d.at,
            What::Approval(a, ..) => a.created_at,
            What::Mail(m) => m.at,
        };
        self.mail.iter().map(|m| m.at).fold(own, i64::max)
    }

    // When it stops waiting on its own. A tag or a note question never does.
    fn expires(&self) -> Option<i64> {
        match &self.what {
            What::Approval(a, ..) if !a.kind.is_lasting() => Some(a.expires_at),
            _ => None,
        }
    }

    pub(super) fn is_soon(&self, now: i64) -> bool {
        self.expires().is_some_and(|at| at - now <= SOON)
    }

    fn project(&self) -> Option<&str> {
        match &self.what {
            What::Doc(d) => d.project.as_deref(),
            What::Approval(a, ..) => Some(a.project.as_str()).filter(|p| !p.is_empty()),
            What::Mail(m) => Some(&m.project),
        }
    }

    // A doc nobody wrote to lately. One where an agent waits for an answer,
    // or may, or that unread mail points at, stays in sight however old it is.
    pub(super) fn folds(&self, now: i64) -> bool {
        match &self.what {
            What::Doc(d) => {
                d.waiting == 0
                    && !self.unsure
                    && now - d.at > STILL
                    && !self.mail.iter().any(|m| m.unread)
            }
            _ => false,
        }
    }

    pub(super) fn need(&self, now: i64) -> Need {
        let also = self
            .mail
            .iter()
            .map(|m| Also {
                href: m.href(),
                label: format!("Mail #{} from {}: {}", m.first, m.author, m.subject),
            })
            .collect();
        let several = |n: i64| (n > 1).then(|| format!("{n} questions"));
        let named = |title: &str| Subject {
            title: title.to_string(),
            line: None,
            exact: false,
        };
        let key = self.key();
        let href = address(&key);
        match &self.what {
            What::Doc(d) => Need {
                ask: match d.waiting {
                    0 => Ask::Review,
                    _ => Ask::Question,
                },
                key,
                href,
                page: Some(d.href()),
                icon: match d.waiting {
                    0 => "doc",
                    _ => "question",
                },
                subject: named(&d.title),
                mark: Mark::of(&d.context()),
                project: d.context(),
                from: [view::kind(&d.kind).label]
                    .into_iter()
                    .chain(several(d.waiting as i64))
                    .collect(),
                when: view::ago(now, d.at),
                left: None,
                also,
            },
            What::Approval(a, name, doc) => Need {
                ask: Ask::Approval,
                key,
                href,
                page: doc.as_deref().map(DocQuestion::href),
                icon: a.kind.as_str(),
                subject: doc
                    .as_deref()
                    .map_or_else(|| Subject::of(a), DocQuestion::subject),
                mark: Mark::of(approvals::place(&a.project)),
                project: approvals::place(&a.project).to_string(),
                from: vec![format!("asked by {}", name.shown)],
                when: view::ago(now, a.created_at),
                left: self.expires().map(|at| Left::of(now, at)),
                also,
            },
            What::Mail(m) => Need {
                ask: match m.questions {
                    0 => Ask::Mail,
                    _ => Ask::Question,
                },
                key,
                href,
                page: Some(m.href()),
                icon: match m.questions {
                    0 => "mail",
                    _ => "question",
                },
                subject: named(&m.subject),
                mark: Mark::of(&m.project),
                project: m.project.clone(),
                from: [m.room.clone(), format!("from {}", m.author)]
                    .into_iter()
                    .chain(several(m.questions))
                    .chain((m.questions == 0 && m.task).then(|| "a task for you".to_string()))
                    .collect(),
                when: view::ago(now, m.at),
                left: None,
                also,
            },
        }
    }
}

// The parts of the list, in its order: what expires soon, the rest, and the
// docs that nobody wrote to lately.
pub(super) fn parts(items: &[Item], now: i64) -> [Vec<&Item>; 3] {
    let (still, rest): (Vec<&Item>, Vec<&Item>) = items.iter().partition(|i| i.folds(now));
    let (soon, rest) = rest.into_iter().partition(|i| i.is_soon(now));
    [soon, rest, still]
}

// What opens after an answer to this approval.
pub(super) fn after(app: &App, viewer: &Viewer, id: i64) -> ag_core::Result<Option<String>> {
    let inbox = find(app, viewer)?;
    let [soon, rest, _] = parts(&inbox.items, view::now());
    let keys: Vec<String> = soon.iter().chain(&rest).map(|i| i.key()).collect();
    Ok(split::after(&keys, &approval_key(id)))
}

// The item of a key in full, or none when there is nothing to show of it. An
// approval shows how it stands after it stopped waiting.
pub(super) fn pane(
    app: &App,
    viewer: &Viewer,
    inbox: &Inbox,
    key: &str,
) -> ag_core::Result<Option<Pane>> {
    if let Some(id) = key.strip_prefix('a').and_then(|id| id.parse().ok()) {
        let found = approvals::in_full(app, viewer, id)?;
        return Ok(found.map(|row| Pane::Approval(Box::new(row))));
    }
    let item = inbox.items.iter().find(|i| i.key() == key);
    Ok(item
        .and_then(|i| i.preview(app))
        .map(|p| Pane::Preview(Box::new(p))))
}

impl Item {
    fn preview(&self, app: &App) -> Option<Preview> {
        let (text, waiting) = match &self.what {
            What::Approval(..) => return None,
            What::Doc(d) => (d.text(app), d.waiting),
            What::Mail(m) => (Ok(m.body.clone()), m.questions as usize),
        };
        let need = self.need(view::now());
        let page = need.page.clone()?;
        let action = match (&self.what, need.ask) {
            (What::Doc(_), Ask::Question) => "Answer in the doc",
            (What::Doc(_), _) => "Review the doc",
            (_, Ask::Question) => "Answer in Mail",
            _ => "Open in Mail",
        };
        // The list names a doc that cannot be read, so the pane has no more
        // to say about it than its button.
        let text = text.unwrap_or_default();
        let asked = docs::document_questions(&text).blocks;
        let questions = asked
            .iter()
            .filter(|_| asked.len() == waiting)
            .map(|q| Question {
                prompt: q.prompt.clone(),
                options: q
                    .options
                    .iter()
                    .map(|o| o.label.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            })
            .collect();
        let (html, more) = docs::render_start(&text, START);
        Some(Preview {
            need,
            page,
            action,
            questions,
            html,
            more,
        })
    }
}

impl Inbox {
    // Some source could not be read, so more may wait than `items` holds.
    pub(super) fn partial(&self) -> bool {
        !self.failed.is_empty()
    }

    pub(super) fn lost(&self, source: &str) -> bool {
        self.failed.iter().any(|f| f.source == source)
    }

    pub(super) fn approvals(&self) -> usize {
        self.items
            .iter()
            .filter(|i| matches!(i.what, What::Approval(..)))
            .count()
    }

    // How many items each project has, for those that have some.
    pub(super) fn by_project(&self) -> BTreeMap<String, usize> {
        let mut found = BTreeMap::new();
        for project in self.items.iter().filter_map(Item::project) {
            *found.entry(project.to_string()).or_default() += 1;
        }
        found
    }

    // The docs that wait, and what of them is not known for sure: a doc that
    // could not be read in full may wait and not be here.
    fn read_docs(
        &mut self,
        catalog: &Catalog,
        unread: ag_core::Result<Vec<Unread>>,
        missed: Vec<(String, Unindexed)>,
        why: &mut Vec<String>,
    ) {
        if unread.is_err() {
            self.unsure_of_all();
        }
        let unsure = unsure(catalog, unread, missed, &self.projects, why);
        for folder in &unsure {
            let project = folder
                .strip_prefix("projects/")
                .and_then(|f| f.split('/').next());
            self.unsure.extend(project.map(str::to_string));
        }
        let listing = Listing::Inbox(&self.projects);
        match catalog.needs(listing) {
            Ok(rows) => {
                for row in rows {
                    let docs = match &row.project {
                        Some(p) => format!("projects/{p}/docs"),
                        None => "user/docs".to_string(),
                    };
                    let own = format!("{docs}/{}", row.name);
                    self.items.push(Item {
                        unsure: unsure.iter().any(|f| *f == own || *f == docs),
                        ..Item::of(What::Doc(Entry::of_row(row)))
                    });
                }
            }
            Err(e) => {
                self.unsure_of_all();
                why.push(e.to_string());
            }
        }
        why.dedup();
    }

    fn fail(&mut self, source: &'static str, why: Vec<String>) {
        if !why.is_empty() {
            self.failed.push(Failure { source, why });
        }
    }

    // A source that covers each project could not be read.
    fn unsure_of_all(&mut self) {
        self.unsure.extend(self.projects.iter().cloned());
    }

    // The item that is this doc of `project`, or a question about it.
    fn doc(&self, project: &str, name: &str) -> Option<usize> {
        let own = self.items.iter().position(|i| {
            matches!(&i.what, What::Doc(d)
                if d.project.as_deref() == Some(project) && d.name == name)
        });
        own.or_else(|| {
            self.items.iter().position(|i| {
                matches!(&i.what, What::Approval(_, _, Some(q))
                    if !q.request.user && q.request.project == project && q.request.doc == name)
            })
        })
    }

    // A doc that waits by its status has no row beside the question about its
    // text. One with questions of its own keeps its row for those.
    fn join_docs(&mut self) {
        let asked: BTreeSet<String> = self
            .items
            .iter()
            .filter_map(|i| match &i.what {
                What::Approval(_, _, Some(q)) if q.request.names(docs::INDEX) => {
                    Some(q.request.page())
                }
                _ => None,
            })
            .collect();
        self.items.retain(
            |i| !matches!(&i.what, What::Doc(d) if d.waiting == 0 && asked.contains(&d.href())),
        );
    }

    fn approval(&self, id: i64) -> Option<usize> {
        self.items
            .iter()
            .position(|i| matches!(&i.what, What::Approval(a, ..) if a.id == id))
    }

    // The items that a conversation only points at. It has none, and keeps
    // a row of its own, when it asks a question itself, when one of its
    // messages points at nothing here, and when a doc that asks something
    // is not here: a join would hide what it says.
    fn points_at(&self, m: &Waiting) -> Vec<usize> {
        let mut all = Vec::new();
        for message in &m.messages {
            if message.asks {
                return Vec::new();
            }
            let asked: Option<Vec<usize>> = message
                .asking
                .iter()
                .map(|name| self.doc(&m.project, name))
                .collect();
            let Some(mut found) = asked else {
                return Vec::new();
            };
            found.extend(message.docs.iter().filter_map(|n| self.doc(&m.project, n)));
            found.extend(message.approvals.iter().filter_map(|id| self.approval(*id)));
            if found.is_empty() {
                return Vec::new();
            }
            all.extend(found);
        }
        all.sort_unstable();
        all.dedup();
        all
    }
}

// The folders whose docs the catalog may not have in full, with the reasons
// in `why`.
pub(super) fn unsure(
    catalog: &Catalog,
    unread: ag_core::Result<Vec<Unread>>,
    missed: Vec<(String, Unindexed)>,
    projects: &[String],
    why: &mut Vec<String>,
) -> Vec<String> {
    let mut unsure = Vec::new();
    match unread {
        Ok(found) => {
            for u in found {
                why.push(u.why);
                unsure.push(u.folder);
            }
        }
        Err(e) => why.push(e.to_string()),
    }
    let built_at = catalog.built_at().unwrap_or(0);
    for (folder, missed) in missed {
        let here = |p: &String| projects.contains(p);
        if missed.at >= built_at && missed.project.as_ref().is_none_or(here) {
            why.push(missed.why);
            unsure.push(folder);
        }
    }
    unsure
}

// Everything that waits for the viewer in the projects they read. What
// expires comes first, the soonest at the top, then the newest activity.
//
// What waits may pass from one source to another, as a mail's question that
// becomes a doc to approve. So the sources are read in one state: nothing
// here writes mail, approvals or access while the database is held, and the
// catalog keeps the state of its first read, which comes in that time.
pub(super) fn find(app: &App, viewer: &Viewer) -> ag_core::Result<Inbox> {
    let Some(by) = &viewer.0 else {
        return Err(Error::permission("this request needs a token"));
    };
    let missed = app.missed();
    let catalog = Catalog::open(&app.home);
    let gone = gone(&app.home, &app.server);
    let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
    let reach = db.reach(by)?;
    let mut inbox = Inbox {
        projects: reach.readable(docs::projects(&app.home)?),
        ..Inbox::default()
    };
    let unread = catalog.as_ref().map_or(Ok(Vec::new()), |c| {
        c.unread(Listing::Inbox(&inbox.projects))
    });
    let decide = gone.and_then(|gone| {
        let found = approvals::to_decide(&db, &reach, by, &gone)?;
        let named = found
            .into_iter()
            .map(|a| (approvals::asker(&db, &a), DocQuestion::of(&db, &a), a));
        let mut named: Vec<_> = named.collect();
        view::tell_apart(named.iter_mut().map(|(name, ..)| name));
        Ok((named, gone))
    });
    let (found, no_mail) = mail::waiting(&db, &app.home, catalog.as_ref().ok(), by);
    // Every other request waits for the database, so the rest does without.
    drop(db);
    let mut why = Vec::new();
    match docs::unservable_projects(&app.home) {
        Ok(names) => why.extend(names.iter().filter(|p| reach.reads(p)).map(|p| {
            format!(
                "project {p:?}: a project name with characters other than letters, digits, `.`, `_` and `-` has no page"
            )
        })),
        Err(e) => why.push(e.to_string()),
    }
    match (&catalog, unread) {
        (Ok(catalog), unread) => inbox.read_docs(catalog, unread, missed, &mut why),
        (Err(e), _) => {
            inbox.unsure_of_all();
            why.push(e.to_string());
        }
    }
    inbox.fail(DOCS, why);
    match decide {
        Ok((found, gone)) => {
            // The index can still have a doc that is gone.
            let gone: BTreeSet<String> = gone.into_values().collect();
            inbox
                .items
                .retain(|i| !matches!(&i.what, What::Doc(d) if gone.contains(&d.href())));
            inbox
                .items
                .extend(found.into_iter().map(|(name, mut doc, a)| {
                    if let Some(doc) = &mut doc {
                        doc.read_title(app);
                    }
                    Item::of(What::Approval(a, name, doc.map(Box::new)))
                }));
            inbox.join_docs();
        }
        Err(e) => {
            inbox.unsure_of_all();
            inbox.fail(APPROVALS, vec![e.to_string()]);
        }
    }
    let mut why = Vec::new();
    for (project, reason) in no_mail {
        match project {
            Some(project) => drop(inbox.unsure.insert(project)),
            None => inbox.unsure_of_all(),
        }
        why.push(reason);
    }
    inbox.fail(MAIL, why);
    let mut own = Vec::new();
    for m in found {
        let at = inbox.points_at(&m);
        if at.is_empty() {
            own.push(Item::of(What::Mail(m)));
            continue;
        }
        for i in at {
            inbox.items[i].mail.push(m.clone());
        }
    }
    inbox.items.extend(own);
    inbox
        .items
        .sort_by_key(|i| (i.expires().unwrap_or(i64::MAX), std::cmp::Reverse(i.at())));
    Ok(inbox)
}
