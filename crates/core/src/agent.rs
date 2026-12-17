use crate::hooks_install::Agent;

pub const OVERRIDE: &str = "AG_AGENT";
/// The former name of [`OVERRIDE`], which still works for one release.
pub const LEGACY_OVERRIDE: &str = "A3T_AGENT";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detected {
    pub name: String,
    pub variable: &'static str,
    pub session: Option<String>,
}

#[derive(Debug, Default)]
pub struct Detection {
    pub agent: Option<Detected>,
    pub warning: Option<String>,
}

// Claude starts other agents, and a child inherits its variables, so Claude
// comes last. Only exact names count: a plugin in a Claude shell sets
// variables that start with the name of another agent.
// pi sets PI_SESSION_ID only in the shell of its bash tool; its marker
// PI_CODING_AGENT reaches every child of pi, so it is no sign.
const SIGNS: [(Agent, &str); 5] = [
    (Agent::Codex, "CODEX_THREAD_ID"),
    (Agent::Grok, "GROK_SESSION_ID"),
    (Agent::Agy, "ANTIGRAVITY_CONVERSATION_ID"),
    (Agent::Pi, "PI_SESSION_ID"),
    (Agent::Claude, "CLAUDE_CODE_SESSION_ID"),
];
const CLAUDE_FLAG: &str = "CLAUDECODE";

fn valid_name(name: &str) -> bool {
    (1..=20).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub(crate) fn valid_session(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

pub fn detect(get: impl Fn(&str) -> Option<String>) -> Detection {
    let get = |name: &str| get(name).filter(|v| !v.is_empty());
    let session_of = |name: &str| {
        SIGNS
            .iter()
            .find(|(agent, _)| agent.name() == name)
            .and_then(|(_, var)| get(var))
            .filter(|id| valid_session(id))
    };
    let mut warning = None;
    if let Some(name) = get(OVERRIDE) {
        if valid_name(&name) {
            return Detection {
                agent: Some(Detected {
                    session: session_of(&name),
                    name,
                    variable: OVERRIDE,
                }),
                warning: None,
            };
        }
        warning = Some(format!(
            "{OVERRIDE} is not one word of a-z, 0-9 and -, at most 20 characters, so it is skipped"
        ));
    }
    let found = SIGNS
        .iter()
        .find(|(_, var)| get(var).is_some())
        .map(|(agent, var)| (*agent, *var))
        .or_else(|| {
            (get(CLAUDE_FLAG).as_deref() == Some("1")).then_some((Agent::Claude, CLAUDE_FLAG))
        });
    Detection {
        agent: found.map(|(agent, variable)| Detected {
            name: agent.name().to_string(),
            variable,
            session: session_of(agent.name()),
        }),
        warning,
    }
}

pub fn from_env() -> Detection {
    detect(|name| {
        if name == OVERRIDE {
            crate::env::var(OVERRIDE)
        } else {
            std::env::var(name).ok()
        }
    })
}

// The names of the agent variables that are set, never their values.
pub fn present(get: impl Fn(&str) -> Option<String>) -> Vec<&'static str> {
    [OVERRIDE, LEGACY_OVERRIDE]
        .into_iter()
        .chain(SIGNS.iter().map(|(_, var)| *var))
        .chain([CLAUDE_FLAG])
        .filter(|var| get(var).is_some_and(|v| !v.is_empty()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn from(vars: &[(&str, &str)]) -> Detection {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        detect(|name| map.get(name).cloned())
    }

    fn name(vars: &[(&str, &str)]) -> Option<String> {
        from(vars).agent.map(|d| d.name)
    }

    #[test]
    fn each_agent_is_found_by_its_own_variable() {
        assert_eq!(
            name(&[("CODEX_THREAD_ID", "t-1")]).as_deref(),
            Some("codex")
        );
        assert_eq!(name(&[("GROK_SESSION_ID", "g-1")]).as_deref(), Some("grok"));
        assert_eq!(
            name(&[("ANTIGRAVITY_CONVERSATION_ID", "a-1")]).as_deref(),
            Some("agy")
        );
        assert_eq!(
            name(&[("CLAUDE_CODE_SESSION_ID", "c-1")]).as_deref(),
            Some("claude")
        );
        assert_eq!(name(&[("CLAUDECODE", "1")]).as_deref(), Some("claude"));
        assert_eq!(name(&[]), None);
    }

    #[test]
    fn pi_is_found_by_its_session_and_comes_before_claude() {
        let pi = from(&[
            ("PI_CODING_AGENT", "true"),
            ("PI_SESSION_ID", "0199a2b4-pi"),
            ("CLAUDECODE", "1"),
            ("CLAUDE_CODE_SESSION_ID", "c-1"),
        ])
        .agent
        .unwrap();
        assert_eq!(pi.name, "pi");
        assert_eq!(pi.variable, "PI_SESSION_ID");
        assert_eq!(pi.session.as_deref(), Some("0199a2b4-pi"));
        // The marker alone reaches every child of pi, so it names no agent.
        assert_eq!(name(&[("PI_CODING_AGENT", "true")]), None);
        let named = from(&[("AG_AGENT", "pi"), ("PI_SESSION_ID", "p-1")])
            .agent
            .unwrap();
        assert_eq!(named.session.as_deref(), Some("p-1"));
    }

    #[test]
    fn claude_comes_last_and_only_exact_names_count() {
        let both = from(&[
            ("CLAUDECODE", "1"),
            ("CLAUDE_CODE_SESSION_ID", "c-1"),
            ("CODEX_THREAD_ID", "t-1"),
        ])
        .agent
        .unwrap();
        assert_eq!(both.name, "codex");
        assert_eq!(both.variable, "CODEX_THREAD_ID");
        assert_eq!(both.session.as_deref(), Some("t-1"));
        assert_eq!(
            name(&[("CODEX_COMPANION_SESSION_ID", "x"), ("CLAUDECODE", "1")]).as_deref(),
            Some("claude")
        );
        assert_eq!(name(&[("CLAUDECODE", "0")]), None);
        assert_eq!(name(&[("CODEX_THREAD_ID", "")]), None);
    }

    #[test]
    fn the_session_comes_only_from_the_named_agent() {
        let claude = from(&[("CLAUDECODE", "1")]).agent.unwrap();
        assert_eq!(claude.variable, "CLAUDECODE");
        assert_eq!(claude.session, None);
        let claude = from(&[("CLAUDECODE", "1"), ("CLAUDE_CODE_SESSION_ID", "c-1")])
            .agent
            .unwrap();
        assert_eq!(claude.variable, "CLAUDE_CODE_SESSION_ID");
        assert_eq!(claude.session.as_deref(), Some("c-1"));
        let named = from(&[
            ("AG_AGENT", "codex"),
            ("CODEX_THREAD_ID", "t-1"),
            ("CLAUDE_CODE_SESSION_ID", "c-1"),
        ])
        .agent
        .unwrap();
        assert_eq!(named.variable, "AG_AGENT");
        assert_eq!(named.session.as_deref(), Some("t-1"));
        let other = from(&[("AG_AGENT", "mybot"), ("CLAUDE_CODE_SESSION_ID", "c-1")])
            .agent
            .unwrap();
        assert_eq!(other.name, "mybot");
        assert_eq!(other.session, None);
        assert_eq!(
            from(&[("CODEX_THREAD_ID", "bad id\n")])
                .agent
                .unwrap()
                .session,
            None
        );
    }

    #[test]
    fn the_override_wins_and_a_bad_one_is_named_and_skipped() {
        assert_eq!(
            name(&[
                ("AG_AGENT", "mybot"),
                ("CLAUDECODE", "1"),
                ("CODEX_THREAD_ID", "t")
            ])
            .as_deref(),
            Some("mybot")
        );
        for bad in ["My Bot", "a/b", "x".repeat(21).as_str(), "Claude"] {
            let found = from(&[("AG_AGENT", bad), ("CLAUDECODE", "1")]);
            assert_eq!(
                found.agent.map(|d| d.name).as_deref(),
                Some("claude"),
                "{bad}"
            );
            let warning = found.warning.expect(bad);
            assert!(
                warning.contains("AG_AGENT") && !warning.contains(bad),
                "{warning}"
            );
        }
        assert_eq!(
            name(&[("AG_AGENT", &"x".repeat(20))]).map(|n| n.len()),
            Some(20)
        );
        let empty = from(&[("AG_AGENT", ""), ("CLAUDECODE", "1")]);
        assert_eq!(empty.agent.map(|d| d.name).as_deref(), Some("claude"));
        assert!(empty.warning.is_none());
    }
}
