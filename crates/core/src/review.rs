use crate::comments::{self, Decision, Loaded, QuestionAnswer, Round, Thread};
use crate::docs::{self, Scope};
use crate::server::db::DocRequest;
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

pub fn open_for<'a>(doc: &docs::Doc, loaded: &'a Loaded) -> Option<&'a Round> {
    let now = Now::of(doc).ok()?;
    let id = waiting(&now, loaded).next()?.id.clone();
    loaded.rounds.iter().find(|r| r.id == id)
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

// The latest decision of a person on one file, with its round. A round from
// before requests, or without one, decides on the doc's own text.
fn decision_on<'a>(loaded: &'a Loaded, path: &str) -> Option<(&'a Round, Decision)> {
    if path == docs::INDEX {
        let round = comments::last_decision(loaded)?;
        let decision = match round.verdict.as_str() {
            "approve" => Decision::Approve,
            _ if round.reopen => Decision::Withdraw,
            _ => Decision::SendBack,
        };
        return Some((round, decision));
    }
    loaded.rounds.iter().rev().find_map(|round| {
        let answer = round.request.as_ref()?;
        let named = round.files.iter().any(|f| f.path == path);
        (named && !round.author.starts_with("agent@")).then_some((round, answer.decision))
    })
}

/// The request that the latest decision on this file answered, if it did.
pub fn decided_by(loaded: &Loaded, path: &str) -> Option<i64> {
    decision_on(loaded, path)?.0.request.as_ref().map(|r| r.id)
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
    let Some((round, decision)) = decision_on(loaded, path) else {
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

pub fn request_now(doc: &docs::Doc, loaded: &Loaded, request: DocRequest) -> RequestNow {
    let gaps: Vec<String> = request
        .files
        .iter()
        .map(|f| (&f.path, file_state(doc, loaded, &f.path)))
        .filter(|(_, state)| *state != FileState::Approved)
        .map(|(path, state)| format!("{path}: {}", state.as_str()))
        .collect();
    RequestNow {
        holds: request.outcome() == "approved" && gaps.is_empty(),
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
    // Feedback is for the agent whatever the owner decided on the doc.
    let next = waiting(&now, &loaded)
        .find(|r| ended.is_none() || r.verdict == comments::FEEDBACK)
        .cloned();
    if let Some(round) = next {
        let more = waiting(&now, &loaded).filter(|r| r.id != round.id).count();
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

pub fn done(
    home: &Home,
    scope: Scope,
    name: &str,
    author: &str,
    by: Option<&crate::agent::Detected>,
) -> Result<String> {
    let doc = docs::find(home, scope, name)?;
    let dir = doc.comments_dir();
    let round = comments::open_round(&comments::load(&dir)?)
        .map(|r| r.id.clone())
        .ok_or_else(|| Error::new(format!("{name} has no open round")))?;
    comments::answer(&dir, &round, author, by)?;
    Ok(round)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::comments::{RequestAnswer, SeenFile, send_decision, send_verdict};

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
            RequestAnswer {
                id,
                label: "thing".into(),
                decision,
            },
            paths
                .iter()
                .map(|p| SeenFile {
                    path: p.to_string(),
                    sha: docs::file_hash(doc, p).unwrap(),
                })
                .collect(),
            "note",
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
        assert_eq!(decided_by(&loaded, "index.md"), None);
    }
}
