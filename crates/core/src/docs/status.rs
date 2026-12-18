// A doc carries two fields of fixed sets, so every reader, the inbox,
// search and the agents, means the same thing by them. `status:` is where
// the doc itself stands: drafted, discussed, decided. `work:` is where the
// work the doc describes stands: to do, under way, in review, landed. A
// status that came from before the sets is kept as free text under
// `_status`.

use super::{Doc, frontmatter, is_link, write_atomic};
use crate::{Error, Result};

/// Every status a doc may have, in the order a doc moves through them.
pub const STATUSES: [&str; 6] = [
    "draft",
    "in_discussion",
    "awaiting_approval",
    "approved",
    "declined",
    "superseded",
];

/// Every state the work a doc describes may have. `none` is for a doc with
/// nothing to build.
pub const WORK: [&str; 6] = [
    "none",
    "todo",
    "in_progress",
    "in_review",
    "done",
    "dropped",
];

/// Where a status from before the fixed sets is kept, as free text.
pub const OLD_STATUS: &str = "_status";

/// One of the two fields of a fixed set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Status,
    Work,
}

impl Field {
    pub fn key(self) -> &'static str {
        match self {
            Field::Status => "status",
            Field::Work => "work",
        }
    }

    pub fn values(self) -> &'static [&'static str] {
        match self {
            Field::Status => &STATUSES,
            Field::Work => &WORK,
        }
    }

    pub fn takes(self, value: &str) -> bool {
        self.values().contains(&value)
    }

    fn list(self) -> String {
        self.values().join(", ")
    }

    /// The field a key names, `status` or `work`.
    pub fn of(key: &str) -> Option<Field> {
        match key {
            "status" => Some(Field::Status),
            "work" => Some(Field::Work),
            _ => None,
        }
    }
}

pub fn is_status(value: &str) -> bool {
    Field::Status.takes(value)
}

pub fn is_work(value: &str) -> bool {
    Field::Work.takes(value)
}

// The value as written, with no quotes: `status: "draft"` is draft.
fn written(text: &str, field: Field) -> Option<String> {
    frontmatter(text).get(field.key()).cloned()
}

/// Refuses a `status:` or `work:` outside its set. A doc may have neither.
/// A value the doc already had before this write passes, so an old doc can
/// still be edited until `ag server statuses --apply` moves its status to
/// `_status`.
pub fn check(name: &str, text: &str, before: Option<&str>) -> Result<()> {
    for field in [Field::Status, Field::Work] {
        let Some(value) = written(text, field) else {
            continue;
        };
        if field.takes(&value) {
            continue;
        }
        if before
            .and_then(|b| written(b, field))
            .is_some_and(|old| old == value)
        {
            continue;
        }
        let hint = closest(field, &value);
        let keep = match field {
            Field::Status => format!(". Keep free text under `{OLD_STATUS}:` instead"),
            Field::Work => String::new(),
        };
        return Err(Error::invalid(format!(
            "{name}: {} `{value}` is not one of {}{hint}{keep}",
            field.key(),
            field.list()
        )));
    }
    Ok(())
}

/// What a refused value most likely means, said after the refusal so a
/// writer can fix it in one step. A state of the work that was written as a
/// status, such as `implementing` from a project's own chain of states,
/// names the `work` value to set and says that the status stays where the
/// doc stands: an approved doc being built is `approved` with
/// `work: in_progress`, not a `draft`.
pub fn closest(field: Field, value: &str) -> String {
    match migrated(value) {
        Some((to_field, to)) if to_field == field => format!("; `{to}` is the closest one"),
        Some((Field::Work, to)) => format!(
            "; it reads like `work: {to}`, the state of the doc's work. Set `work: {to}` and keep `status` where the doc stands: an approved doc being built stays `approved`"
        ),
        Some((to_field, to)) => format!(
            "; it reads like `{}: {to}`, where the doc itself stands",
            to_field.key()
        ),
        None => String::new(),
    }
}

fn normalize(value: &str) -> String {
    value.trim().to_ascii_lowercase().replace([' ', '-'], "_")
}

/// The field and value that an old free-text status means, when it plainly
/// means one: a state of the doc goes to `status`, a state of its work to
/// `work`. Anything else is kept as free text.
pub fn migrated(value: &str) -> Option<(Field, &'static str)> {
    let value = normalize(value);
    if let Some(found) = STATUSES.iter().find(|s| **s == value) {
        return Some((Field::Status, found));
    }
    let status = match value.as_str() {
        "review" | "pending_review" | "awaiting_review" | "pending_approval" | "needs_approval"
        | "proposed" | "proposal" => Some("awaiting_approval"),
        "discussion" | "discussing" | "under_discussion" | "in_discussion" | "open" | "rfc" => {
            Some("in_discussion")
        }
        "accepted" | "agreed" | "decided" => Some("approved"),
        "rejected" | "wontfix" | "won't_fix" | "not_planned" => Some("declined"),
        "replaced" | "obsolete" | "outdated" | "deprecated" => Some("superseded"),
        _ => None,
    };
    if let Some(to) = status {
        return Some((Field::Status, to));
    }
    let work = match value.as_str() {
        "done" | "final" | "complete" | "completed" | "implemented" | "landed" | "shipped"
        | "merged" | "closed" | "finished" | "released" | "deployed" | "delivered" | "live" => {
            "done"
        }
        "active" | "implementing" | "implementation" | "in_implementation" | "in_progress"
        | "in_work" | "wip" | "doing" | "started" | "ongoing" | "building" | "in_development"
        | "under_development" | "executing" => "in_progress",
        "in_review" | "under_review" | "pr_open" => "in_review",
        "todo" | "to_do" | "planned" | "ready" | "backlog" | "not_started" => "todo",
        "cancelled" | "canceled" | "abandoned" | "dropped" | "paused" | "shelved" => "dropped",
        _ => return None,
    };
    Some((Field::Work, work))
}

/// What a migration does to one doc's status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// The status is in the set, or the doc has none.
    Keep,
    /// The old value plainly means a state of the doc or of its work: that
    /// field gets it, and the old text is kept under `_status`. When it
    /// went to `work`, the doc is left with no status.
    Map {
        from: String,
        field: Field,
        to: &'static str,
    },
    /// The old value means neither: it moves to `_status` and the doc has
    /// no status.
    Move { from: String },
    /// The doc already has a `_status`, or a `work` that the old value would
    /// overwrite, so the old value has nowhere to go. The doc is left as it
    /// is, for a person to settle.
    Blocked { from: String },
}

pub fn plan(text: &str) -> Change {
    let meta = frontmatter(text);
    let Some(value) = meta.get("status") else {
        return Change::Keep;
    };
    if is_status(value) {
        return Change::Keep;
    }
    if meta.contains_key(OLD_STATUS) {
        return Change::Blocked {
            from: value.clone(),
        };
    }
    match migrated(value) {
        Some((Field::Work, to)) if meta.get("work").is_some_and(|w| w.trim() != to) => {
            Change::Blocked {
                from: value.clone(),
            }
        }
        Some((field, to)) => Change::Map {
            from: value.clone(),
            field,
            to,
        },
        None => Change::Move {
            from: value.clone(),
        },
    }
}

/// The text after the migration of its status, or None when it stays.
pub fn migrate(text: &str) -> Option<String> {
    match plan(text) {
        Change::Keep | Change::Blocked { .. } => None,
        Change::Map {
            from,
            field: Field::Status,
            to,
        } => {
            let text = set_field(text, "status", Some(to));
            Some(set_field(&text, OLD_STATUS, Some(&quoted(&from))))
        }
        Change::Map {
            from,
            field: Field::Work,
            to,
        } => {
            let text = set_field(text, "work", Some(to));
            let text = set_field(&text, OLD_STATUS, Some(&quoted(&from)));
            Some(set_field(&text, "status", None))
        }
        Change::Move { from } => {
            let text = set_field(text, OLD_STATUS, Some(&quoted(&from)));
            Some(set_field(&text, "status", None))
        }
    }
}

// A free-text value as one YAML scalar that the frontmatter reader gives
// back as written.
fn quoted(value: &str) -> String {
    let plain = !value.is_empty()
        && !value.contains([':', '#', '"', '\'', '[', ']', '{', '}', ','])
        && !value.starts_with(['-', '&', '*', '!', '|', '>', '%', '@', '`', ' '])
        && !value.ends_with(' ');
    // The frontmatter reader takes off one pair of outer quotes and reads
    // nothing inside them, so no escape is written.
    if plain {
        value.to_string()
    } else if !value.contains('"') {
        format!("\"{value}\"")
    } else if !value.contains('\'') {
        format!("'{value}'")
    } else {
        format!("\"{}\"", value.replace('"', "'"))
    }
}

/// The doc's text with one top-level frontmatter field set, added, or with
/// `None` removed. A doc with no frontmatter gets one. Every other line,
/// and the doc's line endings, stay as they are.
pub fn set_field(text: &str, key: &str, value: Option<&str>) -> String {
    let crlf = text.starts_with("---\r\n");
    let eol = if crlf { "\r\n" } else { "\n" };
    let Some(rest) = text
        .strip_prefix("---\r\n")
        .or_else(|| text.strip_prefix("---\n"))
    else {
        return match value {
            Some(value) => format!("---\n{key}: {value}\n---\n{text}"),
            None => text.to_string(),
        };
    };
    let mut lines: Vec<&str> = Vec::new();
    let mut after: Option<&str> = None;
    let mut offset = 0;
    for chunk in rest.split_inclusive('\n') {
        let line = chunk.trim_end_matches(['\r', '\n']);
        if line == "---" {
            after = Some(&rest[offset..]);
            break;
        }
        lines.push(line);
        offset += chunk.len();
    }
    let Some(after) = after else {
        // An opening line with no closing one is no frontmatter.
        return match value {
            Some(value) => format!("---\n{key}: {value}\n---\n{text}"),
            None => text.to_string(),
        };
    };
    let is_key = |line: &str| {
        !line.starts_with([' ', '\t']) && line.split_once(':').is_some_and(|(k, _)| k.trim() == key)
    };
    let mut out: Vec<String> = Vec::new();
    let mut done = false;
    let mut skipping = false;
    for line in lines {
        if skipping {
            if line.starts_with([' ', '\t']) {
                continue;
            }
            skipping = false;
        }
        if is_key(line) {
            // The value may go on in indented lines, such as a list.
            skipping = true;
            if !done && let Some(value) = value {
                out.push(format!("{key}: {value}"));
            }
            done = true;
            continue;
        }
        out.push(line.to_string());
    }
    if !done && let Some(value) = value {
        out.push(format!("{key}: {value}"));
    }
    let mut fm = String::new();
    for line in &out {
        fm.push_str(line);
        fm.push_str(eol);
    }
    format!("---{eol}{fm}{after}")
}

/// The doc's text with its status, its work or both set. Refuses a value
/// outside its set.
pub fn with_state(text: &str, status: Option<&str>, work: Option<&str>) -> Result<String> {
    if status.is_none() && work.is_none() {
        return Err(Error::invalid("name a status, a work or both"));
    }
    let mut text = text.to_string();
    for (field, value) in [(Field::Status, status), (Field::Work, work)] {
        let Some(value) = value else { continue };
        if !field.takes(value) {
            return Err(Error::invalid(format!(
                "`{value}` is not a {}: use one of {}{}",
                field.key(),
                field.list(),
                closest(field, value)
            )));
        }
        text = set_field(&text, field.key(), Some(value));
    }
    Ok(text)
}

/// The statuses a doc has before the owner's decision.
pub const BEFORE_DECISION: [&str; 3] = ["draft", "in_discussion", "awaiting_approval"];

/// Refuses moving an approved doc back to a status from before the owner's
/// decision, or dropping its status line, for a write by an agent. Work on
/// an approved doc is shown by
/// its `work`, never by setting the doc back to `draft`, and only the owner
/// reopens a doc they approved. `declined` and `superseded` stay open, and
/// a write that leaves the status as it was passes. A text edit voids the
/// approval itself (see `review::approval_holds`), so the line may stay
/// `approved` until the owner approves the new text.
pub fn check_reopen(name: &str, before: Option<&str>, after: &str) -> Result<()> {
    let was = before.and_then(|b| written(b, Field::Status));
    if was.as_deref() != Some("approved") {
        return Ok(());
    }
    let back = match written(after, Field::Status) {
        Some(now) if BEFORE_DECISION.contains(&now.as_str()) => format!("set it back to `{now}`"),
        Some(_) => return Ok(()),
        None => "drop its status line".to_string(),
    };
    Err(Error::permission(format!(
        "{name} is approved: an agent does not {back}. Keep `status: approved` and set `work` (todo, in_progress, in_review, done or dropped) to show where the work stands; only the owner reopens an approved doc"
    )))
}

/// Sets the doc's status, its work or both on disk, in place, and says
/// whether the text changed.
pub fn set(doc: &Doc, status: Option<&str>, work: Option<&str>) -> Result<bool> {
    if is_link(&doc.path) {
        return Err(Error::new("the doc is a symlink"));
    }
    let text = super::read(doc)?;
    let updated = with_state(&text, status, work)?;
    if updated == text {
        return Ok(false);
    }
    write_atomic(&doc.path, &updated)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_takes_values_of_the_sets_or_none() {
        let ok = "---\ntitle: P\nstatus: in_discussion\nwork: in_review\n---\nx\n";
        assert!(check("p", ok, None).is_ok());
        assert!(check("p", "no frontmatter\n", None).is_ok());
        let bad = "---\nstatus: Review\n---\nx\n";
        let err = check("p", bad, None).unwrap_err().to_string();
        assert!(err.contains("`awaiting_approval` is the closest"), "{err}");
        assert!(err.contains("_status"), "{err}");
        let done = check("p", "---\nstatus: done\n---\n", None)
            .unwrap_err()
            .to_string();
        assert!(done.contains("`work: done`"), "{done}");
        assert!(check("p", "---\nstatus: shipping soon\n---\n", None).is_err());
        assert!(check("p", "---\n_status: shipping soon\n---\n", None).is_ok());
        let work = check("p", "---\nwork: shipped\n---\n", None)
            .unwrap_err()
            .to_string();
        assert!(work.contains("`done` is the closest"), "{work}");
    }

    #[test]
    fn an_approved_doc_is_not_set_back_before_the_decision() {
        let approved = "---\ntitle: P\nstatus: approved\nwork: todo\n---\nx\n";
        for back in BEFORE_DECISION {
            let after = with_state(approved, Some(back), None).unwrap();
            let err = check_reopen("p", Some(approved), &after).unwrap_err();
            assert_eq!(err.kind(), crate::ErrorKind::Permission);
            let said = err.to_string();
            assert!(said.contains(&format!("`{back}`")), "{said}");
            assert!(said.contains("Keep `status: approved`"), "{said}");
        }
        // Declined and superseded stay open, and so does the work.
        for to in ["declined", "superseded", "approved"] {
            let after = with_state(approved, Some(to), None).unwrap();
            assert!(check_reopen("p", Some(approved), &after).is_ok(), "{to}");
        }
        let building = with_state(approved, None, Some("in_progress")).unwrap();
        assert!(check_reopen("p", Some(approved), &building).is_ok());
        // A doc that was never approved moves freely, and a new doc has no
        // status to keep.
        let draft = "---\nstatus: awaiting_approval\n---\nx\n";
        let back = with_state(draft, Some("draft"), None).unwrap();
        assert!(check_reopen("p", Some(draft), &back).is_ok());
        assert!(check_reopen("p", None, &back).is_ok());
        // Dropping the status line would hide the decision as well.
        let said = check_reopen("p", Some(approved), "no frontmatter\n")
            .unwrap_err()
            .to_string();
        assert!(said.contains("drop its status line"), "{said}");
    }

    #[test]
    fn a_work_state_written_as_a_status_names_the_work_to_set() {
        // A project's chain rule says `implementing` for an accepted doc
        // being built: the refusal says to set the work and keep the status.
        let text = "---\ntitle: P\nstatus: approved\n---\nx\n";
        let err = with_state(text, Some("implementing"), None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("`work: in_progress`"), "{err}");
        assert!(err.contains("stays `approved`"), "{err}");
        let err = check("p", "---\nstatus: implementing\n---\n", None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("`work: in_progress`"), "{err}");
        let err = with_state(text, Some("deployed"), None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("`work: done`"), "{err}");
        let err = with_state(text, Some("accepted"), None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("`approved` is the closest"), "{err}");
        let err = with_state(text, None, Some("approved"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("`status: approved`"), "{err}");
        let ok = with_state(text, None, Some("in_progress")).unwrap();
        assert_eq!(
            ok,
            "---\ntitle: P\nstatus: approved\nwork: in_progress\n---\nx\n"
        );
    }

    #[test]
    fn an_old_status_that_the_doc_had_still_passes() {
        let before = "---\nstatus: final\n---\nOne.\n";
        let edited = "---\nstatus: final\n---\nTwo.\n";
        assert!(check("p", edited, Some(before)).is_ok());
        let changed = "---\nstatus: shipped\n---\nTwo.\n";
        assert!(check("p", changed, Some(before)).is_err());
    }

    #[test]
    fn old_values_map_to_a_field_or_move_to_old_status() {
        assert_eq!(migrated("Final"), Some((Field::Work, "done")));
        assert_eq!(migrated("in-progress"), Some((Field::Work, "in_progress")));
        assert_eq!(
            migrated("Awaiting approval"),
            Some((Field::Status, "awaiting_approval"))
        );
        assert_eq!(migrated("rejected"), Some((Field::Status, "declined")));
        assert_eq!(migrated("needs a decision"), None);

        let review = migrate("---\ntitle: P\nstatus: review\n---\nBody\n").unwrap();
        assert_eq!(
            review,
            "---\ntitle: P\nstatus: awaiting_approval\n_status: review\n---\nBody\n"
        );
        let done = migrate("---\ntitle: P\nstatus: final\n---\nBody\n").unwrap();
        assert_eq!(
            done,
            "---\ntitle: P\nwork: done\n_status: final\n---\nBody\n"
        );
        let moved = migrate("---\nstatus: blocked on legal\ntype: plan\n---\nB\n").unwrap();
        assert_eq!(
            moved,
            "---\ntype: plan\n_status: blocked on legal\n---\nB\n"
        );
        assert_eq!(frontmatter(&moved).get("status"), None);
        assert_eq!(
            frontmatter(&moved).get(OLD_STATUS).map(String::as_str),
            Some("blocked on legal")
        );
        assert_eq!(migrate("---\nstatus: approved\n---\n"), None);
        assert_eq!(migrate("plain\n"), None);
        let blocked = "---\nstatus: weird\n_status: kept\n---\n";
        assert!(matches!(plan(blocked), Change::Blocked { .. }));
        assert_eq!(migrate(blocked), None);
        let other_work = "---\nstatus: done\nwork: todo\n---\n";
        assert!(matches!(plan(other_work), Change::Blocked { .. }));
    }

    #[test]
    fn free_text_with_a_colon_reads_back_as_written() {
        let moved = migrate("---\nstatus: waiting: on Ana # maybe\n---\n").unwrap();
        assert_eq!(
            frontmatter(&moved).get(OLD_STATUS).map(String::as_str),
            Some("waiting: on Ana # maybe")
        );
    }

    #[test]
    fn set_field_keeps_line_endings_and_other_lines() {
        let crlf = "---\r\ntitle: P\r\nstatus: draft\r\n---\r\nBody\r\n";
        assert_eq!(
            set_field(crlf, "status", Some("done")),
            "---\r\ntitle: P\r\nstatus: done\r\n---\r\nBody\r\n"
        );
        assert_eq!(
            set_field("# Plan\n", "status", Some("draft")),
            "---\nstatus: draft\n---\n# Plan\n"
        );
        let list = "---\nstatus:\n  - a\n  - b\ntags: x\n---\n";
        assert_eq!(
            set_field(list, "status", Some("done")),
            "---\nstatus: done\ntags: x\n---\n"
        );
        let nested = "---\nreview:\n  status: open\n---\n";
        assert_eq!(
            set_field(nested, "status", Some("done")),
            "---\nreview:\n  status: open\nstatus: done\n---\n"
        );
    }
}
