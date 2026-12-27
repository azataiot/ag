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

fn round_outcome(loaded: Loaded, round: Round) -> Outcome {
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

// The round that an agent waits for, as the doc's page shows it: the open
// round, unless it is an approval sent on an earlier text. Such an approval
// is for another subject: the owner approves the new text again.
pub fn open_for<'a>(doc: &docs::Doc, loaded: &'a Loaded) -> Option<&'a Round> {
    let round = comments::open_round(loaded)?;
    if round.verdict != "approve" {
        return Some(round);
    }
    let now = Now::of(doc).ok()?;
    now.covered_by(round).then_some(round)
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
    // Feedback is for the agent whatever the owner decided on the doc.
    if let Some(round) = comments::open_round(&loaded).filter(|r| r.verdict == comments::FEEDBACK) {
        let round = round.clone();
        return Ok(Some(round_outcome(loaded, round)));
    }
    if let Some(status) = status
        && !IN_REVIEW.contains(&status.as_str())
        && status != "approved"
    {
        return Ok(Some(Outcome::Ended(status.clone())));
    }
    let now = Now::of(doc)?;
    // An approval counts only for the text it was sent on. One sent on an
    // earlier version, open or answered, is for another subject: the wait
    // goes on until the owner sends a round on this text.
    let approval = standing_approval(&loaded);
    if status.is_some_and(|s| s == "approved")
        && let Some(approval) = approval
        && now.covered_by(approval)
    {
        if comments::open_round(&loaded).is_some_and(|r| r.id == approval.id) {
            let round = approval.clone();
            return Ok(Some(round_outcome(loaded, round)));
        }
        return Ok(Some(Outcome::Ended("approved".to_string())));
    }
    if let Some(round) = comments::open_round(&loaded).cloned() {
        if round.verdict == "approve" && !now.covered_by(&round) {
            return Ok(None);
        }
        return Ok(Some(round_outcome(loaded, round)));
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
