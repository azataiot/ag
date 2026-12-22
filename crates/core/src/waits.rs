// Which agents of a Claude Code session wait on their person. The hooks of
// one session run as separate commands, and its main agent and subagents ask
// at the same time, so a folder of the session holds one file for each that
// waits, with the id of the turn that it asked in. A second mark says that the server was told of the block. Each
// name starts with the process of Claude Code, so what a killed session left
// behind counts no more.
//
// All of it is best effort: where the folder takes no file, nobody is known
// to wait, and a block ends with the turn or the next prompt.

use std::path::{Path, PathBuf};

const FOLDER: &str = "waits";
const MAIN: &str = "main";
const DIALOG: &str = "dialog";

pub struct Waits {
    // None where the session or its process has no name.
    session: Option<(PathBuf, u32)>,
}

impl Waits {
    pub(crate) fn nowhere() -> Waits {
        Waits { session: None }
    }

    pub(crate) fn of(client: &Path, session: &str, pid: u32) -> Waits {
        let folder = client.join(FOLDER).join(format!("claude-{session}"));
        Waits {
            session: Some((folder, pid)),
        }
    }

    /// An agent asks: a subagent by its id, or the main agent.
    pub fn asks(&self, agent: Option<&str>, turn: &str) {
        if let Some(who) = who(agent) {
            self.put(&format!("waits.{who}"), turn);
        }
    }

    /// A dialog of an MCP server is open. Which agent it belongs to is not
    /// known.
    pub fn dialog(&self, turn: &str) {
        self.put(&format!("waits.{DIALOG}"), turn);
    }

    /// The agent goes on, or ended. Says whether it was known to wait.
    pub fn answered(&self, agent: Option<&str>) -> bool {
        who(agent).is_some_and(|who| self.take(&format!("waits.{who}"), false))
    }

    pub fn dialog_closed(&self) {
        self.take(&format!("waits.{DIALOG}"), false);
    }

    /// The main agent is at a turn. What it asked in another turn is over,
    /// and so is a dialog when the person began the turn. A prompt can also
    /// join the turn that waits, and then nothing is.
    pub fn at_turn(&self, turn: &str, by_person: bool) {
        let Some((folder, own)) = &self.session else {
            return;
        };
        for who in [Some(MAIN), by_person.then_some(DIALOG)]
            .into_iter()
            .flatten()
        {
            let file = folder.join(format!("{own}.waits.{who}"));
            let asked = std::fs::read_to_string(&file).unwrap_or_default();
            if !turn.is_empty() && !asked.is_empty() && asked != turn {
                let _ = std::fs::remove_file(file);
            }
        }
    }

    /// No agent of the process runs, so none waits.
    pub fn nobody(&self) {
        let Some((folder, own)) = &self.session else {
            return;
        };
        for (name, pid, mark) in marks(folder) {
            if pid == *own && mark.starts_with("waits.") {
                let _ = std::fs::remove_file(folder.join(name));
            }
        }
    }

    pub fn anyone(&self) -> bool {
        self.live().iter().any(|mark| mark.starts_with("waits."))
    }

    pub fn told(&self) -> bool {
        self.live().iter().any(|mark| mark == "blocked")
    }

    pub fn tell(&self) {
        self.put("blocked", "");
    }

    pub fn untell(&self) {
        self.take("blocked", true);
    }

    /// The process of the session ended or left the session.
    pub fn leave(&self) {
        let Some((folder, own)) = &self.session else {
            return;
        };
        for (name, pid, _) in marks(folder) {
            if pid == *own {
                let _ = std::fs::remove_file(folder.join(name));
            }
        }
        let _ = std::fs::remove_dir(folder);
    }

    /// Takes out what killed processes left, in every session.
    pub fn sweep(&self) {
        let Some(all) = self.session.as_ref().and_then(|(f, _)| f.parent()) else {
            return;
        };
        for session in std::fs::read_dir(all).into_iter().flatten().flatten() {
            let folder = session.path();
            for (name, pid, _) in marks(&folder) {
                if !runs(pid) {
                    let _ = std::fs::remove_file(folder.join(name));
                }
            }
            // Only an empty folder goes.
            let _ = std::fs::remove_dir(folder);
        }
    }

    fn put(&self, mark: &str, text: &str) {
        if let Some((folder, pid)) = &self.session
            && crate::fs_util::ensure_private_dir(folder).is_ok()
        {
            let _ = std::fs::write(folder.join(format!("{pid}.{mark}")), text);
        }
    }

    // Two processes can have the same session open, and one does not answer
    // for the other. The block that the server was told of is of both.
    fn take(&self, mark: &str, all: bool) -> bool {
        let Some((folder, own)) = &self.session else {
            return false;
        };
        let mut found = false;
        for (name, pid, held) in marks(folder) {
            if held == mark && (all || pid == *own) {
                found |= std::fs::remove_file(folder.join(name)).is_ok();
            }
        }
        if found {
            let _ = std::fs::remove_dir(folder);
        }
        found
    }

    fn live(&self) -> Vec<String> {
        let Some((folder, _)) = &self.session else {
            return Vec::new();
        };
        marks(folder)
            .into_iter()
            .filter(|(_, pid, _)| runs(*pid))
            .map(|(_, _, mark)| mark)
            .collect()
    }
}

fn who(agent: Option<&str>) -> Option<String> {
    match agent {
        None => Some(MAIN.to_string()),
        Some(id) => crate::agent::valid_session(id).then(|| format!("agent-{id}")),
    }
}

// The files of a session: name, process and mark.
fn marks(folder: &Path) -> Vec<(String, u32, String)> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    files
        .filter_map(|file| {
            let name = file.file_name().into_string().ok()?;
            let (pid, mark) = name.split_once('.')?;
            let (pid, mark) = (pid.parse().ok()?, mark.to_string());
            Some((name, pid, mark))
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
