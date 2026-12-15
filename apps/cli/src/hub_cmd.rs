// Writing skills in the hub: a store, or the ag server when one is set up.
// The server is the one place a skill is written; each machine keeps a
// read-only copy. To change a skill, edit it here, or pull an editable copy
// into a folder and push it back. Each write names the version it was based
// on, so two people cannot silently overwrite each other.

use crate::agents_cmd::SkillsAction;
use ag_core::docs::{Base, Scope};
use ag_core::kit::{self, Skill, SkillFile};
use ag_core::remote::{Remote, SkillAnswer};
use ag_core::server::db::ApprovalState;
use ag_core::{Error, Home, Project, Result, hub};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

// The file an editable copy keeps beside the skill: which skill it is and
// the version it was copied at. Hidden, so it is never pushed as a file.
const RECORD: &str = ".ag-skill.toml";

#[derive(clap::Args, Debug, Clone, Default)]
pub struct Where {
    /// A hub skill, which every agent can get, rather than a project's own
    #[arg(long, conflicts_with = "project")]
    pub global: bool,
    /// The project, from any folder; by default the one you are in
    #[arg(long)]
    pub project: Option<String>,
}

impl Where {
    fn named(&self) -> bool {
        self.global || self.project.is_some()
    }

    // None for the hub, or the project's name.
    fn resolve(&self, cwd: &Path) -> Result<Option<String>> {
        if self.global {
            return Ok(None);
        }
        if let Some(project) = &self.project {
            ag_core::docs::check_part(project)?;
            return Ok(Some(project.clone()));
        }
        match Project::find_optional(cwd)? {
            Some(project) => Ok(Some(project.name)),
            None => Err(Error::invalid(
                "this folder is in no project: pass --global for a hub skill, or --project",
            )),
        }
    }
}

pub enum Hub<'a> {
    Store(&'a Home),
    Server(&'a Remote),
}

fn scope(project: Option<&str>) -> Scope<'_> {
    match project {
        Some(name) => Scope::Project(name),
        None => Scope::User,
    }
}

fn base(text: &str) -> Base<'_> {
    if text == "new" {
        Base::New
    } else {
        Base::Revision(text)
    }
}

impl Hub<'_> {
    fn read(&self, project: Option<&str>, name: &str) -> Result<Skill> {
        match self {
            Hub::Store(home) => hub::read_skill(home, scope(project), name),
            Hub::Server(remote) => remote.skill(project, name),
        }
    }

    fn read_at(&self, project: Option<&str>, name: &str, commit: &str) -> Result<Skill> {
        match self {
            Hub::Store(home) => hub::skill_at(home, scope(project), name, commit),
            Hub::Server(remote) => remote.skill_at(project, name, commit),
        }
    }

    fn history(&self, project: Option<&str>, name: &str) -> Result<Vec<hub::Change>> {
        match self {
            Hub::Store(home) => hub::history(home, scope(project), name, 200),
            Hub::Server(remote) => remote.skill_history(project, name),
        }
    }

    // `based_on` is the revision the writer read, or "new".
    fn put(
        &self,
        project: Option<&str>,
        name: &str,
        files: &[SkillFile],
        based_on: &str,
    ) -> Result<SkillAnswer> {
        let answer = match self {
            Hub::Store(home) => {
                let written = hub::write_skill(home, scope(project), name, files, base(based_on))?;
                SkillAnswer {
                    revision: Some(written.revision),
                    created: written.created,
                    changed: written.changed,
                    warnings: written.warnings,
                    ..SkillAnswer::default()
                }
            }
            Hub::Server(remote) => remote.put_skill(project, name, files, Some(based_on))?,
        };
        self.refreshed(project, &answer);
        Ok(answer)
    }

    fn delete(&self, project: Option<&str>, name: &str, based_on: &str) -> Result<SkillAnswer> {
        let answer = match self {
            Hub::Store(home) => {
                hub::delete_skill(home, scope(project), name, base(based_on))?;
                SkillAnswer {
                    changed: true,
                    ..SkillAnswer::default()
                }
            }
            Hub::Server(remote) => remote.delete_skill(project, name, based_on)?,
        };
        self.refreshed(project, &answer);
        Ok(answer)
    }

    fn install(&self, project: Option<&str>, name: &str, yes: bool) -> Result<SkillAnswer> {
        let answer = match self {
            Hub::Store(home) => {
                let installed = hub::install(home, scope(project), name, yes)?;
                SkillAnswer {
                    changed: installed.changed,
                    ..SkillAnswer::default()
                }
            }
            Hub::Server(remote) => remote.install_skill(project, name, yes)?,
        };
        self.refreshed(project, &answer);
        Ok(answer)
    }

    // After a write to the server, this machine's copy catches up, so the
    // agents here see the change at once. It is only a convenience: the
    // next session start fetches it anyway.
    fn refreshed(&self, project: Option<&str>, answer: &SkillAnswer) {
        if let Hub::Server(remote) = self
            && answer.approval.is_none()
            && answer.changed
        {
            let _ = remote.fetch_kit(project);
        }
    }
}

pub fn run(hub: &Hub, cwd: &Path, action: SkillsAction) -> Result<Vec<String>> {
    match action {
        SkillsAction::New {
            name,
            description,
            at,
        } => {
            let project = at.resolve(cwd)?;
            let files = vec![SkillFile {
                path: "SKILL.md".to_string(),
                text: template(&name, &description)?,
                executable: false,
            }];
            let answer = hub.put(project.as_deref(), &name, &files, "new")?;
            let mut lines = written(&answer, &name, project.as_deref(), "write")?;
            lines.push(format!(
                "change it with `ag skills edit {name}{}`",
                flag(project.as_deref(), at.named())
            ));
            Ok(lines)
        }
        SkillsAction::Show { name, commit, at } => {
            let project = at.resolve(cwd)?;
            let skill = match &commit {
                Some(commit) => hub.read_at(project.as_deref(), &name, commit)?,
                None => hub.read(project.as_deref(), &name)?,
            };
            Ok(shown(&skill))
        }
        SkillsAction::History { name, at } => {
            let project = at.resolve(cwd)?;
            let changes = hub.history(project.as_deref(), &name)?;
            if changes.is_empty() {
                return Ok(vec![format!("{name} has no history yet")]);
            }
            Ok(changes
                .iter()
                .map(|c| {
                    format!(
                        "{}  {}  {}  {}",
                        &c.commit[..c.commit.len().min(10)],
                        utc(c.at),
                        c.author,
                        c.subject
                    )
                })
                .collect())
        }
        SkillsAction::Edit { name, at } => {
            let project = at.resolve(cwd)?;
            edit(hub, project.as_deref(), &name)
        }
        SkillsAction::Pull { name, to, at } => {
            let project = at.resolve(cwd)?;
            let skill = hub.read(project.as_deref(), &name)?;
            let dir = to.unwrap_or_else(|| cwd.join(&name));
            copy(&dir, &skill, project.as_deref())?;
            Ok(vec![
                format!("{}: {name}, editable", dir.display()),
                format!("write it back with `ag skills push {}`", dir.display()),
            ])
        }
        SkillsAction::Push { path, at } => {
            let path = path.unwrap_or_else(|| cwd.to_path_buf());
            push(hub, cwd, &path, &at)
        }
        SkillsAction::Rm { name, at } => {
            let project = at.resolve(cwd)?;
            let skill = hub.read(project.as_deref(), &name)?;
            let revision = skill.revision.ok_or_else(|| {
                Error::new(format!(
                    "the server sent no version of {name}: update the server first"
                ))
            })?;
            let answer = hub.delete(project.as_deref(), &name, &revision)?;
            waiting(&answer, &format!("deleting {name}"))?;
            Ok(vec![format!(
                "deleted {}",
                label(&name, project.as_deref())
            )])
        }
        SkillsAction::Enable { name, at } => install(hub, cwd, &name, &at, true),
        SkillsAction::Disable { name, at } => install(hub, cwd, &name, &at, false),
        SkillsAction::List
        | SkillsAction::Link
        | SkillsAction::Install { .. }
        | SkillsAction::Check { .. } => Err(Error::new("not a hub command")),
    }
}

fn install(hub: &Hub, cwd: &Path, name: &str, at: &Where, yes: bool) -> Result<Vec<String>> {
    let project = at.resolve(cwd)?;
    let answer = hub.install(project.as_deref(), name, yes)?;
    let what = match (project.as_deref(), yes) {
        (None, true) => format!("giving every agent the hub skill {name}"),
        (None, false) => format!("taking the hub skill {name} from every agent"),
        (Some(p), true) => format!("installing the hub skill {name} in {p}"),
        (Some(p), false) => format!("taking the hub skill {name} out of {p}"),
    };
    waiting(&answer, &what)?;
    let line = match (project.as_deref(), yes, answer.changed) {
        (None, true, true) => format!("every agent now gets the hub skill {name}"),
        (None, true, false) => format!("every agent gets the hub skill {name} already"),
        (None, false, true) => format!("agents no longer get the hub skill {name} everywhere"),
        (None, false, false) => format!("the hub skill {name} was not given to every agent"),
        (Some(p), true, true) => format!("{p} now gets the hub skill {name}"),
        (Some(p), true, false) => format!("{p} gets the hub skill {name} already"),
        (Some(p), false, true) => format!("{p} no longer gets the hub skill {name}"),
        (Some(p), false, false) => format!("{p} did not get the hub skill {name}"),
    };
    Ok(vec![line])
}

// A change that waits for a person's yes stops here: nothing was written.
fn waiting(answer: &SkillAnswer, what: &str) -> Result<()> {
    let Some(approval) = &answer.approval else {
        return Ok(());
    };
    let mut message = answer
        .error
        .clone()
        .unwrap_or_else(|| format!("{what} waits for a yes"));
    if approval.state == ApprovalState::Pending {
        message.push_str(&format!(
            "\nquestion #{} waits for {}, who can approve it in the web view or with `ag approvals approve {}`; then run this again",
            approval.id, approval.person, approval.id
        ));
    }
    Err(Error::permission(message))
}

fn written(
    answer: &SkillAnswer,
    name: &str,
    project: Option<&str>,
    what: &str,
) -> Result<Vec<String>> {
    waiting(answer, &format!("this {what} of {name}"))?;
    let label = label(name, project);
    let mut lines = vec![match (answer.created, answer.changed) {
        (true, _) => format!("wrote {label}"),
        (false, true) => format!("changed {label}"),
        (false, false) => format!("{label} is already this"),
    }];
    lines.extend(answer.warnings.iter().map(|w| format!("warning: {w}")));
    Ok(lines)
}

fn label(name: &str, project: Option<&str>) -> String {
    match project {
        Some(project) => format!("the skill {name} of {project}"),
        None => format!("the hub skill {name}"),
    }
}

// The flag that names the scope again in a hint, when the user named it.
fn flag(project: Option<&str>, named: bool) -> String {
    match (project, named) {
        (None, _) => " --global".to_string(),
        (Some(p), true) => format!(" --project {p}"),
        (Some(_), false) => String::new(),
    }
}

fn template(name: &str, description: &str) -> Result<String> {
    ag_core::docs::check_part(name)?;
    let description = description.trim();
    if description.is_empty() || description.contains(['\n', '\r']) {
        return Err(Error::invalid(
            "a skill's description is one line that says what it is for and when to use it",
        ));
    }
    let plain = !description.contains(": ")
        && !description.contains(" #")
        && !description.starts_with(|c: char| "!&*[]{}|>'\"%@`#,?:-".contains(c));
    let description = if plain {
        description.to_string()
    } else {
        format!(
            "\"{}\"",
            description.replace('\\', "\\\\").replace('"', "\\\"")
        )
    };
    let title = name
        .split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    Ok(format!(
        "---\nname: {name}\ndescription: {description}\n---\n\n# {title}\n"
    ))
}

fn shown(skill: &Skill) -> Vec<String> {
    if let [only] = skill.files.as_slice()
        && only.path == "SKILL.md"
    {
        return vec![only.text.trim_end().to_string()];
    }
    let mut lines = Vec::new();
    for file in &skill.files {
        let mode = if file.executable { " (executable)" } else { "" };
        lines.push(format!("==> {}{mode} <==", file.path));
        lines.push(file.text.trim_end().to_string());
    }
    lines
}

#[derive(Serialize, Deserialize)]
struct Record {
    name: String,
    // Absent for a hub skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    // The version this copy started from, or "new".
    revision: String,
}

fn read_record(dir: &Path) -> Result<Option<Record>> {
    let path = dir.join(RECORD);
    match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text)
            .map(Some)
            .map_err(|e| Error::invalid(format!("{}: {e}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::io(&path, e)),
    }
}

fn write_record(dir: &Path, record: &Record) -> Result<()> {
    let text = toml::to_string(record).map_err(|e| Error::new(e.to_string()))?;
    let text = format!(
        "# Which skill this folder is a copy of, and the version it started from.\n\
         # `ag skills push` sends it back against that version.\n{text}"
    );
    let path = dir.join(RECORD);
    std::fs::write(&path, text).map_err(|e| Error::io(&path, e))
}

// Writes an editable copy of a skill, with its record, into a folder that
// does not exist yet or is empty.
fn copy(dir: &Path, skill: &Skill, project: Option<&str>) -> Result<()> {
    let revision = skill.revision.clone().ok_or_else(|| {
        Error::new(format!(
            "the server sent no version of {}: update the server first",
            skill.name
        ))
    })?;
    if let Ok(mut entries) = std::fs::read_dir(dir)
        && entries.next().is_some()
    {
        return Err(Error::conflict(format!(
            "{} is not empty: pick another folder with --to",
            dir.display()
        )));
    }
    std::fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
    for file in &skill.files {
        let path = dir.join(kit::safe_relative(&file.path)?);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
        }
        std::fs::write(&path, &file.text).map_err(|e| Error::io(&path, e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if file.executable { 0o755 } else { 0o644 };
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
                .map_err(|e| Error::io(&path, e))?;
        }
    }
    write_record(
        dir,
        &Record {
            name: skill.name.clone(),
            project: project.map(str::to_string),
            revision,
        },
    )
}

fn edit(hub: &Hub, project: Option<&str>, name: &str) -> Result<Vec<String>> {
    let skill = hub.read(project, name)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let dir = std::env::temp_dir().join(format!("ag-skill-{name}-{}-{stamp}", std::process::id()));
    copy(&dir, &skill, project)?;
    open_editor(&dir.join("SKILL.md"))?;
    let (files, skipped) = kit::read_folder(&dir)?;
    if Some(hub::skill_revision(&files)) == skill.revision {
        let _ = std::fs::remove_dir_all(&dir);
        return Ok(vec![format!("{} is unchanged", label(name, project))]);
    }
    let based_on = skill.revision.as_deref().unwrap_or("new");
    let kept = |e: Error| {
        Error::new(format!(
            "{e}\nyour copy is in {}: change it there and run `ag skills push {}`",
            dir.display(),
            dir.display()
        ))
    };
    let answer = hub.put(project, name, &files, based_on).map_err(kept)?;
    let mut lines = written(&answer, name, project, "change").map_err(kept)?;
    let _ = std::fs::remove_dir_all(&dir);
    lines.extend(skipped.into_iter().map(|s| format!("left out {s}")));
    Ok(lines)
}

fn open_editor(file: &Path) -> Result<()> {
    let editor = std::env::var("VISUAL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            std::env::var("EDITOR")
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
        .unwrap_or_else(|| "vi".to_string());
    // Through the shell, so an editor set as `code --wait` works.
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(file)
        .status()
        .map_err(|e| Error::new(format!("cannot start {editor}: {e}")))?;
    if !status.success() {
        return Err(Error::new(format!(
            "{editor} ended with {status}: nothing was written"
        )));
    }
    Ok(())
}

// Pushes one skill folder, or each skill folder in a folder.
fn push(hub: &Hub, cwd: &Path, path: &Path, at: &Where) -> Result<Vec<String>> {
    if !path.is_dir() {
        return Err(Error::not_found(format!(
            "{} is not a folder",
            path.display()
        )));
    }
    if path.join("SKILL.md").is_file() {
        return push_one(hub, cwd, path, at);
    }
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(path)
        .map_err(|e| Error::io(path, e))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("SKILL.md").is_file())
        .collect();
    dirs.sort();
    if dirs.is_empty() {
        return Err(Error::not_found(format!(
            "{} holds no SKILL.md, and no folder in it does",
            path.display()
        )));
    }
    let mut lines = Vec::new();
    let mut failed = Vec::new();
    for dir in dirs {
        match push_one(hub, cwd, &dir, at) {
            Ok(more) => lines.extend(more),
            Err(e) => failed.push(format!("{}: {e}", dir.display())),
        }
    }
    if !failed.is_empty() {
        lines.extend(failed);
        return Err(Error::new(lines.join("\n")));
    }
    Ok(lines)
}

fn push_one(hub: &Hub, cwd: &Path, dir: &Path, at: &Where) -> Result<Vec<String>> {
    let record = read_record(dir)?;
    let (name, project, based_on) = match &record {
        Some(record) => {
            if at.named() {
                let wanted = at.resolve(cwd)?;
                if wanted != record.project {
                    return Err(Error::conflict(format!(
                        "{} is a copy of {}: push it with no --global or --project",
                        dir.display(),
                        label(&record.name, record.project.as_deref())
                    )));
                }
            }
            (
                record.name.clone(),
                record.project.clone(),
                record.revision.clone(),
            )
        }
        None => {
            let name = std::fs::canonicalize(dir)
                .ok()
                .and_then(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()))
                .ok_or_else(|| Error::invalid(format!("{} has no name", dir.display())))?;
            (name, at.resolve(cwd)?, "new".to_string())
        }
    };
    let (files, skipped) = kit::read_folder(dir)?;
    let answer = hub.put(project.as_deref(), &name, &files, &based_on)?;
    let mut lines = written(&answer, &name, project.as_deref(), "push")?;
    if let Some(revision) = &answer.revision {
        write_record(
            dir,
            &Record {
                name: name.clone(),
                project: project.clone(),
                revision: revision.clone(),
            },
        )?;
    }
    lines.extend(skipped.into_iter().map(|s| format!("left out {s}")));
    Ok(lines)
}

// A time as UTC, to the minute.
pub(crate) fn utc(at: i64) -> String {
    let days = at.div_euclid(86_400);
    let secs = at.rem_euclid(86_400);
    // Days to a civil date, after Howard Hinnant's algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        secs / 3600,
        secs % 3600 / 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_as_utc() {
        assert_eq!(utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc(1_797_157_920), "2026-12-13 10:32 UTC");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00 UTC");
    }

    #[test]
    fn a_new_skill_starts_with_its_name_and_description() {
        let text = template("pdf-forms", "Fill PDF forms. Use for any form.").unwrap();
        assert!(text.starts_with("---\nname: pdf-forms\ndescription: Fill PDF forms."));
        assert!(text.contains("# Pdf Forms"));
        let quoted = template("x", "Note: quotes \"here\"").unwrap();
        assert!(quoted.contains("description: \"Note: quotes \\\"here\\\"\""));
        let files = [SkillFile {
            path: "SKILL.md".to_string(),
            text: quoted,
            executable: false,
        }];
        assert!(hub::check_files("x", &files).is_ok());
        assert!(template("x", "two\nlines").is_err());
    }
}
