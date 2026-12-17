// Agent memory on a machine that uses an ag server. The server keeps every
// memory file; this machine keeps a copy in the a3t home, which is then only a
// cache, and links the agent's own folder to that copy, as a store's
// `ag memory link` did. The session-start hook writes back what changed on
// this machine and then fetches what other machines wrote. The stop hook
// writes back, at most once in five minutes for each project.
//
// Which agents take part is this machine's choice, as it was with a store:
// `ag memory link <agent>` lists the agent in memory.toml in the client
// folder (~/.ag, or AG_CLIENT_HOME), which exists without a store. A Claude
// or Grok folder that a store already linked into the a3t home counts as
// linked too, and so does Codex when the store's config registered it.
//
// Claude's memory files are a project's: `claude/` in the project's memory on the
// server. Codex and Grok keep one folder for each machine in the person's
// own memory: `codex/<machine>/` and `grok/<machine>/`. Codex keeps its
// folder as its own git repository, so it is not linked: its markdown goes
// to the server from that folder, one way, and nothing is fetched into it.
//
// Each write names the revision the memory file had when this machine last saw it
// on the server, so a memory file another machine changed meanwhile is never
// overwritten. When both sides changed a memory file, both are kept: the server's
// text takes the memory file's place, and this machine's goes next to it as a
// conflict file, which is written to the server too. The revisions live in
// a small file beside the cache folder, outside the folder the agent sees.
//
// The API has no delete, so a memory file removed on this machine stays on the
// server, and is not fetched again until it changes there.

use super::{Agent, COPY_SKIP, LinkState, is_link, link_state, native, store_dir};
use crate::docs::revision;
use crate::memory::files::{MAX_FILE, MAX_FILES, MemoryFile, file_path};
use crate::remote::Remote;
use crate::{Error, ErrorKind, Home, Project, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

// The agents this machine keeps on the server, in the client folder.
const REGISTRY: &str = "memory.toml";
const REGISTRY_START: &str = "# The agents whose memory this machine keeps on the ag server.\n# `ag memory link <agent>` adds one.\n";
// When the stop hook last wrote a project's memory files back, in the project's
// folder for files that stay on this machine.
const STAMP: &str = "memory-written";
const STOP_INTERVAL: Duration = Duration::from_secs(300);

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Registry {
    #[serde(default)]
    agents: Vec<String>,
}

fn registry_file() -> Result<PathBuf> {
    Ok(crate::remote::dir()?.join(REGISTRY))
}

fn read_registry() -> Result<Registry> {
    let path = registry_file()?;
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            toml::from_str(&text).map_err(|e| Error::new(format!("{}: {e}", path.display())))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Registry::default()),
        Err(e) => Err(Error::io(&path, e)),
    }
}

// The agents `ag memory link` named on this machine.
pub fn registered() -> Result<Vec<Agent>> {
    read_registry()?
        .agents
        .iter()
        .map(|name| Agent::parse(name))
        .collect()
}

fn register(agent: Agent) -> Result<()> {
    let mut registry = read_registry()?;
    if registry.agents.iter().any(|a| a == agent.name()) {
        return Ok(());
    }
    registry.agents.push(agent.name().to_string());
    let text = toml::to_string(&registry).map_err(|e| Error::new(e.to_string()))?;
    let path = registry_file()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
    }
    crate::fs_util::write_atomic(
        &path,
        format!("{REGISTRY_START}{text}").as_bytes(),
        None,
        true,
    )
}

// One agent's memory on this machine and its place on the server.
struct Target {
    agent: Agent,
    // The project for Claude; none for the person's own memory.
    project: Option<String>,
    // The memory files' place on the server: `claude`, `codex/<machine>`.
    prefix: String,
    // Where this machine's memory files are: the cache folder that the agent's
    // folder links to, or Codex's own folder.
    dir: PathBuf,
    // The revisions the server last held, beside the cache folder.
    revisions: PathBuf,
    // True for Codex, whose folder is copied one way.
    one_way: bool,
    machine: String,
}

impl Target {
    fn new(home: &Home, agent: Agent, project: Option<&str>, machine: &str) -> Result<Target> {
        let cache = store_dir(home, agent, project, machine)?;
        let name = cache
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("memory")
            .to_string();
        let revisions = cache
            .parent()
            .unwrap_or(&home.root)
            .join(format!(".{name}.revisions.json"));
        let (prefix, dir, one_way) = match agent {
            Agent::Claude => ("claude".to_string(), cache, false),
            Agent::Codex => (format!("codex/{machine}"), native(agent, None)?, true),
            Agent::Grok => (format!("grok/{machine}"), cache, false),
        };
        Ok(Target {
            agent,
            project: project
                .filter(|_| agent == Agent::Claude)
                .map(str::to_string),
            prefix,
            dir,
            revisions,
            one_way,
            machine: machine.to_string(),
        })
    }

    fn project(&self) -> Option<&str> {
        self.project.as_deref()
    }

    fn name(&self) -> &'static str {
        self.agent.name()
    }

    // A memory file's path on the server.
    fn full(&self, rel: &str) -> String {
        format!("{}/{rel}", self.prefix)
    }

    // The revisions as this machine last saw them. A cache folder that is
    // gone takes its revisions with it, so its memory files are fetched again.
    fn load(&self) -> Revisions {
        if !self.dir.is_dir() {
            return Revisions::new();
        }
        std::fs::read_to_string(&self.revisions)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn save(&self, revisions: &Revisions) -> Result<()> {
        let text =
            serde_json::to_string_pretty(revisions).map_err(|e| Error::new(e.to_string()))?;
        if let Some(dir) = self.revisions.parent() {
            std::fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
        }
        crate::fs_util::write_atomic(&self.revisions, text.as_bytes(), None, true)
    }
}

// A memory file's path inside the agent's folder, and the revision of its text
// on the server.
type Revisions = BTreeMap<String, String>;

// The agents that take part in this project's sessions, with their
// folders linked to the cache where that is missing.
fn targets(home: &Home, remote: &Remote, project: &Project) -> (Vec<Target>, Vec<String>) {
    let mut lines = Vec::new();
    let listed = registered().unwrap_or_else(|e| {
        lines.push(format!("ag: agent memory: {e}"));
        Vec::new()
    });
    let mut out = Vec::new();
    for agent in [Agent::Claude, Agent::Codex, Agent::Grok] {
        let target = match Target::new(home, agent, Some(&project.name), &remote.machine) {
            Ok(target) => target,
            Err(e) => {
                if listed.contains(&agent) {
                    lines.push(format!("ag: {} memory: {e}", agent.name()));
                }
                continue;
            }
        };
        let wanted = listed.contains(&agent);
        if agent == Agent::Codex {
            if wanted || super::copy_registered(home, agent) {
                out.push(target);
            }
            continue;
        }
        let checkout = (agent == Agent::Claude).then_some(project.root.as_path());
        let Ok(native) = native(agent, checkout) else {
            continue;
        };
        match link_state(&native, &target.dir) {
            LinkState::Linked => out.push(target),
            _ if !wanted => {}
            LinkState::Missing => match link_missing(&native, &target.dir) {
                Ok(()) => out.push(target),
                Err(e) => lines.push(format!(
                    "ag: {} memory: cannot link {}: {e}",
                    agent.name(),
                    native.display()
                )),
            },
            LinkState::RealFolder | LinkState::LinkedElsewhere(_) => lines.push(format!(
                "ag: {} memory at {} is not linked to {}: run `ag memory link {}` to bring its memory files in",
                agent.name(),
                native.display(),
                target.dir.display(),
                agent.name()
            )),
        }
    }
    (out, lines)
}

fn link_missing(native: &Path, cache: &Path) -> Result<()> {
    std::fs::create_dir_all(cache).map_err(|e| Error::io(cache, e))?;
    if let Some(parent) = native.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
    }
    std::os::unix::fs::symlink(cache, native).map_err(|e| Error::io(native, e))
}

// The session-start hook's part: each agent's changed memory files are written
// back, then the server's memory files are fetched into the cache. A hook never
// fails a session, so every problem is a line.
pub fn session_start(home: &Home, remote: &Remote, project: &Project) -> Vec<String> {
    let (targets, mut lines) = targets(home, remote, project);
    for target in &targets {
        if let Err(e) = round(remote, target, true, &mut lines) {
            lines.push(cannot(remote, target, &e));
            // A server that cannot be reached is not tried again for the
            // next agent: the session goes on with the cache as it is.
            if e.is_unreachable() {
                break;
            }
        }
    }
    lines
}

// The stop hook's part: changed memory files are written back, at most once in
// five minutes for each project. Memory files that wait go at a later stop or at
// the next session start, which always writes back.
pub fn stop(home: &Home, remote: &Remote, project: &Project) -> Vec<String> {
    let (targets, mut lines) = targets(home, remote, project);
    let waiting = targets.iter().any(|t| pending(t, &t.load()));
    if !waiting || !due(home, &project.name) {
        return lines;
    }
    for target in &targets {
        if let Err(e) = round(remote, target, false, &mut lines) {
            lines.push(cannot(remote, target, &e));
            if e.is_unreachable() {
                break;
            }
        }
    }
    lines
}

fn cannot(remote: &Remote, target: &Target, e: &Error) -> String {
    format!(
        "ag: {} memory: cannot sync with {}: {e}",
        target.name(),
        remote.url
    )
}

// `ag memory link` on a machine that uses an ag server: the agent's folder
// is linked to the cache (Codex's is only registered), the agent is
// listed in memory.toml, and its memory files go to the server at once.
pub fn link(
    home: &Home,
    remote: &Remote,
    agent: Agent,
    project: Option<&Project>,
    adopt_link: bool,
) -> Result<Vec<String>> {
    let name = project.map(|p| p.name.as_str());
    let target = Target::new(home, agent, name, &remote.machine)?;
    let mut lines = Vec::new();
    if agent == Agent::Codex {
        if is_link(&target.dir) || !target.dir.is_dir() {
            return Err(Error::new(format!(
                "{} is not Codex's memory folder: start Codex once, then run `ag memory link codex` again",
                target.dir.display()
            )));
        }
        lines.push(format!(
            "codex memory: {} goes to the server at each session start and stop",
            target.dir.display()
        ));
    } else {
        let checkout = project.map(|p| p.root.as_path());
        let native = native(agent, checkout)?;
        lines.push(super::link_folder(agent, &native, &target.dir, adopt_link)?);
    }
    register(agent)?;
    let mut said = Vec::new();
    match round(remote, &target, true, &mut said) {
        Ok(written) => lines.push(format!(
            "{} memory: {written} file(s) written to {}",
            agent.name(),
            remote.url
        )),
        Err(e) => lines.push(format!(
            "{} memory: not on the server yet ({e}); the next session start tries again",
            agent.name()
        )),
    }
    lines.extend(
        said.into_iter()
            .map(|l| l.strip_prefix("ag: ").map(str::to_string).unwrap_or(l)),
    );
    Ok(lines)
}

// `ag memory restore`: copies the Codex memory files that another machine wrote
// to the server into this machine's empty Codex folder, for a new machine.
// Claude and Grok link their folder to the cache, which the session start
// fills from the server, so they need no restore. The agent's own state,
// such as Codex's git baseline, is left to the agent, which builds it again.
pub fn restore(remote: &Remote, agent: Agent, machine: &str) -> Result<String> {
    if agent != Agent::Codex {
        return Err(Error::invalid(format!(
            "{} memory links to this machine's cache, which each session start fills from the server, so it needs no restore",
            agent.name()
        )));
    }
    crate::docs::check_part(machine)?;
    let target = native(agent, None)?;
    if is_link(&target) {
        return Err(Error::new(format!(
            "{} is a symlink: restore writes only into a real folder",
            target.display()
        )));
    }
    let present: Vec<PathBuf> = super::walk(&target, &COPY_SKIP)?
        .into_iter()
        .filter(|f| super::is_markdown(f))
        .collect();
    if !present.is_empty() {
        return Err(Error::new(format!(
            "{} already holds {} file(s), so restore would mix two memories. Move them away first",
            target.display(),
            present.len()
        )));
    }
    if target.is_dir() {
        super::refuse_open_files(&target)?;
    }
    let start = format!("codex/{machine}/");
    let listed = remote.memory_files(None)?;
    let found: Vec<(&str, &MemoryFile)> = listed
        .files
        .iter()
        .filter_map(|n| Some((n.path.strip_prefix(&start)?, n)))
        .collect();
    if found.is_empty() {
        return Err(Error::not_found(format!(
            "the ag server at {} holds no codex memory files of {machine}",
            remote.url
        )));
    }
    // Every path is checked before the first write.
    let files: Vec<(PathBuf, &MemoryFile)> = found
        .iter()
        .map(|(rel, note)| Ok((inside(&target, rel)?, *note)))
        .collect::<Result<_>>()?;
    for (file, note) in &files {
        write_file(file, &note.text)?;
    }
    let mut lines = format!(
        "codex memory: {} file(s) restored from {machine}",
        files.len()
    );
    let left_out = listed
        .skipped
        .iter()
        .filter(|s| s.starts_with(&start))
        .count();
    if left_out > 0 {
        lines.push_str(&format!(
            "; the server left out {left_out} file(s) of {machine}"
        ));
    }
    Ok(lines)
}

// One round for one agent: changed memory files are written back, then, with
// `fetch`, the server's memory files come into the cache. A conflict file made
// on the way is written back in the same round. The count is the memory files
// written to the server.
fn round(remote: &Remote, target: &Target, fetch: bool, lines: &mut Vec<String>) -> Result<usize> {
    let mut revisions = target.load();
    let result = (|| -> Result<usize> {
        let mut written = push(remote, target, &mut revisions, lines)?;
        if fetch && !target.one_way {
            pull(remote, target, &mut revisions, lines)?;
        }
        // Conflict memory files from the rounds above, screened as any memory file.
        if pending(target, &revisions) {
            written += push(remote, target, &mut revisions, lines)?;
        }
        Ok(written)
    })();
    // What was done before a failure is kept, so it is not sent twice.
    let saved = target.save(&revisions);
    let written = result?;
    saved?;
    Ok(written)
}

// The markdown memory files of the agent's folder, as paths inside it: hidden
// files, links and Codex's own folders are left out, as the server leaves
// out hidden files and links.
fn local_files(target: &Target) -> Result<Vec<String>> {
    fn go(base: &Path, dir: &Path, skip: &[&str], out: &mut Vec<String>) -> Result<()> {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(Error::io(dir, e)),
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || skip.contains(&name.as_str()) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                go(base, &path, skip, out)?;
            } else if kind.is_file() && super::is_markdown(&path) {
                let rel = path.strip_prefix(base).unwrap_or(&path);
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
        Ok(())
    }
    let skip: &[&str] = if target.one_way { &COPY_SKIP } else { &[] };
    let mut out = Vec::new();
    if !is_link(&target.dir) {
        go(&target.dir, &target.dir, skip, &mut out)?;
    }
    out.sort();
    Ok(out)
}

// Whether any memory file differs from what the server last held.
fn pending(target: &Target, revisions: &Revisions) -> bool {
    local_files(target).is_ok_and(|files| {
        files.iter().take(MAX_FILES).any(|rel| {
            std::fs::read_to_string(target.dir.join(rel))
                .is_ok_and(|text| revisions.get(rel) != Some(&revision(&text)))
        })
    })
}

// A memory file as this machine holds it, or why it cannot go to the server.
fn sendable(target: &Target, rel: &str) -> std::result::Result<String, String> {
    file_path(&target.full(rel)).map_err(|e| e.to_string())?;
    let file = target.dir.join(rel);
    let size = std::fs::metadata(&file).map_err(|e| e.to_string())?.len();
    if size > MAX_FILE {
        return Err(format!(
            "it is larger than the server's {} KiB",
            MAX_FILE / 1024
        ));
    }
    std::fs::read_to_string(&file).map_err(|_| "it is not UTF-8 text".to_string())
}

// Writes back each memory file that changed since the server last held it. A
// memory file the server refuses, or one with credential-shaped text, is skipped
// with a line. Anything else stops the round: the server cannot be
// reached, or does not take this machine.
fn push(
    remote: &Remote,
    target: &Target,
    revisions: &mut Revisions,
    lines: &mut Vec<String>,
) -> Result<usize> {
    let files = local_files(target)?;
    if files.len() > MAX_FILES {
        lines.push(format!(
            "ag: {} memory holds {} memory files and the server keeps at most {MAX_FILES}, so {} were not sent",
            target.name(),
            files.len(),
            files.len() - MAX_FILES
        ));
    }
    let mut written = 0;
    for rel in files.iter().take(MAX_FILES) {
        let text = match sendable(target, rel) {
            Ok(text) => text,
            Err(why) => {
                lines.push(format!(
                    "ag: {} memory file {rel} was not sent: {why}",
                    target.name()
                ));
                continue;
            }
        };
        let base = revisions.get(rel).cloned();
        if base.as_deref() == Some(revision(&text).as_str()) {
            continue;
        }
        let hits = crate::screen::lines(&text);
        if !hits.is_empty() {
            let at: Vec<String> = hits.iter().map(|n| n.to_string()).collect();
            lines.push(format!(
                "ag: {} memory file {rel} holds credential-shaped text on line {}, so it was not sent: remove it",
                target.name(),
                at.join(", ")
            ));
            continue;
        }
        let full = target.full(rel);
        let base = base.as_deref().unwrap_or("new");
        match remote.put_memory_file(target.project(), &full, &text, Some(base)) {
            Ok(done) => {
                revisions.insert(rel.clone(), done.revision);
                written += 1;
            }
            Err(e) if e.kind() == ErrorKind::Conflict => {
                written += settle(remote, target, rel, &text, revisions, lines)?;
            }
            Err(e) if e.kind() == ErrorKind::Invalid => lines.push(format!(
                "ag: {} memory file {rel} was not sent: the server refused it: {e}",
                target.name()
            )),
            Err(e) => return Err(e),
        }
    }
    Ok(written)
}

// A write the server refused because its memory file changed there too, or is
// no longer there. Neither side is lost.
fn settle(
    remote: &Remote,
    target: &Target,
    rel: &str,
    ours: &str,
    revisions: &mut Revisions,
    lines: &mut Vec<String>,
) -> Result<usize> {
    let full = target.full(rel);
    let theirs = match remote.memory_file(target.project(), &full) {
        Ok(note) => note,
        // Gone from the server, so this machine's text is new there.
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return match remote.put_memory_file(target.project(), &full, ours, Some("new")) {
                Ok(done) => {
                    revisions.insert(rel.to_string(), done.revision);
                    Ok(1)
                }
                // Written again meanwhile: the next round settles it.
                Err(e) if e.kind() == ErrorKind::Conflict => Ok(0),
                Err(e) => Err(e),
            };
        }
        Err(e) => return Err(e),
    };
    if theirs.text == ours {
        revisions.insert(rel.to_string(), theirs.revision);
        return Ok(0);
    }
    if target.one_way {
        // Codex's folder is the source of this machine's copy, so its text
        // stays; the server's is kept there beside it.
        let kept = conflict_name(rel, "server");
        let kept_full = target.full(&kept);
        if file_path(&kept_full).is_err() {
            lines.push(format!(
                "ag: {} memory file {rel} changed on the server too, and its path is too long to keep both: it was not sent",
                target.name()
            ));
            return Ok(0);
        }
        remote.put_memory_file(target.project(), &kept_full, &theirs.text, Some("new"))?;
        let done = remote.put_memory_file(target.project(), &full, ours, Some(&theirs.revision))?;
        revisions.insert(rel.to_string(), done.revision);
        lines.push(format!(
            "ag: {} memory file {rel} changed on the server too; kept the server's there as {kept_full} and wrote this machine's",
            target.name()
        ));
        return Ok(1);
    }
    keep_both(target, rel, ours, &theirs, revisions, lines)?;
    Ok(0)
}

// Both sides changed a memory file in the cache: the server's text takes its
// place and this machine's goes next to it, to be written back as a new
// memory file.
fn keep_both(
    target: &Target,
    rel: &str,
    ours: &str,
    theirs: &MemoryFile,
    revisions: &mut Revisions,
    lines: &mut Vec<String>,
) -> Result<()> {
    let kept = conflict_name(rel, &target.machine);
    let kept_file = inside(&target.dir, &kept)?;
    write_file(&kept_file, ours)?;
    write_file(&inside(&target.dir, rel)?, &theirs.text)?;
    revisions.insert(rel.to_string(), theirs.revision.clone());
    lines.push(format!(
        "ag: {} memory file {rel} changed on the server too; took the server's and kept yours at {}",
        target.name(),
        kept_file.display()
    ));
    Ok(())
}

// `plan.md` becomes `plan.conflict-<who>-<time>.md`, beside it.
fn conflict_name(rel: &str, who: &str) -> String {
    let stem = rel.strip_suffix(".md").unwrap_or(rel);
    let at = crate::secrets::stamp::now().replace(['.', ':'], "");
    format!("{stem}.conflict-{who}-{at}.md")
}

// A memory file's place in the cache, refusing a link anywhere on the way, so a
// memory file from the server never lands outside the agent's folder.
fn inside(dir: &Path, rel: &str) -> Result<PathBuf> {
    let mut at = dir.to_path_buf();
    for part in rel.split('/') {
        crate::docs::check_part(part)
            .map_err(|_| Error::invalid(format!("{rel:?} is not a memory file path")))?;
        at.push(part);
        if is_link(&at) {
            return Err(Error::permission(format!(
                "{} is a symlink, which ag does not write through",
                at.display()
            )));
        }
    }
    Ok(at)
}

fn write_file(file: &Path, text: &str) -> Result<()> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
    }
    crate::fs_util::write_atomic(file, text.as_bytes(), None, true)
}

// Brings the server's memory files of the agent into the cache. A memory file changed
// only on the server replaces the cache's; one this machine removed is not
// fetched again until it changes on the server.
fn pull(
    remote: &Remote,
    target: &Target,
    revisions: &mut Revisions,
    lines: &mut Vec<String>,
) -> Result<()> {
    let listed = remote.memory_files(target.project())?;
    let start = format!("{}/", target.prefix);
    for skipped in listed.skipped.iter().filter(|s| s.starts_with(&start)) {
        lines.push(format!("ag: the server left out the memory file {skipped}"));
    }
    for theirs in &listed.files {
        let Some(rel) = theirs.path.strip_prefix(&start) else {
            continue;
        };
        let file = match inside(&target.dir, rel) {
            Ok(file) => file,
            Err(e) => {
                lines.push(format!(
                    "ag: {} memory file {rel} was not fetched: {e}",
                    target.name()
                ));
                continue;
            }
        };
        let ours = match std::fs::read_to_string(&file) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                lines.push(format!(
                    "ag: {} memory file {rel} was not fetched: {}",
                    target.name(),
                    Error::io(&file, e)
                ));
                continue;
            }
        };
        let known = revisions.get(rel).cloned();
        match ours {
            None if known.as_deref() == Some(theirs.revision.as_str()) => {}
            None => {
                write_file(&file, &theirs.text)?;
                revisions.insert(rel.to_string(), theirs.revision.clone());
            }
            Some(ours) => {
                let held = revision(&ours);
                if held == theirs.revision {
                    revisions.insert(rel.to_string(), theirs.revision.clone());
                } else if known.as_deref() == Some(held.as_str()) {
                    write_file(&file, &theirs.text)?;
                    revisions.insert(rel.to_string(), theirs.revision.clone());
                } else {
                    keep_both(target, rel, &ours, theirs, revisions, lines)?;
                }
            }
        }
    }
    Ok(())
}

// Stop fires after every answer, so it writes each project's memory files back at
// most once in the interval. The stamp sits in the project's folder for
// files that stay on this machine, which exists without a store.
fn due(home: &Home, project: &str) -> bool {
    let dir = home.project(project).join(crate::home::LOCAL_FOLDER);
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let stamp = dir.join(STAMP);
    let recent = std::fs::metadata(&stamp)
        .and_then(|m| m.modified())
        .is_ok_and(|at| {
            SystemTime::now()
                .duration_since(at)
                .is_ok_and(|age| age < STOP_INTERVAL)
        });
    !recent && std::fs::write(&stamp, "").is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conflict_file_sits_beside_its_file() {
        let kept = conflict_name("topics/plan.md", "dev");
        assert!(kept.starts_with("topics/plan.conflict-dev-"), "{kept}");
        assert!(kept.ends_with(".md"), "{kept}");
        assert!(file_path(&format!("claude/{kept}")).is_ok(), "{kept}");
    }

    #[test]
    fn a_memory_file_from_the_server_is_never_written_through_a_link() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("claude");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("linked")).unwrap();
        assert!(inside(&dir, "linked/x.md").is_err());
        assert!(inside(&dir, "../x.md").is_err());
        assert!(inside(&dir, ".hidden.md").is_err());
        assert_eq!(inside(&dir, "a/b.md").unwrap(), dir.join("a/b.md"));
    }
}
