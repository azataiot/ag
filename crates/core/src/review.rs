use crate::comments::{self, Loaded, QuestionAnswer, Round, Thread};
use crate::docs::{self, Scope};
use crate::{Error, Home, Result};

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
