use crate::comments::{self, Loaded, QuestionAnswer, Round, Thread};
use crate::docs::{self, Scope};
use crate::{Error, Home, Result};
use std::time::{Duration, Instant};

pub enum Outcome {
    Round {
        round: Box<Round>,
        threads: Vec<Thread>,
        questions: Vec<QuestionAnswer>,
        warnings: Vec<String>,
    },
    Ended(String),
    TimedOut,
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
    fn of(home: &Home, doc: &docs::Doc) -> Result<Now> {
        Ok(Now {
            subject: docs::review_subject(&docs::read(doc)?),
            blob: docs::blob(home, doc).unwrap_or_default(),
        })
    }

    fn covered_by(&self, round: &Round) -> bool {
        round.covers(&self.subject, &self.blob)
    }
}

// The round that an agent waits for, as the doc's page shows it: the open
// round, unless it is an approval sent on an earlier text. Such an approval
// is for another subject: the owner approves the new text again.
pub fn open_for<'a>(home: &Home, doc: &docs::Doc, loaded: &'a Loaded) -> Option<&'a Round> {
    let round = comments::open_round(loaded)?;
    if round.verdict != "approve" {
        return Some(round);
    }
    let now = Now::of(home, doc).ok()?;
    now.covered_by(round).then_some(round)
}

// Whether the doc's `approved` status is backed by an approval sent on its
// text now. An agent that writes a new version keeps the old status line,
// and a status line is text anyone can write, so only a round counts.
pub fn approval_holds(home: &Home, doc: &docs::Doc, loaded: &Loaded) -> bool {
    let Ok(now) = Now::of(home, doc) else {
        return false;
    };
    loaded
        .rounds
        .iter()
        .rev()
        .find(|r| r.verdict == "approve")
        .is_some_and(|r| now.covered_by(r))
}

fn pending_round(home: &Home, doc: &docs::Doc) -> Result<Option<Outcome>> {
    let status = doc.meta.get("status");
    if let Some(status) = status
        && !IN_REVIEW.contains(&status.as_str())
        && status != "approved"
    {
        return Ok(Some(Outcome::Ended(status.clone())));
    }
    let loaded = comments::load(&doc.comments_dir())?;
    let now = Now::of(home, doc)?;
    // An approval counts only for the text it was sent on. One sent on an
    // earlier version, open or answered, is for another subject: the wait
    // goes on until the owner sends a round on this text.
    let approval = loaded.rounds.iter().rev().find(|r| r.verdict == "approve");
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

// Waits for the owner's Send by pulling the store, never by asking the web
// server, so a wait keeps working while the web host is down. A look syncs
// when the last sync failed or when the store has work: a full sync takes
// the turn that every other sync on this machine waits for. Only a look
// that succeeds can show that the store has no work, so a failed look also
// syncs, and the sync reports its own failure. A failed sync is reported and
// the wait goes on, since the next may succeed.
pub fn wait(
    home: &Home,
    scope: Scope,
    name: &str,
    poll: Duration,
    timeout: Duration,
    mut on_sync_error: impl FnMut(&Error),
) -> Result<Outcome> {
    let start = Instant::now();
    let mut last_synced = false;
    loop {
        let work = !last_synced || crate::sync::store_has_work(home).unwrap_or(true);
        if work {
            let synced = crate::sync::sync(home);
            last_synced = synced.is_ok();
            if let Err(e) = synced {
                on_sync_error(&e);
            }
        }
        if let Some(Some(outcome)) =
            crate::sync::read_settled(&home.root, || look(home, scope, name))?
        {
            return Ok(outcome);
        }
        let left = timeout.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Ok(Outcome::TimedOut);
        }
        std::thread::sleep(poll.min(left));
    }
}

// Whether a doc has a round to answer or has left review, without waiting
// or syncing: the ag server holds the only copy, so there is nothing to
// pull.
pub fn check(home: &Home, scope: Scope, name: &str) -> Result<Option<Outcome>> {
    look(home, scope, name)
}

fn look(home: &Home, scope: Scope, name: &str) -> Result<Option<Outcome>> {
    match docs::find(home, scope, name) {
        Ok(doc) => pending_round(home, &doc),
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
