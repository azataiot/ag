// `ag server statuses`: brings every doc's `status:` into the fixed set.
// A status that plainly means one of the set becomes it; any other moves to
// `_status`, as free text, and the doc is left with no status. Without
// `--apply` it only reports, so a person sees every value before a file
// changes.

use super::Server;
use super::history::{self, Author};
use crate::Result;
use crate::docs::{self, Scope, StatusChange};
use std::collections::BTreeMap;
use std::path::{Component, Path};

#[derive(Debug, Default)]
pub struct Report {
    // Each status value found, as written, with how many docs have it.
    // Docs with no status count under the empty value.
    pub found: BTreeMap<String, usize>,
    // Each doc whose status changes or cannot, by its label.
    pub changes: Vec<(String, StatusChange)>,
    pub unreadable: Vec<String>,
    pub commit: Option<String>,
}

impl Report {
    pub fn lines(&self, applied: bool) -> Vec<String> {
        let mut lines = vec!["statuses found:".to_string()];
        for (value, count) in &self.found {
            let shown = if value.is_empty() {
                "(none)".to_string()
            } else {
                value.clone()
            };
            let note = if value.is_empty() || docs::is_status(value) {
                String::new()
            } else {
                match docs::migrated_status(value) {
                    Some((field, to)) => format!(" -> {}: {to}", field.key()),
                    None => format!(" -> {}", docs::OLD_STATUS),
                }
            };
            lines.push(format!("  {shown}: {count}{note}"));
        }
        let verb = if applied { "changed" } else { "would change" };
        let mut changed = 0;
        for (label, change) in &self.changes {
            let line = match change {
                StatusChange::Keep => continue,
                StatusChange::Map { from, field, to } => {
                    changed += 1;
                    format!(
                        "{label}: {from} -> {}: {to}, the old text kept as _status",
                        field.key()
                    )
                }
                StatusChange::Move { from } => {
                    changed += 1;
                    format!("{label}: {from} -> _status, with no status")
                }
                StatusChange::Blocked { from } => format!(
                    "{label}: {from} is not a status and the doc already has _status or another work, so it stays: set them with `ag docs status` and `ag docs work`"
                ),
            };
            lines.push(line);
        }
        lines.push(format!("{changed} docs {verb}"));
        if !applied && changed > 0 {
            lines.push("run `ag server statuses --apply` to change them".to_string());
        }
        for u in &self.unreadable {
            lines.push(format!("cannot read {u}"));
        }
        lines
    }
}

pub fn statuses(server: &Server, apply: bool) -> Result<Report> {
    let _lock = if apply {
        Some(server.take_lock()?)
    } else {
        server.open()?;
        None
    };
    let mut report = Report::default();
    let home = &server.home;
    let mut scopes: Vec<Option<String>> = vec![None];
    scopes.extend(docs::projects(home)?.into_iter().map(Some));
    for project in &scopes {
        let scope = match project {
            Some(p) => Scope::Project(p),
            None => Scope::User,
        };
        let listed = match docs::docs(home, scope) {
            Ok(listed) => listed,
            Err(e) if e.kind() == crate::ErrorKind::NotFound => continue,
            Err(e) => {
                report.unreadable.push(format!("{}: {e}", scope.label()));
                continue;
            }
        };
        report.unreadable.extend(listed.unreadable);
        for doc in listed.items {
            let label = match project {
                Some(p) => format!("{p}/{}", doc.name),
                None => format!("user/{}", doc.name),
            };
            let text = match docs::read(&doc) {
                Ok(text) => text,
                Err(e) => {
                    report.unreadable.push(format!("{label}: {e}"));
                    continue;
                }
            };
            let value = docs::frontmatter(&text)
                .get("status")
                .cloned()
                .unwrap_or_default();
            *report.found.entry(value).or_default() += 1;
            let change = docs::plan_status(&text);
            if change == StatusChange::Keep {
                continue;
            }
            if apply && let Some(updated) = docs::migrate_status(&text) {
                crate::fs_util::write_atomic(&doc.path, updated.as_bytes(), None, true)?;
            }
            report.changes.push((label, change));
        }
    }
    let changed = report
        .changes
        .iter()
        .any(|(_, c)| matches!(c, StatusChange::Map { .. } | StatusChange::Move { .. }));
    if apply && changed {
        report.commit = history::commit(
            server.root(),
            &Author::Server,
            "statuses: every doc's status into the fixed set",
        )?;
    }
    Ok(report)
}

// Whether a path under a store or a server's data folder is a doc's text:
// `projects/<p>/docs/<name>/index.md`, `user/docs/<name>/index.md`, or a
// flat `<name>.md` directly in such a docs folder.
pub(crate) fn is_doc_text(rel: &Path) -> bool {
    let parts: Vec<String> = rel
        .components()
        .map(|c| match c {
            Component::Normal(p) => p.to_string_lossy().to_string(),
            _ => String::new(),
        })
        .collect();
    let rest = match parts.first().map(String::as_str) {
        Some("projects") if parts.len() > 2 && parts[2] == "docs" => &parts[3..],
        Some("user") if parts.len() > 1 && parts[1] == "docs" => &parts[2..],
        _ => return false,
    };
    match rest {
        [_, index] => index == docs::INDEX,
        [file] => file.ends_with(".md"),
        _ => false,
    }
}

// A doc's text as an import brings it in: with its old status brought into
// the fixed set, so a store's free text reaches the server as `_status`.
// Any other file comes in as it is. Comparing the store's file with the
// server's after this keeps a second import from seeing a difference that
// the first one made. Answers the change, for the import's report.
pub(crate) fn imported_bytes(rel: &Path, bytes: Vec<u8>) -> (Vec<u8>, Option<String>) {
    if !is_doc_text(rel) {
        return (bytes, None);
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return (bytes, None);
    };
    let change = docs::plan_status(text);
    let said = match &change {
        StatusChange::Keep => return (bytes, None),
        StatusChange::Map { from, field, to } => {
            format!("{}: {from} -> {}: {to}", rel.display(), field.key())
        }
        StatusChange::Move { from } => format!("{}: {from} -> _status", rel.display()),
        StatusChange::Blocked { from } => format!(
            "{}: status {from} stays, since the doc already has _status or another work",
            rel.display()
        ),
    };
    match docs::migrate_status(text) {
        Some(updated) => (updated.into_bytes(), Some(said)),
        None => (bytes, Some(said)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_texts_are_told_from_other_files() {
        for yes in [
            "projects/demo/docs/plan/index.md",
            "projects/demo/docs/plan.md",
            "user/docs/notes/index.md",
        ] {
            assert!(is_doc_text(Path::new(yes)), "{yes}");
        }
        for no in [
            "projects/demo/docs/plan/comments/a.md",
            "projects/demo/memory/claude/plan.md",
            "projects/demo/docs/plan/notes.md",
            "skills/x/SKILL.md",
            "user/memory/a.md",
        ] {
            assert!(!is_doc_text(Path::new(no)), "{no}");
        }
    }

    #[test]
    fn a_dry_run_reports_and_apply_changes_and_records() {
        let tmp = tempfile::tempdir().unwrap();
        let server = Server::locate(Some(&tmp.path().join("data"))).unwrap();
        server.init().unwrap();
        let docs = server.root().join("projects/demo/docs");
        for (name, text) in [
            ("a", "---\nstatus: final\n---\nA\n"),
            ("b", "---\nstatus: blocked on legal\n---\nB\n"),
            ("c", "---\nstatus: approved\nwork: done\n---\nC\n"),
            ("e", "---\nstatus: review\n---\nE\n"),
            ("d", "# D\n"),
        ] {
            std::fs::create_dir_all(docs.join(name)).unwrap();
            std::fs::write(docs.join(name).join("index.md"), text).unwrap();
        }
        let dry = statuses(&server, false).unwrap();
        assert_eq!(dry.found.get("final"), Some(&1));
        assert_eq!(dry.found.get(""), Some(&1));
        assert_eq!(dry.changes.len(), 3);
        let said = dry.lines(false).join("\n");
        assert!(said.contains("final: 1 -> work: done"), "{said}");
        assert!(
            said.contains("review: 1 -> status: awaiting_approval"),
            "{said}"
        );
        assert!(said.contains("blocked on legal: 1 -> _status"), "{said}");
        assert!(said.contains("3 docs would change"), "{said}");
        assert_eq!(
            std::fs::read_to_string(docs.join("a/index.md")).unwrap(),
            "---\nstatus: final\n---\nA\n"
        );
        let applied = statuses(&server, true).unwrap();
        assert!(applied.commit.is_some());
        assert_eq!(
            std::fs::read_to_string(docs.join("a/index.md")).unwrap(),
            "---\nwork: done\n_status: final\n---\nA\n"
        );
        assert_eq!(
            std::fs::read_to_string(docs.join("b/index.md")).unwrap(),
            "---\n_status: blocked on legal\n---\nB\n"
        );
        let again = statuses(&server, true).unwrap();
        assert!(again.changes.is_empty() && again.commit.is_none());
    }
}
