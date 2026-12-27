use crate::agent::Detected;
use crate::notes::refs::NoteCopy;
use crate::secrets::stamp;
use crate::ui_feedback::UiTarget;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static EVENT_SEQ: AtomicU64 = AtomicU64::new(0);

fn next_seq() -> u64 {
    EVENT_SEQ.fetch_add(1, Ordering::Relaxed)
}

pub const STATUSES: [&str; 4] = ["open", "addressed", "done", "declined"];
/// A plain Send: the open comments and the answers, with no decision on the
/// doc, so an approval that stands keeps standing.
pub const FEEDBACK: &str = "feedback";
pub const VERDICTS: [&str; 3] = ["approve", "request_changes", FEEDBACK];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Anchor {
    pub before: Option<String>,
    pub after: Option<String>,
    pub nth: Option<u32>,
    pub section: Option<String>,
    pub intent: Option<String>,
    pub ui_target: Option<Box<UiTarget>>,
}

impl Anchor {
    fn clean(value: Option<String>, limit: usize) -> Option<String> {
        let s = value?;
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(trimmed.chars().take(limit).collect())
    }

    pub fn normalized(self) -> Self {
        let intent = match self.intent.as_deref().map(str::trim) {
            Some("delete") => Some("delete".to_string()),
            _ => None,
        };
        Anchor {
            before: Self::clean(self.before, 64),
            after: Self::clean(self.after, 64),
            nth: self.nth.filter(|n| *n > 0),
            section: Self::clean(self.section, 120),
            intent,
            ui_target: self.ui_target,
        }
    }
}

// Each comment and each reply is its own file in `comments/` of the doc. Two
// machines that comment or reply at the same time add different files, so
// git never has to merge one file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Event {
    Comment {
        id: String,
        at: String,
        author: String,
        quote: String,
        body: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        nth: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        section: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        intent: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ui_target: Option<Box<UiTarget>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        imported_from: Option<String>,
        // The person's notes the text references, copied when it was
        // written: see `notes::refs::NoteCopy`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        notes: Vec<NoteCopy>,
    },
    Edit {
        to: String,
        at: String,
        author: String,
        body: String,
        // The person's notes the text references, copied when it was
        // written: see `notes::refs::NoteCopy`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        notes: Vec<NoteCopy>,
    },
    Delete {
        to: String,
        at: String,
        author: String,
    },
    Reply {
        to: String,
        at: String,
        author: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
        status: String,
        body: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        imported_from: Option<String>,
        // The person's notes the text references, copied when it was
        // written: see `notes::refs::NoteCopy`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        notes: Vec<NoteCopy>,
    },
    // The owner's Send: the review round an agent waits for, with the
    // threads open at that moment and the doc's git blob it was read at.
    Round {
        id: String,
        at: String,
        author: String,
        comments: Vec<String>,
        blob: String,
        // The review subject of the text the owner sent the round on: see
        // `docs::review_subject`. Rounds from before it was kept have none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subject: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        verdict: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        // The owner's Reopen of an approved doc: it tells the agents, and
        // the owner's own next round supersedes it with no wait.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reopen: bool,
        // The approval request that the round answers, and the files it
        // answers for: see `send_decision`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<RequestAnswer>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<SeenFile>,
    },
    Answer {
        round: String,
        at: String,
        author: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
    },
    Question {
        id: String,
        question: String,
        at: String,
        author: String,
        choices: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        custom_choice: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Approve,
    SendBack,
    // The owner takes an earlier approval back.
    Withdraw,
}

/// What the owner decided on one approval request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestAnswer {
    pub id: i64,
    pub label: String,
    pub decision: Decision,
}

/// A file of the doc, `index.md` for its own text, with the hash of what the
/// owner saw: see `docs::file_hash`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenFile {
    pub path: String,
    pub sha: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    pub at: String,
    pub author: String,
    pub quote: String,
    pub body: String,
    pub before: Option<String>,
    pub after: Option<String>,
    pub nth: Option<u32>,
    pub section: Option<String>,
    pub intent: Option<String>,
    pub ui_target: Option<Box<UiTarget>>,
    pub edited: bool,
    pub sent_in_round: bool,
    pub status: String,
    pub replies: Vec<Reply>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<NoteCopy>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reply {
    pub at: String,
    pub author: String,
    pub agent: Option<String>,
    pub status: String,
    pub body: String,
    pub imported_from: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<NoteCopy>,
}

impl Thread {
    pub fn is_open(&self) -> bool {
        self.status == "open" || self.status == "addressed"
    }

    // An open thread whose last word is an agent's, or any thread marked
    // addressed, waits on the owner. With no reply yet, the last word is
    // the opening comment.
    pub fn waits_on_owner(&self) -> bool {
        if self.status == "addressed" {
            return true;
        }
        let last = self.replies.last().map_or(&self.author, |r| &r.author);
        self.status == "open" && last.starts_with("agent@")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Round {
    pub id: String,
    pub at: String,
    pub author: String,
    pub comments: Vec<String>,
    pub blob: String,
    pub subject: Option<String>,
    pub verdict: String,
    pub note: String,
    pub answered: bool,
    // Sent by the owner's Reopen: see `send_reopen`.
    #[serde(default)]
    pub reopen: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<RequestAnswer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<SeenFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestionAnswer {
    pub id: String,
    pub question: String,
    pub at: String,
    pub author: String,
    pub choices: Vec<String>,
    pub custom_choice: Option<String>,
    pub note: String,
}

impl QuestionAnswer {
    pub fn listed_choices(&self) -> &[String] {
        match self.choices.split_last() {
            Some((last, listed)) if self.custom_choice.as_ref() == Some(last) => listed,
            _ => &self.choices,
        }
    }
}

// The threads that could be read, and every event file that could not, so a
// reader never takes a partial list for the whole one.
#[derive(Debug, Default)]
pub struct Loaded {
    pub threads: Vec<Thread>,
    pub rounds: Vec<Round>,
    pub questions: Vec<QuestionAnswer>,
    pub unreadable: Vec<String>,
}

// The rounds an agent has still to answer, the oldest first. A decision
// supersedes the decisions before it. Feedback supersedes nothing, and
// nothing supersedes it. The oldest comes first so that a round sent while
// an agent works on one is never the one its `--done` closes.
pub fn unanswered(loaded: &Loaded) -> impl Iterator<Item = &Round> {
    let decision = last_decision(loaded).map(|r| r.id.as_str());
    loaded
        .rounds
        .iter()
        .filter(move |r| !r.answered && (r.verdict == FEEDBACK || Some(r.id.as_str()) == decision))
}

pub fn open_round(loaded: &Loaded) -> Option<&Round> {
    unanswered(loaded).next()
}

/// Every round that no agent has closed, the oldest first, with each decision
/// that a later one replaced: a person may have said in it what no later one
/// repeats. What came before a decision that an agent closed is over.
pub fn unclosed(loaded: &Loaded) -> Vec<&Round> {
    let decides = |r: &Round| r.verdict != FEEDBACK && !r.by_agent();
    let read = loaded.rounds.iter().rposition(|r| decides(r) && r.answered);
    let after = read.map_or(0, |at| at + 1);
    loaded
        .rounds
        .iter()
        .enumerate()
        .filter(|(at, r)| !r.answered && (r.verdict == FEEDBACK || decides(r) && *at >= after))
        .map(|(_, r)| r)
        .collect()
}

/// The latest decision of a person on one file, with its round. A round from
/// before requests, or without one, decides on the doc's own text.
pub fn decision_on<'a>(loaded: &'a Loaded, path: &str) -> Option<(&'a Round, Decision)> {
    if path == crate::docs::INDEX {
        let round = last_decision(loaded)?;
        return Some((round, round.decision()?));
    }
    loaded.rounds.iter().rev().find_map(|round| {
        let answer = round.request.as_ref()?;
        let named = round.files.iter().any(|f| f.path == path);
        (named && !round.by_agent()).then_some((round, answer.decision))
    })
}

// The latest round that decides on the doc, approve or request_changes. Only
// a person decides, so a round by an agent is none.
pub fn last_decision(loaded: &Loaded) -> Option<&Round> {
    loaded
        .rounds
        .iter()
        .rev()
        .find(|r| r.verdict != FEEDBACK && !r.by_agent())
}

fn last_round_at(loaded: &Loaded) -> &str {
    loaded.rounds.last().map_or("", |r| r.at.as_str())
}

// The answers no round has carried to the agents yet.
pub fn unsent_answers(loaded: &Loaded) -> usize {
    let last = last_round_at(loaded);
    loaded
        .questions
        .iter()
        .filter(|q| q.at.as_str() > last)
        .count()
}

// What the owner wrote since the last round: comments, replies and answers.
pub fn unsent(loaded: &Loaded) -> usize {
    let last = last_round_at(loaded);
    let threads = loaded.threads.iter().filter(|t| {
        t.is_open()
            && (!t.sent_in_round
                || t.replies
                    .last()
                    .is_some_and(|r| !r.author.starts_with("agent@") && r.at.as_str() > last))
    });
    threads.count() + unsent_answers(loaded)
}

impl Round {
    pub fn by_agent(&self) -> bool {
        self.author.starts_with("agent@")
    }

    /// What the round decides, on the files of its request or on the doc.
    pub fn decision(&self) -> Option<Decision> {
        match (&self.request, self.verdict.as_str()) {
            (Some(answer), _) => Some(answer.decision),
            (None, FEEDBACK) => None,
            (None, "approve") => Some(Decision::Approve),
            (None, _) if self.reopen => Some(Decision::Withdraw),
            (None, _) => Some(Decision::SendBack),
        }
    }

    /// The words of the person alone, without what `ag` put in the note.
    pub fn own_note(&self) -> &str {
        match &self.request {
            Some(answer) if self.verdict == FEEDBACK => {
                let said = decision_note(answer, &self.files, "");
                self.note.strip_prefix(&said).unwrap_or(&self.note).trim()
            }
            _ if self.reopen && self.note == REOPEN_NOTE => "",
            _ => &self.note,
        }
    }

    /// Whether it was sent at this time or later, in Unix seconds.
    pub fn is_after(&self, at: i64) -> bool {
        stamp::epoch(&self.at).is_some_and(|sent| sent >= at)
    }

    // Whether the round was sent on this text. A round from before the
    // subject was kept is compared by the doc's git blob, which an
    // approval's own status change already moves, so such an approval
    // never counts for a text: the owner sends it again.
    pub fn covers(&self, subject: &str, blob: &str) -> bool {
        match &self.subject {
            Some(sent) => sent == subject,
            None => !blob.is_empty() && self.blob == blob,
        }
    }
}

pub fn check_id(id: &str) -> Result<()> {
    let ok = id.starts_with("c-")
        && (10..=80).contains(&id.len())
        && id[2..]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-');
    if ok {
        Ok(())
    } else {
        Err(Error::new(format!("{id:?} is not a comment id")))
    }
}

pub fn check_round_id(id: &str) -> Result<()> {
    let ok = id.starts_with("s-")
        && (10..=80).contains(&id.len())
        && id[2..]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-');
    if ok {
        Ok(())
    } else {
        Err(Error::new(format!("{id:?} is not a round id")))
    }
}

/// Whether this is an id that ag gave a round: `s-`, the time to the
/// millisecond and a tag. An older one has a `T` in its time.
pub fn is_round_id(id: &str) -> bool {
    let time = id.get(2..).and_then(|rest| rest.split('-').next());
    let digits = time.unwrap_or_default().replacen('T', "", 1);
    check_round_id(id).is_ok() && digits.len() == 17 && digits.bytes().all(|b| b.is_ascii_digit())
}

pub fn check_question_key(key: &str) -> Result<()> {
    let ok = !key.is_empty()
        && key.len() <= 80
        && !key.starts_with('.')
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if ok {
        Ok(())
    } else {
        Err(Error::new(format!("{key:?} is not a question key")))
    }
}

pub fn new_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!(
        "c-{}-{:x}{:x}{:x}",
        stamp::now().replace(['T', '.', 'Z'], ""),
        std::process::id(),
        nanos,
        next_seq()
    )
}

pub(crate) fn refuse_linked_dir(dir: &Path) -> Result<()> {
    if std::fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(Error::new(format!("{} is a symlink", dir.display())));
    }
    Ok(())
}

pub fn load(dir: &Path) -> Result<Loaded> {
    refuse_linked_dir(dir)?;
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Loaded::default()),
        Err(e) => return Err(e.into()),
    };
    let mut events = Vec::new();
    let mut unreadable = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if path.extension().is_none_or(|e| e != "json") || kind.is_dir() {
            continue;
        }
        if !kind.is_file() {
            unreadable.push(format!("{}: not a plain file", path.display()));
            continue;
        }
        let event = std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|text| serde_json::from_str::<Event>(&text).map_err(|e| e.to_string()))
            .and_then(|event| match &event {
                Event::Round { id: round, .. } | Event::Answer { round, .. } => {
                    check_round_id(round)
                        .map(|()| event)
                        .map_err(|e| e.to_string())
                }
                Event::Comment {
                    ui_target: Some(target),
                    ..
                } => target.validate().map(|()| event).map_err(|e| e.to_string()),
                Event::Question { question, .. } => check_question_key(question)
                    .map(|()| event)
                    .map_err(|e| e.to_string()),
                _ => Ok(event),
            });
        match event {
            Ok(event) => events.push((entry.file_name(), event)),
            Err(e) => unreadable.push(format!("{}: {e}", path.display())),
        }
    }
    unreadable.sort();
    let at = |e: &Event| match e {
        Event::Comment { at, .. }
        | Event::Edit { at, .. }
        | Event::Delete { at, .. }
        | Event::Reply { at, .. }
        | Event::Round { at, .. }
        | Event::Answer { at, .. }
        | Event::Question { at, .. } => at.clone(),
    };
    // Events with one time keep the order of their file names, which the
    // writers number for this.
    events.sort_by(|a, b| (at(&a.1), &a.0).cmp(&(at(&b.1), &b.0)));
    let events: Vec<Event> = events.into_iter().map(|(_, e)| e).collect();
    let mut threads: Vec<Thread> = Vec::new();
    for event in &events {
        if let Event::Comment {
            id,
            at,
            author,
            quote,
            body,
            before,
            after,
            nth,
            section,
            intent,
            ui_target,
            notes,
            ..
        } = event
        {
            threads.push(Thread {
                id: id.clone(),
                at: at.clone(),
                author: author.clone(),
                quote: quote.clone(),
                body: body.clone(),
                before: before.clone(),
                after: after.clone(),
                nth: *nth,
                section: section.clone(),
                intent: intent.clone(),
                ui_target: ui_target.clone(),
                edited: false,
                sent_in_round: false,
                status: "open".to_string(),
                replies: Vec::new(),
                notes: notes.clone(),
            });
        }
    }
    let mut deleted = std::collections::HashSet::new();
    for event in &events {
        match event {
            Event::Edit {
                to, body, notes, ..
            } => {
                if let Some(t) = threads.iter_mut().find(|t| &t.id == to) {
                    t.body = body.clone();
                    t.notes = notes.clone();
                    t.edited = true;
                }
            }
            Event::Delete { to, .. } => {
                deleted.insert(to.clone());
            }
            Event::Reply {
                to,
                at,
                author,
                agent,
                status,
                body,
                imported_from,
                notes,
                ..
            } => {
                if let Some(t) = threads.iter_mut().find(|t| &t.id == to) {
                    t.status = status.clone();
                    t.replies.push(Reply {
                        at: at.clone(),
                        author: author.clone(),
                        agent: agent.clone(),
                        status: status.clone(),
                        body: body.clone(),
                        imported_from: imported_from.clone(),
                        notes: notes.clone(),
                    });
                }
            }
            _ => {}
        }
    }
    threads.retain(|t| !deleted.contains(&t.id));

    let mut rounds: Vec<Round> = events
        .iter()
        .filter_map(|e| match e {
            Event::Round {
                id,
                at,
                author,
                comments,
                blob,
                subject,
                verdict,
                note,
                reopen,
                request,
                files,
            } => Some(Round {
                id: id.clone(),
                at: at.clone(),
                author: author.clone(),
                comments: comments.clone(),
                blob: blob.clone(),
                subject: subject.clone(),
                verdict: verdict
                    .clone()
                    .unwrap_or_else(|| "request_changes".to_string()),
                note: note.clone().unwrap_or_default(),
                answered: false,
                reopen: *reopen,
                request: request.clone(),
                files: files.clone(),
            }),
            _ => None,
        })
        .collect();
    for round in &rounds {
        for cid in &round.comments {
            if let Some(t) = threads.iter_mut().find(|t| &t.id == cid) {
                t.sent_in_round = true;
            }
        }
    }
    for event in &events {
        if let Event::Answer { round, .. } = event
            && let Some(r) = rounds.iter_mut().find(|r| &r.id == round)
        {
            r.answered = true;
        }
    }

    let mut questions: Vec<QuestionAnswer> = Vec::new();
    for event in &events {
        if let Event::Question {
            id,
            question,
            at,
            author,
            choices,
            custom_choice,
            note,
        } = event
        {
            let answer = QuestionAnswer {
                id: id.clone(),
                question: question.clone(),
                at: at.clone(),
                author: author.clone(),
                choices: choices.clone(),
                custom_choice: custom_choice.clone(),
                note: note.clone().unwrap_or_default(),
            };
            if let Some(slot) = questions.iter_mut().find(|q| q.question == *question) {
                *slot = answer;
            } else {
                questions.push(answer);
            }
        }
    }

    Ok(Loaded {
        threads,
        rounds,
        questions,
        unreadable,
    })
}

// Adding the same id twice is a no-op, so a form sent again after a lost
// response does not create a second comment.
pub fn add(dir: &Path, id: &str, author: &str, quote: &str, body: &str) -> Result<String> {
    add_anchored(dir, id, author, quote, body, Anchor::default())
}

fn lock_dir(dir: &Path) -> Result<std::fs::File> {
    refuse_linked_dir(dir)?;
    std::fs::create_dir_all(dir)?;
    let lock = std::fs::File::open(dir)?;
    lock.lock()?;
    Ok(lock)
}

fn dir_missing(dir: &Path) -> Result<bool> {
    refuse_linked_dir(dir)?;
    match std::fs::symlink_metadata(dir) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(Error::io(dir, e)),
    }
}

fn check_existing_comment(path: &Path, id: &str, body: &str, anchor: &Anchor) -> Result<String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| Error::io(path, e))?;
    if !meta.is_file() {
        return Err(Error::new(format!(
            "{} is not a comment file",
            path.display()
        )));
    }
    let same = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Event>(&t).ok())
        .is_some_and(|e| {
            matches!(
                e,
                Event::Comment {
                    body: ref b,
                    ref ui_target,
                    ..
                } if b == body && ui_target == &anchor.ui_target
            )
        });
    if same {
        return Ok(id.to_string());
    }
    Err(if anchor.ui_target.is_some() {
        Error::conflict("this submission id already belongs to another note or target")
    } else {
        Error::invalid(
            "this form was already sent with another text: reload the page and write the comment again",
        )
    })
}

pub fn add_anchored(
    dir: &Path,
    id: &str,
    author: &str,
    quote: &str,
    body: &str,
    anchor: Anchor,
) -> Result<String> {
    add_noted(dir, id, author, quote, body, anchor, Vec::new())
}

// A comment that carries copies of the notes its text references.
pub fn add_noted(
    dir: &Path,
    id: &str,
    author: &str,
    quote: &str,
    body: &str,
    anchor: Anchor,
    notes: Vec<NoteCopy>,
) -> Result<String> {
    check_id(id)?;
    if body.trim().is_empty() {
        return Err(Error::invalid("a comment needs a text"));
    }
    let anchor = anchor.normalized();
    let _lock = lock_dir(dir)?;
    let path = dir.join(format!("{id}.json"));
    // The same id with the same text is a resent form and changes nothing.
    // The same id with another text is a reused form, so it is refused
    // rather than dropped without a word.
    if std::fs::symlink_metadata(&path).is_ok() {
        return check_existing_comment(&path, id, body, &anchor);
    }
    let event = Event::Comment {
        id: id.to_string(),
        at: stamp::now(),
        author: author.to_string(),
        quote: quote.to_string(),
        body: body.to_string(),
        before: anchor.before.clone(),
        after: anchor.after.clone(),
        nth: anchor.nth,
        section: anchor.section.clone(),
        intent: anchor.intent.clone(),
        ui_target: anchor.ui_target.clone(),
        imported_from: None,
        notes,
    };
    if !try_write_event(dir, &path, &event)? {
        return check_existing_comment(&path, id, body, &anchor);
    }
    Ok(id.to_string())
}

pub(crate) fn event_nonce() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("{nanos:08x}-{:04x}", next_seq())
}

pub fn edit(dir: &Path, to: &str, author: &str, body: &str) -> Result<()> {
    edit_noted(dir, to, author, body, Vec::new())
}

// An edit replaces the comment's note copies with those of its new text.
pub fn edit_noted(
    dir: &Path,
    to: &str,
    author: &str,
    body: &str,
    notes: Vec<NoteCopy>,
) -> Result<()> {
    check_id(to)?;
    if body.trim().is_empty() {
        return Err(Error::new("a comment needs a text"));
    }
    if dir_missing(dir)? {
        return Err(Error::new(format!("no comment {to}")));
    }
    let _lock = lock_dir(dir)?;
    let loaded = load(dir)?;
    let thread = loaded
        .threads
        .iter()
        .find(|t| t.id == to)
        .ok_or_else(|| Error::new(format!("no comment {to}")))?;
    if thread.author != author {
        return Err(Error::new("only the comment author can edit it"));
    }
    if thread.sent_in_round {
        return Err(Error::new(
            "this comment was already sent in a review round",
        ));
    }
    let at = stamp::now();
    let path = dir.join(format!(
        "{to}.edit.{}.{}.{}.json",
        at.replace(['T', '.', 'Z'], ""),
        event_nonce(),
        file_tag(author)
    ));
    write_event(
        dir,
        &path,
        &Event::Edit {
            to: to.to_string(),
            at,
            author: author.to_string(),
            body: body.to_string(),
            notes,
        },
    )
}

pub fn delete(dir: &Path, to: &str, author: &str) -> Result<()> {
    check_id(to)?;
    if dir_missing(dir)? {
        return Err(Error::new(format!("no comment {to}")));
    }
    let _lock = lock_dir(dir)?;
    let loaded = load(dir)?;
    let thread = loaded
        .threads
        .iter()
        .find(|t| t.id == to)
        .ok_or_else(|| Error::new(format!("no comment {to}")))?;
    if thread.author != author {
        return Err(Error::new("only the comment author can delete it"));
    }
    if thread.sent_in_round {
        return Err(Error::new(
            "this comment was already sent in a review round",
        ));
    }
    let at = stamp::now();
    let path = dir.join(format!(
        "{to}.delete.{}.{}.{}.json",
        at.replace(['T', '.', 'Z'], ""),
        event_nonce(),
        file_tag(author)
    ));
    write_event(
        dir,
        &path,
        &Event::Delete {
            to: to.to_string(),
            at,
            author: author.to_string(),
        },
    )
}

pub fn reply(
    dir: &Path,
    to: &str,
    author: &str,
    by: Option<&Detected>,
    status: &str,
    body: &str,
) -> Result<()> {
    reply_noted(dir, to, author, by, status, body, Vec::new())
}

// A reply that carries copies of the notes its text references.
pub fn reply_noted(
    dir: &Path,
    to: &str,
    author: &str,
    by: Option<&Detected>,
    status: &str,
    body: &str,
    notes: Vec<NoteCopy>,
) -> Result<()> {
    check_id(to)?;
    if !STATUSES.contains(&status) {
        return Err(Error::invalid(format!(
            "status must be one of {}",
            STATUSES.join(", ")
        )));
    }
    if dir_missing(dir)? {
        return Err(Error::new(format!("no comment {to}")));
    }
    let _lock = lock_dir(dir)?;
    if !load(dir)?.threads.iter().any(|t| t.id == to) {
        return Err(Error::new(format!("no comment {to}")));
    }
    let at = stamp::now();
    let path = dir.join(format!(
        "{to}.reply.{}.{}.{}.json",
        at.replace(['T', '.', 'Z'], ""),
        event_nonce(),
        file_tag(author)
    ));
    write_event(
        dir,
        &path,
        &Event::Reply {
            to: to.to_string(),
            at,
            author: author.to_string(),
            agent: by.map(|d| d.name.clone()),
            session: by.and_then(|d| d.session.clone()),
            status: status.to_string(),
            body: body.to_string(),
            imported_from: None,
            notes,
        },
    )
}

// A Send while a round is open returns that round, so a form sent twice
// gives the agent one round, not two.
pub fn send(dir: &Path, author: &str, blob: &str) -> Result<String> {
    send_verdict(dir, author, blob, "", "request_changes", "")
}

// `subject` is the review subject of the text the round is sent on. An open
// round sent on another text was for an earlier version: a new round
// supersedes it.
pub fn send_verdict(
    dir: &Path,
    author: &str,
    blob: &str,
    subject: &str,
    verdict: &str,
    note: &str,
) -> Result<String> {
    if !VERDICTS.contains(&verdict) {
        return Err(Error::new(format!(
            "verdict must be one of {}",
            VERDICTS.join(", ")
        )));
    }
    let note = note.trim();
    if verdict != "approve" && note.is_empty() && dir_missing(dir)? {
        return Err(Error::invalid("no open comment to send"));
    }
    let _lock = lock_dir(dir)?;
    let loaded = load(dir)?;
    let feedback = verdict == FEEDBACK;
    let already = if feedback {
        unanswered(&loaded)
            .last()
            .filter(|_| note.is_empty() && unsent(&loaded) == 0)
    } else {
        last_decision(&loaded).filter(|r| !r.answered)
    };
    if let Some(round) = already
        && !round.reopen
        && round.covers(subject, blob)
    {
        if feedback || round.verdict == verdict && (note.is_empty() || note == round.note) {
            return Ok(round.id.clone());
        }
        return Err(Error::new(format!(
            "round {} is already open with verdict {}",
            round.id, round.verdict
        )));
    }
    let open = loaded.threads.iter().any(|t| t.is_open());
    if verdict == "request_changes" && !open && note.is_empty() {
        return Err(Error::invalid("no open comment to send"));
    }
    if feedback && !open && unsent_answers(&loaded) == 0 && note.is_empty() {
        return Err(Error::invalid("no open comment or new answer to send"));
    }
    write_round(
        dir,
        &loaded,
        NewRound {
            author,
            blob,
            subject,
            verdict,
            note,
            reopen: false,
            request: None,
            files: Vec::new(),
        },
    )
}

struct NewRound<'a> {
    author: &'a str,
    blob: &'a str,
    subject: &'a str,
    verdict: &'a str,
    note: &'a str,
    reopen: bool,
    request: Option<RequestAnswer>,
    files: Vec<SeenFile>,
}

// Each round carries the comments that are open, whatever it decides. The
// caller holds the lock of the folder.
fn write_round(dir: &Path, loaded: &Loaded, round: NewRound) -> Result<String> {
    let id = format!("s-{}", &new_id()[2..]);
    write_event(
        dir,
        &dir.join(format!("{id}.json")),
        &Event::Round {
            id: id.clone(),
            at: stamp::now(),
            author: round.author.to_string(),
            comments: loaded
                .threads
                .iter()
                .filter(|t| t.is_open())
                .map(|t| t.id.clone())
                .collect(),
            blob: round.blob.to_string(),
            subject: (!round.subject.is_empty()).then(|| round.subject.to_string()),
            verdict: Some(round.verdict.to_string()),
            note: (!round.note.is_empty()).then(|| round.note.to_string()),
            reopen: round.reopen,
            request: round.request,
            files: round.files,
        },
    )?;
    Ok(id)
}

/// An answer of the owner to an approval request that was asked at `asked_at`,
/// in Unix seconds.
pub struct GivenAnswer<'a> {
    pub request: RequestAnswer,
    pub asked_at: i64,
    pub files: Vec<SeenFile>,
    pub note: &'a str,
}

// The owner's answer to an approval request, for `files` as they saw them.
// With `index.md` among them the round decides on the doc, as an Approve or
// a send-back always did. Without it the round is feedback, which decides
// nothing on the doc in any version of `ag`: its note then says the
// decision, for a client that does not read `request`. The same answer to
// the same request is one round while it is still the latest on each file, so
// a second press after a stop writes none: see `repeats`.
pub fn send_decision(
    dir: &Path,
    author: &str,
    blob: &str,
    subject: &str,
    given: GivenAnswer,
) -> Result<String> {
    let GivenAnswer {
        request,
        asked_at,
        files,
        note,
    } = given;
    let note = note.trim();
    if request.decision == Decision::SendBack && note.is_empty() {
        return Err(Error::invalid(
            "say in a note what has to change before you approve it",
        ));
    }
    let _lock = lock_dir(dir)?;
    let loaded = load(dir)?;
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    let of = Some((request.id, asked_at));
    if let Some(round) = repeats(&loaded, of, request.decision, &paths, note)
        && round.files == files
    {
        return Ok(round.id.clone());
    }
    let on_doc = files.iter().any(|f| f.path == crate::docs::INDEX);
    let withdraw = request.decision == Decision::Withdraw;
    let said;
    let note = if on_doc {
        if withdraw && note.is_empty() {
            REOPEN_NOTE
        } else {
            note
        }
    } else {
        said = decision_note(&request, &files, note);
        &said
    };
    write_round(
        dir,
        &loaded,
        NewRound {
            author,
            blob,
            subject,
            verdict: match request.decision {
                _ if !on_doc => FEEDBACK,
                Decision::Approve => "approve",
                Decision::SendBack | Decision::Withdraw => "request_changes",
            },
            note,
            reopen: withdraw && on_doc,
            request: Some(request),
            files,
        },
    )
}

/// The round that holds this very answer already, from a press that stopped
/// before the end: the latest decision on each of the files, for the same
/// request, or for none. `request` is its number and when it was asked, since
/// a database from a backup gives out a number again.
pub fn repeats<'a>(
    loaded: &'a Loaded,
    request: Option<(i64, i64)>,
    decision: Decision,
    paths: &[&str],
    note: &str,
) -> Option<&'a Round> {
    let (round, _) = decision_on(loaded, paths.first()?)?;
    let same = match (&round.request, request) {
        (Some(answer), Some((id, asked_at))) => answer.id == id && round.is_after(asked_at),
        (None, None) => !round.answered,
        _ => false,
    };
    let latest = paths
        .iter()
        .all(|p| decision_on(loaded, p).is_some_and(|(r, _)| r.id == round.id));
    let note = note.trim();
    (same
        && latest
        && round.decision() == Some(decision)
        && (note.is_empty() || note == round.own_note()))
    .then_some(round)
}

pub(crate) fn decision_note(request: &RequestAnswer, files: &[SeenFile], note: &str) -> String {
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    let decided = match request.decision {
        Decision::Approve => "The owner approved",
        Decision::SendBack => "The owner sent back",
        Decision::Withdraw => "The owner took back the approval of",
    };
    format!(
        "{decided} the {} ({}), request {}. {note}",
        request.label,
        paths.join(", "),
        request.id
    )
    .trim()
    .to_string()
}

/// The note a reopen round carries when the owner gives none.
pub const REOPEN_NOTE: &str = "Reopened: the owner took the approval back. Wait for their comments or next round before you build on it.";

// The owner takes an approval back: a request_changes round on the text now,
// which supersedes any round still open, so the approval no longer counts
// (see `review::approval_holds`). It carries the open comments, as any round
// does, and the owner's note or `REOPEN_NOTE`. The agents hear of it, but the
// owner does not wait for them: their own next round supersedes it.
pub fn send_reopen(
    dir: &Path,
    author: &str,
    blob: &str,
    subject: &str,
    note: &str,
) -> Result<String> {
    let note = match note.trim() {
        "" => REOPEN_NOTE,
        note => note,
    };
    let _lock = lock_dir(dir)?;
    let loaded = load(dir)?;
    if let Some(round) = last_decision(&loaded)
        && round.reopen
        && !round.answered
        && (note == REOPEN_NOTE || note == round.note)
    {
        return Ok(round.id.clone());
    }
    write_round(
        dir,
        &loaded,
        NewRound {
            author,
            blob,
            subject,
            verdict: "request_changes",
            note,
            reopen: true,
            request: None,
            files: Vec::new(),
        },
    )
}

pub fn answer_question(
    dir: &Path,
    question: &str,
    author: &str,
    choices: Vec<String>,
    note: &str,
) -> Result<String> {
    answer_question_with_custom(dir, question, author, choices, None, note)
}

pub fn answer_question_with_custom(
    dir: &Path,
    question: &str,
    author: &str,
    choices: Vec<String>,
    custom_choice: Option<&str>,
    note: &str,
) -> Result<String> {
    check_question_key(question)?;
    let mut choices: Vec<String> = choices
        .into_iter()
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty())
        .collect();
    let note = note.trim();
    let custom_choice = custom_choice.map(str::trim);
    if let Some(custom) = custom_choice {
        if custom.is_empty() {
            return Err(Error::new("write your answer before saving"));
        }
        if choices.iter().any(|choice| choice == custom) {
            return Err(Error::new("each selected answer must be different"));
        }
        choices.push(custom.to_string());
    }
    if choices.is_empty() && note.is_empty() {
        return Err(Error::new("pick a choice or write a note"));
    }
    let _lock = lock_dir(dir)?;
    let id = format!("q-{}", &new_id()[2..]);
    let at = stamp::now();
    write_event(
        dir,
        &dir.join(format!("{id}.{}.json", file_tag(author))),
        &Event::Question {
            id: id.clone(),
            question: question.to_string(),
            at,
            author: author.to_string(),
            choices,
            custom_choice: custom_choice.map(str::to_string),
            note: (!note.is_empty()).then(|| note.to_string()),
        },
    )?;
    Ok(id)
}

pub fn answer(dir: &Path, round: &str, author: &str, by: Option<&Detected>) -> Result<()> {
    check_round_id(round)?;
    if dir_missing(dir)? {
        return Err(Error::new(format!("no round {round}")));
    }
    let _lock = lock_dir(dir)?;
    if !load(dir)?.rounds.iter().any(|r| r.id == round) {
        return Err(Error::new(format!("no round {round}")));
    }
    let at = stamp::now();
    write_event(
        dir,
        &dir.join(format!(
            "{round}.answer.{}.{}.{}.json",
            at.replace(['T', '.', 'Z'], ""),
            event_nonce(),
            file_tag(author)
        )),
        &Event::Answer {
            round: round.to_string(),
            at,
            author: author.to_string(),
            agent: by.map(|d| d.name.clone()),
            session: by.and_then(|d| d.session.clone()),
        },
    )
}

pub(crate) fn file_tag(author: &str) -> String {
    author
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

fn try_write_event(dir: &Path, path: &Path, event: &impl Serialize) -> Result<bool> {
    refuse_linked_dir(dir)?;
    std::fs::create_dir_all(dir)?;
    let text = serde_json::to_string_pretty(event).map_err(|e| Error::new(e.to_string()))?;
    match crate::fs_util::create_atomic(path, format!("{text}\n").as_bytes()) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn write_event(dir: &Path, path: &Path, event: &impl Serialize) -> Result<()> {
    refuse_linked_dir(dir)?;
    std::fs::create_dir_all(dir)?;
    let text = serde_json::to_string_pretty(event).map_err(|e| Error::new(e.to_string()))?;
    crate::fs_util::create_atomic(path, format!("{text}\n").as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(author: &str, replies: &[&str]) -> Thread {
        Thread {
            id: "c-0000000000".to_string(),
            at: String::new(),
            author: author.to_string(),
            quote: String::new(),
            body: String::new(),
            before: None,
            after: None,
            nth: None,
            section: None,
            intent: None,
            ui_target: None,
            edited: false,
            sent_in_round: false,
            status: "open".to_string(),
            replies: replies
                .iter()
                .map(|a| Reply {
                    at: String::new(),
                    author: a.to_string(),
                    agent: None,
                    status: "open".to_string(),
                    body: String::new(),
                    imported_from: None,
                    notes: Vec::new(),
                })
                .collect(),
            notes: Vec::new(),
        }
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "a3t-comments-{tag}-{}-{}",
            std::process::id(),
            new_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("plan.comments")
    }

    #[test]
    fn ui_target_survives_a_comment_event_roundtrip() {
        let event = serde_json::json!({
            "kind": "comment", "id": "c-picksearch", "at": "", "author": "sam",
            "quote": "", "body": "Show the shortcut",
            "ui_target": {"route": "/", "label": "Search docs", "key": "open-search", "item": "", "tab": ""}
        });
        let decoded: Event = serde_json::from_value(event.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(decoded).unwrap()["ui_target"],
            event["ui_target"]
        );
    }

    fn decide(
        dir: &Path,
        id: i64,
        label: &str,
        decision: Decision,
        files: &[(&str, &str)],
        note: &str,
    ) -> Result<String> {
        send_decision(
            dir,
            "sam",
            "abcdef1234",
            "subject",
            GivenAnswer {
                request: RequestAnswer {
                    id,
                    label: label.into(),
                    decision,
                },
                asked_at: 0,
                files: files
                    .iter()
                    .map(|(path, sha)| SeenFile {
                        path: path.to_string(),
                        sha: sha.to_string(),
                    })
                    .collect(),
                note,
            },
        )
    }

    #[test]
    fn a_decision_on_a_file_decides_nothing_on_the_doc() {
        let dir = scratch("decision");
        let adr = [("adr/001.md", "a1")];
        let plan = decide(
            &dir,
            1,
            "plan",
            Decision::Approve,
            &[("index.md", "i1")],
            "",
        )
        .unwrap();
        let back = decide(&dir, 2, "storage decision", Decision::SendBack, &adr, " ");
        assert!(back.is_err(), "a send-back says what has to change");
        let yes = decide(&dir, 2, "storage decision", Decision::Approve, &adr, "Good").unwrap();
        let again = decide(&dir, 2, "storage decision", Decision::Approve, &adr, "").unwrap();
        assert_eq!(again, yes, "one answer is one round");
        let again = decide(&dir, 2, "storage decision", Decision::Approve, &adr, "Good").unwrap();
        assert_eq!(again, yes, "one answer is one round");
        let taken = decide(&dir, 2, "storage decision", Decision::Withdraw, &adr, "").unwrap();

        let loaded = load(&dir).unwrap();
        assert_eq!(
            loaded.rounds.iter().map(|r| &r.id).collect::<Vec<_>>(),
            [&plan, &yes, &taken]
        );
        assert_eq!(last_decision(&loaded).unwrap().id, plan);
        assert_eq!(loaded.rounds[1].verdict, FEEDBACK);
        assert_eq!(
            loaded.rounds[1].note,
            "The owner approved the storage decision (adr/001.md), request 2. Good"
        );
        assert_eq!(loaded.rounds[1].files[0].sha, "a1");
        assert_eq!(
            unanswered(&loaded).count(),
            3,
            "the agent reads each of them"
        );
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn a_second_press_is_the_same_round_only_while_that_round_is_the_latest() {
        let dir = scratch("second-press");
        let adr = [("adr/001.md", "a1")];
        let yes = decide(&dir, 1, "adr", Decision::Approve, &adr, "").unwrap();
        assert!(
            repeats(
                &load(&dir).unwrap(),
                Some((1, 0)),
                Decision::Approve,
                &["adr/001.md"],
                ""
            )
            .is_some()
        );
        decide(&dir, 2, "adr", Decision::SendBack, &adr, "Say why.").unwrap();
        assert!(
            repeats(
                &load(&dir).unwrap(),
                Some((1, 0)),
                Decision::Approve,
                &["adr/001.md"],
                ""
            )
            .is_none()
        );
        let again = decide(&dir, 1, "adr", Decision::Approve, &adr, "").unwrap();
        assert_ne!(
            again, yes,
            "an earlier yes is no answer to a later send-back"
        );
        // Nor is a round from before the question was asked.
        assert!(
            repeats(
                &load(&dir).unwrap(),
                Some((1, i64::MAX)),
                Decision::Approve,
                &["adr/001.md"],
                ""
            )
            .is_none()
        );
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn a_reopen_that_was_written_already_is_one_round() {
        let dir = scratch("reopen-twice");
        send_verdict(&dir, "sam", "abc", "s", "approve", "").unwrap();
        let one = send_reopen(&dir, "sam", "abc", "s", "").unwrap();
        assert_eq!(send_reopen(&dir, "sam", "abc", "s", "").unwrap(), one);
        assert_ne!(send_reopen(&dir, "sam", "abc", "s", "Wait.").unwrap(), one);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn a_round_from_before_requests_still_reads_and_writes_the_same() {
        let old = serde_json::json!({
            "kind": "round", "id": "s-20261204100000011-abc", "at": "t", "author": "sam",
            "comments": [], "blob": "abc", "subject": "s", "verdict": "approve"
        });
        let event: Event = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(serde_json::to_value(event).unwrap(), old);
    }

    #[test]
    fn a_round_stays_open_until_an_agent_answers_it() {
        let dir = scratch("round");
        let c = add(&dir, &new_id(), "sam", "", "tighten step 2").unwrap();
        assert!(open_round(&load(&dir).unwrap()).is_none());
        let round = send(&dir, "sam", "0123abcd").unwrap();
        let loaded = load(&dir).unwrap();
        let open = open_round(&loaded).unwrap();
        assert_eq!(open.id, round);
        assert_eq!(open.comments, vec![c]);
        assert_eq!(open.blob, "0123abcd");
        assert_eq!(open.verdict, "request_changes");
        answer(&dir, &round, "agent@alpha", None).unwrap();
        assert!(open_round(&load(&dir).unwrap()).is_none());
        assert!(answer(&dir, "s-unknown-round", "agent@alpha", None).is_err());
    }

    #[test]
    fn an_imported_event_keeps_its_source_and_a_plain_one_has_none() {
        let plain = r#"{"kind":"comment","id":"c-0000000000","at":"20261203T000000.000Z","author":"sam","quote":"","body":"x"}"#;
        let Event::Comment { imported_from, .. } = serde_json::from_str(plain).unwrap() else {
            panic!("not a comment");
        };
        assert_eq!(imported_from, None);
        let event = Event::Comment {
            id: "c-0000000000".to_string(),
            at: String::new(),
            author: "sam".to_string(),
            quote: String::new(),
            body: "x".to_string(),
            before: None,
            after: None,
            nth: None,
            section: None,
            intent: None,
            ui_target: None,
            imported_from: Some("other-tool".to_string()),
            notes: Vec::new(),
        };
        let text = serde_json::to_string(&event).unwrap();
        assert!(text.contains(r#""imported_from":"other-tool""#), "{text}");
        let written =
            serde_json::to_string(&serde_json::from_str::<Event>(plain).unwrap()).unwrap();
        assert!(!written.contains("imported_from"), "{written}");
    }

    #[test]
    fn the_last_word_decides_who_a_thread_waits_on() {
        assert!(thread("agent@alpha", &[]).waits_on_owner());
        assert!(!thread("sam", &[]).waits_on_owner());
        assert!(thread("sam", &["agent@alpha"]).waits_on_owner());
        assert!(!thread("agent@alpha", &["sam"]).waits_on_owner());
        let mut addressed = thread("sam", &[]);
        addressed.status = "addressed".to_string();
        assert!(addressed.waits_on_owner());
    }

    #[test]
    fn anchored_comment_roundtrips_and_unsent_drafts_can_be_edited_or_deleted() {
        let dir = scratch("anchor");
        let id = add_anchored(
            &dir,
            &new_id(),
            "sam",
            "batch of 500",
            "Make it 200",
            Anchor {
                before: Some("Rows move in ".to_string()),
                after: Some(" items.".to_string()),
                nth: Some(2),
                section: Some("design".to_string()),
                intent: Some("delete".to_string()),
                ui_target: None,
            },
        )
        .unwrap();
        let loaded = load(&dir).unwrap();
        let t = &loaded.threads[0];
        assert_eq!(t.before.as_deref(), Some("Rows move in"));
        assert_eq!(t.after.as_deref(), Some("items."));
        assert_eq!(t.nth, Some(2));
        assert_eq!(t.section.as_deref(), Some("design"));
        assert_eq!(t.intent.as_deref(), Some("delete"));
        assert!(!t.sent_in_round);

        edit(&dir, &id, "sam", "Make it 100").unwrap();
        let loaded = load(&dir).unwrap();
        assert_eq!(loaded.threads[0].body, "Make it 100");
        assert!(loaded.threads[0].edited);
        assert!(edit(&dir, &id, "other", "nope").is_err());

        send(&dir, "sam", "0123abcd").unwrap();
        assert!(edit(&dir, &id, "sam", "too late").is_err());
        assert!(delete(&dir, &id, "sam").is_err());

        let draft = add(&dir, &new_id(), "sam", "", "remove me").unwrap();
        delete(&dir, &draft, "sam").unwrap();
        let loaded = load(&dir).unwrap();
        assert!(!loaded.threads.iter().any(|t| t.id == draft));
    }

    #[test]
    fn approve_verdict_works_with_zero_comments_and_question_answers_latest_wins() {
        let dir = scratch("verdict");
        let r = send_verdict(&dir, "sam", "abcdef1234", "", "approve", "Looks solid").unwrap();
        let loaded = load(&dir).unwrap();
        assert_eq!(loaded.rounds[0].id, r);
        assert_eq!(loaded.rounds[0].verdict, "approve");
        assert_eq!(loaded.rounds[0].note, "Looks solid");

        answer_question(&dir, "storage-mode", "sam", vec!["Option A".into()], "").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        answer_question(
            &dir,
            "storage-mode",
            "sam",
            vec!["Option B".into()],
            "safer",
        )
        .unwrap();
        let loaded = load(&dir).unwrap();
        assert_eq!(loaded.questions.len(), 1);
        assert_eq!(loaded.questions[0].choices, vec!["Option B"]);
        assert_eq!(loaded.questions[0].note, "safer");
    }

    #[test]
    fn rapid_ids_and_replies_never_collide() {
        let dir = scratch("rapid");
        let ids: std::collections::BTreeSet<String> = (0..16).map(|_| new_id()).collect();
        assert_eq!(ids.len(), 16);
        let first = ids.iter().next().unwrap();
        add(&dir, first, "sam", "", "body").unwrap();
        for i in 0..8 {
            reply(&dir, first, "agent@alpha", None, "open", &format!("r{i}")).unwrap();
        }
        let loaded = load(&dir).unwrap();
        assert_eq!(loaded.threads[0].replies.len(), 8);
    }

    #[test]
    fn concurrent_send_verdict_and_add_anchored_stay_idempotent() {
        let dir = scratch("concurrent-send");
        let cid = new_id();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let d = dir.clone();
            let id = cid.clone();
            let b = barrier.clone();
            handles.push(std::thread::spawn(move || {
                b.wait();
                add_anchored(&d, &id, "sam", "", "same body", Anchor::default()).unwrap()
            }));
        }
        let added: std::collections::BTreeSet<String> =
            handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(added.len(), 1);

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let d = dir.clone();
            let b = barrier.clone();
            handles.push(std::thread::spawn(move || {
                b.wait();
                send_verdict(&d, "sam", "abcdef1234", "", "request_changes", "").unwrap()
            }));
        }
        let rounds: std::collections::BTreeSet<String> =
            handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(rounds.len(), 1, "expected 1 round, got {rounds:?}");
        let loaded = load(&dir).unwrap();
        assert_eq!(loaded.rounds.len(), 1);
    }
}
