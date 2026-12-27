use crate::assets;
use ag_core::brief::plain;
use ag_core::comments::{Reply, Round, Thread};
use ag_core::docs::Route;
use ag_core::secrets::stamp;

// The colors of --bg and --ink in style.css, for the files that cannot read a
// variable of it: the app icon, the manifest and the browser's own frame.
pub const PAPER: &str = "#FFFCF0";
pub const INK: &str = "#100F0F";

pub struct Crumb {
    pub label: String,
    pub href: Option<String>,
}

impl Crumb {
    pub fn link(label: &str, href: String) -> Self {
        Crumb {
            label: label.to_string(),
            href: Some(href),
        }
    }

    pub fn here(label: &str) -> Self {
        Crumb {
            label: label.to_string(),
            href: None,
        }
    }
}

pub struct Layout {
    pub title: String,
    pub title_prefix: String,
    pub crumbs: Vec<Crumb>,
    pub style_href: &'static str,
    pub base_script_href: &'static str,
    pub ui_feedback_href: &'static str,
    pub agent_prompt: Option<String>,
    pub shell_script_href: &'static str,
    // The page's own name in the navigation, such as inbox, work or
    // approvals. Empty for a project's pages, which the sidebar marks itself.
    pub section: &'static str,
    // The top bar shows the title as the page's heading, not the crumbs.
    pub headed: bool,
    // An ag server that mounts old stores read-only has a Legacy entry.
    pub legacy: bool,
    pub side: std::sync::Arc<crate::serve::side::Side>,
    // The sidebar's Inbox count on the page that knows it, and empty when
    // nothing waits.
    pub inbox: Option<String>,
}

// How the sidebar writes a count: empty for none, and "!" for one that is not
// known. base.js writes it the same.
pub fn side_count(count: usize, partial: bool) -> String {
    match (count, partial) {
        (0, false) => String::new(),
        (0, true) => "!".to_string(),
        (n, _) if n > 99 => "99+".to_string(),
        (n, false) => n.to_string(),
        (n, true) => format!("{n}+"),
    }
}

// Set once when `ag server start` starts, before any page.
static LEGACY_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_legacy_mode(on: bool) {
    LEGACY_MODE.store(on, std::sync::atomic::Ordering::Relaxed);
}

impl Layout {
    pub fn new(title: &str, crumbs: Vec<Crumb>) -> Self {
        Layout {
            title: title.to_string(),
            title_prefix: String::new(),
            crumbs,
            style_href: &assets::STYLE.href,
            base_script_href: &assets::BASE_JS.href,
            ui_feedback_href: &assets::UI_FEEDBACK_JS.href,
            agent_prompt: None,
            shell_script_href: &assets::SHELL_JS.href,
            section: "",
            headed: false,
            legacy: LEGACY_MODE.load(std::sync::atomic::Ordering::Relaxed),
            side: crate::serve::side::current(),
            inbox: None,
        }
    }

    pub fn with_section(mut self, section: &'static str) -> Self {
        self.section = section;
        self
    }

    pub fn headed(mut self) -> Self {
        self.headed = true;
        self
    }

    // What a sidebar link says of this page: that it is the page, or that
    // the page is one of those it leads to.
    pub fn current(&self, link: &str) -> Option<&'static str> {
        if self.section == link {
            return Some("page");
        }
        let under = match self.section {
            "tasks" | "sessions" | "runs" => "work",
            "secrets" | "notifications" | "admin" | "tags" | "legacy" | "feedback"
            | "ui-feedback" => "settings",
            _ => return None,
        };
        (under == link).then_some("true")
    }

    pub fn with_agent_prompt(mut self, prompt: String) -> Self {
        self.agent_prompt = Some(prompt);
        self
    }

    // The count of what waits for the viewer, in the title and the sidebar.
    // A `partial` one says that more may wait.
    pub fn with_inbox(mut self, count: usize, partial: bool) -> Self {
        self.title_prefix = match (count, partial) {
            (0, _) => String::new(),
            (n, false) => format!("({n}) "),
            (n, true) => format!("({n}+) "),
        };
        self.inbox = Some(side_count(count, partial));
        self
    }

    pub fn with_badge(mut self, count: usize) -> Self {
        if count > 0 {
            self.title_prefix = format!("({count}) ");
        }
        self
    }
}

// The text a new agent gets from the top bar. It names the page by its web
// path only: the web host can know itself by another address, and `az
// brief` prints the address of the machine it runs on.
pub fn doc_prompt(title: &str, project: Option<&str>, name: &str) -> String {
    let route = Route::Doc {
        project: project.map(str::to_string),
        name: name.to_string(),
    };
    let place = match project {
        Some(p) => format!("in project {p}"),
        None => "in my user docs".to_string(),
    };
    [
        format!("Join the work on the ag doc \"{}\" {place}.", plain(title)),
        "ag keeps docs, comments and review rounds on an ag server. The ag command reaches it (az on an older install)."
            .to_string(),
        format!("1. Run `ag brief {}`.", route.path()),
        "2. Fetch the doc with the command that the brief names, and read the open comments it lists.".to_string(),
        "3. Tell me in three lines what the doc asks for and what you will do first.".to_string(),
        PROMPT_END.to_string(),
    ]
    .join("\n")
}

pub fn sheet_prompt(title: &str, project: &str, name: &str) -> String {
    let route = Route::Sheet {
        project: project.to_string(),
        name: name.to_string(),
    };
    [
        format!(
            "Join the work on the ag sheet \"{}\" in project {project}.",
            plain(title)
        ),
        "ag keeps docs, sheets and pages on an ag server. The ag command reaches it (az on an older install).".to_string(),
        format!("1. Run `ag brief {}`.", route.path()),
        "2. Fetch the tabs with the command that the brief names.".to_string(),
        "3. Tell me in three lines what the sheet holds and what you will do first.".to_string(),
        PROMPT_END.to_string(),
    ]
    .join("\n")
}

const PROMPT_END: &str =
    "If neither ag nor az is there, or it has no brief command, stop and tell me.";

// Who did something: "Ana", or "claude, started by Ana, on dev". It shows in
// full until `tell_apart` finds what a list can leave out.
pub struct Who {
    pub full: String,
    pub shown: String,
}

impl Who {
    pub fn new(full: String) -> Who {
        Who {
            shown: full.clone(),
            full,
        }
    }

    // None for a person.
    fn seat(&self) -> Option<Seat> {
        let (agent, rest) = self.full.split_once(", started by ")?;
        let (person, machine) = match rest.split_once(", on ") {
            Some((person, machine)) => (person, Some(machine)),
            None => (rest, None),
        };
        Some(Seat {
            agent: agent.to_string(),
            person: person.to_string(),
            machine: machine.map(str::to_string),
        })
    }
}

struct Seat {
    agent: String,
    person: String,
    machine: Option<String>,
}

// Leaves out the person and the machine of each agent in a list where all
// of its agents have the same one.
pub fn tell_apart<'a>(all: impl IntoIterator<Item = &'a mut Who>) {
    let seats: Vec<(&mut Who, Seat)> = all
        .into_iter()
        .filter_map(|who| who.seat().map(|seat| (who, seat)))
        .collect();
    let people = seats.windows(2).any(|w| w[0].1.person != w[1].1.person);
    let machines = seats.windows(2).any(|w| w[0].1.machine != w[1].1.machine);
    for (who, seat) in seats {
        who.shown = seat.agent;
        if people {
            who.shown += &format!(", started by {}", seat.person);
        }
        if let Some(machine) = seat.machine.filter(|_| machines) {
            who.shown += &format!(", on {machine}");
        }
    }
}

pub struct Ago {
    pub short: String,
    pub full: String,
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub fn ago(now: i64, at: i64) -> Ago {
    let (y, m, d) = stamp::civil_from_days(at.div_euclid(86_400));
    let rem = at.rem_euclid(86_400);
    let full = format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60
    );
    let (this_year, _, _) = stamp::civil_from_days(now.div_euclid(86_400));
    let gap = now - at;
    let short = match gap {
        g if g < 60 => "now".to_string(),
        g if g < 3600 => format!("{}m", g / 60),
        g if g < 86_400 => format!("{}h", g / 3600),
        g if g < 7 * 86_400 => format!("{}d", g / 86_400),
        _ if y == this_year => format!("{d} {}", MONTHS[m as usize - 1]),
        _ => format!("{d} {} {y}", MONTHS[m as usize - 1]),
    };
    Ago { short, full }
}

pub fn ago_stamp(now: i64, at: &str) -> Option<Ago> {
    stamp::epoch(at).map(|t| ago(now, t))
}

pub struct Badge {
    pub label: String,
    pub class: &'static str,
}

// Where a doc stands. What waits on its owner gets the color that stands
// out. A status from before the fixed set shows plain.
pub fn doc_badge(status: &str) -> Option<Badge> {
    badge(status, |s| match s {
        "awaiting_approval" => "attn",
        "draft" => "draft",
        "in_discussion" => "linked",
        "approved" => "ok",
        "declined" => "no",
        _ => "",
    })
}

// Where the work a doc describes stands, labeled as work so it reads apart
// from the doc's own status. A doc with no work to do shows none.
pub fn work_badge(work: &str) -> Option<Badge> {
    let work = work.trim();
    if work.is_empty() || work == "none" {
        return None;
    }
    let class = match work {
        "in_progress" => "linked",
        "in_review" => "attn",
        "done" => "ok",
        "dropped" => "no",
        _ => "",
    };
    let label = match work {
        "todo" => "work to do".to_string(),
        other => format!("work {}", other.replace('_', " ")),
    };
    Some(Badge { label, class })
}

pub fn thread_badge(status: &str) -> Option<Badge> {
    badge(status, |s| match s {
        "done" => "ok",
        "declined" => "no",
        "addressed" => "linked",
        _ => "",
    })
}

fn badge(status: &str, class: fn(&str) -> &'static str) -> Option<Badge> {
    let status = status.trim();
    if status.is_empty() {
        return None;
    }
    Some(Badge {
        label: status.replace('_', " "),
        class: class(status),
    })
}

pub struct Kind {
    pub letter: String,
    pub label: String,
    pub class: &'static str,
}

const HUES: [&str; 6] = ["k0", "k1", "k2", "k3", "k4", "k5"];

/// How many items carry a tag, as "2 docs, 1 task": docs and tasks
/// always, sheets and pages only when some do.
pub fn carried(docs: usize, tasks: usize, sheets: usize, pages: usize) -> String {
    let count = |n: usize, one: &str| match n {
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    };
    let mut parts = vec![count(docs, "doc"), count(tasks, "task")];
    for (n, one) in [(sheets, "sheet"), (pages, "page")] {
        if n > 0 {
            parts.push(count(n, one));
        }
    }
    parts.join(", ")
}

pub fn kind(kind: &str) -> Kind {
    let label = if kind.trim().is_empty() {
        "doc"
    } else {
        kind.trim()
    };
    let class = match label {
        "plan" => "k0",
        "research" => "k1",
        "note" => "k2",
        "handoff" => "k6",
        "bugfix" | "incident" => "k3",
        "recap" | "review" => "k4",
        "doc" => "k5",
        other => HUES[other.bytes().map(usize::from).sum::<usize>() % HUES.len()],
    };
    Kind {
        letter: label
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_default(),
        label: label.to_string(),
        class,
    }
}

pub struct Row {
    pub href: String,
    pub title: String,
    pub kind: Kind,
    pub tags: Vec<TagChip>,
    pub status: Option<Badge>,
    pub work: Option<Badge>,
    pub context: Option<String>,
    pub linked: bool,
    pub open: usize,
    pub when: Ago,
}

pub struct Also {
    pub href: String,
    pub label: String,
}

pub struct Person {
    pub name: String,
    pub initials: String,
    pub agent: bool,
}

pub fn person(author: &str) -> Person {
    match author.strip_prefix("agent@") {
        Some(machine) => agent_person(format!("Agent on {machine}")),
        None => {
            let mut chars = author.chars();
            let name = match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => "Someone".to_string(),
            };
            Person {
                initials: name.chars().next().unwrap_or('?').to_string(),
                name,
                agent: false,
            }
        }
    }
}

fn agent_person(name: String) -> Person {
    Person {
        name,
        initials: "✦".to_string(),
        agent: true,
    }
}

// An imported reply keeps the author name of the tool it came from, which
// is no machine.
fn reply_person(r: &Reply) -> Person {
    match (r.author.strip_prefix("agent@"), &r.imported_from, &r.agent) {
        (Some(name), Some(tool), _) => agent_person(format!("{name} ({tool})")),
        (Some(machine), None, Some(agent)) => agent_person(format!("{agent} on {machine}")),
        _ => person(&r.author),
    }
}

pub struct ReplyView {
    pub who: Person,
    pub when: Option<Ago>,
    pub status: Option<Badge>,
    pub body: String,
    pub notes: Vec<NoteChip>,
}

// A source as a link when it is a web address, else as text.
pub fn source_href(source: &str) -> Option<String> {
    let url = url::Url::parse(source.trim()).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.to_string())
}

// A note copied into a message or a comment, shown as a chip that opens
// the copy's text.
pub struct NoteChip {
    pub reference: String,
    pub title: String,
    pub owner: String,
    pub revision: String,
    pub source: String,
    pub source_href: Option<String>,
    pub html: String,
}

impl NoteChip {
    // `prefix` keeps the ids in the rendered text apart from the page's.
    pub fn of(copy: &ag_core::notes::refs::NoteCopy, prefix: &str) -> NoteChip {
        NoteChip {
            html: ag_core::docs::render_mail(&copy.text, &format!("{prefix}n{}", copy.name)),
            reference: format!("[[{}]]", copy.referenced),
            source_href: source_href(&copy.source),
            title: copy.title.clone(),
            owner: copy.owner.clone(),
            revision: copy.revision.chars().take(7).collect(),
            source: copy.source.clone(),
        }
    }
}

pub struct ThreadView {
    pub target_link: Option<(String, String)>,
    pub id: String,
    pub open: bool,
    pub addressed: bool,
    pub status_raw: String,
    pub waits: bool,
    pub who: Person,
    pub when: Option<Ago>,
    pub status: Option<Badge>,
    pub quote: String,
    pub before: String,
    pub after: String,
    pub nth: u32,
    pub section: String,
    pub intent: String,
    pub edited: bool,
    pub can_edit: bool,
    pub body: String,
    pub replies: Vec<ReplyView>,
    pub notes: Vec<NoteChip>,
}

pub fn thread_view(now: i64, owner: &str, t: &Thread) -> ThreadView {
    ThreadView {
        target_link: t.ui_target.as_ref().map(|target| {
            let page = target.page();
            let label = if page == "/" { "Home" } else { &page };
            (
                format!("{page}#ui-comment={}", t.id),
                format!("{label} / {}", target.label),
            )
        }),
        id: t.id.clone(),
        open: t.is_open(),
        addressed: t.status == "addressed",
        status_raw: t.status.clone(),
        waits: t.waits_on_owner(),
        who: person(&t.author),
        when: ago_stamp(now, &t.at),
        status: thread_badge(&t.status),
        quote: t.quote.clone(),
        before: t.before.clone().unwrap_or_default(),
        after: t.after.clone().unwrap_or_default(),
        nth: t.nth.unwrap_or(1),
        section: t.section.clone().unwrap_or_default(),
        intent: t.intent.clone().unwrap_or_default(),
        edited: t.edited,
        can_edit: !t.sent_in_round && t.author == owner,
        body: t.body.clone(),
        notes: t
            .notes
            .iter()
            .map(|n| NoteChip::of(n, &format!("c{}", t.id)))
            .collect(),
        replies: t
            .replies
            .iter()
            .enumerate()
            .map(|(i, r)| ReplyView {
                notes: r
                    .notes
                    .iter()
                    .map(|n| NoteChip::of(n, &format!("c{}r{i}", t.id)))
                    .collect(),
                who: reply_person(r),
                when: ago_stamp(now, &r.at),
                status: (r.status != "open")
                    .then(|| thread_badge(&r.status))
                    .flatten(),
                body: r.body.clone(),
            })
            .collect(),
    }
}

pub struct RoundView {
    pub number: usize,
    pub id: String,
    pub when: Option<Ago>,
    pub verdict: String,
    pub verdict_class: &'static str,
    pub note: String,
    pub comment_count: usize,
    pub blob: String,
    pub answered: bool,
}

pub fn round_view(now: i64, number: usize, r: &Round) -> RoundView {
    let (verdict, verdict_class) = match r.verdict.as_str() {
        "approve" => ("approved".to_string(), "ok"),
        ag_core::comments::FEEDBACK => ("feedback".to_string(), "linked"),
        _ => ("changes".to_string(), "attn"),
    };
    RoundView {
        number,
        id: r.id.clone(),
        when: ago_stamp(now, &r.at),
        verdict,
        verdict_class,
        note: r.note.clone(),
        comment_count: r.comments.len(),
        blob: r.blob.clone(),
        answered: r.answered,
    }
}

pub struct MetaField {
    pub key: String,
    pub value: String,
    pub title: Option<String>,
    pub copy: Option<String>,
}

impl MetaField {
    pub fn new(key: &str, value: String) -> Self {
        MetaField {
            key: key.to_string(),
            value,
            title: None,
            copy: None,
        }
    }

    fn copyable(key: &str, value: String) -> Self {
        MetaField {
            copy: Some(value.clone()),
            ..MetaField::new(key, value)
        }
    }
}

// The web host is another machine, so the page names the doc file where a
// machine of the owner keeps its copy, ~/.ag/mirror/docs, and never shows
// the absolute path of the host.
pub fn path_row(store: &std::path::Path, doc: &std::path::Path) -> Option<MetaField> {
    let rel = doc.strip_prefix(store).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    Some(MetaField::copyable(
        "Path",
        format!("~/.ag/mirror/docs/{}", parts.join("/")),
    ))
}

// The labels start with a capital, so they never read as a typed
// frontmatter key.
pub struct Handoff {
    pub who: String,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub uncommitted: usize,
    pub changed: bool,
    pub user: Option<String>,
    pub project: Option<String>,
    pub worktree: Option<String>,
    pub linked: bool,
    pub session: Option<String>,
}

pub fn handoff(r: &ag_core::provenance::Record, blob: &str) -> Handoff {
    Handoff {
        who: match &r.agent {
            Some(agent) => format!("{agent} on {}", r.machine),
            None => format!("Agent on {}", r.machine),
        },
        branch: r.branch.clone(),
        commit: r.commit.as_ref().map(|c| c.chars().take(12).collect()),
        uncommitted: r.uncommitted.unwrap_or(0),
        changed: !blob.is_empty() && r.blob != blob,
        user: r.user.clone(),
        project: r.project.clone(),
        worktree: r.worktree.clone(),
        linked: r.linked,
        session: r.session.clone(),
    }
}

impl Handoff {
    // The facts a reviewer needs first, on the folded Details element.
    pub fn summary(&self) -> String {
        let mut parts = vec![self.who.clone()];
        match (&self.branch, &self.commit) {
            (Some(branch), Some(commit)) => parts.push(format!("{branch} @ {commit}")),
            (Some(one), None) | (None, Some(one)) => parts.push(one.clone()),
            (None, None) => {}
        }
        if self.uncommitted > 0 {
            parts.push(format!("{} uncommitted", self.uncommitted));
        }
        if self.changed {
            parts.push("doc changed".to_string());
        }
        parts.join(" · ")
    }

    pub fn rows(&self) -> Vec<MetaField> {
        let details = [("User", &self.user), ("Project", &self.project)];
        let mut rows: Vec<MetaField> = details
            .into_iter()
            .filter_map(|(k, v)| v.clone().map(|v| MetaField::new(k, v)))
            .collect();
        if let Some(worktree) = &self.worktree {
            let kind = if self.linked { "linked" } else { "main" };
            rows.push(MetaField {
                value: format!("{worktree} ({kind})"),
                ..MetaField::copyable("Worktree", worktree.clone())
            });
        }
        if let Some(session) = &self.session {
            rows.push(MetaField {
                title: Some(session.clone()),
                ..MetaField::new("Session", session.chars().take(8).collect())
            });
        }
        rows
    }
}

pub fn history_rows(h: &ag_core::docs::History, imported: bool) -> Vec<MetaField> {
    if h.revisions == 0 {
        return Vec::new();
    }
    let day = h.first_at.map(|t| {
        let (y, m, d) = stamp::civil_from_days(t.div_euclid(86_400));
        format!("{y:04}-{m:02}-{d:02}")
    });
    let first = match (&h.first_machine, day) {
        (Some(machine), _) if imported => Some(format!("imported on {machine}")),
        (Some(machine), Some(day)) => Some(format!("{machine}, {day}")),
        (None, Some(day)) => Some(day),
        _ => None,
    };
    first
        .map(|f| MetaField::new("First synced", f))
        .into_iter()
        .chain([MetaField::new("Revisions", h.revisions.to_string())])
        .collect()
}

/// A tag as a chip: a click searches by it, its description shows on
/// hover, and a tag that waits on a person's approval shows dashed.
pub struct TagChip {
    pub name: String,
    pub description: String,
    pub pending: bool,
}

impl TagChip {
    /// The search page for the tag. A tag name is lowercase letters,
    /// digits and hyphens, so only the `#` needs escaping.
    pub fn href(&self) -> String {
        format!("/search?q=%23{}", self.name)
    }
}

/// The vocabulary as chips read it: each tag and alias by name, to the
/// tag it stands for.
#[derive(Default)]
pub struct TagLook {
    by_name: std::collections::HashMap<String, usize>,
    tags: Vec<ag_core::server::db::Tag>,
}

impl TagLook {
    pub fn of(tags: Vec<ag_core::server::db::Tag>) -> TagLook {
        let mut by_name = std::collections::HashMap::new();
        for (at, tag) in tags.iter().enumerate() {
            by_name.insert(tag.name.clone(), at);
            for alias in &tag.aliases {
                by_name.entry(alias.clone()).or_insert(at);
            }
        }
        TagLook { by_name, tags }
    }

    /// The chips of an item's tags, in its order, an alias as its tag and
    /// no tag twice. A name the vocabulary lacks, as a doc edited by hand
    /// may carry, still shows, with no description.
    pub fn chips(&self, names: &[String]) -> Vec<TagChip> {
        let mut out: Vec<TagChip> = Vec::new();
        for name in names {
            let chip = match self.by_name.get(name).map(|&at| &self.tags[at]) {
                Some(tag) => TagChip {
                    name: tag.name.clone(),
                    description: tag.description.clone(),
                    pending: tag.state == ag_core::server::db::TagState::Pending,
                },
                None => TagChip {
                    name: name.clone(),
                    description: String::new(),
                    pending: false,
                },
            };
            if !out.iter().any(|c| c.name == chip.name) {
                out.push(chip);
            }
        }
        out
    }
}

pub struct Chip {
    pub label: String,
    pub href: String,
    pub on: bool,
    /// How many items the link shows.
    pub count: Option<usize>,
}

pub struct Cell {
    pub text: String,
    pub num: bool,
}

fn numeric(text: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let t = text.trim();
    let t = t.strip_suffix('%').unwrap_or(t);
    let t = t.strip_prefix(['-', '+']).unwrap_or(t);
    let (mantissa, exponent) = match t.split_once(['e', 'E']) {
        Some((m, e)) => (m, Some(e.strip_prefix(['-', '+']).unwrap_or(e))),
        None => (t, None),
    };
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let int_ok = if int.contains(',') {
        let mut groups = int.split(',');
        let first = groups.next().unwrap_or("");
        first.len() <= 3 && digits(first) && groups.all(|g| g.len() == 3 && digits(g))
    } else {
        int.is_empty() || digits(int)
    };
    int_ok
        && (frac.is_empty() || digits(frac))
        && (!int.is_empty() || !frac.is_empty())
        && exponent.is_none_or(digits)
}

// A column aligns right when every filled cell under its header is a number.
// One pass over the cells that exist, so a ragged sheet stays cheap.
pub fn grid(rows: Vec<Vec<String>>) -> (Vec<Cell>, Vec<Vec<Cell>>) {
    let mut rows = rows.into_iter();
    let head = rows.next().unwrap_or_default();
    let body: Vec<Vec<String>> = rows.collect();
    let width = body
        .iter()
        .map(Vec::len)
        .chain([head.len()])
        .max()
        .unwrap_or(0);
    let mut filled = vec![false; width];
    let mut num = vec![true; width];
    for row in &body {
        for (i, cell) in row.iter().enumerate() {
            if !cell.trim().is_empty() {
                filled[i] = true;
                num[i] = num[i] && numeric(cell);
            }
        }
    }
    let num: Vec<bool> = filled.iter().zip(&num).map(|(f, n)| *f && *n).collect();
    let cells = |r: Vec<String>| {
        r.into_iter()
            .enumerate()
            .map(|(i, text)| Cell { text, num: num[i] })
            .collect()
    };
    (cells(head), body.into_iter().map(cells).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_paper_and_the_ink_are_the_ones_of_the_stylesheet() {
        let css = include_str!("../templates/style.css");
        assert!(css.contains(&format!("--bg: {PAPER};")));
        assert!(css.contains(&format!("--ink: {INK};")));
    }

    #[test]
    fn a_handoff_has_its_own_colour() {
        let known = [
            "plan", "research", "note", "handoff", "bugfix", "recap", "doc",
        ];
        let handoff = kind("handoff").class;
        assert_eq!(known.iter().filter(|k| kind(k).class == handoff).count(), 1);
    }

    #[test]
    fn times_read_as_short_ages() {
        let now = 1_796_290_200;
        assert_eq!(ago(now, now - 5).short, "now");
        assert_eq!(ago(now, now - 300).short, "5m");
        assert_eq!(ago(now, now - 7_200).short, "2h");
        assert_eq!(ago(now, now - 3 * 86_400).short, "3d");
        assert_eq!(ago(now, now - 20 * 86_400).short, "13 Nov");
        assert_eq!(ago(now, now - 400 * 86_400).short, "29 Oct 2025");
        assert_eq!(ago(now, now).full, "2026-12-03 09:30 UTC");
    }

    #[test]
    fn only_well_formed_numbers_count_as_numbers() {
        for yes in [
            "12",
            "-3.5",
            "+4",
            "12%",
            "1,234,567",
            "0.25",
            "1e-5",
            "2.5E3",
            ".5",
        ] {
            assert!(numeric(yes), "{yes}");
        }
        for no in [
            "12%%", "1,,2", ",12", "1,23", "1.2.3", "nan", "inf", "", "-", "1e", "r01",
        ] {
            assert!(!numeric(no), "{no}");
        }
    }

    #[test]
    fn a_ragged_sheet_aligns_only_the_columns_that_have_numbers() {
        let mut rows = vec![vec!["a".to_string(), "b".to_string(), "c".to_string()]];
        rows.push(vec!["1".to_string()]);
        rows.push(vec!["2".to_string(), "x".to_string()]);
        let (head, body) = grid(rows);
        assert!(head[0].num && !head[1].num && !head[2].num);
        assert!(body[0][0].num && !body[1][1].num);
    }

    #[test]
    fn a_stamp_that_does_not_parse_has_no_time() {
        assert!(ago_stamp(1_796_290_200, "soon").is_none());
    }

    #[test]
    fn a_doc_status_of_the_set_is_colored_and_an_old_one_is_plain() {
        assert_eq!(doc_badge("awaiting_approval").unwrap().class, "attn");
        assert_eq!(
            doc_badge("awaiting_approval").unwrap().label,
            "awaiting approval"
        );
        assert_eq!(doc_badge("approved").unwrap().class, "ok");
        assert_eq!(doc_badge("in_discussion").unwrap().class, "linked");
        assert_eq!(doc_badge("declined").unwrap().class, "no");
        for neutral in ["superseded", "done", "failed", "implementing"] {
            assert_eq!(doc_badge(neutral).unwrap().class, "", "{neutral}");
        }
        assert_eq!(doc_badge("draft").unwrap().class, "draft");
        assert!(doc_badge(" ").is_none());
    }

    #[test]
    fn a_work_badge_reads_as_work_and_none_shows_nothing() {
        assert_eq!(work_badge("in_review").unwrap().label, "work in review");
        assert_eq!(work_badge("in_review").unwrap().class, "attn");
        assert_eq!(work_badge("todo").unwrap().label, "work to do");
        assert_eq!(work_badge("done").unwrap().class, "ok");
        assert!(work_badge("none").is_none());
        assert!(work_badge("").is_none());
    }

    #[test]
    fn a_thread_status_keeps_its_color() {
        assert_eq!(thread_badge("done").unwrap().class, "ok");
        assert_eq!(thread_badge("declined").unwrap().class, "no");
        assert_eq!(thread_badge("addressed").unwrap().class, "linked");
        assert_eq!(thread_badge("open").unwrap().class, "");
    }

    #[test]
    fn a_column_of_numbers_aligns_right_and_a_mixed_one_does_not() {
        let rows = [
            ["run", "loss", "note"],
            ["r1", "1,204", "Smith, J"],
            ["r2", "12%", "7"],
        ]
        .iter()
        .map(|r| r.iter().map(|c| c.to_string()).collect())
        .collect();
        let (head, body) = grid(rows);
        assert!(!head[0].num && head[1].num && !head[2].num);
        assert!(body[0][1].num && !body[1][2].num);
    }
}
