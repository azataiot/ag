use crate::docs::check_part;
use crate::{Error, Home, Result};
use std::path::{Path, PathBuf};

pub mod files;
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

// The checkout whose path names Claude's memory folder: Claude keeps one for
// each repository, so its worktrees and subfolders use the main checkout's.
fn claude_checkout(checkout: &Path) -> PathBuf {
    let args = [
        "rev-parse",
        "--path-format=absolute",
        "--show-toplevel",
        "--git-common-dir",
    ];
    let Ok(dirs) = crate::git::run(checkout, &args) else {
        return checkout.to_path_buf();
    };
    let mut dirs = dirs.lines().map(Path::new);
    let (Some(top), Some(common)) = (dirs.next(), dirs.next()) else {
        return checkout.to_path_buf();
    };
    // The git folder of a submodule or a bare repository is in no checkout.
    let main = match common.parent() {
        Some(parent) if common.ends_with(".git") => parent,
        _ => top,
    };
    // git prints the real path: a checkout reached through a link keeps the
    // path it was reached by.
    if checkout.canonicalize().is_ok_and(|real| real == main) {
        return checkout.to_path_buf();
    }
    main.to_path_buf()
}

// The agent's own folder on this machine. Claude needs the checkout it runs in.
pub fn native(agent: Agent, checkout: Option<&Path>) -> Result<PathBuf> {
    native_in(agent, checkout, &user_home()?)
}

// The same under the home folder `home`.
pub fn native_in(agent: Agent, checkout: Option<&Path>, home: &Path) -> Result<PathBuf> {
    let base = agent.config_dir(home);
    Ok(match agent {
        Agent::Claude => {
            let checkout =
                checkout.ok_or_else(|| Error::new("claude memory needs a repo with ag.toml"))?;
            base.join("projects")
                .join(claude_slug(&claude_checkout(checkout)))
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

// Each link in Claude's folders that leads to `target`, whichever checkout it
// is for.
fn claude_links_to(target: &Path, user_home: &Path) -> Result<Vec<PathBuf>> {
    let base = Agent::Claude.config_dir(user_home).join("projects");
    let entries = match std::fs::read_dir(&base) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(Error::io(&base, e)),
    };
    let mut links = Vec::new();
    for entry in entries {
        let link = entry
            .map_err(|e| Error::io(&base, e))?
            .path()
            .join("memory");
        if matches!(link_state(&link, target), LinkState::Linked) {
            links.push(link);
        }
    }
    links.sort();
    Ok(links)
}

// Points a link at another folder in one step, so that no session finds the
// place empty.
fn point_link(link: &Path, target: &Path) -> Result<()> {
    let staged = link.with_file_name(format!(".memory-{}", crate::fs_util::unique_tag()));
    std::os::unix::fs::symlink(target, &staged).map_err(|e| Error::io(&staged, e))?;
    std::fs::rename(&staged, link).map_err(|e| {
        let _ = std::fs::remove_file(&staged);
        Error::io(link, e)
    })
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

// A nested .gitignore or .gitattributes is no memory file, and would change how
// a clone of the cache treats the memory files.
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
        "{} are no memory files, and would change what git tracks. Remove them first",
        rules.join(", ")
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

// Moves the agent's folder into `target`, this machine's cache of the
// server's memory files, and links it back.
pub(crate) fn link_folder(
    agent: Agent,
    native: &Path,
    target: &Path,
    adopt_link: bool,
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

// Codex keeps its memory folder as its own git repository, so a3t copies
// its markdown one way instead of linking the folder. These folders are
// never copied.
const COPY_SKIP: [&str; 4] = [".git", ".codex-baseline", "skills", "extensions"];

fn copy_key() -> &'static str {
    "memory_copy"
}

fn config_table(home: &Home) -> Result<toml::Table> {
    let text = std::fs::read_to_string(home.config_file())?;
    text.parse::<toml::Table>()
        .map_err(|e| Error::new(format!("{}: {e}", home.config_file().display())))
}

// An old store's config.toml that registered the agent's copy: such an
// agent takes part on the server too.
pub fn copy_registered(home: &Home, agent: Agent) -> bool {
    config_table(home).ok().is_some_and(|t| {
        t.get(copy_key())
            .and_then(|v| v.as_array())
            .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(agent.name())))
    })
}
