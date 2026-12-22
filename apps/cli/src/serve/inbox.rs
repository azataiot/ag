// What waits for the viewer, from its three sources in one list: docs that
// await approval or an answer, approvals the viewer may decide, and mail
// that needs them. The start page, the sidebar's count and the page's title
// all read it here, so they agree. A source that cannot be read is named,
// since an empty list says that nothing waits.

use super::docs::{DocLists, Entry, Window};
use super::mail::Waiting;
use super::{App, Unindexed, Viewer, approvals, mail};
use crate::view::{self, Also, Kind, Row, TagLook};
use ag_core::search::{Catalog, Listing, Unread};
use ag_core::server::db::Approval;
use ag_core::{Error, docs};

// A doc with no write for longer than this folds under one line.
const STILL: i64 = 7 * 24 * 3600;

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
    Approval(Approval),
    Mail(Waiting),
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
    // The projects that the viewer reads, and the doc lists over them.
    pub(super) projects: Vec<String>,
    pub(super) lists: Option<DocLists>,
    pub(super) items: Vec<Item>,
    pub(super) failed: Vec<Failure>,
}

impl Item {
    fn of(what: What) -> Item {
        Item {
            what,
            mail: Vec::new(),
            unsure: false,
        }
    }

    // When it last moved, with the mail that points at it.
    fn at(&self) -> i64 {
        let own = match &self.what {
            What::Doc(d) => d.at,
            What::Approval(a) => a.created_at,
            What::Mail(m) => m.at,
        };
        self.mail.iter().map(|m| m.at).fold(own, i64::max)
    }

    // When it stops waiting on its own. A tag or a note question never does.
    fn expires(&self) -> Option<i64> {
        match &self.what {
            What::Approval(a) if !a.kind.is_lasting() => Some(a.expires_at),
            _ => None,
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

    pub(super) fn row(&self, now: i64, look: &TagLook) -> Row {
        let mut row = match &self.what {
            What::Doc(d) => d.row(now, Some(d.context()), true, look),
            What::Approval(a) => approval_row(now, a, self.expires()),
            What::Mail(m) => mail_row(now, m),
        };
        row.also = self
            .mail
            .iter()
            .map(|m| Also {
                href: m.href(),
                label: format!("Mail #{} from {}: {}", m.first, m.author, m.subject),
            })
            .collect();
        row
    }
}

fn waiting_kind(letter: &str, label: &str, class: &'static str) -> Kind {
    Kind {
        letter: letter.to_string(),
        label: label.to_string(),
        class,
    }
}

fn approval_row(now: i64, a: &Approval, expires: Option<i64>) -> Row {
    let reason = match expires {
        Some(at) => format!("asks for your yes, expires in {}", left(at - now)),
        None => "asks for your yes".to_string(),
    };
    Row {
        kind: waiting_kind("A", "approval", "k3"),
        context: Some(format!("{} · {}", a.project, a.asked_by)),
        reason: Some(reason),
        reason_kind: "yes",
        ..Row::plain(
            format!("/approvals#a{}", a.id),
            format!("#{} {}", a.id, a.what()),
            view::ago(now, a.created_at),
        )
    }
}

fn mail_row(now: i64, m: &Waiting) -> Row {
    let reason = match m.questions {
        0 if m.task => "hands you a task".to_string(),
        0 => "unread mail".to_string(),
        1 => "asks you a question".to_string(),
        n => format!("asks you {n} questions"),
    };
    Row {
        kind: waiting_kind("M", "mail", "k6"),
        context: Some(format!("{} · {} · {}", m.project, m.room, m.author)),
        reason: Some(reason),
        reason_kind: "mail",
        ..Row::plain(m.href(), m.subject.clone(), view::ago(now, m.at))
    }
}

fn left(seconds: i64) -> String {
    match seconds {
        s if s < 60 => "less than a minute".to_string(),
        s if s < 3600 => format!("{}m", s / 60),
        s => format!("{}h", s / 3600),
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
            .filter(|i| matches!(i.what, What::Approval(_)))
            .count()
    }

    // The docs that wait, the doc lists, and what of either is not known for
    // sure: a doc that could not be read in full may wait and not be here.
    fn read_docs(
        &mut self,
        catalog: &Catalog,
        unread: ag_core::Result<Vec<Unread>>,
        missed: Vec<(String, Unindexed)>,
        window: &Window,
        why: &mut Vec<String>,
    ) {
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
            let here = |p: &String| self.projects.contains(p);
            if missed.at >= built_at && missed.project.as_ref().is_none_or(here) {
                why.push(missed.why);
                unsure.push(folder);
            }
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
            Err(e) => why.push(e.to_string()),
        }
        match DocLists::of(catalog, &self.projects, window, view::now()) {
            Ok(lists) => self.lists = Some(lists),
            Err(e) => why.push(format!("the doc list: {e}")),
        }
        why.dedup();
    }

    fn fail(&mut self, source: &'static str, why: Vec<String>) {
        if !why.is_empty() {
            self.failed.push(Failure { source, why });
        }
    }

    // The item that is this doc of `project`, or this approval.
    fn doc(&self, project: &str, name: &str) -> Option<usize> {
        self.items.iter().position(|i| {
            matches!(&i.what, What::Doc(d)
                if d.project.as_deref() == Some(project) && d.name == name)
        })
    }

    fn approval(&self, id: i64) -> Option<usize> {
        self.items
            .iter()
            .position(|i| matches!(&i.what, What::Approval(a) if a.id == id))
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

// Everything that waits for the viewer in the projects they read. What
// expires comes first, the soonest at the top, then the newest activity.
//
// What waits may pass from one source to another, as a mail's question that
// becomes a doc to approve. So the sources are read in one state: nothing
// here writes mail, approvals or access while the database is held, and the
// catalog keeps the state of its first read, which comes in that time.
pub(super) fn find(app: &App, viewer: &Viewer, window: &Window) -> ag_core::Result<Inbox> {
    let Some(by) = &viewer.0 else {
        return Err(Error::permission("this request needs a token"));
    };
    let missed = app.missed();
    let catalog = Catalog::open(&app.home);
    let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
    let reach = db.reach(by)?;
    let mut inbox = Inbox {
        projects: reach.readable(docs::projects(&app.home)?),
        ..Inbox::default()
    };
    let unread = catalog
        .as_ref()
        .map(|c| c.unread(Listing::Inbox(&inbox.projects)));
    let decide = approvals::to_decide(&db, &reach, by);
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
        (Ok(catalog), Ok(unread)) => inbox.read_docs(catalog, unread, missed, window, &mut why),
        (Err(e), _) | (_, Err(e)) => why.push(e.to_string()),
    }
    inbox.fail(DOCS, why);
    match decide {
        Ok(found) => inbox
            .items
            .extend(found.into_iter().map(|a| Item::of(What::Approval(a)))),
        Err(e) => inbox.fail(APPROVALS, vec![e.to_string()]),
    }
    inbox.fail(MAIL, no_mail);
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
