use crate::hooks_install::Agent;
use crate::{Error, Home, Result};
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
    let folder = link.parent().unwrap_or(user_home);
    if !folder.is_dir() {
        return Ok(GlobalStep::Skipped(folder.to_path_buf()));
    }
    if std::fs::symlink_metadata(&link).is_err() {
        return Ok(GlobalStep::Link(None));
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

/// Refuses, with no change, a global rules link that cannot be made.
pub fn check_global(home: &Home, agent: Agent, user_home: &Path) -> Result<()> {
    global_step(home, agent, user_home).map(|_| ())
}

// Links the global rules to the place one agent reads. A link that ag made to
// an old store's or a mirror's rules is replaced in place. Any other file or link
// that is in the way moves to a backup beside it, and an older backup is
// never replaced. An agent with no config folder is not installed, so it is
// skipped.
pub fn install_global(home: &Home, agent: Agent, user_home: &Path) -> Result<String> {
    let name = agent.name();
    let source = global_source(home);
    let link = global_target(agent, user_home);
    let backup = match global_step(home, agent, user_home)? {
        GlobalStep::Linked => return Ok(format!("{name} rules: already linked")),
        GlobalStep::Skipped(folder) => {
            return Ok(format!(
                "{name} rules: skipped, {} does not exist",
                folder.display()
            ));
        }
        GlobalStep::Replace(old) => {
            std::fs::remove_file(&link).map_err(|e| Error::io(&link, e))?;
            std::os::unix::fs::symlink(&source, &link).map_err(|e| Error::io(&link, e))?;
            return Ok(format!(
                "{name} rules: {} -> {}, in place of the link to {}",
                link.display(),
                source.display(),
                old.display()
            ));
        }
        GlobalStep::Link(backup) => backup,
    };
    let mut kept = String::new();
    if let Some(backup) = backup {
        std::fs::rename(&link, &backup)?;
        kept = format!(", the old file is {}", backup.display());
    }
    std::os::unix::fs::symlink(&source, &link)?;
    Ok(format!(
        "{name} rules: {} -> {}{kept}",
        link.display(),
        source.display()
    ))
}
