// A doc carries three fields of fixed sets, so every reader, the inbox,
// search and the agents, means the same thing by them. `type:` is what the
// doc is. `status:` is where the doc itself stands: drafted, discussed,
// decided. `work:` is where the work the doc describes stands: to do, under
// way, in review, landed. A status that came from before the sets is kept as
// free text under `_status`. `disposition:` said again what status and work
// say, so no write adds it.

use super::{Doc, frontmatter, is_finished, is_link, review_subject, write_atomic};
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

/// What a doc may be. `viewer-feedback` is the queue that ag itself writes.
pub const TYPES: [&str; 10] = [
    "plan",
    "chain",
    "research",
    "report",
    "reference",
    "runbook",
    "domain",
    "system",
    "note",
    "viewer-feedback",
];

/// The types that state how things are. Such a doc has no end to reach, so
/// with no status and no work it is not open work.
pub const LASTING_TYPES: [&str; 5] = ["reference", "runbook", "domain", "system", "note"];

/// The retired field that `status` and `work` replaced.
pub const DISPOSITION: &str = "disposition";

/// Where a status from before the fixed sets is kept, as free text.
pub const OLD_STATUS: &str = "_status";

/// One of the fields of a fixed set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Type,
    Status,
    Work,
}

impl Field {
    pub fn key(self) -> &'static str {
        match self {
            Field::Type => "type",
            Field::Status => "status",
            Field::Work => "work",
        }
    }

    pub fn values(self) -> &'static [&'static str] {
        match self {
            Field::Type => &TYPES,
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

/// Refuses a `type:`, `status:` or `work:` outside its set, and a new
/// `disposition:`. A doc may have none of them. A value the doc already had
/// before this write passes, so an old doc can still be edited until
/// `ag server statuses --apply` brings it into the sets.
pub fn check(name: &str, text: &str, before: Option<&str>) -> Result<()> {
    for field in [Field::Type, Field::Status, Field::Work] {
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
            Field::Type | Field::Work => String::new(),
        };
        return Err(Error::invalid(format!(
            "{name}: {} `{value}` is not one of {}{hint}{keep}",
            field.key(),
            field.list()
        )));
    }
    let retired = |text: &str| frontmatter(text).get(DISPOSITION).cloned();
    if let Some(value) = retired(text)
        && before.and_then(retired).as_ref() != Some(&value)
    {
        return Err(Error::invalid(format!(
            "{name}: `{DISPOSITION}: {value}` is no longer a field. Set `status: superseded` for a replaced doc, or `work` to in_progress, done or dropped"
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
    if field == Field::Type {
        return migrated_type(value)
            .map(|to| format!("; `{to}` is the closest one"))
            .unwrap_or_default();
    }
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
        "implementing" | "implementation" | "in_implementation" | "in_progress" | "in_work"
        | "wip" | "doing" | "started" | "ongoing" | "building" | "in_development"
        | "under_development" | "executing" => "in_progress",
        "in_review" | "under_review" | "pr_open" => "in_review",
        "todo" | "to_do" | "planned" | "ready" | "backlog" | "not_started" => "todo",
        "cancelled" | "canceled" | "abandoned" | "dropped" | "paused" | "shelved" => "dropped",
        _ => return None,
    };
    Some((Field::Work, work))
}

/// The type that an old value means. `archive` is a state and not a type,
/// so it has none, like any word that ag does not know.
pub fn migrated_type(value: &str) -> Option<&'static str> {
    let value = value.trim().to_ascii_lowercase();
    if let Some(found) = TYPES.iter().find(|t| **t == value) {
        return Some(found);
    }
    match value.as_str() {
        "bugfix" | "design" => Some("plan"),
        "recap" | "review" => Some("report"),
        "spec" | "qa" => Some("reference"),
        "todo" | "handoff" | "draft" => Some("note"),
        _ => None,
    }
}

/// The owner's approval that holds on a doc's text, which a migration must
/// not void: see `review::approval_of`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    None,
    /// It covers the text without its `status:` and `work:` lines.
    OfText,
    /// It covers the exact bytes, as rounds did before they kept a subject.
    OfBytes,
}

/// What a migration does to one doc.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Migration {
    /// The new text, or None when nothing changes.
    pub text: Option<String>,
    /// Each change, such as `status: final -> work: done`.
    pub changes: Vec<String>,
    /// What stays outside the sets, and why, for a person to settle.
    pub left: Vec<String>,
}

// A doc's status and work after the migration.
#[derive(Default)]
struct State<'a> {
    status: Option<&'a str>,
    work: Option<&'a str>,
    // The old status, which `_status` keeps.
    old: Option<&'a str>,
}

// Fails with the reason when the doc's own fields disagree: the migration
// does not choose between them.
fn state<'a>(
    meta: &'a std::collections::BTreeMap<String, String>,
    approval: Approval,
) -> std::result::Result<State<'a>, String> {
    let get = |key: &str| meta.get(key).map(|v| v.trim()).filter(|v| !v.is_empty());
    let mut to = State {
        status: get("status"),
        work: get("work"),
        old: None,
    };
    if let Some(work) = to.work.filter(|w| !is_work(w)) {
        return Err(format!("`work: {work}` is outside its set"));
    }
    if let Some(from) = to.status.filter(|s| !is_status(s)) {
        if meta.contains_key(OLD_STATUS) {
            return Err(format!(
                "`status: {from}` is outside its set, and `{OLD_STATUS}` is taken"
            ));
        }
        to.old = Some(from);
        to.status = None;
        match migrated(from) {
            Some((Field::Work, work)) => {
                if let Some(own) = to.work.filter(|own| *own != work) {
                    return Err(format!("`status: {from}` disagrees with `work: {own}`"));
                }
                to.work = Some(work);
                if approval == Approval::OfText {
                    to.status = Some("approved");
                }
            }
            Some((_, status)) if approval != Approval::OfText => to.status = Some(status),
            Some((_, status)) if status == "approved" || BEFORE_DECISION.contains(&status) => {
                to.status = Some("approved");
            }
            Some(_) => {
                return Err(format!(
                    "`status: {from}` disagrees with the approval that holds"
                ));
            }
            None if approval == Approval::OfText => {
                return Err(format!(
                    "`status: {from}` has no match, and a move to `{OLD_STATUS}` would void the approval"
                ));
            }
            None => {}
        }
    }
    let Some(disposition) = get(DISPOSITION) else {
        return Ok(to);
    };
    let finished = is_finished(to.status.unwrap_or(""), to.work.unwrap_or(""), "");
    match disposition.to_ascii_lowercase().as_str() {
        "open" => {}
        "archive" if finished => {}
        "superseded" if matches!(to.status, None | Some("superseded")) => {
            to.status = Some("superseded");
        }
        "partial" if !finished && matches!(to.work, None | Some("in_progress")) => {
            to.work = Some("in_progress");
        }
        _ => {
            let said = |key: &str| get(key).map(|v| format!("`{key}: {v}`"));
            let others: Vec<String> = [said("status"), said("work")]
                .into_iter()
                .flatten()
                .collect();
            return Err(if others.is_empty() {
                format!("`{DISPOSITION}: {disposition}` with no status and no work")
            } else {
                format!(
                    "`{DISPOSITION}: {disposition}` disagrees with {}",
                    others.join(" and ")
                )
            });
        }
    }
    Ok(to)
}

/// Brings a doc's type, status, work and disposition into the fixed sets. An
/// approval that holds keeps its text: only the status and work lines change
/// then.
pub fn migrate(text: &str, approval: Approval) -> Migration {
    let meta = frontmatter(text);
    let get = |key: &str| meta.get(key).map(|v| v.trim()).filter(|v| !v.is_empty());
    let mut out = Migration::default();
    let mut new = text.to_string();
    match state(&meta, approval) {
        Err(why) => out.left.push(why),
        Ok(to) => {
            for (key, value) in [("work", to.work), ("status", to.status)] {
                if let Some(value) = value.filter(|v| get(key) != Some(*v)) {
                    new = set_field(&new, key, Some(value));
                }
            }
            let shown = |key: &str, value: Option<&str>| value.map(|v| format!("{key}: {v}"));
            let gained = [
                shown("status", to.status.filter(|s| get("status") != Some(*s))),
                shown("work", to.work.filter(|w| get("work") != Some(*w))),
            ];
            let gained: Vec<String> = gained.into_iter().flatten().collect();
            if let Some(old) = to.old {
                if approval == Approval::None {
                    new = set_field(&new, OLD_STATUS, Some(&quoted(old)));
                }
                if to.status.is_none() {
                    new = set_field(&new, "status", None);
                }
                out.changes.push(if gained.is_empty() {
                    format!("status: {old} -> {OLD_STATUS}")
                } else {
                    format!("status: {old} -> {}", gained.join(", "))
                });
            }
            if let Some(disposition) = meta.get(DISPOSITION) {
                if approval == Approval::None {
                    new = set_field(&new, DISPOSITION, None);
                    out.changes.push(if gained.is_empty() || to.old.is_some() {
                        format!("{DISPOSITION}: {disposition} removed")
                    } else {
                        format!("{DISPOSITION}: {disposition} -> {}", gained.join(", "))
                    });
                } else {
                    out.left.push(format!(
                        "`{DISPOSITION}: {disposition}` stays, since its removal would void the approval"
                    ));
                    if to.old.is_none() && !gained.is_empty() {
                        out.changes.push(format!(
                            "{DISPOSITION}: {disposition} -> {}",
                            gained.join(", ")
                        ));
                    }
                }
            }
        }
    }
    if let Some(from) = get("type").filter(|t| !Field::Type.takes(t)) {
        match migrated_type(from) {
            Some(to) if approval == Approval::None => {
                new = set_field(&new, "type", Some(to));
                out.changes.push(format!("type: {from} -> {to}"));
            }
            Some(_) => out.left.push(format!(
                "`type: {from}` stays, since a new type would void the approval"
            )),
            None => out
                .left
                .push(format!("`type: {from}` has no match in the set")),
        }
    }
    if new == text {
        return out;
    }
    if approval == Approval::OfBytes {
        return Migration {
            left: vec![format!(
                "its approval is of the exact text, so nothing changes: {}",
                out.changes.join("; ")
            )],
            ..Migration::default()
        };
    }
    if approval == Approval::OfText && review_subject(&new) != review_subject(text) {
        return Migration {
            left: vec![format!(
                "its frontmatter cannot change without a write that would void the approval: {}",
                out.changes.join("; ")
            )],
            ..Migration::default()
        };
    }
    out.text = Some(new);
    out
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
    fn an_old_status_never_takes_back_an_approval_that_holds() {
        for old in ["review", "proposal", "open", "accepted", "Approved"] {
            let text = format!("---\nstatus: {old}\n---\nx\n");
            assert_eq!(
                migrate(&text, Approval::OfText).text.as_deref(),
                Some("---\nstatus: approved\n---\nx\n"),
                "{old}"
            );
        }
        let kept = migrate("---\nstatus: rejected\n---\nx\n", Approval::OfText);
        assert_eq!(kept.text, None);
        assert_eq!(
            kept.left,
            ["`status: rejected` disagrees with the approval that holds"]
        );
    }

    #[test]
    fn a_change_that_would_void_an_approval_is_left() {
        for text in [
            "---\ntitle: A\r\nstatus: implementing\n---\nx\n",
            "---\nstatus: implementing\n  since May\n---\nx\n",
        ] {
            let out = migrate(text, Approval::OfText);
            assert_eq!(out.text, None, "{text:?}");
            assert!(out.changes.is_empty());
            assert!(out.left[0].contains("would void the approval"), "{out:?}");
        }
    }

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

    fn moved(text: &str) -> String {
        let done = migrate(text, Approval::None);
        assert_eq!(done.left, Vec::<String>::new(), "{text}");
        done.text.unwrap()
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
        // On a note it says that the note is current, not that work goes on.
        assert_eq!(migrated("active"), None);

        for (from, to) in [
            (
                "title: P\nstatus: review\n",
                "title: P\nstatus: awaiting_approval\n_status: review\n",
            ),
            (
                "title: P\nstatus: final\n",
                "title: P\nwork: done\n_status: final\n",
            ),
            (
                "status: blocked on legal\ntype: plan\n",
                "type: plan\n_status: blocked on legal\n",
            ),
            (
                "type: note\nstatus: active\n",
                "type: note\n_status: active\n",
            ),
        ] {
            let text = moved(&format!("---\n{from}---\nBody\n"));
            assert_eq!(text, format!("---\n{to}---\nBody\n"));
            assert_eq!(migrate(&text, Approval::None), Migration::default());
        }
        for same in ["---\nstatus: approved\n---\n", "plain\n"] {
            assert_eq!(migrate(same, Approval::None), Migration::default());
        }
    }

    #[test]
    fn a_type_becomes_one_of_the_set_or_is_named() {
        for (from, to) in [
            ("bugfix", "plan"),
            ("design", "plan"),
            ("recap", "report"),
            ("review", "report"),
            ("spec", "reference"),
            ("QA", "reference"),
            ("todo", "note"),
            ("handoff", "note"),
            ("draft", "note"),
            ("Plan", "plan"),
        ] {
            assert_eq!(
                moved(&format!("---\ntype: {from}\nstatus: draft\n---\nx\n")),
                format!("---\ntype: {to}\nstatus: draft\n---\nx\n")
            );
        }
        for kept in TYPES {
            let text = format!("---\ntype: {kept}\n---\nx\n");
            assert_eq!(migrate(&text, Approval::None), Migration::default());
        }
        // The state still moves when the type has no match.
        let archive = migrate("---\ntype: archive\nstatus: done\n---\nx\n", Approval::None);
        assert_eq!(
            archive.text.as_deref(),
            Some("---\ntype: archive\nwork: done\n_status: done\n---\nx\n")
        );
        assert_eq!(archive.left, ["`type: archive` has no match in the set"]);
    }

    #[test]
    fn a_disposition_becomes_status_or_work_or_is_named() {
        for (from, to) in [
            (
                "status: done\ndisposition: archive\n",
                "work: done\n_status: done\n",
            ),
            (
                "status: abandoned\ndisposition: archive\n",
                "work: dropped\n_status: abandoned\n",
            ),
            ("disposition: superseded\n", "status: superseded\n"),
            (
                "status: done\ndisposition: superseded\n",
                "status: superseded\nwork: done\n_status: done\n",
            ),
            ("disposition: partial\n", "work: in_progress\n"),
            (
                "status: approved\ndisposition: Partial\n",
                "status: approved\nwork: in_progress\n",
            ),
            ("status: draft\ndisposition: open\n", "status: draft\n"),
            (
                "status: implementing\ndisposition: open\n",
                "work: in_progress\n_status: implementing\n",
            ),
        ] {
            let text = moved(&format!("---\n{from}---\nx\n"));
            assert_eq!(text, format!("---\n{to}---\nx\n"));
            assert_eq!(migrate(&text, Approval::None), Migration::default());
        }
        for (from, why) in [
            (
                "status: done\ndisposition: partial\n",
                "disagrees with `status: done`",
            ),
            (
                "status: awaiting_approval\ndisposition: archive\n",
                "disagrees",
            ),
            ("status: active\ndisposition: archive\n", "disagrees"),
            ("status: approved\ndisposition: superseded\n", "disagrees"),
            ("disposition: archive\n", "no status and no work"),
            ("disposition: later\n", "`disposition: later`"),
            ("status: done\nwork: todo\n", "disagrees with `work: todo`"),
            ("status: weird\n_status: kept\n", "is taken"),
            ("work: shipped\n", "outside its set"),
        ] {
            let text = format!("---\n{from}---\nx\n");
            let done = migrate(&text, Approval::None);
            assert_eq!(done.text, None, "{from}");
            assert!(done.left[0].contains(why), "{from}: {:?}", done.left);
        }
    }

    #[test]
    fn an_approval_that_holds_covers_the_migrated_text() {
        let subject = super::super::review_subject;
        for (from, to) in [
            (
                "status: approved\ntype: bugfix\ndisposition: partial\n",
                "status: approved\ntype: bugfix\ndisposition: partial\nwork: in_progress\n",
            ),
            (
                "status: implementing\ndisposition: open\n",
                "status: approved\ndisposition: open\nwork: in_progress\n",
            ),
        ] {
            let text = format!("---\n{from}---\nx\n");
            let done = migrate(&text, Approval::OfText);
            let new = done.text.unwrap();
            assert_eq!(new, format!("---\n{to}---\nx\n"));
            assert_eq!(subject(&new), subject(&text));
            assert!(!done.left.is_empty());
            assert_eq!(migrate(&new, Approval::OfText).text, None);
        }
        let weird = migrate("---\nstatus: on hold\n---\nx\n", Approval::OfText);
        assert!(weird.text.is_none() && weird.left[0].contains("void the approval"));
        let bytes = migrate("---\nstatus: done\n---\nx\n", Approval::OfBytes);
        assert!(bytes.text.is_none() && bytes.left[0].contains("exact text"));
        let fine = migrate("---\nstatus: approved\n---\nx\n", Approval::OfBytes);
        assert_eq!(fine, Migration::default());
    }

    #[test]
    fn a_write_adds_no_old_type_and_no_disposition() {
        let err = check("p", "---\ntype: bugfix\n---\n", None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("`plan` is the closest"), "{err}");
        assert!(check("p", "---\ntype: archive\n---\n", None).is_err());
        let old = "---\ntype: bugfix\ndisposition: open\n---\nOne.\n";
        assert!(check("p", &old.replace("One", "Two"), Some(old)).is_ok());
        assert!(check("p", &old.replace("bugfix", "spec"), Some(old)).is_err());
        let err = check("p", &old.replace("open", "archive"), Some(old))
            .unwrap_err()
            .to_string();
        assert!(err.contains("no longer a field"), "{err}");
        assert!(check("p", "---\ntype: plan\n---\n", Some(old)).is_ok());
    }

    #[test]
    fn free_text_with_a_colon_reads_back_as_written() {
        let moved = moved("---\nstatus: waiting: on Ana # maybe\n---\n");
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
