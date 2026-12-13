// `ag rules get` and `ag rules put`: a project's AGENTS.md, or the global
// rules every agent reads. With an ag server they are the server's, and
// this machine's copy in the mirror is read-only: the AGENTS.md linked into
// a checkout points there, so a change goes to the server and the mirror
// takes it at once. Without a server they are the store's files.

use crate::agents_cmd::RulesAction;
use crate::docs_cmd::{read_input, written_line};
use ag_core::docs::{Base, Scope};
use ag_core::kit::{self, Rules};
use ag_core::remote::{Remote, RulesAnswer};
use ag_core::server::db::ApprovalState;
use ag_core::{Error, Home, Project, Result, sync};
use std::path::Path;

// The project the rules belong to: none with --global, the named one with
// --project, else the one of the current folder.
fn rules_project(cwd: &Path, global: bool, named: Option<&str>) -> Result<Option<String>> {
    match (global, named) {
        (true, _) => Ok(None),
        (false, Some(name)) => {
            ag_core::docs::check_part(name)?;
            Ok(Some(name.to_string()))
        }
        (false, None) => match Project::find_optional(cwd)? {
            Some(project) => Ok(Some(project.name)),
            None => Err(Error::invalid(format!(
                "{} is not in an ag project: name one with `--project`, or pass `--global` for the global rules",
                cwd.display()
            ))),
        },
    }
}

fn scope(project: Option<&str>) -> Scope<'_> {
    project.map_or(Scope::User, Scope::Project)
}

// The flag that names the scope again in a hint, when the user named it.
pub(crate) fn flag(global: bool, named: Option<&str>) -> String {
    match named {
        _ if global => " --global".to_string(),
        Some(p) => format!(" --project {p}"),
        None => String::new(),
    }
}

pub(crate) fn label(project: Option<&str>) -> String {
    match project {
        Some(p) => format!("the rules of {p}"),
        None => "the global rules".to_string(),
    }
}

fn base(base: Option<&str>) -> Base<'_> {
    match base {
        None => Base::Any,
        Some("new") => Base::New,
        Some(revision) => Base::Revision(revision),
    }
}

// Prints the text on stdout and its revision on stderr, as `ag docs get`
// does, or says how to write rules that are not there yet.
fn print(rules: Rules, project: Option<&str>, flag: &str) -> Result<Vec<String>> {
    let (Some(text), Some(revision)) = (rules.text, rules.revision) else {
        return Err(Error::not_found(format!(
            "{} has no rules yet: write them with `ag rules put{flag} <file> --base new`",
            match project {
                Some(p) => p.to_string(),
                None => "the global scope".to_string(),
            }
        )));
    };
    eprintln!("revision: {revision}");
    print!("{text}");
    Ok(Vec::new())
}

// The rules of a machine with no server: the store's files.
pub fn local(home: &Home, cwd: &Path, action: RulesAction) -> Result<Vec<String>> {
    match action {
        RulesAction::Install { .. } => unreachable!("ag rules install is handled apart"),
        RulesAction::Get { global, project } => {
            let flag = flag(global, project.as_deref());
            let project = rules_project(cwd, global, project.as_deref())?;
            let rules = kit::read_rules(home, scope(project.as_deref()))?;
            print(rules, project.as_deref(), &flag)
        }
        RulesAction::Put {
            file,
            global,
            project,
            base: based_on,
        } => {
            let project = rules_project(cwd, global, project.as_deref())?;
            let text = read_input(&file)?;
            let written = kit::write_rules(
                home,
                scope(project.as_deref()),
                &text,
                base(based_on.as_deref()),
            )?;
            let mut lines = vec![written_line(
                &label(project.as_deref()),
                written.created,
                written.changed,
                &written.revision,
            )];
            if written.changed {
                lines.extend(sync::sync(home)?);
            }
            Ok(lines)
        }
    }
}

// The rules of a machine that uses a server.
pub fn remote(remote: &Remote, cwd: &Path, action: RulesAction) -> Result<Vec<String>> {
    match action {
        RulesAction::Install { .. } => unreachable!("ag rules install is handled apart"),
        RulesAction::Get { global, project } => {
            let flag = flag(global, project.as_deref());
            let project = rules_project(cwd, global, project.as_deref())?;
            let at = scope(project.as_deref());
            let rules = match remote.rules(project.as_deref()) {
                Ok(rules) => {
                    if let Err(e) = kit::mirror_rules(&remote.mirror(), at, rules.text.as_deref()) {
                        eprintln!(
                            "ag: this machine's copy of {} was not updated: {e}",
                            label(project.as_deref())
                        );
                    }
                    rules
                }
                // Offline, this machine's copy, which may be behind.
                Err(e) if e.is_unreachable() => {
                    let held = kit::read_rules(&remote.mirror(), at)
                        .map_err(|m| Error::new(format!("{e}, and {m}")))?;
                    eprintln!("ag: {e}");
                    eprintln!("ag: this is this machine's copy, which may be behind the server's");
                    held
                }
                Err(e) => return Err(e),
            };
            print(rules, project.as_deref(), &flag)
        }
        RulesAction::Put {
            file,
            global,
            project,
            base: based_on,
        } => {
            let project = rules_project(cwd, global, project.as_deref())?;
            let text = read_input(&file)?;
            let answer = remote.put_rules(project.as_deref(), &text, based_on.as_deref())?;
            waiting(&answer, &label(project.as_deref()))?;
            let mut lines = vec![written_line(
                &label(project.as_deref()),
                answer.created,
                answer.changed,
                answer.revision.as_deref().unwrap_or("unknown"),
            )];
            lines.extend(refresh(remote, cwd, project.as_deref(), &text));
            Ok(lines)
        }
    }
}

// After a write, this machine's copy takes the new text at once, so the
// AGENTS.md linked from it shows it; and a project's first rules get their
// link in the checkout they were written from.
fn refresh(remote: &Remote, cwd: &Path, project: Option<&str>, text: &str) -> Vec<String> {
    let mirror = remote.mirror();
    if let Err(e) = kit::mirror_rules(&mirror, scope(project), Some(text)) {
        return vec![format!(
            "ag: this machine's copy of {} was not updated: {e}",
            label(project)
        )];
    }
    let Some(project) = project else {
        return Vec::new();
    };
    match Project::find_optional(cwd) {
        Ok(Some(here)) if here.name == project => kit::link_project_rules(&mirror, &here)
            .unwrap_or_else(|e| vec![format!("ag: AGENTS.md is not linked here: {e}")]),
        _ => Vec::new(),
    }
}

// A change that waits for a person's yes stops here: nothing was written.
fn waiting(answer: &RulesAnswer, what: &str) -> Result<()> {
    let Some(approval) = &answer.approval else {
        return Ok(());
    };
    let mut message = answer
        .error
        .clone()
        .unwrap_or_else(|| format!("this change of {what} waits for a yes"));
    if approval.state == ApprovalState::Pending {
        message.push_str(&format!(
            "\nquestion #{} waits for {}, who can approve it in the web view or with `ag approvals approve {}`; then run this again",
            approval.id, approval.person, approval.id
        ));
    }
    Err(Error::permission(message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scope_comes_from_the_flags_or_the_folder() {
        let dir = std::env::temp_dir().join(format!("ag-rules-scope-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(rules_project(&dir, true, None).unwrap(), None);
        assert_eq!(
            rules_project(&dir, false, Some("web")).unwrap().as_deref(),
            Some("web")
        );
        assert!(rules_project(&dir, false, Some("../web")).is_err());
        let err = rules_project(&dir, false, None).unwrap_err().to_string();
        assert!(err.contains("--global"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_hint_names_the_scope_again() {
        assert_eq!(flag(true, None), " --global");
        assert_eq!(flag(false, Some("web")), " --project web");
        assert_eq!(flag(false, None), "");
        assert_eq!(label(Some("web")), "the rules of web");
        assert_eq!(label(None), "the global rules");
    }
}
