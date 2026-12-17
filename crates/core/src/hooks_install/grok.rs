use super::{GUARD_COMMAND, GUARD_MARKER, LEGACY_GUARD_MARKER};

const HANDLER_TABLE: &str = "[[hooks.PreToolUse.hooks]]";

// The file is edited as text, one block at its end, because it also holds
// the user's own settings and comments, which a TOML writer would reorder.
pub fn updated(text: &str) -> Result<String, String> {
    text.parse::<toml::Table>()
        .map_err(|e| format!("not valid TOML ({})", e.message()))?;
    let line = format!("  command = {}", toml::Value::String(GUARD_COMMAND.into()));
    let mut found = false;
    let mut table = "";
    let lines: Vec<&str> = text
        .lines()
        .map(|l| {
            let trimmed = l.trim();
            if trimmed.starts_with('[') {
                table = trimmed;
                return l;
            }
            // Only a handler of PreToolUse is the guard. The same marker in
            // another table is the user's line.
            let own = table == HANDLER_TABLE
                && trimmed.strip_prefix("command = ").is_some_and(|value| {
                    let value = value.trim_end_matches(['"', '\'']).trim_end();
                    value.ends_with(GUARD_MARKER) || value.ends_with(LEGACY_GUARD_MARKER)
                });
            if own {
                found = true;
                line.as_str()
            } else {
                l
            }
        })
        .collect();
    let new = if found {
        let mut joined = lines.join("\n");
        if text.ends_with('\n') {
            joined.push('\n');
        }
        joined
    } else {
        let gap = if text.is_empty() || text.ends_with("\n\n") {
            ""
        } else if text.ends_with('\n') {
            "\n"
        } else {
            "\n\n"
        };
        format!(
            "{text}{gap}[[hooks.PreToolUse]]\n  {HANDLER_TABLE}\n  type = \"command\"\n{line}\n  timeout = 10\n"
        )
    };
    new.parse::<toml::Table>()
        .map_err(|e| format!("the block does not fit this file ({})", e.message()))?;
    Ok(new)
}
