use crate::init::{LEGACY_LINK_NAME, LINK_NAME};
use crate::remote::Remote;
use crate::server::db::Device;
use crate::{Home, Project};
use std::path::{Path, PathBuf};

// Hands each line to `emit` as soon as it is known, so a check that is slow
// shows after the last line printed instead of hiding every line. False when
// a line is an error.
pub fn report(home: &Home, cwd: &Path, emit: &mut dyn FnMut(String)) -> bool {
    let mut lines = Out(emit);
    let remote = match Remote::configured() {
        Ok(remote) => remote,
        Err(e) => {
            lines.push(format!("server: {e}"));
            None
        }
    };
    lines.push(server_line(remote.as_ref()));
    lines.push(format!("cache: {}", home.root.display()));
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
    if let Ok(project) = Project::find(cwd)
        && std::fs::symlink_metadata(project.root.join(LEGACY_LINK_NAME))
            .is_ok_and(|m| m.file_type().is_symlink())
    {
        lines.push(format!(
            "project {}: ./{LEGACY_LINK_NAME} is the former name of ./{LINK_NAME}: run `ag init` or `ag migrate --yes` to replace it",
            project.name
        ));
    }
    if let Some(user_home) = crate::home::user_home()
        .ok()
        .filter(|_| crate::env::var_os(crate::home::HOME_ENV).is_none())
    {
        let old = user_home.join(crate::home::LEGACY_FOLDER);
        if std::fs::symlink_metadata(&old).is_ok() {
            lines.push(if home.root == old {
                format!(
                    "cache: {} is the former place of ~/{}: run `ag migrate --yes` to move it",
                    old.display(),
                    crate::home::FOLDER
                )
            } else {
                format!(
                    "cache: {} is still there beside {}, which ag uses: ag no longer reads it. `ag server import` copies an old store to an ag server",
                    old.display(),
                    home.root.display()
                )
            });
        }
    }
    lines.extend(store_line(cwd));
    if let Some(note) = Project::find(cwd).ok().and_then(|p| p.file_notice()) {
        lines.push(format!("project file: {note}"));
    }
    if let Some(note) = Project::find(cwd).ok().and_then(|p| p.allow_list_notice()) {
        lines.push(format!("secrets: {note}"));
    }
    // The rules and the skills are linked from this machine's copy of the
    // server's, so that copy is what these lines check.
    let mirror = remote.as_ref().map(Remote::mirror);
    lines.extend(root_link_lines(home, mirror.as_ref(), cwd));
    if let Ok(project) = Project::find(cwd) {
        lines.extend(crate::skills::stale_lines(&project.root));
    }
    if let Some(mirror) = &mirror {
        lines.extend(rules_line(mirror, cwd));
        lines.extend(global_rules_lines(mirror));
        if let Ok(user_home) = crate::home::user_home() {
            lines.extend(crate::skills::global_status(mirror, &user_home));
        }
    }
    lines.extend(hook_lines());
    if let Ok(user_home) = crate::home::user_home() {
        lines.extend(crate::permissions_install::doctor_lines(home, &user_home));
    }
    lines.extend(agent_lines());
    if let Ok(path) = crate::ignore::excludes_file() {
        lines.push(format!("global ignore: {}", path.display()));
    }
    if let Some(remote) = &remote {
        lines.extend(memory_lines(home, remote, cwd));
        lines.extend(orphan_lines(home, remote));
        lines.extend(dataset_lines(remote, cwd));
        lines.extend(secret_name_lines(remote, cwd));
    }
    let key = crate::secrets::keys::check_identity(remote.is_some());
    let healthy = key.as_ref().is_none_or(|k| !k.failed);
    let device = remote.as_ref().and_then(this_device);
    if let Some(key) = key {
        let registered = device.as_ref().and_then(|d| d.as_ref().ok());
        lines.push(key.compared(registered.map(|(d, _)| d.recipient.as_str())));
    }
    lines.extend(device.map(device_line));
    healthy
}

// Whether the server answers, and as whom: every shared command needs it.
fn server_line(remote: Option<&Remote>) -> String {
    let Some(remote) = remote else {
        return "server: none. Set one with `ag remote set <url>`, or run `ag server init` on this machine".to_string();
    };
    match remote.whoami() {
        Ok(who) => format!(
            "server: {} as {}, machine {}",
            remote.url, who.actor, remote.machine
        ),
        Err(e) => format!("server: {} does not answer: {e}", remote.url),
    }
}

// This machine's device on the ag server, once it has a signing key: the
// device that secrets are sealed to, and whether this machine trusts it.
fn this_device(remote: &Remote) -> Option<crate::Result<(Device, bool)>> {
    use crate::secrets::cache::Vault;
    crate::secrets::device::own_signer().ok()?;
    Some(Vault::open(remote).and_then(|vault| {
        let trust = vault.trust()?;
        let device = vault.this_device(&trust.devices)?;
        let trusted = trust.live.contains(&device.id);
        Ok((device, trusted))
    }))
}

fn device_line(found: crate::Result<(Device, bool)>) -> String {
    match found {
        Ok((d, true)) => format!("device: {} (device {}), trusted", d.label(), d.id),
        Ok((d, false)) => format!(
            "device: {} (device {}), not trusted yet: run `ag devices trust` on a trusted machine",
            d.label(),
            d.id
        ),
        Err(e) => format!("device: {e}"),
    }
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

// A link at the root of a repo that leads out of the repo and out of the
// cache is often left over from another tool. A link into this machine's
// copy of the server's rules and skills is ag's own. A link that no longer
// resolves counts too.
fn root_link_lines(home: &Home, mirror: Option<&Home>, cwd: &Path) -> Vec<String> {
    let Ok(project) = Project::find(cwd) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&project.root) else {
        return Vec::new();
    };
    let bases: Vec<PathBuf> = [
        Some(&project.root),
        Some(&home.root),
        mirror.map(|m| &m.root),
    ]
    .into_iter()
    .flatten()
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
                "root link: ./{name} points outside the repo and the cache, to {}",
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

fn rules_line(mirror: &Home, cwd: &Path) -> Option<String> {
    use crate::rules::{FILE, store_file};
    let project = Project::find(cwd).ok()?;
    let source = store_file(mirror, &project.name);
    if !source.is_file() {
        return None;
    }
    let linked = std::fs::read_link(project.root.join(FILE)).is_ok_and(|t| t == source);
    Some(if linked {
        format!("rules: ./{FILE} links to the server's rules")
    } else {
        format!("rules: the server holds {FILE}, but ./{FILE} is no link to it. Run `ag init`")
    })
}

// A server with no global rules does not use the feature, so it gets no
// line. `mirror` is this machine's copy of the server's rules.
fn global_rules_lines(mirror: &Home) -> Vec<String> {
    use crate::hooks_install::AGENTS;
    use crate::rules::{SMALLEST_AGENT_LIMIT, global_linked, global_source};
    let Ok(meta) = std::fs::metadata(global_source(mirror)) else {
        return Vec::new();
    };
    let Ok(user_home) = crate::home::user_home() else {
        return Vec::new();
    };
    let mut lines: Vec<String> = AGENTS
        .into_iter()
        .map(|agent| {
            let name = agent.name();
            if global_linked(mirror, agent, &user_home) {
                format!("{name} rules: linked from the server")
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

fn store_line(cwd: &Path) -> Option<String> {
    match Project::find(cwd).ok()?.store() {
        Ok(crate::Store::Other(Some(value))) => {
            Some(format!("store: {value:?}, ag does not act in this repo"))
        }
        Ok(_) => None,
        Err(e) => Some(format!("store: {e}")),
    }
}

// The names of the project's secrets on the ag server, never a value.
fn secret_name_lines(remote: &Remote, cwd: &Path) -> Vec<String> {
    use crate::server::db::{SecretKind, in_use};
    use std::collections::{BTreeMap, BTreeSet};
    let Ok(project) = Project::find(cwd) else {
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

// The pointers are the server's, and the kept copies that this machine
// holds are checked here.
fn dataset_lines(remote: &Remote, cwd: &Path) -> Vec<String> {
    use crate::datasets::Dataset;
    let Ok(project) = Project::find(cwd) else {
        return Vec::new();
    };
    match remote.datasets(&project.name) {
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

// The cache folder of a project that the server does not have, such as the one
// of an old name after a rename. It can hold files that no other place has.
fn orphan_lines(home: &Home, remote: &Remote) -> Vec<String> {
    let mut lines = Vec::new();
    for name in crate::docs::projects(home).unwrap_or_default() {
        match remote.has_project(&name) {
            Ok(false) => {
                let unsent = match crate::memory::served::unsent(home, remote, &name) {
                    Ok(0) => String::new(),
                    Ok(n) => format!(
                        ". It holds {n} memory file(s) never sent: if the project has a new name, run `ag memory link claude --renamed-from {name}` in its checkout"
                    ),
                    Err(e) => format!(". Its memory files cannot be read: {e}"),
                };
                lines.push(format!(
                    "cache: {} is of a project that the server does not have, after a rename or a delete{unsent}",
                    home.project(&name).display()
                ));
            }
            // The server line says so already.
            Err(e) if e.is_unreachable() => break,
            _ => {}
        }
    }
    lines
}

// Claude's and Grok's memory folders link to this machine's cache of the
// server's notes; Codex's folder is sent to the server as it is.
fn memory_lines(home: &Home, remote: &Remote, cwd: &Path) -> Vec<String> {
    use crate::memory::{Agent, LinkState, link_state, native, served, store_dir};
    let project = Project::find(cwd).ok();
    let mut out = Vec::new();
    if served::registered().is_ok_and(|agents| agents.contains(&Agent::Codex)) {
        out.push("codex memory: sent to the server at each session start and stop".to_string());
    }
    for agent in [Agent::Claude, Agent::Grok] {
        let checkout = project.as_ref().map(|p| p.root.as_path());
        let name = project.as_ref().map(|p| p.name.as_str());
        let (Ok(native), Ok(target)) = (
            native(agent, checkout),
            store_dir(home, agent, name, &remote.machine),
        ) else {
            continue;
        };
        let state = match link_state(&native, &target) {
            LinkState::Linked => "linked".to_string(),
            LinkState::LinkedElsewhere(t) => format!(
                "links to {}, not to {}: {}",
                t.display(),
                target.display(),
                served::elsewhere_advice(home, agent, &native, name.unwrap_or_default())
            ),
            LinkState::RealFolder => {
                format!("not linked, run `ag memory link {}`", agent.name())
            }
            LinkState::Missing => continue,
        };
        out.push(format!("{} memory: {state}", agent.name()));
    }
    out
}
