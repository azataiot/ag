use super::{GUARD_COMMAND, GUARD_MARKER, LEGACY_GUARD_MARKER};
use serde_json::{Map, Value, json};

const START_MARKER: &str = "# ag-hook-start";
const STOP_MARKER: &str = "# ag-hook-stop";
// The markers an older ag wrote, in the order of MARKERS. An entry that
// ends with one is ag's too.
pub const LEGACY_MARKERS: [&str; 3] = ["# a3t-hook-start", "# a3t-hook-stop", LEGACY_GUARD_MARKER];

pub const MARKERS: [(&str, &str); 3] = [
    ("session-start", START_MARKER),
    ("stop", STOP_MARKER),
    ("guard", GUARD_MARKER),
];

// A sync that hangs on a dead network must not hold a session.
const START_TIMEOUT: u64 = 30;
const GUARD_TIMEOUT: u64 = 10;

pub(super) struct Entry {
    pub(super) event: &'static str,
    pub(super) marker: &'static str,
    // The marker an older ag ended the same entry with.
    pub(super) legacy_marker: Option<&'static str>,
    pub(super) command: String,
    pub(super) matcher: Option<&'static str>,
    pub(super) timeout: Option<u64>,
}

// Claude Code and Codex share one hook file shape. Only Claude runs in the
// desktop app, whose File Pane needs the hint, and only Claude matches tools
// by name.
fn entries(claude: bool) -> [Entry; 3] {
    let hint = if claude { " --file-pane-hint" } else { "" };
    [
        Entry {
            event: "SessionStart",
            marker: START_MARKER,
            legacy_marker: Some(LEGACY_MARKERS[0]),
            command: format!("ag hook session-start{hint} 2>&1 || true {START_MARKER}"),
            matcher: None,
            timeout: Some(START_TIMEOUT),
        },
        Entry {
            event: "Stop",
            marker: STOP_MARKER,
            legacy_marker: Some(LEGACY_MARKERS[1]),
            command: format!("ag hook stop >/dev/null 2>&1 || true {STOP_MARKER}"),
            matcher: None,
            timeout: None,
        },
        Entry {
            event: "PreToolUse",
            marker: GUARD_MARKER,
            legacy_marker: Some(LEGACY_MARKERS[2]),
            command: GUARD_COMMAND.to_string(),
            matcher: claude.then_some("Bash|Read|Grep|Glob|Edit|Write|MultiEdit|NotebookEdit"),
            timeout: Some(GUARD_TIMEOUT),
        },
    ]
}

impl Entry {
    pub(super) fn group(&self) -> Value {
        let mut handler = json!({"type": "command", "command": self.command});
        if let Some(timeout) = self.timeout {
            handler["timeout"] = json!(timeout);
        }
        let mut group = Map::new();
        if let Some(matcher) = self.matcher {
            group.insert("matcher".into(), json!(matcher));
        }
        group.insert("hooks".into(), json!([handler]));
        Value::Object(group)
    }

    // A command is this entry's own only when its marker, or the marker an
    // older ag wrote, ends it. The same text inside another command is the
    // user's.
    pub(super) fn owns(&self, handler: &Value) -> bool {
        handler
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim_end)
            .is_some_and(|c| {
                c.ends_with(self.marker) || self.legacy_marker.is_some_and(|m| c.ends_with(m))
            })
    }
}

pub(super) fn parsed(text: &str) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    serde_json::from_str(text).map_err(|e| format!("not valid JSON ({e})"))
}

// The names of the entries that are in the file exactly as the installer
// writes them, in the event they belong to.
pub fn installed(text: &str, claude: bool) -> Vec<&'static str> {
    let root = parsed(text).unwrap_or(Value::Null);
    entries(claude)
        .iter()
        .zip(MARKERS)
        .filter(|(entry, _)| {
            root.get("hooks")
                .and_then(|h| h.get(entry.event)?.as_array())
                .is_some_and(|groups| groups.contains(&entry.group()))
        })
        .map(|(_, (name, _))| name)
        .collect()
}

// Codex names a hook by its event in snake case, the index of its group and
// the index of the handler in the group.
fn snake(event: &str) -> String {
    let mut out = String::new();
    for (i, c) in event.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// Each a3t entry in the file, with the place Codex names it by:
/// `<event>:<group>:<handler>`.
pub fn places(text: &str, claude: bool) -> Vec<(&'static str, String)> {
    let root = parsed(text).unwrap_or(Value::Null);
    let mut out = Vec::new();
    for (entry, (name, _)) in entries(claude).iter().zip(MARKERS) {
        let Some(groups) = root
            .get("hooks")
            .and_then(|h| h.get(entry.event)?.as_array())
        else {
            continue;
        };
        for (g, group) in groups.iter().enumerate() {
            let handlers = group.get("hooks").and_then(Value::as_array);
            for (h, handler) in handlers.into_iter().flatten().enumerate() {
                if entry.owns(handler) {
                    out.push((name, format!("{}:{g}:{h}", snake(entry.event))));
                }
            }
        }
    }
    out
}

pub fn updated(text: &str, claude: bool) -> Result<String, String> {
    with_entries(text, &entries(claude))
}

// The file's text with each entry present in its current shape.
pub(super) fn with_entries(text: &str, entries: &[Entry]) -> Result<String, String> {
    let mut root = parsed(text)?;
    let before = root.clone();
    let hooks = root
        .as_object_mut()
        .ok_or("the top-level JSON value is not an object")?
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or("\"hooks\" is not an object")?;
    for entry in entries {
        let groups = hooks
            .entry(entry.event)
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .ok_or(format!("hooks.{} is not a list", entry.event))?;
        let wanted = entry.group();
        if groups.contains(&wanted) {
            continue;
        }
        // An entry of an older shape goes, with its matcher and timeout, and
        // the current one is added whole.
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
        groups.push(wanted);
    }
    if root == before {
        return Ok(text.to_string());
    }
    let mut out = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    out.push('\n');
    Ok(out)
}
