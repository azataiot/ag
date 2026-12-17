use super::GUARD_COMMAND;
use serde_json::{Map, Value, json};

const KEY: &str = "ag-guard";
// The name an older ag kept its hook set under. It goes when the set is
// written under the current name, so the guard never runs twice.
const LEGACY_KEY: &str = "a3t-guard";

// agy keeps each hook set under its own top-level name.
pub fn updated(text: &str) -> Result<String, String> {
    let mut root: Value = if text.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str(text).map_err(|e| format!("not valid JSON ({e})"))?
    };
    let wanted = json!({
        "PreToolUse": [{
            "matcher": "run_command|read_file|write_file|edit_file",
            "hooks": [{"type": "command", "command": GUARD_COMMAND, "timeout": 10}]
        }]
    });
    let object = root
        .as_object_mut()
        .ok_or("the top-level JSON value is not an object")?;
    if object.get(KEY) == Some(&wanted) && !object.contains_key(LEGACY_KEY) {
        return Ok(text.to_string());
    }
    object.remove(LEGACY_KEY);
    object.insert(KEY.into(), wanted);
    let mut out = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    out.push('\n');
    Ok(out)
}
