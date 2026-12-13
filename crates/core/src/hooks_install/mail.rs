// The ag mail hooks: an agent hears of new mail when its session starts
// and when it stops, and tells the server when it works, waits on its
// person or ends. They are installed apart from the a3t hooks, by
// `ag mail hooks install`, because only an agent that takes mail needs them.

use super::events::{Entry, parsed, with_entries};
use super::{Agent, Edits};
use serde_json::Value;
use std::path::Path;

// A hook waits on the server at most this long, so a dead network never
// holds a session.
const TIMEOUT: u64 = 15;

// name, event, marker, command argument, Claude only
const HOOKS: [(&str, &str, &str, &str, bool); 5] = [
    (
        "mail-start",
        "SessionStart",
        "# ag-mail-start",
        "session-start",
        false,
    ),
    ("mail-stop", "Stop", "# ag-mail-stop", "stop", false),
    (
        "mail-prompt",
        "UserPromptSubmit",
        "# ag-mail-prompt",
        "prompt",
        false,
    ),
    (
        "mail-notify",
        "Notification",
        "# ag-mail-notify",
        "notify",
        true,
    ),
    ("mail-end", "SessionEnd", "# ag-mail-end", "end", true),
];

fn entries(agent: Agent) -> Vec<(&'static str, Entry)> {
    let claude = agent == Agent::Claude;
    HOOKS
        .iter()
        .filter(|hook| claude || !hook.4)
        .map(|&(name, event, marker, argument, _)| {
            // Only what the hook prints for the agent goes to stdout: a
            // problem goes nowhere, and the hook never fails the session.
            let command = format!("ag mail hook {argument} 2>/dev/null || true {marker}");
            (
                name,
                Entry {
                    event,
                    marker,
                    command,
                    matcher: None,
                    timeout: Some(TIMEOUT),
                },
            )
        })
        .collect()
}

/// Whether an agent takes the mail hooks: Claude Code and Codex do.
pub fn takes(agent: Agent) -> bool {
    matches!(agent, Agent::Claude | Agent::Codex)
}

/// The file's text with every mail hook of the agent present.
pub fn updated(agent: Agent, text: &str) -> Result<String, String> {
    let entries: Vec<Entry> = entries(agent).into_iter().map(|(_, e)| e).collect();
    with_entries(text, &entries)
}

/// The mail hooks in the file exactly as the installer writes them.
pub fn installed(agent: Agent, text: &str) -> Vec<&'static str> {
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
    let file = agent.file(user_home);
    let changed = if install {
        edits.apply(&file, &|text| updated(agent, text))?
    } else {
        edits.apply(&file, &|text| removed(agent, text))?
    };
    let what = match (install, changed) {
        (true, true) => "installed the ag mail hooks in",
        (true, false) => "ag mail hooks already present in",
        (false, true) => "took the ag mail hooks out of",
        (false, false) => "no ag mail hooks in",
    };
    let hint = if install && changed && agent == Agent::Codex {
        format!(". Next: {}", super::TRUST_HINT)
    } else {
        String::new()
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
                "mail-notify",
                "mail-end"
            ]
        );
        assert!(with.contains("ag mail hook stop 2>/dev/null || true # ag-mail-stop"));
        assert!(with.contains("say done"));
        assert_eq!(updated(Agent::Claude, &with).unwrap(), with);
        let without = removed(Agent::Claude, &with).unwrap();
        assert!(installed(Agent::Claude, &without).is_empty());
        assert!(without.contains("say done"));
        assert!(!without.contains("SessionEnd"));

        let codex = updated(Agent::Codex, "").unwrap();
        assert_eq!(
            installed(Agent::Codex, &codex),
            ["mail-start", "mail-stop", "mail-prompt"]
        );
        assert!(!codex.contains("Notification"));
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
