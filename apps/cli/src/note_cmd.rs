// `ag note`: a person's own notes on the ag server, kept apart from docs and
// from agents' memory. Every command reads and writes the notes of the
// person whose token this machine uses.

use ag_core::remote::Remote;
use ag_core::{Error, Result};
use clap::{Subcommand, ValueEnum};
use std::path::{Path, PathBuf};

#[derive(Subcommand)]
pub enum NoteAction {
    /// Your notes, the last changed first
    List {
        /// Only the notes with this tag
        #[arg(long)]
        tag: Option<String>,
    },
    /// Write a new note, in your editor or from a file (`-` for stdin)
    Add {
        /// Its name: lowercase letters, digits and hyphens, such as standup-ideas
        name: String,
        file: Option<PathBuf>,
        #[arg(long)]
        title: Option<String>,
        /// Where it came from, such as a web address
        #[arg(long)]
        source: Option<String>,
        /// Who wrote what it came from
        #[arg(long)]
        author: Option<String>,
        /// A tag; give it more than once for more tags
        #[arg(long = "tag")]
        tags: Vec<String>,
    },
    /// Print a note, now or at a commit of its history
    Show {
        name: String,
        #[arg(long)]
        at: Option<String>,
    },
    /// Change a note in your editor
    Edit { name: String },
    /// Copy a note's text, without its frontmatter, to the clipboard
    Cp { name: String },
    /// Find your notes that hold every word
    Search {
        #[arg(required = true)]
        words: Vec<String>,
    },
    /// Who changed a note and when, the newest first
    History { name: String },
    /// Give a note a new name; the old one keeps leading to it
    Rename { from: String, to: String },
    /// Remove a note; `ag note restore` brings it back
    Rm { name: String },
    /// Write a note's text from a commit of its history back
    Restore {
        name: String,
        #[arg(long)]
        at: String,
    },
    /// The changes agents proposed to your notes, the open ones unless --all
    Proposals {
        #[arg(long)]
        all: bool,
    },
    /// One proposed change: its reason and a word diff against the note now
    Proposal { id: i64 },
    /// Accept a proposed change, as it is or after changing it in your editor
    Accept {
        id: i64,
        /// Change the proposed text in your editor first
        #[arg(long)]
        edit: bool,
        /// Replace the note even though it changed since the agent read it
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        note: Option<String>,
    },
    /// Decline a proposed change; the note stays as it is
    Decline {
        id: i64,
        #[arg(long)]
        note: Option<String>,
    },
    /// Print a text with each [[name]] of your notes followed by the note's
    /// text, from a file or stdin, for a tool that ag does not reach
    Expand { file: Option<PathBuf> },
    /// Run by an agent's prompt hook: adds the notes a prompt references
    #[command(hide = true)]
    Hook {
        #[arg(value_enum)]
        event: HookEvent,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum HookEvent {
    /// The person sent a prompt: the notes it references reach the agent
    Prompt,
}

pub fn run(remote: &Remote, action: Option<NoteAction>) -> Result<Vec<String>> {
    match action.unwrap_or(NoteAction::List { tag: None }) {
        NoteAction::List { tag } => list(remote, tag.as_deref()),
        NoteAction::Add {
            name,
            file,
            title,
            source,
            author,
            tags,
        } => {
            let meta = ag_core::notes::Meta {
                title: title.unwrap_or_default(),
                source: source.unwrap_or_default(),
                source_author: author.unwrap_or_default(),
                tags,
                projects: Vec::new(),
            };
            add(remote, &name, file.as_deref(), &meta)
        }
        NoteAction::Show { name, at } => {
            let note = remote.note(&name, at.as_deref())?;
            eprintln!("{} {}", note.name, short(&note.revision));
            Ok(vec![note.text.trim_end_matches('\n').to_string()])
        }
        NoteAction::Edit { name } => edit(remote, &name),
        NoteAction::Expand { file } => {
            let text = input(file.as_deref())?;
            let expansion = remote.expand_notes(&text)?;
            for note in &expansion.notes {
                eprintln!("added {} {}", note.name, short(&note.revision));
            }
            Ok(vec![expansion.text.trim_end_matches('\n').to_string()])
        }
        // Handled before the server is needed.
        NoteAction::Hook { .. } => Ok(Vec::new()),
        NoteAction::Cp { name } => {
            let note = remote.note(&name, None)?;
            let body = ag_core::docs::body(&note.text).trim();
            copy(body)?;
            Ok(vec![format!("copied {} to the clipboard", note.name)])
        }
        NoteAction::Search { words } => {
            let hits = remote.search_notes(&words.join(" "))?;
            if hits.is_empty() {
                return Ok(vec!["no notes hold those words".to_string()]);
            }
            Ok(hits
                .into_iter()
                .map(|h| format!("{}\n  {}", row_line(&h.row), h.snippet.trim()))
                .collect())
        }
        NoteAction::History { name } => {
            let changes = remote.note_history(&name)?;
            if changes.is_empty() {
                return Ok(vec![format!("{name} has no history yet")]);
            }
            Ok(changes
                .into_iter()
                .map(|c| {
                    let renamed = if c.name == name {
                        String::new()
                    } else {
                        format!(" (as {})", c.name)
                    };
                    format!(
                        "{} {} {}: {}{renamed}",
                        short(&c.commit),
                        crate::hub_cmd::utc(c.at),
                        c.author,
                        c.subject
                    )
                })
                .collect())
        }
        NoteAction::Proposals { all } => {
            let found = remote.note_proposals(all)?;
            if found.is_empty() {
                return Ok(vec![if all {
                    "no proposed changes to your notes".to_string()
                } else {
                    "no open proposals: an agent proposes with propose_note_revision".to_string()
                }]);
            }
            Ok(found.iter().map(proposal_line).collect())
        }
        NoteAction::Proposal { id } => Ok(proposal_lines(&remote.note_proposal(id)?)),
        NoteAction::Accept {
            id,
            edit,
            yes,
            note,
        } => {
            let text = if edit {
                let view = remote.note_proposal(id)?;
                Some(in_editor(&view.proposal.name, &view.proposal.text)?)
            } else {
                None
            };
            let accepted = remote.accept_note_proposal(
                id,
                &ag_core::remote::NoteAcceptance {
                    text,
                    confirm: yes,
                    note,
                },
            )?;
            Ok(vec![format!(
                "accepted {}{}: wrote {}{}",
                accepted.id,
                if accepted.edited {
                    " with your changes"
                } else {
                    ""
                },
                accepted.name,
                accepted
                    .revision
                    .as_deref()
                    .map(|r| format!(" {}", short(r)))
                    .unwrap_or_default()
            )])
        }
        NoteAction::Decline { id, note } => {
            let declined = remote.decline_note_proposal(id, note.as_deref())?;
            Ok(vec![format!(
                "declined {}: {} stays as it is",
                declined.id, declined.name
            )])
        }
        NoteAction::Rename { from, to } => {
            let renamed = remote.rename_note(&from, &to)?;
            Ok(vec![format!(
                "renamed {} to {}; {} still leads to it",
                renamed.from, renamed.to, renamed.from
            )])
        }
        NoteAction::Rm { name } => {
            let removed = remote.remove_note(&name)?;
            Ok(vec![format!(
                "removed {}: `ag note history {}` lists its versions to restore",
                removed.name, removed.name
            )])
        }
        NoteAction::Restore { name, at } => {
            let written = remote.restore_note(&name, &at)?;
            Ok(vec![if written.changed {
                format!("restored {} from {}", written.name, short(&at))
            } else {
                format!("{} already holds that text", written.name)
            }])
        }
    }
}

fn short(id: &str) -> &str {
    id.get(..10).unwrap_or(id)
}

fn proposal_line(p: &ag_core::server::db::NoteProposal) -> String {
    format!(
        "{}  {}{}  {}  {}: {}",
        p.id,
        p.name,
        if p.new { " (new)" } else { "" },
        p.state.as_str(),
        p.proposed_by,
        p.reason
    )
}

// A proposal with its word diff: [-taken out-] and {+put in+}.
pub(crate) fn proposal_lines(view: &ag_core::remote::NoteProposalView) -> Vec<String> {
    let p = &view.proposal;
    let mut lines = vec![
        proposal_line(p),
        format!("approval {} in {}", p.approval, p.project),
    ];
    if view.changed {
        lines.push(match (&p.base, &view.current) {
            (Some(_), Some(_)) => {
                "the note changed since the agent read it: `--yes` replaces it".to_string()
            }
            (Some(_), None) => "the note is gone now: `--yes` writes it again".to_string(),
            _ => "a note by that name is there now: `--yes` replaces it".to_string(),
        });
    }
    if !view.diff.is_empty() {
        lines.push(String::new());
        lines.extend(
            ag_core::notes::diff::plain(&view.diff)
                .lines()
                .map(str::to_string),
        );
    }
    if p.state == ag_core::server::db::NoteProposalState::Pending {
        lines.push(String::new());
        lines.push(format!(
            "`ag note accept {}` writes it (`--edit` to change it first); `ag note decline {}` leaves the note",
            p.id, p.id
        ));
    }
    lines
}

fn row_line(row: &ag_core::notes::index::Row) -> String {
    let mut line = row.name.clone();
    if !row.meta.title.is_empty() {
        line.push_str(&format!("  {}", row.meta.title));
    }
    if !row.meta.tags.is_empty() {
        line.push_str(&format!("  #{}", row.meta.tags.join(" #")));
    }
    if !row.meta.source.is_empty() {
        line.push_str(&format!("  ({})", row.meta.source));
    }
    line
}

fn list(remote: &Remote, tag: Option<&str>) -> Result<Vec<String>> {
    let rows = remote.notes(tag)?;
    if rows.is_empty() {
        return Ok(vec![match tag {
            Some(tag) => format!("no notes with the tag {tag}"),
            None => "no notes yet: `ag note add <name>` writes one".to_string(),
        }]);
    }
    Ok(rows.iter().map(row_line).collect())
}

// Frontmatter for the flags of `ag note add`, or none when none was given.
fn frontmatter(meta: &ag_core::notes::Meta) -> String {
    let mut lines = Vec::new();
    let mut field = |key: &str, value: &str| {
        if !value.is_empty() {
            lines.push(format!("{key}: {value}"));
        }
    };
    field("title", &meta.title);
    field("source", &meta.source);
    field("source_author", &meta.source_author);
    field("tags", &meta.tags.join(", "));
    if lines.is_empty() {
        String::new()
    } else {
        format!("---\n{}\n---\n", lines.join("\n"))
    }
}

fn has_frontmatter(text: &str) -> bool {
    text.starts_with("---\n") || text.starts_with("---\r\n")
}

// A text from a file, `-` for stdin, or stdin when no file is named.
fn input(file: Option<&Path>) -> Result<String> {
    crate::docs_cmd::read_input(file.unwrap_or(Path::new("-")))
}

/// The prompt hook: when the person's prompt references notes of theirs,
/// their text reaches the agent as context beside the prompt, which stays
/// as typed, and the session may read those notes again until it ends. It
/// never fails the session: without a server, a reference or a note it
/// prints nothing, and a problem goes to stderr.
pub fn hook(event: HookEvent) -> Vec<String> {
    let HookEvent::Prompt = event;
    let input = crate::mail_cmd::hook_input();
    let Some((prompt, session)) = prompt_of(&input) else {
        return Vec::new();
    };
    if ag_core::notes::refs::references(&prompt).is_empty() {
        return Vec::new();
    }
    let Ok(Some(remote)) = Remote::configured() else {
        return Vec::new();
    };
    let remote = remote.quick().in_hook_session(session.as_deref());
    match remote.expand_notes(&prompt) {
        Ok(expansion) => hook_output(&expansion).into_iter().collect(),
        Err(e) => {
            eprintln!("ag note: {e}");
            Vec::new()
        }
    }
}

// The prompt in a hook's input, and the session id when it has one: Claude
// Code, Codex and the pi extension all send the prompt as `prompt`.
fn prompt_of(input: &[u8]) -> Option<(String, Option<String>)> {
    let value: serde_json::Value = serde_json::from_slice(input).ok()?;
    let prompt = value.get("prompt")?.as_str()?;
    let session = value
        .get("session_id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    Some((prompt.to_string(), session))
}

// What the hook prints: the notes as context for the agent, and one line
// for the person naming each note it added.
fn hook_output(expansion: &ag_core::remote::Expansion) -> Option<String> {
    if expansion.notes.is_empty() || expansion.context.is_empty() {
        return None;
    }
    let names: Vec<String> = expansion
        .notes
        .iter()
        .map(|n| format!("{} ({})", n.name, short(&n.revision)))
        .collect();
    let what = if names.len() == 1 { "note" } else { "notes" };
    Some(
        serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": "UserPromptSubmit",
                "additionalContext": expansion.context,
            },
            "systemMessage": format!("ag added the {what} {}", names.join(", ")),
        })
        .to_string(),
    )
}

fn add(
    remote: &Remote,
    name: &str,
    file: Option<&Path>,
    meta: &ag_core::notes::Meta,
) -> Result<Vec<String>> {
    ag_core::notes::check_name(name)?;
    let head = frontmatter(meta);
    let text = match file {
        Some(file) => {
            let text = crate::docs_cmd::read_input(file)?;
            if has_frontmatter(&text) && !head.is_empty() {
                return Err(Error::invalid(
                    "the text has frontmatter already: put the title, source, author and tags in it",
                ));
            }
            format!("{head}{text}")
        }
        None => {
            let start = if head.is_empty() {
                "---\ntitle: \n---\n\n".to_string()
            } else {
                format!("{head}\n")
            };
            let edited = in_editor(name, &start)?;
            if edited.trim() == start.trim() {
                return Ok(vec![format!("{name} was left empty: nothing was written")]);
            }
            edited
        }
    };
    let written = remote.put_note(name, &tidy(&text), Some("new"))?;
    Ok(vec![format!(
        "wrote {} {}",
        written.name,
        short(&written.revision)
    )])
}

// An empty title the editor's template left is taken out again.
fn tidy(text: &str) -> String {
    let text = text.replacen("---\ntitle: \n---\n", "", 1);
    let text = text.replacen("title: \n", "", 1);
    let text = text.replacen("---\n---\n", "", 1);
    let text = text.trim_start_matches('\n');
    format!("{}\n", text.trim_end())
}

fn edit(remote: &Remote, name: &str) -> Result<Vec<String>> {
    let note = remote.note(name, None)?;
    let edited = in_editor(&note.name, &note.text)?;
    if edited == note.text {
        return Ok(vec![format!("{} is unchanged", note.name)]);
    }
    let written = remote.put_note(&note.name, &edited, Some(&note.revision))?;
    Ok(vec![format!(
        "wrote {} {}",
        written.name,
        short(&written.revision)
    )])
}

// The text after the person edited it, in a file of its own that is
// removed afterwards.
fn in_editor(name: &str, start: &str) -> Result<String> {
    let dir = std::env::temp_dir().join(format!(
        "ag-note-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    std::fs::create_dir(&dir).map_err(|e| Error::io(&dir, e))?;
    let file = dir.join(format!("{name}.md"));
    let result = std::fs::write(&file, start)
        .map_err(|e| Error::io(&file, e))
        .and_then(|()| crate::hub_cmd::open_editor(&file))
        .and_then(|()| std::fs::read_to_string(&file).map_err(|e| Error::io(&file, e)));
    let _ = std::fs::remove_dir_all(&dir);
    result
}

// The first clipboard tool this machine has.
fn copy(text: &str) -> Result<()> {
    use std::io::Write;
    let tools: [(&str, &[&str]); 5] = [
        ("pbcopy", &[]),
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
        ("clip.exe", &[]),
    ];
    for (tool, args) in tools {
        let Ok(mut child) = std::process::Command::new(tool)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        else {
            continue;
        };
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes())?;
        }
        if child.wait()?.success() {
            return Ok(());
        }
    }
    Err(Error::not_found(
        "no clipboard tool found (pbcopy, wl-copy, xclip, xsel or clip.exe): `ag note show` prints the note",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_turns_its_flags_into_frontmatter() {
        let meta = ag_core::notes::Meta {
            title: "Standup".into(),
            source: "https://example.com".into(),
            source_author: String::new(),
            tags: vec!["work".into(), "ideas".into()],
            projects: Vec::new(),
        };
        assert_eq!(
            frontmatter(&meta),
            "---\ntitle: Standup\nsource: https://example.com\ntags: work, ideas\n---\n"
        );
        assert_eq!(frontmatter(&ag_core::notes::Meta::default()), "");
    }

    #[test]
    fn an_empty_title_from_the_editor_is_taken_out() {
        assert_eq!(tidy("---\ntitle: \n---\n\nHello\n\n"), "Hello\n");
        assert_eq!(
            tidy("---\ntitle: \ntags: a\n---\nHi\n"),
            "---\ntags: a\n---\nHi\n"
        );
        assert_eq!(
            tidy("---\ntitle: Kept\n---\nHi"),
            "---\ntitle: Kept\n---\nHi\n"
        );
    }
}
