// The rules and skills an agent reads, as an ag server hands them to a
// machine that has no store. A scope's kit is its rules file and its skills:
// the global rules and the hub skills for the user scope, and a project's
// AGENTS.md and skills for a project.
//
// The machine keeps a copy in a mirror folder with the layout of a store
// (`user/AGENTS.md`, `skills/`, `projects/<name>/AGENTS.md`,
// `projects/<name>/skills/`), so the links that a store makes come from
// the mirror instead.

use crate::docs::{Base, Scope, revision};
use crate::project::Project;
use crate::{Error, Home, Result, rules, skills};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

// A skill file larger than this is left out of the kit, and named.
pub const MAX_FILE: u64 = 1024 * 1024;
// A kit stops growing at this size, and names what it left out.
pub const MAX_KIT: u64 = 8 * 1024 * 1024;
// A rules file holds at most this much.
pub const MAX_RULES: u64 = 256 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Rules {
    pub text: Option<String>,
    // The revision of the text, to pass as `base` when writing it. None
    // when there is no rules file yet.
    pub revision: Option<String>,
    // A project's worktree include file, which `ag worktree add` reads as
    // the repo's `.worktreeinclude`. Older servers send none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_include: Option<String>,
}

// The name of a project's worktree include file in its folder, and of the
// link to it at the root of the repo.
pub const WORKTREE_INCLUDE: &str = "worktreeinclude";
pub const WORKTREE_INCLUDE_LINK: &str = ".worktreeinclude";

pub fn worktree_include_file(home: &Home, project: &str) -> PathBuf {
    home.project(project).join(WORKTREE_INCLUDE)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Skill {
    pub name: String,
    pub files: Vec<SkillFile>,
    // The digest of the skill's files, to pass as `base` when writing it
    // and to fetch only the skills that changed. Older servers send none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillFile {
    // Relative to the skill's folder, with `/` between parts.
    pub path: String,
    pub text: String,
    #[serde(default)]
    pub executable: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Skills {
    pub skills: Vec<Skill>,
    // Files left out: not text, too large, or past the kit's size.
    #[serde(default)]
    pub skipped: Vec<String>,
}

pub fn rules_file(home: &Home, scope: Scope) -> PathBuf {
    match scope {
        Scope::User => rules::global_source(home),
        Scope::Project(p) => rules::store_file(home, p),
    }
}

pub fn skills_dir(home: &Home, scope: Scope) -> PathBuf {
    match scope {
        Scope::User => home.root.join("skills"),
        Scope::Project(p) => home.project(p).join("skills"),
    }
}

pub fn read_rules(home: &Home, scope: Scope) -> Result<Rules> {
    if let Scope::Project(p) = scope {
        crate::docs::check_part(p)?;
    }
    let text = crate::fs_util::read_if_there(&rules_file(home, scope))?;
    let mut rules = Rules {
        revision: text.as_deref().map(revision),
        text,
        worktree_include: None,
    };
    if let Scope::Project(p) = scope {
        let file = worktree_include_file(home, p);
        // Only a plain file counts: a link could name a file outside the
        // folder.
        let plain = match std::fs::symlink_metadata(&file) {
            Ok(meta) => meta.is_file(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(Error::io(&file, e)),
        };
        if plain {
            let text = std::fs::read_to_string(&file).map_err(|e| Error::io(&file, e))?;
            if text.len() as u64 > MAX_RULES {
                return Err(Error::invalid(format!(
                    "{} holds more than {} KiB",
                    file.display(),
                    MAX_RULES / 1024
                )));
            }
            rules.worktree_include = Some(text);
        }
    }
    Ok(rules)
}

pub struct Written {
    pub file: PathBuf,
    pub revision: String,
    pub created: bool,
    pub changed: bool,
}

// Writes a scope's rules whole. `base` is the revision the writer read, or
// New for rules that must not exist yet.
pub fn write_rules(home: &Home, scope: Scope, text: &str, base: Base) -> Result<Written> {
    if let Scope::Project(p) = scope {
        crate::docs::check_part(p)?;
        if !home.project(p).is_dir() {
            return Err(Error::not_found(format!("no project named {p}")));
        }
    }
    if text.len() as u64 > MAX_RULES {
        return Err(Error::invalid(format!(
            "a rules file holds at most {} KiB",
            MAX_RULES / 1024
        )));
    }
    let file = rules_file(home, scope);
    let current = read_rules(home, scope)?.text;
    match (&current, base) {
        (None, Base::Revision(_)) => {
            return Err(Error::conflict(
                "the rules are not there any more: read them again",
            ));
        }
        (Some(_), Base::New) => {
            return Err(Error::conflict(
                "the rules are there already: read them first",
            ));
        }
        (Some(now), Base::Revision(want)) if revision(now) != want => {
            return Err(Error::conflict(
                "the rules changed since you read them: read them again",
            ));
        }
        (Some(now), _) if now == text => {
            return Ok(Written {
                file,
                revision: revision(text),
                created: false,
                changed: false,
            });
        }
        _ => {}
    }
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
    }
    crate::fs_util::write_atomic(&file, text.as_bytes(), None, true)?;
    Ok(Written {
        file,
        revision: revision(text),
        created: current.is_none(),
        changed: true,
    })
}

// The skills of a scope that can be read, and why each other one cannot.
#[derive(Debug, Default)]
pub struct Scan {
    pub skills: Vec<Skill>,
    // Files left out of the skills above.
    pub skipped: Vec<String>,
    pub unreadable: Vec<String>,
}

impl Scan {
    // Every skill, or an error that names those that cannot be read.
    pub fn whole(self) -> Result<Skills> {
        skills::refuse_partial(self.unreadable.iter().map(String::as_str))?;
        Ok(Skills {
            skills: self.skills,
            skipped: self.skipped,
        })
    }
}

// Reads what it can of a scope's skills, for a caller that says which it
// could not read or that only compares them. `room` is the most that their
// files hold together.
pub fn scan_skills(home: &Home, scope: Scope, mut room: u64) -> Result<Scan> {
    if let Scope::Project(p) = scope {
        crate::docs::check_part(p)?;
    }
    let dir = skills_dir(home, scope);
    let listed = skills::listed(&dir)?;
    let mut out = Scan {
        unreadable: listed.unreadable.into_iter().map(|(_, why)| why).collect(),
        ..Scan::default()
    };
    for name in listed.names {
        match read_one(&dir, &name, &mut room) {
            Ok((skill, skipped)) => {
                out.skills.push(skill);
                out.skipped.extend(skipped);
            }
            Err(e) => out.unreadable.push(e.to_string()),
        }
    }
    Ok(out)
}

// Every skill of a scope with its files. A file that is not text, a link,
// or too large is left out and named in `skipped`.
pub fn read_skills(home: &Home, scope: Scope) -> Result<Skills> {
    scan_skills(home, scope, MAX_KIT)?.whole()
}

// One skill of a folder of skills, and the files left out of it. Without its
// SKILL.md it is no skill, so one whose SKILL.md is left out is an error.
pub(crate) fn read_one(dir: &Path, name: &str, room: &mut u64) -> Result<(Skill, Vec<String>)> {
    let root = dir.join(name);
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    let mut paths = Vec::new();
    walk(&root, &root, &mut paths)?;
    paths.sort();
    for (rel, path) in paths {
        let meta = std::fs::symlink_metadata(&path).map_err(|e| Error::io(&path, e))?;
        let left_out = if !meta.is_file() {
            "not a plain file"
        } else if meta.len() > MAX_FILE {
            "larger than 1 MiB"
        } else if meta.len() > *room {
            "the skills pass 8 MiB"
        } else {
            let bytes = std::fs::read(&path).map_err(|e| Error::io(&path, e))?;
            match String::from_utf8(bytes) {
                Ok(text) => {
                    *room -= meta.len();
                    files.push(SkillFile {
                        path: rel,
                        text,
                        executable: is_executable(&meta),
                    });
                    continue;
                }
                Err(_) => "not text",
            }
        };
        if rel == "SKILL.md" {
            return Err(Error::new(format!("{}: {left_out}", path.display())));
        }
        skipped.push(format!("{name}/{rel}: {left_out}"));
    }
    if !files.iter().any(|f| f.path == "SKILL.md") {
        return Err(Error::new(format!("{} has no SKILL.md", root.display())));
    }
    let revision = Some(crate::hub::skill_revision(&files));
    let skill = Skill {
        name: name.to_string(),
        files,
        revision,
    };
    Ok((skill, skipped))
}

// One skill folder on this machine, read as a skill: for pushing a copy that
// someone edited. Hidden entries, links and files that are not text are left
// out and named.
pub fn read_folder(root: &Path) -> Result<(Vec<SkillFile>, Vec<String>)> {
    let mut paths = Vec::new();
    walk(root, root, &mut paths)?;
    paths.sort();
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    for (rel, path) in paths {
        let meta = std::fs::symlink_metadata(&path).map_err(|e| Error::io(&path, e))?;
        if !meta.is_file() {
            skipped.push(format!("{rel}: not a plain file"));
            continue;
        }
        if meta.len() > MAX_FILE {
            skipped.push(format!("{rel}: larger than 1 MiB"));
            continue;
        }
        let bytes = std::fs::read(&path).map_err(|e| Error::io(&path, e))?;
        let Ok(text) = String::from_utf8(bytes) else {
            skipped.push(format!("{rel}: not text"));
            continue;
        };
        files.push(SkillFile {
            path: rel,
            text,
            executable: is_executable(&meta),
        });
    }
    Ok((files, skipped))
}

#[cfg(unix)]
fn is_executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &std::fs::Metadata) -> bool {
    false
}

// The files under a skill folder, by their path relative to it. Hidden
// entries are left out, as a store's sync leaves them.
fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    let entries = std::fs::read_dir(dir).map_err(|e| Error::io(dir, e))?;
    for entry in entries {
        let entry = entry.map_err(|e| Error::io(dir, e))?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| Error::io(&path, e))?;
        if kind.is_dir() {
            walk(root, &path, out)?;
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .map_err(|e| Error::new(e.to_string()))?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        out.push((rel, path));
    }
    Ok(())
}

// A path from the server, checked before it names a file on this machine.
pub fn safe_relative(path: &str) -> Result<PathBuf> {
    let parsed = Path::new(path);
    let plain = !path.is_empty()
        && !path.contains('\\')
        && parsed.components().all(
            |c| matches!(c, Component::Normal(part) if !part.to_string_lossy().starts_with('.')),
        );
    if !plain {
        return Err(Error::invalid(format!(
            "the server sent a skill file named {path:?}, which ag will not write"
        )));
    }
    Ok(parsed.to_path_buf())
}

// Puts a scope's rules into the mirror, or takes them out when there are
// none, so the AGENTS.md linked from the mirror shows the server's text.
pub fn mirror_rules(mirror: &Home, scope: Scope, text: Option<&str>) -> Result<()> {
    if let Scope::Project(p) = scope {
        crate::docs::check_part(p)?;
    }
    mirror_file(&rules_file(mirror, scope), text)
}

// Puts a scope's rules and worktree include file into the mirror.
pub fn mirror_rules_files(mirror: &Home, scope: Scope, found: &Rules) -> Result<()> {
    mirror_rules(mirror, scope, found.text.as_deref())?;
    if let Scope::Project(p) = scope {
        mirror_file(
            &worktree_include_file(mirror, p),
            found.worktree_include.as_deref(),
        )?;
    }
    Ok(())
}

// Writes a file of the mirror, or removes it when the server has none.
fn mirror_file(at: &Path, text: Option<&str>) -> Result<()> {
    match text {
        Some(text) => {
            if let Some(parent) = at.parent() {
                std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
            }
            crate::fs_util::write_atomic(at, text.as_bytes(), None, true)?;
        }
        None => match std::fs::remove_file(at) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::io(at, e)),
        },
    }
    Ok(())
}

// Puts a scope's rules and skills into the mirror, replacing what the mirror
// held for that scope. A skill folder keeps its path, so links into the
// mirror stay valid; a skill the server no longer has goes away, and the
// links to it with it.
pub fn mirror(mirror: &Home, scope: Scope, found_rules: &Rules, found: &Skills) -> Result<()> {
    mirror_rules_files(mirror, scope, found_rules)?;
    let dir = skills_dir(mirror, scope);
    std::fs::create_dir_all(&dir).map_err(|e| Error::io(&dir, e))?;
    // What the mirror holds now, to leave a skill alone that has not changed.
    let held: Vec<Skill> = scan_skills(mirror, scope, u64::MAX)
        .map(|s| s.skills)
        .unwrap_or_default();
    for skill in &found.skills {
        crate::docs::check_part(&skill.name)?;
        let wanted = skill
            .revision
            .clone()
            .unwrap_or_else(|| crate::hub::skill_revision(&skill.files));
        if held
            .iter()
            .any(|h| h.name == skill.name && h.revision.as_deref() == Some(wanted.as_str()))
        {
            continue;
        }
        if !skill.files.iter().any(|f| f.path == "SKILL.md") {
            return Err(Error::invalid(format!(
                "the server sent the skill {} without its SKILL.md",
                skill.name
            )));
        }
        let own = format!(".{}.{}", skill.name, crate::fs_util::unique_tag());
        let fresh = dir.join(format!("{own}{STAGED}"));
        for file in &skill.files {
            let rel = safe_relative(&file.path)?;
            let path = fresh.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
            }
            // The copy is read-only: a skill is changed on the server, with
            // `ag skills edit`, and never in the mirror.
            let mode = if file.executable { 0o555 } else { 0o444 };
            crate::fs_util::write_atomic(&path, file.text.as_bytes(), Some(mode), true)?;
        }
        let at = dir.join(&skill.name);
        let aside = dir.join(format!("{own}.aside{STAGED}"));
        crate::fs_util::replace_dir_atomic(&fresh, &at, &aside)?;
    }
    let here = skills::listed(&dir)?;
    let unreadable = here.unreadable.into_iter().map(|(name, _)| name);
    for name in here.names.into_iter().chain(unreadable) {
        if !found.skills.iter().any(|s| s.name == name) {
            remove_dir(&dir.join(name))?;
        }
    }
    sweep_staged(&dir);
    Ok(())
}

// The end of the name of a folder that `mirror` stages.
const STAGED: &str = ".staged";

// Takes out what a stopped fetch left. The mirror's lock is held, so no other
// fetch uses it.
fn sweep_staged(dir: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') && name.ends_with(STAGED) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

// Whether the mirror has no rules and no skill of a scope. A copy that cannot
// be read is there.
pub fn holds_nothing(mirror: &Home, scope: Scope) -> bool {
    read_rules(mirror, scope).is_ok_and(|r| r.text.is_none())
        && skills::names(&skills_dir(mirror, scope)).is_ok_and(|names| names.is_empty())
}

// Held while this machine fetches into its mirror and publishes there, so
// two sessions that start together do not work on the same copies. None when
// another fetch holds it for longer than `wait`.
pub fn lock_mirror(mirror: &Home, wait: std::time::Duration) -> Result<Option<std::fs::File>> {
    std::fs::create_dir_all(&mirror.root).map_err(|e| Error::io(&mirror.root, e))?;
    let path = mirror.root.join(".lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| Error::io(&path, e))?;
    let end = std::time::Instant::now() + wait;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(Some(lock)),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < end => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
            Err(std::fs::TryLockError::Error(e)) => return Err(Error::io(&path, e)),
        }
    }
}

fn remove_dir(path: &Path) -> Result<()> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::io(path, e)),
    }
}

// Links a project's rules, worktree include file and skills from the mirror
// into its repo. The lines say what changed for the rules and the include
// file, and what failed.
pub fn link_project(mirror: &Home, project: &Project) -> Result<Vec<String>> {
    let mut lines = link_project_rules(mirror, project)?;
    lines.extend(link_project_include(mirror, project)?);
    // The skill links report nothing unless they fail.
    if let Err(e) = skills::link(mirror, &project.name, &project.root) {
        lines.push(format!("the skill links failed: {e}"));
    }
    Ok(lines)
}

// Links a project's rules from the mirror into its repo.
pub fn link_project_rules(mirror: &Home, project: &Project) -> Result<Vec<String>> {
    link_mirror_file(
        mirror,
        project,
        &rules_file(mirror, Scope::Project(&project.name)),
        rules::FILE,
        &rules::target(),
    )
}

// Links a project's `.worktreeinclude` from the mirror into its repo, for
// `ag worktree add` to read.
pub fn link_project_include(mirror: &Home, project: &Project) -> Result<Vec<String>> {
    link_mirror_file(
        mirror,
        project,
        &worktree_include_file(mirror, &project.name),
        WORKTREE_INCLUDE_LINK,
        &crate::init::stored_link(WORKTREE_INCLUDE),
    )
}

// Links one file of a project from the mirror into the root of its repo as
// `name`. The link names the mirror file itself. A link that an old store
// made (`old`, through ./a3t) or an older copy gives way; a repo with its own
// file keeps it. The lines say what changed.
fn link_mirror_file(
    mirror: &Home,
    project: &Project,
    source: &Path,
    name: &str,
    old: &Path,
) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    let link = project.root.join(name);
    let tracked = crate::git::succeeds(&project.root, &["ls-files", "--error-unmatch", "--", name]);
    // Only a copy that is confirmed absent takes its link away.
    let there = match std::fs::metadata(source) {
        Ok(meta) if meta.is_file() => true,
        Ok(_) => {
            lines.push(format!(
                "{name}: {} is not a file, so its link stays as it is",
                source.display()
            ));
            return Ok(lines);
        }
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                && !crate::fs_util::leads_nowhere(source) =>
        {
            false
        }
        Err(e) => {
            lines.push(format!(
                "{name}: cannot read {} ({e}), so its link stays as it is",
                source.display()
            ));
            return Ok(lines);
        }
    };
    if there && !tracked {
        match std::fs::read_link(&link) {
            Ok(existing) if existing == source => {
                crate::init::ignore_link(&project.root, name)?;
            }
            Ok(existing) if existing.starts_with(&mirror.root) || existing == old => {
                std::fs::remove_file(&link).map_err(|e| Error::io(&link, e))?;
                std::os::unix::fs::symlink(source, &link).map_err(|e| Error::io(&link, e))?;
                crate::init::ignore_link(&project.root, name)?;
            }
            Ok(_) => lines.push(format!(
                "{} links elsewhere, so the server's {name} is not linked",
                link.display()
            )),
            Err(_) if std::fs::symlink_metadata(&link).is_ok() => {}
            Err(_) => {
                std::os::unix::fs::symlink(source, &link).map_err(|e| Error::io(&link, e))?;
                crate::init::ignore_link(&project.root, name)?;
                lines.push(format!("{name}: linked from the server"));
            }
        }
    } else if !there && std::fs::read_link(&link).is_ok_and(|t| t.starts_with(&mirror.root)) {
        std::fs::remove_file(&link).map_err(|e| Error::io(&link, e))?;
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(path: &Path) -> Home {
        Home {
            root: path.to_path_buf(),
        }
    }

    fn skill(root: &Path, name: &str, files: &[(&str, &str)]) {
        for (path, text) in files {
            let at = root.join(name).join(path);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, text).unwrap();
        }
    }

    #[test]
    fn a_kit_travels_from_a_store_to_a_mirror() {
        let tmp = tempfile::tempdir().unwrap();
        let store = home(&tmp.path().join("store"));
        let copy = home(&tmp.path().join("mirror"));
        std::fs::create_dir_all(store.project("myapp")).unwrap();
        std::fs::write(rules::store_file(&store, "myapp"), "Be brief.\n").unwrap();
        let skills_at = skills_dir(&store, Scope::Project("myapp"));
        skill(
            &skills_at,
            "deploy",
            &[("SKILL.md", "# Deploy\n"), ("scripts/run.sh", "echo hi\n")],
        );
        skill(&skills_at, "no-skill-md", &[("notes.md", "x")]);
        std::fs::write(skills_at.join("deploy/logo.png"), [0xff, 0xfe, 0x00]).unwrap();

        let scope = Scope::Project("myapp");
        let found_rules = read_rules(&store, scope).unwrap();
        let found = read_skills(&store, scope).unwrap();
        assert_eq!(found.skills.len(), 1);
        assert_eq!(
            found.skills[0]
                .files
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            ["SKILL.md", "scripts/run.sh"]
        );
        assert_eq!(found.skipped, ["deploy/logo.png: not text"]);

        mirror(&copy, scope, &found_rules, &found).unwrap();
        assert_eq!(
            std::fs::read_to_string(rules::store_file(&copy, "myapp")).unwrap(),
            "Be brief.\n"
        );
        let copied = skills_dir(&copy, scope).join("deploy/scripts/run.sh");
        assert_eq!(std::fs::read_to_string(&copied).unwrap(), "echo hi\n");
        // The copy is read-only, and a skill that did not change is left as
        // it is the next time.
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let meta = std::fs::metadata(&copied).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o444);
        mirror(&copy, scope, &found_rules, &found).unwrap();
        assert_eq!(std::fs::metadata(&copied).unwrap().ino(), meta.ino());

        // A skill the server dropped leaves the mirror.
        mirror(&copy, scope, &Rules::default(), &Skills::default()).unwrap();
        assert!(!skills_dir(&copy, scope).join("deploy").exists());
        assert!(!rules::store_file(&copy, "myapp").exists());
    }

    #[test]
    fn skills_past_the_size_of_a_kit_are_all_in_the_index() {
        let tmp = tempfile::tempdir().unwrap();
        let store = home(tmp.path());
        let text = "x".repeat(MAX_FILE as usize);
        for n in 1..=9 {
            let name = format!("skill-{n}");
            skill(
                &skills_dir(&store, Scope::User),
                &name,
                &[("SKILL.md", &text)],
            );
        }
        let index = crate::hub::read_index(&store, Scope::User).unwrap();
        assert_eq!(index.skills.len(), 9);
        for entry in &index.skills {
            let one = crate::hub::read_skill(&store, Scope::User, &entry.name).unwrap();
            assert_eq!(one.revision.as_ref(), Some(&entry.revision));
        }
        let whole = read_skills(&store, Scope::User).unwrap_err().to_string();
        assert!(whole.contains("skill-9"), "{whole}");
    }

    #[test]
    fn a_skill_sent_without_its_skill_md_never_replaces_a_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let copy = home(tmp.path());
        let dir = skills_dir(&copy, Scope::User);
        skill(&dir, "deploy", &[("SKILL.md", "# Deploy\n")]);
        for files in [Vec::new(), vec!["notes.md"]] {
            let sent = Skills {
                skills: vec![Skill {
                    name: "deploy".into(),
                    files: files
                        .into_iter()
                        .map(|path: &str| SkillFile {
                            path: path.into(),
                            text: "x".into(),
                            executable: false,
                        })
                        .collect(),
                    revision: None,
                }],
                skipped: Vec::new(),
            };
            assert!(mirror(&copy, Scope::User, &Rules::default(), &sent).is_err());
            assert!(dir.join("deploy/SKILL.md").is_file());
        }
    }

    #[test]
    fn a_mirror_refuses_a_path_that_leaves_the_skill() {
        let tmp = tempfile::tempdir().unwrap();
        let copy = home(tmp.path());
        for path in ["../x", "/etc/x", "a/../../x", ".git/config", ""] {
            let bad = Skills {
                skills: vec![Skill {
                    name: "deploy".into(),
                    files: ["SKILL.md", path]
                        .map(|path| SkillFile {
                            path: path.into(),
                            text: "x".into(),
                            executable: false,
                        })
                        .to_vec(),
                    revision: None,
                }],
                skipped: Vec::new(),
            };
            let none = Rules::default();
            assert!(mirror(&copy, Scope::User, &none, &bad).is_err(), "{path}");
        }
        let bad_name = Skills {
            skills: vec![Skill {
                name: "..".into(),
                files: Vec::new(),
                revision: None,
            }],
            skipped: Vec::new(),
        };
        let none = Rules::default();
        assert!(mirror(&copy, Scope::User, &none, &bad_name).is_err());
    }

    #[test]
    fn rules_are_written_against_the_revision_read() {
        let tmp = tempfile::tempdir().unwrap();
        let store = home(tmp.path());
        let created = write_rules(&store, Scope::User, "One.\n", Base::New).unwrap();
        assert!(created.created && created.changed);
        assert!(write_rules(&store, Scope::User, "Two.\n", Base::New).is_err());
        assert!(write_rules(&store, Scope::User, "Two.\n", Base::Revision("old")).is_err());
        let edited = write_rules(
            &store,
            Scope::User,
            "Two.\n",
            Base::Revision(&created.revision),
        )
        .unwrap();
        assert!(!edited.created && edited.changed);
        assert_eq!(
            read_rules(&store, Scope::User).unwrap().text.as_deref(),
            Some("Two.\n")
        );
        assert!(write_rules(&store, Scope::Project("ghost"), "x", Base::Any).is_err());
    }
}
