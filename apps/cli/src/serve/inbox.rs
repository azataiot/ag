// What waits for the viewer, from its three sources in one list: docs that
// await approval or an answer, approvals the viewer may decide, and mail
// that needs them. The start page, the sidebar's count and the page's title
// all read it here, so they agree. A source that cannot be read is named,
// since an empty list says that nothing waits.

use super::docs::Entry;
use super::mail::Waiting;
use super::{App, Unindexed, Viewer, approvals, mail};
use crate::view::{self, Ago, Also};
use ag_core::search::{Catalog, Listing, Unread};
use ag_core::server::db::{Approval, ApprovalKind};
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
    Approval(Approval, view::Who),
    Mail(Waiting),
}

// What the viewer has to do about an item. Each item is one of these, so
// their counts add up to the whole.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Ask {
    Permission,
    Question,
    Review,
    Mail,
}

impl Ask {
    pub(super) const ALL: [Ask; 4] = [Ask::Permission, Ask::Question, Ask::Review, Ask::Mail];

    pub(super) fn word(self) -> &'static str {
        match self {
            Ask::Permission => "permission",
            Ask::Question => "question",
            Ask::Review => "review",
            Ask::Mail => "mail",
        }
    }

    pub(super) fn one(self) -> &'static str {
        match self {
            Ask::Permission => "Permission",
            Ask::Question => "Question",
            Ask::Review => "Review",
            Ask::Mail => "Mail",
        }
    }

    pub(super) fn many(self) -> &'static str {
        match self {
            Ask::Permission => "Permissions",
            Ask::Question => "Questions",
            Ask::Review => "Reviews",
            Ask::Mail => "Mail",
        }
    }

    // What the row's button says.
    pub(super) fn action(self) -> &'static str {
        match self {
            Ask::Permission | Ask::Mail => "Open",
            Ask::Question => "Answer",
            Ask::Review => "Review",
        }
    }
}

// One row of the start page.
pub(super) struct Need {
    pub(super) ask: Ask,
    pub(super) href: String,
    pub(super) title: String,
    // Where it comes from, from the project down.
    pub(super) from: Vec<String>,
    pub(super) when: Ago,
    // How long it still waits, when it does not wait for ever.
    pub(super) left: Option<String>,
    // Links of their own under the row.
    pub(super) also: Vec<Also>,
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

    // When it last moved, with the mail that points at it.
    fn at(&self) -> i64 {
        let own = match &self.what {
            What::Doc(d) => d.at,
            What::Approval(a, _) => a.created_at,
            What::Mail(m) => m.at,
        };
        self.mail.iter().map(|m| m.at).fold(own, i64::max)
    }

    // When it stops waiting on its own. A tag or a note question never does.
    fn expires(&self) -> Option<i64> {
        match &self.what {
            What::Approval(a, _) if !a.kind.is_lasting() => Some(a.expires_at),
            _ => None,
        }
    }

    pub(super) fn is_soon(&self, now: i64) -> bool {
        self.expires().is_some_and(|at| at - now <= SOON)
    }

    fn project(&self) -> Option<&str> {
        match &self.what {
            What::Doc(d) => d.project.as_deref(),
            What::Approval(a, _) => Some(&a.project),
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
        match &self.what {
            What::Doc(d) => Need {
                ask: match d.waiting {
                    0 => Ask::Review,
                    _ => Ask::Question,
                },
                href: d.href(),
                title: d.title.clone(),
                from: [d.context(), view::kind(&d.kind).label]
                    .into_iter()
                    .chain(several(d.waiting as i64))
                    .collect(),
                when: view::ago(now, d.at),
                left: None,
                also,
            },
            What::Approval(a, name) => Need {
                ask: Ask::Permission,
                href: format!("/approvals#a{}", a.id),
                title: a.subject.lines().next().unwrap_or_default().to_string(),
                from: [a.project.clone()]
                    .into_iter()
                    .chain(kind_of(a.kind).map(str::to_string))
                    .chain(match a.subject.trim_end().lines().count() {
                        0 | 1 => None,
                        2 => Some("1 more line".to_string()),
                        n => Some(format!("{} more lines", n - 1)),
                    })
                    .chain([format!("asked by {}", name.shown)])
                    .collect(),
                when: view::ago(now, a.created_at),
                left: self.expires().map(|at| left(at - now)),
                also,
            },
            What::Mail(m) => Need {
                ask: match m.questions {
                    0 => Ask::Mail,
                    _ => Ask::Question,
                },
                href: m.href(),
                title: m.subject.clone(),
                from: [
                    m.project.clone(),
                    m.room.clone(),
                    format!("from {}", m.author),
                ]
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

// What a yes does, where the subject alone does not say it: the name of a
// secrets layer, a room, a tag or a note, or a merge by its command.
pub(super) fn kind_of(kind: ApprovalKind) -> Option<&'static str> {
    match kind {
        ApprovalKind::Secret => Some("use of secrets"),
        ApprovalKind::Merge => Some("merge"),
        ApprovalKind::Step => None,
        ApprovalKind::Skill => Some("shared skills and rules"),
        ApprovalKind::Room => Some("new mail room"),
        ApprovalKind::Tag => Some("new tag"),
        ApprovalKind::Note => Some("note"),
    }
}

fn left(seconds: i64) -> String {
    match seconds {
        s if s < 60 => "under 1 min left".to_string(),
        s if s < 3600 => format!("{} min left", s / 60),
        s => format!("{} h left", s / 3600),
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
            .position(|i| matches!(&i.what, What::Approval(a, _) if a.id == id))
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
    let db = app.server.db.lock().unwrap_or_else(|e| e.into_inner());
    let reach = db.reach(by)?;
    let mut inbox = Inbox {
        projects: reach.readable(docs::projects(&app.home)?),
        ..Inbox::default()
    };
    let unread = catalog.as_ref().map_or(Ok(Vec::new()), |c| {
        c.unread(Listing::Inbox(&inbox.projects))
    });
    let decide = approvals::to_decide(&db, &reach, by).map(|found| {
        let named = found.into_iter().map(|a| (approvals::asker(&db, &a), a));
        let mut named: Vec<_> = named.collect();
        view::tell_apart(named.iter_mut().map(|(name, _)| name));
        named
            .into_iter()
            .map(|(name, a)| Item::of(What::Approval(a, name)))
            .collect::<Vec<_>>()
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
        Ok(found) => inbox.items.extend(found),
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
