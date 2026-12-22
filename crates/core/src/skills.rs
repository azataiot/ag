use crate::hooks_install::Agent;
use crate::ignore::{add_repo_exclude, remove_repo_exclude};
use crate::{Home, Result};
use std::path::{Path, PathBuf};

pub const AGENT_DIRS: [&str; 2] = [".claude/skills", ".agents/skills"];

// The skills of a folder: each folder in it that holds a SKILL.md.
#[derive(Debug, Default)]
pub struct Listed {
    pub names: Vec<String>,
    // The entries that may be a skill and cannot be looked into, with why.
    pub unreadable: Vec<(String, String)>,
}

impl Listed {
    // Every skill, for a caller that takes a name that is not here as gone.
    pub fn whole(self) -> Result<Vec<String>> {
        refuse_partial(self.unreadable.iter().map(|(_, why)| why.as_str()))?;
        Ok(self.names)
    }
}

// A list that may miss a skill is an error: a machine removes its copy of
// each skill that a list leaves out.
pub(crate) fn refuse_partial<'a>(unreadable: impl Iterator<Item = &'a str>) -> Result<()> {
    let why: Vec<&str> = unreadable.collect();
    if why.is_empty() {
        return Ok(());
    }
    Err(crate::Error::new(format!(
        "some skills cannot be read, so they cannot all be listed: {}",
        why.join("; ")
    )))
}

pub fn listed(dir: &Path) -> Result<Listed> {
    let unlisted = |e: std::io::Error| {
        crate::Error::new(format!("cannot list the skills in {}: {e}", dir.display()))
    };
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound && !crate::fs_util::leads_nowhere(dir) =>
        {
            return Ok(Listed::default());
        }
        Err(e) => return Err(unlisted(e)),
    };
    let mut found = Vec::new();
    for entry in entries {
        found.extend(entry.map_err(unlisted)?.file_name().into_string());
    }
    let mut out = Listed::default();
    for name in &found {
        // A replacement that was cut off: the skill is only in its backup.
        if let Some(cut) = name.strip_prefix('.').and_then(|n| n.strip_suffix(".old"))
            && crate::docs::check_part(cut).is_ok()
            && !found.iter().any(|n| n == cut)
        {
            let why = format!(
                "{} is gone, and its last copy is {name}: a replacement was cut off",
                dir.join(cut).display()
            );
            out.unreadable.push((cut.to_string(), why));
        }
    }
    for name in found {
        if crate::docs::check_part(&name).is_err() {
            continue;
        }
        let main = dir.join(&name).join("SKILL.md");
        match std::fs::metadata(&main) {
            Ok(meta) if meta.is_file() => out.names.push(name),
            Ok(_) => out
                .unreadable
                .push((name, format!("{} is not a file", main.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => {}
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && !crate::fs_util::leads_nowhere(&main) => {}
            Err(e) => out
                .unreadable
                .push((name, format!("{}: {e}", main.display()))),
        }
    }
    out.names.sort();
    out.unreadable.sort();
    Ok(out)
}

// Every skill of a folder by name, or an error when one may be missing.
pub fn names(dir: &Path) -> Result<Vec<String>> {
    listed(dir)?.whole()
}

pub fn list(home: &Home, project: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for (label, dir) in [
        ("hub", hub(home)),
        (project, home.project(project).join("skills")),
    ] {
        match listed(&dir) {
            Ok(found) => {
                lines.extend(found.names.iter().map(|s| format!("{label}: {s}")));
                lines.extend(
                    found
                        .unreadable
                        .iter()
                        .map(|(s, why)| format!("{label}: {s}  cannot be read: {why}")),
                );
            }
            Err(e) => lines.push(format!("{label}: {e}")),
        }
    }
    lines
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    Linked,
    Present,
    Foreign,
    Real,
    Absent,
    Removed,
    Replaced,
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
            State::Replaced => "relinked, its link led to a missing or former place",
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

// The former place of the cache, ~/.a3t, which ag no longer reads. A link
// into it was made by ag before the move.
fn former_cache() -> Option<PathBuf> {
    crate::home::user_home()
        .ok()
        .map(|home| home.join(crate::home::LEGACY_FOLDER))
}

// A link that no longer leads anywhere, or that leads into the former
// cache: ag may replace it, as no one can be using it. A target that cannot
// be checked, as in a folder that may not be read, does not count.
fn stale(path: &Path, former: Option<&Path>) -> bool {
    let Ok(target) = std::fs::read_link(path) else {
        return false;
    };
    matches!(path.try_exists(), Ok(false)) || former.is_some_and(|f| target.starts_with(f))
}

// The links in `dir` that lead nowhere or into the former cache, with
// where each leads.
pub fn stale_links(dir: &Path, former: Option<&Path>) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| stale(&e.path(), former))
        .filter_map(|e| {
            let target = std::fs::read_link(e.path()).ok()?;
            Some((e.file_name().to_string_lossy().into_owned(), target))
        })
        .collect();
    out.sort();
    out
}

// Links each wanted skill of `source` into `dir`. An entry that is not a
// link to the skill stays as it is, unless it is a stale link: one that leads
// nowhere or into `former`, the cache's former place. A link into `source`
// whose skill is gone, or is no longer wanted, goes away, and so does a stale
// link into `former` that no wanted skill takes over.
fn link_into(
    source: &Path,
    wanted: &[String],
    dir: &Path,
    former: Option<&Path>,
) -> Result<Vec<(String, State)>> {
    let mut out = Vec::new();
    for skill in wanted {
        let skill = skill.clone();
        let path = dir.join(&skill);
        let target = source.join(&skill);
        let mut found = state(&path, &target);
        if found == State::Foreign && stale(&path, former) {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
            found = match std::os::unix::fs::symlink(&target, &path) {
                Ok(()) => State::Replaced,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => state(&path, &target),
                Err(e) => return Err(e.into()),
            };
        }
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
        let gone = matches!(t.try_exists(), Ok(false)) && !crate::fs_util::leads_nowhere(&t);
        let unwanted = t.parent() == Some(source) && !wanted.contains(&name);
        let old = former.is_some_and(|f| t.starts_with(f)) && !wanted.contains(&name);
        if (t.starts_with(source) && (gone || unwanted)) || (old && gone) {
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
        State::Linked | State::Removed | State::Replaced => {
            Some(format!("{base}/{skill}: {}", state.text()))
        }
    }
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

// Links each project skill into the repo for every agent, keeps the links out
// of git through info/exclude, and removes only links that point into this
// project's skills folder after their skill is gone. A link that leads
// nowhere, or into the cache's former place ~/.a3t, is ag's own left behind,
// so a skill of the same name takes its place.
pub fn link(home: &Home, project: &str, repo: &Path) -> Result<Vec<String>> {
    link_in(home, project, repo, former_cache().as_deref())
}

fn link_in(home: &Home, project: &str, repo: &Path, former: Option<&Path>) -> Result<Vec<String>> {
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
        let own = names(&source)?;
        let mut states = link_into(&source, &own, &dir, former)?;
        // Hub skills the project installs, unless it has its own by the
        // same name.
        let installed: Vec<String> = installed_hub(home, project)?
            .into_iter()
            .filter(|n| !own.contains(n))
            .collect();
        states.extend(link_into(&hub(home), &installed, &dir, former)?);
        for (skill, state) in states {
            let entry = format!("{base}/{skill}");
            match state {
                State::Linked | State::Present | State::Replaced => add_repo_exclude(repo, &entry)?,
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

// One line for each skill link of a repo that leads nowhere or into the
// cache's former place: `ag skills link`, or the next session start, puts
// the skill in its place.
pub fn stale_lines(repo: &Path) -> Vec<String> {
    stale_lines_in(repo, former_cache().as_deref())
}

fn stale_lines_in(repo: &Path, former: Option<&Path>) -> Vec<String> {
    let mut lines = Vec::new();
    for base in AGENT_DIRS {
        for (name, target) in stale_links(&repo.join(base), former) {
            let why = if former.is_some_and(|f| target.starts_with(f)) {
                "leads into the former cache"
            } else {
                "leads nowhere"
            };
            lines.push(format!(
                "skills: ./{base}/{name} {why}, to {}. Run `ag skills link`",
                target.display()
            ));
        }
    }
    lines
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
    let have = names(&hub(home))?;
    Ok(listed.into_iter().filter(|n| have.contains(n)).collect())
}

// Links each hub skill into the global skills folder of each chosen agent
// that is installed. A folder that two agents share is linked once. A folder
// that fails does not stop the others, and the error names each one.
pub fn install_global(home: &Home, agents: &[Agent], user_home: &Path) -> Result<Vec<String>> {
    let former = user_home.join(crate::home::LEGACY_FOLDER);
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
        match link_into(&source, &wanted, &dir, Some(&former)) {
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
    let former = user_home.join(crate::home::LEGACY_FOLDER);
    let source = hub(home);
    let skills = crate::hub::global_names(home)
        .or_else(|_| listed(&source).map(|found| found.names))
        .unwrap_or_default();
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
                let path = dir.join(skill);
                match state(&path, &source.join(skill)) {
                    State::Present => linked += 1,
                    State::Foreign if stale(&path, Some(&former)) => {
                        absent = true;
                        missing.push(format!(
                            "{skill} not linked (a link to a missing or former place)"
                        ));
                    }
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
    use super::{State, link_in, link_into, stale_lines_in};
    use crate::Home;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    fn skill(dir: &Path, name: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("SKILL.md"), format!("---\nname: {name}\n---\n")).unwrap();
        path
    }

    #[test]
    fn a_link_that_leads_nowhere_is_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        let target = skill(&source, "demo");
        let dir = tmp.path().join("repo/.claude/skills");
        std::fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("gone/demo"), dir.join("demo")).unwrap();
        let states = link_into(&source, &["demo".to_string()], &dir, None).unwrap();
        assert!(states == [("demo".to_string(), State::Replaced)]);
        assert_eq!(std::fs::read_link(dir.join("demo")).unwrap(), target);
    }

    #[test]
    fn a_link_into_the_former_cache_is_replaced_even_while_it_resolves() {
        let tmp = tempfile::tempdir().unwrap();
        let former = tmp.path().join(".a3t");
        let old = skill(&former.join("projects/p/skills"), "demo");
        let source = tmp.path().join("mirror/projects/p/skills");
        let target = skill(&source, "demo");
        let dir = tmp.path().join("repo/.agents/skills");
        std::fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(&old, dir.join("demo")).unwrap();
        let states = link_into(&source, &["demo".to_string()], &dir, Some(&former)).unwrap();
        assert!(states == [("demo".to_string(), State::Replaced)]);
        assert_eq!(std::fs::read_link(dir.join("demo")).unwrap(), target);
    }

    #[test]
    fn a_working_link_to_elsewhere_stays() {
        let tmp = tempfile::tempdir().unwrap();
        let former = tmp.path().join(".a3t");
        let source = tmp.path().join("source");
        skill(&source, "demo");
        let mine = skill(&tmp.path().join("mine"), "demo");
        let dir = tmp.path().join("skills");
        std::fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(&mine, dir.join("demo")).unwrap();
        let states = link_into(&source, &["demo".to_string()], &dir, Some(&former)).unwrap();
        assert!(states == [("demo".to_string(), State::Foreign)]);
        assert_eq!(std::fs::read_link(dir.join("demo")).unwrap(), mine);
    }

    #[test]
    fn a_dead_link_into_the_former_cache_with_no_skill_goes() {
        let tmp = tempfile::tempdir().unwrap();
        let former = tmp.path().join(".a3t");
        let source = tmp.path().join("source");
        std::fs::create_dir_all(&source).unwrap();
        let dir = tmp.path().join("skills");
        std::fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(former.join("projects/p/skills/old"), dir.join("old")).unwrap();
        // A dead link of the person's own, out of the former cache, stays.
        std::os::unix::fs::symlink(tmp.path().join("theirs"), dir.join("theirs")).unwrap();
        let states = link_into(&source, &[], &dir, Some(&former)).unwrap();
        assert!(states == [("old".to_string(), State::Removed)]);
        assert!(std::fs::symlink_metadata(dir.join("old")).is_err());
        assert!(std::fs::symlink_metadata(dir.join("theirs")).is_ok());
    }

    #[test]
    fn link_relinks_a_repo_after_the_cache_moved() {
        let tmp = tempfile::tempdir().unwrap();
        let former = tmp.path().join(".a3t");
        let home = Home {
            root: tmp.path().join("mirror"),
        };
        let source = home.project("sanduq").join("skills");
        let one = skill(&source, "sanduq-one");
        let two = skill(&source, "sanduq-two");
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        crate::git::run(&repo, &["init", "--quiet"]).unwrap();
        for base in super::AGENT_DIRS {
            let dir = repo.join(base);
            std::fs::create_dir_all(&dir).unwrap();
            for name in ["sanduq-one", "sanduq-two"] {
                std::os::unix::fs::symlink(
                    former.join("projects/sanduq/skills").join(name),
                    dir.join(name),
                )
                .unwrap();
            }
        }
        let stale = stale_lines_in(&repo, Some(&former));
        assert_eq!(stale.len(), 4, "{stale:?}");
        assert!(stale[0].contains("former cache"), "{stale:?}");
        let report = link_in(&home, "sanduq", &repo, Some(&former)).unwrap();
        assert_eq!(report.len(), 4, "{report:?}");
        assert!(report.iter().all(|l| l.contains("relinked")), "{report:?}");
        for base in super::AGENT_DIRS {
            assert_eq!(
                std::fs::read_link(repo.join(base).join("sanduq-one")).unwrap(),
                one
            );
            assert_eq!(
                std::fs::read_link(repo.join(base).join("sanduq-two")).unwrap(),
                two
            );
        }
        assert!(stale_lines_in(&repo, Some(&former)).is_empty());
        let again = link_in(&home, "sanduq", &repo, Some(&former)).unwrap();
        assert_eq!(again, ["skills: nothing to change"]);
    }

    #[test]
    fn a_link_that_leads_nowhere_is_a_doctor_line() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".claude/skills");
        std::fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("gone"), dir.join("demo")).unwrap();
        std::os::unix::fs::symlink(tmp.path(), dir.join("fine")).unwrap();
        let lines = stale_lines_in(tmp.path(), None);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].contains(".claude/skills/demo leads nowhere"),
            "{lines:?}"
        );
    }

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
        let _ = link_into(&source, &["demo".to_string()], &target_dir, None);
        let _ = std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o755));

        assert!(
            std::fs::symlink_metadata(&link_path).is_ok(),
            "permission error on source must not unlink valid skill symlink"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
