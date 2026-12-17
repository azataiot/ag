// `ag migrate` moves a setup from the former names to ag. It adds or
// renames: the content of `az.toml` stays under its new name, or stays in
// place beside a copy, and the `az` command stays. The one removal is the
// list of global secrets, which moves from the project file into the
// person's own list on the ag server.
use crate::project::{CONFIG_FILE, LEGACY_CONFIG_FILE};
use crate::update::{LEGACY_NAME, NAME};
use crate::{Error, Project, Result};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    // `git mv` for a tracked file, a plain rename for another.
    RenameConfig {
        from: PathBuf,
        to: PathBuf,
        tracked: bool,
    },
    CopyConfig {
        from: PathBuf,
        to: PathBuf,
    },
    // A link named `ag` beside the `az` that runs.
    LinkCommand {
        link: PathBuf,
        target: String,
    },
    // `[secrets] global` of the project file moves into the person's list
    // on the ag server.
    MoveAllowList {
        file: PathBuf,
        project: String,
        names: Vec<String>,
    },
}

// Where a moved list goes: the person's own lists on the ag server. The
// names are added, so a list there is never shortened.
pub trait AllowLists {
    fn add(&self, project: &str, names: &[String]) -> Result<()>;
}

impl AllowLists for crate::remote::Remote {
    fn add(&self, project: &str, names: &[String]) -> Result<()> {
        self.change_allowed_globals(project, names, &[]).map(|_| ())
    }
}

#[derive(Debug, Default)]
pub struct Plan {
    pub steps: Vec<Step>,
    // What migrate leaves to the owner, such as an `az.toml` that an
    // `ag.toml` beside it hides.
    pub notes: Vec<String>,
}

impl Step {
    pub fn describe(&self) -> String {
        match self {
            Step::RenameConfig { from, to, tracked } => format!(
                "rename {} to {}{}",
                from.display(),
                to.display(),
                if *tracked { " with git mv" } else { "" }
            ),
            Step::CopyConfig { from, to } => format!(
                "copy {} to {}, and keep {}",
                from.display(),
                to.display(),
                from.display()
            ),
            Step::LinkCommand { link, target } => {
                format!("link {} to {target}", link.display())
            }
            Step::MoveAllowList {
                file,
                project,
                names,
                ..
            } => format!(
                "move [secrets] global of {} ({}) into your list of {project} on the ag server, and remove it from the file",
                file.display(),
                names.join(", ")
            ),
        }
    }
}

// `exe` is the path that the command runs from, as it was called. `server`
// says whether this machine uses an ag server, where a list goes.
pub fn plan(cwd: &Path, exe: Option<&Path>, keep: bool, server: bool) -> Result<Plan> {
    let mut plan = Plan::default();
    match Project::find_optional(cwd)? {
        None => plan.notes.push(format!(
            "no {CONFIG_FILE} or {LEGACY_CONFIG_FILE} in {} or any parent folder: no project file to move",
            cwd.display()
        )),
        Some(project) => {
            let file = if project.is_legacy() {
                let from = project.file.clone();
                let to = project.root.join(CONFIG_FILE);
                plan.steps.push(if keep {
                    Step::CopyConfig {
                        from,
                        to: to.clone(),
                    }
                } else {
                    let tracked = is_tracked(&project.root, LEGACY_CONFIG_FILE);
                    Step::RenameConfig {
                        from,
                        to: to.clone(),
                        tracked,
                    }
                });
                to
            } else {
                plan.notes.extend(project.file_notice());
                project.file.clone()
            };
            let names = project.listed_globals();
            if names.is_empty() {
            } else if server {
                plan.steps.push(Step::MoveAllowList {
                    file,
                    project: project.name.clone(),
                    names,
                });
            } else {
                plan.notes.push(format!(
                    "{} lists global secrets, but this machine uses no ag server: run `ag remote set <url>`, then `ag migrate` again",
                    project.file.display()
                ));
            }
        }
    }
    if let Some(step) = exe.and_then(link_step) {
        plan.steps.push(step);
    }
    Ok(plan)
}

fn link_step(exe: &Path) -> Option<Step> {
    let name = exe.file_name()?.to_str()?;
    if name != LEGACY_NAME {
        return None;
    }
    let link = exe.with_file_name(NAME);
    std::fs::symlink_metadata(&link)
        .is_err()
        .then(|| Step::LinkCommand {
            link,
            target: LEGACY_NAME.to_string(),
        })
}

fn is_tracked(root: &Path, file: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "--error-unmatch", "--", file])
        .output()
        .is_ok_and(|out| out.status.success())
}

// `lists` is the ag server, which a plan with a list to move needs.
pub fn apply(plan: &Plan, lists: Option<&dyn AllowLists>) -> Result<Vec<String>> {
    let mut done = Vec::new();
    for step in &plan.steps {
        match step {
            Step::RenameConfig { from, to, tracked } => rename(from, to, *tracked)?,
            Step::CopyConfig { from, to } => copy(from, to)?,
            Step::LinkCommand { link, target } => {
                std::os::unix::fs::symlink(target, link).map_err(|e| Error::io(link, e))?
            }
            Step::MoveAllowList { file, project, .. } => {
                let lists = lists.ok_or_else(|| {
                    Error::new(
                        "moving a list of global secrets needs an ag server: run `ag remote set <url>`",
                    )
                })?;
                move_allow_list(file, lists, project)?
            }
        }
        done.push(step.describe());
    }
    Ok(done)
}

// The names come from the file as it is now, not as it was at the plan, so
// a name added in the meantime moves too. The server takes the names first:
// a failure after that leaves them in both places, never in neither.
fn move_allow_list(file: &Path, lists: &dyn AllowLists, project: &str) -> Result<()> {
    let (mut doc, names) = read_allow_list(file, project)?;
    lists.add(project, &names)?;
    let empty = match doc.get_mut("secrets").and_then(|s| s.as_table_like_mut()) {
        Some(secrets) => {
            secrets.remove("global");
            secrets.is_empty()
        }
        None => false,
    };
    if empty {
        doc.remove("secrets");
    }
    crate::docs::write_atomic(file, &doc.to_string())
}

// The project file as it is now, and the names of its list. A project
// that another name took in the meantime stops the move, so its names
// never reach the list of the planned project.
fn read_allow_list(file: &Path, project: &str) -> Result<(toml_edit::DocumentMut, Vec<String>)> {
    let text = std::fs::read_to_string(file).map_err(|e| Error::io(file, e))?;
    let doc = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| Error::new(format!("{} is not valid TOML: {e}", file.display())))?;
    let name = doc
        .get("project")
        .and_then(|p| p.as_table_like())
        .and_then(|p| p.get("name"))
        .and_then(|n| n.as_str());
    if name != Some(project) {
        return Err(Error::conflict(format!(
            "{} no longer names the project {project}, so nothing was moved: run `ag migrate` again",
            file.display()
        )));
    }
    let wrong = || {
        Error::new(format!(
            "[secrets] global of {} is not a list of secret names",
            file.display()
        ))
    };
    let mut names = Vec::new();
    if let Some(list) = doc
        .get("secrets")
        .and_then(|s| s.as_table_like())
        .and_then(|s| s.get("global"))
    {
        for name in list.as_array().ok_or_else(wrong)? {
            let name = name.as_str().ok_or_else(wrong)?;
            crate::secrets::store::check_name(name)?;
            names.push(name.to_string());
        }
    }
    Ok((doc, names))
}

fn refuse_existing(to: &Path) -> Result<()> {
    if std::fs::symlink_metadata(to).is_ok() {
        return Err(Error::conflict(format!(
            "{} exists, so nothing was changed",
            to.display()
        )));
    }
    Ok(())
}

fn rename(from: &Path, to: &Path, tracked: bool) -> Result<()> {
    refuse_existing(to)?;
    if tracked {
        let root = from.parent().unwrap_or(Path::new("."));
        let out = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["mv", "--", LEGACY_CONFIG_FILE, CONFIG_FILE])
            .output()
            .map_err(|e| Error::new(format!("cannot run git: {e}")))?;
        if !out.status.success() {
            return Err(Error::new(format!(
                "git mv {LEGACY_CONFIG_FILE} {CONFIG_FILE} failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        return Ok(());
    }
    // A hard link refuses a name that exists, so a file that appears in the
    // meantime is never replaced. The old name goes only once the new one
    // holds the file.
    std::fs::hard_link(from, to).map_err(|e| Error::io(to, e))?;
    std::fs::remove_file(from).map_err(|e| Error::io(from, e))
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    let bytes = std::fs::read(from).map_err(|e| Error::io(from, e))?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => {
                Error::conflict(format!("{} exists, so nothing was changed", to.display()))
            }
            _ => Error::io(to, e),
        })?;
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| Error::io(to, e))
}

// The one-line notice for a name that still works but is on its way out.
pub fn command_notice(invoked: &str) -> String {
    format!(
        "note: {invoked} is the former name of {NAME} and will go in a later release. Run `{invoked} migrate` to switch this machine and project to {NAME}"
    )
}

pub fn config_notice(project: &Project, invoked: &str) -> Option<String> {
    project.is_legacy().then(|| {
        format!(
            "note: {} uses the former name {LEGACY_CONFIG_FILE}. Run `{invoked} migrate` to rename it to {CONFIG_FILE}",
            project.root.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_util::unique_tag;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ag-migrate-{name}-{}", unique_tag()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const TEXT: &str = "[project]\nname = \"myapp\"\n";

    // The lists on an ag server, kept in memory.
    #[derive(Default)]
    struct Lists(std::cell::RefCell<std::collections::BTreeMap<String, Vec<String>>>);

    impl AllowLists for Lists {
        fn add(&self, project: &str, names: &[String]) -> Result<()> {
            let mut lists = self.0.borrow_mut();
            let list = lists.entry(project.to_string()).or_default();
            for name in names {
                if !list.contains(name) {
                    list.push(name.clone());
                }
            }
            Ok(())
        }
    }

    impl Lists {
        fn of(&self, project: &str) -> Vec<String> {
            self.0.borrow().get(project).cloned().unwrap_or_default()
        }
    }

    #[test]
    fn a_legacy_file_is_renamed_and_keeps_its_bytes() {
        let dir = folder("rename");
        std::fs::write(dir.join(LEGACY_CONFIG_FILE), TEXT).unwrap();
        let plan = plan(&dir, None, false, false).unwrap();
        assert_eq!(plan.steps.len(), 1);
        assert!(
            dir.join(LEGACY_CONFIG_FILE).is_file(),
            "a plan changes nothing"
        );
        apply(&plan, None).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join(CONFIG_FILE)).unwrap(),
            TEXT
        );
        assert!(!dir.join(LEGACY_CONFIG_FILE).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keep_copies_and_leaves_the_legacy_file() {
        let dir = folder("keep");
        std::fs::write(dir.join(LEGACY_CONFIG_FILE), TEXT).unwrap();
        apply(&plan(&dir, None, true, false).unwrap(), None).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join(CONFIG_FILE)).unwrap(),
            TEXT
        );
        assert_eq!(
            std::fs::read_to_string(dir.join(LEGACY_CONFIG_FILE)).unwrap(),
            TEXT
        );
        let project = Project::find(&dir).unwrap();
        assert!(!project.is_legacy(), "ag.toml comes first");
        assert!(project.file_notice().unwrap().contains("is ignored"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keep_moves_the_list_out_of_the_copy_and_leaves_the_legacy_file() {
        let dir = folder("keep-list");
        let lists = Lists::default();
        let listed = "[project]\nname = \"myapp\"\n\n[secrets]\nglobal = [\"SHARED_TOKEN\"]\n";
        std::fs::write(dir.join(LEGACY_CONFIG_FILE), listed).unwrap();
        let plan = plan(&dir, None, true, true).unwrap();
        assert_eq!(plan.steps.len(), 2);
        assert!(lists.of("myapp").is_empty());
        apply(&plan, Some(&lists)).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join(CONFIG_FILE)).unwrap(),
            TEXT
        );
        assert_eq!(
            std::fs::read_to_string(dir.join(LEGACY_CONFIG_FILE)).unwrap(),
            listed
        );
        assert_eq!(lists.of("myapp"), ["SHARED_TOKEN"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_name_added_after_the_plan_moves_too() {
        let dir = folder("late-name");
        let lists = Lists::default();
        let with =
            |names: &str| format!("[project]\nname = \"myapp\"\n\n[secrets]\nglobal = [{names}]\n");
        std::fs::write(dir.join(CONFIG_FILE), with("\"ALPHA_TOKEN\"")).unwrap();
        let plan = plan(&dir, None, false, true).unwrap();
        std::fs::write(
            dir.join(CONFIG_FILE),
            with("\"ALPHA_TOKEN\", \"BETA_TOKEN\""),
        )
        .unwrap();
        apply(&plan, Some(&lists)).unwrap();
        assert_eq!(lists.of("myapp"), ["ALPHA_TOKEN", "BETA_TOKEN"]);
        assert_eq!(
            std::fs::read_to_string(dir.join(CONFIG_FILE)).unwrap(),
            TEXT
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_project_renamed_after_the_plan_stops_the_move() {
        let dir = folder("renamed");
        let lists = Lists::default();
        std::fs::write(
            dir.join(CONFIG_FILE),
            "[project]\nname = \"myapp\"\n\n[secrets]\nglobal = [\"ALPHA_TOKEN\"]\n",
        )
        .unwrap();
        let plan = plan(&dir, None, false, true).unwrap();
        let other = "[project]\nname = \"other\"\n\n[secrets]\nglobal = [\"BETA_TOKEN\"]\n";
        std::fs::write(dir.join(CONFIG_FILE), other).unwrap();
        assert!(apply(&plan, Some(&lists)).is_err());
        assert_eq!(
            std::fs::read_to_string(dir.join(CONFIG_FILE)).unwrap(),
            other
        );
        assert!(lists.of("myapp").is_empty());
        assert!(lists.of("other").is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_list_without_a_server_is_a_note() {
        let dir = folder("no-store");
        std::fs::write(
            dir.join(CONFIG_FILE),
            "[project]\nname = \"myapp\"\n\n[secrets]\nglobal = [\"SHARED_TOKEN\"]\n",
        )
        .unwrap();
        let plan = plan(&dir, None, false, false).unwrap();
        assert!(plan.steps.is_empty());
        assert!(
            plan.notes.iter().any(|n| n.contains("ag remote set")),
            "{:?}",
            plan.notes
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_that_appears_before_the_rename_is_never_replaced() {
        let dir = folder("race");
        std::fs::write(dir.join(LEGACY_CONFIG_FILE), TEXT).unwrap();
        let plan = plan(&dir, None, false, false).unwrap();
        std::fs::write(dir.join(CONFIG_FILE), "[project]\nname = \"other\"\n").unwrap();
        assert!(apply(&plan, None).is_err());
        assert_eq!(
            std::fs::read_to_string(dir.join(LEGACY_CONFIG_FILE)).unwrap(),
            TEXT
        );
        assert!(
            std::fs::read_to_string(dir.join(CONFIG_FILE))
                .unwrap()
                .contains("other")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_project_on_ag_toml_needs_no_step() {
        let dir = folder("done");
        std::fs::write(dir.join(CONFIG_FILE), TEXT).unwrap();
        let plan = plan(&dir, None, false, false).unwrap();
        assert!(plan.steps.is_empty() && plan.notes.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_az_command_gets_an_ag_link_beside_it_once() {
        let dir = folder("link");
        let az = dir.join(LEGACY_NAME);
        std::fs::write(&az, "").unwrap();
        let first = plan(&dir, Some(&az), false, false).unwrap();
        assert_eq!(
            first.steps,
            vec![Step::LinkCommand {
                link: dir.join(NAME),
                target: LEGACY_NAME.to_string()
            }]
        );
        apply(&first, None).unwrap();
        assert_eq!(
            std::fs::read_link(dir.join(NAME)).unwrap(),
            PathBuf::from(LEGACY_NAME)
        );
        assert!(
            plan(&dir, Some(&az), false, false)
                .unwrap()
                .steps
                .is_empty()
        );
        assert!(
            plan(&dir, Some(&dir.join(NAME)), false, false)
                .unwrap()
                .steps
                .is_empty()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
