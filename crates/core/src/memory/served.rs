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
// overwritten. When both sides changed a memory file, the two are merged against
// the text the server last held, which this machine keeps for that. When both
// changed the same place, or that text is not known, the server's text takes the
// memory file's place and this machine's waits in a folder that is never sent;
// each session start names it until someone settles it and removes it. The
// revisions, the texts last seen and the waiting files live beside the cache
// folder, outside the folder the agent sees.
//
// A memory file removed on this machine stays on the server, and is not fetched
// again until it changes there. One deleted on the server (`ag memory rm`)
// leaves this machine's cache at the next session start, unless it changed here.

use super::{Agent, COPY_SKIP, LinkState, is_link, link_state, native, store_dir};
use crate::docs::{Scope, revision};
use crate::memory::files::{
    MAX_FILES, MemoryFile, MemoryFiles, file_limit, file_path, is_conflict_copy,
};
use crate::remote::Remote;
use crate::{Error, ErrorKind, Home, Project, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;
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
    // The texts of those revisions, to merge against.
    seen: PathBuf,
    // Texts that lost their place to the other side's, for someone to settle.
    conflicts: PathBuf,
    // True for Codex, whose folder is copied one way.
    one_way: bool,
}

impl Target {
    fn new(home: &Home, agent: Agent, project: Option<&str>, machine: &str) -> Result<Target> {
        let cache = store_dir(home, agent, project, machine)?;
        let name = cache
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("memory")
            .to_string();
        let beside = cache.parent().unwrap_or(&home.root).to_path_buf();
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
            revisions: beside.join(format!(".{name}.revisions.json")),
            seen: beside.join(format!(".{name}.seen")),
            conflicts: beside.join(format!(".{name}.conflicts")),
            one_way,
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

    // The server holds this text of a memory file: its revision is the next
    // write's base, and the text is what a later merge starts from.
    fn saw(&self, revisions: &mut Revisions, rel: &str, text: &str) -> Result<()> {
        let held = revision(text);
        if self.last_seen(rel, &held).is_none() {
            write_file(&inside(&self.seen, rel)?, text)?;
        }
        revisions.insert(rel.to_string(), held);
        Ok(())
    }

    // The text the server held at a revision, if this machine still has it.
    fn last_seen(&self, rel: &str, known: &str) -> Option<String> {
        let text = std::fs::read_to_string(inside(&self.seen, rel).ok()?).ok()?;
        (revision(&text) == known).then_some(text)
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
            LinkState::LinkedElsewhere(other) => lines.push(format!(
                "ag: {} memory at {} links to {}, not to {}, so it is not sent to the server: {}",
                agent.name(),
                native.display(),
                other.display(),
                target.dir.display(),
                elsewhere_advice(home, agent, &native, &project.name)
            )),
            LinkState::RealFolder => lines.push(format!(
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

// What to run for a memory folder that links to another place. Only a person
// knows whether the project it leads to got this one's name: a project deleted
// on the server looks the same from here.
pub fn elsewhere_advice(home: &Home, agent: Agent, native: &Path, project: &str) -> String {
    let adopt = format!(
        "`ag memory link {} --adopt-link` brings its memory files in",
        agent.name()
    );
    // The folder of the old name can be gone, so the link itself names it too.
    let named = std::fs::read_link(native).ok().and_then(|link| {
        let inside = link.strip_prefix(home.projects()).ok()?;
        Some(inside.iter().next()?.to_str()?.to_string())
    });
    let former = named
        .into_iter()
        .chain(crate::docs::projects(home).unwrap_or_default())
        .find(|name| {
            store_dir(home, Agent::Claude, Some(name), "")
                .is_ok_and(|dir| matches!(link_state(native, &dir), LinkState::Linked))
        });
    match former {
        Some(old) => format!(
            "if {old} is the former name of {project}, run `ag memory link {} --renamed-from {old}`. Otherwise {adopt}",
            agent.name()
        ),
        None => adopt,
    }
}

// How many of Claude's memory files in a project's cache folder the server
// never got as they are now.
pub fn unsent(home: &Home, remote: &Remote, project: &str) -> Result<usize> {
    let target = Target::new(home, Agent::Claude, Some(project), &remote.machine)?;
    let revisions = target.load();
    let mut count = 0;
    for rel in sent_files(&target)? {
        let path = target.dir.join(&rel);
        let text = std::fs::read_to_string(&path).map_err(|e| Error::io(&path, e))?;
        if revisions.get(&rel) != Some(&revision(&text)) {
            count += 1;
        }
    }
    Ok(count)
}

const RENAME_LOCK: &str = ".memory-rename.lock";

// After a rename of a project: brings the memory files that were never sent
// from the cache folder of the old name into the one of the new name, and moves
// each link that leads to the old folder. The person gives the old name. The
// old folder keeps its files, and a second run takes what was left or came
// later, whether the links moved or not.
fn follow_rename(
    home: &Home,
    remote: &Remote,
    target: &Target,
    old: &str,
    lines: &mut Vec<String>,
) -> Result<()> {
    let Some(new) = target.project().filter(|_| target.agent == Agent::Claude) else {
        return Err(Error::invalid(
            "--renamed-from is for claude, whose memory belongs to a project",
        ));
    };
    if old == new {
        return Err(Error::invalid(format!(
            "{old} is the name of this project now: give its former name"
        )));
    }
    let from = Target::new(home, target.agent, Some(old), &remote.machine)?;
    if remote.has_project(old)? {
        return Err(Error::conflict(format!(
            "the server still has a project {old}, so it was not renamed to {new}"
        )));
    }
    if !remote.has_project(new)? {
        return Err(Error::not_found(format!(
            "the server has no project {new}: rename {old} there first"
        )));
    }
    let path = home.projects().join(RENAME_LOCK);
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| Error::io(&path, e))?;
    lock.lock().map_err(|e| Error::io(&path, e))?;
    let user_home = crate::home::user_home()?;
    let links = super::claude_links_to(&from.dir, &user_home)?;
    if links.is_empty() && !from.dir.is_dir() {
        return Err(Error::not_found(format!(
            "this machine has no memory of a project {old}: neither {} nor a link to it",
            from.dir.display()
        )));
    }
    if from.dir.is_dir() {
        super::refuse_open_files(&from.dir)?;
    }
    std::fs::create_dir_all(&target.dir).map_err(|e| Error::io(&target.dir, e))?;
    // The server's texts first, so that a change here is merged with them.
    let mut revisions = target.load();
    let fetched = pull(remote, target, &mut revisions, lines);
    target.save(&revisions)?;
    fetched?;
    let mut carried = carry(&from, target, lines)?;
    for link in &links {
        super::point_link(link, &target.dir)?;
    }
    // What another session wrote through a link before it moved.
    carried += carry(&from, target, lines)?;
    lines.push(format!(
        "{} memory: {carried} memory file(s) of {old} not sent before came along, and {} link(s) moved to {}. {} keeps its files",
        target.name(),
        links.len(),
        target.dir.display(),
        from.dir.display()
    ));
    Ok(())
}

// Brings the memory files of `from` that the server never got into `to`. A
// file that `to` changed too is merged, and where both changed the same place,
// the text of `from` waits.
fn carry(from: &Target, to: &Target, lines: &mut Vec<String>) -> Result<usize> {
    let mut revisions = from.load();
    let mut carried = 0;
    for rel in sent_files(from)? {
        let path = from.dir.join(&rel);
        // The links stay until every file can be read, so none is left behind.
        let ours = std::fs::read_to_string(&path).map_err(|e| Error::io(&path, e))?;
        let known = revisions.get(&rel).cloned().unwrap_or_default();
        if known == revision(&ours) {
            continue;
        }
        let file = inside(&to.dir, &rel)?;
        let theirs = match std::fs::read_to_string(&file) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(Error::io(&file, e)),
        };
        let text = match &theirs {
            None => Some(ours.clone()),
            Some(theirs) if *theirs == ours => None,
            Some(theirs) => {
                let merged = match from.last_seen(&rel, &known) {
                    Some(base) => merge(to, &base, &ours, theirs)?,
                    None => None,
                };
                if merged.is_none() {
                    set_aside(to, &rel, &ours)?;
                }
                merged.filter(|merged| merged != theirs)
            }
        };
        if let Some(text) = text
            && !replace(to, &rel, theirs.as_deref(), &text, lines)?
        {
            return Err(Error::conflict(format!(
                "{} changed while the memory of the old project name came in: run the command again",
                file.display()
            )));
        }
        // Brought along once, so that it does not come back after a change.
        from.saw(&mut revisions, &rel, &ours)?;
        from.save(&revisions)?;
        if theirs.as_deref() != Some(ours.as_str()) {
            carried += 1;
        }
    }
    Ok(carried)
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
    renamed_from: Option<&str>,
) -> Result<Vec<String>> {
    let name = project.map(|p| p.name.as_str());
    let target = Target::new(home, agent, name, &remote.machine)?;
    let mut lines = Vec::new();
    let mut said = Vec::new();
    if let Some(old) = renamed_from {
        follow_rename(home, remote, &target, old, &mut said)?;
    }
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
// `fetch`, the server's memory files come into the cache. A merge made on the
// way is written back in the same round. The count is the memory files written
// to the server.
fn round(remote: &Remote, target: &Target, fetch: bool, lines: &mut Vec<String>) -> Result<usize> {
    let mut revisions = target.load();
    sweep_left(target, now());
    let result = (|| -> Result<usize> {
        learn(target, &mut revisions)?;
        let mut written = push(remote, target, &mut revisions, lines)?;
        if fetch && !target.one_way {
            pull(remote, target, &mut revisions, lines)?;
        }
        // Merges from the steps above, screened as any memory file.
        if pending(target, &revisions) {
            written += push(remote, target, &mut revisions, lines)?;
        }
        Ok(written)
    })();
    // What was done before a failure is kept, so it is not sent twice.
    let saved = target.save(&revisions);
    lines.extend(waiting(target));
    lines.extend(old_copies(target, &revisions));
    let written = result?;
    saved?;
    Ok(written)
}

// A memory file that still is as the server last held it gives the text to
// merge against, for revisions written before this machine kept the texts.
fn learn(target: &Target, revisions: &mut Revisions) -> Result<()> {
    for rel in local_files(target)? {
        let Some(known) = revisions.get(&rel).cloned() else {
            continue;
        };
        if let Ok(text) = std::fs::read_to_string(target.dir.join(&rel))
            && revision(&text) == known
        {
            target.saw(revisions, &rel, &text)?;
        }
    }
    Ok(())
}

// The texts that wait to be settled: all but the files that left the cache and
// still are as they were then.
fn waiting_files(target: &Target) -> Vec<PathBuf> {
    let mut files = super::walk(&target.conflicts, &[]).unwrap_or_default();
    files.retain(|f| {
        let file = target.conflicts.join(f);
        !left_cache(&file).is_some_and(|left| left.unchanged(&file))
    });
    files
}

// The line that names the texts waiting to be settled, the first few by name.
fn waiting(target: &Target) -> Option<String> {
    let files = waiting_files(target);
    if files.is_empty() {
        return None;
    }
    let named: Vec<&str> = files.iter().filter_map(|f| f.to_str()).collect();
    Some(format!(
        "ag: {} memory: {} text(s) that both sides changed wait in {}: {}. Bring what still holds into the memory file, then move the waiting file to the trash",
        target.name(),
        files.len(),
        target.conflicts.display(),
        first_few(&named)
    ))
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

// The memory files that go to the server: all but the conflict copies that ag
// up to 0.25 left in the folder.
fn sent_files(target: &Target) -> Result<Vec<String>> {
    let mut files = local_files(target)?;
    files.retain(|rel| !is_conflict_copy(rel));
    Ok(files)
}

// The line that counts the old conflict copies whose text only this machine
// has.
fn old_copies(target: &Target, revisions: &Revisions) -> Option<String> {
    let mut files = local_files(target).unwrap_or_default();
    files.retain(|rel| {
        is_conflict_copy(rel)
            && std::fs::read_to_string(target.dir.join(rel))
                .is_ok_and(|text| revisions.get(rel) != Some(&revision(&text)))
    });
    (!files.is_empty()).then(|| {
        format!(
            "ag: {} memory: {} old conflict copies in {} are not sent. Bring what still holds into the memory file, then move the copy to the trash",
            target.name(),
            files.len(),
            target.dir.display()
        )
    })
}

// Whether any memory file differs from what the server last held.
fn pending(target: &Target, revisions: &Revisions) -> bool {
    sent_files(target).is_ok_and(|files| {
        files.iter().take(MAX_FILES).any(|rel| {
            std::fs::read_to_string(target.dir.join(rel))
                .is_ok_and(|text| revisions.get(rel) != Some(&revision(&text)))
        })
    })
}

// A memory file as this machine holds it, or why it cannot go to the server.
fn sendable(target: &Target, rel: &str) -> std::result::Result<String, String> {
    let full = target.full(rel);
    file_path(&full).map_err(|e| e.to_string())?;
    let limit = file_limit(target.project().map_or(Scope::User, Scope::Project), &full);
    let file = target.dir.join(rel);
    let size = std::fs::metadata(&file).map_err(|e| e.to_string())?.len();
    if size > limit {
        return Err(format!(
            "it is larger than the server's {} KiB",
            limit / 1024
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
    let files = sent_files(target)?;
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
            Ok(_) => {
                target.saw(revisions, rel, &text)?;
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
                Ok(_) => {
                    target.saw(revisions, rel, ours)?;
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
        target.saw(revisions, rel, ours)?;
        return Ok(0);
    }
    if target.one_way {
        // Codex's folder is the source of this machine's copy, so its text
        // goes to the server, and the server's waits here.
        set_aside(target, rel, &theirs.text)?;
        remote.put_memory_file(target.project(), &full, ours, Some(&theirs.revision))?;
        target.saw(revisions, rel, ours)?;
        return Ok(1);
    }
    combine(target, rel, ours, &theirs, revisions, lines)?;
    Ok(0)
}

// Both sides changed a memory file in the cache. Changes in different places
// are merged, and the merge goes to the server as this machine's next change.
// Otherwise the server's text takes its place and this machine's waits.
fn combine(
    target: &Target,
    rel: &str,
    ours: &str,
    theirs: &MemoryFile,
    revisions: &mut Revisions,
    lines: &mut Vec<String>,
) -> Result<()> {
    let known = revisions.get(rel).cloned().unwrap_or_default();
    let merged = match target.last_seen(rel, &known) {
        Some(base) => merge(target, &base, ours, &theirs.text)?,
        None => None,
    };
    let file = inside(&target.dir, rel)?;
    // Another session saved the file meanwhile: its text is the change to
    // combine, in this round's second push or the next round.
    if !holds(&file, Some(ours))? {
        return Ok(());
    }
    match merged {
        Some(text) => {
            if !replace(target, rel, Some(ours), &text, lines)? {
                return Ok(());
            }
            lines.push(format!(
                "ag: {} memory file {rel} changed on the server too; merged both",
                target.name()
            ));
        }
        None => {
            set_aside(target, rel, ours)?;
            if !replace(target, rel, Some(ours), &theirs.text, lines)? {
                return Ok(());
            }
        }
    }
    target.saw(revisions, rel, &theirs.text)
}

// Both changes in one text, or none when they touch the same place.
fn merge(target: &Target, base: &str, ours: &str, theirs: &str) -> Result<Option<String>> {
    let dir = target
        .seen
        .join(format!(".merge-{}", crate::fs_util::unique_tag()));
    std::fs::create_dir_all(&dir).map_err(|e| Error::io(&dir, e))?;
    let paths = ["ours", "base", "theirs"].map(|name| dir.join(name));
    let result = (|| {
        for (path, text) in paths.iter().zip([ours, base, theirs]) {
            std::fs::write(path, text).map_err(|e| Error::io(path, e))?;
        }
        let labels = ["ours", "base", "theirs"];
        crate::git::merge_file(&dir, &paths[0], &paths[1], &paths[2], labels, false)
    })();
    let _ = std::fs::remove_dir_all(&dir);
    let (text, clean) = result?;
    Ok(clean.then(|| String::from_utf8(text).ok()).flatten())
}

// Keeps a text that lost its place, in a folder that no round sends. The name
// holds the text's revision, so the same text waits once.
fn set_aside(target: &Target, rel: &str, text: &str) -> Result<()> {
    let stem = rel.strip_suffix(".md").unwrap_or(rel);
    let kept = format!("{stem}.{}.md", &revision(text)[..12]);
    write_file(&inside(&target.conflicts, &kept)?, text)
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

// Whether a file still has the text it was read with, or still is not there.
fn holds(file: &Path, was: Option<&str>) -> Result<bool> {
    match std::fs::read(file) {
        Ok(now) => Ok(was.is_some_and(|was| was.as_bytes() == now)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(was.is_none()),
        Err(e) => Err(Error::io(file, e)),
    }
}

// Runs a test's step right before the last operation on a memory file.
#[cfg(test)]
thread_local! {
    static LAST_STEP: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

fn before_last_step() {
    #[cfg(test)]
    if let Some(step) = LAST_STEP.take() {
        step();
    }
}

// Puts a text in a memory file's place while the file holds the text the new
// one was made from, and says whether it did. The last step swaps the two
// files, so what the file held then is never lost: when another session saved
// it after the last look, its text waits. Where files cannot be swapped,
// nothing changes.
fn replace(
    target: &Target,
    rel: &str,
    was: Option<&str>,
    text: &str,
    lines: &mut Vec<String>,
) -> Result<bool> {
    let file = inside(&target.dir, rel)?;
    if !holds(&file, was)? {
        return Ok(false);
    }
    let Some(was) = was else {
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
        }
        before_last_step();
        return match crate::fs_util::create_atomic(&file, text.as_bytes()) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(Error::io(&file, e)),
        };
    };
    let mode = match std::fs::metadata(&file) {
        Ok(m) => m.permissions().mode() & 0o777,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(Error::io(&file, e)),
    };
    let moved = beside(target, rel, was)?;
    crate::fs_util::write_atomic(&moved, text.as_bytes(), Some(mode), true)?;
    before_last_step();
    if let Err(e) = crate::fs_util::swap(&moved, &file) {
        // Not swapped, so this still is the text written above.
        let _ = std::fs::remove_file(&moved);
        if e.kind() != std::io::ErrorKind::NotFound {
            lines.push(format!(
                "ag: {} memory file {rel} was not replaced, because this folder cannot swap two files: {e}",
                target.name()
            ));
        }
        return Ok(false);
    }
    left_as(target, rel, &moved, lines);
    Ok(true)
}

// A place of its own among the waiting texts for a file that leaves the cache.
// The name says when it left and the revision it had, so a crash loses
// nothing: a later round removes the file, or names it when its text differs.
fn beside(target: &Target, rel: &str, was: &str) -> Result<PathBuf> {
    let stem = rel.strip_suffix(".md").unwrap_or(rel);
    let name = format!(
        "{stem}{LEFT}{}-{}-{}.md",
        now(),
        crate::fs_util::unique_tag(),
        revision(was)
    );
    let moved = inside(&target.conflicts, &name)?;
    if let Some(parent) = moved.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
    }
    Ok(moved)
}

const LEFT: &str = ".moved-";
// How long a file that left the cache is kept: another session can still have
// it open, and write to it after the sync.
const LEFT_KEPT: u64 = 3600;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

struct Left {
    at: u64,
    revision: String,
}

impl Left {
    fn unchanged(&self, file: &Path) -> bool {
        !is_link(file) && std::fs::read_to_string(file).is_ok_and(|t| revision(&t) == self.revision)
    }
}

// When a file left the cache and as what, from the name `beside` gave it.
fn left_cache(file: &Path) -> Option<Left> {
    let name = file.file_name()?.to_str()?.strip_suffix(".md")?;
    let (_, left) = name.rsplit_once(LEFT)?;
    Some(Left {
        at: left.split_once('-')?.0.parse().ok()?,
        revision: left.rsplit_once('-')?.1.to_string(),
    })
}

// Removes the files that left the cache long enough ago and did not change
// since. One that changed waits with the other texts.
fn sweep_left(target: &Target, now: u64) {
    for rel in super::walk(&target.conflicts, &[]).unwrap_or_default() {
        let file = target.conflicts.join(rel);
        if left_cache(&file)
            .is_some_and(|left| now.saturating_sub(left.at) > LEFT_KEPT && left.unchanged(&file))
        {
            let _ = std::fs::remove_file(&file);
        }
    }
}

// Whether a file that left the cache had the text it left for. If not, another
// session saved it after the last look, and a line names it.
fn left_as(target: &Target, rel: &str, moved: &Path, lines: &mut Vec<String>) -> bool {
    if left_cache(moved).is_some_and(|left| left.unchanged(moved)) {
        return true;
    }
    lines.push(format!(
        "ag: {} memory file {rel}: another session saved it during the sync, and its text waits in {}",
        target.name(),
        moved.display()
    ));
    false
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
                if replace(target, rel, None, &theirs.text, lines)? {
                    target.saw(revisions, rel, &theirs.text)?;
                }
            }
            Some(ours) => {
                let held = revision(&ours);
                if held == theirs.revision {
                    target.saw(revisions, rel, &ours)?;
                } else if known.as_deref() == Some(theirs.revision.as_str()) {
                    // Only this machine changed it, and the server did not
                    // take the change: it stays here as it is.
                } else if known.as_deref() == Some(held.as_str()) {
                    if replace(target, rel, Some(&ours), &theirs.text, lines)? {
                        target.saw(revisions, rel, &theirs.text)?;
                    }
                } else {
                    combine(target, rel, &ours, theirs, revisions, lines)?;
                }
            }
        }
    }
    drop_deleted(target, &listed, revisions, lines)
}

// Takes the memory files that were deleted on the server out of the cache, when
// they still are as the server last held them. Their last texts stay with the
// texts last seen. A file the server only left out of its answer stays, and an
// answer with none at all, as from a new server, takes nothing away.
fn drop_deleted(
    target: &Target,
    listed: &MemoryFiles,
    revisions: &mut Revisions,
    lines: &mut Vec<String>,
) -> Result<()> {
    let start = format!("{}/", target.prefix);
    let sent_any = listed.files.iter().any(|f| f.path.starts_with(&start));
    let skipped = listed.skipped.iter().filter_map(|s| s.split(": ").next());
    let there: BTreeSet<&str> = listed
        .files
        .iter()
        .map(|f| f.path.as_str())
        .chain(skipped)
        .filter_map(|path| path.strip_prefix(&start))
        .collect();
    let mut gone = Vec::new();
    for rel in local_files(target)? {
        let Some(known) = revisions.get(&rel) else {
            continue;
        };
        let file = inside(&target.dir, &rel)?;
        if there.contains(rel.as_str()) {
            continue;
        }
        if let Some(text) = target.last_seen(&rel, known)
            && holds(&file, Some(&text))?
        {
            gone.push((rel, file, text));
        }
    }
    if gone.is_empty() {
        return Ok(());
    }
    if !sent_any {
        lines.push(format!(
            "ag: {} memory: the server sent none of this project's or machine's memory files, so the {} here stay",
            target.name(),
            gone.len()
        ));
        return Ok(());
    }
    let mut named = Vec::new();
    for (rel, file, text) in &gone {
        let moved = beside(target, rel, text)?;
        before_last_step();
        match std::fs::rename(file, &moved) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(Error::io(file, e)),
        }
        revisions.remove(rel);
        if left_as(target, rel, &moved, lines) {
            named.push(rel.as_str());
        }
    }
    if named.is_empty() {
        return Ok(());
    }
    lines.push(format!(
        "ag: {} memory: {} memory file(s) deleted on the server left this machine: {}. Their last texts are in {}",
        target.name(),
        named.len(),
        first_few(&named),
        target.seen.display()
    ));
    Ok(())
}

// The first few names, and how many more there are.
fn first_few(names: &[&str]) -> String {
    const NAMED: usize = 5;
    let mut out = names[..names.len().min(NAMED)].join(", ");
    if names.len() > NAMED {
        out.push_str(&format!(", {} more", names.len() - NAMED));
    }
    out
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

    fn cache() -> (tempfile::TempDir, Target) {
        let tmp = tempfile::tempdir().unwrap();
        let at = |name: &str| tmp.path().join(name);
        let target = Target {
            agent: Agent::Claude,
            project: Some("app".to_string()),
            prefix: "claude".to_string(),
            dir: at("claude"),
            revisions: at(".claude.revisions.json"),
            seen: at(".claude.seen"),
            conflicts: at(".claude.conflicts"),
            one_way: false,
        };
        std::fs::create_dir_all(&target.dir).unwrap();
        (tmp, target)
    }

    // The texts that wait beside the cache, sorted.
    fn waiting_texts(target: &Target) -> Vec<String> {
        let mut texts: Vec<String> = waiting_files(target)
            .iter()
            .map(|f| std::fs::read_to_string(target.conflicts.join(f)).unwrap())
            .collect();
        texts.sort();
        texts
    }

    // Another session's save, after the last look at the file: into the same
    // file, or as a new file renamed into its place.
    fn save_at_the_last_step(file: &Path, text: &'static str, renamed: bool) {
        let file = file.to_path_buf();
        LAST_STEP.set(Some(Box::new(move || {
            if renamed {
                let other = file.with_extension("tmp");
                std::fs::write(&other, text).unwrap();
                std::fs::rename(&other, &file).unwrap();
            } else {
                std::fs::write(&file, text).unwrap();
            }
        })));
    }

    fn theirs(text: &str) -> MemoryFile {
        MemoryFile {
            path: "claude/plan.md".to_string(),
            revision: revision(text),
            text: text.to_string(),
        }
    }

    #[test]
    fn a_text_saved_meanwhile_is_not_replaced() {
        let (_tmp, target) = cache();
        let rel = "topics/plan.md";
        let file = target.dir.join(rel);
        let read = || std::fs::read_to_string(&file).unwrap();
        let mut lines = Vec::new();
        let mut put = |was, text| replace(&target, rel, was, text, &mut lines).unwrap();
        assert!(!put(Some("One.\n"), "Two.\n"));
        assert!(!file.exists());
        assert!(put(None, "One.\n"));
        assert!(!put(None, "Two.\n"));
        assert!(!put(Some("Zero.\n"), "Two.\n"));
        assert_eq!(read(), "One.\n");
        assert!(put(Some("One.\n"), "Two.\n"));
        assert_eq!(read(), "Two.\n");
        assert_eq!(
            std::fs::read_dir(file.parent().unwrap()).unwrap().count(),
            1
        );
        assert_eq!(waiting_texts(&target), [""; 0]);
        assert_eq!(lines, [""; 0]);
    }

    #[test]
    fn a_text_saved_at_the_last_step_of_a_replace_waits() {
        for renamed in [false, true] {
            let (_tmp, target) = cache();
            let file = target.dir.join("plan.md");
            std::fs::write(&file, "Ship Tuesday.\n").unwrap();
            save_at_the_last_step(&file, "Ship Sunday.\n", renamed);
            let (mut revisions, mut lines) = (Revisions::new(), Vec::new());
            combine(
                &target,
                "plan.md",
                "Ship Tuesday.\n",
                &theirs("Ship Monday.\n"),
                &mut revisions,
                &mut lines,
            )
            .unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "Ship Monday.\n");
            assert_eq!(
                waiting_texts(&target),
                ["Ship Sunday.\n", "Ship Tuesday.\n"]
            );
            assert!(lines[0].contains("another session saved"), "{lines:?}");
        }
    }

    #[test]
    fn a_text_saved_at_the_last_step_of_a_merge_waits() {
        let (_tmp, target) = cache();
        let file = target.dir.join("plan.md");
        let base = "Ship Friday.\n\nUse sqlite.\n\nAsk Ana.\n";
        let ours = base.replace("Ana", "Ben");
        std::fs::write(&file, &ours).unwrap();
        save_at_the_last_step(&file, "Ship Sunday.\n", false);
        let (mut revisions, mut lines) = (Revisions::new(), Vec::new());
        target.saw(&mut revisions, "plan.md", base).unwrap();
        let on_server = theirs(&base.replace("Friday", "Monday"));
        combine(
            &target,
            "plan.md",
            &ours,
            &on_server,
            &mut revisions,
            &mut lines,
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            ours.replace("Friday", "Monday")
        );
        assert_eq!(waiting_texts(&target), ["Ship Sunday.\n"]);
    }

    // An open file that another session still writes to after the sync.
    fn appender(file: &Path) -> std::fs::File {
        std::fs::OpenOptions::new().append(true).open(file).unwrap()
    }

    #[test]
    fn a_text_written_after_a_replace_through_an_open_file_waits() {
        use std::io::Write;
        let (_tmp, target) = cache();
        let file = target.dir.join("plan.md");
        std::fs::write(&file, "Ship Friday.\n").unwrap();
        let mut open = appender(&file);
        let was = Some("Ship Friday.\n");
        assert!(replace(&target, "plan.md", was, "Ship Monday.\n", &mut Vec::new()).unwrap());
        open.write_all(b"Tell Ana.\n").unwrap();
        drop(open);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "Ship Monday.\n");
        assert_eq!(waiting_texts(&target), ["Ship Friday.\nTell Ana.\n"]);
        assert!(waiting(&target).unwrap().contains("plan.moved-"));
        sweep_left(&target, now() + LEFT_KEPT + 60);
        assert_eq!(waiting_texts(&target), ["Ship Friday.\nTell Ana.\n"]);
    }

    #[test]
    fn a_text_written_after_a_delete_through_an_open_file_waits() {
        use std::io::Write;
        let (_tmp, target) = cache();
        let file = target.dir.join("plan.md");
        std::fs::write(&file, "Ship Friday.\n").unwrap();
        let (mut revisions, mut lines) = (Revisions::new(), Vec::new());
        target
            .saw(&mut revisions, "plan.md", "Ship Friday.\n")
            .unwrap();
        let mut listed = MemoryFiles::default();
        listed.files.push(MemoryFile {
            path: "claude/other.md".to_string(),
            ..theirs("Other.\n")
        });
        let mut open = appender(&file);
        drop_deleted(&target, &listed, &mut revisions, &mut lines).unwrap();
        open.write_all(b"Tell Ana.\n").unwrap();
        drop(open);
        assert!(!file.exists());
        assert_eq!(waiting_texts(&target), ["Ship Friday.\nTell Ana.\n"]);
    }

    #[test]
    fn a_replaced_file_that_nobody_changed_goes_at_a_later_round() {
        let (_tmp, target) = cache();
        std::fs::write(target.dir.join("plan.md"), "One.\n").unwrap();
        assert!(
            replace(
                &target,
                "plan.md",
                Some("One.\n"),
                "Two.\n",
                &mut Vec::new()
            )
            .unwrap()
        );
        let kept = || crate::memory::walk(&target.conflicts, &[]).unwrap().len();
        assert_eq!(waiting(&target), None);
        sweep_left(&target, now());
        assert_eq!(kept(), 1);
        sweep_left(&target, now() + LEFT_KEPT + 60);
        assert_eq!(kept(), 0);
    }

    #[test]
    fn a_text_saved_at_the_last_step_of_a_delete_waits() {
        for renamed in [false, true] {
            let (_tmp, target) = cache();
            let file = target.dir.join("plan.md");
            std::fs::write(&file, "Ship Friday.\n").unwrap();
            let (mut revisions, mut lines) = (Revisions::new(), Vec::new());
            target
                .saw(&mut revisions, "plan.md", "Ship Friday.\n")
                .unwrap();
            let mut listed = MemoryFiles::default();
            listed.files.push(MemoryFile {
                path: "claude/other.md".to_string(),
                ..theirs("Other.\n")
            });
            save_at_the_last_step(&file, "Ship Sunday.\n", renamed);
            drop_deleted(&target, &listed, &mut revisions, &mut lines).unwrap();
            assert!(!file.exists());
            assert_eq!(waiting_texts(&target), ["Ship Sunday.\n"]);
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert!(lines[0].contains("another session saved"), "{lines:?}");
            assert!(revisions.is_empty());
        }
    }

    #[test]
    fn a_file_made_at_the_last_step_stays() {
        let (_tmp, target) = cache();
        let file = target.dir.join("plan.md");
        save_at_the_last_step(&file, "Ship Sunday.\n", false);
        let mut lines = Vec::new();
        assert!(!replace(&target, "plan.md", None, "Ship Monday.\n", &mut lines).unwrap());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "Ship Sunday.\n");
    }

    #[test]
    fn nothing_is_replaced_where_the_old_text_cannot_be_kept() {
        let (_tmp, target) = cache();
        let file = target.dir.join("plan.md");
        std::fs::write(&file, "One.\n").unwrap();
        std::fs::write(&target.conflicts, "in the way").unwrap();
        let mut lines = Vec::new();
        assert!(replace(&target, "plan.md", Some("One.\n"), "Two.\n", &mut lines).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "One.\n");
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
