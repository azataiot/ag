use crate::secrets_cmd::Outcome;
use ag_core::{Home, Project, Result, hook, hooks_install, permissions_install, rules, skills};
use clap::Subcommand;
use std::path::Path;

#[derive(Subcommand)]
pub enum HookEvent {
    /// Link the project, its rules and its skills from the ag server, and
    /// fetch its memory
    SessionStart {
        /// Ask the Claude desktop app to grant the cache folder
        #[arg(long)]
        file_pane_hint: bool,
    },
    /// Say where the session works now, and send changed memory files
    Stop,
}

#[derive(Subcommand)]
pub enum RulesAction {
    /// Link the global rules for one agent: claude, codex, agy, grok or pi
    Install {
        agent: Option<String>,
        /// Every agent
        #[arg(long)]
        all: bool,
    },
    /// Print a project's AGENTS.md, or the global rules with `--global`, and
    /// its revision on stderr for `ag rules put --base`
    Get {
        /// The global rules, which every agent reads
        #[arg(long, alias = "user", conflicts_with = "project")]
        global: bool,
        /// The project whose AGENTS.md it is; else the current folder's
        #[arg(long)]
        project: Option<String>,
    },
    /// Write a project's AGENTS.md, or the global rules with `--global`,
    /// whole from a file, or from stdin with `-`
    Put {
        file: std::path::PathBuf,
        /// The global rules, which every agent reads
        #[arg(long, alias = "user", conflicts_with = "project")]
        global: bool,
        /// The project whose AGENTS.md it is; else the current folder's
        #[arg(long)]
        project: Option<String>,
        /// The revision you read, or `new` for rules that must not exist yet
        #[arg(long)]
        base: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum HooksAction {
    /// Add the ag entries for one agent: claude, codex, agy, grok or pi
    Install {
        agent: Option<String>,
        /// Every agent
        #[arg(long)]
        all: bool,
        /// Also the permission rules for this machine's cache and ag
        #[arg(long)]
        permissions: bool,
        /// Also the link to the global rules file, as `ag rules install`
        #[arg(long)]
        rules: bool,
    },
}

#[derive(Subcommand)]
pub enum MemoryAction {
    /// Give an agent's memory folder a home on the ag server: claude, codex or grok
    Link {
        agent: String,
        /// Also take over a folder that links somewhere else
        #[arg(long)]
        adopt_link: bool,
        /// After a rename of the project: its former name, whose links move and whose unsent memory files come along (claude)
        #[arg(long, value_name = "OLD", conflicts_with = "adopt_link")]
        renamed_from: Option<String>,
    },
    /// The memory files on the ag server, yours and this project's
    List,
    /// Gone: the ag server keeps memory as files. It says to use
    /// `ag memory list` and `ag memory read`
    #[command(hide = true)]
    Show {
        agent: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        machine: Option<String>,
    },
    /// Print one memory file, such as `decisions.md`, of this project or your own
    Read {
        path: String,
        #[arg(long, conflicts_with = "project")]
        user: bool,
        #[arg(long)]
        project: Option<String>,
    },
    /// Delete one memory file on the ag server; its history keeps the text, and
    /// each machine drops its unchanged copy at its next session start
    Rm {
        /// As `ag memory list` prints it, such as `claude/plan.md`
        path: String,
        /// Delete only this revision, the SHA-256 of the text you read; by
        /// default the one the server holds now
        #[arg(long)]
        base: Option<String>,
        #[arg(long, conflicts_with = "project")]
        user: bool,
        #[arg(long)]
        project: Option<String>,
    },
    /// Copy a machine's Codex memory files from the ag server into an empty Codex folder
    Restore {
        agent: String,
        /// The machine whose memory files to copy
        #[arg(long)]
        machine: String,
    },
}

#[derive(Subcommand)]
pub enum SkillsAction {
    /// Hub skills and this project's skills
    List,
    /// Link this project's skills into the repo for every agent
    Link,
    /// Link the hub skills for one agent: claude, codex, agy, grok or pi
    Install {
        agent: Option<String>,
        /// Every agent
        #[arg(long)]
        all: bool,
    },
    /// Check each skill's SKILL.md: its frontmatter, name and description
    Check {
        /// A SKILL.md, a skill's folder or a folder of skills; by default
        /// the hub skills and this project's skills
        path: Option<std::path::PathBuf>,
    },
    /// Write a new skill: a SKILL.md with its name and description
    New {
        name: String,
        /// What the skill is for and when an agent should use it
        #[arg(long, short)]
        description: String,
        #[command(flatten)]
        at: crate::hub_cmd::Where,
    },
    /// Print a skill, as it is now or at one version
    Show {
        name: String,
        /// A commit from `ag skills history`
        #[arg(long = "at", value_name = "COMMIT")]
        commit: Option<String>,
        #[command(flatten)]
        at: crate::hub_cmd::Where,
    },
    /// Every version of a skill: when, who and what
    History {
        name: String,
        #[command(flatten)]
        at: crate::hub_cmd::Where,
    },
    /// Open a skill's SKILL.md in $EDITOR, then write it back
    Edit {
        name: String,
        #[command(flatten)]
        at: crate::hub_cmd::Where,
    },
    /// Copy a skill into a folder to change it, then `ag skills push` it
    Pull {
        name: String,
        /// The folder to copy it into, by default ./<name>
        #[arg(long)]
        to: Option<std::path::PathBuf>,
        #[command(flatten)]
        at: crate::hub_cmd::Where,
    },
    /// Write a skill folder, or each skill in a folder, back
    Push {
        /// A skill's folder or a folder of skills, by default this folder
        path: Option<std::path::PathBuf>,
        #[command(flatten)]
        at: crate::hub_cmd::Where,
    },
    /// Delete a skill
    Rm {
        name: String,
        #[command(flatten)]
        at: crate::hub_cmd::Where,
    },
    /// Give a hub skill to every agent (--global) or to this project
    Enable {
        name: String,
        #[command(flatten)]
        at: crate::hub_cmd::Where,
    },
    /// Take a hub skill from every agent (--global) or from this project
    Disable {
        name: String,
        #[command(flatten)]
        at: crate::hub_cmd::Where,
    },
}

impl SkillsAction {
    // The actions that write to or read from the hub itself, in a store or
    // on a server, rather than this machine's copies.
    pub fn is_hub(&self) -> bool {
        !matches!(
            self,
            SkillsAction::List
                | SkillsAction::Link
                | SkillsAction::Install { .. }
                | SkillsAction::Check { .. }
        )
    }
}

// A hook must never fail a session, so every problem is a line and the exit
// code stays 0. With no ag server there is nothing to link or tell, and the
// hooks say nothing.
pub fn run_hook(event: &HookEvent) -> Outcome {
    let remote = match ag_core::remote::Remote::configured() {
        Ok(Some(remote)) => remote,
        Ok(None) => return Vec::new().into(),
        Err(e) => {
            return Outcome {
                lines: vec![format!("ag: {e}")],
                code: 0,
            };
        }
    };
    let input = hook_input();
    let here = std::env::current_dir()
        .map(|start| hook::session_folder(&input, start))
        .unwrap_or_default();
    // This machine's cache, where the ./.ag link points and
    // the agents' memory is kept.
    let home = Home::locate();
    let mut lines = Vec::new();
    match event {
        HookEvent::SessionStart { file_pane_hint } => {
            lines.extend(crate::remote_cmd::register(&remote));
            lines.extend(hook::server_links(&remote, &here));
            lines.extend(crate::remote_cmd::place(&remote, &here));
            match &home {
                Ok(home) => {
                    lines.extend(hook::session_start(home, &here, *file_pane_hint));
                    lines.extend(hook::server_memory_start(home, &remote, &here));
                }
                Err(e) => lines.push(format!("ag: {e}")),
            }
        }
        HookEvent::Stop => {
            lines.extend(crate::remote_cmd::place(&remote, &here));
            if let Ok(home) = &home {
                lines.extend(hook::server_memory_stop(home, &remote, &here));
            }
        }
    }
    Outcome { lines, code: 0 }
}

// An agent closes the input after it writes it. A pipe that stays open must
// not hold the session, so the read gives up after a short wait.
fn hook_input() -> Vec<u8> {
    use std::io::{IsTerminal, Read};
    if std::io::stdin().is_terminal() {
        return Vec::new();
    }
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut input = Vec::new();
        let _ = std::io::stdin().read_to_end(&mut input);
        let _ = send.send(input);
    });
    receive
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap_or_default()
}

// The permission rules are for this machine's cache; the global rules are
// the ag server's, linked from this machine's copy, fetched fresh first.
pub fn hooks(home: &Home, action: HooksAction) -> Result<Vec<String>> {
    let HooksAction::Install {
        agent,
        all,
        permissions,
        rules: with_rules,
    } = action;
    let user_home = ag_core::home::user_home()?;
    let agents = chosen_agents(agent, all)?;
    let mirror = if with_rules {
        let remote = crate::remote_cmd::require("the global rules live")?;
        remote.fetch_kit(None)?;
        Some(remote.mirror())
    } else {
        None
    };
    // Every change is judged before the first write, so a refusal
    // leaves each agent as it was.
    let install = mirror
        .as_ref()
        .map(|mirror| rules::GlobalInstall::begin(mirror, &agents, &user_home))
        .transpose()?;
    let mut edits = hooks_install::Edits::default();
    let mut lines = Vec::new();
    // The hooks go into the plan first, so they are written before
    // the permission rules.
    for &agent in &agents {
        lines.push(hooks_install::plan(&mut edits, agent, &user_home)?);
        if permissions {
            lines.push(permissions_install::plan(
                &mut edits, home, agent, &user_home,
            )?);
        }
    }
    for &agent in agents.iter().filter(|_| mirror.is_some()) {
        let target = rules::global_target(agent, &user_home);
        if edits.touches(&target) {
            return Err(ag_core::Error::new(format!(
                "{} is one file with a settings file of this install, so nothing was written",
                target.display()
            )));
        }
    }
    edits.write()?;
    match &install {
        Some(install) => link_rules(install, &agents, lines),
        None => Ok(lines),
    }
}

// Links the rules of each agent and adds its line to `lines`. When one fails,
// the lines so far are printed first: they name the backups already made.
fn link_rules(
    install: &rules::GlobalInstall,
    agents: &[hooks_install::Agent],
    mut lines: Vec<String>,
) -> Result<Vec<String>> {
    for &agent in agents {
        match install.link(agent) {
            Ok(line) => lines.push(line),
            Err(e) => {
                for line in lines {
                    println!("{line}");
                }
                return Err(e);
            }
        }
    }
    Ok(lines)
}

// `ag rules install`: links the global rules from `mirror`, this machine's
// copy of the server's. `lines` is what the fetch of that copy said.
pub fn install_rules(
    mirror: &Home,
    agent: Option<String>,
    all: bool,
    lines: Vec<String>,
) -> Result<Vec<String>> {
    let user_home = ag_core::home::user_home()?;
    let agents = chosen_agents(agent, all)?;
    let install = rules::GlobalInstall::begin(mirror, &agents, &user_home)?;
    link_rules(&install, &agents, lines)
}

pub fn skills(home: &Home, cwd: &Path, action: SkillsAction) -> Result<Vec<String>> {
    if let SkillsAction::Install { agent, all } = action {
        let user_home = ag_core::home::user_home()?;
        return skills::install_global(home, &chosen_agents(agent, all)?, &user_home);
    }
    if let SkillsAction::Check { path } = action {
        return check_skills(home, cwd, path);
    }
    let project = Project::find(cwd)?;
    match action {
        SkillsAction::List => Ok(skills::list(home, &project.name)),
        SkillsAction::Link => skills::link(home, &project.name, &project.root),
        _ => unreachable!("handled above or by hub_cmd"),
    }
}

// Fails when any skill has an error, so a script or a hook can stop on it.
// `home` is this machine's copy of the server's skills.
fn check_skills(home: &Home, cwd: &Path, path: Option<std::path::PathBuf>) -> Result<Vec<String>> {
    if let Some(path) = path {
        return check_skill_path(cwd, &path);
    }
    let project = Project::find_optional(cwd)?;
    let (lines, failed) = skills::check_all(home, project.as_ref().map(|p| p.name.as_str()));
    if failed {
        return Err(ag_core::Error::invalid(lines.join("\n")));
    }
    Ok(lines)
}

// `ag skills check <path>`: skills in a folder of this machine, which needs
// no server.
pub fn check_skill_path(cwd: &Path, path: &Path) -> Result<Vec<String>> {
    let path = cwd.join(path);
    let found = skills::found_at(&path);
    if found.is_empty() {
        return Err(ag_core::Error::not_found(format!(
            "{} holds no skill: a skill is a folder with a SKILL.md",
            path.display()
        )));
    }
    let mut lines = Vec::new();
    let mut failed = false;
    for skill in &found {
        let report = skills::check(skill);
        failed |= !report.ok();
        let shown = skill.join("SKILL.md").display().to_string();
        lines.extend(report.lines(&shown));
    }
    if failed {
        return Err(ag_core::Error::invalid(lines.join("\n")));
    }
    if lines.is_empty() {
        lines.push(format!("skills: {} checked, no problem", found.len()));
    }
    Ok(lines)
}

fn chosen_agents(agent: Option<String>, all: bool) -> Result<Vec<hooks_install::Agent>> {
    match (agent, all) {
        (Some(name), false) => Ok(vec![hooks_install::Agent::parse(&name)?]),
        (None, true) => Ok(hooks_install::AGENTS.to_vec()),
        _ => Err(ag_core::Error::new(
            "name one agent (claude, codex, agy, grok, pi) or pass --all",
        )),
    }
}
