use crate::init::LINK_NAME;
use crate::{Home, Project, git};
use std::path::{Path, PathBuf};

// Hands each line to `emit` as soon as it is known, so a check that is slow
// shows after the last line printed instead of hiding every line.
pub fn report(home: &Home, cwd: &Path, emit: &mut dyn FnMut(String)) {
    let mut lines = Out(emit);
    lines.push(format!("home: {}", home.root.display()));
    lines.push(repo_line("store", &home.root));
    lines.push(repo_line("vault", &home.vault()));
    lines.push(match Project::find(cwd) {
        Ok(project) => {
            let link = project.root.join(LINK_NAME);
            let target = std::fs::read_link(&link).ok();
            match target {
                Some(t) if t == home.project(&project.name) => {
                    format!(
                        "project {}: ./{LINK_NAME} links to {}",
                        project.name,
                        t.display()
                    )
                }
                Some(t) => format!(
                    "project {}: ./{LINK_NAME} points elsewhere, to {}",
                    project.name,
                    t.display()
                ),
                None => format!(
                    "project {}: no ./{LINK_NAME} link, run `ag init`",
                    project.name
                ),
            }
        }
        Err(e) => format!("project: {e}"),
    });
    if let Some(note) = Project::find(cwd).ok().and_then(|p| p.file_notice()) {
        lines.push(format!("project file: {note}"));
    }
    if let Some(note) = Project::find(cwd).ok().and_then(|p| p.allow_list_notice()) {
        lines.push(format!("secrets: {note}"));
    }
    if let Some(problem) = crate::docs::user_scope_problem(home) {
        lines.push(format!("user docs: {problem}"));
    }
    match crate::docs::all_flat_docs(home) {
        Ok(flat) => lines.extend(flat.iter().map(|p| crate::docs::flat_doc_line(p))),
        Err(e) => lines.push(format!("flat docs: {e}")),
    }
    lines.extend(store_line(cwd));
    lines.extend(root_link_lines(home, cwd));
    // A machine that uses an ag server links its rules from the server's
    // copy, so that copy is what the rules lines check.
    let mirror = crate::remote::Remote::configured()
        .ok()
        .flatten()
        .map(|r| r.mirror());
    lines.extend(rules_line(home, mirror.as_ref(), cwd));
    lines.extend(crate::worktree_include::doctor_line(home, cwd));
    lines.extend(global_rules_lines(
        mirror.as_ref().unwrap_or(home),
        mirror.is_some(),
    ));
    if let Ok(user_home) = crate::home::user_home() {
        lines.extend(crate::skills::global_status(home, &user_home));
    }
    lines.extend(hook_lines());
    if let Ok(user_home) = crate::home::user_home() {
        lines.extend(crate::permissions_install::doctor_lines(home, &user_home));
    }
    lines.extend(agent_lines());
    if let Ok(path) = crate::ignore::excludes_file() {
        lines.push(format!("global ignore: {}", path.display()));
    }
    lines.extend(memory_lines(home, cwd));
    lines.extend(dataset_lines(home, cwd));
    lines.extend(local_line(home, cwd));
    lines.extend(secret_name_lines(cwd));
    lines.extend(machine_key_line(home));
}

struct Out<'a>(&'a mut dyn FnMut(String));

impl Out<'_> {
    fn push(&mut self, line: String) {
        (self.0)(line);
    }

    fn extend(&mut self, lines: impl IntoIterator<Item = String>) {
        for line in lines {
            (self.0)(line);
        }
    }
}

// Only a machine that uses an ag server, or an old store's vault, has a
// machine key. The web server has neither, and gets no line.
fn machine_key_line(home: &Home) -> Option<String> {
    let server = matches!(crate::remote::Remote::configured(), Ok(Some(_)));
    let old_vault = home.settings().is_ok_and(|s| s.remotes.vault.is_some());
    (server || old_vault).then(crate::secrets::keys::identity_line)
}

// No other machine holds a copy of this folder, so its size is worth a look.
fn local_line(home: &Home, cwd: &Path) -> Option<String> {
    use crate::home::LOCAL_FOLDER;
    let project = Project::find(cwd).ok()?;
    let dir = home.project(&project.name).join(LOCAL_FOLDER);
    if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return None;
    }
    let (mut files, mut bytes) = (0u64, 0u64);
    let mut pending = vec![dir];
    while let Some(folder) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.is_dir() {
                pending.push(entry.path());
            } else {
                files += 1;
                bytes += meta.len();
            }
        }
    }
    Some(format!(
        "{LOCAL_FOLDER}: ./{LINK_NAME}/{LOCAL_FOLDER} holds {files} file(s), {bytes} bytes, on this machine only"
    ))
}

fn store_line(cwd: &Path) -> Option<String> {
    match Project::find(cwd).ok()?.store() {
        Ok(crate::Store::Other(Some(value))) => {
            Some(format!("store: {value:?}, ag does not act in this repo"))
        }
        Ok(_) => None,
        Err(e) => Some(format!("store: {e}")),
    }
}

// A link at the root of a repo that leads out of the repo and out of the
// store is often left over from another tool. A link that no longer resolves
// counts too.
fn root_link_lines(home: &Home, cwd: &Path) -> Vec<String> {
    let Ok(project) = Project::find(cwd) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&project.root) else {
        return Vec::new();
    };
    let bases: Vec<PathBuf> = [&project.root, &home.root]
        .into_iter()
        .flat_map(|base| {
            [
                base.clone(),
                std::fs::canonicalize(base).unwrap_or_default(),
            ]
        })
        .filter(|base| base.is_absolute())
        .collect();
    let mut links: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_symlink()))
        .filter_map(|e| {
            let target = std::fs::read_link(e.path()).ok()?;
            let resolved = std::fs::canonicalize(e.path())
                .unwrap_or_else(|_| lexical(&project.root.join(&target)));
            (!bases.iter().any(|base| resolved.starts_with(base)))
                .then(|| (e.file_name().to_string_lossy().into_owned(), target))
        })
        .collect();
    links.sort();
    links
        .into_iter()
        .map(|(name, target)| {
            format!(
                "root link: ./{name} points outside the repo and the store, to {}",
                target.display()
            )
        })
        .collect()
}

// Resolves `.` and `..` in the path itself, for a link whose target is gone.
fn lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn rules_line(home: &Home, mirror: Option<&Home>, cwd: &Path) -> Option<String> {
    use crate::rules::{FILE, store_file, target};
    let project = Project::find(cwd).ok()?;
    if let Some(mirror) = mirror {
        let source = store_file(mirror, &project.name);
        if !source.is_file() {
            return None;
        }
        let linked = std::fs::read_link(project.root.join(FILE)).is_ok_and(|t| t == source);
        return Some(if linked {
            format!("rules: ./{FILE} links to the server's rules")
        } else {
            format!("rules: the server holds {FILE}, but ./{FILE} is no link to it. Run `ag init`")
        });
    }
    if !store_file(home, &project.name).is_file() {
        return None;
    }
    let linked = std::fs::read_link(project.root.join(FILE)).is_ok_and(|t| t == target());
    Some(if linked {
        format!("rules: ./{FILE} links to the store")
    } else {
        format!("rules: the store holds {FILE}, but ./{FILE} is no link to it. Run `ag init`")
    })
}

// A store with no global rules file does not use the feature, so it gets no line.
// With a server, `home` is the mirror that holds the server's rules.
fn global_rules_lines(home: &Home, from_server: bool) -> Vec<String> {
    use crate::hooks_install::AGENTS;
    use crate::rules::{SMALLEST_AGENT_LIMIT, global_linked, global_source};
    let Ok(meta) = std::fs::metadata(global_source(home)) else {
        return Vec::new();
    };
    let Ok(user_home) = crate::home::user_home() else {
        return Vec::new();
    };
    let mut lines: Vec<String> = AGENTS
        .into_iter()
        .map(|agent| {
            let name = agent.name();
            if global_linked(home, agent, &user_home) {
                if from_server {
                    format!("{name} rules: linked from the server")
                } else {
                    format!("{name} rules: linked to the store")
                }
            } else {
                format!("{name} rules: not linked, run `ag rules install {name}`")
            }
        })
        .collect();
    if meta.len() > SMALLEST_AGENT_LIMIT {
        lines.push(format!(
            "global rules: {} bytes, and one agent cuts the file at {SMALLEST_AGENT_LIMIT}",
            meta.len()
        ));
    }
    lines
}

fn hook_lines() -> Vec<String> {
    use crate::hooks_install::{AGENTS, present};
    let Ok(user_home) = crate::home::user_home() else {
        return Vec::new();
    };
    AGENTS
        .into_iter()
        .map(|agent| {
            let found = present(agent, &user_home);
            if let Some((setting, file)) = crate::hooks_install::turned_off(agent, &user_home) {
                format!(
                    "{} hooks: turned off by {setting} in {}, so the guard does not run",
                    agent.name(),
                    file.display()
                )
            } else if agent == crate::hooks_install::Agent::Codex
                && !found.is_empty()
                && let untrusted = crate::hooks_install::codex_untrusted(&user_home)
                && !untrusted.is_empty()
            {
                format!(
                    "codex hooks: not trusted yet: {}. Run /hooks in Codex and trust them, they do not run until then",
                    untrusted.join(", ")
                )
            } else if found.is_empty() {
                format!(
                    "{name} hooks: none, run `ag hooks install {name}`",
                    name = agent.name()
                )
            } else {
                format!("{} hooks: {}", agent.name(), found.join(", "))
            }
        })
        .collect()
}

// Names only: an agent variable can hold a session token.
fn agent_lines() -> Vec<String> {
    use crate::agent::{from_env, present};
    let found = from_env();
    let set = present(|name| std::env::var(name).ok());
    let mut lines: Vec<String> = found
        .warning
        .iter()
        .map(|w| format!("agent: {w}"))
        .collect();
    lines.push(match found.agent {
        Some(agent) => format!(
            "agent: {}, from {}. Set: {}",
            agent.name,
            agent.variable,
            set.join(", ")
        ),
        None if set.is_empty() => "agent: none, no agent variable is set".to_string(),
        None => format!("agent: none. Set: {}", set.join(", ")),
    });
    lines
}

// The names of the project's secrets on the ag server, never a value. A
// machine with no server has no secrets, and gets no line.
fn secret_name_lines(cwd: &Path) -> Vec<String> {
    use crate::server::db::{SecretKind, in_use};
    use std::collections::{BTreeMap, BTreeSet};
    let Ok(project) = Project::find(cwd) else {
        return Vec::new();
    };
    let Some(remote) = crate::remote::Remote::configured().ok().flatten() else {
        return Vec::new();
    };
    let listed = match remote.list_secrets(Some(&project.name), None) {
        Ok(listed) => listed,
        Err(e) => return vec![format!("secret names: {e}")],
    };
    let mut items: BTreeMap<(String, String), Vec<_>> = BTreeMap::new();
    for v in listed.versions {
        items
            .entry((v.env.clone(), v.name.clone()))
            .or_default()
            .push(v);
    }
    let names: BTreeSet<&str> = items
        .iter()
        .filter(|(_, versions)| {
            in_use(versions).is_some_and(|v| matches!(v.kind, SecretKind::Value | SecretKind::File))
        })
        .map(|((_, name), _)| name.as_str())
        .collect();
    if names.is_empty() {
        return Vec::new();
    }
    vec![format!(
        "secret names: {} on the ag server for {}",
        names.len(),
        project.name
    )]
}

fn dataset_lines(home: &Home, cwd: &Path) -> Vec<String> {
    use crate::datasets::{Dataset, list};
    let Ok(project) = Project::find(cwd) else {
        return Vec::new();
    };
    // With an ag server the pointers are the server's, and the kept copies
    // that this machine holds are checked here all the same.
    if let Some(remote) = crate::remote::Remote::configured().ok().flatten() {
        return match remote.datasets(&project.name) {
            Ok(listing) => {
                let found = listing
                    .datasets
                    .into_iter()
                    .map(|e| Dataset {
                        name: e.name,
                        ..e.dataset
                    })
                    .collect::<Vec<_>>();
                kept_copy_lines(
                    &found,
                    &listing.unreadable,
                    &remote.machine,
                    "fix or remove its file on the ag server",
                )
            }
            Err(e) => vec![format!("datasets: {e}")],
        };
    }
    let Ok(settings) = home.settings() else {
        return Vec::new();
    };
    // Before ag init there is no project folder, and doctor already says so.
    if std::fs::symlink_metadata(home.project(&project.name))
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        return Vec::new();
    }
    match list(home, &project.name) {
        Ok(listing) => kept_copy_lines(
            &listing.datasets,
            &listing.unreadable,
            &settings.machine,
            "fix or remove its file in the store",
        ),
        Err(e) => vec![format!("datasets: {e}")],
    }
}

// The datasets whose kept copy is not plainly fine on this machine, and the
// pointers that do not parse.
fn kept_copy_lines(
    datasets: &[crate::datasets::Dataset],
    unreadable: &[String],
    machine: &str,
    fix: &str,
) -> Vec<String> {
    use crate::datasets::{KeepState, keep_state};
    let broken = unreadable
        .iter()
        .map(|n| format!("dataset {n}: unreadable, {fix}"));
    datasets
        .iter()
        .filter_map(|d| match keep_state(d, machine) {
            state @ (KeepState::Changed
            | KeepState::Missing
            | KeepState::Note
            | KeepState::OtherForm) => Some(format!("dataset {}: {}", d.name, state.label())),
            _ => None,
        })
        .chain(broken)
        .collect()
}

fn memory_lines(home: &Home, cwd: &Path) -> Vec<String> {
    use crate::memory::{Agent, LinkState, copy_registered, link_state, native, store_dir};
    let Ok(machine) = home.settings().map(|s| s.machine) else {
        return Vec::new();
    };
    let project = Project::find(cwd).ok();
    let mut out = Vec::new();
    for agent in [Agent::Claude, Agent::Codex, Agent::Grok] {
        let checkout = project.as_ref().map(|p| p.root.as_path());
        let name = project.as_ref().map(|p| p.name.as_str());
        let (Ok(native), Ok(target)) = (
            native(agent, checkout),
            store_dir(home, agent, name, &machine),
        ) else {
            continue;
        };
        let state = if agent == Agent::Codex && copy_registered(home, agent) {
            "linked, copied on every sync".to_string()
        } else {
            match link_state(&native, &target) {
                LinkState::Linked => "linked".to_string(),
                LinkState::LinkedElsewhere(t) => format!("links to {}", t.display()),
                LinkState::RealFolder => {
                    format!("not linked, run `ag memory link {}`", agent.name())
                }
                LinkState::Missing => continue,
            }
        };
        out.push(format!("{} memory: {state}", agent.name()));
    }
    out
}

fn repo_line(label: &str, repo: &Path) -> String {
    if !repo.join(".git").exists() {
        return format!("{label}: missing at {}", repo.display());
    }
    let origin = git::origin(repo).unwrap_or_else(|| "no origin".to_string());
    let pending = git::run(repo, &["status", "--porcelain"])
        .map(|s| s.lines().count())
        .unwrap_or(0);
    format!(
        "{label}: {} from {origin}, {pending} pending change(s)",
        repo.display()
    )
}
