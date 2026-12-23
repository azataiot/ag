// Which agents of a Claude Code session wait on their person. The hooks of
// one session run as separate commands, and its main agent and subagents ask
// at the same time, so a folder of the session holds one file for each that
// waits. One more file says that the server was told of the block. Each name starts with the process of Claude
// Code, so what a killed session left behind counts no more.
//
// A hook changes these files and decides what to tell the server under one
// lock, and takes a number there. The server keeps the state with the highest
// number, so a report that is late, or whose hook was killed, never replaces
// a newer one.
//
// All of it is best effort: where the folder takes no file, nobody is known
// to wait, a report has no number, and a block ends with the turn or the next
// prompt.

use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const FOLDER: &str = "waits";
// The number of the last report. It is also the lock.
const LAST: &str = "last";
const MAIN: &str = "waits.main";
const DIALOG: &str = "waits.dialog";
const TOLD: &str = "blocked";
/// What to tell the server, and the number of the report.
#[derive(Debug, PartialEq, Eq)]
pub struct Report {
    pub state: &'static str,
    pub order: Option<i64>,
}

pub struct Waits {
    // None where the session or its process has no name.
    session: Option<Session>,
}

struct Session {
    all: PathBuf,
    folder: PathBuf,
    pid: u32,
}

// The files of a session, while the lock is held.
pub struct Held<'a> {
    session: Option<&'a Session>,
}

impl Waits {
    pub(crate) fn nowhere() -> Waits {
        Waits { session: None }
    }

    pub(crate) fn of(client: &Path, session: &str, pid: u32) -> Waits {
        let all = client.join(FOLDER);
        let folder = all.join(format!("claude-{session}"));
        Waits {
            session: Some(Session { all, folder, pid }),
        }
    }

    /// Changes who waits, with nothing to tell.
    pub fn note(&self, change: impl FnOnce(&Held)) {
        self.turn(|held| {
            change(held);
            None
        });
    }

    /// A notification says that the session is blocked.
    pub fn blocked(&self, change: impl FnOnce(&Held)) -> Option<Report> {
        self.turn(|held| {
            change(held);
            held.put(TOLD, "");
            Some("blocked")
        })
    }

    /// The process is in a state that is not blocked. The session is in it
    /// too, unless an agent still waits.
    pub fn free(&self, state: &'static str, change: impl FnOnce(&Held)) -> Option<Report> {
        self.turn(|held| {
            change(held);
            held.unblock().then_some(state)
        })
    }

    /// The process goes on. That is only worth a report when it ends a
    /// block, which `change` says it can.
    pub fn goes_on(&self, change: impl FnOnce(&Held) -> bool) -> Option<Report> {
        self.turn(|held| {
            let ends = change(held);
            (ends && held.told() && held.unblock()).then_some("working")
        })
    }

    /// The process ended or left the session.
    pub fn leave(&self) -> Option<Report> {
        self.turn(|held| {
            held.leave();
            Some("gone")
        })
    }

    fn turn(&self, decide: impl FnOnce(&Held) -> Option<&'static str>) -> Option<Report> {
        let session = self.session.as_ref();
        let held = Held { session };
        let lock = session.and_then(|s| {
            crate::fs_util::ensure_private_dir(&s.all).ok()?;
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(s.all.join(LAST))
                .ok()?;
            file.lock().ok()?;
            Some(file)
        });
        let state = decide(&held)?;
        Some(Report {
            state,
            order: lock.and_then(next),
        })
    }
}

impl Held<'_> {
    /// An agent asks: a subagent by its id, or the main agent.
    pub fn asks(&self, agent: Option<&str>, turn: &str) {
        if let Some(mark) = mark_of(agent) {
            self.put(&mark, turn);
        }
    }

    /// A dialog of an MCP server is open. Which agent it belongs to is not
    /// known.
    pub fn dialog(&self, turn: &str) {
        self.put(DIALOG, turn);
    }

    /// The agent goes on, or ended. Says whether it was known to wait.
    pub fn answered(&self, agent: Option<&str>) -> bool {
        mark_of(agent).is_some_and(|mark| self.take(&mark))
    }

    pub fn dialog_closed(&self) {
        self.take(DIALOG);
    }

    /// The main agent is at a turn. What it asked in another turn is over,
    /// and so is a dialog when the person began the turn. A prompt can also
    /// join the turn that waits, and then nothing is.
    pub fn at_turn(&self, turn: &str, by_person: bool) {
        let Some(s) = self.session else { return };
        for mark in [Some(MAIN), by_person.then_some(DIALOG)]
            .into_iter()
            .flatten()
        {
            let file = s.folder.join(format!("{}.{mark}", s.pid));
            let asked = std::fs::read_to_string(&file).unwrap_or_default();
            if !turn.is_empty() && !asked.is_empty() && asked != turn {
                let _ = std::fs::remove_file(file);
            }
        }
    }

    /// No agent of the process runs, so none waits.
    pub fn nobody(&self) {
        self.remove(|mark| mark.starts_with("waits."));
    }

    /// Takes out what processes left that are there no more, in every
    /// session.
    pub fn sweep(&self) {
        let Some(s) = self.session else { return };
        let folders: Vec<PathBuf> = std::fs::read_dir(&s.all)
            .into_iter()
            .flatten()
            .flatten()
            .map(|session| session.path())
            .collect();
        let all: Vec<(PathBuf, Mark)> = folders
            .iter()
            .flat_map(|folder| marks(folder).into_iter().map(|m| (folder.clone(), m)))
            .collect();
        for (folder, mark) in &all {
            if !runs(mark.pid) {
                let _ = std::fs::remove_file(folder.join(&mark.name));
            }
        }
        for folder in folders {
            // Only an empty folder goes.
            let _ = std::fs::remove_dir(folder);
        }
    }

    fn told(&self) -> bool {
        self.live().iter().any(|m| m.mark == TOLD)
    }

    // Whether the session is not blocked, now that an agent has its answer.
    fn unblock(&self) -> bool {
        let live = self.live();
        let told = live.iter().any(|m| m.mark == TOLD);
        if told && live.iter().any(|m| m.mark.starts_with("waits.")) {
            return false;
        }
        // The server was told once for all processes.
        if let Some(s) = self.session {
            for mark in marks(&s.folder).iter().filter(|m| m.mark == TOLD) {
                let _ = std::fs::remove_file(s.folder.join(&mark.name));
            }
        }
        true
    }

    fn leave(&self) {
        self.remove(|_| true);
        if let Some(s) = self.session {
            let _ = std::fs::remove_dir(&s.folder);
        }
    }

    fn put(&self, mark: &str, text: &str) {
        if let Some(s) = self.session
            && crate::fs_util::ensure_private_dir(&s.folder).is_ok()
        {
            let _ = std::fs::write(s.folder.join(format!("{}.{mark}", s.pid)), text);
        }
    }

    // Two processes can have the same session open, and one does not answer
    // for the other.
    fn take(&self, mark: &str) -> bool {
        self.remove(|held| held == mark)
    }

    fn remove(&self, which: impl Fn(&str) -> bool) -> bool {
        let Some(s) = self.session else { return false };
        let mut found = false;
        for mark in marks(&s.folder) {
            if mark.pid == s.pid && which(&mark.mark) {
                found |= std::fs::remove_file(s.folder.join(&mark.name)).is_ok();
            }
        }
        found
    }

    fn live(&self) -> Vec<Mark> {
        let Some(s) = self.session else {
            return Vec::new();
        };
        let mut all = marks(&s.folder);
        all.retain(|m| runs(m.pid));
        all
    }
}

fn mark_of(agent: Option<&str>) -> Option<String> {
    match agent {
        None => Some(MAIN.to_string()),
        Some(id) => crate::agent::valid_session(id).then(|| format!("waits.agent-{id}")),
    }
}

// A time, so that a lost file does not start again below what the server has,
// and never less than the last one, so that a clock set back does not either.
fn next(mut file: std::fs::File) -> Option<i64> {
    let mut text = String::new();
    let _ = file.read_to_string(&mut text);
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let now = i64::try_from(now.ok()?.as_micros()).ok()?;
    let order = match text.trim().parse::<i64>() {
        Ok(last) => now.max(last.checked_add(1)?),
        Err(_) => now,
    };
    file.set_len(0).ok()?;
    file.rewind().ok()?;
    file.write_all(order.to_string().as_bytes()).ok()?;
    Some(order)
}

struct Mark {
    name: String,
    pid: u32,
    mark: String,
}

fn marks(folder: &Path) -> Vec<Mark> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    files
        .filter_map(|file| {
            let name = file.file_name().into_string().ok()?;
            let (pid, mark) = name.split_once('.')?;
            let (pid, mark) = (pid.parse().ok()?, mark.to_string());
            Some(Mark { name, pid, mark })
        })
        .collect()
}

fn runs(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 sends nothing and only asks whether the process is
    // there.
    pid > 0
        && (unsafe { libc::kill(pid, 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_never_goes_back() {
        let tmp = tempfile::tempdir().unwrap();
        let waits = Waits::of(tmp.path(), "c-1", std::process::id());
        let order = || waits.free("idle", |_| {}).unwrap().order.unwrap();
        let first = order();
        assert!(order() > first);
        // The clock was an hour ahead when the last one was given.
        let ahead = first + 3_600_000_000;
        std::fs::write(tmp.path().join("waits/last"), ahead.to_string()).unwrap();
        assert_eq!(order(), ahead + 1);
    }
}
