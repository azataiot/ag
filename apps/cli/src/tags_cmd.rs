// `ag tags`: the tag vocabulary on the ag server. Tags are global names,
// such as #macos, that docs and tasks carry across every project. A person
// adds, aliases, renames and retires them; agents put the ones that exist
// on what they write.

use ag_core::remote::Remote;
use ag_core::server::db::{Tag, TagState};
use ag_core::{Error, Result};
use clap::Subcommand;

#[derive(Subcommand)]
pub enum TagsAction {
    /// Every tag, with its description and aliases (the default)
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
}

fn server() -> Result<Remote> {
    Remote::configured()?.ok_or_else(|| {
        Error::invalid("tags live on an ag server: set one with `ag remote set <url>`")
    })
}

pub fn run(action: Option<TagsAction>) -> Result<Vec<String>> {
    let remote = server()?;
    let lines = match action.unwrap_or(TagsAction::List) {
        TagsAction::List => {
            let tags = remote.tags()?;
            if tags.is_empty() {
                vec![
                    "no tags yet: a person adds one with `ag tags add <name> \"what it is for\"`"
                        .to_string(),
                ]
            } else {
                tags.iter().map(line).collect()
            }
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
            let docs = match done.docs {
                1 => "1 doc".to_string(),
                n => format!("{n} docs"),
            };
            vec![format!(
                "#{} {how} #{} on tasks and {docs}; #{} stays as an alias",
                done.from, done.to, done.from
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
    format!("#{}\t{}{state}{aliases}", tag.name, tag.description)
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
