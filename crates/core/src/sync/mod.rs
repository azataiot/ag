mod guards;
mod rebase;
mod signing;

pub use guards::Links;
pub use signing::Signing;

use crate::home::{LOCAL_PATHS, STORE_IGNORES, VAULT_IGNORES};
use crate::ignore::ensure_lines;
use crate::{Error, Home, Result, git};
use guards::{
    FROM_INPUT, glob_holds, pathspecs, refuse_foreign_changes, refuse_links, refuse_listed_links,
    refuse_machine_only, refuse_unfinished, unmerged_files, unstage,
};
use rebase::pull_rebase;
use signing::{
    drop_settled_approvals, ref_target, sign_outgoing, under_signing, vault_signing, verified_ref,
    verify_first_signing, verify_incoming,
};
use std::path::{Path, PathBuf};

pub const COMMIT_PREFIX: &str = "az: sync from ";
pub const STORE_PATHS: [&str; 5] = ["projects", "user", "memory", "skills", ".gitignore"];
pub const VAULT_PATHS: [&str; 5] = ["global", "projects", "recipients", "signers", ".gitignore"];
const OPERATIONS: [&str; 5] = [
    "MERGE_HEAD",
    "rebase-merge",
    "rebase-apply",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
];

// The sync timer, the web server and agents all sync one clone. Two runs at
// once race on the index and on the push, so they take turns.
const LOCK_FILE: &str = "a3t-sync.lock";

// Another machine can push between this run's fetch and its push. The run
// then fetches and rebases again, a few times at most.
const PUSH_ATTEMPTS: usize = 3;

// Agent memory is written a few lines at a time on each machine, most often
// at the end of the same index file. Two machines that each add a line there
// make a conflict in a plain rebase, and that conflict stops the sync of the
// whole store. A union merge keeps the lines of both sides instead. The rule
// lives in the clone's own info/attributes, so it is never a tracked file that
// two versions of ag could write differently, and it covers the replay
// worktree too. Docs, rules and skills keep the plain merge: a conflict there
// still stops the sync and names the file.
//
// The store's .gitignore is a list that sync adds missing lines to, at the
// end. Two machines on different versions of ag add different lines there,
// which is the same conflict, so it takes the union merge too.
pub const MERGE_ATTRIBUTES: [&str; 3] = [
    "/.gitignore merge=union",
    "/memory/**/*.md merge=union",
    "/projects/*/memory/**/*.md merge=union",
];

pub fn sync(home: &Home) -> Result<Vec<String>> {
    sync_scoped(home, None)
}

// A session hook syncs for the project that the session works in. The edits
// of other projects stay on this machine for their own sessions or a plain
// `ag sync`, so the half-written files of one project never leave with the
// work of another, and they never meet a conflict in its sync.
pub fn sync_project(home: &Home, project: &str) -> Result<Vec<String>> {
    sync_scoped(home, Some(project))
}

fn sync_scoped(home: &Home, scope: Option<&str>) -> Result<Vec<String>> {
    let settings = home.settings()?;
    let _turn = take_turn(&home.root)?;
    crate::screen::refuse_old_aside(&home.root)?;
    crate::memory::screen_linked(home)?;
    crate::secrets::key_list::screen(home)?;
    let mut report = crate::memory::copy_all(home)?;
    ensure_lines(&home.root.join(".gitignore"), &STORE_IGNORES, true)?;
    ensure_lines(
        &home.root.join(".gitignore"),
        &crate::docs::STORE_IGNORES,
        true,
    )?;
    // A clone's .git is a folder, which saves a git call on each sync.
    let dot_git = home.root.join(".git");
    let store_git = if dot_git.is_dir() {
        Some(dot_git)
    } else if dot_git.exists() {
        Some(git_dir(&home.root)?)
    } else {
        None
    };
    if let Some(store_git) = &store_git {
        ensure_lines(
            &store_git.join("info").join("attributes"),
            &MERGE_ATTRIBUTES,
            true,
        )?;
    }
    let held = crate::screen::held_back(home)?;
    let mut held_paths: Vec<String> = held.iter().map(|h| h.path.clone()).collect();
    report.extend(held.iter().filter_map(crate::screen::Held::line));
    if let Some(store_git) = &store_git {
        for path in rebase::still_marked(&home.root, store_git)? {
            report.push(format!(
                "{}{path}: it still holds conflict markers from a merge. Keep the lines you want and remove the markers",
                crate::screen::HELD_PREFIX
            ));
            held_paths.push(path);
        }
    }
    let mut deferred = Vec::new();
    if let Some(project) = scope {
        deferred = other_projects_changes(&home.root, project, None)?;
        if !deferred.is_empty() {
            report.push(format!(
                "store: left {} file(s) of other projects for their own sync",
                deferred.len()
            ));
        }
    }
    // On a machine that uses an ag server, docs live there: an edit to a doc
    // in the store stays on this machine instead of reaching other stores.
    let kept_docs = if uses_server() {
        doc_changes(&home.root, scope)?
    } else {
        Vec::new()
    };
    report.extend(kept_doc_lines(&kept_docs));
    deferred.extend(kept_docs.iter().cloned());
    deferred.sort();
    deferred.dedup();
    // A merge in this run can leave a file with markers, so each pass reads
    // the list of such files again.
    let store_pass = |deferred: &[String]| {
        let mut held = held_paths.clone();
        if let Some(store_git) = &store_git {
            held.extend(rebase::still_marked(&home.root, store_git)?);
        }
        held.extend(deferred.iter().cloned());
        held.sort();
        held.dedup();
        sync_repo(Pass {
            repo: &home.root,
            owned: &STORE_PATHS,
            links: Links::Refuse,
            label: "store",
            machine: &settings.machine,
            signing: None,
            derived: Some(&KEY_LISTS),
            push_first: true,
            machine_only: &[LOCAL_PATHS],
            held: &held,
            mergeable: deferred,
        })
    };
    // A full sync that stops on a conflict inside some projects syncs the
    // rest. It takes back the commit that it just made, which no remote
    // holds, and syncs again with the files of those projects held back,
    // so their pull merges the two edits in place.
    let store = || -> Result<Synced> {
        if let Some(project) = scope {
            refuse_unsent_of_other_projects(&home.root, project)?;
        }
        let first = store_pass(&deferred);
        let Err(e) = first else { return first };
        if scope.is_some() {
            return Err(e);
        }
        let Some(projects) = conflicted_projects(&e) else {
            return Err(e);
        };
        if !take_back_own_commit(&home.root, &settings.machine) {
            return Err(e);
        }
        let mut left = kept_docs.clone();
        for project in &projects {
            left.extend(project_changes(&home.root, project)?);
        }
        let mut synced = store_pass(&left)?;
        synced.merged.insert(
            0,
            format!(
                "store: {} stopped on a conflict, so the sync merged it in place and synced the rest",
                projects
                    .iter()
                    .map(|p| format!("project {p}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
        Ok(synced)
    };
    let mut not_told = None;
    let mut told = |synced: Synced| {
        // Told at once: a later failure of the vault must not leave the
        // web view without the news of a push that did happen.
        if synced.pushed {
            not_told = crate::signal::tell_host(home);
        }
        synced.lines()
    };
    if settings.remotes.vault.is_none() {
        report.extend(told(store()?));
    } else {
        let vault = home.vault();
        if !vault.join(".git").exists() {
            report.extend(told(store()?));
            return Err(Error::new(format!(
                "vault: configured but missing at {}. Run `ag setup` again",
                vault.display()
            )));
        }
        let vault_pass = || {
            ensure_lines(&vault.join(".gitignore"), &VAULT_IGNORES, true)?;
            sync_repo(Pass {
                repo: &vault,
                owned: &VAULT_PATHS,
                links: Links::Carry,
                label: "vault",
                machine: &settings.machine,
                signing: Some(vault_signing),
                derived: None,
                push_first: false,
                machine_only: &[],
                held: &[],
                mergeable: &[],
            })
        };
        // The vault is a repo of its own. A conflict in a doc must not hold
        // back the secrets too, so the vault still syncs, and the store's
        // error is the one that ends the run.
        let synced = match store() {
            Ok(synced) => synced,
            Err(e) => {
                let vault_note = match vault_pass() {
                    Ok(vault) => format!(". {}", vault.lines().join(". ")),
                    Err(vault) => format!(". {vault}"),
                };
                return Err(e.with_note(vault_note));
            }
        };
        report.extend(told(synced));
        report.extend(vault_pass()?.lines());
        // The store pass can merge in a list from a vault that this Mac has
        // not pulled yet, so each written list is followed by a vault pass
        // and a rebuild, until the list matches the vault.
        let mut passes = 0;
        loop {
            let changed = crate::secrets::key_list::rebuild(home)?;
            if changed.is_empty() {
                break;
            }
            if passes == PUSH_ATTEMPTS {
                return Err(Error::new(format!(
                    "secret names: the key list of {} still differs from the vault after {PUSH_ATTEMPTS} syncs. Run `ag sync` again",
                    changed.join(", ")
                )));
            }
            passes += 1;
            report.push(format!(
                "secret names: wrote the key list of {}",
                changed.join(", ")
            ));
            report.extend(told(store()?));
            report.extend(vault_pass()?.lines());
        }
    }
    report.extend(not_told);
    Ok(report)
}

// `ag secrets set`, `delete`, `use` and `import` send the secrets that they
// changed at once, so another machine's next sync has them. Every other
// change in the vault waits for a full sync. A send that fails undoes
// nothing: the change stays on this machine, and the next `ag sync` sends it.
// `paths` are folders or files inside the vault. Other secrets that changed
// on this machine stay for the next `ag sync`.
pub fn send_secrets(home: &Home, paths: &[PathBuf]) -> Vec<String> {
    match try_send_secrets(home, paths) {
        Ok(lines) => lines,
        Err(e) => vec![format!(
            "vault: not sent yet, so the change stays on this machine until the next `ag sync`: {e}"
        )],
    }
}

fn try_send_secrets(home: &Home, paths: &[PathBuf]) -> Result<Vec<String>> {
    let settings = home.settings()?;
    let vault = home.vault();
    if settings.remotes.vault.is_none() || !vault.join(".git").exists() {
        return Ok(Vec::new());
    }
    let _turn = take_turn(&home.root)?;
    // The keys of the machines go along: another machine checks the commit
    // against them, and a new machine's first secret is useless to the rest
    // without its key in the vault.
    let mut sent: Vec<String> = ["recipients", "signers", ".gitignore"]
        .iter()
        .map(|p| p.to_string())
        .collect();
    sent.extend(
        paths
            .iter()
            .filter_map(|p| p.strip_prefix(&vault).ok())
            .map(|p| p.to_string_lossy().into_owned())
            .filter(|p| !p.is_empty()),
    );
    let mut args = vec![
        "status",
        "--porcelain=v1",
        "-z",
        "--no-renames",
        "--untracked-files=all",
        "--",
    ];
    args.extend(VAULT_PATHS);
    let in_sent = |path: &str| {
        sent.iter()
            .any(|s| path == s.as_str() || path.starts_with(&format!("{s}/")))
    };
    // A commit that an earlier sync could not push goes with any push, so a
    // send with one that holds other secrets waits for a full sync.
    let unsent: Vec<String> = unsent_paths(&vault)?
        .into_iter()
        .filter(|p| !in_sent(p))
        .collect();
    if !unsent.is_empty() {
        return Err(Error::new(format!(
            "the vault holds commits not sent yet that change {}, and they go only with a full sync",
            unsent.join(", ")
        )));
    }
    let status = git::run_raw(&vault, &args)?;
    let held: Vec<String> = status
        .split('\0')
        .filter_map(|entry| entry.get(3..))
        .filter(|path| !path.is_empty() && !in_sent(path))
        .map(String::from)
        .collect();
    let synced = sync_repo(Pass {
        repo: &vault,
        owned: &VAULT_PATHS,
        links: Links::Carry,
        label: "vault",
        machine: &settings.machine,
        signing: Some(vault_signing),
        derived: None,
        push_first: false,
        machine_only: &[],
        held: &held,
        mergeable: &[],
    })?;
    let told = synced
        .pushed
        .then(|| crate::signal::tell_host(home))
        .flatten();
    let mut lines = synced.lines();
    lines.extend(told);
    Ok(lines)
}

// The blast radius of a sync: what this machine has changed, grouped by
// project, and which project a sync with `--here` would take. It reads git
// status only, so it stages, commits and fetches nothing.
pub fn plan(home: &Home, current: Option<&str>) -> Result<Vec<String>> {
    let mut lines = vec![match current {
        Some(project) => format!(
            "this folder: project {project}. `ag sync --here` takes it and the shared folders"
        ),
        None => "this folder: no project. `ag sync` takes every project".to_string(),
    }];
    if !home.root.join(".git").exists() {
        lines.push(format!("store: {} is not a git clone", home.root.display()));
        return Ok(lines);
    }
    let mut args = vec![
        "status",
        "--porcelain=v1",
        "-z",
        "--no-renames",
        "--untracked-files=all",
        "--",
    ];
    args.extend(STORE_PATHS);
    let status = git::run_raw(&home.root, &args)?;
    let mut groups: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for entry in status.split('\0').filter(|e| e.len() > 3) {
        let (code, path) = entry.split_at(3);
        let group = match path
            .strip_prefix("projects/")
            .and_then(|p| p.split_once('/'))
        {
            Some((project, _)) => format!("project {project}"),
            None => "shared".to_string(),
        };
        groups
            .entry(group)
            .or_default()
            .push(format!("  {} {path}", code.trim()));
    }
    if groups.is_empty() {
        lines.push("store: no changes on this machine".to_string());
    }
    for (group, paths) in groups {
        lines.push(format!("{group}: {} changed file(s)", paths.len()));
        lines.extend(paths);
    }
    Ok(lines)
}

// The changed, new and deleted files of every project but `project`, as
// paths in the store. Sync holds them back like a screened file: it neither
// stages them nor touches the working files. The key lists are left out,
// because sync writes them itself from the vault.
fn other_projects_changes(root: &Path, project: &str, only: Option<&str>) -> Result<Vec<String>> {
    if !root.join(".git").exists() {
        return Ok(Vec::new());
    }
    let status = git::run_raw(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--",
            "projects",
        ],
    )?;
    let own = format!("projects/{project}/");
    let only = only.map(|p| format!("projects/{p}/"));
    Ok(status
        .split('\0')
        .filter_map(|entry| entry.get(3..))
        .filter(|path| {
            path.starts_with("projects/")
                && !path.starts_with(&own)
                && only.as_ref().is_none_or(|o| path.starts_with(o))
                && !crate::secrets::key_list::is_list_path(path)
        })
        .map(String::from)
        .collect())
}

// The changed, new and deleted files of one project.
fn project_changes(root: &Path, project: &str) -> Result<Vec<String>> {
    // No project is named with a slash, so this own-project prefix is never
    // a project's and every project but `project` is cut by `only`.
    other_projects_changes(root, "/", Some(project))
}

// Whether this machine points at an ag server.
fn uses_server() -> bool {
    crate::remote::dir()
        .ok()
        .and_then(|dir| crate::remote::read_config(&dir).ok().flatten())
        .is_some()
}

// The changed files inside doc folders, of one project or of all and the
// person's own.
fn doc_changes(root: &Path, scope: Option<&str>) -> Result<Vec<String>> {
    if !root.join(".git").exists() {
        return Ok(Vec::new());
    }
    let status = git::run_raw(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--",
            "projects",
            "user",
        ],
    )?;
    let own = scope.map(|p| format!("projects/{p}/"));
    Ok(status
        .split('\0')
        .filter_map(|entry| entry.get(3..))
        .filter(|path| crate::docs::doc_folder_key(path).is_some())
        .filter(|path| {
            own.as_ref()
                .is_none_or(|own| path.starts_with(own) || path.starts_with("user/"))
        })
        .map(str::to_string)
        .collect())
}

// One line for each doc whose edits stay on this machine, with the command
// that puts the doc on the server.
fn kept_doc_lines(paths: &[String]) -> Vec<String> {
    let mut folders: Vec<&str> = paths
        .iter()
        .filter_map(|p| crate::docs::doc_folder_key(p))
        .collect();
    folders.sort();
    folders.dedup();
    folders
        .into_iter()
        .map(|folder| {
            let parts: Vec<&str> = folder.split('/').collect();
            let (flag, name) = match parts.as_slice() {
                ["projects", project, "docs", name] => (format!(" --project {project}"), *name),
                [_, _, name] => (" --user".to_string(), *name),
                _ => (String::new(), folder),
            };
            let name = name.strip_suffix(".md").unwrap_or(name);
            format!(
                "store: kept the edit to {folder} on this machine: this machine uses an ag server, where docs live, so write it there with `ag docs put{flag} {name} <file>`"
            )
        })
        .collect()
}

// The files that the commits not yet on the remote change. A commit that a
// sync made and could not push is one: it is no longer in the status.
fn unsent_paths(repo: &Path) -> Result<Vec<String>> {
    if !git::has_commits(repo) {
        return Ok(Vec::new());
    }
    let out = git::run_raw(
        repo,
        &[
            "log",
            "--format=",
            "--name-only",
            "-z",
            "--no-renames",
            "HEAD",
            "--not",
            "--remotes=origin",
        ],
    )?;
    let mut paths: Vec<String> = out
        .split(['\0', '\n'])
        .filter(|p| !p.is_empty())
        .map(String::from)
        .collect();
    paths.sort();
    paths.dedup();
    Ok(paths)
}

// A scoped sync sends the commits that are already here, and only the files
// of its own project may leave in it. A commit of a full sync that could not
// push can hold another project's files, so it waits for a full sync.
fn refuse_unsent_of_other_projects(root: &Path, project: &str) -> Result<()> {
    let own = format!("projects/{project}/");
    let others: Vec<String> = unsent_paths(root)?
        .into_iter()
        .filter(|p| {
            p.starts_with("projects/")
                && !p.starts_with(&own)
                && !crate::secrets::key_list::is_list_path(p)
        })
        .collect();
    if others.is_empty() {
        return Ok(());
    }
    Err(Error::new(format!(
        "store: this machine holds commits not sent yet that change other projects ({}), so this project's sync sends nothing. Run `ag sync` to send them all",
        others.join(", ")
    )))
}

// The projects of a conflict, when every file of it sits inside a project.
// A key list is written again from the vault, so it never counts.
fn conflicted_projects(e: &Error) -> Option<Vec<String>> {
    if e.paths().is_empty() {
        return None;
    }
    let mut projects = Vec::new();
    for path in e.paths() {
        if crate::secrets::key_list::is_list_path(path) {
            continue;
        }
        let (project, _) = path.strip_prefix("projects/")?.split_once('/')?;
        projects.push(project.to_string());
    }
    projects.sort();
    projects.dedup();
    (!projects.is_empty()).then_some(projects)
}

// Takes back the sync commit of this machine at HEAD, when it is the only
// commit that the remote lacks. That is the commit this run made, or one that
// an earlier run made and could not send. The files stay as they are, only
// unstaged, so the next commit takes them again.
fn take_back_own_commit(root: &Path, machine: &str) -> bool {
    let held_by_remote = |rev: &str| {
        git::run(root, &["branch", "-r", "--contains", rev])
            .map(|out| !out.trim().is_empty())
            .unwrap_or(true)
    };
    if git::run(root, &["log", "-1", "--format=%s", "HEAD"]).ok()
        != Some(format!("{COMMIT_PREFIX}{machine}"))
        || held_by_remote("HEAD")
        || !git::succeeds(root, &["rev-parse", "--verify", "--quiet", "HEAD^"])
        || !held_by_remote("HEAD^")
    {
        return false;
    }
    git::run(root, &["reset", "--quiet", "--mixed", "HEAD^"]).is_ok()
}

// Files that sync writes itself from another source. The commits about to
// leave this machine are screened for them, given the remote tip they build
// on. A conflict in these files alone takes the remote side, because the
// rebuild after the vault pass writes them again from the merged vault.
pub struct Derived {
    pub screen: fn(&Path, Option<&str>, &str) -> Result<()>,
    pub matches: fn(&str) -> bool,
}

const KEY_LISTS: Derived = Derived {
    screen: crate::secrets::key_list::screen_outgoing,
    matches: crate::secrets::key_list::is_list_path,
};

// Reads the signing state of a repo from its files and this Mac's key.
pub type ReadSigning = fn(&Path) -> Result<Option<Signing>>;

pub struct Synced {
    pub line: String,
    pub pushed: bool,
    // A line for each held file that the pull merged.
    pub merged: Vec<String>,
}

impl Synced {
    fn lines(self) -> Vec<String> {
        let mut lines = vec![self.line];
        lines.extend(self.merged);
        lines
    }
}

// One repo of a sync, and how sync treats it.
#[derive(Clone, Copy)]
pub struct Pass<'a> {
    pub repo: &'a Path,
    pub owned: &'a [&'a str],
    pub links: Links,
    pub label: &'a str,
    pub machine: &'a str,
    // None for a repo that is never signed.
    pub signing: Option<ReadSigning>,
    pub derived: Option<&'a Derived>,
    // With a commit of its own to send, the pass can push before it fetches.
    pub push_first: bool,
    // Glob pathspecs of folders that sync never stages, whatever the ignore
    // files say.
    pub machine_only: &'a [&'a str],
    // Paths that the screen holds back this run. Sync never stages them and
    // never touches the working file.
    pub held: &'a [String],
    // Held paths of other projects. When the remote changed one of them
    // too, the pull merges the two edits in the file instead of stopping.
    pub mergeable: &'a [String],
}

pub fn sync_repo(pass: Pass) -> Result<Synced> {
    let Pass {
        repo,
        owned,
        links,
        label,
        machine,
        signing,
        derived,
        push_first,
        ..
    } = pass;
    let gated = signing.is_some();
    let read_signing = || signing.map_or(Ok(None), |read| read(repo));
    let mut signing = read_signing()?;
    if !repo.join(".git").exists() {
        return Err(Error::new(format!(
            "{label}: {} is not a git clone",
            repo.display()
        )));
    }
    refuse_unfinished(repo, label)?;
    refuse_foreign_changes(repo, owned, label)?;
    let made = commit_owned(pass, signing.as_ref())?;
    let committed = made.is_some();
    let branch = git::branch(repo)?;
    let mut taken = Vec::new();
    let mut merged = Vec::new();
    let mut pushed = false;
    // A push can land while its answer is lost. The next fetch then shows
    // the commit on the remote, and that is a push of this run.
    let mut tried: Option<String> = None;
    let one_address = fetch_shows_every_push_target(repo);
    // With a commit to send, the first try is a push with no fetch. Its
    // lease lets the remote take it only when the remote tip is still the
    // commit that the last sync saw. Then the remote has nothing that this
    // clone lacks, and it withdrew nothing. A push that it refuses costs one
    // connection, and the fetch of the next try brings what it holds.
    // A repo with signed commits always fetches: each of its syncs settles
    // the signer approvals against what the remote holds.
    // Only the commit that this run made goes out this way. A commit that
    // was here before can come from the remote, by a pull by hand, and the
    // remote can have withdrawn it since. Only the fetch path sees that.
    let leased = made
        .and_then(|made| made.commit)
        .filter(|_| push_first && one_address && signing.is_none())
        .filter(|_| usual_fetch_layout(repo))
        .and_then(|tip| remote_tip_seen(repo, &branch, &tip).map(|seen| (seen, tip)));
    // The push with no fetch is try 0. It takes none of the tries that
    // fetch, so a remote that was ahead leaves the sync as many as before.
    let first = if leased.is_some() { 0 } else { 1 };
    let mut in_sync = false;
    let mut verified_tip: Option<String> = None;
    let mut verified_signing = signing.is_some();
    for attempt in first..=PUSH_ATTEMPTS {
        let push_first = leased.as_ref().filter(|_| attempt == 0);
        let mut base = None;
        // A pull can bring the first signer. Every later pull of the run,
        // also the one after a lost push race, must then be verified.
        if attempt > first {
            signing = read_signing()?;
        }
        if let Some((seen, _)) = push_first {
            base = Some(seen.clone());
        } else if let Some(fetched) = fetch(repo, &branch)? {
            // Nothing to send and nothing new: the steps of a pull would
            // check no commit, replay none, screen an empty range and write
            // each ref with the id it already holds. Only the steps that
            // read the state of the clone itself still run.
            if !committed
                && tried.is_none()
                && one_address
                && settled(repo, &branch, &fetched, signing.is_some())
            {
                refuse_links(
                    repo,
                    &["ls-tree", "-r", &fetched],
                    links,
                    label,
                    "the remote holds",
                )?;
                if let Some(signing) = &signing {
                    drop_settled_approvals(repo, signing)?;
                }
                set_upstream(repo, &branch)?;
                in_sync = true;
                break;
            }
            let mut first_signing = false;
            if let Some(signing) = &signing {
                verify_incoming(repo, &branch, &fetched, signing, label)?;
            } else if gated && under_signing(repo, &fetched)? {
                verify_first_signing(repo, &fetched, label)?;
                first_signing = true;
            }
            refuse_links(
                repo,
                &["ls-tree", "-r", &fetched],
                links,
                label,
                "the remote holds",
            )?;
            let pulled = pull_rebase(pass, &branch, &fetched, signing.as_ref())?;
            taken.extend(pulled.taken);
            merged.extend(pulled.merged);
            if let Some(signing) = &signing {
                git::run(repo, &["update-ref", &verified_ref(&branch), &fetched])?;
                drop_settled_approvals(repo, signing)?;
                verified_signing = true;
            } else if first_signing {
                git::run(repo, &["update-ref", &verified_ref(&branch), &fetched])?;
                verified_signing = true;
            }
            remote_holds(repo, &fetched);
            base = Some(fetched);
        }
        if !git::has_commits(repo) {
            return Ok(Synced {
                line: format!("{label}: nothing to sync yet"),
                pushed: false,
                merged,
            });
        }
        // A rebase drops merge commits, so it can bring back a link that only
        // a merge removed. The tree that leaves this machine is checked as a
        // whole.
        // The push sends the commit that was checked, also when another git
        // process moves the branch in between.
        // A push with a lease sends the commit that the lease was checked
        // against, never a later HEAD.
        let mut tip = match push_first {
            Some((_, tip)) => tip.clone(),
            None => git::run(repo, &["rev-parse", "--verify", "HEAD^{commit}"])?,
        };
        if gated {
            // With no remote tip, the gate starts at the last verified tip,
            // or at the root when this clone verified none.
            let checked_from = match &base {
                Some(base) => Some(base.clone()),
                None => ref_target(repo, &verified_ref(&branch))?,
            };
            tip = sign_outgoing(
                repo,
                checked_from.as_deref(),
                tip,
                machine,
                read_signing,
                label,
            )?;
        }
        if let Some(derived) = derived {
            (derived.screen)(repo, base.as_deref(), &tip)?;
        }
        refuse_links(
            repo,
            &["ls-tree", "-r", &tip],
            links,
            label,
            "the commits to push hold",
        )?;
        // The remote already holds this commit, so a push would open a
        // connection to send nothing.
        // Before the push: a failure here must not hide a push that
        // happened from the caller.
        set_upstream(repo, &branch)?;
        if base.as_deref() == Some(tip.as_str()) && one_address {
            pushed = tried.as_deref() == Some(tip.as_str());
            verified_tip = Some(tip);
            break;
        }
        let refspec = format!("{tip}:refs/heads/{branch}");
        // The expected tip is an ancestor of the commit to push, so the
        // lease never lets a push take a commit away from the remote.
        let lease =
            push_first.map(|(seen, _)| format!("--force-with-lease=refs/heads/{branch}:{seen}"));
        let mut push = vec!["push", "--porcelain"];
        push.extend(lease.as_deref());
        push.extend(["origin", &refspec]);
        let e = match git::run_remote(repo, &push) {
            Ok(result) => {
                pushed = moved_a_ref(&result) || tried.as_deref() == Some(tip.as_str());
                if one_address {
                    remote_took(repo, &branch, &tip);
                }
                verified_tip = Some(tip);
                break;
            }
            Err(e) => e,
        };
        let now = remote_head(repo, &branch);
        // The remote holds the commit, so the push landed and only its
        // answer was lost.
        if matches!(&now, Ok(Some(now)) if *now == tip) && one_address {
            pushed = true;
            remote_took(repo, &branch, &tip);
            verified_tip = Some(tip);
            break;
        }
        let moved = matches!(now, Ok(now) if now != base);
        // After the push with no fetch, the tries that fetch always follow:
        // a hook can refuse that push for a state that only a fetch makes.
        if attempt != 0 && (!moved || attempt == PUSH_ATTEMPTS) {
            return Err(e);
        }
        tried = Some(tip);
    }
    if (verified_signing || signing.is_some())
        && !in_sync
        && let Some(tip) = &verified_tip
    {
        git::run(repo, &["update-ref", &verified_ref(&branch), tip])?;
    }
    taken.sort();
    taken.dedup();
    let taken = if taken.is_empty() {
        String::new()
    } else {
        format!(
            ". It took the remote side of {}, which sync writes again",
            taken.join(", ")
        )
    };
    Ok(Synced {
        line: format!(
            "{label}: {} and in sync with origin/{branch}{taken}",
            if committed {
                "committed"
            } else {
                "nothing new"
            }
        ),
        pushed,
        merged,
    })
}

// The porcelain form of a push has one line for each ref and each address:
// a flag, a tab, the ref. The flag `=` is a ref that was up to date.
fn moved_a_ref(push_result: &str) -> bool {
    push_result
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .any(|(flag, _)| flag != "=")
}

// A ref of a3t's own for the remote tip that the last sync saw. The tracking
// ref does not serve: a `git fetch` by hand moves it, also to a tip that
// withdrew a commit, and sync must then fetch to see that.
const SEEN: &str = "refs/worktree/a3t/seen";

// The remote tip that the last sync saw, when `tip` is the tip of the branch
// and one commit with that seen tip as its only parent. None in every other
// case.
fn remote_tip_seen(repo: &Path, branch: &str, tip: &str) -> Option<String> {
    let local = format!("refs/heads/{branch}^{{commit}}");
    let local = git::run(repo, &["rev-parse", "--verify", "--quiet", &local]).ok()?;
    if local != tip {
        return None;
    }
    let seen = format!("{SEEN}^{{commit}}");
    let seen = git::run(repo, &["rev-parse", "--verify", "--quiet", &seen]).ok()?;
    let parents = git::run(repo, &["rev-list", "--parents", "-n", "1", tip]).ok()?;
    (parents == format!("{tip} {seen}")).then_some(seen)
}

// True when HEAD and each ref that a pull of `fetched` writes already name
// it: the tracking ref, the seen tip, and the verified tip of a signed repo.
// A ref that is missing or cannot be read gives false.
fn settled(repo: &Path, branch: &str, fetched: &str, signed: bool) -> bool {
    let mut names = vec![
        "HEAD^{commit}".to_string(),
        format!("refs/remotes/origin/{branch}^{{commit}}"),
        format!("{SEEN}^{{commit}}"),
    ];
    if signed {
        names.push(format!("{}^{{commit}}", verified_ref(branch)));
    }
    let mut args = vec!["rev-parse"];
    args.extend(names.iter().map(String::as_str));
    git::run(repo, &args)
        .is_ok_and(|ids| ids.lines().count() == names.len() && ids.lines().all(|id| id == fetched))
}

// A failure here must not hide a push from the caller. The ref then stays
// behind, the lease of the next sync fails, and that sync fetches.
fn remote_holds(repo: &Path, tip: &str) {
    let _ = git::run(repo, &["update-ref", SEEN, tip]);
}

// A push that landed. Git then puts the commit into the tracking ref, and
// the fork point of a later pull is read from the reflog of that ref. The
// seen tip follows only when the tracking ref holds the commit. If not, as
// with another fetch layout or after a push by hand in between, the seen
// tip stays behind, and the next sync fetches. Nothing is written to the
// tracking ref here: it belongs to git.
fn remote_took(repo: &Path, branch: &str, tip: &str) {
    let tracking = format!("refs/remotes/origin/{branch}");
    if git::succeeds(repo, &["merge-base", "--is-ancestor", tip, &tracking]) {
        remote_holds(repo, tip);
    }
}

// True when a fetch of `origin` keeps its branches in `refs/remotes/origin`,
// the layout of a clone. Only then git records a push in the tracking ref.
fn usual_fetch_layout(repo: &Path) -> bool {
    git::run(repo, &["config", "--get-all", "remote.origin.fetch"])
        .is_ok_and(|specs| specs == "+refs/heads/*:refs/remotes/origin/*")
}

// What `push -u` sets, which needs no remote-tracking ref.
fn set_upstream(repo: &Path, branch: &str) -> Result<()> {
    for (key, value) in [
        ("remote", "origin".to_string()),
        ("merge", format!("refs/heads/{branch}")),
    ] {
        let key = format!("branch.{branch}.{key}");
        if git::run(repo, &["config", "--get-all", &key]).is_ok_and(|v| v.trim() == value) {
            continue;
        }
        git::run(repo, &["config", "--replace-all", &key, &value])?;
    }
    Ok(())
}

// True while the store holds a change that has not reached the remote. It
// reads only this clone, so a page can ask without waiting on the network.
pub fn unsent(home: &Home) -> Result<bool> {
    let mut status = vec!["status", "--porcelain", "--"];
    status.extend(STORE_PATHS);
    if !git::run_offline(&home.root, &status)?.is_empty() {
        return Ok(true);
    }
    let branch = git::run_offline(&home.root, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    let ahead = git::run_offline(
        &home.root,
        &[
            "rev-list",
            "--count",
            &format!("refs/remotes/origin/{}..HEAD", branch.trim()),
        ],
    )?;
    Ok(ahead.trim() != "0")
}

// The lock goes when the file closes, also when the run fails or is killed.
pub(crate) fn take_turn(root: &Path) -> Result<Option<std::fs::File>> {
    let file = turn_file(root)?;
    if let Some(file) = &file {
        file.lock()?;
    }
    Ok(file)
}

fn turn_file(root: &Path) -> Result<Option<std::fs::File>> {
    if !root.join(".git").exists() {
        return Ok(None);
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(git_dir(root)?.join(LOCK_FILE))?;
    Ok(Some(file))
}

// Runs `read` on the worktree while it holds the turn and no git operation
// is halfway. A sync in the middle of a rebase has HEAD detached and lacks
// files that the branch holds. A `merge --squash` that stopped on a conflict
// leaves no marker file, only unmerged entries. None when the turn is busy
// or an operation is halfway: a reader never waits for a sync, which can
// wait on the network.
pub fn read_settled<T>(root: &Path, read: impl FnOnce() -> Result<T>) -> Result<Option<T>> {
    let Some(file) = turn_file(root)? else {
        return read().map(Some);
    };
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
        Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
    }
    let git_dir = git_dir(root)?;
    if OPERATIONS.iter().any(|op| git_dir.join(op).exists()) || !unmerged_files(root).is_empty() {
        return Ok(None);
    }
    read().map(Some)
}

// .git is a folder in a plain clone and a file in a linked worktree or a
// clone with a separate git folder, so git names the real folder.
pub(crate) fn git_dir(repo: &Path) -> Result<PathBuf> {
    let dir = git::run_offline(repo, &["rev-parse", "--absolute-git-dir"])?;
    Ok(PathBuf::from(dir.trim_end_matches('\n')))
}

// A pattern of `ls-remote` matches the end of a ref name, so it also lists
// a branch such as `archive/refs/heads/main`. Only the exact name counts.
fn remote_head(repo: &Path, branch: &str) -> Result<Option<String>> {
    let name = format!("refs/heads/{branch}");
    let heads = git::run_remote(repo, &["ls-remote", "origin", &name])?;
    Ok(heads.lines().find_map(|line| {
        let (id, listed) = line.split_once('\t')?;
        (listed == name).then(|| id.to_string())
    }))
}

// The fetch moves no tracking ref and no branch, so a failed check leaves no
// trace that a later sync could mistake for checked. Every later step names
// the commit by its id.
// None when the remote has no such branch yet. The fetch is the only
// connection of a usual run. Its failure does not say why in a form that is
// safe to read, so only then the remote is asked whether the branch exists.
// The full ref name keeps a tag of the same name out, and a ref of a3t's own
// holds the result: FETCH_HEAD belongs to every git process in the clone.
// One name for every branch: a name with the branch in it can stand in the
// way of a later branch, as `a` does for `a/b`. Git keeps `refs/worktree`
// apart for each worktree of a clone, as it does the sync lock.
fn fetch(repo: &Path, branch: &str) -> Result<Option<String>> {
    let held = "refs/worktree/a3t/incoming";
    let refspec = format!("+refs/heads/{branch}:{held}");
    let fetch = [
        "fetch",
        "--quiet",
        "--no-tags",
        "--no-write-fetch-head",
        "--refmap=",
        "origin",
        &refspec,
    ];
    if let Err(e) = git::run_remote(repo, &fetch) {
        return match remote_head(repo, branch)? {
            None => Ok(None),
            Some(_) => Err(e),
        };
    }
    let held = format!("{held}^{{commit}}");
    Ok(Some(
        git::run(repo, &["rev-parse", "--verify", &held])?
            .trim()
            .to_string(),
    ))
}

// A push can go to other places than the fetch comes from. Then the fetched
// commit says nothing about them, and every sync must push.
fn fetch_shows_every_push_target(repo: &Path) -> bool {
    let urls = |push: &[&str]| {
        let args = [&["remote", "get-url", "--all"], push, &["origin"]].concat();
        git::run(repo, &args).map(|out| out.lines().map(str::to_string).collect::<Vec<String>>())
    };
    match (urls(&[]), urls(&["--push"])) {
        (Ok(fetch), Ok(push)) => fetch.len() == 1 && fetch == push,
        _ => false,
    }
}

fn commit_owned(pass: Pass, signing: Option<&Signing>) -> Result<Option<Made>> {
    let Pass {
        repo,
        owned,
        links,
        label,
        machine,
        machine_only,
        held,
        ..
    } = pass;
    let present: Vec<&str> = owned
        .iter()
        .copied()
        .filter(|p| {
            repo.join(p).exists()
                || !git::run(repo, &["ls-files", "--", p])
                    .unwrap_or_default()
                    .is_empty()
                || !git::run(repo, &["ls-tree", "--name-only", "HEAD", "--", p])
                    .unwrap_or_default()
                    .is_empty()
        })
        .collect();
    unstage(repo, held)?;
    if !present.is_empty() {
        let mut add = vec!["add", "-A"];
        add.extend(FROM_INPUT);
        git::run_input(
            repo,
            &add,
            &pathspecs(present.iter().copied(), machine_only, held),
        )?;
    }
    if links == Links::Refuse || !machine_only.is_empty() {
        let index = git::run(repo, &["ls-files", "-s", "-z"])?;
        if links == Links::Refuse {
            refuse_listed_links(&index, label, "this machine has")?;
        }
        refuse_machine_only(&index, machine_only, repo, label)?;
    }
    // The commit names a3t's paths, so an entry that another process stages
    // after the foreign-change check stays staged and is never pushed. A
    // held path that another process stages is left out the same way.
    let mut diff = vec!["diff", "--cached", "--name-only", "-z", "--"];
    diff.extend(&present);
    let changed = if present.is_empty() {
        String::new()
    } else {
        git::run_raw(repo, &diff)?
    };
    let staged: Vec<&str> = present
        .iter()
        .copied()
        .filter(|p| {
            changed.split('\0').any(|path| {
                (path == *p || path.starts_with(&format!("{p}/")))
                    && !held.iter().any(|h| h == path)
                    && !machine_only.iter().any(|m| glob_holds(m, path))
            })
        })
        .collect();
    if staged.is_empty() {
        return Ok(None);
    }
    let message = format!("{COMMIT_PREFIX}{machine}");
    let config = signing.map(Signing::git_config).unwrap_or_default();
    let mut commit: Vec<&str> = config.iter().map(String::as_str).collect();
    commit.extend(["commit", "-m", &message]);
    commit.extend(FROM_INPUT);
    let said = git::run_input(
        repo,
        &commit,
        &pathspecs(staged.iter().copied(), machine_only, held),
    )?;
    let commit = git::branch(repo)
        .ok()
        .and_then(|branch| named_in(repo, &branch, &said));
    Ok(Some(Made { commit }))
}

// The commit of this run. Its id comes from what `git commit` printed, never
// from HEAD: another git process can move HEAD right after the commit. None
// when the line has another form, and the sync then fetches first.
struct Made {
    commit: Option<String>,
}

// The first line of `git commit` is `[<branch> <short id>] <subject>`. The
// name of the branch is cut by its length: a name can hold `]` and a space
// cannot be in it, so only this form finds the id.
fn named_in(repo: &Path, branch: &str, said: &str) -> Option<String> {
    let rest = said.lines().next()?.strip_prefix('[')?;
    let rest = rest.strip_prefix(branch)?.strip_prefix(' ')?;
    let rest = rest.strip_prefix("(root-commit) ").unwrap_or(rest);
    let short = rest.split_once(']')?.0;
    if short.len() < 4 || !short.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let commit = format!("{short}^{{commit}}");
    // A tag or a branch can have the short id as its name, and git reads a
    // name before an id.
    git::run(repo, &["rev-parse", "--verify", "--quiet", &commit])
        .ok()
        .filter(|full| full.starts_with(short))
}

// True when a sync of the store has work: HEAD or the remote tip is not the
// tip that the last sync saw. HEAD is read first, so a commit that waits to
// go out costs no connection. The rest costs one `ls-remote` and takes no
// turn, so a wait can look often while other runs sync. A clone with no
// remote, or a remote with no such branch yet, counts as work: only a sync
// tells what is wrong or sends the branch.
pub fn store_has_work(home: &Home) -> Result<bool> {
    let repo = &home.root;
    if !repo.join(".git").exists() || git::origin(repo).is_none() {
        return Ok(true);
    }
    let read = |name: &str| git::run(repo, &["rev-parse", "--verify", "--quiet", name]).ok();
    let Some(seen) = read(&format!("{SEEN}^{{commit}}")) else {
        return Ok(true);
    };
    if read("HEAD^{commit}").as_deref() != Some(seen.as_str()) {
        return Ok(true);
    }
    let branch = git::branch(repo)?;
    Ok(remote_head(repo, &branch)?.as_deref() != Some(seen.as_str()))
}
