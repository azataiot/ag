use crate::comments::{self, Decision, Loaded, QuestionAnswer, Round, Thread};
use crate::docs::{self, Scope};
use crate::server::db::{DocRequest, RequestFile};
use crate::{Error, Home, Result};
use serde::{Deserialize, Serialize};

pub enum Outcome {
    Round {
        round: Box<Round>,
        threads: Vec<Thread>,
        questions: Vec<QuestionAnswer>,
        warnings: Vec<String>,
    },
    Ended(String),
}

const IN_REVIEW: [&str; 3] = ["draft", "in_discussion", "awaiting_approval"];

fn round_outcome(loaded: Loaded, mut round: Round, more: usize) -> Outcome {
    // In the note, since each version of `ag` prints that to the agent.
    if more > 0 {
        let next = format!(
            "(The owner sent {more} more after this. Run `ag review` again after `--done`, before you go on.)"
        );
        round.note = format!("{} {next}", round.note).trim().to_string();
    }
    let threads: Vec<Thread> = loaded
        .threads
        .iter()
        .filter(|t| round.comments.contains(&t.id))
        .cloned()
        .collect();
    // An event file that does not read may be the answer to this
    // round, so the agent sees it rather than a silent gap.
    let mut warnings = loaded.unreadable;
    warnings.extend(
        round
            .comments
            .iter()
            .filter(|id| !threads.iter().any(|t| &&t.id == id))
            .map(|id| format!("{id}: named by the round, but not found")),
    );
    Outcome::Round {
        round: Box::new(round),
        threads,
        questions: loaded.questions,
        warnings,
    }
}

// The text a round must have been sent on to count for this doc: its
// review subject and git blob now.
struct Now {
    subject: String,
    blob: String,
}

impl Now {
    fn of(doc: &docs::Doc) -> Result<Now> {
        Ok(Now {
            subject: docs::review_subject(&docs::read(doc)?),
            blob: docs::blob(doc).unwrap_or_default(),
        })
    }

    fn covered_by(&self, round: &Round) -> bool {
        round.covers(&self.subject, &self.blob)
    }
}

// The rounds that wait for an agent, the oldest first, without an approval
// sent on an earlier text. Such an approval is for another subject: the
// owner approves the new text again.
fn waiting<'a>(now: &'a Now, loaded: &'a Loaded) -> impl Iterator<Item = &'a Round> {
    comments::unanswered(loaded).filter(|r| r.verdict != "approve" || now.covered_by(r))
}

// The rounds that an agent reads, the oldest first, so that `--done` closes
// the one it read: see `next_to_close`. The end of the list that tells it
// nothing is left out: a yes with no note on an earlier text, and on a doc
// that left review every decision with no note.
fn to_read<'a>(now: &Now, loaded: &'a Loaded, ended: bool) -> Vec<&'a Round> {
    let mut all = comments::unclosed(loaded);
    let latest = comments::last_decision(loaded).map(|r| &r.id);
    while let Some(round) = all.last() {
        let stands = Some(&round.id) == latest && now.covered_by(round);
        let bare = round.verdict != comments::FEEDBACK && round.own_note().is_empty();
        if !bare || !ended && (round.verdict != "approve" || stands) {
            break;
        }
        all.pop();
    }
    all
}

fn next_to_close(loaded: &Loaded) -> Option<&Round> {
    comments::unclosed(loaded).into_iter().next()
}

// A round as an agent gets it. What it decided is said as it stands now, for
// each file: a later decision can replace it, and a yes ends when the bytes
// change. What no longer decides on the doc's text comes as feedback, so no
// version of `ag` takes it for the one that counts. The note says so too,
// since each version prints that.
fn told(doc: &docs::Doc, loaded: &Loaded, round: &Round) -> Round {
    let mut told = round.clone();
    let Some(decision) = round.decision() else {
        return told;
    };
    let paths: Vec<&str> = match round.files.as_slice() {
        [] => vec![docs::INDEX],
        files => files.iter().map(|f| f.path.as_str()).collect(),
    };
    let gap = |path: &&str| {
        let state = file_state(doc, loaded, path);
        let latest = comments::decision_on(loaded, path).is_some_and(|(r, _)| r.id == round.id);
        match (latest, state) {
            (false, _) => Some(replaced(path, state)),
            (true, FileState::Edited) => Some(format!("{path}: {}", state.as_str())),
            _ => None,
        }
    };
    let gaps: Vec<String> = paths.iter().filter_map(gap).collect();
    if gaps.is_empty() {
        return told;
    }
    let gaps = gaps.join(", ");
    let on_text = paths.contains(&docs::INDEX);
    let text_stands = on_text && gap(&docs::INDEX).is_none();
    told.files.retain(|f| gap(&f.path.as_str()).is_none());
    if on_text && !text_stands {
        told.verdict = comments::FEEDBACK.to_string();
        told.reopen = false;
    }
    if let Some(answer) = round.request.as_ref().filter(|_| !told.files.is_empty()) {
        let said = if text_stands {
            round.note.clone()
        } else {
            comments::decision_note(answer, &told.files, round.own_note())
        };
        told.note = format!("{said} (It does not hold for {gaps}.)")
            .trim()
            .to_string();
        return told;
    }
    let was = match decision {
        Decision::Approve => "a yes",
        Decision::SendBack => "a send back",
        Decision::Withdraw => "a withdrawal of a yes",
    };
    let about = match &round.request {
        Some(answer) => format!("the {}, request {}", answer.label, answer.id),
        None => "the text".to_string(),
    };
    told.note = format!(
        "This answer does not count any more, so do not act on it as the one that does ({gaps}). It was {was} on {about}. {}",
        match round.own_note() {
            "" => String::new(),
            note => format!("Its note: {note}"),
        }
    )
    .trim()
    .to_string();
    told.request = None;
    told
}

pub fn open_for<'a>(doc: &docs::Doc, loaded: &'a Loaded) -> Option<&'a Round> {
    let now = Now::of(doc).ok()?;
    to_read(&now, loaded, false).into_iter().next()
}

// Whether the agents still have a round to read. The owner does not wait on
// their own Reopen: the page offers the next round at once.
pub fn is_sent(doc: &docs::Doc, loaded: &Loaded) -> bool {
    Now::of(doc).is_ok_and(|now| waiting(&now, loaded).any(|r| !r.reopen))
}

// Whether a decision on the text now still waits for an agent to read it, so
// the owner cannot send another one yet.
pub fn is_deciding(doc: &docs::Doc, loaded: &Loaded) -> bool {
    comments::last_decision(loaded).is_some_and(|r| {
        !r.answered && !r.reopen && Now::of(doc).is_ok_and(|now| now.covered_by(r))
    })
}

// The approval that stands: the latest decision, when it approves. A later
// round that sends the doc back, such as the owner's Reopen, takes the
// approval back. Feedback does not.
fn standing_approval(loaded: &Loaded) -> Option<&Round> {
    comments::last_decision(loaded).filter(|r| r.verdict == "approve")
}

/// Whether the owner approved the doc's text, this one or an earlier one, and
/// has not taken that back.
pub fn approval_stands(loaded: &Loaded) -> bool {
    standing_approval(loaded).is_some()
}

// Whether the owner approved an earlier text of the doc than the one now. A
// round from before the subject was kept cannot tell.
pub fn approval_is_stale(doc: &docs::Doc, loaded: &Loaded) -> bool {
    let Ok(now) = Now::of(doc) else {
        return false;
    };
    standing_approval(loaded).is_some_and(|r| r.subject.is_some() && !now.covered_by(r))
}

// Whether the doc's `approved` status is backed by an approval sent on its
// text now. An agent that writes a new version keeps the old status line,
// and a status line is text anyone can write, so only a round counts.
pub fn approval_holds(doc: &docs::Doc, loaded: &Loaded) -> bool {
    let Ok(now) = Now::of(doc) else {
        return false;
    };
    standing_approval(loaded).is_some_and(|r| now.covered_by(r))
}

/// Whether the approval that stands is for this text, which is not written
/// yet.
pub fn approval_covers(loaded: &Loaded, text: &str) -> bool {
    let now = Now {
        subject: docs::review_subject(text),
        blob: crate::server::history::text_id(text.as_bytes()),
    };
    standing_approval(loaded).is_some_and(|r| now.covered_by(r))
}

/// Where one file of a doc stands: the owner's latest decision that names it,
/// against its bytes now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileState {
    Undecided,
    Approved,
    // Approved, and changed since.
    Edited,
    SentBack,
    Withdrawn,
}

impl FileState {
    pub fn as_str(self) -> &'static str {
        match self {
            FileState::Undecided => "not approved",
            FileState::Approved => "approved",
            FileState::Edited => "approved, then edited",
            FileState::SentBack => "sent back",
            FileState::Withdrawn => "approval withdrawn",
        }
    }
}

/// Whether the latest decision on this file is the answer to this request. A
/// number alone does not say so: a database from a backup gives it out again,
/// for another doc or another question.
pub fn answered_by(loaded: &Loaded, path: &str, request: &DocRequest) -> bool {
    comments::decision_on(loaded, path).is_some_and(|(round, _)| {
        round.request.as_ref().is_some_and(|r| r.id == request.id)
            && round.is_after(request.created_at)
            && request.names(path)
            && round.files.iter().all(|f| request.names(&f.path))
    })
}

/// What a card asks, and the decision that stood on each file while it was
/// shown. An answer names it, so a card from before any of that changed
/// answers nothing.
pub fn question_key(loaded: &Loaded, label: &str, why: &str, paths: &[&str]) -> String {
    let mut all = vec![label, why];
    for path in paths {
        let stood = comments::decision_on(loaded, path);
        all.extend([*path, stood.map_or("", |(round, _)| round.id.as_str())]);
    }
    docs::bytes_hash(all.join("\0").as_bytes())
}

/// Every file of the doc that a person decided on, `index.md` included.
pub fn decided_files(loaded: &Loaded) -> Vec<String> {
    let mut paths: Vec<String> = loaded
        .rounds
        .iter()
        .flat_map(|r| r.files.iter().map(|f| f.path.clone()))
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

/// A file that is gone or cannot be read has no approval that holds.
pub fn file_state(doc: &docs::Doc, loaded: &Loaded, path: &str) -> FileState {
    let Some((round, decision)) = comments::decision_on(loaded, path) else {
        return FileState::Undecided;
    };
    match decision {
        Decision::SendBack => FileState::SentBack,
        Decision::Withdraw => FileState::Withdrawn,
        Decision::Approve => {
            let same = if path == docs::INDEX {
                Now::of(doc).is_ok_and(|now| now.covered_by(round))
            } else {
                docs::file_hash(doc, path)
                    .is_ok_and(|sha| round.files.iter().any(|f| f.path == path && f.sha == sha))
            };
            if same {
                FileState::Approved
            } else {
                FileState::Edited
            }
        }
    }
}

/// An approval request with what became of its files.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestNow {
    #[serde(flatten)]
    pub request: DocRequest,
    // Whether the yes counts for every named file as it is now.
    pub holds: bool,
    // Each file whose yes does not count, with the reason.
    #[serde(default)]
    pub gaps: Vec<String>,
}

fn replaced(path: &str, now: FileState) -> String {
    format!("{path}: a later answer replaced it, {}", now.as_str())
}

pub fn request_now(doc: &docs::Doc, loaded: &Loaded, request: DocRequest) -> RequestNow {
    let approved = request.outcome() == "approved";
    let gap = |f: &RequestFile| {
        let state = file_state(doc, loaded, &f.path);
        if approved && state != FileState::Undecided && !answered_by(loaded, &f.path, &request) {
            return Some(replaced(&f.path, state));
        }
        let other = approved && docs::file_hash(doc, &f.path).ok() != f.decided;
        match state {
            FileState::Approved if other => Some(FileState::Edited),
            FileState::Approved => None,
            state => Some(state),
        }
        .map(|state| format!("{}: {}", f.path, state.as_str()))
    };
    let gaps: Vec<String> = request.files.iter().filter_map(gap).collect();
    RequestNow {
        holds: approved && gaps.is_empty(),
        request,
        gaps,
    }
}

/// The approval that holds on the doc's text, as a migration must keep it.
pub fn approval_of(doc: &docs::Doc) -> Result<docs::Approval> {
    // A flat doc, which only an older store has, keeps its comments beside it.
    let comments_dir = if doc.path.file_name().is_some_and(|n| n == docs::INDEX) {
        doc.comments_dir()
    } else {
        doc.path.with_extension("comments")
    };
    let loaded = comments::load(&comments_dir)?;
    let Some(round) = standing_approval(&loaded) else {
        return Ok(docs::Approval::None);
    };
    Ok(match (Now::of(doc)?.covered_by(round), &round.subject) {
        (false, _) => docs::Approval::None,
        (true, Some(_)) => docs::Approval::OfText,
        (true, None) => docs::Approval::OfBytes,
    })
}

fn pending_round(doc: &docs::Doc) -> Result<Option<Outcome>> {
    let status = doc.meta.get("status");
    let loaded = comments::load(&doc.comments_dir())?;
    let now = Now::of(doc)?;
    let ended = status.filter(|s| !IN_REVIEW.contains(&s.as_str()) && *s != "approved");
    // Feedback is for the agent whatever the owner decided on the doc, and so
    // is a note.
    let queue = to_read(&now, &loaded, ended.is_some());
    if let Some(round) = queue.first() {
        let (round, more) = (told(doc, &loaded, round), queue.len() - 1);
        return Ok(Some(round_outcome(loaded, round, more)));
    }
    if let Some(status) = ended {
        return Ok(Some(Outcome::Ended(status.clone())));
    }
    // An approval counts only for the text it was sent on. One sent on an
    // earlier version is for another subject: the wait goes on until the
    // owner sends a round on this text.
    if status.is_some_and(|s| s == "approved")
        && standing_approval(&loaded).is_some_and(|r| now.covered_by(r))
    {
        return Ok(Some(Outcome::Ended("approved".to_string())));
    }
    Ok(None)
}

// Whether a doc has a round to answer or has left review, without waiting:
// the ag server holds the only copy, so there is nothing to pull.
pub fn check(home: &Home, scope: Scope, name: &str) -> Result<Option<Outcome>> {
    match docs::find(home, scope, name) {
        Ok(doc) => pending_round(&doc),
        Err(e)
            if matches!(scope, Scope::User)
                && name == crate::ui_feedback::NAME
                && e.kind() == crate::ErrorKind::NotFound
                && crate::ui_feedback::queue(home)?.is_none() =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// Closes the round that the agent read, or the oldest open one for an `ag`
/// that does not name it. A call that closes nothing is an error.
pub fn done(
    home: &Home,
    scope: Scope,
    name: &str,
    round: Option<&str>,
    author: &str,
    by: Option<&crate::agent::Detected>,
) -> Result<String> {
    let doc = docs::find(home, scope, name)?;
    let dir = doc.comments_dir();
    let loaded = comments::load(&dir)?;
    let round = match round {
        Some(id) => loaded.rounds.iter().find(|r| r.id == id).ok_or_else(|| {
            Error::not_found(format!(
                "{name} has no round {id:?}: read the open one with `ag review`"
            ))
        })?,
        None => {
            next_to_close(&loaded).ok_or_else(|| Error::new(format!("{name} has no open round")))?
        }
    };
    if round.answered {
        return Err(Error::conflict(format!(
            "round {} of {name} was answered before, so this closed nothing. Read the open round with `ag review`, and close it by its id: `ag review {name} --done <id>`",
            round.id
        )));
    }
    comments::answer(&dir, &round.id, author, by)?;
    Ok(round.id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::comments::{GivenAnswer, RequestAnswer, SeenFile, send_decision, send_verdict};
    use crate::server::db::{ApprovalState, RequestFile};

    fn plan(dir: &std::path::Path) -> docs::Doc {
        let folder = dir.join("plan");
        std::fs::create_dir_all(folder.join("adr")).unwrap();
        std::fs::write(
            folder.join("index.md"),
            "---\ntitle: Plan\nstatus: awaiting_approval\nwork: not_started\n---\n\nStep one.\n",
        )
        .unwrap();
        std::fs::write(folder.join("adr/001.md"), "Use files.\n").unwrap();
        docs::Doc {
            name: "plan".into(),
            path: folder.join("index.md"),
            meta: docs::frontmatter(&std::fs::read_to_string(folder.join("index.md")).unwrap()),
        }
    }

    fn decide(doc: &docs::Doc, id: i64, decision: Decision, paths: &[&str]) {
        send_decision(
            &doc.comments_dir(),
            "Ana",
            &docs::blob(doc).unwrap(),
            &docs::file_hash(doc, docs::INDEX).unwrap(),
            GivenAnswer {
                request: RequestAnswer {
                    id,
                    label: "thing".into(),
                    decision,
                },
                asked_at: 0,
                files: paths
                    .iter()
                    .map(|p| SeenFile {
                        path: p.to_string(),
                        sha: docs::file_hash(doc, p).unwrap(),
                    })
                    .collect(),
                note: "note",
            },
        )
        .unwrap();
    }

    #[test]
    fn a_yes_holds_for_each_named_file_until_that_file_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let doc = plan(tmp.path());
        let adr = doc.dir().join("adr/001.md");
        let state = |path: &str| {
            let loaded = comments::load(&doc.comments_dir()).unwrap();
            file_state(&doc, &loaded, path)
        };
        assert_eq!(state("adr/001.md"), FileState::Undecided);
        decide(&doc, 1, Decision::Approve, &["adr/001.md"]);
        assert_eq!(state("adr/001.md"), FileState::Approved);
        assert_eq!(
            state("index.md"),
            FileState::Undecided,
            "a yes on a file is none on the plan"
        );
        decide(&doc, 2, Decision::Approve, &["index.md"]);
        std::fs::write(&adr, "Use tables.\n").unwrap();
        assert_eq!(state("adr/001.md"), FileState::Edited);
        assert_eq!(state("index.md"), FileState::Approved);

        let text = std::fs::read_to_string(&doc.path).unwrap();
        let moved = text
            .replace("not_started", "in_progress")
            .replace("awaiting_approval", "approved");
        std::fs::write(&doc.path, &moved).unwrap();
        assert_eq!(state("index.md"), FileState::Approved);
        std::fs::write(&doc.path, moved.replace("one", "two")).unwrap();
        assert_eq!(state("index.md"), FileState::Edited);

        decide(&doc, 3, Decision::Approve, &["adr/001.md", "index.md"]);
        assert_eq!(state("adr/001.md"), FileState::Approved);
        assert_eq!(state("index.md"), FileState::Approved);
        decide(&doc, 3, Decision::Withdraw, &["adr/001.md", "index.md"]);
        assert_eq!(state("adr/001.md"), FileState::Withdrawn);
        assert_eq!(state("index.md"), FileState::Withdrawn);
        std::fs::remove_file(&adr).unwrap();
        decide(&doc, 4, Decision::SendBack, &["index.md"]);
        assert_eq!(state("index.md"), FileState::SentBack);
    }

    #[test]
    fn an_approval_from_before_requests_counts_for_the_text_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let doc = plan(tmp.path());
        let subject = docs::file_hash(&doc, docs::INDEX).unwrap();
        send_verdict(&doc.comments_dir(), "Ana", "", &subject, "approve", "").unwrap();
        let loaded = comments::load(&doc.comments_dir()).unwrap();
        assert_eq!(file_state(&doc, &loaded, "index.md"), FileState::Approved);
        assert_eq!(
            file_state(&doc, &loaded, "adr/001.md"),
            FileState::Undecided
        );
        assert!(!answered_by(
            &loaded,
            "index.md",
            &row(&doc, 1, &["index.md"])
        ));
    }

    fn row(doc: &docs::Doc, id: i64, paths: &[&str]) -> DocRequest {
        let sha = |p: &&str| docs::file_hash(doc, p).unwrap();
        DocRequest {
            id,
            project: "demo".into(),
            user: false,
            doc: doc.name.clone(),
            label: "thing".into(),
            why: String::new(),
            files: paths
                .iter()
                .map(|p| RequestFile {
                    path: p.to_string(),
                    asked: sha(p),
                    decided: Some(sha(p)),
                })
                .collect(),
            asked_by: "claude".into(),
            person: "Ana".into(),
            session: "s1".into(),
            state: ApprovalState::Used,
            created_at: 0,
            decided_by: None,
            decided_at: None,
            note: None,
            closed: None,
        }
    }

    fn loaded(doc: &docs::Doc) -> Loaded {
        comments::load(&doc.comments_dir()).unwrap()
    }

    fn look(doc: &docs::Doc) -> Option<(String, String)> {
        match pending_round(doc).unwrap()? {
            Outcome::Round { round, .. } => Some((round.verdict.clone(), round.note.clone())),
            Outcome::Ended(status) => Some(("ended".into(), status)),
        }
    }

    fn close(doc: &docs::Doc) -> String {
        let round = next_to_close(&loaded(doc)).unwrap().id.clone();
        comments::answer(&doc.comments_dir(), &round, "agent@dev", None).unwrap();
        round
    }

    #[test]
    fn a_request_holds_only_by_its_own_answer_to_the_file_as_it_is() {
        let tmp = tempfile::tempdir().unwrap();
        let doc = plan(tmp.path());
        let first = row(&doc, 1, &["adr/001.md"]);
        decide(&doc, 1, Decision::Approve, &["adr/001.md"]);
        assert!(request_now(&doc, &loaded(&doc), first.clone()).holds);
        std::fs::write(doc.dir().join("adr/001.md"), "Use tables.\n").unwrap();
        let second = row(&doc, 2, &["adr/001.md"]);
        decide(&doc, 2, Decision::Approve, &["adr/001.md"]);
        let now = request_now(&doc, &loaded(&doc), first);
        assert!(!now.holds);
        assert!(
            now.gaps[0].contains("a later answer replaced it"),
            "{:?}",
            now.gaps
        );
        assert!(request_now(&doc, &loaded(&doc), second.clone()).holds);

        // A number that a restored database gave out again is not this answer.
        let mut reused = second;
        reused.created_at = i64::MAX;
        assert!(!request_now(&doc, &loaded(&doc), reused).holds);
        let mut other = row(&doc, 2, &["index.md"]);
        other.files[0].path = "spec.md".into();
        assert!(!answered_by(&loaded(&doc), "adr/001.md", &other));
    }

    #[test]
    fn a_file_decision_is_told_as_it_stands_when_the_agent_looks() {
        let tmp = tempfile::tempdir().unwrap();
        let doc = plan(tmp.path());
        decide(&doc, 1, Decision::Approve, &["adr/001.md"]);
        let (verdict, note) = look(&doc).unwrap();
        assert_eq!(verdict, "feedback");
        assert_eq!(
            note,
            "The owner approved the thing (adr/001.md), request 1. note"
        );

        std::fs::write(doc.dir().join("adr/001.md"), "Use tables.\n").unwrap();
        let note = look(&doc).unwrap().1;
        assert!(!note.starts_with("The owner approved"), "{note}");
        assert!(note.contains("approved, then edited"), "{note}");

        decide(&doc, 1, Decision::Withdraw, &["adr/001.md"]);
        let note = look(&doc).unwrap().1;
        assert!(!note.starts_with("The owner approved"), "{note}");
        assert!(
            note.contains("approval withdrawn") && note.contains("note"),
            "{note}"
        );
        assert!(note.contains("sent 1 more"), "{note}");
        close(&doc);
        let note = look(&doc).unwrap().1;
        assert!(
            note.starts_with("The owner took back the approval"),
            "{note}"
        );
        close(&doc);
        assert!(look(&doc).is_none());
    }

    #[test]
    fn a_yes_on_a_doc_and_a_file_says_when_the_file_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let doc = plan(tmp.path());
        decide(&doc, 1, Decision::Approve, &["adr/001.md", "index.md"]);
        assert_eq!(look(&doc).unwrap(), ("approve".into(), "note".into()));
        std::fs::write(doc.dir().join("adr/001.md"), "Use tables.\n").unwrap();
        let (verdict, note) = look(&doc).unwrap();
        assert_eq!(verdict, "approve", "the yes on the text holds");
        assert!(note.contains("adr/001.md: approved, then edited"), "{note}");
    }

    // An `ag` that reads the verdict alone must not take it for the doc's.
    #[test]
    fn an_answer_on_a_doc_and_a_file_stands_for_the_file_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let doc = plan(tmp.path());
        decide(&doc, 1, Decision::SendBack, &["adr/001.md", "index.md"]);
        assert_eq!(look(&doc).unwrap().0, "request_changes");
        decide(&doc, 2, Decision::Approve, &["index.md"]);
        let (verdict, note) = look(&doc).unwrap();
        assert_eq!(verdict, "feedback");
        assert!(
            note.starts_with("The owner sent back the thing (adr/001.md), request 1. note"),
            "{note}"
        );
        assert!(
            note.contains("does not hold for index.md: a later answer replaced it"),
            "{note}"
        );
    }

    #[test]
    fn a_note_that_a_later_answer_replaced_is_read_first_and_marked() {
        let tmp = tempfile::tempdir().unwrap();
        let doc = plan(tmp.path());
        let dir = doc.comments_dir();
        let send = |verdict: &str, note: &str| {
            let subject = docs::file_hash(&doc, docs::INDEX).unwrap();
            send_verdict(&dir, "Ana", "", &subject, verdict, note).unwrap()
        };
        let back = send("request_changes", "Name the owner.");
        std::fs::write(
            &doc.path,
            std::fs::read_to_string(&doc.path)
                .unwrap()
                .replace("one", "two"),
        )
        .unwrap();
        let yes = send("approve", "");
        let (verdict, note) = look(&doc).unwrap();
        assert_eq!(verdict, "feedback", "not the answer that counts");
        assert!(note.contains("Name the owner."), "{note}");
        assert!(note.contains("a later answer replaced it"), "{note}");
        assert_eq!(close(&doc), back);
        assert_eq!(look(&doc).unwrap().0, "approve");
        assert_eq!(close(&doc), yes);
        assert!(look(&doc).is_none());
        // What an agent read is over, with all that came before it.
        send("request_changes", "Again.");
        assert!(look(&doc).unwrap().1.contains("Again."));
    }

    #[test]
    fn done_closes_the_answer_that_was_read_when_another_came_meanwhile() {
        let tmp = tempfile::tempdir().unwrap();
        let doc = plan(tmp.path());
        let dir = doc.comments_dir();
        let subject = docs::file_hash(&doc, docs::INDEX).unwrap();
        let read = send_verdict(&dir, "Ana", "", &subject, "approve", "").unwrap();
        assert_eq!(look(&doc).unwrap().0, "approve");
        let back = comments::send_reopen(&dir, "Ana", "", &subject, "Wait for me.").unwrap();
        assert_eq!(close(&doc), read);
        let (verdict, note) = look(&doc).unwrap();
        assert_eq!(
            (verdict.as_str(), note.as_str()),
            ("request_changes", "Wait for me.")
        );
        assert_eq!(close(&doc), back);
    }

    #[test]
    fn a_noted_yes_on_an_earlier_text_is_read_as_no_yes() {
        let tmp = tempfile::tempdir().unwrap();
        let doc = plan(tmp.path());
        decide(&doc, 1, Decision::Approve, &["index.md"]);
        let text = std::fs::read_to_string(&doc.path).unwrap();
        std::fs::write(&doc.path, text.replace("one", "two")).unwrap();
        let (verdict, note) = look(&doc).unwrap();
        assert_eq!(verdict, "feedback");
        assert!(
            note.contains("approved, then edited") && note.contains("note"),
            "{note}"
        );
    }
}
