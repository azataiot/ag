// The skills hub: writing, deleting and installing skills in a store or on
// an ag server, the one place a skill is written. Machines keep read-only
// copies in their mirror and fetch only the skills that changed.
//
// Global (hub) skills live in `skills/<name>`, a project's own skills in
// `projects/<name>/skills/<name>`. Two small files say which hub skills go
// where:
//
// - `user/skills.toml`: `global = [...]`, the hub skills that every agent
//   gets on every machine. With no file, every hub skill does, as before
//   the file existed.
// - `projects/<name>/skills.toml`: `install = [...]`, hub skills that this
//   project's repo gets on top of the global ones.
//
// Every change is a whole skill written against the revision its writer
// read, so two editors cannot silently overwrite each other. A store's or
// server's git history keeps every version.

use crate::docs::{Base, Scope, revision};
use crate::kit::{self, MAX_FILE, Skill, SkillFile};
use crate::{Error, Home, Result, skills};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

// A skill written in one go holds at most this much.
pub const MAX_SKILL: u64 = 4 * 1024 * 1024;
// And at most this many files.
pub const MAX_FILES: usize = 200;
pub const MANIFEST: &str = "skills.toml";

// The revision of a skill: a digest of its files, their paths and whether
// they run. The same files give the same revision on every machine.
pub fn skill_revision(files: &[SkillFile]) -> String {
    let mut sorted: Vec<&SkillFile> = files.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let mut canonical = String::new();
    for file in sorted {
        canonical.push_str(&file.path);
        canonical.push('\0');
        canonical.push(if file.executable { 'x' } else { '-' });
        canonical.push('\0');
        canonical.push_str(&file.text.len().to_string());
        canonical.push('\0');
        canonical.push_str(&file.text);
    }
    revision(&canonical)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexEntry {
    pub name: String,
    pub revision: String,
}

// What a machine needs to know to fetch only what changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    pub skills: Vec<IndexEntry>,
    #[serde(default)]
    pub skipped: Vec<String>,
    // For the hub: the skills every agent gets. None means all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global: Option<Vec<String>>,
    // For a project: the hub skills it installs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub installed: Vec<String>,
}

fn check_scope(home: &Home, scope: Scope) -> Result<()> {
    if let Scope::Project(p) = scope {
        crate::docs::check_part(p)?;
        if !home.project(p).is_dir() {
            return Err(Error::not_found(format!("no project named {p}")));
        }
    }
    Ok(())
}

fn check_name(name: &str) -> Result<()> {
    crate::docs::check_part(name)?;
    match ag_skillcheck::name_problem(name) {
        Some(problem) => Err(Error::invalid(problem)),
        None => Ok(()),
    }
}

// A scope's skills, each with its revision.
pub fn read_index(home: &Home, scope: Scope) -> Result<Index> {
    // An index holds no file, so the size of the kit does not limit it.
    let found = kit::scan_skills(home, scope, u64::MAX)?.whole()?;
    let mut index = Index {
        skills: found
            .skills
            .iter()
            .map(|s| IndexEntry {
                name: s.name.clone(),
                revision: s
                    .revision
                    .clone()
                    .unwrap_or_else(|| skill_revision(&s.files)),
            })
            .collect(),
        skipped: found.skipped,
        ..Index::default()
    };
    match scope {
        Scope::User => index.global = read_manifest(home, scope)?,
        Scope::Project(_) => index.installed = read_manifest(home, scope)?.unwrap_or_default(),
    }
    Ok(index)
}

// One skill with its files and revision. Another skill that cannot be read
// does not stop it.
pub fn read_skill(home: &Home, scope: Scope, name: &str) -> Result<Skill> {
    crate::docs::check_part(name)?;
    let dir = kit::skills_dir(home, scope);
    let listed = skills::listed(&dir)?;
    if let Some((_, why)) = listed.unreadable.iter().find(|(n, _)| n == name) {
        return Err(Error::new(format!(
            "the skill {name} cannot be read: {why}"
        )));
    }
    if !listed.names.iter().any(|n| n == name) {
        return Err(Error::not_found(format!("no skill named {name}")));
    }
    // Not found here would say that there is no such skill.
    let mut room = u64::MAX;
    kit::read_one(&dir, name, &mut room)
        .map(|(skill, _)| skill)
        .map_err(|e| Error::new(format!("the skill {name} cannot be read: {e}")))
}

fn current_revision(home: &Home, scope: Scope, name: &str) -> Result<Option<String>> {
    match read_skill(home, scope, name) {
        Ok(skill) => Ok(skill.revision),
        Err(e) if e.kind() == crate::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

// Whether a write against `base` would find the skill as its writer read
// it, before anyone is asked to approve the write.
pub fn check_base_now(home: &Home, scope: Scope, name: &str, base: Base) -> Result<()> {
    check_base(current_revision(home, scope, name)?.as_deref(), base, name)
}

fn check_base(current: Option<&str>, base: Base, name: &str) -> Result<()> {
    match (current, base) {
        (None, Base::Revision(_)) => Err(Error::conflict(format!(
            "the skill {name} is not there any more: read it again"
        ))),
        (Some(_), Base::New) => Err(Error::conflict(format!(
            "the skill {name} is there already: read it first"
        ))),
        (Some(now), Base::Revision(want)) if now != want => Err(Error::conflict(format!(
            "the skill {name} changed since you read it: read it again"
        ))),
        _ => Ok(()),
    }
}

#[derive(Debug)]
pub struct Written {
    pub dir: PathBuf,
    pub revision: String,
    pub created: bool,
    pub changed: bool,
    // What the checker found that does not stop the write.
    pub warnings: Vec<String>,
}

// What a skill says it is for: the description in its SKILL.md, if it has
// one that reads.
pub fn describe(files: &[SkillFile]) -> Option<String> {
    let main = files.iter().find(|f| f.path == "SKILL.md")?;
    ag_skillcheck::check(&main.text, None).description
}

// The name and the description that a SKILL.md gives, read as the checker
// reads them, also from a `>` or `|` block.
pub fn name_and_description(text: &str) -> (Option<String>, Option<String>) {
    let report = ag_skillcheck::check(text, None);
    (report.name, report.description)
}

// Why a skill cannot have this name, if it cannot.
pub fn name_problem(name: &str) -> Option<String> {
    ag_skillcheck::name_problem(name)
}

// Checks a skill before it is written: its name, its files and its SKILL.md.
// The error names every problem the checker found.
pub fn check_files(name: &str, files: &[SkillFile]) -> Result<ag_skillcheck::Report> {
    check_name(name)?;
    if files.len() > MAX_FILES {
        return Err(Error::invalid(format!(
            "a skill holds at most {MAX_FILES} files"
        )));
    }
    let mut total = 0u64;
    let mut seen = std::collections::BTreeSet::new();
    for file in files {
        if kit::safe_relative(&file.path).is_err() {
            return Err(Error::invalid(format!(
                "a skill cannot hold a file named {:?}: use a plain relative path",
                file.path
            )));
        }
        if !seen.insert(file.path.as_str()) {
            return Err(Error::invalid(format!("{} is given twice", file.path)));
        }
        let size = file.text.len() as u64;
        if size > MAX_FILE {
            return Err(Error::invalid(format!(
                "{}/{} is larger than 1 MiB",
                name, file.path
            )));
        }
        total += size;
    }
    if total > MAX_SKILL {
        return Err(Error::invalid("a skill holds at most 4 MiB"));
    }
    let Some(main) = files.iter().find(|f| f.path == "SKILL.md") else {
        return Err(Error::invalid(format!(
            "the skill {name} has no SKILL.md: every skill needs one"
        )));
    };
    let report = ag_skillcheck::check(&main.text, Some(name));
    if !report.ok() {
        return Err(Error::invalid(
            report
                .errors()
                .map(|p| format!("{name}/SKILL.md:{}: {}", p.line, p.message))
                .collect::<Vec<_>>()
                .join("\n"),
        ));
    }
    Ok(report)
}

// Writes a whole skill: every file it should hold, and no other. `base` is
// the revision the writer read, or New for a skill that must not exist yet.
pub fn write_skill(
    home: &Home,
    scope: Scope,
    name: &str,
    files: &[SkillFile],
    base: Base,
) -> Result<Written> {
    check_scope(home, scope)?;
    let report = check_files(name, files)?;
    let warnings = report
        .warnings()
        .map(|p| format!("{name}/SKILL.md:{}: {}", p.line, p.message))
        .collect();
    let current = current_revision(home, scope, name)?;
    check_base(current.as_deref(), base, name)?;
    let wanted = skill_revision(files);
    let dir = kit::skills_dir(home, scope);
    let at = dir.join(name);
    if current.as_deref() == Some(wanted.as_str()) {
        return Ok(Written {
            dir: at,
            revision: wanted,
            created: false,
            changed: false,
            warnings,
        });
    }
    let listed = skills::listed(&dir)?;
    let unreadable = listed.unreadable.into_iter().map(|(name, _)| name);
    if let Some(other) = listed
        .names
        .into_iter()
        .chain(unreadable)
        .find(|n| n != name && n.eq_ignore_ascii_case(name))
    {
        return Err(Error::conflict(format!(
            "a skill named {other} is there already, which differs only in case"
        )));
    }
    std::fs::create_dir_all(&dir).map_err(|e| Error::io(&dir, e))?;
    let fresh = dir.join(format!(".{name}.new"));
    remove_dir(&fresh)?;
    for file in files {
        let path = fresh.join(kit::safe_relative(&file.path)?);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
        }
        let mode = if file.executable { 0o755 } else { 0o644 };
        crate::fs_util::write_atomic(&path, file.text.as_bytes(), Some(mode), true)?;
    }
    let old = dir.join(format!(".{name}.old"));
    remove_dir(&old)?;
    crate::fs_util::replace_dir_atomic(&fresh, &at, &old)?;
    Ok(Written {
        dir: at,
        revision: wanted,
        created: current.is_none(),
        changed: true,
        warnings,
    })
}

fn remove_dir(path: &Path) -> Result<()> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::io(path, e)),
    }
}

// Deletes a skill, against the revision its deleter read. A hub skill also
// leaves every manifest that installs it.
pub fn delete_skill(home: &Home, scope: Scope, name: &str, base: Base) -> Result<PathBuf> {
    check_scope(home, scope)?;
    crate::docs::check_part(name)?;
    let Some(current) = current_revision(home, scope, name)? else {
        return Err(Error::not_found(format!("no skill named {name}")));
    };
    if base == Base::New {
        return Err(Error::conflict(format!(
            "the skill {name} is there: read it before you delete it"
        )));
    }
    check_base(Some(&current), base, name)?;
    let at = kit::skills_dir(home, scope).join(name);
    // First, or a backup that a write left would pass for the skill's last copy.
    remove_dir(&at.with_file_name(format!(".{name}.old")))?;
    remove_dir(&at)?;
    if matches!(scope, Scope::User) {
        if let Some(mut global) = read_manifest(home, Scope::User)? {
            global.retain(|n| n != name);
            write_manifest(home, Scope::User, &global)?;
        }
        for project in project_names(home) {
            let scope = Scope::Project(&project);
            if let Some(mut installed) = read_manifest(home, scope)?
                && installed.iter().any(|n| n == name)
            {
                installed.retain(|n| n != name);
                write_manifest(home, scope, &installed)?;
            }
        }
    }
    Ok(at)
}

fn project_names(home: &Home) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(home.projects())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| crate::docs::check_part(n).is_ok())
        .collect();
    out.sort();
    out
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct UserManifest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    global: Option<Vec<String>>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ProjectManifest {
    #[serde(default)]
    install: Vec<String>,
}

pub fn manifest_file(home: &Home, scope: Scope) -> PathBuf {
    match scope {
        Scope::User => home.root.join("user").join(MANIFEST),
        Scope::Project(p) => home.project(p).join(MANIFEST),
    }
}

// The hub skills a scope lists: for the hub, those every agent gets (None:
// all of them); for a project, those it installs (None: no file yet).
pub fn read_manifest(home: &Home, scope: Scope) -> Result<Option<Vec<String>>> {
    let file = manifest_file(home, scope);
    let Some(text) = crate::fs_util::read_if_there(&file)? else {
        return Ok(None);
    };
    let names = match scope {
        Scope::User => {
            toml::from_str::<UserManifest>(&text)
                .map_err(|e| Error::invalid(format!("{}: {e}", file.display())))?
                .global
        }
        Scope::Project(_) => Some(
            toml::from_str::<ProjectManifest>(&text)
                .map_err(|e| Error::invalid(format!("{}: {e}", file.display())))?
                .install,
        ),
    };
    Ok(names.map(|mut n| {
        n.retain(|name| crate::docs::check_part(name).is_ok());
        n.sort();
        n.dedup();
        n
    }))
}

fn write_manifest(home: &Home, scope: Scope, names: &[String]) -> Result<PathBuf> {
    let file = manifest_file(home, scope);
    let mut sorted = names.to_vec();
    sorted.sort();
    sorted.dedup();
    let body = match scope {
        Scope::User => toml::to_string(&UserManifest {
            global: Some(sorted),
        }),
        Scope::Project(_) => toml::to_string(&ProjectManifest { install: sorted }),
    }
    .map_err(|e| Error::new(e.to_string()))?;
    let head = match scope {
        Scope::User => "# Hub skills that every agent gets on every machine. Written by ag.\n",
        Scope::Project(_) => "# Hub skills this project installs. Written by ag.\n",
    };
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
    }
    crate::fs_util::write_atomic(&file, format!("{head}{body}").as_bytes(), None, true)?;
    Ok(file)
}

// Puts a server's list into a machine's mirror: for the hub, the skills
// every agent gets (None: all of them); for a project, the hub skills it
// installs.
pub fn mirror_manifest(mirror: &Home, scope: Scope, names: Option<&[String]>) -> Result<()> {
    match names {
        Some(names) if !(matches!(scope, Scope::Project(_)) && names.is_empty()) => {
            write_manifest(mirror, scope, names).map(|_| ())
        }
        _ => {
            let file = manifest_file(mirror, scope);
            match std::fs::remove_file(&file) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(Error::io(&file, e)),
            }
        }
    }
}

pub struct Installed {
    pub file: PathBuf,
    pub changed: bool,
}

// Installs a hub skill for every agent (the user scope) or for one
// project, or takes it out again.
pub fn install(home: &Home, scope: Scope, name: &str, yes: bool) -> Result<Installed> {
    check_scope(home, scope)?;
    crate::docs::check_part(name)?;
    let hub = skills::listed(&kit::skills_dir(home, Scope::User))?;
    if yes && !hub.names.iter().any(|n| n == name) {
        return Err(Error::not_found(format!(
            "the hub has no skill named {name}"
        )));
    }
    let mut names = match (scope, read_manifest(home, scope)?) {
        (_, Some(names)) => names,
        // No list yet: every hub skill is global.
        (Scope::User, None) => hub.whole()?,
        (Scope::Project(_), None) => Vec::new(),
    };
    let had = names.iter().any(|n| n == name);
    if had == yes {
        return Ok(Installed {
            file: manifest_file(home, scope),
            changed: false,
        });
    }
    if yes {
        names.push(name.to_string());
    } else {
        names.retain(|n| n != name);
    }
    let file = write_manifest(home, scope, &names)?;
    Ok(Installed {
        file,
        changed: true,
    })
}

// The hub skills that every agent gets.
pub fn global_names(home: &Home) -> Result<Vec<String>> {
    let hub = skills::names(&kit::skills_dir(home, Scope::User))?;
    Ok(match read_manifest(home, Scope::User)? {
        Some(global) => hub.into_iter().filter(|n| global.contains(n)).collect(),
        None => hub,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub commit: String,
    pub at: i64,
    pub author: String,
    pub subject: String,
}

fn relative(home: &Home, scope: Scope, name: &str) -> Result<String> {
    crate::docs::check_part(name)?;
    let at = kit::skills_dir(home, scope).join(name);
    Ok(at
        .strip_prefix(&home.root)
        .map_err(|e| Error::new(e.to_string()))?
        .to_string_lossy()
        .into_owned())
}

// Who changed a skill and when, the newest first, from the git history of
// the store or server.
pub fn history(home: &Home, scope: Scope, name: &str, limit: usize) -> Result<Vec<Change>> {
    let path = relative(home, scope, name)?;
    if !crate::git::head_exists(&home.root)? {
        return Ok(Vec::new());
    }
    let count = format!("-{}", limit.clamp(1, 500));
    let out = crate::git::run_offline(
        &home.root,
        &[
            "log",
            &count,
            "--format=%H%x1f%ct%x1f%an%x1f%s",
            "--",
            &path,
        ],
    )?;
    Ok(out
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('\u{1f}');
            Some(Change {
                commit: parts.next()?.to_string(),
                at: parts.next()?.parse().ok()?,
                author: parts.next()?.to_string(),
                subject: parts.next().unwrap_or_default().to_string(),
            })
        })
        .collect())
}

// A skill as it was at a commit of its history.
pub fn skill_at(home: &Home, scope: Scope, name: &str, commit: &str) -> Result<Skill> {
    let ok = (7..=64).contains(&commit.len()) && commit.bytes().all(|b| b.is_ascii_hexdigit());
    if !ok {
        return Err(Error::invalid(format!("{commit:?} is not a commit")));
    }
    let path = relative(home, scope, name)?;
    let listed = crate::git::run_offline(
        &home.root,
        &["ls-tree", "-r", "-z", "--full-tree", commit, "--", &path],
    )
    .map_err(|_| Error::not_found(format!("no commit {commit} in the history")))?;
    let mut files = Vec::new();
    for entry in listed.split('\0').filter(|e| !e.is_empty()) {
        let Some((meta, file)) = entry.split_once('\t') else {
            continue;
        };
        let mut meta = meta.split(' ');
        let mode = meta.next().unwrap_or_default();
        let blob = meta.nth(1).unwrap_or_default();
        let Some(rel) = file.strip_prefix(&format!("{path}/")) else {
            continue;
        };
        if rel.split('/').any(|part| part.starts_with('.')) {
            continue;
        }
        let bytes = crate::git::run_offline(&home.root, &["cat-file", "blob", blob])?;
        files.push(SkillFile {
            path: rel.to_string(),
            text: bytes,
            executable: mode == "100755",
        });
    }
    if files.is_empty() {
        return Err(Error::not_found(format!(
            "the skill {name} was not there at {commit}"
        )));
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let revision = Some(skill_revision(&files));
    Ok(Skill {
        name: name.to_string(),
        files,
        revision,
    })
}

// A line diff of two versions of a skill, file by file, at most `max`
// bytes: for a person who approves a change.
pub fn diff(before: Option<&Skill>, after: Option<&Skill>, max: usize) -> String {
    let empty = Vec::new();
    let old = before.map(|s| &s.files).unwrap_or(&empty);
    let new = after.map(|s| &s.files).unwrap_or(&empty);
    let mut paths: Vec<&str> = old
        .iter()
        .chain(new.iter())
        .map(|f| f.path.as_str())
        .collect();
    paths.sort();
    paths.dedup();
    let mut out = String::new();
    for path in paths {
        let a = old.iter().find(|f| f.path == path).map(|f| f.text.as_str());
        let b = new.iter().find(|f| f.path == path).map(|f| f.text.as_str());
        if a != b {
            out.push_str(&text_diff(path, a, b, usize::MAX));
        }
    }
    cut(out, max)
}

// A unified diff of one text, None being no file, at most `max` bytes.
pub fn text_diff(path: &str, before: Option<&str>, after: Option<&str>, max: usize) -> String {
    let text = similar::TextDiff::from_lines(before.unwrap_or(""), after.unwrap_or(""));
    let unified = text
        .unified_diff()
        .context_radius(2)
        .header(
            &before.map_or("/dev/null".to_string(), |_| format!("a/{path}")),
            &after.map_or("/dev/null".to_string(), |_| format!("b/{path}")),
        )
        .to_string();
    cut(unified, max)
}

fn cut(mut out: String, max: usize) -> String {
    if out.len() > max {
        let mut at = max.saturating_sub(40);
        while !out.is_char_boundary(at) {
            at -= 1;
        }
        out.truncate(at);
        out.push_str("\n… the rest of the diff is left out\n");
    }
    out
}

// The skills built into ag: the one about ag itself, and the one for an
// agent that leads a crew through ag mail. A server writes each into its
// hub when the hub never had it, and keeps it up to date with ag while no
// one has changed it. A person's edit, which replaces the whole folder,
// drops the mark, and from then on the skill is theirs. A deleted one stays
// deleted.
pub const BUILTIN: &str = "ag";
pub const CREW_LEAD: &str = "crew-lead";
pub const BUILTINS: &[&str] = &[BUILTIN, CREW_LEAD];
const BUILTIN_TEXT: &str = include_str!("../skills/ag/SKILL.md");
const CREW_LEAD_TEXT: &str = include_str!("../skills/crew-lead/SKILL.md");
// Hidden, so it is never part of the skill: the revision ag wrote.
const BUILTIN_MARK: &str = ".builtin";

pub fn builtin_files() -> Vec<SkillFile> {
    builtin_files_of(BUILTIN)
}

// The files of one built-in skill; none for a name that is not built in.
pub fn builtin_files_of(name: &str) -> Vec<SkillFile> {
    let text = match name {
        BUILTIN => BUILTIN_TEXT,
        CREW_LEAD => CREW_LEAD_TEXT,
        _ => return Vec::new(),
    };
    vec![SkillFile {
        path: "SKILL.md".to_string(),
        text: text.to_string(),
        executable: false,
    }]
}

// What seeding did, for the history's subject.
#[derive(Debug, PartialEq, Eq)]
pub enum Seeded {
    Added,
    Updated,
}

pub fn seed_builtin(home: &Home) -> Result<Option<Seeded>> {
    seed_builtin_named(home, BUILTIN)
}

pub fn seed_builtin_named(home: &Home, name: &str) -> Result<Option<Seeded>> {
    let scope = Scope::User;
    let files = builtin_files_of(name);
    if files.is_empty() {
        return Err(Error::invalid(format!(
            "{name} is not a skill built into ag"
        )));
    }
    let wanted = skill_revision(&files);
    let dir = kit::skills_dir(home, scope).join(name);
    let mark = dir.join(BUILTIN_MARK);
    let seeded = match current_revision(home, scope, name)? {
        None => {
            // A hub that had the skill once had it deleted on purpose.
            let had = !history(home, scope, name, 1).unwrap_or_default().is_empty();
            if dir.exists() || had {
                return Ok(None);
            }
            write_skill(home, scope, name, &files, Base::New)?;
            // Where a list names the global skills, the new one joins it.
            if read_manifest(home, scope)?.is_some() {
                install(home, scope, name, true)?;
            }
            Seeded::Added
        }
        Some(now) if now == wanted => return Ok(None),
        Some(now) => {
            let ours = std::fs::read_to_string(&mark).is_ok_and(|m| m.trim() == now);
            if !ours {
                return Ok(None);
            }
            write_skill(home, scope, name, &files, Base::Revision(&now))?;
            Seeded::Updated
        }
    };
    std::fs::write(&mark, format!("{wanted}\n")).map_err(|e| Error::io(&mark, e))?;
    Ok(Some(seeded))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(path: &Path) -> Home {
        Home {
            root: path.to_path_buf(),
        }
    }

    fn files(description: &str) -> Vec<SkillFile> {
        vec![
            SkillFile {
                path: "SKILL.md".into(),
                text: format!(
                    "---\nname: review\ndescription: {description}\n---\nRead the diff.\n"
                ),
                executable: false,
            },
            SkillFile {
                path: "scripts/run.sh".into(),
                text: "echo hi\n".into(),
                executable: true,
            },
        ]
    }

    #[test]
    fn a_deleted_skill_leaves_no_backup_that_passes_for_it() {
        let tmp = tempfile::tempdir().unwrap();
        let store = home(tmp.path());
        let text = files("Reviews a diff for bugs when asked.");
        let made = write_skill(&store, Scope::User, "review", &text, Base::New).unwrap();
        std::fs::create_dir(tmp.path().join("skills/.review.old")).unwrap();
        let base = Base::Revision(&made.revision);
        delete_skill(&store, Scope::User, "review", base).unwrap();
        assert!(read_index(&store, Scope::User).unwrap().skills.is_empty());
    }

    #[test]
    fn a_skill_is_written_against_the_revision_read() {
        let tmp = tempfile::tempdir().unwrap();
        let store = home(tmp.path());
        let first = files("Reviews a diff for bugs when asked.");
        let made = write_skill(&store, Scope::User, "review", &first, Base::New).unwrap();
        assert!(made.created && made.changed);
        assert!(tmp.path().join("skills/review/scripts/run.sh").is_file());
        let read = read_skill(&store, Scope::User, "review").unwrap();
        assert_eq!(read.revision.as_deref(), Some(made.revision.as_str()));

        assert!(write_skill(&store, Scope::User, "review", &first, Base::New).is_err());
        let second = files("Reviews a diff for bugs, and style, when asked.");
        let stale = write_skill(
            &store,
            Scope::User,
            "review",
            &second,
            Base::Revision("old"),
        );
        assert_eq!(stale.unwrap_err().kind(), crate::ErrorKind::Conflict);
        let edited = write_skill(
            &store,
            Scope::User,
            "review",
            &second,
            Base::Revision(&made.revision),
        )
        .unwrap();
        assert!(!edited.created && edited.changed);
        let same = write_skill(&store, Scope::User, "review", &second, Base::Any).unwrap();
        assert!(!same.changed);

        // A file the new version leaves out goes away.
        let only = vec![second[0].clone()];
        write_skill(&store, Scope::User, "review", &only, Base::Any).unwrap();
        assert!(!tmp.path().join("skills/review/scripts").exists());
        let index = read_index(&store, Scope::User).unwrap();
        assert_eq!(index.skills.len(), 1);
        assert_eq!(index.global, None);
    }

    #[test]
    fn a_skill_that_fails_the_check_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let store = home(tmp.path());
        let mut bad = files("");
        let e = write_skill(&store, Scope::User, "review", &bad, Base::Any).unwrap_err();
        assert!(e.to_string().contains("description is empty"), "{e}");
        bad[0].text =
            "---\nname: other\ndescription: Reviews a diff for bugs when asked.\n---\nx\n".into();
        let e = write_skill(&store, Scope::User, "review", &bad, Base::Any).unwrap_err();
        assert!(e.to_string().contains("must match"), "{e}");
        let e = write_skill(&store, Scope::User, "Review", &bad, Base::Any).unwrap_err();
        assert!(e.to_string().contains("lowercase"), "{e}");
        let escape = vec![
            files("Reviews a diff for bugs when asked.")[0].clone(),
            SkillFile {
                path: "../x".into(),
                text: "x".into(),
                executable: false,
            },
        ];
        assert!(write_skill(&store, Scope::User, "review", &escape, Base::Any).is_err());
        assert!(
            write_skill(
                &store,
                Scope::Project("ghost"),
                "review",
                &escape[..1],
                Base::Any
            )
            .is_err()
        );
        assert!(!tmp.path().join("skills/review").exists());
    }

    #[test]
    fn installs_live_in_small_manifests() {
        let tmp = tempfile::tempdir().unwrap();
        let store = home(tmp.path());
        std::fs::create_dir_all(store.project("myapp")).unwrap();
        let review = files("Reviews a diff for bugs when asked.");
        write_skill(&store, Scope::User, "review", &review, Base::Any).unwrap();
        let mut deploy = review.clone();
        deploy[0].text = deploy[0].text.replace("name: review", "name: deploy");
        write_skill(&store, Scope::User, "deploy", &deploy, Base::Any).unwrap();
        assert_eq!(global_names(&store).unwrap(), ["deploy", "review"]);

        // Taking one out of the global list keeps the rest global.
        assert!(
            install(&store, Scope::User, "deploy", false)
                .unwrap()
                .changed
        );
        assert_eq!(global_names(&store).unwrap(), ["review"]);
        assert!(
            !install(&store, Scope::User, "deploy", false)
                .unwrap()
                .changed
        );

        assert!(
            install(&store, Scope::Project("myapp"), "deploy", true)
                .unwrap()
                .changed
        );
        assert!(install(&store, Scope::Project("myapp"), "ghost", true).is_err());
        let index = read_index(&store, Scope::Project("myapp")).unwrap();
        assert_eq!(index.installed, ["deploy"]);

        // Deleting a hub skill takes it out of every list.
        let rev = read_skill(&store, Scope::User, "deploy")
            .unwrap()
            .revision
            .unwrap();
        delete_skill(&store, Scope::User, "deploy", Base::Revision(&rev)).unwrap();
        assert!(
            read_index(&store, Scope::Project("myapp"))
                .unwrap()
                .installed
                .is_empty()
        );
        assert!(delete_skill(&store, Scope::User, "deploy", Base::Any).is_err());
    }

    #[test]
    fn history_and_old_versions_come_from_git() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        crate::git::run(root, &["init", "--quiet"]).unwrap();
        let store = home(root);
        let commit = |msg: &str| {
            crate::git::run(root, &["add", "--all"]).unwrap();
            crate::git::run_with(
                root,
                &["-c", "commit.gpgSign=false", "commit", "--quiet", "-m", msg],
                &[
                    ("GIT_AUTHOR_NAME", "Ana"),
                    ("GIT_AUTHOR_EMAIL", "a@x"),
                    ("GIT_COMMITTER_NAME", "Ana"),
                    ("GIT_COMMITTER_EMAIL", "a@x"),
                ],
            )
            .unwrap();
            crate::git::head_id(root).unwrap().unwrap()
        };
        let v1 = files("Reviews a diff for bugs when asked.");
        write_skill(&store, Scope::User, "review", &v1, Base::Any).unwrap();
        let first = commit("first");
        let v2 = files("Reviews a diff for bugs and style when asked.");
        write_skill(&store, Scope::User, "review", &v2, Base::Any).unwrap();
        commit("second");

        let changes = history(&store, Scope::User, "review", 10).unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].subject, "second");
        assert_eq!(changes[1].author, "Ana");
        let old = skill_at(&store, Scope::User, "review", &first).unwrap();
        assert_eq!(old.revision, Some(skill_revision(&v1)));
        assert!(old.files.iter().any(|f| f.executable));
        let now = read_skill(&store, Scope::User, "review").unwrap();
        let shown = diff(Some(&old), Some(&now), 4000);
        assert!(
            shown.contains("-description: Reviews a diff for bugs when asked."),
            "{shown}"
        );
        assert!(shown.contains("+description: Reviews a diff for bugs and style when asked."));
        assert!(skill_at(&store, Scope::User, "review", "nothex").is_err());
    }

    #[test]
    fn the_ag_skill_is_seeded_once_and_kept_while_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        crate::git::run(root, &["init", "--quiet"]).unwrap();
        let store = home(root);
        std::fs::create_dir_all(root.join("user")).unwrap();
        std::fs::write(root.join("user/skills.toml"), "global = []\n").unwrap();
        let commit = || {
            crate::git::run(root, &["add", "--all"]).unwrap();
            crate::git::run_with(
                root,
                &["-c", "commit.gpgSign=false", "commit", "--quiet", "-m", "x"],
                &[
                    ("GIT_AUTHOR_NAME", "Ana"),
                    ("GIT_AUTHOR_EMAIL", "a@x"),
                    ("GIT_COMMITTER_NAME", "Ana"),
                    ("GIT_COMMITTER_EMAIL", "a@x"),
                ],
            )
            .unwrap();
        };

        assert_eq!(seed_builtin(&store).unwrap(), Some(Seeded::Added));
        assert!(check_files(BUILTIN, &builtin_files()).is_ok());
        assert_eq!(global_names(&store).unwrap(), [BUILTIN]);
        assert_eq!(seed_builtin(&store).unwrap(), None);
        commit();

        // An older ag wrote it, and no one changed it since: ag updates it.
        let mark = kit::skills_dir(&store, Scope::User)
            .join(BUILTIN)
            .join(BUILTIN_MARK);
        let older = vec![SkillFile {
            path: "SKILL.md".into(),
            text: "---\nname: ag\ndescription: Old words about ag.\n---\n".into(),
            executable: false,
        }];
        let now = skill_revision(&builtin_files());
        let written =
            write_skill(&store, Scope::User, BUILTIN, &older, Base::Revision(&now)).unwrap();
        std::fs::write(&mark, format!("{}\n", written.revision)).unwrap();
        assert_eq!(seed_builtin(&store).unwrap(), Some(Seeded::Updated));

        // A person's edit drops the mark: the skill is theirs from then on.
        let theirs = files("Ours now.");
        let theirs = vec![SkillFile {
            text: theirs[0].text.replace("name: review", "name: ag"),
            ..theirs[0].clone()
        }];
        write_skill(&store, Scope::User, BUILTIN, &theirs, Base::Revision(&now)).unwrap();
        assert!(!mark.exists());
        assert_eq!(seed_builtin(&store).unwrap(), None);

        // Deleted, it stays deleted.
        let rev = skill_revision(&theirs);
        delete_skill(&store, Scope::User, BUILTIN, Base::Revision(&rev)).unwrap();
        commit();
        assert_eq!(seed_builtin(&store).unwrap(), None);
        assert!(read_skill(&store, Scope::User, BUILTIN).is_err());
    }
}
