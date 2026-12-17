use super::{BINS, SECRET_CHANGES};
use toml::{Table, Value};

const TABLE: &str = "sandbox_workspace_write";
const KEY: &str = "writable_roots";
const HEAD: &str = "# ag hooks install --permissions writes this file. ag replaces any change.";
// The head line from before the rename, so a file that it wrote is still
// a3t's and gets the new head.
const LEGACY_HEAD: &str =
    "# az hooks install --permissions writes this file. az replaces any change.";

// `allow` runs the command outside the sandbox, so `ag` can reach the ag
// server and write this machine's cache. Codex reads every `.rules` file in the
// folder, and the most restrictive match wins, so the secret changes still
// prompt and a rule of the owner that forbids more still holds.
fn rules() -> String {
    let mut out = format!("{HEAD}\n");
    for bin in BINS {
        out.push_str(&format!(
            "prefix_rule(pattern = [\"{bin}\"], decision = \"allow\")\n"
        ));
    }
    let verbs: Vec<String> = SECRET_CHANGES.iter().map(|v| format!("\"{v}\"")).collect();
    for bin in BINS {
        out.push_str(&format!(
            "prefix_rule(pattern = [\"{bin}\", \"secrets\", [{}]], decision = \"prompt\")\n",
            verbs.join(", ")
        ));
    }
    out
}

// The whole file belongs to a3t. A file of that name without the head line
// is the owner's, so it stays.
pub fn rules_updated(text: &str) -> Result<String, String> {
    if text.is_empty() || matches!(text.lines().next(), Some(HEAD | LEGACY_HEAD)) {
        Ok(rules())
    } else {
        Err("this file has no a3t head line, so it is the owner's and stays as it is".into())
    }
}

fn parsed(text: &str) -> Result<Table, String> {
    text.parse::<Table>()
        .map_err(|e| format!("not valid TOML ({})", e.message()))
}

fn roots(table: &Table) -> Result<Option<Vec<String>>, String> {
    let Some(section) = table.get(TABLE) else {
        return Ok(None);
    };
    let section = section
        .as_table()
        .ok_or(format!("{TABLE} is not a table"))?;
    let Some(list) = section.get(KEY) else {
        return Ok(Some(Vec::new()));
    };
    list.as_array()
        .ok_or(format!("{TABLE}.{KEY} is not a list"))?
        .iter()
        .map(|v| {
            v.as_str()
                .map(String::from)
                .ok_or(format!("{TABLE}.{KEY} holds a value that is not text"))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

fn is_header(line: &str) -> bool {
    line.trim_start().starts_with('[')
}

fn is_key(line: &str, key: &str) -> bool {
    line.trim_start()
        .strip_prefix(key)
        .is_some_and(|rest| rest.trim_start().starts_with('='))
}

type Lines = Vec<(String, String)>;

// Each line with its own end, so an edit keeps the ends of the other lines.
fn split(text: &str) -> Lines {
    text.split_inclusive('\n')
        .map(|seg| {
            let (content, end) = match seg.strip_suffix("\r\n") {
                Some(c) => (c, "\r\n"),
                None => match seg.strip_suffix('\n') {
                    Some(c) => (c, "\n"),
                    None => (seg, ""),
                },
            };
            (content.to_string(), end.to_string())
        })
        .collect()
}

fn join(lines: &Lines) -> String {
    lines.iter().map(|(c, e)| format!("{c}{e}")).collect()
}

// A new line after `at` takes the end of that line. The last line of a file
// with no last newline gets one, and the new line takes its place as last.
fn insert_after(lines: &mut Lines, at: usize, content: String, newline: &str) {
    let end = if lines[at].1.is_empty() {
        lines[at].1 = newline.to_string();
        String::new()
    } else {
        lines[at].1.clone()
    };
    lines.insert(at + 1, (content, end));
}

// The lines with the root put into the table whose header is on line `h`.
// The root goes first in the list, just after its `[`, so the other values,
// their comments and the line breaks stay as they are.
fn edit_at(lines: &Lines, h: usize, quoted: &str, empty: bool, newline: &str) -> Option<Lines> {
    let mut out = lines.clone();
    let end = lines[h + 1..]
        .iter()
        .position(|(l, _)| is_header(l))
        .map_or(lines.len(), |p| h + 1 + p);
    match lines[h + 1..end].iter().position(|(l, _)| is_key(l, KEY)) {
        None => insert_after(&mut out, h, format!("{KEY} = [{quoted}]"), newline),
        Some(p) => {
            let line = &lines[h + 1 + p].0;
            let equals = line.find('=')?;
            let open = equals + line[equals..].find('[')?;
            let gap = if empty { "" } else { ", " };
            out[h + 1 + p].0 = format!("{}{quoted}{gap}{}", &line[..=open], &line[open + 1..]);
        }
    }
    Some(out)
}

// The file is edited as text, so the owner's comments, order and line ends
// stay. A parse of the result must show that only the list changed.
const PROFILE: &str = "default_permissions";
pub const PROFILE_NOTE: &str = "default_permissions selects a permissions profile, and Codex ignores writable_roots there. Add the store folders to that profile by hand";

// With a permissions profile, a grant in writable_roots does nothing, and a
// report of success would be false.
pub fn profile(config: &str) -> bool {
    parsed(config).is_ok_and(|t| t.contains_key(PROFILE))
}

pub fn config_updated(text: &str, wanted: &[String]) -> Result<String, String> {
    let before = parsed(text)?;
    if crate::hooks_install::codex_off(text) {
        return Err("features.hooks turns the hooks off, so the guard would not run".into());
    }
    if before.contains_key(PROFILE) {
        return Err(PROFILE_NOTE.into());
    }
    let current = roots(&before)?;
    let present = current.clone().unwrap_or_default();
    let new: Vec<&String> = wanted.iter().filter(|w| !present.contains(w)).collect();
    if new.is_empty() {
        return Ok(text.to_string());
    }
    let mut all: Vec<String> = new.iter().map(|w| w.to_string()).collect();
    all.extend(present);
    let mut expected = before;
    expected
        .entry(TABLE)
        .or_insert_with(|| Value::Table(Table::new()))
        .as_table_mut()
        .ok_or(format!("{TABLE} is not a table"))?
        .insert(
            KEY.to_string(),
            Value::Array(all.into_iter().map(Value::String).collect()),
        );

    let quoted = new
        .iter()
        .map(|w| Value::String(w.to_string()).to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines = split(text);
    let candidates: Vec<Lines> = match &current {
        None => {
            let mut out = lines.clone();
            let last_end = match out.last_mut() {
                Some(last) if last.1.is_empty() => {
                    last.1 = newline.to_string();
                    ""
                }
                _ => newline,
            };
            if out.last().is_some_and(|l| !l.0.trim().is_empty()) {
                out.push((String::new(), newline.to_string()));
            }
            out.push((format!("[{TABLE}]"), newline.to_string()));
            out.push((format!("{KEY} = [{quoted}]"), last_end.to_string()));
            vec![out]
        }
        // A header line can also sit inside a string. The parse below keeps
        // only the edit of the real table.
        Some(present) => lines
            .iter()
            .enumerate()
            .filter(|(_, (l, _))| l.split('#').next().unwrap_or("").trim() == format!("[{TABLE}]"))
            .filter_map(|(h, _)| edit_at(&lines, h, &quoted, present.is_empty(), newline))
            .collect(),
    };
    candidates
        .iter()
        .map(join)
        .find(|new| parsed(new).ok().as_ref() == Some(&expected))
        .ok_or(format!(
            "no edit of {TABLE}.{KEY} changes only that list, so add {quoted} by hand"
        ))
}

fn listed(config: &str) -> Vec<String> {
    parsed(config)
        .ok()
        .and_then(|t| roots(&t).ok().flatten())
        .unwrap_or_default()
}

/// The writable roots in `config`, as written.
pub fn writable(config: &str) -> Vec<String> {
    listed(config)
}

pub fn present(
    config: &str,
    rules_text: &str,
    wanted: Option<&[String]>,
) -> Vec<(&'static str, bool)> {
    let listed = listed(config);
    let store = wanted.is_some_and(|w| w.iter().all(|x| listed.contains(x)));
    vec![("store", store), ("az", rules_text == rules())]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rules_file_from_before_the_rename_gets_the_ag_head() {
        let old = rules().replacen(HEAD, LEGACY_HEAD, 1);
        assert_eq!(rules_updated(&old).unwrap(), rules());
        assert!(rules_updated("# mine\n").is_err());
    }
}
