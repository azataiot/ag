// `ag tags`: the tag vocabulary on the ag server. Tags are global names,
// such as #macos, that docs and tasks carry across every project. A person
// adds, aliases, renames and retires them; agents put the ones that exist
// on what they write, and propose the ones the list lacks, which a person
// approves or declines.

use ag_core::remote::Remote;
use ag_core::server::db::{Tag, TagProposal, TagState};
use ag_core::{Error, Result};
use clap::Subcommand;
use std::path::Path;

#[derive(Subcommand)]
pub enum TagsAction {
    /// Every tag, with its description and aliases, and the proposed tags
    /// that wait on a person (the default)
    List,
    /// One tag: its description, state and aliases
    Show { tag: String },
    /// Add a tag, with one line on what it is for, so agents choose well
    ///
    /// A retired tag comes back with this description.
    Add { name: String, description: String },
    /// Set what a tag is for
    Describe { tag: String, description: String },
    /// Point another name at a tag: a write that names it saves the tag
    Alias { alias: String, tag: String },
    /// Take an alias away
    Unalias { alias: String },
    /// Rename a tag on every doc and task; the old name stays as an alias
    ///
    /// Renaming onto a tag that exists merges the two.
    Rename { from: String, to: String },
    /// Keep a tag on the items that carry it, but take no new uses of it
    Retire { tag: String },
    /// Propose a tag the list lacks, as an agent, with one line on why
    ///
    /// A person approves or declines it. Until then only the sessions on
    /// its proposal put it on items; another agent that proposes the same
    /// name joins the proposal.
    Propose {
        name: String,
        reason: String,
        /// The project where the question waits: this folder's by default
        #[arg(long)]
        project: Option<String>,
    },
    /// Approve a proposed tag, as it is, as an alias of a tag in use, or
    /// under another name
    Approve {
        tag: String,
        /// Make it an alias of this tag: its items move there
        #[arg(long, conflicts_with = "rename_to")]
        alias_of: Option<String>,
        /// Approve it under this name instead
        #[arg(long)]
        rename_to: Option<String>,
        #[arg(long)]
        note: Option<String>,
    },
    /// Decline a proposed tag: it comes off every item that carries it
    Decline {
        tag: String,
        #[arg(long)]
        note: Option<String>,
    },
}

fn server() -> Result<Remote> {
    Remote::configured()?.ok_or_else(|| {
        Error::invalid("tags live on an ag server: set one with `ag remote set <url>`")
    })
}

pub fn run(cwd: &Path, action: Option<TagsAction>) -> Result<Vec<String>> {
    let remote = server()?;
    let lines = match action.unwrap_or(TagsAction::List) {
        TagsAction::List => {
            let tags = remote.tags()?;
            let proposals = remote.tag_proposals()?;
            let mut lines: Vec<String> = tags
                .iter()
                .filter(|t| t.state != TagState::Pending)
                .map(line)
                .collect();
            if lines.is_empty() {
                lines.push(
                    "no tags yet: a person adds one with `ag tags add <name> \"what it is for\"`"
                        .to_string(),
                );
            }
            if !proposals.is_empty() {
                lines.push(String::new());
                lines.push("proposed, waiting on a person:".to_string());
                for proposal in &proposals {
                    lines.extend(proposal_lines(proposal));
                }
            }
            lines
        }
        TagsAction::Show { tag } => {
            let found = remote
                .tags()?
                .into_iter()
                .find(|t| {
                    let name = ag_core::tags::normalize(&tag).unwrap_or_default();
                    t.name == name || t.aliases.contains(&name)
                })
                .ok_or_else(|| Error::not_found(format!("#{tag} is not a tag")))?;
            vec![line(&found)]
        }
        TagsAction::Add { name, description } => {
            let tag = remote.add_tag(&name, &description)?;
            vec![format!("added #{}", tag.name)]
        }
        TagsAction::Describe { tag, description } => {
            vec![line(&remote.describe_tag(&tag, &description)?)]
        }
        TagsAction::Alias { alias, tag } => vec![line(&remote.alias_tag(&alias, &tag)?)],
        TagsAction::Unalias { alias } => {
            let tag = remote.remove_alias(&alias)?;
            vec![format!("#{alias} no longer points at #{}", tag.name)]
        }
        TagsAction::Rename { from, to } => {
            let done = remote.rename_tag(&from, &to)?;
            let how = if done.merged {
                "merged into"
            } else {
                "renamed to"
            };
            let docs = docs_count(done.docs);
            let items = match done.notes {
                0 => format!("tasks and {docs}"),
                1 => format!("tasks, {docs} and 1 of your notes"),
                n => format!("tasks, {docs} and {n} of your notes"),
            };
            vec![format!(
                "#{} {how} #{} on {items}; #{} stays as an alias",
                done.from, done.to, done.from
            )]
        }
        TagsAction::Propose {
            name,
            reason,
            project,
        } => {
            let project = project
                .or_else(|| crate::tasks_cmd::here(cwd))
                .ok_or_else(|| {
                    Error::invalid(
                        "name the project where the question waits with --project, \
                         or run this in a project",
                    )
                })?;
            let done = remote.propose_tag(&project, &name, &reason)?;
            let tag = &done.tag.name;
            let mut lines = vec![if done.existing {
                format!("#{tag} is a tag already: use it")
            } else if done.joined {
                format!(
                    "joined the proposal of #{tag}: use it while it waits on a person (approval {})",
                    done.approval.unwrap_or_default()
                )
            } else {
                format!(
                    "proposed #{tag}: use it while it waits on a person (approval {})",
                    done.approval.unwrap_or_default()
                )
            }];
            if let Some(close) = done.close {
                lines.push(format!(
                    "#{close} is close: if it fits, use it instead and the proposal can be declined"
                ));
            }
            lines
        }
        TagsAction::Approve {
            tag,
            alias_of,
            rename_to,
            note,
        } => {
            let done = remote.approve_tag(
                &tag,
                alias_of.as_deref(),
                rename_to.as_deref(),
                note.as_deref(),
            )?;
            let docs = docs_count(done.docs);
            vec![match done.to.as_deref() {
                Some(to) if to == done.from => format!("approved #{to}"),
                Some(to) if alias_of.is_some() => format!(
                    "#{} is now an alias of #{to}; its tasks and {docs} carry #{to}",
                    done.from
                ),
                Some(to) => format!(
                    "approved #{} as #{to}; its tasks and {docs} carry #{to}",
                    done.from
                ),
                None => format!("#{} was declined", done.from),
            }]
        }
        TagsAction::Decline { tag, note } => {
            let done = remote.decline_tag(&tag, note.as_deref())?;
            vec![format!(
                "declined #{}: it came off its tasks and {}",
                done.from,
                docs_count(done.docs)
            )]
        }
        TagsAction::Retire { tag } => {
            let tag = remote.retire_tag(&tag)?;
            vec![format!(
                "#{} is retired: it stays where it is and takes no new uses",
                tag.name
            )]
        }
    };
    Ok(lines)
}

fn docs_count(n: usize) -> String {
    match n {
        1 => "1 doc".to_string(),
        n => format!("{n} docs"),
    }
}

// "#sonoma  in demo, approval 4" and a line for each reason.
fn proposal_lines(proposal: &TagProposal) -> Vec<String> {
    let mut lines = vec![format!(
        "#{}\tin {}, approval {}",
        proposal.tag, proposal.project, proposal.approval
    )];
    for reason in &proposal.reasons {
        lines.push(format!("  {}: {}", reason.by, reason.reason));
    }
    lines
}

// "#macos  Apple macOS machines  (aliases: #mac #osx)"
fn line(tag: &Tag) -> String {
    let state = match tag.state {
        TagState::Approved => "",
        TagState::Pending => "  [pending]",
        TagState::Retired => "  [retired]",
    };
    let aliases = if tag.aliases.is_empty() {
        String::new()
    } else {
        let names: Vec<String> = tag.aliases.iter().map(|a| format!("#{a}")).collect();
        format!("  (aliases: {})", names.join(" "))
    };
    let mut used = Vec::new();
    if tag.docs > 0 {
        used.push(docs_count(tag.docs));
    }
    for (n, one) in [
        (tag.tasks, "task"),
        (tag.sheets, "sheet"),
        (tag.pages, "page"),
    ] {
        if n > 0 {
            used.push(match n {
                1 => format!("1 {one}"),
                n => format!("{n} {one}s"),
            });
        }
    }
    let used = if used.is_empty() {
        String::new()
    } else {
        format!("  [{}]", used.join(", "))
    };
    format!("#{}\t{}{state}{used}{aliases}", tag.name, tag.description)
}

/// The flags that came after the tags: a list that takes `-name` takes
/// `--project demo` with it, so pull those back out.
pub(crate) fn split_flags(
    tags: Vec<String>,
    mut project: Option<String>,
    mut user: bool,
) -> ag_core::Result<(Vec<String>, Option<String>, bool)> {
    let mut kept = Vec::new();
    let mut rest = tags.into_iter();
    while let Some(tag) = rest.next() {
        if tag == "--project" {
            project = Some(
                rest.next()
                    .ok_or_else(|| ag_core::Error::invalid("--project needs a project name"))?,
            );
        } else if let Some(name) = tag.strip_prefix("--project=") {
            project = Some(name.to_string());
        } else if tag == "--user" {
            user = true;
        } else if tag.starts_with("--") {
            return Err(ag_core::Error::invalid(format!(
                "{tag} is not a flag here: give tags as +name or -name"
            )));
        } else {
            kept.push(tag);
        }
    }
    if user && project.is_some() {
        return Err(ag_core::Error::invalid(
            "--user and --project cannot go together",
        ));
    }
    if kept.is_empty() {
        return Err(ag_core::Error::invalid(
            "name a tag to put on (+name) or take off (-name)",
        ));
    }
    Ok((kept, project, user))
}

#[cfg(test)]
mod tests {
    use super::split_flags;

    #[test]
    fn flags_after_the_tags_still_count() {
        let args = ["-rust", "--project", "demo", "+macos"]
            .map(String::from)
            .to_vec();
        let (tags, project, user) = split_flags(args, None, false).unwrap();
        assert_eq!(tags, ["-rust", "+macos"]);
        assert_eq!(project.as_deref(), Some("demo"));
        assert!(!user);
        let args = ["-rust", "--user"].map(String::from).to_vec();
        assert!(split_flags(args, Some("demo".into()), false).is_err());
        assert!(split_flags(vec!["--project".into()], None, false).is_err());
    }
}
