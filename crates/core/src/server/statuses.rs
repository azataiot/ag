// `ag server statuses`: brings every doc's `type:`, `status:` and `work:`
// into the fixed sets, and takes out `disposition:`. A value that plainly
// means one of a set becomes it; any other old status moves to `_status`, as
// free text. A doc whose fields disagree stays as it is and is named.
// Without `--apply` it only reports, so a person sees every value before a
// file changes.

use super::Server;
use super::history::{self, Author};
use crate::docs::{self, Approval, Doc, Field, Migration, Scope};
use crate::{Error, Home, Result, review};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

// Says, in the history's own folder, that a run writes docs. After a run
// that died, the files it wrote are told from the writes of others by it.
const RUNNING: &str = "ag-statuses-running";

// Refuses while a run that died has docs with no commit: any other commit
// would take them, and each would count as changed now.
pub(super) fn check_settled(server: &Server) -> Result<()> {
    if server.root().join(".git").join(RUNNING).exists() {
        return Err(Error::conflict(
            "a change of the docs' fields stopped before its end: run `ag server statuses --apply` to finish it",
        ));
    }
    Ok(())
}

#[derive(Debug, Default)]
pub struct Report {
    // For each field, each value found, as written, with how many docs have
    // it. Docs with no such field count under the empty value.
    pub found: BTreeMap<&'static str, BTreeMap<String, usize>>,
    // What changes in each doc that changes, by its label.
    pub changes: Vec<(String, Vec<String>)>,
    // What stays outside the sets in a doc, and why, by its label.
    pub left: Vec<(String, String)>,
    pub unreadable: Vec<String>,
    pub commit: Option<String>,
}

// What a value outside the sets becomes, when its own field alone decides.
fn becomes(field: &str, value: &str) -> String {
    if value.is_empty() || Field::of(field).is_some_and(|f| f.takes(value)) {
        return String::new();
    }
    match field {
        "status" => match docs::migrated_status(value) {
            Some((to, value)) => format!(" -> {}: {value}", to.key()),
            None => format!(" -> {}", docs::OLD_STATUS),
        },
        "type" => match docs::migrated_type(value) {
            Some(to) if to == value => String::new(),
            Some(to) => format!(" -> {to}"),
            None => " has no match in the set".to_string(),
        },
        _ => String::new(),
    }
}

impl Report {
    pub fn lines(&self, applied: bool) -> Vec<String> {
        let mut lines = Vec::new();
        for (field, values) in &self.found {
            lines.push(format!("{field} found:"));
            for (value, count) in values {
                let shown = if value.is_empty() { "(none)" } else { value };
                lines.push(format!("  {shown}: {count}{}", becomes(field, value)));
            }
        }
        for (label, changes) in &self.changes {
            lines.push(format!("{label}: {}", changes.join("; ")));
        }
        for (label, why) in &self.left {
            lines.push(format!("left {label}: {why}"));
        }
        let verb = if applied { "changed" } else { "would change" };
        lines.push(format!(
            "{} docs {verb}, {} values left for a person to settle",
            self.changes.len(),
            self.left.len()
        ));
        if !applied && !self.changes.is_empty() {
            lines.push("run `ag server statuses --apply` to change them".to_string());
        }
        for u in &self.unreadable {
            lines.push(format!("cannot read {u}"));
        }
        lines
    }
}

// A doc's migration, which keeps the approval that holds on its text.
pub(crate) fn migration(home: &Home, doc: &Doc, text: &str) -> Result<Migration> {
    let plain = docs::migrate(text, Approval::None);
    if plain.text.is_none() {
        return Ok(plain);
    }
    Ok(match review::approval_of(home, doc)? {
        Approval::None => plain,
        holds => docs::migrate(text, holds),
    })
}

pub fn statuses(server: &Server, apply: bool) -> Result<Report> {
    let _lock = if apply {
        Some(server.lock_folder()?)
    } else {
        server.open()?;
        None
    };
    let mut report = Report::default();
    let home = &server.home;
    let mut writes = Vec::new();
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
            let read = docs::read(&doc).and_then(|text| {
                let migration = migration(home, &doc, &text)?;
                Ok((text, migration))
            });
            let (text, migration) = match read {
                Ok(read) => read,
                Err(e) => {
                    report.unreadable.push(format!("{label}: {e}"));
                    continue;
                }
            };
            let meta = docs::frontmatter(&text);
            for field in ["type", "status", "work", docs::DISPOSITION] {
                let value = meta.get(field).cloned().unwrap_or_default();
                let values = report.found.entry(field).or_default();
                *values.entry(value).or_default() += 1;
            }
            let left = migration.left.into_iter().map(|why| (label.clone(), why));
            report.left.extend(left);
            if let Some(updated) = migration.text {
                writes.push((doc.path, updated));
                report.changes.push((label, migration.changes));
            }
        }
    }
    if apply {
        report.commit = write(server, &writes)?;
    }
    Ok(report)
}

// Writes the docs and records them in one commit of their own. Files that
// another write left unrecorded go in a commit before it, unless an earlier
// run died here: then they are the docs it wrote.
fn write(server: &Server, writes: &[(PathBuf, String)]) -> Result<Option<String>> {
    let root = server.root();
    let running = root.join(".git").join(RUNNING);
    let died = running.exists();
    if writes.is_empty() && !died {
        return Ok(None);
    }
    if !died {
        history::commit(
            root,
            &Author::Server,
            "record files that no write recorded, before statuses",
        )?;
        std::fs::write(&running, "").map_err(|e| Error::io(&running, e))?;
    }
    for (path, text) in writes {
        crate::fs_util::write_atomic(path, text.as_bytes(), None, true)?;
    }
    let commit = history::commit(
        root,
        &Author::Migration,
        "statuses: every doc's type, status and work into the fixed sets",
    )?;
    std::fs::remove_file(&running).map_err(|e| Error::io(&running, e))?;
    Ok(commit)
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

// A doc's text as an import brings it in: with its old fields brought into
// the fixed sets. Any other file comes in as it is. Comparing the store's
// file with the server's after this keeps a second import from seeing a
// difference that the first one made. Answers the changes, for the import's
// report.
pub(crate) fn imported_bytes(
    store: &Home,
    rel: &Path,
    bytes: Vec<u8>,
) -> Result<(Vec<u8>, Vec<String>)> {
    if !is_doc_text(rel) {
        return Ok((bytes, Vec::new()));
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok((bytes, Vec::new()));
    };
    let doc = Doc {
        name: String::new(),
        path: store.root.join(rel),
        meta: docs::frontmatter(text),
    };
    let migration = migration(store, &doc, text)?;
    let left = migration.left.iter().map(|why| format!("left, {why}"));
    let said = migration
        .changes
        .iter()
        .cloned()
        .chain(left)
        .map(|s| format!("{}: {s}", rel.display()))
        .collect();
    Ok((migration.text.map_or(bytes, String::into_bytes), said))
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

    fn served(docs: &[(&str, &str)]) -> (tempfile::TempDir, Server) {
        let tmp = tempfile::tempdir().unwrap();
        let server = Server::locate(Some(&tmp.path().join("data"))).unwrap();
        server.init().unwrap();
        for (name, text) in docs {
            write_doc(&server, name, text);
        }
        (tmp, server)
    }

    fn path(server: &Server, name: &str) -> PathBuf {
        let docs = server.root().join("projects/demo/docs");
        docs.join(name).join("index.md")
    }

    fn write_doc(server: &Server, name: &str, text: &str) {
        let path = path(server, name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn text(server: &Server, name: &str) -> String {
        std::fs::read_to_string(path(server, name)).unwrap()
    }

    // Commits as of `at`, in seconds, so that the order of two is sure.
    fn commit_at(server: &Server, at: i64) {
        let root = server.root();
        crate::git::run(root, &["add", "--all"]).unwrap();
        let date = format!("{at} +0000");
        crate::git::run_with(
            root,
            &["commit", "--quiet", "-m", "write"],
            &[
                ("GIT_AUTHOR_NAME", "t"),
                ("GIT_AUTHOR_EMAIL", "t@example.invalid"),
                ("GIT_COMMITTER_NAME", "t"),
                ("GIT_COMMITTER_EMAIL", "t@example.invalid"),
                ("GIT_AUTHOR_DATE", &date),
                ("GIT_COMMITTER_DATE", &date),
            ],
        )
        .unwrap();
    }

    fn times(server: &Server) -> std::collections::HashMap<String, i64> {
        docs::commit_times(&server.home).unwrap()
    }

    #[test]
    fn a_dry_run_reports_and_apply_changes_and_records() {
        let (_tmp, server) = served(&[
            ("a", "---\nstatus: final\n---\nA\n"),
            ("b", "---\nstatus: blocked on legal\n---\nB\n"),
            ("c", "---\nstatus: approved\ntype: plan\n---\nC\n"),
            ("e", "---\nstatus: review\ntype: spec\n---\nE\n"),
            ("d", "# D\n"),
            ("f", "---\nstatus: draft\ndisposition: archive\n---\nF\n"),
        ]);
        let dry = statuses(&server, false).unwrap();
        assert_eq!(dry.found["status"].get("final"), Some(&1));
        assert_eq!(dry.found["status"].get(""), Some(&1));
        assert_eq!(dry.changes.len(), 3);
        let said = dry.lines(false).join("\n");
        for line in [
            "  final: 1 -> work: done",
            "  review: 1 -> status: awaiting_approval",
            "  blocked on legal: 1 -> _status",
            "  spec: 1 -> reference",
            "  plan: 1",
            "  archive: 1",
            "left demo/f: `disposition: archive` disagrees with `status: draft`",
            "3 docs would change, 1 values left for a person to settle",
        ] {
            assert!(said.lines().any(|l| l == line), "{line}: {said}");
        }
        assert_eq!(text(&server, "a"), "---\nstatus: final\n---\nA\n");
        let applied = statuses(&server, true).unwrap();
        assert!(applied.commit.is_some());
        assert_eq!(
            text(&server, "a"),
            "---\nwork: done\n_status: final\n---\nA\n"
        );
        assert_eq!(
            text(&server, "b"),
            "---\n_status: blocked on legal\n---\nB\n"
        );
        let again = statuses(&server, true).unwrap();
        assert!(again.changes.is_empty() && again.commit.is_none());
    }

    #[test]
    fn apply_keeps_the_change_time_of_each_doc() {
        let (_tmp, server) = served(&[("old", "---\nstatus: final\n---\nA\n")]);
        commit_at(&server, 1_700_000_100);
        write_doc(&server, "newer", "---\nstatus: draft\n---\nB\n");
        commit_at(&server, 1_700_000_200);
        let before = times(&server);
        assert_eq!(before["projects/demo/docs/old"], 1_700_000_100);
        assert!(statuses(&server, true).unwrap().commit.is_some());
        assert_eq!(times(&server), before);
        // A later write counts again.
        write_doc(&server, "old", "---\nwork: done\n---\nC\n");
        commit_at(&server, 1_700_000_300);
        assert_eq!(times(&server)["projects/demo/docs/old"], 1_700_000_300);
    }

    #[test]
    fn a_run_after_one_that_died_records_the_docs_it_wrote() {
        let (_tmp, server) = served(&[("a", "---\nstatus: final\n---\nA\n")]);
        commit_at(&server, 1_700_000_100);
        let before = times(&server);
        let migrated = docs::migrate(&text(&server, "a"), Approval::None);
        write_doc(&server, "a", &migrated.text.unwrap());
        std::fs::write(server.root().join(".git").join(RUNNING), "").unwrap();
        let refused = server.take_lock().unwrap_err().to_string();
        assert!(refused.contains("ag server statuses --apply"), "{refused}");
        let again = statuses(&server, true).unwrap();
        assert!(again.changes.is_empty() && again.commit.is_some());
        assert_eq!(times(&server), before);
        assert!(server.take_lock().is_ok());
        assert!(statuses(&server, true).unwrap().commit.is_none());
    }

    #[test]
    fn a_file_that_no_write_recorded_keeps_its_own_commit() {
        let (_tmp, server) = served(&[("a", "---\nstatus: final\n---\nA\n")]);
        commit_at(&server, 1_700_000_100);
        write_doc(&server, "b", "---\nstatus: draft\n---\nB\n");
        statuses(&server, true).unwrap();
        let times = times(&server);
        assert_eq!(times["projects/demo/docs/a"], 1_700_000_100);
        assert!(times["projects/demo/docs/b"] > 1_700_000_100);
    }

    #[test]
    fn an_approval_still_holds_after_apply() {
        let approved = "---\ntype: bugfix\nstatus: approved\ndisposition: partial\n---\nA\n";
        let (_tmp, server) = served(&[("a", approved), ("b", approved)]);
        let find = || docs::find(&server.home, Scope::Project("demo"), "a").unwrap();
        let holds = || review::approval_of(&server.home, &find()).unwrap();
        crate::comments::send_verdict(
            &find().comments_dir(),
            "Ana",
            &docs::blob(&server.home, &find()).unwrap(),
            &docs::review_subject(approved),
            "approve",
            "",
        )
        .unwrap();
        assert_eq!(holds(), Approval::OfText);
        let report = statuses(&server, true).unwrap();
        assert_eq!(report.left.len(), 2, "{:?}", report.left);
        assert!(text(&server, "a").contains("work: in_progress"));
        assert_eq!(
            text(&server, "b"),
            "---\ntype: plan\nstatus: approved\nwork: in_progress\n---\nA\n"
        );
        assert_eq!(holds(), Approval::OfText);
        let again = statuses(&server, true).unwrap();
        assert!(again.changes.is_empty() && again.commit.is_none());
    }
}
