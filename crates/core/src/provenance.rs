use crate::agent::Detected;
use crate::comments::{event_nonce, file_tag, refuse_linked_dir, write_event};
use crate::docs::{self, Doc};
use crate::secrets::stamp;
use crate::{Home, Result, git};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

// Each record is its own file, as a comment event is, so two machines never
// change one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub machine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    #[serde(default)]
    pub linked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncommitted: Option<usize>,
    pub blob: String,
}

impl Record {
    fn same_state(&self, other: &Record) -> bool {
        self.machine == other.machine
            && self.project == other.project
            && self.agent == other.agent
            && self.session == other.session
            && self.worktree == other.worktree
            && self.branch == other.branch
            && self.commit == other.commit
            && self.uncommitted == other.uncommitted
            && self.blob == other.blob
    }
}

#[derive(Debug, Default)]
pub struct Records {
    pub latest: Option<Record>,
    pub unreadable: Vec<String>,
}

pub fn latest(dir: &Path) -> Result<Records> {
    refuse_linked_dir(dir)?;
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Records::default()),
        Err(e) => return Err(e.into()),
    };
    let mut found: Vec<(String, std::ffi::OsString, Record)> = Vec::new();
    let mut unreadable = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if path.extension().is_none_or(|e| e != "json") || kind.is_dir() {
            continue;
        }
        if !kind.is_file() {
            unreadable.push(format!("{}: not a plain file", path.display()));
            continue;
        }
        match std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|text| serde_json::from_str::<Record>(&text).map_err(|e| e.to_string()))
        {
            Ok(record) => found.push((record.at.clone(), entry.file_name(), record)),
            Err(e) => unreadable.push(format!("{}: {e}", path.display())),
        }
    }
    unreadable.sort();
    found.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    Ok(Records {
        latest: found.pop().map(|(_, _, r)| r),
        unreadable,
    })
}

struct Checkout {
    worktree: String,
    linked: bool,
    branch: Option<String>,
    commit: Option<String>,
    uncommitted: usize,
}

// A repo nested in a checkout, such as a submodule, finds the az.toml of the
// outer repo, but it is not a checkout of that project. The checkout counts
// only when its work tree holds the folder of the az.toml.
fn checkout(cwd: &Path, user_home: Option<&Path>, project_root: Option<&Path>) -> Option<Checkout> {
    let top = git::run(cwd, &["rev-parse", "--show-toplevel"]).ok()?;
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    if project_root.is_some_and(|root| !real(root).starts_with(real(Path::new(&top)))) {
        return None;
    }
    let dirs = git::run(
        cwd,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
        ],
    )
    .ok()?;
    let mut dirs = dirs.lines();
    let linked = dirs.next() != dirs.next();
    let branch = git::run(cwd, &["branch", "--show-current"])
        .ok()
        .filter(|b| !b.is_empty());
    let commit = git::run(cwd, &["rev-parse", "--verify", "--quiet", "HEAD"])
        .ok()
        .filter(|c| !c.is_empty());
    let uncommitted = git::run(cwd, &["status", "--porcelain", "--untracked-files=all"])
        .ok()?
        .lines()
        .filter(|l| !l.is_empty())
        .count();
    Some(Checkout {
        worktree: tilde(Path::new(&top), user_home),
        linked,
        branch,
        commit,
        uncommitted,
    })
}

// git prints the real path, and HOME can hold a link, such as /var on
// macOS, so both forms of each are compared. With no home folder known, any
// full path can hold the login folder name, so only the last part is kept.
pub(crate) fn tilde(path: &Path, user_home: Option<&Path>) -> String {
    let Some(home) = user_home.filter(|h| h.is_absolute()) else {
        return path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
    };
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    for p in [path.to_path_buf(), real(path)] {
        for h in [home.to_path_buf(), real(home)] {
            if let Ok(rest) = p.strip_prefix(&h) {
                return if rest.as_os_str().is_empty() {
                    "~".to_string()
                } else {
                    format!("~/{}", rest.display())
                };
            }
        }
    }
    path.display().to_string()
}

fn login() -> Option<String> {
    std::process::Command::new("id")
        .arg("-un")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|name| !name.is_empty())
}

// What a client knows of a hand-off: where it happened. The server that
// keeps the record adds the time, the agent and the doc's content.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    pub machine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    #[serde(default)]
    pub linked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncommitted: Option<usize>,
}

// The hand-off of this machine, from the checkout at `cwd` when there is one.
pub fn handoff(
    machine: &str,
    cwd: Option<&Path>,
    project: Option<&str>,
    project_root: Option<&Path>,
) -> Handoff {
    let user_home = crate::home::user_home().ok().filter(|h| h.is_dir());
    let checkout = cwd.and_then(|cwd| checkout(cwd, user_home.as_deref(), project_root));
    Handoff {
        machine: machine.to_string(),
        user: login(),
        project: project.map(str::to_string),
        worktree: checkout.as_ref().map(|c| c.worktree.clone()),
        linked: checkout.as_ref().is_some_and(|c| c.linked),
        branch: checkout.as_ref().and_then(|c| c.branch.clone()),
        commit: checkout.as_ref().and_then(|c| c.commit.clone()),
        uncommitted: checkout.as_ref().map(|c| c.uncommitted),
    }
}

// Keeps the record of a hand-off beside the doc. None when the latest
// record shows the same state.
pub fn record(
    home: &Home,
    doc: &Doc,
    handoff: Handoff,
    by: Option<&Detected>,
) -> Result<Option<PathBuf>> {
    let machine = handoff.machine;
    if machine.trim().is_empty() {
        return Err(crate::Error::invalid("a hand-off needs the machine's name"));
    }
    let record = Record {
        at: stamp::now(),
        agent: by.map(|d| d.name.clone()),
        session: by.and_then(|d| d.session.clone()),
        machine: machine.clone(),
        user: handoff.user,
        project: handoff.project,
        worktree: handoff.worktree,
        linked: handoff.linked,
        branch: handoff.branch,
        commit: handoff.commit,
        uncommitted: handoff.uncommitted,
        blob: docs::content_id(home, doc)?,
    };
    let dir = doc.provenance_dir();
    let known = latest(&dir)?;
    if known.latest.is_some_and(|l| l.same_state(&record)) {
        return Ok(None);
    }
    let path = dir.join(format!(
        "record.{}.{}.{}.json",
        record.at.replace(['T', '.', 'Z'], ""),
        event_nonce(),
        file_tag(&machine)
    ));
    write_event(&dir, &path, &record)?;
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_under_home_starts_with_a_tilde() {
        let home = Path::new("/nowhere/sam");
        assert_eq!(
            tilde(Path::new("/nowhere/sam/Developer/myapp"), Some(home)),
            "~/Developer/myapp"
        );
        assert_eq!(tilde(Path::new("/nowhere/sam"), Some(home)), "~");
        assert_eq!(
            tilde(Path::new("/nowhere/samuel/myapp"), Some(home)),
            "/nowhere/samuel/myapp"
        );
        assert_eq!(tilde(Path::new("/nowhere/sam/myapp"), None), "myapp");
        assert_eq!(
            tilde(Path::new("/nowhere/sam/myapp"), Some(Path::new(""))),
            "myapp"
        );
    }

    #[test]
    fn a_record_with_an_unknown_field_still_reads() {
        let dir = std::env::temp_dir().join(format!(
            "a3t-provenance-{}-{}",
            std::process::id(),
            crate::comments::new_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("record.1.json"),
            r#"{"at":"20261204T100000.000Z","machine":"east","blob":"ab","later":"x"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("record.2.json"),
            r#"{"at":"20261204T110000.000Z","machine":"west","blob":"cd","branch":"feature-x"}"#,
        )
        .unwrap();
        let read = latest(&dir).unwrap();
        assert!(read.unreadable.is_empty(), "{:?}", read.unreadable);
        let latest = read.latest.unwrap();
        assert_eq!(latest.machine, "west");
        assert_eq!(latest.branch.as_deref(), Some("feature-x"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
