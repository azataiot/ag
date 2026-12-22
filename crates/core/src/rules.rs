use crate::hooks_install::Agent;
use crate::{Error, Home, Result, fs_util};
use std::path::{Path, PathBuf};

pub const FILE: &str = "AGENTS.md";

// A project's rules in a home: a server's data folder, the mirror of its
// copy on a machine, or an old store.
pub fn store_file(home: &Home, project: &str) -> PathBuf {
    home.project(project).join(FILE)
}

// The link an old store made at the root of a repo, through ./a3t.
pub fn target() -> PathBuf {
    crate::init::stored_link(FILE)
}

const BACKUP_SUFFIX: &str = ".before-a3t";
// agy cuts a global rules file at this size.
pub const SMALLEST_AGENT_LIMIT: u64 = 24_000;

// One rules file for every agent and every project, in the user scope.
pub fn global_source(home: &Home) -> PathBuf {
    home.root.join("user").join(FILE)
}

// Claude reads no AGENTS.md at the user level, so its link keeps its own name.
pub fn global_target(agent: Agent, user_home: &Path) -> PathBuf {
    let dir = agent.config_dir(user_home);
    match agent {
        Agent::Claude => dir.join("CLAUDE.md"),
        Agent::Codex | Agent::Agy | Agent::Grok | Agent::Pi => dir.join(FILE),
    }
}

pub fn global_linked(home: &Home, agent: Agent, user_home: &Path) -> bool {
    std::fs::read_link(global_target(agent, user_home)).is_ok_and(|t| t == global_source(home))
}

enum GlobalStep {
    Linked,
    Skipped(PathBuf),
    Link(Option<PathBuf>),
    // A link that ag made to another store's or mirror's rules, replaced in
    // place with no backup.
    Replace(PathBuf),
}

// A link to the user/AGENTS.md of a store or of a server's mirror is one
// that ag made: it moves to the current source with no backup, as a
// project's link to a store gives way to the mirror.
fn made_by_ag(link: &Path) -> Option<PathBuf> {
    std::fs::read_link(link)
        .ok()
        .filter(|t| t.ends_with(Path::new("user").join(FILE)))
}

// The config folder of one agent with every link followed, or None when it is
// confirmed missing, which means that the agent is not installed.
fn agent_folder(agent: Agent, user_home: &Path) -> Result<Option<PathBuf>> {
    let folder = agent.config_dir(user_home);
    match std::fs::canonicalize(&folder) {
        Ok(real) if real.is_dir() => Ok(Some(real)),
        Ok(_) => Err(Error::new(format!("{} is not a folder", folder.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !fs_util::leads_nowhere(&folder) => {
            Ok(None)
        }
        Err(e) => Err(Error::io(&folder, e)),
    }
}

// What linking the global rules for one agent does, with every refusal known
// before anything moves.
fn global_step(home: &Home, agent: Agent, user_home: &Path) -> Result<GlobalStep> {
    let source = global_source(home);
    if !std::fs::symlink_metadata(&source).is_ok_and(|m| m.is_file()) {
        return Err(Error::new(format!(
            "the ag server holds no global rules (user/{FILE}), so no rules are linked: write them with `ag rules put --global <file>`"
        )));
    }
    let link = global_target(agent, user_home);
    let real = |p: &Path| std::fs::canonicalize(p).ok();
    if link.file_name() == source.file_name()
        && link.parent().and_then(real).is_some()
        && link.parent().and_then(real) == source.parent().and_then(real)
    {
        return Err(Error::new(format!(
            "{} is the rules file itself, so no link is made",
            link.display()
        )));
    }
    if global_linked(home, agent, user_home) {
        return Ok(GlobalStep::Linked);
    }
    if agent_folder(agent, user_home)?.is_none() {
        return Ok(GlobalStep::Skipped(agent.config_dir(user_home)));
    }
    match std::fs::symlink_metadata(&link) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(GlobalStep::Link(None)),
        Err(e) => return Err(Error::io(&link, e)),
    }
    if let Some(old) = made_by_ag(&link) {
        return Ok(GlobalStep::Replace(old));
    }
    let mut backup = link.clone().into_os_string();
    backup.push(BACKUP_SUFFIX);
    let backup = PathBuf::from(backup);
    if std::fs::symlink_metadata(&backup).is_ok() {
        return Err(Error::new(format!(
            "{} is in the way and {} already exists. Move one of them away first",
            link.display(),
            backup.display()
        )));
    }
    Ok(GlobalStep::Link(Some(backup)))
}

/// The global rules links of some agents, with their folders locked, so that no
/// other install works in them between the check and the link.
pub struct GlobalInstall<'a> {
    home: &'a Home,
    user_home: &'a Path,
    _locks: Vec<std::fs::File>,
}

impl<'a> GlobalInstall<'a> {
    /// Refuses, with no change, when another install works in one of the folders
    /// or when the link of any of the agents cannot be made.
    pub fn begin(home: &'a Home, agents: &[Agent], user_home: &'a Path) -> Result<Self> {
        let mut folders = std::collections::BTreeSet::new();
        for &agent in agents {
            folders.extend(agent_folder(agent, user_home)?);
        }
        let mut locks = Vec::new();
        for folder in folders {
            let lock = std::fs::File::open(&folder).map_err(|e| Error::io(&folder, e))?;
            lock.try_lock().map_err(|e| match e {
                std::fs::TryLockError::WouldBlock => Error::new(format!(
                    "another install links the global rules in {}, so nothing was changed. Run this again when it is done",
                    folder.display()
                )),
                std::fs::TryLockError::Error(e) => Error::io(&folder, e),
            })?;
            locks.push(lock);
        }
        for &agent in agents {
            global_step(home, agent, user_home)?;
        }
        Ok(GlobalInstall {
            home,
            user_home,
            _locks: locks,
        })
    }

    // Links the global rules to the place one agent reads. A link that ag made
    // to an old store's or a mirror's rules is replaced in place. Any other
    // file or link that is in the way moves to a backup beside it, and an older
    // backup is never replaced. An agent with no config folder is not
    // installed, so it is skipped.
    pub fn link(&self, agent: Agent) -> Result<String> {
        let step = global_step(self.home, agent, self.user_home)?;
        take_step(self.home, agent, self.user_home, step)
    }
}

// Not every program respects the lock, so each move here fails when its new
// name is taken, and only a link that ag made is removed.
fn take_step(home: &Home, agent: Agent, user_home: &Path, step: GlobalStep) -> Result<String> {
    let name = agent.name();
    let source = global_source(home);
    let link = global_target(agent, user_home);
    let (aside, kept) = match &step {
        GlobalStep::Linked => return Ok(format!("{name} rules: already linked")),
        GlobalStep::Skipped(folder) => {
            return Ok(format!(
                "{name} rules: skipped, {} does not exist",
                folder.display()
            ));
        }
        GlobalStep::Link(None) => (None, String::new()),
        GlobalStep::Link(Some(backup)) => (
            Some(backup.clone()),
            format!(", the old file is {}", backup.display()),
        ),
        GlobalStep::Replace(old) => (
            Some(link.with_file_name(format!(".a3t-pending-{}", fs_util::unique_tag()))),
            format!(", in place of the link to {}", old.display()),
        ),
    };
    if let Some(aside) = &aside {
        fs_util::rename_new(&link, aside).map_err(|e| {
            Error::new(format!(
                "cannot move {} to {}: {e}",
                link.display(),
                aside.display()
            ))
        })?;
    }
    let replaced = matches!(step, GlobalStep::Replace(_));
    let linked = match &aside {
        Some(aside) if replaced && made_by_ag(aside).is_none() => Err(Error::new(format!(
            "{} changed during the install, so it was not replaced. Run this again",
            link.display()
        ))),
        _ => std::os::unix::fs::symlink(&source, &link).map_err(|e| Error::io(&link, e)),
    };
    if let Err(e) = linked {
        return Err(match &aside {
            Some(aside) if fs_util::rename_new(aside, &link).is_err() => {
                Error::new(format!("{e}. The old file is {}", aside.display()))
            }
            _ => e,
        });
    }
    if let Some(aside) = aside.filter(|_| replaced) {
        std::fs::remove_file(&aside).map_err(|e| Error::io(&aside, e))?;
    }
    Ok(format!(
        "{name} rules: {} -> {}{kept}",
        link.display(),
        source.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine() -> (tempfile::TempDir, Home, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let home = Home {
            root: tmp.path().join("mirror"),
        };
        let user_home = tmp.path().join("home");
        let link = user_home.join(".claude/CLAUDE.md");
        std::fs::create_dir_all(home.root.join("user")).unwrap();
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::fs::write(global_source(&home), "server rules\n").unwrap();
        (tmp, home, user_home, link)
    }

    fn left_over(link: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(link.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn two_installs_that_both_passed_the_check_keep_the_original() {
        let (_tmp, home, user_home, link) = machine();
        std::fs::write(&link, "my rules\n").unwrap();
        let steps = [(), ()].map(|()| global_step(&home, Agent::Claude, &user_home).unwrap());

        let done = steps.map(|step| take_step(&home, Agent::Claude, &user_home, step));
        let backup = link.with_file_name("CLAUDE.md.before-a3t");
        assert_eq!(std::fs::read_to_string(backup).unwrap(), "my rules\n");
        assert!(done[0].is_ok() && done[1].is_err(), "{done:?}");
        assert!(global_linked(&home, Agent::Claude, &user_home));
        assert_eq!(left_over(&link), ["CLAUDE.md", "CLAUDE.md.before-a3t"]);
    }

    #[test]
    fn a_file_that_arrives_after_the_check_is_not_removed() {
        let (tmp, home, user_home, link) = machine();
        std::os::unix::fs::symlink(tmp.path().join("old/user/AGENTS.md"), &link).unwrap();
        let step = global_step(&home, Agent::Claude, &user_home).unwrap();
        assert!(matches!(step, GlobalStep::Replace(_)));
        std::fs::remove_file(&link).unwrap();
        std::fs::write(&link, "my rules\n").unwrap();

        let done = take_step(&home, Agent::Claude, &user_home, step);
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "my rules\n");
        assert!(done.is_err(), "{done:?}");
        assert_eq!(left_over(&link), ["CLAUDE.md"]);
    }
}
