use crate::hooks_install::Agent;
use crate::ignore::{add_repo_exclude, remove_repo_exclude};
use crate::{Home, Result};
use std::path::{Path, PathBuf};

const AGENT_DIRS: [&str; 2] = [".claude/skills", ".agents/skills"];

// The skills of a folder: each folder in it that holds a SKILL.md.
pub fn names(dir: &Path) -> Vec<String> {
    skill_names(dir)
}

fn skill_names(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("SKILL.md").is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| crate::docs::check_part(n).is_ok())
        .collect();
    out.sort();
    out
}

pub fn list(home: &Home, project: &str) -> Vec<String> {
    let mut lines: Vec<String> = skill_names(&home.root.join("skills"))
        .into_iter()
        .map(|s| format!("hub: {s}"))
        .collect();
    lines.extend(
        skill_names(&home.project(project).join("skills"))
            .into_iter()
            .map(|s| format!("{project}: {s}")),
    );
    lines
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Linked,
    Present,
    Foreign,
    Real,
    Absent,
    Removed,
}

impl State {
    fn text(self) -> &'static str {
        match self {
            State::Linked => "linked",
            State::Present => "already linked",
            State::Foreign => "a link to elsewhere",
            State::Real => "a real folder",
            State::Absent => "absent",
            State::Removed => "removed, its skill is gone",
        }
    }
}

fn state(path: &Path, target: &Path) -> State {
    match std::fs::read_link(path) {
        Ok(t) if t == target => State::Present,
        Ok(_) => State::Foreign,
        Err(_) if std::fs::symlink_metadata(path).is_ok() => State::Real,
        Err(_) => State::Absent,
    }
}

// Links each wanted skill of `source` into `dir`. An entry that is not a
// link to the skill stays as it is. A link into `source` whose skill is gone,
// or is no longer wanted, goes away.
fn link_into(source: &Path, wanted: &[String], dir: &Path) -> Result<Vec<(String, State)>> {
    let mut out = Vec::new();
    for skill in wanted {
        let skill = skill.clone();
        let path = dir.join(&skill);
        let target = source.join(&skill);
        let mut found = state(&path, &target);
        if found == State::Absent {
            std::fs::create_dir_all(dir)?;
            // Another session can make the same link first.
            found = match std::os::unix::fs::symlink(&target, &path) {
                Ok(()) => State::Linked,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => state(&path, &target),
                Err(e) => return Err(e.into()),
            };
        }
        out.push((skill, found));
    }
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let Ok(t) = std::fs::read_link(&path) else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().to_string();
        let gone = matches!(t.try_exists(), Ok(false));
        let unwanted = t.parent() == Some(source) && !wanted.contains(&name);
        if t.starts_with(source) && (gone || unwanted) {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            }
            out.push((name, State::Removed));
        }
    }
    Ok(out)
}

fn report_line(base: &str, skill: &str, state: State) -> Option<String> {
    match state {
        State::Present | State::Absent => None,
        State::Foreign | State::Real => {
            Some(format!("{base}/{skill}: {}, left as it is", state.text()))
        }
        State::Linked | State::Removed => Some(format!("{base}/{skill}: {}", state.text())),
    }
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

// Links each project skill into the repo for every agent, keeps the links out
// of git through info/exclude, and removes only links that point into this
// project's skills folder after their skill is gone.
pub fn link(home: &Home, project: &str, repo: &Path) -> Result<Vec<String>> {
    let source = home.project(project).join("skills");
    let mut report = Vec::new();
    for base in AGENT_DIRS {
        let dir = repo.join(base);
        let parent = Path::new(base).parent().map(|p| repo.join(p));
        if [Some(dir.clone()), parent]
            .into_iter()
            .flatten()
            .any(|p| is_link(&p))
        {
            report.push(format!("{base}: a symlink, so no skill is linked there"));
            continue;
        }
        let own = skill_names(&source);
        let mut states = link_into(&source, &own, &dir)?;
        // Hub skills the project installs, unless it has its own by the
        // same name.
        let installed: Vec<String> = installed_hub(home, project)?
            .into_iter()
            .filter(|n| !own.contains(n))
            .collect();
        states.extend(link_into(&hub(home), &installed, &dir)?);
        for (skill, state) in states {
            let entry = format!("{base}/{skill}");
            match state {
                State::Linked | State::Present => add_repo_exclude(repo, &entry)?,
                State::Removed => remove_repo_exclude(repo, &entry)?,
                _ => {}
            }
            report.extend(report_line(base, &skill, state));
        }
    }
    if report.is_empty() {
        report.push("skills: nothing to change".to_string());
    }
    Ok(report)
}

// Claude reads only its own folder. Codex, agy, Grok and pi all read
// ~/.agents/skills, so one link there reaches the four of them. pi also
// reads its own folder, but a skill in both is a name clash it warns of.
pub fn global_dir(agent: Agent, user_home: &Path) -> PathBuf {
    match agent {
        Agent::Claude => agent.config_dir(user_home).join("skills"),
        Agent::Codex | Agent::Agy | Agent::Grok | Agent::Pi => user_home.join(".agents/skills"),
    }
}

fn installed(agent: Agent, user_home: &Path) -> bool {
    agent.config_dir(user_home).is_dir()
}

fn hub(home: &Home) -> PathBuf {
    home.root.join("skills")
}

// The hub skills a project installs that the hub has.
fn installed_hub(home: &Home, project: &str) -> Result<Vec<String>> {
    let listed =
        crate::hub::read_manifest(home, crate::docs::Scope::Project(project))?.unwrap_or_default();
    let have = skill_names(&hub(home));
    Ok(listed.into_iter().filter(|n| have.contains(n)).collect())
}

// Links each hub skill into the global skills folder of each chosen agent
// that is installed. A folder that two agents share is linked once. A folder
// that fails does not stop the others, and the error names each one.
pub fn install_global(home: &Home, agents: &[Agent], user_home: &Path) -> Result<Vec<String>> {
    let source = hub(home);
    let wanted = crate::hub::global_names(home)?;
    let mut report = Vec::new();
    let mut failed = Vec::new();
    let mut done: Vec<PathBuf> = Vec::new();
    for &agent in agents {
        let name = agent.name();
        if !installed(agent, user_home) {
            report.push(format!(
                "{name} skills: skipped, the agent is not installed"
            ));
            continue;
        }
        let dir = global_dir(agent, user_home);
        if done.contains(&dir) {
            continue;
        }
        done.push(dir.clone());
        let base = dir.display().to_string();
        if is_link(&dir) {
            report.push(format!("{base}: a symlink, so no skill is linked there"));
            continue;
        }
        match link_into(&source, &wanted, &dir) {
            Ok(states) => {
                for (skill, state) in states {
                    report.extend(report_line(&base, &skill, state));
                }
            }
            Err(e) => failed.push(format!("{base}: {e}")),
        }
    }
    if !failed.is_empty() {
        report.extend(failed);
        return Err(crate::Error::new(report.join("\n")));
    }
    if report.is_empty() {
        report.push("skills: nothing to change".to_string());
    }
    Ok(report)
}

// One line per agent. A store with no hub skill gives no line.
pub fn global_status(home: &Home, user_home: &Path) -> Vec<String> {
    let source = hub(home);
    let skills = crate::hub::global_names(home).unwrap_or_else(|_| skill_names(&source));
    if skills.is_empty() {
        return Vec::new();
    }
    crate::hooks_install::AGENTS
        .into_iter()
        .map(|agent| {
            let name = agent.name();
            if !installed(agent, user_home) {
                return format!("{name} skills: not installed");
            }
            let dir = global_dir(agent, user_home);
            if is_link(&dir) {
                return format!("{name} skills: the folder is a symlink, so no skill is linked");
            }
            let mut linked = 0;
            let mut missing = Vec::new();
            let mut absent = false;
            for skill in &skills {
                match state(&dir.join(skill), &source.join(skill)) {
                    State::Present => linked += 1,
                    other => {
                        absent |= other == State::Absent;
                        missing.push(format!("{skill} not linked ({})", other.text()));
                    }
                }
            }
            let mut line = format!("{name} skills: {linked} linked");
            for m in missing {
                line.push_str(&format!(", {m}"));
            }
            if absent {
                line.push_str(". Run `ag skills install --all`");
            }
            line
        })
        .collect()
}

// A skill's SKILL.md, checked: its frontmatter, its name against its folder,
// and its description. A folder with no SKILL.md, or one that cannot be read,
// gives a report with that error.
pub fn check(skill_dir: &Path) -> ag_skillcheck::Report {
    let folder = skill_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned());
    let file = skill_dir.join("SKILL.md");
    match std::fs::read_to_string(&file) {
        Ok(text) => ag_skillcheck::check(&text, folder.as_deref()),
        Err(e) => ag_skillcheck::Report {
            problems: vec![ag_skillcheck::Problem {
                level: ag_skillcheck::Level::Error,
                line: 1,
                field: None,
                message: format!("cannot read {}: {e}", file.display()),
            }],
            ..Default::default()
        },
    }
}

// The skills that a path names: a SKILL.md, a skill's folder, or a folder of
// skills.
pub fn found_at(path: &Path) -> Vec<PathBuf> {
    if path.file_name().is_some_and(|n| n == "SKILL.md") {
        return path.parent().map(Path::to_path_buf).into_iter().collect();
    }
    if path.join("SKILL.md").is_file() {
        return vec![path.to_path_buf()];
    }
    let mut found: Vec<PathBuf> = std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("SKILL.md").is_file())
        .collect();
    found.sort();
    found
}

// Checks the hub skills and a project's skills. Each problem is a line
// that names the skill; the bool says whether any was an error.
pub fn check_all(home: &Home, project: Option<&str>) -> (Vec<String>, bool) {
    let mut places = vec![("hub".to_string(), hub(home))];
    if let Some(project) = project {
        places.push((project.to_string(), home.project(project).join("skills")));
    }
    let mut lines = Vec::new();
    let mut failed = false;
    let mut count = 0;
    for (label, dir) in places {
        for skill in found_at(&dir) {
            count += 1;
            let name = skill
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let report = check(&skill);
            failed |= !report.ok();
            lines.extend(report.lines(&format!("{label}: {name}/SKILL.md")));
        }
    }
    if lines.is_empty() {
        lines.push(format!("skills: {count} checked, no problem"));
    }
    (lines, failed)
}

#[cfg(test)]
mod tests {
    use super::link_into;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn link_into_keeps_link_when_source_is_unreadable() {
        let root =
            std::env::temp_dir().join(format!("a3t-skills-perm-{}", crate::fs_util::unique_tag()));
        let source = root.join("source");
        let skill = source.join("demo");
        let target_dir = root.join("target");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::create_dir_all(&target_dir).unwrap();
        let link_path = target_dir.join("demo");
        std::os::unix::fs::symlink(&skill, &link_path).unwrap();

        // Remove execute permission on source so try_exists(&skill) returns EACCES.
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o000)).unwrap();
        let _ = link_into(&source, &["demo".to_string()], &target_dir);
        let _ = std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o755));

        assert!(
            std::fs::symlink_metadata(&link_path).is_ok(),
            "permission error on source must not unlink valid skill symlink"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
