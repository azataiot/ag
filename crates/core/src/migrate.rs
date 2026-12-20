// `ag migrate` moves a setup from the former names to ag. It moves this
// machine's cache from `~/.a3t` to `~/.ag/store`, renames a repo's link
// `./a3t` to `./.ag`, points the agents' memory links that led into the
// former cache at the new one, relinks the repo's skill links that led
// into the former cache, and adds an `ag` link beside an `az` command. The one removal is the list of global secrets, which moves from
// the project file into the person's own list on the ag server.
use crate::home::{FOLDER, LEGACY_FOLDER};
use crate::init::{LEGACY_LINK_NAME, LINK_NAME};
use crate::update::{LEGACY_NAME, NAME};
use crate::{Error, Project, Result};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    // The cache at its former place moves to its new one.
    MoveCache {
        from: PathBuf,
        to: PathBuf,
    },
    // A repo's link `./a3t` becomes `./.ag`, to `target`.
    RenameRepoLink {
        repo: PathBuf,
        target: PathBuf,
    },
    // A repo's link `./a3t` goes, as `./.ag` is there.
    DropRepoLink {
        repo: PathBuf,
    },
    // A link that led into the former cache leads into the new one.
    Relink {
        link: PathBuf,
        from: PathBuf,
        to: PathBuf,
    },
    // The repo's skill links that lead nowhere or into the former cache
    // are made again from the ag server's skills of the project.
    RelinkSkills {
        repo: PathBuf,
        project: String,
        links: Vec<PathBuf>,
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

// Where the skills of a project come from: the ag server, through this
// machine's copy of them. The lines say what changed.
pub trait SkillLinks {
    fn link(&self, project: &str, repo: &Path) -> Result<Vec<String>>;
}

impl SkillLinks for crate::remote::Remote {
    fn link(&self, project: &str, repo: &Path) -> Result<Vec<String>> {
        let mut lines = self.fetch_kit(Some(project))?;
        lines.extend(crate::skills::link(&self.mirror(), project, repo)?);
        Ok(lines)
    }
}

#[derive(Debug, Default)]
pub struct Plan {
    pub steps: Vec<Step>,
    // What migrate leaves to the owner, such as a cache at both places.
    pub notes: Vec<String>,
}

// This machine as migrate sees it: the home folder, and the cache that
// AG_HOME (or its former name A3T_HOME) names, if one does. A named cache is
// the owner's choice, so it never moves.
#[derive(Debug, Clone)]
pub struct Machine {
    pub user_home: PathBuf,
    pub named_cache: Option<PathBuf>,
}

impl Machine {
    pub fn locate() -> Result<Machine> {
        let named_cache = crate::env::var_os(crate::home::HOME_ENV)
            .map(|dir| std::path::absolute(PathBuf::from(dir)))
            .transpose()?;
        Ok(Machine {
            user_home: crate::home::user_home()?,
            named_cache,
        })
    }

    fn former_cache(&self) -> PathBuf {
        self.user_home.join(LEGACY_FOLDER)
    }

    fn new_cache(&self) -> PathBuf {
        self.user_home.join(FOLDER)
    }
}

impl Step {
    pub fn describe(&self) -> String {
        match self {
            Step::MoveCache { from, to } => {
                format!(
                    "move this machine's cache {} to {}",
                    from.display(),
                    to.display()
                )
            }
            Step::RenameRepoLink { repo, target } => format!(
                "rename the link {} to {}, to {}",
                repo.join(LEGACY_LINK_NAME).display(),
                repo.join(LINK_NAME).display(),
                target.display()
            ),
            Step::DropRepoLink { repo } => format!(
                "remove the link {}, as {} is there",
                repo.join(LEGACY_LINK_NAME).display(),
                repo.join(LINK_NAME).display()
            ),
            Step::Relink { link, to, .. } => {
                format!("point the link {} to {}", link.display(), to.display())
            }
            Step::RelinkSkills {
                repo,
                project,
                links,
            } => {
                let names: Vec<String> = links
                    .iter()
                    .map(|l| l.strip_prefix(repo).unwrap_or(l).display().to_string())
                    .collect();
                format!(
                    "link the skills of {project} again in {}, in place of the links that lead nowhere or into ~/{LEGACY_FOLDER}: {}",
                    repo.display(),
                    names.join(", ")
                )
            }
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

fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

// `exe` is the path that the command runs from, as it was called. `server`
// says whether this machine uses an ag server, where a list goes.
pub fn plan(cwd: &Path, exe: Option<&Path>, machine: &Machine, server: bool) -> Result<Plan> {
    let mut plan = Plan::default();
    let former = machine.former_cache();
    // The cache that ag uses once the plan is done.
    let cache = match &machine.named_cache {
        Some(named) => named.clone(),
        None => {
            let new = machine.new_cache();
            match (exists(&former), exists(&new)) {
                (true, false) => plan.steps.push(Step::MoveCache {
                    from: former.clone(),
                    to: new.clone(),
                }),
                (true, true) => plan.notes.push(format!(
                    "{} and {} both exist, so neither is moved: ag uses {}. Keep the one you need, move the other away, then run `ag migrate` again",
                    former.display(),
                    new.display(),
                    new.display()
                )),
                _ => {}
            }
            new
        }
    };
    // A link into the former cache leads to the same place in the new one.
    let moved = |target: &Path| -> PathBuf {
        match target.strip_prefix(&former) {
            Ok(rest) if machine.named_cache.is_none() => cache.join(rest),
            _ => target.to_path_buf(),
        }
    };
    let project = match Project::find_optional(cwd) {
        Ok(project) => project,
        Err(e) => {
            plan.notes.push(e.to_string());
            None
        }
    };
    if let Some(project) = &project {
        let old = project.root.join(LEGACY_LINK_NAME);
        if let Ok(target) = std::fs::read_link(&old) {
            let repo = project.root.clone();
            plan.steps.push(if exists(&project.root.join(LINK_NAME)) {
                Step::DropRepoLink { repo }
            } else {
                Step::RenameRepoLink {
                    repo,
                    target: moved(&target),
                }
            });
        }
    }
    if let Some(project) = &project {
        let links: Vec<PathBuf> = crate::skills::AGENT_DIRS
            .iter()
            .flat_map(|base| {
                let dir = project.root.join(base);
                crate::skills::stale_links(&dir, Some(&former))
                    .into_iter()
                    .map(move |(name, _)| dir.join(name))
            })
            .collect();
        if links.is_empty() {
        } else if server {
            plan.steps.push(Step::RelinkSkills {
                repo: project.root.clone(),
                project: project.name.clone(),
                links,
            });
        } else {
            plan.notes.push(format!(
                "{} skill links in {} lead nowhere or into ~/{LEGACY_FOLDER}, but this machine uses no ag server, where skills come from: run `ag remote set <url>`, then `ag skills link`",
                links.len(),
                project.root.display()
            ));
        }
    }
    if machine.named_cache.is_none() {
        for link in memory_links(&machine.user_home) {
            if let Ok(target) = std::fs::read_link(&link)
                && target.starts_with(&former)
            {
                let to = moved(&target);
                plan.steps.push(Step::Relink {
                    link,
                    from: target,
                    to,
                });
            }
        }
    }
    if let Some(project) = &project {
        let names = project.listed_globals();
        if names.is_empty() {
        } else if server {
            plan.steps.push(Step::MoveAllowList {
                file: project.file.clone(),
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
    if let Some(step) = exe.and_then(link_step) {
        plan.steps.push(step);
    }
    if plan
        .steps
        .iter()
        .any(|step| matches!(step, Step::MoveCache { .. }))
    {
        plan.notes.push(format!(
            "other repos keep their link ./{LEGACY_LINK_NAME}, and their skill links into ~/{LEGACY_FOLDER}, until `ag init`, the next session start or `ag migrate` in that repo replaces them"
        ));
        plan.notes.push(
            "if you ran `ag hooks install --permissions`, run it again so that the agents may use the new place of the cache".to_string(),
        );
    }
    Ok(plan)
}

// The agents' memory folders that `ag memory link` may have linked into the
// cache: Claude's of each checkout, and Codex's and Grok's.
fn memory_links(user_home: &Path) -> Vec<PathBuf> {
    use crate::memory::Agent;
    let mut links = Vec::new();
    if let Ok(entries) = std::fs::read_dir(
        crate::hooks_install::Agent::Claude
            .config_dir(user_home)
            .join("projects"),
    ) {
        let mut found: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path().join("memory"))
            .filter(|link| is_link(link))
            .collect();
        found.sort();
        links.extend(found);
    }
    for agent in [Agent::Codex, Agent::Grok] {
        if let Ok(link) = crate::memory::native_in(agent, None, user_home)
            && is_link(&link)
        {
            links.push(link);
        }
    }
    links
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

// `lists` and `skills` are the ag server, which a plan with a list to move
// or skills to link needs.
pub fn apply(
    plan: &Plan,
    lists: Option<&dyn AllowLists>,
    skills: Option<&dyn SkillLinks>,
) -> Result<Vec<String>> {
    let mut done = Vec::new();
    for step in &plan.steps {
        if let Step::RelinkSkills { repo, project, .. } = step {
            let skills = skills.ok_or_else(|| {
                Error::new(
                    "linking a project's skills needs an ag server: run `ag remote set <url>`",
                )
            })?;
            let lines = skills.link(project, repo)?;
            done.push(step.describe());
            done.extend(
                lines
                    .into_iter()
                    .filter(|l| l != "skills: nothing to change"),
            );
            continue;
        }
        match step {
            Step::MoveCache { from, to } => move_cache(from, to)?,
            Step::RenameRepoLink { repo, target } => rename_repo_link(repo, target)?,
            Step::DropRepoLink { repo } => {
                crate::init::drop_legacy_link(repo)?;
            }
            Step::Relink { link, from, to } => relink(link, from, to)?,
            Step::RelinkSkills { .. } => unreachable!("linked above"),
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

fn refuse_existing(to: &Path) -> Result<()> {
    if exists(to) {
        return Err(Error::conflict(format!(
            "{} exists, so nothing was changed",
            to.display()
        )));
    }
    Ok(())
}

// A rename keeps the cache whole, on the one file system of the home folder.
// A rename onto an empty folder would replace it, so a folder that appeared
// since the plan stops the move.
fn move_cache(from: &Path, to: &Path) -> Result<()> {
    refuse_existing(to)?;
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
    }
    std::fs::rename(from, to).map_err(|e| {
        Error::new(format!(
            "cannot move {} to {}: {e}. Nothing was moved",
            from.display(),
            to.display()
        ))
    })
}

// The new link comes first and the former one goes after, so a repo is
// never left with neither.
fn rename_repo_link(repo: &Path, target: &Path) -> Result<()> {
    let link = repo.join(LINK_NAME);
    refuse_existing(&link)?;
    std::os::unix::fs::symlink(target, &link).map_err(|e| Error::io(&link, e))?;
    crate::init::ignore_link(repo, LINK_NAME)?;
    crate::init::drop_legacy_link(repo)?;
    Ok(())
}

// A link that changed since the plan is someone else's now, so it stays.
fn relink(link: &Path, from: &Path, to: &Path) -> Result<()> {
    if std::fs::read_link(link).ok().as_deref() != Some(from) {
        return Err(Error::conflict(format!(
            "{} changed since the plan, so it was not touched",
            link.display()
        )));
    }
    std::fs::remove_file(link).map_err(|e| Error::io(link, e))?;
    std::os::unix::fs::symlink(to, link).map_err(|e| Error::io(link, e))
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

// The one-line notice for a name that still works but is on its way out.
pub fn command_notice(invoked: &str) -> String {
    format!(
        "note: {invoked} is the former name of {NAME} and will go in a later release. Run `{invoked} migrate` to switch this machine and project to {NAME}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::CONFIG_FILE;

    const TEXT: &str = "[project]\nname = \"myapp\"\n";

    // A home folder and a repo in a temporary folder, with no cache yet.
    struct Fixture {
        _tmp: tempfile::TempDir,
        machine: Machine,
        repo: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let user_home = tmp.path().join("home");
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&user_home).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join(CONFIG_FILE), TEXT).unwrap();
        Fixture {
            _tmp: tmp,
            machine: Machine {
                user_home,
                named_cache: None,
            },
            repo,
        }
    }

    impl Fixture {
        fn former(&self) -> PathBuf {
            self.machine.user_home.join(LEGACY_FOLDER)
        }

        fn current(&self) -> PathBuf {
            self.machine.user_home.join(FOLDER)
        }

        fn plan(&self) -> Plan {
            plan(&self.repo, None, &self.machine, false).unwrap()
        }

        // An old setup: the cache at ~/.a3t and the repo's link ./a3t into it.
        fn old_setup(&self) {
            std::fs::create_dir_all(self.former().join("projects/myapp/memory")).unwrap();
            std::fs::write(self.former().join("projects/myapp/memory/note.md"), "x").unwrap();
            std::os::unix::fs::symlink(
                self.former().join("projects/myapp"),
                self.repo.join(LEGACY_LINK_NAME),
            )
            .unwrap();
        }
    }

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
    fn the_former_cache_and_the_repo_link_move_once() {
        let f = fixture();
        f.old_setup();
        let plan = f.plan();
        assert_eq!(
            plan.steps,
            vec![
                Step::MoveCache {
                    from: f.former(),
                    to: f.current()
                },
                Step::RenameRepoLink {
                    repo: f.repo.clone(),
                    target: f.current().join("projects/myapp")
                },
            ]
        );
        assert!(f.former().is_dir(), "a plan changes nothing");
        apply(&plan, None, None).unwrap();
        assert!(!exists(&f.former()));
        assert_eq!(
            std::fs::read_to_string(f.current().join("projects/myapp/memory/note.md")).unwrap(),
            "x"
        );
        assert!(!exists(&f.repo.join(LEGACY_LINK_NAME)));
        assert_eq!(
            std::fs::read_to_string(f.repo.join(LINK_NAME).join("memory/note.md")).unwrap(),
            "x"
        );
        let again = f.plan();
        assert!(
            again.steps.is_empty() && again.notes.is_empty(),
            "{again:?}"
        );
    }

    #[test]
    fn a_cache_at_both_places_is_never_moved() {
        let f = fixture();
        f.old_setup();
        std::fs::create_dir_all(f.current().join("projects")).unwrap();
        let plan = f.plan();
        assert!(
            !plan
                .steps
                .iter()
                .any(|s| matches!(s, Step::MoveCache { .. })),
            "{plan:?}"
        );
        assert!(
            plan.notes.iter().any(|n| n.contains("both exist")),
            "{:?}",
            plan.notes
        );
        // The repo link leads into the cache in use.
        assert!(plan.steps.contains(&Step::RenameRepoLink {
            repo: f.repo.clone(),
            target: f.current().join("projects/myapp")
        }));
        apply(&plan, None, None).unwrap();
        assert!(f.former().join("projects/myapp/memory/note.md").is_file());
    }

    #[test]
    fn a_move_onto_a_folder_that_appeared_since_the_plan_is_refused() {
        let f = fixture();
        f.old_setup();
        let plan = f.plan();
        std::fs::create_dir_all(f.current()).unwrap();
        let error = apply(&plan, None, None).unwrap_err();
        assert!(error.to_string().contains("exists"), "{error}");
        assert!(f.former().join("projects/myapp/memory/note.md").is_file());
    }

    #[test]
    fn a_named_cache_stays_and_an_old_link_beside_the_new_one_goes() {
        let mut f = fixture();
        f.old_setup();
        f.machine.named_cache = Some(f.machine.user_home.join("elsewhere"));
        std::os::unix::fs::symlink(f.former(), f.repo.join(LINK_NAME)).unwrap();
        let plan = f.plan();
        assert_eq!(
            plan.steps,
            vec![Step::DropRepoLink {
                repo: f.repo.clone()
            }]
        );
        apply(&plan, None, None).unwrap();
        assert!(!exists(&f.repo.join(LEGACY_LINK_NAME)));
        assert!(is_link(&f.repo.join(LINK_NAME)));
        assert!(f.former().is_dir());
    }

    #[test]
    fn memory_links_into_the_former_cache_follow_it() {
        let f = fixture();
        f.old_setup();
        let codex =
            crate::memory::native_in(crate::memory::Agent::Codex, None, &f.machine.user_home)
                .unwrap();
        std::fs::create_dir_all(codex.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(f.former().join("memory/codex/east"), &codex).unwrap();
        let plan = f.plan();
        assert!(
            plan.steps.contains(&Step::Relink {
                link: codex.clone(),
                from: f.former().join("memory/codex/east"),
                to: f.current().join("memory/codex/east"),
            }),
            "{plan:?}"
        );
        apply(&plan, None, None).unwrap();
        assert_eq!(
            std::fs::read_link(&codex).unwrap(),
            f.current().join("memory/codex/east")
        );
    }

    #[test]
    fn a_former_project_file_is_a_note_that_says_to_rename_it() {
        let f = fixture();
        std::fs::remove_file(f.repo.join(CONFIG_FILE)).unwrap();
        std::fs::write(f.repo.join("az.toml"), TEXT).unwrap();
        let plan = f.plan();
        assert!(plan.steps.is_empty());
        assert!(
            plan.notes
                .iter()
                .any(|n| n.contains("rename it to ag.toml")),
            "{:?}",
            plan.notes
        );
    }

    #[test]
    fn a_name_added_after_the_plan_moves_too() {
        let f = fixture();
        let lists = Lists::default();
        let file = f.repo.join(CONFIG_FILE);
        let with =
            |names: &str| format!("[project]\nname = \"myapp\"\n\n[secrets]\nglobal = [{names}]\n");
        std::fs::write(&file, with("\"ALPHA_TOKEN\"")).unwrap();
        let plan = plan(&f.repo, None, &f.machine, true).unwrap();
        std::fs::write(&file, with("\"ALPHA_TOKEN\", \"BETA_TOKEN\"")).unwrap();
        apply(&plan, Some(&lists), None).unwrap();
        assert_eq!(lists.of("myapp"), ["ALPHA_TOKEN", "BETA_TOKEN"]);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), TEXT);
    }

    #[test]
    fn a_project_renamed_after_the_plan_stops_the_move() {
        let f = fixture();
        let lists = Lists::default();
        let file = f.repo.join(CONFIG_FILE);
        std::fs::write(
            &file,
            "[project]\nname = \"myapp\"\n\n[secrets]\nglobal = [\"ALPHA_TOKEN\"]\n",
        )
        .unwrap();
        let plan = plan(&f.repo, None, &f.machine, true).unwrap();
        let other = "[project]\nname = \"other\"\n\n[secrets]\nglobal = [\"BETA_TOKEN\"]\n";
        std::fs::write(&file, other).unwrap();
        assert!(apply(&plan, Some(&lists), None).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), other);
        assert!(lists.of("myapp").is_empty());
        assert!(lists.of("other").is_empty());
    }

    #[test]
    fn a_list_without_a_server_is_a_note() {
        let f = fixture();
        std::fs::write(
            f.repo.join(CONFIG_FILE),
            "[project]\nname = \"myapp\"\n\n[secrets]\nglobal = [\"SHARED_TOKEN\"]\n",
        )
        .unwrap();
        let plan = f.plan();
        assert!(plan.steps.is_empty());
        assert!(
            plan.notes.iter().any(|n| n.contains("ag remote set")),
            "{:?}",
            plan.notes
        );
    }

    // The ag server's skills, kept in memory: it notes each repo it links.
    #[derive(Default)]
    struct Skills(std::cell::RefCell<Vec<(String, PathBuf)>>);

    impl SkillLinks for Skills {
        fn link(&self, project: &str, repo: &Path) -> Result<Vec<String>> {
            self.0
                .borrow_mut()
                .push((project.to_string(), repo.to_path_buf()));
            Ok(vec!["skills: nothing to change".to_string()])
        }
    }

    // A repo whose skill links lead into the former cache, which is gone.
    fn old_skill_links(f: &Fixture) -> Vec<PathBuf> {
        let mut links = Vec::new();
        for base in crate::skills::AGENT_DIRS {
            let dir = f.repo.join(base);
            std::fs::create_dir_all(&dir).unwrap();
            let link = dir.join("myapp-deploy");
            std::os::unix::fs::symlink(
                f.former().join("projects/myapp/skills/myapp-deploy"),
                &link,
            )
            .unwrap();
            links.push(link);
        }
        links
    }

    #[test]
    fn skill_links_into_the_former_cache_are_linked_again() {
        let f = fixture();
        let links = old_skill_links(&f);
        let plan = plan(&f.repo, None, &f.machine, true).unwrap();
        assert_eq!(
            plan.steps,
            vec![Step::RelinkSkills {
                repo: f.repo.clone(),
                project: "myapp".to_string(),
                links,
            }]
        );
        assert!(apply(&plan, None, None).is_err(), "it needs the server");
        let skills = Skills::default();
        let done = apply(&plan, None, Some(&skills)).unwrap();
        assert_eq!(done.len(), 1, "{done:?}");
        assert_eq!(
            *skills.0.borrow(),
            vec![("myapp".to_string(), f.repo.clone())]
        );
    }

    #[test]
    fn skill_links_without_a_server_are_a_note() {
        let f = fixture();
        old_skill_links(&f);
        let plan = f.plan();
        assert!(plan.steps.is_empty(), "{plan:?}");
        assert!(
            plan.notes.iter().any(|n| n.contains("ag skills link")),
            "{:?}",
            plan.notes
        );
    }

    #[test]
    fn a_project_on_ag_toml_needs_no_step() {
        let f = fixture();
        let plan = f.plan();
        assert!(plan.steps.is_empty() && plan.notes.is_empty());
    }

    #[test]
    fn an_az_command_gets_an_ag_link_beside_it_once() {
        let f = fixture();
        let dir = f.machine.user_home.join("bin");
        std::fs::create_dir_all(&dir).unwrap();
        let az = dir.join(LEGACY_NAME);
        std::fs::write(&az, "").unwrap();
        let first = plan(&f.repo, Some(&az), &f.machine, false).unwrap();
        assert_eq!(
            first.steps,
            vec![Step::LinkCommand {
                link: dir.join(NAME),
                target: LEGACY_NAME.to_string()
            }]
        );
        apply(&first, None, None).unwrap();
        assert_eq!(
            std::fs::read_link(dir.join(NAME)).unwrap(),
            PathBuf::from(LEGACY_NAME)
        );
        assert!(
            plan(&f.repo, Some(&az), &f.machine, false)
                .unwrap()
                .steps
                .is_empty()
        );
        assert!(
            plan(&f.repo, Some(&dir.join(NAME)), &f.machine, false)
                .unwrap()
                .steps
                .is_empty()
        );
    }
}
