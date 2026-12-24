// `ag server import`: copy a machine's store, and its vault's ciphertext,
// into the server's data folder. The files copied are the ones a sync would
// share: what git tracks in the store, and new files that its ignores let
// in. Files that stay on one machine, such as a project's local folder or
// agents' databases under memory/, stay behind, as do links.
//
// The store's git history comes along under refs/ag/import/, so the review
// rounds that name an older version of a doc can still show it.

use super::Server;
use super::history::{self, Author};
use crate::home::AGENT_FOLDERS;
use crate::{Error, Home, Result, git};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Default)]
pub struct Report {
    // Files copied, by top folder.
    pub copied: BTreeMap<String, usize>,
    // Files already on the server with the same bytes.
    pub same: usize,
    // Links and other entries that are not plain files, left behind.
    pub skipped: Vec<String>,
    // The ref that holds the store's history, when it could be fetched.
    pub history: Option<String>,
    pub commit: Option<String>,
    // The old fields of docs that were brought into the fixed sets on the
    // way in, and those that were left.
    pub fields: Vec<String>,
}

pub struct Options {
    // Replace files on the server that differ from the store's.
    pub replace: bool,
}

// The store's and the server's folders, checked to be two separate ones and
// the store to be a store.
fn folders(server: &Server, from: &Home) -> Result<(PathBuf, PathBuf)> {
    if !server.is_initialized() {
        return Err(Error::not_found(format!(
            "{} is not an ag server's data folder: run `ag server init` first",
            server.root().display()
        )));
    }
    let source = std::fs::canonicalize(&from.root).map_err(|e| Error::io(&from.root, e))?;
    let target = std::fs::canonicalize(server.root()).map_err(|e| Error::io(server.root(), e))?;
    if source == target || target.starts_with(&source) || source.starts_with(&target) {
        return Err(Error::invalid(
            "the store and the server's data folder must be two separate folders",
        ));
    }
    if !source.join(".git").exists() {
        return Err(Error::not_found(format!(
            "{} has no store: name one with --from",
            source.display()
        )));
    }
    Ok((source, target))
}

pub fn import(server: &Server, from: &Home, options: &Options) -> Result<Report> {
    super::statuses::check_settled(server)?;
    let (source, target) = folders(server, from)?;
    let store = Home {
        root: source.clone(),
    };
    let mut plan = Vec::new();
    for rel in shared_files(&source, &AGENT_FOLDERS)? {
        plan.push((source.join(&rel), rel));
    }
    let vault = source.join("vault");
    if vault.join(".git").exists() {
        for rel in shared_files(&vault, &["global", "projects"])? {
            plan.push((vault.join(&rel), Path::new("vault").join(rel)));
        }
    }
    let mut report = Report::default();
    let mut writes = Vec::new();
    let mut differ = Vec::new();
    for (from, rel) in plan {
        let meta = match std::fs::symlink_metadata(&from) {
            Ok(meta) => meta,
            // Tracked but removed on the machine: nothing to copy.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(Error::io(&from, e)),
        };
        if !meta.is_file() {
            report.skipped.push(rel.display().to_string());
            continue;
        }
        let to = target.join(&rel);
        if let Some(link) = link_on_the_way(&target, &rel) {
            return Err(Error::conflict(format!(
                "{} is a link on the server: import does not write through it",
                link.display()
            )));
        }
        let bytes = std::fs::read(&from).map_err(|e| Error::io(&from, e))?;
        let (bytes, fields) = super::statuses::imported_bytes(&store, &rel, bytes)?;
        match std::fs::read(&to) {
            Ok(existing) if existing == bytes => {
                report.same += 1;
                continue;
            }
            Ok(_) if !options.replace => {
                differ.push(rel.display().to_string());
                continue;
            }
            _ => {}
        }
        report.fields.extend(fields);
        writes.push((to, rel, bytes, meta));
    }
    if !differ.is_empty() {
        let shown: Vec<_> = differ.iter().take(10).cloned().collect();
        let more = differ.len().saturating_sub(shown.len());
        let more = if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        return Err(Error::conflict(format!(
            "{} files already on the server differ from the store's, so nothing was copied: {}{more}. Run again with --replace to take the store's",
            differ.len(),
            shown.join(", ")
        )));
    }
    report.history = fetch_history(&source, &target);
    for (to, rel, bytes, meta) in writes {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
        }
        let mode = unix_mode(&meta);
        crate::fs_util::write_atomic(&to, &bytes, mode, true)?;
        let top = rel
            .components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .unwrap_or_default();
        *report.copied.entry(top).or_default() += 1;
    }
    let machine = from
        .settings()
        .map(|s| s.machine)
        .unwrap_or_else(|_| "a store".to_string());
    report.commit = history::commit(&target, &Author::Server, &format!("import: from {machine}"))?;
    Ok(report)
}

#[derive(Debug, Default)]
pub struct DocsReport {
    // Docs the server lacked, copied whole with their comments.
    pub imported: Vec<String>,
    // Docs the server already has at the store's revision.
    pub same: usize,
    // Docs the server has at another revision, left as they are.
    pub conflicts: Vec<Conflict>,
    // Docs or folders of the store that could not be read.
    pub unreadable: Vec<String>,
    pub history: Option<String>,
    pub commit: Option<String>,
    // The old fields of docs that were brought into the fixed sets on the
    // way in, and those that were left.
    pub fields: Vec<String>,
}

#[derive(Debug)]
pub struct Conflict {
    pub doc: String,
    pub store: String,
    pub server: String,
}

// `ag server import --docs`: brings over the docs that a store has and the
// server lacks, each folder whole. A doc the server holds at another
// revision is named, never overwritten: the server's copy is the one people
// and agents have been writing since.
pub fn import_docs(server: &Server, from: &Home) -> Result<DocsReport> {
    super::statuses::check_settled(server)?;
    let (source, target) = folders(server, from)?;
    let store = Home {
        root: source.clone(),
    };
    let server_home = Home {
        root: target.clone(),
    };
    let mut report = DocsReport::default();
    let mut scopes: Vec<Option<String>> = vec![None];
    scopes.extend(crate::docs::projects(&store)?.into_iter().map(Some));
    let mut copies: Vec<PathBuf> = Vec::new();
    for project in &scopes {
        let scope = match project {
            Some(p) => crate::docs::Scope::Project(p),
            None => crate::docs::Scope::User,
        };
        let listed = match crate::docs::docs(&store, scope) {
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
            let text = match crate::docs::read(&doc) {
                Ok(text) => text,
                Err(e) => {
                    report.unreadable.push(format!("{label}: {e}"));
                    continue;
                }
            };
            // The text as the import would write it, so a doc the first
            // import brought in is the same at the second.
            let text = super::statuses::migration(&store, &doc, &text)?
                .text
                .unwrap_or(text);
            let store_revision = crate::docs::revision(&text);
            match crate::docs::find(&server_home, scope, &doc.name) {
                Ok(held) => {
                    let server_revision = crate::docs::read(&held)
                        .map(|t| crate::docs::revision(&t))
                        .unwrap_or_else(|e| format!("unreadable ({e})"));
                    if server_revision == store_revision {
                        report.same += 1;
                    } else {
                        report.conflicts.push(Conflict {
                            doc: label,
                            store: store_revision,
                            server: server_revision,
                        });
                    }
                    continue;
                }
                Err(e) if e.kind() == crate::ErrorKind::NotFound => {}
                Err(e) => {
                    report
                        .unreadable
                        .push(format!("{label} on the server: {e}"));
                    continue;
                }
            }
            let rel = doc
                .path
                .strip_prefix(&source)
                .map_err(|_| Error::new(format!("{} is outside the store", doc.path.display())))?
                .to_path_buf();
            let is_folder = rel.file_name().is_some_and(|n| n == "index.md");
            let files = match (is_folder, rel.parent()) {
                (true, Some(folder)) => {
                    let folder = folder.to_string_lossy().to_string();
                    shared_files(&source, &[folder.as_str()])?
                }
                _ => vec![rel.clone()],
            };
            if files.is_empty() {
                // Written but never shared: a sync would not carry it either.
                copies.push(rel);
            } else {
                copies.extend(files);
            }
            report.imported.push(label);
        }
    }
    if report.imported.is_empty() {
        return Ok(report);
    }
    for rel in &copies {
        let from = source.join(rel);
        let meta = match std::fs::symlink_metadata(&from) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(Error::io(&from, e)),
        };
        if !meta.is_file() {
            continue;
        }
        if let Some(link) = link_on_the_way(&target, rel) {
            return Err(Error::conflict(format!(
                "{} is a link on the server: import does not write through it",
                link.display()
            )));
        }
        let to = target.join(rel);
        let bytes = std::fs::read(&from).map_err(|e| Error::io(&from, e))?;
        let (bytes, fields) = super::statuses::imported_bytes(&store, rel, bytes)?;
        report.fields.extend(fields);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
        }
        crate::fs_util::write_atomic(&to, &bytes, unix_mode(&meta), true)?;
    }
    report.history = fetch_history(&source, &target);
    let machine = from
        .settings()
        .map(|s| s.machine)
        .unwrap_or_else(|_| "a store".to_string());
    report.commit = history::commit(
        &target,
        &Author::Server,
        &format!("import: {} docs from {machine}", report.imported.len()),
    )?;
    Ok(report)
}

// The files under `folders` that a sync would share: tracked, or new and not
// ignored. Paths are relative to `repo`.
fn shared_files(repo: &Path, folders: &[&str]) -> Result<Vec<PathBuf>> {
    let present: Vec<&str> = folders
        .iter()
        .copied()
        .filter(|f| repo.join(f).exists())
        .collect();
    if present.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec![
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
        "--",
    ];
    args.extend(present.iter().copied());
    let listed = git::run_raw(repo, &args)?;
    let mut files: Vec<PathBuf> = listed
        .split('\0')
        .filter(|p| !p.is_empty())
        .filter(|p| !p.split('/').any(|part| part == ".." || part == ".git"))
        .map(PathBuf::from)
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

fn link_on_the_way(root: &Path, rel: &Path) -> Option<PathBuf> {
    let mut at = root.to_path_buf();
    for part in rel.components() {
        at.push(part);
        if std::fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink()) {
            return Some(at);
        }
    }
    None
}

fn unix_mode(meta: &std::fs::Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(meta.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

// Keeps the store's history beside the server's own. A store with no
// commits, or a clone git cannot read whole, imports without it.
fn fetch_history(source: &Path, target: &Path) -> Option<String> {
    git::head_id(source).ok().flatten()?;
    let name = format!(
        "refs/ag/import/{}",
        crate::secrets::stamp::now().replace(['.', ':'], "-")
    );
    let source = source.to_string_lossy();
    let spec = format!("+HEAD:{name}");
    match git::run(
        target,
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            &source,
            &spec,
        ],
    ) {
        Ok(_) => Some(name),
        Err(e) => {
            eprintln!("ag: the store's history stays behind: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::home::{STORE_IGNORES, VAULT_IGNORES};

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn commit_all(repo: &Path) {
        git::run(repo, &["add", "--all"]).unwrap();
        git::run_with(
            repo,
            &[
                "-c",
                "commit.gpgSign=false",
                "commit",
                "--quiet",
                "-m",
                "sync",
            ],
            &[
                ("GIT_AUTHOR_NAME", "t"),
                ("GIT_AUTHOR_EMAIL", "t@example.invalid"),
                ("GIT_COMMITTER_NAME", "t"),
                ("GIT_COMMITTER_EMAIL", "t@example.invalid"),
            ],
        )
        .unwrap();
    }

    fn store(root: &Path) -> Home {
        std::fs::create_dir_all(root).unwrap();
        git::run(root, &["init", "--quiet"]).unwrap();
        write(&root.join(".gitignore"), &STORE_IGNORES.join("\n"));
        write(
            &root.join("config.toml"),
            "machine = \"mac\"\n\n[remotes]\nstore = \"x\"\n",
        );
        write(&root.join("projects/demo/docs/plan/index.md"), "# Plan\n");
        write(&root.join("projects/demo/local/notes.txt"), "mine only");
        write(&root.join("memory/claude/notes.md"), "remember\n");
        write(&root.join("memory/claude/state.sqlite"), "db");
        write(&root.join("user/settings.toml"), "web_url = \"x\"\n");
        commit_all(root);
        // A new file not synced yet is shared too.
        write(&root.join("skills/review/SKILL.md"), "# Review\n");
        let vault = root.join("vault");
        std::fs::create_dir_all(&vault).unwrap();
        git::run(&vault, &["init", "--quiet"]).unwrap();
        write(&vault.join(".gitignore"), &VAULT_IGNORES.join("\n"));
        write(&vault.join("global/api.age"), "ciphertext");
        write(&vault.join("global/api.json"), "{\"plain\": true}");
        commit_all(&vault);
        Home {
            root: root.to_path_buf(),
        }
    }

    #[test]
    fn import_copies_what_a_sync_would_share() {
        let tmp = tempfile::tempdir().unwrap();
        let from = store(&tmp.path().join("store"));
        let server = Server::locate(Some(&tmp.path().join("server"))).unwrap();
        server.init().unwrap();
        let report = import(&server, &from, &Options { replace: false }).unwrap();
        let root = server.root();
        assert!(root.join("projects/demo/docs/plan/index.md").is_file());
        assert!(root.join("memory/claude/notes.md").is_file());
        assert!(root.join("skills/review/SKILL.md").is_file());
        assert!(root.join("vault/global/api.age").is_file());
        assert!(!root.join("vault/global/api.json").exists());
        assert!(!root.join("projects/demo/local/notes.txt").exists());
        assert!(!root.join("memory/claude/state.sqlite").exists());
        assert_eq!(report.copied.get("vault"), Some(&1));
        let history = report.history.unwrap();
        assert!(git::succeeds(root, &["rev-parse", "--verify", &history]));
        let log = git::run(root, &["log", "-1", "--format=%an|%s"]).unwrap();
        assert_eq!(log, "ag server|import: from mac");
        let tracked = git::run(root, &["ls-files"]).unwrap();
        assert!(tracked.contains("vault/global/api.age"), "{tracked}");

        let again = import(&server, &from, &Options { replace: false }).unwrap();
        assert!(again.copied.is_empty());
        assert_eq!(again.commit, None);

        write(
            &root.join("projects/demo/docs/plan/index.md"),
            "# Changed\n",
        );
        let refused = import(&server, &from, &Options { replace: false });
        assert!(refused.unwrap_err().to_string().contains("--replace"));
        import(&server, &from, &Options { replace: true }).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("projects/demo/docs/plan/index.md")).unwrap(),
            "# Plan\n"
        );
    }

    // Old fields come in migrated, and a second import of either kind sees
    // the same docs. A flat doc's approval is beside it, and still holds.
    #[test]
    fn import_brings_old_fields_into_the_sets() {
        let old = "---\ntype: bugfix\nstatus: implementing\ndisposition: open\n---\nA\n";
        let new = "---\ntype: plan\nwork: in_progress\n_status: implementing\n---\nA\n";
        let approved = "---\ntype: bugfix\nstatus: approved\n---\nB\n";
        for only_docs in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let from = store(&tmp.path().join("store"));
            let docs = from.root.join("projects/demo/docs");
            write(&docs.join("old/index.md"), old);
            write(&docs.join("flat.md"), approved);
            crate::comments::send_verdict(
                &docs.join("flat.comments"),
                "Ana",
                "",
                &crate::docs::review_subject(approved),
                "approve",
                "",
            )
            .unwrap();
            commit_all(&from.root);
            let server = Server::locate(Some(&tmp.path().join("server"))).unwrap();
            server.init().unwrap();
            let run = || {
                if only_docs {
                    let report = import_docs(&server, &from).unwrap();
                    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
                    (report.fields, report.imported.len())
                } else {
                    let report = import(&server, &from, &Options { replace: false }).unwrap();
                    (report.fields, report.copied.len())
                }
            };
            let (fields, _) = run();
            assert!(
                fields.iter().any(|f| f.contains("type: bugfix -> plan")),
                "{fields:?}"
            );
            let copied = server.root().join("projects/demo/docs");
            let read = |rel: &str| std::fs::read_to_string(copied.join(rel)).unwrap();
            assert_eq!(read("old/index.md"), new);
            // `--docs` lists doc folders only.
            if !only_docs {
                assert_eq!(read("flat.md"), approved);
            }
            assert_eq!(run(), (Vec::new(), 0));
        }
    }

    #[test]
    fn import_refuses_the_server_folder_itself() {
        let tmp = tempfile::tempdir().unwrap();
        let server = Server::locate(Some(tmp.path())).unwrap();
        server.init().unwrap();
        let same = Home {
            root: tmp.path().to_path_buf(),
        };
        assert!(import(&server, &same, &Options { replace: false }).is_err());
    }
}
