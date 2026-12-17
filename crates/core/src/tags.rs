// Tags: short global names, such as #macos, that docs and tasks carry so
// work on one subject is found across every project. This module holds
// what needs no database: how a name is written, how a doc's frontmatter
// carries its tags, and which known tag is closest to an unknown one. The
// vocabulary itself, which tags exist and their aliases, is the server's.

use crate::docs::frontmatter;
use crate::{Error, Result};

/// The longest tag, in characters.
pub const MAX_NAME: usize = 40;
/// The longest description of a tag, in bytes.
pub const MAX_DESCRIPTION: usize = 200;

/// A tag name as ag keeps it: `#MacOS` and `macOS` become `macos`, and
/// `mac os` or `mac_os` become `mac-os`. A name is lowercase letters of any
/// script, digits and hyphens, 1 to 40 characters.
pub fn normalize(input: &str) -> Result<String> {
    let trimmed = input.trim().trim_start_matches('#').trim();
    let mut name = String::new();
    for c in trimmed.chars() {
        if c.is_whitespace() || c == '_' || c == '-' {
            if !name.is_empty() && !name.ends_with('-') {
                name.push('-');
            }
        } else if c.is_alphanumeric() {
            name.extend(c.to_lowercase());
        } else {
            return Err(not_a_name(input));
        }
    }
    let name = name.trim_end_matches('-').to_string();
    let length = name.chars().count();
    if length == 0 || length > MAX_NAME {
        return Err(not_a_name(input));
    }
    Ok(name)
}

fn not_a_name(input: &str) -> Error {
    Error::invalid(format!(
        "`{}` is not a tag name: a tag is lowercase letters, digits and hyphens, \
         1 to {MAX_NAME} characters, such as #macos",
        input.trim()
    ))
}

/// Checks a tag's one-line description.
pub fn check_description(text: &str) -> Result<()> {
    if text.trim().is_empty() || text.len() > MAX_DESCRIPTION {
        return Err(Error::invalid(format!(
            "a tag's description is one line of some text and at most {MAX_DESCRIPTION} bytes"
        )));
    }
    if text.chars().any(char::is_control) {
        return Err(Error::invalid(
            "a tag's description is one line, without control characters",
        ));
    }
    Ok(())
}

/// The tags a doc's frontmatter names, as written: `tags: [macos, rust]`,
/// `tags: macos, rust` or a list of `- macos` lines. A leading `#` is
/// dropped, since a tag shows as #macos everywhere it is read.
pub fn doc_tags(text: &str) -> Vec<String> {
    match frontmatter(text).get("tags") {
        Some(value) => split_list(value),
        None => Vec::new(),
    }
}

fn split_list(value: &str) -> Vec<String> {
    let value = value.trim();
    let value = value
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .unwrap_or(value);
    let mut tags: Vec<String> = Vec::new();
    for item in value.split(',') {
        let item = item.trim().trim_matches(['"', '\'']).trim();
        let item = item.trim_start_matches('#').trim();
        if !item.is_empty() && !tags.iter().any(|t| t == item) {
            tags.push(item.to_string());
        }
    }
    tags
}

/// The doc's text with its `tags:` line set to these tags, in this order,
/// and nothing else changed. No tags drops the line.
pub fn with_doc_tags(text: &str, tags: &[String]) -> String {
    let value = (!tags.is_empty()).then(|| format!("[{}]", tags.join(", ")));
    crate::docs::set_field(text, "tags", value.as_deref())
}

/// The tags with `from` turned into `to`, or taken off when there is no
/// `to`, in their order and each once; `None` when they don't carry `from`.
/// A tag that is not a tag name stays as it is.
pub fn renamed(tags: &[String], from: &str, to: Option<&str>) -> Option<Vec<String>> {
    if !tags.iter().any(|t| normalize(t).is_ok_and(|t| t == from)) {
        return None;
    }
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        let tag = match normalize(tag) {
            Ok(t) if t == from => match to {
                Some(to) => to.to_string(),
                None => continue,
            },
            Ok(t) => t,
            Err(_) => tag.clone(),
        };
        if !out.contains(&tag) {
            out.push(tag);
        }
    }
    Some(out)
}

/// A change to an item's tags, as `+macos -rust` reads on the command line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

impl Change {
    /// Reads `+macos`, `-rust` and a bare `macos`, which adds.
    pub fn parse(words: &[String]) -> Result<Change> {
        let mut change = Change::default();
        for word in words {
            let word = word.trim();
            if let Some(name) = word.strip_prefix('-') {
                change.remove.push(name.to_string());
            } else {
                change
                    .add
                    .push(word.strip_prefix('+').unwrap_or(word).to_string());
            }
        }
        if change.add.is_empty() && change.remove.is_empty() {
            return Err(Error::invalid(
                "name the tags to change, such as +macos to add one and -rust to take one off",
            ));
        }
        Ok(change)
    }

    /// The tags an item carries after this change: the ones it had, less
    /// the removed ones, then the added ones that are new. Names compare as
    /// they normalize, so `-MacOS` takes `macos` off.
    pub fn apply(&self, current: &[String]) -> Vec<String> {
        let key = |name: &str| normalize(name).unwrap_or_else(|_| name.to_string());
        let removed: Vec<String> = self.remove.iter().map(|n| key(n)).collect();
        let mut tags: Vec<String> = current
            .iter()
            .filter(|t| !removed.contains(&key(t)))
            .cloned()
            .collect();
        for name in &self.add {
            if !tags.iter().any(|t| key(t) == key(name)) {
                tags.push(name.clone());
            }
        }
        tags
    }
}

/// Of the known names, the one closest to `name`, when one is close enough
/// to be a likely slip: a few edits away, or one name inside the other.
pub fn closest<'a>(name: &str, known: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let wanted: Vec<char> = name.chars().collect();
    let limit = (wanted.len() / 4 + 1).min(3);
    let mut best: Option<(usize, &str)> = None;
    for candidate in known {
        let distance = if candidate.contains(name) || name.contains(candidate) {
            candidate.chars().count().abs_diff(wanted.len()).min(limit)
        } else {
            edit_distance(&wanted, &candidate.chars().collect::<Vec<_>>())
        };
        if distance <= limit && best.is_none_or(|(d, _)| distance < d) {
            best = Some((distance, candidate));
        }
    }
    best.map(|(_, name)| name)
}

// Edits from one name to the other: a letter added, dropped, changed, or
// two neighbours swapped.
fn edit_distance(a: &[char], b: &[char]) -> usize {
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = best;
        }
    }
    d[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_normalize() {
        assert_eq!(normalize("#MacOS").unwrap(), "macos");
        assert_eq!(normalize("macOS").unwrap(), "macos");
        assert_eq!(normalize("mac os").unwrap(), "mac-os");
        assert_eq!(normalize("  mac_os ").unwrap(), "mac-os");
        assert_eq!(normalize("mac--os-").unwrap(), "mac-os");
        assert_eq!(normalize("Ünïcode").unwrap(), "ünïcode");
        assert_eq!(normalize("日本語").unwrap(), "日本語");
        assert_eq!(normalize("rust2024").unwrap(), "rust2024");
    }

    #[test]
    fn bad_names_are_refused() {
        for bad in ["", "#", "-", "mac/os", "c++", "a.b", &"x".repeat(41)] {
            let e = normalize(bad).unwrap_err().to_string();
            assert!(e.contains("is not a tag name"), "{bad}: {e}");
        }
        assert_eq!(normalize(&"x".repeat(40)).unwrap().len(), 40);
    }

    #[test]
    fn doc_tags_read_every_form() {
        let inline = "---\ntitle: Plan\ntags: [macos, rust]\n---\nbody\n";
        assert_eq!(doc_tags(inline), ["macos", "rust"]);
        let bare = "---\ntags: macos, \"#rust\"\n---\n";
        assert_eq!(doc_tags(bare), ["macos", "rust"]);
        let block = "---\ntags:\n  - macos\n  - rust # a comment\n---\n";
        assert_eq!(doc_tags(block), ["macos", "rust"]);
        assert!(doc_tags("---\ntags: []\n---\n").is_empty());
        assert!(doc_tags("no frontmatter\n").is_empty());
    }

    #[test]
    fn doc_tags_are_written_inline() {
        let text = "---\ntitle: Plan\ntags:\n  - mac\n---\nbody\n";
        let tags = vec!["macos".to_string(), "rust".to_string()];
        let written = with_doc_tags(text, &tags);
        assert_eq!(
            written,
            "---\ntitle: Plan\ntags: [macos, rust]\n---\nbody\n"
        );
        assert_eq!(doc_tags(&written), tags);
        assert_eq!(
            with_doc_tags(&written, &[]),
            "---\ntitle: Plan\n---\nbody\n"
        );
    }

    #[test]
    fn changes_apply_in_order() {
        let words: Vec<String> = ["+macos", "-Rust", "linux"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let change = Change::parse(&words).unwrap();
        let current = vec!["rust".to_string(), "macos".to_string(), "ci".to_string()];
        assert_eq!(change.apply(&current), ["macos", "ci", "linux"]);
        assert!(Change::parse(&[]).is_err());
    }

    #[test]
    fn closest_names_a_likely_slip() {
        let known = ["macos", "rust", "linux", "kubernetes"];
        assert_eq!(closest("macso", known), Some("macos"));
        assert_eq!(closest("mac", known), Some("macos"));
        assert_eq!(closest("kubernetis", known), Some("kubernetes"));
        assert_eq!(closest("python", known), None);
    }
}
