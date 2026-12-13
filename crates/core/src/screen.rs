use crate::{Home, Result, git};
use std::path::{Path, PathBuf};

static CREDENTIAL_PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(concat!(
        r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
        r"|(?i:AGE-SECRET-KEY-(PQ-)?1[A-Z0-9]{20,})",
        r"|[a-z][a-z0-9+.-]*://[^\s/:@]+:[^\s/@]+@",
        r"|\b(sk|rk|pk)-[A-Za-z0-9_-]{20,}",
        r"|\bgh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{20,}",
        r"|\bxox[abprs]-[A-Za-z0-9-]{10,}",
        r"|\bAKIA[0-9A-Z]{16}\b|\bAIza[0-9A-Za-z_-]{35}",
        r"|\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.",
        r#"|(?i)"[a-z_-]*(api[_-]?key|secret|token|passw(or)?d)[a-z_-]*"\s*:\s*"[^"]{8,}""#,
        r#"|(?i)\b(api[_-]?key|secret|token|passw(or)?d)\b\s*[:=]\s*[^\s,;"'{}]{8,}"#,
    ))
    .expect("valid credential regex")
});

// The numbers of the lines that hold credential-shaped text. The text
// itself is never reported.
pub fn lines(text: &str) -> Vec<usize> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| CREDENTIAL_PATTERN.is_match(line))
        .map(|(n, _)| n + 1)
        .collect()
}

// Git's own test: a file with a NUL byte in its first 8000 bytes is binary.
pub fn is_text(bytes: &[u8]) -> bool {
    !bytes[..bytes.len().min(8000)].contains(&0)
}

// The largest file a doc folder may hold. A larger file is data, for
// `ag data push`.
pub const SIZE_LIMIT: u64 = 2_500_000;

pub const HELD_PREFIX: &str = "held back ";

// A file of a doc folder that sync leaves out of git. A file with no reason
// is data that stays out with no line.
#[derive(Debug)]
pub struct Held {
    pub path: String,
    pub why: String,
}

impl Held {
    pub fn line(&self) -> Option<String> {
        (!self.why.is_empty()).then(|| format!("{HELD_PREFIX}{}: {}", self.path, self.why))
    }
}

// An older sync moved held files into this folder during its run. A held
// file now stays in place, so a folder left by a killed older run holds the
// only copy of each file in it. The sync stops until the owner moves them.
const OLD_ASIDE: &str = ".a3t-pending-held";

pub fn refuse_old_aside(root: &Path) -> Result<()> {
    let dir = root.join(OLD_ASIDE);
    if std::fs::symlink_metadata(&dir).is_err() {
        return Ok(());
    }
    Err(crate::Error::new(format!(
        "store: {} holds files that an older sync set aside. Its list.json names the path of each numbered file. Move each file back to its path by hand, remove the folder, then sync again",
        dir.display()
    )))
}

// Every file under the docs folders that a sync listed as new or changed,
// kept for the command line to check the docs it pushed: a check after the
// sync then needs no git command of its own.
static LISTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

// The doc files the syncs of this process listed, and forget them.
pub fn take_listed() -> Vec<String> {
    std::mem::take(&mut *LISTED.lock().unwrap_or_else(|e| e.into_inner()))
}

// The docs folders, as git pathspecs from the store root.
const DOC_PATHS: [&str; 2] = [":(glob)projects/*/docs/**", ":(glob)user/docs/**"];

// The files under the docs folders that a sync would stage: new ones and
// changed ones, minus what the store ignores. A file over the size limit,
// or a text file with credential-shaped text, stays out of git, and only
// that file. A kept copy of a dataset, and a folder that `ag data pull`
// made, stay out with no line.
pub fn held_back(home: &Home) -> Result<Vec<Held>> {
    if !home.root.join(".git").exists() {
        return Ok(Vec::new());
    }
    // Status names a staged file too, also when the tree equals the index.
    let mut args = vec![
        "status",
        "--porcelain=v1",
        "-z",
        "--no-renames",
        "--untracked-files=all",
        "--",
    ];
    args.extend(DOC_PATHS);
    let listed = git::run_raw(&home.root, &args)?;
    let mut paths: Vec<&str> = listed
        .split('\0')
        .filter_map(|entry| entry.get(3..))
        .filter(|p| !p.is_empty())
        .collect();
    paths.sort_unstable();
    paths.dedup();
    LISTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .extend(paths.iter().map(|p| p.to_string()));
    let kept = kept_copies(home);
    let mut held = Vec::new();
    for rel in paths {
        let path = home.root.join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let hold = |why: String| Held {
            path: rel.to_string(),
            why,
        };
        if is_data(&home.root, &path, &kept) {
            held.push(hold(String::new()));
            continue;
        }
        if meta.len() > SIZE_LIMIT {
            held.push(hold(format!(
                "{} bytes, over the limit of {SIZE_LIMIT}. Push it with `ag data push <name> <file>`, then name the dataset in the `data:` field of the doc",
                meta.len()
            )));
            continue;
        }
        let bytes = std::fs::read(&path).map_err(|e| crate::Error::io(&path, e))?;
        if !is_text(&bytes) {
            continue;
        }
        let hits = lines(&String::from_utf8_lossy(&bytes));
        if !hits.is_empty() {
            let numbers: Vec<String> = hits.iter().map(usize::to_string).collect();
            held.push(hold(format!(
                "credential-shaped text on line {}. Remove it, then sync again",
                numbers.join(", ")
            )));
        }
    }
    Ok(held)
}

// The kept copies that datasets record on this machine, resolved, so a path
// through the ./a3t link of a checkout matches the path in the store.
fn kept_copies(home: &Home) -> Vec<PathBuf> {
    let Ok(machine) = home.settings().map(|s| s.machine) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for project in crate::docs::projects(home).unwrap_or_default() {
        let Ok(listing) = crate::datasets::list(home, &project) else {
            continue;
        };
        for d in listing.datasets {
            if let Some(keep) = d.keep
                && keep.machine.as_deref() == Some(machine.as_str())
                && let Some(path) = keep.path
                && let Ok(path) = std::fs::canonicalize(path)
            {
                out.push(path);
            }
        }
    }
    out
}

// A kept copy, a file in one, a file in a folder that a pull made, or the
// mark of such a folder. The text, comments and records of a doc are never
// data, also when the whole doc folder is a kept copy.
fn is_data(root: &Path, path: &Path, kept: &[PathBuf]) -> bool {
    if own_file(root, path) {
        return false;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
    if name.is_some_and(|n| n.starts_with('.') && n.ends_with(".a3t-pulled")) {
        return true;
    }
    if let Ok(real) = std::fs::canonicalize(path)
        && kept.iter().any(|k| real.starts_with(k))
    {
        return true;
    }
    path.ancestors()
        .skip(1)
        .take_while(|dir| *dir != root)
        .any(|dir| {
            dir.file_name().is_some_and(|leaf| {
                dir.with_file_name(format!(".{}.a3t-pulled", leaf.to_string_lossy()))
                    .is_file()
            })
        })
}

// A file under a reserved name of its doc: `projects/<p>/docs/<doc>/<name>`
// or `user/docs/<doc>/<name>`.
fn own_file(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let first = match parts.as_slice() {
        [p, _, d, _, first, ..] if p == "projects" && d == "docs" => first,
        [u, d, _, first, ..] if u == "user" && d == "docs" => first,
        _ => return false,
    };
    crate::docs::is_reserved(first)
}

#[cfg(test)]
mod tests {
    use super::lines;
    use age::secrecy::ExposeSecret;

    #[test]
    fn lines_detects_standard_and_pq_age_secret_keys() {
        let standard = "AGE-SECRET-KEY-1QQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQ";
        let pq = age::pq::Identity::generate().to_string();
        let text = format!(
            "plain line\n{standard}\nanother line\n{}\nbackup=x{}\n",
            pq.expose_secret(),
            pq.expose_secret()
        );
        assert_eq!(lines(&text), vec![2, 4, 5]);
    }

    #[test]
    fn lines_keeps_later_patterns_case_sensitive() {
        assert!(lines("akia0123456789abcdef").is_empty());
        assert!(lines("aiza0123456789abcdefghijklmnopqrstuvwxy").is_empty());
    }
}
