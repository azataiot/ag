// Which agents of a Claude Code session wait on their person. The hooks of
// one session run as separate commands, and its main agent and subagents ask
// at the same time, so a folder of the session holds one file for each that
// waits. One more file says that the session is blocked and why, and one what
// the process does. Each name starts with the process of Claude
// Code, so what a killed session left behind counts no more.
//
// A hook changes these files and decides what to tell the server under one
// lock, and takes a number there. The server keeps the state with the highest
// number, so a report that is late, or whose hook was killed, never replaces
// a newer one.
//
// All of it is best effort: where the folder takes no file, nobody is known
// to wait, and a block ends with the turn or the next prompt. A hook that
// does not get the lock in time, or cannot list the files, does not know who
// waits, so it ends no block.
// Only the last process to leave says so without the lock: no hook comes after
// it, and a process that comes later takes a higher number.

use std::collections::HashMap;
use std::fs::TryLockError;
use std::io::{ErrorKind, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const FOLDER: &str = "waits";
// The number of the last report. It is also the lock.
const LAST: &str = "last";
const MAIN: &str = "waits.main";
const DIALOG: &str = "waits.dialog";
const TOLD: &str = "blocked";
const HERE: &str = "here";
// `ps` gives whole seconds, and a clock can be set.
const SLACK: Duration = Duration::from_secs(5);
const LOCK_WAIT: Duration = Duration::from_secs(2);
// The end of a session holds no agent, and its hook may take 15 s.
const LAST_LOCK_WAIT: Duration = Duration::from_secs(10);

/// What to tell the server, why when it is a block, and the number of the
/// report.
#[derive(Debug, PartialEq, Eq)]
pub struct Report {
    pub state: &'static str,
    pub note: Option<String>,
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
    // No wait for the lock goes on after this.
    by: Option<Instant>,
}

type State = (&'static str, Option<String>);

impl Session {
    fn lock(&self, wait: Duration) -> Lock {
        let file = crate::fs_util::ensure_private_dir(&self.all).and_then(|()| {
            Ok(std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(self.all.join(LAST))?)
        });
        let Ok(file) = file else { return Lock::None };
        let until = Instant::now() + wait;
        let until = self.by.map_or(until, |by| by.min(until));
        loop {
            match file.try_lock() {
                Ok(()) => return Lock::Taken(file),
                Err(TryLockError::Error(_)) => return Lock::None,
                Err(TryLockError::WouldBlock) if Instant::now() >= until => return Lock::Busy,
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }

    // What a process did last, apart from a block.
    fn does(&self, pid: u32) -> &'static str {
        let state = std::fs::read_to_string(self.folder.join(format!("{pid}.{HERE}")));
        match state.as_deref() {
            Ok("idle") => "idle",
            _ => "working",
        }
    }
}

enum Lock {
    Taken(std::fs::File),
    // Another hook has it.
    Busy,
    // The folder takes no file.
    None,
}

// The files of a session. Only a hook with the lock decides by them.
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
            session: Some(Session {
                all,
                folder,
                pid,
                by: None,
            }),
        }
    }

    pub(crate) fn by(mut self, by: Instant) -> Waits {
        if let Some(session) = &mut self.session {
            session.by = Some(by);
        }
        self
    }

    /// Changes who waits, with nothing to tell.
    pub fn note(&self, change: impl FnOnce(&Held)) {
        self.turn(change, |_, ()| Ok(None));
    }

    /// A notification says that the session is blocked, and why.
    pub fn blocked(&self, note: &str, change: impl FnOnce(&Held)) -> Report {
        let change = |held: &Held| {
            change(held);
            held.put(TOLD, note);
        };
        let block = || ("blocked", Some(note.to_string()));
        self.turn(change, |_, ()| Ok(Some(block())))
            .unwrap_or_else(|| Report {
                state: "blocked",
                note: Some(note.to_string()),
                order: self.session.as_ref().and_then(|_| clock()),
            })
    }

    /// The process is in a state that is not blocked. While an agent still
    /// waits, the block is told again, since the server can have missed it.
    pub fn free(&self, state: &'static str, change: impl FnOnce(&Held)) -> Option<Report> {
        let change = |held: &Held| {
            change(held);
            held.put(HERE, state);
        };
        self.turn(change, |held, ()| held.all(state).map(Some))
    }

    /// The process goes on. That is only worth a report when it ends a
    /// block, which `change` says it can.
    pub fn goes_on(&self, change: impl FnOnce(&Held) -> bool) -> Option<Report> {
        self.turn(change, |held, ends| {
            let ends = ends && held.told()? && held.unblock()?;
            Ok(ends.then_some(("working", None)))
        })
    }

    /// A dialog of an MCP server has its answer, and the process does what it
    /// did before. Claude Code tells again of another that is still open.
    pub fn dialog_answered(&self) -> Option<Report> {
        let change = |held: &Held| held.dialog_closed();
        self.turn(change, |held, ends| {
            if ends && held.told()? && held.unblock()? {
                return held.all(held.does()).map(Some);
            }
            Ok(None)
        })
    }

    /// The process leaves the session, which is gone when no other has it
    /// open.
    pub fn leave(&self) -> Option<Report> {
        let session = self.session.as_ref();
        let held = Held { session };
        let lock = session.map_or(Lock::None, |s| s.lock(LAST_LOCK_WAIT));
        held.leave();
        let (state, note) = match held.others() {
            Ok(None) => ("gone", None),
            Ok(Some(state)) if !matches!(lock, Lock::Busy) => held.all(state).ok()?,
            // Another process has the session, or it is not known whether one
            // has.
            _ => return None,
        };
        self.report(lock, state, note)
    }

    fn turn<T>(
        &self,
        change: impl FnOnce(&Held) -> T,
        decide: impl FnOnce(&Held, T) -> std::io::Result<Option<State>>,
    ) -> Option<Report> {
        let session = self.session.as_ref();
        let held = Held { session };
        let lock = session.map_or(Lock::None, |s| s.lock(LOCK_WAIT));
        let changed = change(&held);
        if matches!(lock, Lock::Busy) {
            return None;
        }
        let (state, note) = decide(&held, changed).ok()??;
        self.report(lock, state, note)
    }

    fn report(&self, lock: Lock, state: &'static str, note: Option<String>) -> Option<Report> {
        let order = match lock {
            Lock::Taken(file) => next(file),
            _ => self.session.as_ref().and_then(|_| clock()),
        };
        Some(Report { state, note, order })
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
    pub fn dialog(&self) {
        self.put(DIALOG, "");
    }

    /// Says whether a dialog was known to be open.
    pub fn dialog_closed(&self) -> bool {
        self.take(DIALOG)
    }

    /// The agent goes on, or ended. Says whether it was known to wait.
    pub fn answered(&self, agent: Option<&str>) -> bool {
        mark_of(agent).is_some_and(|mark| self.take(&mark))
    }

    /// The main agent is at a turn. What it asked in another turn is over. A
    /// prompt can also join the turn that waits, and then it is not.
    pub fn at_turn(&self, turn: &str) {
        let Some(s) = self.session else { return };
        let file = s.folder.join(format!("{}.{MAIN}", s.pid));
        let asked = std::fs::read_to_string(&file).unwrap_or_default();
        if !turn.is_empty() && !asked.is_empty() && asked != turn {
            let _ = std::fs::remove_file(file);
        }
    }

    /// No agent of the process runs, so none waits. A dialog can stay open.
    pub fn nobody(&self) {
        self.remove(|mark| mark.starts_with("waits.") && mark != DIALOG);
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

    // The state of the session when this process is in `own`: blocked while an
    // agent of any process waits, and at work while any process is.
    fn all(&self, own: &'static str) -> std::io::Result<State> {
        if !self.unblock()? {
            return Ok(("blocked", self.why()));
        }
        Ok(match self.others()? {
            Some("working") => ("working", None),
            _ => (own, None),
        })
    }

    fn does(&self) -> &'static str {
        self.session.map_or("working", |s| s.does(s.pid))
    }

    fn why(&self) -> Option<String> {
        let folder = &self.session?.folder;
        let live = self.scan().ok()?;
        let told = live.iter().filter(|m| m.mark == TOLD);
        let last = told.max_by_key(|m| m.at)?;
        std::fs::read_to_string(folder.join(&last.name))
            .ok()
            .filter(|note| !note.is_empty())
    }

    fn told(&self) -> std::io::Result<bool> {
        Ok(self.scan()?.iter().any(|m| m.mark == TOLD))
    }

    // Whether the session is not blocked, now that an agent has its answer.
    fn unblock(&self) -> std::io::Result<bool> {
        let live = self.scan()?;
        let told = live.iter().any(|m| m.mark == TOLD);
        if told && live.iter().any(|m| m.mark.starts_with("waits.")) {
            return Ok(false);
        }
        // The server was told once for all processes.
        if let Some(s) = self.session {
            for mark in marks(&s.folder).iter().filter(|m| m.mark == TOLD) {
                let _ = std::fs::remove_file(s.folder.join(&mark.name));
            }
        }
        Ok(true)
    }

    // What the other processes of the session do, when there are any. One that
    // left no word of it, from an earlier ag, is at work.
    fn others(&self) -> std::io::Result<Option<&'static str>> {
        let Some(s) = self.session else {
            return Ok(None);
        };
        let mut others: Vec<u32> = self.scan()?.iter().map(|m| m.pid).collect();
        others.retain(|pid| *pid != s.pid);
        Ok(if others.is_empty() {
            None
        } else if others.iter().any(|pid| s.does(*pid) == "working") {
            Some("working")
        } else {
            Some("idle")
        })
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

    // The marks of the processes that are there.
    fn scan(&self) -> std::io::Result<Vec<Mark>> {
        let Some(s) = self.session else {
            return Ok(Vec::new());
        };
        let mut all = scan(&s.folder)?;
        let others = started(all.iter().map(|m| m.pid).filter(|pid| *pid != s.pid));
        all.retain(|m| m.pid == s.pid || m.counts(&others));
        Ok(all)
    }
}

fn mark_of(agent: Option<&str>) -> Option<String> {
    match agent {
        None => Some(MAIN.to_string()),
        Some(id) => crate::agent::valid_session(id).then(|| format!("waits.agent-{id}")),
    }
}

// A time, so that a lost file does not start again below what the server has.
fn clock() -> Option<i64> {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    i64::try_from(now.ok()?.as_micros()).ok()
}

// Never less than the last one, so that a clock set back does not start again
// below it either. A disk that is full still leaves the time.
fn next(mut file: std::fs::File) -> Option<i64> {
    let mut text = String::new();
    let _ = file.read_to_string(&mut text);
    let now = clock()?;
    let order = match text.trim().parse::<i64>() {
        Ok(last) => now.max(last.checked_add(1)?),
        Err(_) => now,
    };
    let _ = file
        .set_len(0)
        .and_then(|()| file.rewind())
        .and_then(|()| file.write_all(order.to_string().as_bytes()));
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
    scan(folder).unwrap_or_default()
}

// A folder that is not there has no marks. One that cannot be read may have.
fn scan(folder: &Path) -> std::io::Result<Vec<Mark>> {
    let files = match std::fs::read_dir(folder) {
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(Vec::new());
        }
        files => files?,
    };
    let mut all = Vec::new();
    for file in files {
        let file = file?;
        let Ok(name) = file.file_name().into_string() else {
            continue;
        };
        let Some((pid, mark)) = name.split_once('.') else {
            continue;
        };
        let (Ok(pid), mark) = (pid.parse(), mark.to_string()) else {
            continue;
        };
        let at = match file.metadata().and_then(|m| m.modified()) {
            // Taken out since.
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            at => at?,
        };
        all.push(Mark {
            name,
            pid,
            mark,
            at,
        });
    }
    Ok(all)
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
        first.blocked("why", |held| held.asks(None, "t"));
        let told = own.free("idle", |_| {}).unwrap();
        assert_eq!((told.state, told.note.as_deref()), ("blocked", Some("why")));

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
