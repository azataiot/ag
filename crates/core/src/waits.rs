// Which agents of a Claude Code session wait on their person. The hooks of
// one session run as separate commands, and its main agent and subagents ask
// at the same time, so a folder of the session holds one file for each that
// waits. One more file says that the server was told of the block, and one
// that the process is there. Each name starts with the process of Claude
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

use std::collections::HashMap;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const FOLDER: &str = "waits";
// The number of the last report. It is also the lock.
const LAST: &str = "last";
const MAIN: &str = "waits.main";
const DIALOG: &str = "waits.dialog";
// One for each dialog that an MCP server asked for and that has no answer.
const COUNTED: &str = "dialog.";
const TOLD: &str = "blocked";
const HERE: &str = "here";
// `ps` gives whole seconds, and a clock can be set.
const SLACK: Duration = Duration::from_secs(5);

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
            held.put(HERE, state);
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

    /// A dialog of an MCP server has its answer. After the last one the
    /// process does what it did before.
    pub fn dialog_answered(&self) -> Option<Report> {
        self.turn(|held| {
            let ends = held.dialog_answered() && held.told() && held.unblock();
            ends.then(|| held.does())
        })
    }

    /// The process leaves the session, which is gone when no other has it
    /// open.
    pub fn leave(&self) -> Option<Report> {
        self.turn(|held| {
            held.leave();
            match held.others() {
                None => Some("gone"),
                Some(state) => held.unblock().then_some(state),
            }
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

    /// An MCP server asks for a dialog. A hook of the person can still
    /// answer it, so it blocks nothing by itself.
    pub fn dialog_asked(&self) {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let now = now.unwrap_or_default().as_nanos();
        self.put(&format!("{COUNTED}{}-{now}", std::process::id()), "");
    }

    /// A dialog of an MCP server is open. Which agent it belongs to is not
    /// known.
    pub fn dialog(&self, turn: &str) {
        self.put(DIALOG, turn);
    }

    // The answer does not say which dialog it is of, so the last one ends
    // the wait. Without a count nothing says which is the last.
    fn dialog_answered(&self) -> bool {
        let counted = self.counted();
        let Some(one) = counted.first() else {
            return false;
        };
        self.take(one) && counted.len() == 1 && self.take(DIALOG)
    }

    fn counted(&self) -> Vec<String> {
        let Some(s) = self.session else {
            return Vec::new();
        };
        marks(&s.folder)
            .into_iter()
            .filter(|m| m.pid == s.pid && m.mark.starts_with(COUNTED))
            .map(|m| m.mark)
            .collect()
    }

    /// The agent goes on, or ended. Says whether it was known to wait.
    pub fn answered(&self, agent: Option<&str>) -> bool {
        mark_of(agent).is_some_and(|mark| self.take(&mark))
    }

    /// The turn ended. A dialog that is counted waits for its answer all the
    /// same.
    pub fn dialog_closed(&self) {
        if self.counted().is_empty() {
            self.take(DIALOG);
        }
    }

    /// The main agent is at a turn. What it asked in another turn is over,
    /// and so is a dialog that is not counted when the person began the turn.
    /// A prompt can also join the turn that waits, and then nothing is.
    pub fn at_turn(&self, turn: &str, by_person: bool) {
        let Some(s) = self.session else { return };
        let dialog = by_person && self.counted().is_empty();
        for mark in [Some(MAIN), dialog.then_some(DIALOG)].into_iter().flatten() {
            let file = s.folder.join(format!("{}.{mark}", s.pid));
            let asked = std::fs::read_to_string(&file).unwrap_or_default();
            if !turn.is_empty() && !asked.is_empty() && asked != turn {
                let _ = std::fs::remove_file(file);
            }
        }
    }

    /// No agent of the process runs, so none waits. A dialog can stay open.
    pub fn nobody(&self) {
        self.remove(|mark| mark.starts_with("waits.") && mark != DIALOG);
        self.dialog_closed();
    }

    /// The process is there. One that was not known yet is at work.
    pub fn here(&self) {
        let Some(s) = self.session else { return };
        if !s.folder.join(format!("{}.{HERE}", s.pid)).exists() {
            self.put(HERE, "working");
        }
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
        let started = started(all.iter().map(|(_, m)| m.pid));
        for (folder, mark) in &all {
            if !mark.counts(&started) {
                let _ = std::fs::remove_file(folder.join(&mark.name));
            }
        }
        for folder in folders {
            // Only an empty folder goes.
            let _ = std::fs::remove_dir(folder);
        }
    }

    // What the process did last, apart from a block.
    fn does(&self) -> &'static str {
        let state = self
            .session
            .and_then(|s| std::fs::read_to_string(s.folder.join(format!("{}.{HERE}", s.pid))).ok());
        match state.as_deref() {
            Some("idle") => "idle",
            _ => "working",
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

    // What the other processes of the session do, when there are any.
    fn others(&self) -> Option<&'static str> {
        let s = self.session?;
        let states: Vec<String> = self
            .live()
            .iter()
            .filter(|m| m.pid != s.pid && m.mark == HERE)
            .map(|m| std::fs::read_to_string(s.folder.join(&m.name)).unwrap_or_default())
            .collect();
        if states.is_empty() {
            None
        } else if states.iter().any(|state| state == "working") {
            Some("working")
        } else {
            Some("idle")
        }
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
        let others = started(all.iter().map(|m| m.pid).filter(|pid| *pid != s.pid));
        all.retain(|m| m.pid == s.pid || m.counts(&others));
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
    at: SystemTime,
}

impl Mark {
    // A process that began after the file was written only has the number of
    // the one that wrote it.
    fn counts(&self, started: &HashMap<u32, SystemTime>) -> bool {
        started
            .get(&self.pid)
            .is_some_and(|began| *began <= self.at + SLACK)
    }
}

fn marks(folder: &Path) -> Vec<Mark> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    files
        .filter_map(|file| {
            let name = file.file_name().into_string().ok()?;
            let (pid, mark) = name.split_once('.')?;
            let (pid, mark) = (pid.parse().ok()?, mark.to_string());
            let at = file.metadata().ok()?.modified().ok()?;
            Some(Mark {
                name,
                pid,
                mark,
                at,
            })
        })
        .collect()
}

// When each of the processes that are there began. Without `ps`, one that is
// there counts as an old one.
fn started(pids: impl Iterator<Item = u32>) -> HashMap<u32, SystemTime> {
    let mut there: Vec<u32> = pids.filter(|pid| runs(*pid)).collect();
    there.sort_unstable();
    there.dedup();
    if there.is_empty() {
        return HashMap::new();
    }
    let list: Vec<String> = there.iter().map(u32::to_string).collect();
    let now = SystemTime::now();
    let out = std::process::Command::new("ps")
        .args(["-o", "pid=,etime=", "-p", &list.join(",")])
        .output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    let ages: HashMap<u32, Duration> = text
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            Some((words.next()?.parse().ok()?, age(words.next()?)?))
        })
        .collect();
    there
        .into_iter()
        .map(|pid| {
            let began = ages.get(&pid).and_then(|age| now.checked_sub(*age));
            (pid, began.unwrap_or(SystemTime::UNIX_EPOCH))
        })
        .collect()
}

// The elapsed time that `ps` gives: [[days-]hours:]minutes:seconds.
fn age(text: &str) -> Option<Duration> {
    let (days, time) = match text.split_once('-') {
        Some((days, time)) => (days.parse::<u64>().ok()?, time),
        None => (0, text),
    };
    let mut seconds = 0;
    for part in time.split(':') {
        seconds = seconds * 60 + part.parse::<u64>().ok()?;
    }
    Some(Duration::from_secs(days * 86_400 + seconds))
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
    fn an_age_reads_in_each_form() {
        for (text, seconds) in [
            ("00:07", 7),
            ("02:03", 123),
            ("01:00:01", 3_601),
            ("2-01:00:00", 176_400),
        ] {
            assert_eq!(age(text), Some(Duration::from_secs(seconds)), "{text}");
        }
        assert_eq!(age("no"), None);
    }

    #[test]
    fn a_process_that_only_has_the_number_of_a_dead_one_does_not_count() {
        let tmp = tempfile::tempdir().unwrap();
        let mut other = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let first = Waits::of(tmp.path(), "c-1", other.id());
        let own = Waits::of(tmp.path(), "c-1", std::process::id());
        first.blocked(|held| held.asks(None, "t")).unwrap();
        assert_eq!(own.free("idle", |_| {}), None);

        let folder = tmp.path().join("waits/claude-c-1");
        let old = SystemTime::now() - Duration::from_secs(3_600);
        for mark in marks(&folder) {
            let file = std::fs::File::options()
                .write(true)
                .open(folder.join(&mark.name))
                .unwrap();
            file.set_modified(old).unwrap();
        }
        assert_eq!(own.free("idle", |_| {}).unwrap().state, "idle");
        own.note(|held| held.sweep());
        assert_eq!(own.leave().unwrap().state, "gone");
        other.kill().unwrap();
        other.wait().unwrap();
    }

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
