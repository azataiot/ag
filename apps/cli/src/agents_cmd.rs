use crate::secrets_cmd::Outcome;
use ag_core::{
    Home, Project, Result, hook, hooks_install, memory, permissions_install, rules, skills,
};
use clap::Subcommand;
use std::path::Path;

#[derive(Subcommand)]
pub enum HookEvent {
    /// Link the project, its rules and its skills, then sync
    SessionStart {
        /// Ask the Claude desktop app to grant the store folder
        #[arg(long)]
        file_pane_hint: bool,
    },
    /// Sync, at most once in five minutes
    Stop,
}

#[derive(Subcommand)]
pub enum RulesAction {
    /// Link user/AGENTS.md for one agent: claude, codex, agy, grok or pi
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
    /// Add the a3t entries for one agent: claude, codex, agy, grok or pi
    Install {
        agent: Option<String>,
        /// Every agent
        #[arg(long)]
        all: bool,
        /// Also the permission rules for the store and az
        #[arg(long)]
        permissions: bool,
        /// Also the link to the global rules file, as `ag rules install`
        #[arg(long)]
        rules: bool,
    },
}

#[derive(Subcommand)]
pub enum MemoryAction {
    /// Give an agent's memory folder a home in the store, or on the ag server: claude, codex or grok
    Link {
        agent: String,
        /// Also take over a folder that links somewhere else
        #[arg(long)]
        adopt_link: bool,
    },
    /// Agent memory folders in the store
    List,
    /// Print an agent's markdown notes
    Show {
        agent: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        machine: Option<String>,
    },
    /// Print one memory note, such as `decisions.md`, of this project or your own
    Read {
        path: String,
        #[arg(long, conflicts_with = "project")]
        user: bool,
        #[arg(long)]
        project: Option<String>,
    },
    /// Copy a machine's notes from the store into an empty agent folder
    Restore {
        agent: String,
        /// The machine whose notes to copy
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
// code stays 0.
pub fn run_hook(event: &HookEvent) -> Outcome {
    let input = hook_input();
    let located = Home::locate().and_then(|home| {
        let start = std::env::current_dir()?;
        Ok((home, hook::session_folder(&input, start)))
    });
    // A machine that uses an ag server starts the agent's session there,
    // and may have no store at all.
    let remote = ag_core::remote::Remote::configured();
    let mut lines = match (&remote, event) {
        (Ok(Some(remote)), HookEvent::SessionStart { .. }) => {
            let mut lines = crate::remote_cmd::register(remote);
            // Rules and skills come from the server, store or no store.
            let here = std::env::current_dir()
                .map(|start| hook::session_folder(&input, start))
                .unwrap_or_default();
            lines.extend(hook::server_links(remote, &here));
            lines.extend(crate::remote_cmd::place(remote, &here));
            lines
        }
        (Ok(Some(remote)), HookEvent::Stop) => {
            let here = std::env::current_dir()
                .map(|start| hook::session_folder(&input, start))
                .unwrap_or_default();
            crate::remote_cmd::place(remote, &here)
        }
        (Err(e), _) => vec![format!("ag: {e}")],
        _ => Vec::new(),
    };
    // A server that is set but cannot be read, such as one with no token
    // yet, still counts: the server, not git, is then the source of truth,
    // so the hooks do not sync the store.
    let uses_server = !matches!(remote, Ok(None));
    // With a server, the a3t home needs no store: it is this machine's
    // cache, where the ./a3t link points and the agents' memory is kept.
    let served = remote.as_ref().ok().and_then(Option::as_ref);
    lines.extend(match (located, event) {
        (Err(_), _) if uses_server => Vec::new(),
        (Err(e), _) => vec![format!("a3t: {e}")],
        (Ok((home, cwd)), HookEvent::SessionStart { file_pane_hint }) => {
            let mut lines = hook::session_start_with(&home, &cwd, *file_pane_hint, uses_server);
            if let Some(remote) = served {
                lines.extend(hook::server_memory_start(&home, remote, &cwd));
            }
            lines
        }
        (Ok((home, cwd)), HookEvent::Stop) => {
            let mut lines = hook::stop(&home, &cwd, uses_server);
            if let Some(remote) = served {
                lines.extend(hook::server_memory_stop(&home, remote, &cwd));
            }
            lines
        }
    });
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

pub fn hooks(home: &Home, action: HooksAction) -> Result<Vec<String>> {
    let HooksAction::Install {
        agent,
        all,
        permissions,
        rules: link_rules,
    } = action;
    let user_home = ag_core::home::user_home()?;
    let agents = chosen_agents(agent, all)?;
    // Every change is judged before the first write, so a refusal
    // leaves each agent as it was.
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
        if link_rules {
            rules::check_global(home, agent, &user_home)?;
        }
    }
    for &agent in agents.iter().filter(|_| link_rules) {
        let target = rules::global_target(agent, &user_home);
        if edits.touches(&target) {
            return Err(ag_core::Error::new(format!(
                "{} is one file with a settings file of this install, so nothing was written",
                target.display()
            )));
        }
    }
    edits.write()?;
    if link_rules {
        for &agent in &agents {
            lines.push(rules::install_global(home, agent, &user_home)?);
        }
    }
    Ok(lines)
}

pub fn rules(home: &Home, cwd: &Path, action: RulesAction) -> Result<Vec<String>> {
    let (agent, all) = match action {
        RulesAction::Install { agent, all } => (agent, all),
        other => return crate::rules_cmd::local(home, cwd, other),
    };
    let user_home = ag_core::home::user_home()?;
    chosen_agents(agent, all)?
        .into_iter()
        .map(|agent| rules::install_global(home, agent, &user_home))
        .collect()
}

pub fn memory(home: &Home, cwd: &Path, action: MemoryAction) -> Result<Vec<String>> {
    let project = Project::find(cwd).ok();
    let name = project.as_ref().map(|p| p.name.clone());
    match action {
        MemoryAction::Link { agent, adopt_link } => {
            let agent = memory::Agent::parse(&agent)?;
            let root = project.as_ref().map(|p| p.root.clone());
            Ok(vec![memory::link(
                home,
                agent,
                root.as_deref(),
                name.as_deref(),
                adopt_link,
            )?])
        }
        MemoryAction::List => {
            let machine = home.settings()?.machine;
            Ok(memory::folders(home)?
                .into_iter()
                .map(|f| {
                    let here = [memory::Agent::Codex, memory::Agent::Grok]
                        .into_iter()
                        .any(|a| {
                            memory::native(a, None)
                                .ok()
                                .is_some_and(|n| std::fs::read_link(n).is_ok_and(|t| t == f.path))
                                || (a == memory::Agent::Codex
                                    && f.label == format!("codex/{machine}")
                                    && memory::copy_registered(home, a))
                        });
                    format!(
                        "{}: {} markdown file(s){}",
                        f.label,
                        f.markdown,
                        if here { ", linked here" } else { "" }
                    )
                })
                .collect())
        }
        MemoryAction::Show {
            agent,
            project,
            machine,
        } => {
            let agent = memory::Agent::parse(&agent)?;
            let project = match agent {
                memory::Agent::Claude => project.or(name),
                _ => project,
            };
            let text = memory::show(home, agent, project.as_deref(), machine.as_deref())?;
            std::io::Write::write_all(&mut std::io::stdout(), text.as_bytes())?;
            Ok(vec![])
        }
        MemoryAction::Read {
            path,
            user,
            project,
        } => {
            let project = crate::docs_cmd::doc_project(cwd, user, project.as_deref())?;
            let scope = project
                .as_deref()
                .map_or(ag_core::docs::Scope::User, ag_core::docs::Scope::Project);
            let note = ag_core::notes::read(home, scope, &path)?;
            std::io::Write::write_all(&mut std::io::stdout(), note.text.as_bytes())?;
            Ok(vec![])
        }
        MemoryAction::Restore { agent, machine } => Ok(vec![memory::restore(
            home,
            memory::Agent::parse(&agent)?,
            &machine,
        )?]),
    }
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
fn check_skills(home: &Home, cwd: &Path, path: Option<std::path::PathBuf>) -> Result<Vec<String>> {
    let (lines, failed) = match path {
        Some(path) => {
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
            if lines.is_empty() {
                lines.push(format!("skills: {} checked, no problem", found.len()));
            }
            (lines, failed)
        }
        None => {
            let project = Project::find_optional(cwd)?;
            skills::check_all(home, project.as_ref().map(|p| p.name.as_str()))
        }
    };
    if failed {
        return Err(ag_core::Error::invalid(lines.join("\n")));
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
