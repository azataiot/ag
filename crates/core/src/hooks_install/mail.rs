// The ag mail hooks: an agent hears of new mail when its session starts
// and when it stops, and tells the server when it works, waits on its
// person or ends. Beside them, the note hook gives the agent the text of
// each note its person references as [[name]] in a prompt. They are
// installed apart from the a3t hooks, by `ag mail hooks install`, because
// only an agent of a person on an ag server needs them. pi has no hooks
// file, so its hooks are one extension file that runs the same commands.

use super::events::{Entry, parsed, with_entries};
use super::{Agent, Edits};
use serde_json::Value;
use std::path::Path;

/// The file of the pi extension, in pi's config folder.
pub const PI_EXTENSION: &str = "extensions/ag-mail.ts";
/// The whole extension, as `ag mail hooks pi` writes it.
pub const PI_MAIL: &str = include_str!("pi_mail.ts");
// The mark on the extension's first line, which makes the file ag's.
const PI_MARKER: &str = "# ag-mail-pi";
// The hook commands the extension runs, as named for the others.
const PI_HOOKS: [&str; 5] = [
    "mail-start",
    "mail-stop",
    "mail-prompt",
    "note-prompt",
    "mail-end",
];

// A hook waits on the server at most this long, so a dead network never
// holds a session.
const TIMEOUT: u64 = 15;

// name, event, marker, ag command, Claude only
const HOOKS: [(&str, &str, &str, &str, bool); 10] = [
    (
        "mail-start",
        "SessionStart",
        "# ag-mail-start",
        "mail hook session-start",
        false,
    ),
    (
        "mail-stop",
        "Stop",
        "# ag-mail-stop",
        "mail hook stop",
        false,
    ),
    (
        "mail-prompt",
        "UserPromptSubmit",
        "# ag-mail-prompt",
        "mail hook prompt",
        false,
    ),
    (
        "note-prompt",
        "UserPromptSubmit",
        "# ag-note-prompt",
        "note hook prompt",
        false,
    ),
    (
        "mail-notify",
        "Notification",
        "# ag-mail-notify",
        "mail hook notify",
        true,
    ),
    (
        "mail-end",
        "SessionEnd",
        "# ag-mail-end",
        "mail hook end",
        true,
    ),
    (
        "mail-asks",
        "PermissionRequest",
        "# ag-mail-asks",
        "mail hook asks",
        true,
    ),
    (
        "mail-answered",
        "PostToolBatch",
        "# ag-mail-answered",
        "mail hook answered",
        true,
    ),
    (
        "mail-agent-end",
        "SubagentStop",
        "# ag-mail-agent-end",
        "mail hook answered",
        true,
    ),
    (
        "mail-dialog",
        "Elicitation",
        "# ag-mail-dialog",
        "mail hook dialog",
        true,
    ),
];

fn entries(agent: Agent) -> Vec<(&'static str, Entry)> {
    let claude = agent == Agent::Claude;
    HOOKS
        .iter()
        .filter(|hook| claude || !hook.4)
        .map(|&(name, event, marker, words, _)| {
            // Only what the hook prints for the agent goes to stdout: a
            // problem goes nowhere, and the hook never fails the session.
            let command = format!("ag {words} 2>/dev/null || true {marker}");
            (
                name,
                Entry {
                    event,
                    marker,
                    legacy_marker: None,
                    command,
                    matcher: None,
                    timeout: Some(TIMEOUT),
                },
            )
        })
        .collect()
}

/// The file that holds an agent's mail hooks: its hooks file, or for pi an
/// extension of its own beside the guard's.
pub fn file(agent: Agent, user_home: &Path) -> std::path::PathBuf {
    match agent {
        Agent::Pi => agent.config_dir(user_home).join(PI_EXTENSION),
        _ => agent.file(user_home),
    }
}

/// Whether an agent's hooks tell ag that it waits on its person. Only Claude
/// Code and pi have an event for it that the hooks use.
pub fn tells_blocked(agent: Agent) -> bool {
    matches!(agent, Agent::Claude | Agent::Pi)
}

/// Whether an agent takes the mail hooks: Claude Code, Codex and pi do.
pub fn takes(agent: Agent) -> bool {
    matches!(agent, Agent::Claude | Agent::Codex | Agent::Pi)
}

// ag writes the pi extension whole. A file of that name that ag did not
// write is the user's, so it stays.
fn pi_owned(text: &str) -> Result<(), String> {
    if text.lines().next().is_some_and(|l| l.contains(PI_MARKER)) {
        Ok(())
    } else {
        Err("a file of that name that ag did not write is there, so it stays".into())
    }
}

/// The file's text with every mail hook of the agent present.
pub fn updated(agent: Agent, text: &str) -> Result<String, String> {
    if agent == Agent::Pi {
        if !text.is_empty() {
            pi_owned(text)?;
        }
        return Ok(PI_MAIL.to_string());
    }
    let entries: Vec<Entry> = entries(agent).into_iter().map(|(_, e)| e).collect();
    with_entries(text, &entries)
}

/// The mail hooks in the file exactly as the installer writes them.
pub fn installed(agent: Agent, text: &str) -> Vec<&'static str> {
    if agent == Agent::Pi {
        return if text == PI_MAIL {
            PI_HOOKS.to_vec()
        } else {
            Vec::new()
        };
    }
    let root = parsed(text).unwrap_or(Value::Null);
    entries(agent)
        .into_iter()
        .filter(|(_, entry)| {
            root.get("hooks")
                .and_then(|h| h.get(entry.event)?.as_array())
                .is_some_and(|groups| groups.contains(&entry.group()))
        })
        .map(|(name, _)| name)
        .collect()
}

/// The file's text with every mail hook taken out, and the a3t hooks and
/// the user's own left as they are.
pub fn removed(agent: Agent, text: &str) -> Result<String, String> {
    let mut root = parsed(text)?;
    let before = root.clone();
    if let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) {
        for (_, entry) in entries(agent) {
            let Some(groups) = hooks.get_mut(entry.event).and_then(Value::as_array_mut) else {
                continue;
            };
            for group in groups.iter_mut() {
                if let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) {
                    handlers.retain(|handler| !entry.owns(handler));
                }
            }
            groups.retain(|group| {
                group
                    .get("hooks")
                    .and_then(Value::as_array)
                    .is_none_or(|handlers| !handlers.is_empty())
            });
            if groups.is_empty() {
                hooks.remove(entry.event);
            }
        }
    }
    if root == before {
        return Ok(text.to_string());
    }
    let mut out = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    out.push('\n');
    Ok(out)
}

/// Puts the mail hooks of one agent into `edits`, or takes them out, and
/// says what changes.
pub fn plan(
    edits: &mut Edits,
    agent: Agent,
    user_home: &Path,
    install: bool,
) -> crate::Result<String> {
    if !takes(agent) {
        return Err(crate::Error::invalid(format!(
            "{} takes no mail hooks: it reads mail with `ag mail wait` or the MCP tools",
            agent.name()
        )));
    }
    let file = file(agent, user_home);
    let changed = match (install, agent) {
        (true, _) => edits.apply(&file, &|text| updated(agent, text))?,
        (false, Agent::Pi) => edits.remove(&file, &pi_owned)?,
        (false, _) => edits.apply(&file, &|text| removed(agent, text))?,
    };
    let what = match (install, changed) {
        (true, true) => "installed the ag mail hooks in",
        (true, false) => "ag mail hooks already present in",
        (false, true) => "took the ag mail hooks out of",
        (false, false) => "no ag mail hooks in",
    };
    let hint = match agent {
        Agent::Codex if install && changed => format!(". Next: {}", super::TRUST_HINT),
        Agent::Pi if changed && install => {
            ". pi loads it in a new session, or after /reload".to_string()
        }
        Agent::Pi if changed => ". A running pi session keeps it until /reload".to_string(),
        _ => String::new(),
    };
    Ok(format!("{}: {what} {}{hint}", agent.name(), file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mail_hooks_go_in_and_out_beside_the_users_own() {
        let mine = r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"say done"}]}]}}"#;
        let with = updated(Agent::Claude, mine).unwrap();
        assert_eq!(
            installed(Agent::Claude, &with),
            [
                "mail-start",
                "mail-stop",
                "mail-prompt",
                "note-prompt",
                "mail-notify",
                "mail-end",
                "mail-asks",
                "mail-answered",
                "mail-agent-end",
                "mail-dialog"
            ]
        );
        assert!(with.contains("ag mail hook stop 2>/dev/null || true # ag-mail-stop"));
        assert!(with.contains("ag note hook prompt 2>/dev/null || true # ag-note-prompt"));
        assert!(with.contains("say done"));
        assert_eq!(updated(Agent::Claude, &with).unwrap(), with);
        let without = removed(Agent::Claude, &with).unwrap();
        assert!(installed(Agent::Claude, &without).is_empty());
        assert!(without.contains("say done"));
        assert!(!without.contains("SessionEnd"));

        let codex = updated(Agent::Codex, "").unwrap();
        assert_eq!(
            installed(Agent::Codex, &codex),
            ["mail-start", "mail-stop", "mail-prompt", "note-prompt"]
        );
        assert!(!codex.contains("Notification"));
        assert!(!codex.contains("PermissionRequest"));
        assert!(!codex.contains("Elicitation"));
    }

    #[test]
    fn the_pi_extension_is_written_whole_and_only_ag_s_is_replaced() {
        assert!(PI_MAIL.lines().next().unwrap().contains(PI_MARKER));
        assert_eq!(updated(Agent::Pi, "").unwrap(), PI_MAIL);
        assert_eq!(installed(Agent::Pi, PI_MAIL), PI_HOOKS);
        // An older extension of ag's is replaced by this one.
        let old = "// ag mail for pi. # ag-mail-pi\nexport default function () {}\n";
        assert!(installed(Agent::Pi, old).is_empty());
        assert_eq!(updated(Agent::Pi, old).unwrap(), PI_MAIL);
        // A user's own file of that name stays.
        let mine = "export default function (pi) {}\n";
        assert!(updated(Agent::Pi, mine).is_err());
        assert!(pi_owned(mine).is_err());
        for (argument, hook) in [
            ("session-start", "session_start"),
            ("session-start", "session_compact"),
            ("stop", "agent_end"),
            ("prompt", "before_agent_start"),
            ("end", "session_shutdown"),
            ("notify", "ui_prompt_start"),
            ("prompt", "ui_prompt_end"),
        ] {
            assert!(
                PI_MAIL.contains(&format!("hook(\"{argument}\"")),
                "{argument}"
            );
            assert!(PI_MAIL.contains(&format!("pi.on(\"{hook}\"")), "{hook}");
        }
        assert!(PI_MAIL.contains("run(\"note\", \"prompt\""));
    }

    #[test]
    fn the_pi_extension_goes_in_and_out_of_pi_s_folder() {
        let home = std::env::temp_dir().join(format!("ag-pi-mail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let file = home.join(".pi/agent/extensions/ag-mail.ts");

        let mut edits = Edits::default();
        let line = plan(&mut edits, Agent::Pi, &home, true).unwrap();
        assert!(
            line.starts_with("pi: installed the ag mail hooks in"),
            "{line}"
        );
        edits.write().unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), PI_MAIL);

        let mut edits = Edits::default();
        let line = plan(&mut edits, Agent::Pi, &home, true).unwrap();
        assert!(line.contains("already present"), "{line}");
        edits.write().unwrap();

        let mut edits = Edits::default();
        let line = plan(&mut edits, Agent::Pi, &home, false).unwrap();
        assert!(
            line.starts_with("pi: took the ag mail hooks out of"),
            "{line}"
        );
        edits.write().unwrap();
        assert!(!file.exists());

        let mut edits = Edits::default();
        let line = plan(&mut edits, Agent::Pi, &home, false).unwrap();
        assert!(line.starts_with("pi: no ag mail hooks in"), "{line}");
        edits.write().unwrap();

        // The user's own file of that name is neither replaced nor deleted.
        std::fs::write(&file, "export default function () {}\n").unwrap();
        for install in [true, false] {
            let mut edits = Edits::default();
            assert!(plan(&mut edits, Agent::Pi, &home, install).is_err());
        }
        assert!(file.exists());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn an_az_mail_hook_is_replaced_by_the_ag_one_and_removed_too() {
        let old = r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"az mail hook stop 2>/dev/null || true # ag-mail-stop","timeout":15}]}]}}"#;
        let new = updated(Agent::Codex, old).unwrap();
        assert_eq!(new.matches("# ag-mail-stop").count(), 1, "{new}");
        assert!(!new.contains("az mail hook"), "{new}");
        let without = removed(Agent::Codex, old).unwrap();
        assert!(!without.contains("ag-mail-stop"), "{without}");
    }
}
