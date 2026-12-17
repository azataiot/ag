use crate::docs::check_part;
use crate::{Error, Home, Result, git};
use std::path::{Path, PathBuf};

pub mod served;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Agent {
    Claude,
    Codex,
    Grok,
}

impl Agent {
    pub fn parse(name: &str) -> Result<Agent> {
        match name {
            "claude" => Ok(Agent::Claude),
            "codex" => Ok(Agent::Codex),
            "grok" => Ok(Agent::Grok),
            _ => Err(Error::new(format!(
                "unknown agent {name:?}: use claude, codex or grok"
            ))),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Grok => "grok",
        }
    }
    fn config_dir(self, user_home: &Path) -> PathBuf {
        let agent = match self {
            Agent::Claude => crate::hooks_install::Agent::Claude,
            Agent::Codex => crate::hooks_install::Agent::Codex,
            Agent::Grok => crate::hooks_install::Agent::Grok,
        };
        agent.config_dir(user_home)
    }
}

pub use crate::home::user_home;

// Claude names a project folder after the checkout path, with every `/` and
// `.` turned into `-`.
pub fn claude_slug(checkout: &Path) -> String {
    checkout.display().to_string().replace(['/', '.'], "-")
}

// The agent's own folder on this machine. Claude needs the checkout it runs in.
pub fn native(agent: Agent, checkout: Option<&Path>) -> Result<PathBuf> {
    let home = user_home()?;
    let base = agent.config_dir(&home);
    Ok(match agent {
        Agent::Claude => {
            let checkout =
                checkout.ok_or_else(|| Error::new("claude memory needs a repo with az.toml"))?;
            base.join("projects")
                .join(claude_slug(checkout))
                .join("memory")
        }
        Agent::Codex => base.join("memories"),
        Agent::Grok => base.join("memory-v2"),
    })
}

pub fn store_dir(
    home: &Home,
    agent: Agent,
    project: Option<&str>,
    machine: &str,
) -> Result<PathBuf> {
    match agent {
        Agent::Claude => {
            let project = project.ok_or_else(|| Error::new("claude memory needs a project"))?;
            check_part(project)?;
            Ok(home.project(project).join("memory/claude"))
        }
        _ => {
            check_part(machine)?;
            Ok(home.root.join("memory").join(agent.name()).join(machine))
        }
    }
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

pub enum LinkState {
    Missing,
    Linked,
    LinkedElsewhere(PathBuf),
    RealFolder,
}

// A relative link and the absolute target name one folder: compare the
// resolved paths, so adoption never copies a folder onto itself.
fn same_dir(native: &Path, link: &Path, target: &Path) -> bool {
    let resolved = match native.parent() {
        Some(parent) if link.is_relative() => parent.join(link),
        _ => link.to_path_buf(),
    };
    match (resolved.canonicalize(), target.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

pub fn link_state(native: &Path, target: &Path) -> LinkState {
    match std::fs::read_link(native) {
        Ok(t) if t == target || same_dir(native, &t, target) => LinkState::Linked,
        Ok(t) => LinkState::LinkedElsewhere(t),
        Err(_) if native.is_dir() => LinkState::RealFolder,
        Err(_) => LinkState::Missing,
    }
}

// Every regular file under `dir`, relative to it. `skip` names top-level or
// nested folder names that are left out.
pub fn walk(dir: &Path, skip: &[&str]) -> Result<Vec<PathBuf>> {
    fn go(base: &Path, dir: &Path, skip: &[&str], out: &mut Vec<PathBuf>) -> Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let name = entry.file_name();
            if skip.iter().any(|s| name == *s) {
                continue;
            }
            let path = entry.path();
            if kind.is_symlink() {
                return Err(Error::new(format!(
                    "{} is a symlink, which ag does not copy",
                    path.display()
                )));
            } else if kind.is_dir() {
                go(base, &path, skip, out)?;
            } else if kind.is_file() {
                out.push(path.strip_prefix(base).unwrap_or(&path).to_path_buf());
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    if dir.is_dir() {
        go(dir, dir, skip, &mut out)?;
    }
    out.sort();
    Ok(out)
}

// Credential-shaped text in markdown files. Only file and line numbers are
// reported, never the text.
pub fn screen(dir: &Path, files: &[PathBuf]) -> Result<Vec<String>> {
    let mut hits = Vec::new();
    for rel in files.iter().filter(|f| is_markdown(f)) {
        let bytes = std::fs::read(dir.join(rel))?;
        let text = String::from_utf8_lossy(&bytes);
        for n in crate::screen::lines(&text) {
            hits.push(format!("{}:{n}", rel.display()));
        }
    }
    Ok(hits)
}

pub fn is_markdown(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

fn refuse_hits(hits: Vec<String>) -> Result<()> {
    if hits.is_empty() {
        return Ok(());
    }
    Err(Error::new(format!(
        "credential-shaped text found, so nothing was copied. Remove it, then run again: {}",
        hits.join(", ")
    )))
}

// A nested .gitignore would override the store's markdown-only rule.
fn refuse_git_rules(files: &[PathBuf]) -> Result<()> {
    let rules: Vec<String> = files
        .iter()
        .filter(|f| {
            f.file_name()
                .is_some_and(|n| n == ".gitignore" || n == ".gitattributes")
        })
        .map(|f| f.display().to_string())
        .collect();
    if rules.is_empty() {
        return Ok(());
    }
    Err(Error::new(format!(
        "{} would change what the store's git tracks. Remove them first",
        rules.join(", ")
    )))
}

// Linked memory is written by the agent at any time, so every sync screens it
// again before the store is committed.
pub fn screen_linked(home: &Home) -> Result<()> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(home.root.join("memory/grok"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    for project in crate::docs::projects(home)? {
        dirs.push(home.project(&project).join("memory/claude"));
    }
    let mut hits = Vec::new();
    for dir in dirs.iter().filter(|d| d.is_dir() && !is_link(d)) {
        let files = walk(dir, &[])?;
        refuse_git_rules(&files)?;
        let rel = dir.strip_prefix(&home.root).unwrap_or(dir);
        hits.extend(
            screen(dir, &files)?
                .into_iter()
                .map(|h| format!("{}/{h}", rel.display())),
        );
    }
    if hits.is_empty() {
        return Ok(());
    }
    Err(Error::new(format!(
        "credential-shaped text in agent memory, so nothing was synced. Remove it, then sync again: {}",
        hits.join(", ")
    )))
}

// A process with a file open in the folder could write while a3t moves it.
#[cfg(target_os = "linux")]
fn refuse_open_files(dir: &Path) -> Result<()> {
    let target = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let mut names = Vec::new();
    let entries = std::fs::read_dir("/proc")
        .map_err(|e| Error::new(format!("cannot read /proc to check for open files: {e}")))?;
    for entry in entries.flatten() {
        let pid_str = entry.file_name();
        if !pid_str
            .to_string_lossy()
            .bytes()
            .all(|b| b.is_ascii_digit())
        {
            continue;
        }
        let proc_dir = entry.path();
        let Ok(fds) = std::fs::read_dir(proc_dir.join("fd")) else {
            continue;
        };
        let holds = fds
            .flatten()
            .any(|fd| std::fs::read_link(fd.path()).is_ok_and(|link| link.starts_with(&target)));
        if holds {
            let comm = std::fs::read_to_string(proc_dir.join("comm"))
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| pid_str.to_string_lossy().into_owned());
            if !names.contains(&comm) {
                names.push(comm);
            }
        }
    }
    if !names.is_empty() {
        return Err(Error::new(format!(
            "{} has files open by {}: stop that agent, then run again",
            dir.display(),
            names.join(", ")
        )));
    }
    Ok(())
}

// A process with a file open in the folder could write while a3t moves it.
#[cfg(not(target_os = "linux"))]
fn refuse_open_files(dir: &Path) -> Result<()> {
    let out = std::process::Command::new("lsof")
        .arg("+D")
        .arg(dir)
        .output()
        .map_err(|e| Error::new(format!("lsof is needed to check for open files: {e}")))?;
    if !out.stdout.is_empty() {
        let names: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .skip(1)
            .filter_map(|l| l.split_whitespace().next().map(str::to_string))
            .collect();
        return Err(Error::new(format!(
            "{} has files open by {}: stop that agent, then run again",
            dir.display(),
            names.join(", ")
        )));
    }
    Ok(())
}

// Copies every file of `source` that the target lacks. A file the target
// already holds with other bytes stops everything before the first write.
fn copy_into(source: &Path, files: &[PathBuf], target: &Path) -> Result<()> {
    let clashes: Vec<String> = files
        .iter()
        .filter(|rel| {
            let dest = target.join(rel);
            dest.exists() && std::fs::read(&dest).ok() != std::fs::read(source.join(rel)).ok()
        })
        .map(|rel| rel.display().to_string())
        .collect();
    if !clashes.is_empty() {
        return Err(Error::new(format!(
            "{} already holds other versions of {}: merge them by hand first",
            target.display(),
            clashes.join(", ")
        )));
    }
    for rel in files {
        let dest = target.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(source.join(rel), dest)?;
    }
    Ok(())
}

pub fn ensure_ignores(home: &Home) -> Result<()> {
    crate::ignore::ensure_lines(
        &home.root.join(".gitignore"),
        &crate::home::STORE_IGNORES,
        true,
    )?;
    Ok(())
}

// Every path git would add under `dir` must be markdown.
fn check_only_markdown(home: &Home, dir: &Path) -> Result<()> {
    let rel = dir.strip_prefix(&home.root).unwrap_or(dir);
    let rel = rel.display().to_string();
    let listed = git::run(&home.root, &["add", "--dry-run", "--", &rel])?;
    let bad: Vec<&str> = listed
        .lines()
        .filter_map(|l| l.strip_prefix("add '").and_then(|l| l.strip_suffix('\'')))
        .filter(|p| !p.ends_with(".md"))
        .collect();
    if !bad.is_empty() {
        return Err(Error::new(format!(
            "these files would enter git, and only markdown may: {}",
            bad.join(", ")
        )));
    }
    Ok(())
}

pub fn link(
    home: &Home,
    agent: Agent,
    checkout: Option<&Path>,
    project: Option<&str>,
    adopt_link: bool,
) -> Result<String> {
    if agent == Agent::Codex {
        return link_copy(home, agent);
    }
    let machine = home.settings()?.machine;
    let native = native(agent, checkout)?;
    let target = store_dir(home, agent, project, &machine)?;
    ensure_ignores(home)?;
    link_folder(agent, &native, &target, adopt_link, &|target| {
        check_only_markdown(home, target)
    })
}

// Moves the agent's folder into `target` and links it back. `check` looks
// at the filled target before the agent's folder is moved: a store checks
// that git would take only markdown from it, and a machine that keeps its
// memory on an ag server checks nothing more.
pub(crate) fn link_folder(
    agent: Agent,
    native: &Path,
    target: &Path,
    adopt_link: bool,
    check: &dyn Fn(&Path) -> Result<()>,
) -> Result<String> {
    let native = native.to_path_buf();
    let target = target.to_path_buf();
    let source = match link_state(&native, &target) {
        LinkState::Linked => {
            return Ok(format!(
                "{} memory: already linked to {}",
                agent.name(),
                target.display()
            ));
        }
        LinkState::LinkedElsewhere(other) if !adopt_link => {
            return Err(Error::new(format!(
                "{} links to {}. Pass --adopt-link to copy its files into {} and link here",
                native.display(),
                other.display(),
                target.display()
            )));
        }
        LinkState::LinkedElsewhere(other) => Some(match native.parent() {
            Some(parent) if other.is_relative() => parent.join(other),
            _ => other,
        }),
        LinkState::RealFolder => Some(native.clone()),
        LinkState::Missing => None,
    };
    if let Some(source) = &source {
        refuse_open_files(source)?;
        let files = walk(source, &[])?;
        refuse_git_rules(&files)?;
        refuse_hits(screen(source, &files)?)?;
        copy_into(source, &files, &target)?;
    }
    std::fs::create_dir_all(&target)?;
    check(&target)?;
    if source.is_some() {
        let backup = native.with_file_name(format!(
            "{}.a3t-backup-{}",
            native
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("memory"),
            crate::secrets::stamp::now().replace(['.', ':'], "")
        ));
        std::fs::rename(&native, &backup)?;
    } else if let Some(parent) = native.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::os::unix::fs::symlink(&target, &native)?;
    Ok(format!(
        "{} memory: {} -> {}",
        agent.name(),
        native.display(),
        target.display()
    ))
}

pub struct Folder {
    pub label: String,
    pub path: PathBuf,
    pub markdown: usize,
}

pub fn folders(home: &Home) -> Result<Vec<Folder>> {
    let mut out = Vec::new();
    let user = home.root.join("memory");
    for agent in ["codex", "grok"] {
        let dir = user.join(agent);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && !is_link(&path) {
                let machine = entry.file_name().to_string_lossy().to_string();
                out.push(folder(format!("{agent}/{machine}"), path)?);
            }
        }
    }
    for project in crate::docs::projects(home)? {
        let path = home.project(&project).join("memory/claude");
        if path.is_dir() && !is_link(&path) {
            out.push(folder(format!("claude in {project}"), path)?);
        }
    }
    out.sort_by(|a, b| a.label.cmp(&b.label));
    Ok(out)
}

fn folder(label: String, path: PathBuf) -> Result<Folder> {
    let markdown = walk(&path, &[])?.iter().filter(|f| is_markdown(f)).count();
    Ok(Folder {
        label,
        path,
        markdown,
    })
}

// The markdown an agent wrote, for another agent to read. For Grok,
// `project` keeps only the workspaces named after it.
pub fn show(
    home: &Home,
    agent: Agent,
    project: Option<&str>,
    machine: Option<&str>,
) -> Result<String> {
    let this = home.settings()?.machine;
    let dir = store_dir(home, agent, project, machine.unwrap_or(&this))?;
    if !dir.is_dir() || is_link(&dir) {
        return Err(Error::new(format!(
            "no {} memory at {}",
            agent.name(),
            dir.display()
        )));
    }
    let files = walk(&dir, &[])?;
    let prefix = match (agent, project) {
        (Agent::Grok, Some(p)) => {
            check_part(p)?;
            Some(format!("workspaces/{p}-"))
        }
        _ => None,
    };
    let mut out = String::new();
    for rel in files.iter().filter(|f| is_markdown(f)) {
        let shown = rel.display().to_string();
        if prefix
            .as_ref()
            .is_some_and(|p| !shown.starts_with(p.as_str()))
        {
            continue;
        }
        out.push_str(&format!("== {shown} ==\n"));
        out.push_str(&std::fs::read_to_string(dir.join(rel)).unwrap_or_default());
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    Ok(out)
}

// Codex keeps its memory folder as its own git repository, which the store
// would record as a submodule. So a3t copies its markdown one way instead of
// linking the folder. These folders are never copied.
const COPY_SKIP: [&str; 4] = [".git", ".codex-baseline", "skills", "extensions"];

fn copy_key() -> &'static str {
    "memory_copy"
}

fn copy_source_key() -> &'static str {
    "memory_copy_source"
}

fn config_table(home: &Home) -> Result<toml::Table> {
    let text = std::fs::read_to_string(home.config_file())?;
    text.parse::<toml::Table>()
        .map_err(|e| Error::new(format!("{}: {e}", home.config_file().display())))
}

pub fn copy_registered(home: &Home, agent: Agent) -> bool {
    config_table(home).ok().is_some_and(|t| {
        t.get(copy_key())
            .and_then(|v| v.as_array())
            .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(agent.name())))
    })
}

fn registered_copy_source(home: &Home, agent: Agent) -> Option<PathBuf> {
    config_table(home)
        .ok()?
        .get(copy_source_key())?
        .as_table()?
        .get(agent.name())?
        .as_str()
        .map(PathBuf::from)
}

fn register_copy(home: &Home, agent: Agent, source: &Path) -> Result<()> {
    let mut table = config_table(home)?;
    let list = table
        .entry(copy_key())
        .or_insert_with(|| toml::Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| Error::new(format!("{} must be a list", copy_key())))?;
    if !list.iter().any(|v| v.as_str() == Some(agent.name())) {
        list.push(toml::Value::String(agent.name().to_string()));
    }
    let sources = table
        .entry(copy_source_key())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut()
        .ok_or_else(|| Error::new(format!("{} must be a table", copy_source_key())))?;
    sources.insert(
        agent.name().to_string(),
        toml::Value::String(source.display().to_string()),
    );
    let text = toml::to_string(&table).map_err(|e| Error::new(e.to_string()))?;
    crate::fs_util::write_atomic(&home.config_file(), text.as_bytes(), None, true)?;
    Ok(())
}

pub enum Copy {
    Done(String),
    Skipped(String),
}

fn stats(dir: &Path, files: &[PathBuf]) -> Vec<Option<(u64, std::time::SystemTime)>> {
    files
        .iter()
        .map(|f| {
            std::fs::metadata(dir.join(f))
                .ok()
                .and_then(|m| Some((m.len(), m.modified().ok()?)))
        })
        .collect()
}

// Stages the agent's markdown outside the store, checks it, then makes the
// store copy equal to it, deletions included. This machine is the only writer
// of its own copy. A round that looks wrong is skipped and the copy is kept.
pub fn copy_one(home: &Home, agent: Agent) -> Result<Copy> {
    copy_one_inner(home, agent, false)
}

fn copy_one_inner(home: &Home, agent: Agent, allow_source_switch: bool) -> Result<Copy> {
    let machine = home.settings()?.machine;
    let source = native(agent, None)?;
    let target = store_dir(home, agent, None, &machine)?;
    let leftover = std::fs::read_dir(&home.root)?
        .flatten()
        .any(|e| e.file_name().to_string_lossy().starts_with(".a3t-old-"));
    if leftover {
        return Ok(Copy::Skipped(format!(
            "an earlier copy stopped halfway and left a .a3t-old-* folder in {}. Put it back as the store copy or remove it, then sync",
            home.root.display()
        )));
    }
    if !allow_source_switch {
        if let Some(recorded) = registered_copy_source(home, agent) {
            if recorded != source {
                return Ok(Copy::Skipped(format!(
                    "{} differs from the registered source {}. Run `ag memory link {}` to switch sources. The store copy is kept",
                    source.display(),
                    recorded.display(),
                    agent.name()
                )));
            }
        } else if agent == Agent::Codex {
            let default_source = user_home()?.join(".codex/memories");
            if source != default_source && target.exists() {
                return Ok(Copy::Skipped(format!(
                    "{} differs from the earlier default source {}. Run `ag memory link codex` to switch sources. The store copy is kept",
                    source.display(),
                    default_source.display()
                )));
            }
        }
    }
    if is_link(&source) || !source.join("MEMORY.md").is_file() {
        return Ok(Copy::Skipped(format!(
            "{} has no MEMORY.md, so the folder may have moved or been emptied. The store copy is kept",
            source.display()
        )));
    }
    let files: Vec<PathBuf> = walk(&source, &COPY_SKIP)?
        .into_iter()
        .filter(|f| is_markdown(f))
        .collect();
    let held: Vec<PathBuf> = walk(&target, &[])?
        .into_iter()
        .filter(|f| is_markdown(f))
        .collect();
    if held.len() >= 2 && files.len() * 2 < held.len() {
        return Ok(Copy::Skipped(format!(
            "{} holds {} notes and the store copy {}. Check the folder: to accept the loss, move the store copy away, then sync",
            source.display(),
            files.len(),
            held.len()
        )));
    }
    let tag = crate::fs_util::unique_tag();
    let staging = home.root.join(format!(".a3t-staging-{tag}"));
    let old = home.root.join(format!(".a3t-old-{tag}"));
    let result = stage_and_swap(&source, &files, &staging, &target, &old);
    let _ = std::fs::remove_dir_all(&staging);
    result
}

// The staged copy replaces the store copy in one rename, so a failed round
// leaves the old copy whole. Staging sits at the store root, which sync never
// commits.
fn stage_and_swap(
    source: &Path,
    files: &[PathBuf],
    staging: &Path,
    target: &Path,
    old: &Path,
) -> Result<Copy> {
    let before = stats(source, files);
    std::fs::create_dir_all(staging)?;
    for rel in files {
        let dest = staging.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(source.join(rel), dest)?;
    }
    let after: Vec<PathBuf> = walk(source, &COPY_SKIP)?
        .into_iter()
        .filter(|f| is_markdown(f))
        .collect();
    if stats(source, files) != before || after != files {
        return Ok(Copy::Skipped(
            "the agent was writing during the copy. The next sync tries again".to_string(),
        ));
    }
    let hits = screen(staging, files)?;
    if !hits.is_empty() {
        return Ok(Copy::Skipped(format!(
            "credential-shaped text at {}. Remove it, the next sync copies again",
            hits.join(", ")
        )));
    }
    let held: Vec<PathBuf> = walk(target, &[])?;
    let changed = files
        .iter()
        .filter(|rel| std::fs::read(staging.join(rel)).ok() != std::fs::read(target.join(rel)).ok())
        .count()
        + held.iter().filter(|rel| !files.contains(rel)).count();
    if changed == 0 {
        return Ok(Copy::Done("0 file(s) copied into the store".to_string()));
    }
    crate::fs_util::replace_dir_atomic(staging, target, old)?;
    Ok(Copy::Done(format!(
        "{changed} file(s) copied into the store"
    )))
}

pub fn copy_all(home: &Home) -> Result<Vec<String>> {
    let mut out = Vec::new();
    if copy_registered(home, Agent::Codex) {
        out.push(match copy_one(home, Agent::Codex) {
            Ok(Copy::Done(line)) => format!("codex memory: {line}"),
            Ok(Copy::Skipped(why)) => format!("codex memory: skipped, {why}"),
            Err(e) => format!("codex memory: skipped, {e}"),
        });
    }
    Ok(out)
}

pub fn link_copy(home: &Home, agent: Agent) -> Result<String> {
    ensure_ignores(home)?;
    let source = native(agent, None)?;
    match copy_one_inner(home, agent, true)? {
        Copy::Done(line) => {
            register_copy(home, agent, &source)?;
            Ok(format!(
                "{} memory: {line}. Every `ag sync` copies it again",
                agent.name()
            ))
        }
        Copy::Skipped(why) => Err(Error::new(format!("{} memory: {why}", agent.name()))),
    }
}

// Copies a machine's notes from the store into an empty agent folder, for a
// new Mac. The agent's own state, such as Codex's git baseline, is left to
// the agent, which builds it again.
pub fn restore(home: &Home, agent: Agent, machine: &str) -> Result<String> {
    if agent != Agent::Codex {
        return Err(Error::new(format!(
            "{} memory is a link into the store, so it needs no restore",
            agent.name()
        )));
    }
    let source = store_dir(home, agent, None, machine)?;
    let target = native(agent, None)?;
    if is_link(&target) {
        return Err(Error::new(format!(
            "{} is a symlink: restore writes only into a real folder",
            target.display()
        )));
    }
    let present: Vec<PathBuf> = walk(&target, &COPY_SKIP)?
        .into_iter()
        .filter(|f| is_markdown(f))
        .collect();
    if !present.is_empty() {
        return Err(Error::new(format!(
            "{} already holds {} note(s), so restore would mix two memories. Move them away first",
            target.display(),
            present.len()
        )));
    }
    if target.is_dir() {
        refuse_open_files(&target)?;
    }
    let files: Vec<PathBuf> = walk(&source, &[])?
        .into_iter()
        .filter(|f| is_markdown(f))
        .collect();
    copy_into(&source, &files, &target)?;
    Ok(format!(
        "{} memory: {} file(s) restored from {machine}",
        agent.name(),
        files.len()
    ))
}
