mod claude;
mod codex;

use crate::hooks_install::{AGENTS, Agent, Edits};
use crate::{Error, Home, Result};
use std::path::{Path, PathBuf};

// Where the store and the vault are, in the forms an agent reads.
pub(crate) struct Places {
    store: PathBuf,
    vault: PathBuf,
    user_home: PathBuf,
}

// The names a3t installs under, and the secrets verbs that change what the
// vault holds or which version is in use. These prompt in every agent.
// `ag secrets run` and `ag key` stay allowed on purpose: the owner chose
// no prompt for them, so an agent can run any program with the secrets and
// approve the key of a machine.
pub(crate) const BINS: [&str; 3] = ["ag", "az", "a3t"];
pub(crate) const SECRET_CHANGES: [&str; 5] = ["set", "delete", "rotate", "import", "use"];
pub(crate) const SECRET_CHANGES_NO_ARGS: [&str; 1] = ["rotate"];

const PATTERN: [char; 7] = ['*', '?', '[', ']', '{', '}', '\\'];

impl Places {
    fn new(home: &Home, user_home: &Path) -> Places {
        Places {
            store: home.root.clone(),
            vault: home.vault(),
            user_home: user_home.to_path_buf(),
        }
    }

    // Claude reads `~/x` from the home folder and `//x` from the root. A
    // single slash is relative to the settings file. Only the part after the
    // anchor is a pattern, and a pattern character there would let the rule
    // reach other folders.
    fn rule_path(&self, path: &Path) -> std::result::Result<String, String> {
        exact(path)?;
        let (anchor, rest) = match path.strip_prefix(&self.user_home) {
            Ok(rest) => ("~/", rest),
            Err(_) => ("/", path),
        };
        let rest = exact(rest)?;
        if rest.contains(PATTERN) {
            return Err(format!(
                "{} holds a pattern character, so a Claude rule for it is not exact",
                path.display()
            ));
        }
        Ok(format!("{anchor}{rest}"))
    }

    fn dir_path(&self, path: &Path) -> std::result::Result<String, String> {
        exact(path)?;
        Ok(match path.strip_prefix(&self.user_home) {
            Ok(rest) => format!("~/{}", exact(rest)?),
            Err(_) => exact(path)?.to_string(),
        })
    }

    // A grant of the whole store reaches the vault, so Codex gets each
    // folder that agents write in.
    fn codex_roots(&self) -> std::result::Result<Vec<String>, String> {
        crate::home::AGENT_FOLDERS
            .iter()
            .map(|f| {
                let root = self.store.join(f);
                if reaches(&root, &self.vault) {
                    return Err(format!(
                        "{} reaches the vault, so it gets no write grant",
                        root.display()
                    ));
                }
                exact(&root).map(String::from)
            })
            .collect()
    }
}

// A writable root reaches the vault when it is the vault, a folder in it,
// or a folder above it. Links are followed, so two names for one folder
// count as one.
fn reaches(root: &Path, vault: &Path) -> bool {
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let (root, vault) = (real(root), real(vault));
    vault.starts_with(&root) || root.starts_with(&vault)
}

// A path that is not UTF-8 shows as lossy text, which can name another
// folder, so it gets no rule.
fn exact(path: &Path) -> std::result::Result<&str, String> {
    path.to_str()
        .ok_or(format!("{} is not UTF-8 text", path.display()))
}

fn files(agent: Agent, user_home: &Path) -> Vec<PathBuf> {
    match agent {
        Agent::Claude => vec![agent.file(user_home)],
        Agent::Codex => {
            let codex = agent.config_dir(user_home);
            vec![codex.join("config.toml"), codex.join("rules/a3t.rules")]
        }
        Agent::Agy | Agent::Grok | Agent::Pi => Vec::new(),
    }
}

/// Puts the permission rules that let an agent use the store and `az` with
/// no prompt into `edits`, and says what changes.
pub fn plan(edits: &mut Edits, home: &Home, agent: Agent, user_home: &Path) -> Result<String> {
    let places = Places::new(home, user_home);
    let files = files(agent, user_home);
    let mut changed = false;
    match agent {
        Agent::Claude => {
            changed |= edits.apply(&files[0], &|text| claude::updated(text, &places))?;
        }
        Agent::Codex => {
            let roots = places.codex_roots().map_err(Error::new)?;
            changed |= edits.apply(&files[0], &|text| codex::config_updated(text, &roots))?;
            changed |= edits.apply(&files[1], &codex::rules_updated)?;
        }
        Agent::Agy | Agent::Grok | Agent::Pi => {
            return Ok(format!(
                "{}: no permission rules for this agent yet",
                agent.name()
            ));
        }
    }
    let names: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
    Ok(if changed {
        format!(
            "{}: installed the permission rules in {}",
            agent.name(),
            names.join(", ")
        )
    } else {
        format!("{}: permission rules already present", agent.name())
    })
}

/// One `ag doctor` line for each agent that has permission rules.
pub fn doctor_lines(home: &Home, user_home: &Path) -> Vec<String> {
    let places = Places::new(home, user_home);
    let read = |path: &Path| std::fs::read_to_string(path).unwrap_or_default();
    AGENTS
        .into_iter()
        .filter_map(|agent| {
            let files = files(agent, user_home);
            let groups: Vec<(&str, bool)> = match agent {
                Agent::Claude => claude::present(&read(&files[0]), &places),
                Agent::Codex => codex::present(
                    &read(&files[0]),
                    &read(&files[1]),
                    places.codex_roots().ok().as_deref(),
                ),
                Agent::Agy | Agent::Grok | Agent::Pi => return None,
            };
            let name = agent.name();
            if agent == Agent::Codex && codex::profile(&read(&files[0])) {
                return Some(format!("{name} permissions: {}", codex::PROFILE_NOTE));
            }
            if agent == Agent::Codex
                && let Some(root) = codex::writable(&read(&files[0]))
                    .into_iter()
                    .find(|root| reaches(Path::new(root), &places.vault))
            {
                return Some(format!(
                    "{name} permissions: writable_roots holds {root}, which reaches the vault. Remove it from {}",
                    files[0].display()
                ));
            }
            let missing: Vec<&str> = groups.iter().filter(|g| !g.1).map(|g| g.0).collect();
            Some(if missing.is_empty() {
                let all: Vec<&str> = groups.iter().map(|g| g.0).collect();
                format!("{name} permissions: {}", all.join(", "))
            } else {
                format!(
                    "{name} permissions: missing {}, run `ag hooks install {name} --permissions`",
                    missing.join(", ")
                )
            })
        })
        .collect()
}
