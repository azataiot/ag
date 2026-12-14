use super::{config_dir, run_dir_prefix};
use crate::Result;
use serde_json::Value;
use std::cell::Cell;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

pub const MESSAGE: &str = "ag guard: this call names an ag key or a decrypted secret, so it is refused. Use `ag secrets run -- <command>` to pass secrets to a command.";

fn home_tilde_needle(config: &Path, home: &Path) -> Option<String> {
    let rest = config.strip_prefix(home).ok()?;
    if rest.as_os_str().is_empty() {
        return Some("~".to_string());
    }
    Some(format!("~/{}", rest.display()))
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

// The literal spellings of the key folder and the run folders, lowercased:
// a case-insensitive file system (the macOS default) opens `~/.Config/A3T`.
fn needles(config: &Path, home: Option<&Path>) -> Vec<String> {
    let mut needles = vec![
        config.display().to_string(),
        ".config/a3t".to_string(),
        run_dir_prefix().to_string(),
    ];
    if let Some(home) = home
        && let Some(tilde) = home_tilde_needle(config, home)
    {
        needles.push(tilde);
    }
    needles
        .into_iter()
        .filter(|n| !n.is_empty())
        .map(|n| n.to_lowercase())
        .collect()
}

fn names_needle(text: &str, needles: &[String]) -> bool {
    let text = text.replace("\\/", "/").to_lowercase();
    needles.iter().any(|n| text.contains(n.as_str()))
}

// Fail closed and stay simple: refuse any hook input that names the key
// folder or a run folder, however the command around it is written.
pub fn check(input: &str) -> Result<bool> {
    let config = config_dir()?;
    Ok(names_needle(
        input,
        &needles(&config, home_dir().as_deref()),
    ))
}

// The tools that write a file carry its new text. That text can name the key
// folder, as this source file does, so only the path of the file is judged.
const WRITERS: [&str; 8] = [
    "Edit",
    "Write",
    "MultiEdit",
    "NotebookEdit",
    "write_file",
    "edit_file",
    // pi's own tools.
    "write",
    "edit",
];
const PATH_FIELDS: [&str; 4] = ["file_path", "notebook_path", "path", "Path"];
const WORD_BREAKS: &str = "'\"`;|&<>()=";
// Outside quotes these end a shell word. Quotes do not: they join.
const SHELL_BREAKS: &str = ";|&<>()=";

const MAX_SYMLINK_HOPS: usize = 40;
// Commands nest (`sh -c '...'`, `$(...)`); deeper than this is not unpacked.
const MAX_NESTING: usize = 8;
const MAX_ALTERNATIVES: usize = 64;
// Directory entries read while expanding the patterns of one word (or one
// `cd` target). Running out refuses the call: past it the guard cannot tell
// where the pattern leads.
const WALK_BUDGET: usize = 100_000;
// Directories a command may `cd` into; more than this refuses the call.
const MAX_BASES: usize = 256;
const MAX_DIR_MATCHES: usize = 16;
// Words after which the next word is a directory the rest of the command
// works in.
const DIR_WORDS: [&str; 3] = ["cd", "pushd", "-C"];
// What the guard puts in place of text the shell fills in at run time
// (`$VAR`, `$(...)`, ANSI-C strings): a pattern that matches any name.
const UNKNOWN: &str = "*";

// Resolves a path by following links on the path itself or on its nearest
// existing ancestor, including dangling symlinks and `..` in the missing tail.
pub(crate) fn resolve_with_ancestor(path: &Path) -> Option<PathBuf> {
    let mut remaining = MAX_SYMLINK_HOPS;
    resolve_with_ancestor_budget(path, &mut remaining)
}

fn resolve_with_ancestor_budget(path: &Path, remaining: &mut usize) -> Option<PathBuf> {
    if let Ok(real) = std::fs::canonicalize(path) {
        return Some(real);
    }
    let mut tail = Vec::new();
    let mut cur = path;
    while let Some(comp) = cur.components().next_back() {
        tail.push(comp);
        cur = cur.parent()?;
        if let Ok(mut real) = std::fs::canonicalize(cur) {
            for part in tail.into_iter().rev() {
                match part {
                    std::path::Component::Normal(s) => {
                        real.push(s);
                        if let Ok(resolved) = std::fs::canonicalize(&real) {
                            real = resolved;
                        } else if let Ok(target) = std::fs::read_link(&real) {
                            if *remaining == 0 {
                                return None;
                            }
                            *remaining -= 1;
                            let next = if target.is_absolute() {
                                target
                            } else {
                                real.parent().map_or(target.clone(), |p| p.join(&target))
                            };
                            real = resolve_with_ancestor_budget(&next, remaining)?;
                        }
                    }
                    std::path::Component::ParentDir => {
                        real.pop();
                    }
                    std::path::Component::CurDir => {}
                    _ => return None,
                }
            }
            return Some(real);
        }
    }
    None
}

// `~` and `~/x` are in this user's home. `~name/x` is taken to be too, so the
// guard fails closed without looking up other accounts.
fn expand_tilde(word: &str, home: Option<&Path>) -> Option<PathBuf> {
    let Some(rest) = word.strip_prefix('~') else {
        return Some(PathBuf::from(word));
    };
    let rest = rest.find('/').map_or("", |i| &rest[i + 1..]);
    let home = home?;
    Some(if rest.is_empty() {
        home.to_path_buf()
    } else {
        home.join(rest)
    })
}

// The key folder (with every link followed) and the run folder prefix,
// lowercased once. Paths are compared with them without case, to fail closed
// on a case-insensitive file system.
struct Secret {
    folder: String,
    inside: String,
    run_prefix: String,
}

impl Secret {
    fn new(config: &Path) -> Secret {
        let folder = config
            .to_string_lossy()
            .to_lowercase()
            .trim_end_matches('/')
            .to_string();
        Secret {
            inside: format!("{folder}/"),
            folder,
            run_prefix: run_dir_prefix().to_lowercase(),
        }
    }

    // True when the path, with every link in it followed, lies in the key
    // folder or in a run folder.
    fn holds(&self, path: &Path) -> bool {
        let Some(real) = resolve_with_ancestor(path) else {
            return false;
        };
        let real = real.to_string_lossy().to_lowercase();
        real == self.folder
            || real.starts_with(&self.inside)
            || real.split('/').any(|c| c.starts_with(&self.run_prefix))
    }
}

fn resolves_to_secret(path: &str, cwd: &Path, secret: &Secret, home: Option<&Path>) -> bool {
    match expand_tilde(path, home) {
        Some(path) => secret.holds(&cwd.join(path)),
        None => false,
    }
}

fn strings<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => out.push(text),
        Value::Array(items) => items.iter().for_each(|v| strings(v, out)),
        Value::Object(map) => map.values().for_each(|v| strings(v, out)),
        _ => {}
    }
}

// The plain split at quotes and operators. It stays beside the shell reading
// below as a second view of the same text.
fn split_words(text: &str, out: &mut Vec<String>) {
    out.extend(
        text.split(|c: char| c.is_whitespace() || WORD_BREAKS.contains(c))
            .filter(|w| !w.is_empty())
            .map(str::to_string),
    );
}

// Index of the bracket that closes the one at `open`, or the end of the text.
fn closing(chars: &[char], open: usize, left: char, right: char) -> usize {
    let mut depth = 0usize;
    for (i, &c) in chars.iter().enumerate().skip(open) {
        if c == left {
            depth += 1;
        } else if c == right {
            depth -= 1;
            if depth == 0 {
                return i;
            }
        }
    }
    chars.len()
}

fn slice(chars: &[char], from: usize, to: usize) -> String {
    chars
        .get(from..to.min(chars.len()))
        .map_or_else(String::new, |s| s.iter().collect())
}

// Reads text the way a shell splits it into words: quotes and backslashes are
// removed, `$HOME` is filled in, and anything else the shell fills in at run
// time becomes a wildcard. Commands inside `$(...)`, backticks and quoted
// arguments (as in `sh -c '...'`) are read as commands of their own too.
fn shell_words(text: &str, home: Option<&str>, out: &mut Vec<String>, depth: usize) {
    let chars: Vec<char> = text.chars().collect();
    let mut word = String::new();
    let mut quoted = false;
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if quote == Some('\'') {
            if c == '\'' {
                quote = None;
            } else {
                word.push(c);
            }
            i += 1;
            continue;
        }
        let in_double = quote == Some('"');
        match c {
            '\\' => {
                if let Some(&next) = chars.get(i + 1)
                    && next != '\n'
                {
                    word.push(next);
                }
                i += 2;
            }
            '"' => {
                quote = if in_double { None } else { Some('"') };
                quoted = true;
                i += 1;
            }
            '\'' if !in_double => {
                quote = Some('\'');
                quoted = true;
                i += 1;
            }
            '$' => i = expansion(&chars, i, home, &mut word, out, depth),
            '`' => {
                let end = chars[i + 1..]
                    .iter()
                    .position(|&c| c == '`')
                    .map_or(chars.len(), |p| i + 1 + p);
                nested(&slice(&chars, i + 1, end), home, out, depth);
                word.push_str(UNKNOWN);
                i = end + 1;
            }
            c if !in_double && (c.is_whitespace() || SHELL_BREAKS.contains(c)) => {
                finish(&mut word, quoted, home, out, depth);
                quoted = false;
                i += 1;
            }
            c => {
                word.push(c);
                i += 1;
            }
        }
    }
    finish(&mut word, quoted, home, out, depth);
}

fn finish(
    word: &mut String,
    quoted: bool,
    home: Option<&str>,
    out: &mut Vec<String>,
    depth: usize,
) {
    if word.is_empty() {
        return;
    }
    let word = std::mem::take(word);
    // A quoted word can be a whole command (`sh -c 'cat ...'`).
    if quoted {
        nested(&word, home, out, depth);
    }
    out.push(word);
}

fn nested(text: &str, home: Option<&str>, out: &mut Vec<String>, depth: usize) {
    if depth < MAX_NESTING {
        shell_words(text, home, out, depth + 1);
    }
}

// Handles the `$` at `i` and returns the index after what it consumed.
fn expansion(
    chars: &[char],
    i: usize,
    home: Option<&str>,
    word: &mut String,
    out: &mut Vec<String>,
    depth: usize,
) -> usize {
    let value = |name: &str| match (name, home) {
        ("HOME", Some(home)) => home.to_string(),
        _ => UNKNOWN.to_string(),
    };
    match chars.get(i + 1) {
        Some('(') => {
            let end = closing(chars, i + 1, '(', ')');
            nested(&slice(chars, i + 2, end), home, out, depth);
            word.push_str(UNKNOWN);
            end + 1
        }
        Some('{') => {
            let end = closing(chars, i + 1, '{', '}');
            let inner = slice(chars, i + 2, end);
            word.push_str(&value(&inner));
            // A default such as `${X:-path}` can hold a path of its own.
            nested(&inner, home, out, depth);
            end + 1
        }
        Some('\'') => {
            // `$'\x61'` can spell any text, so its value is unknown.
            let mut j = i + 2;
            while j < chars.len() && chars[j] != '\'' {
                if chars[j] == '\\' {
                    j += 1;
                }
                j += 1;
            }
            word.push_str(UNKNOWN);
            j + 1
        }
        // `$"..."` is an ordinary double-quoted string.
        Some('"') => i + 1,
        Some(&c) if c.is_ascii_alphabetic() || c == '_' => {
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            word.push_str(&value(&slice(chars, i + 1, j)));
            j
        }
        Some(&c) if c.is_ascii_digit() || "@*#?$!-".contains(c) => {
            word.push_str(UNKNOWN);
            i + 2
        }
        _ => {
            word.push('$');
            i + 1
        }
    }
}

// Splits the text inside braces at the commas that are not nested deeper.
fn brace_items(body: &[char]) -> Vec<String> {
    let mut items = vec![String::new()];
    let mut depth = 0usize;
    for &c in body {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                items.push(String::new());
                continue;
            }
            _ => {}
        }
        if let Some(last) = items.last_mut() {
            last.push(c);
        }
    }
    items
}

fn expand_braces(word: &str, out: &mut Vec<String>) {
    if out.len() > MAX_ALTERNATIVES {
        return;
    }
    let chars: Vec<char> = word.chars().collect();
    let Some(open) = chars.iter().position(|&c| c == '{') else {
        out.push(word.to_string());
        return;
    };
    let close = closing(&chars, open, '{', '}');
    if close >= chars.len() {
        out.push(word.to_string());
        return;
    }
    let prefix = slice(&chars, 0, open);
    let suffix = slice(&chars, close + 1, chars.len());
    let items = brace_items(&chars[open + 1..close]);
    if items.len() < 2 {
        // A range such as `{1..3}`, or a lone `{}`: any name.
        expand_braces(&format!("{prefix}{UNKNOWN}{suffix}"), out);
    } else {
        for item in items {
            expand_braces(&format!("{prefix}{item}{suffix}"), out);
        }
    }
}

// Every word a shell could make of this one by brace expansion. Past the
// limit, each brace group becomes a wildcard instead.
fn brace_alternatives(word: &str) -> Vec<String> {
    let mut out = Vec::new();
    expand_braces(word, &mut out);
    if out.len() <= MAX_ALTERNATIVES {
        return out;
    }
    let chars: Vec<char> = word.chars().collect();
    let mut collapsed = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' {
            collapsed.push_str(UNKNOWN);
            i = closing(&chars, i, '{', '}') + 1;
        } else {
            collapsed.push(chars[i]);
            i += 1;
        }
    }
    vec![collapsed]
}

fn has_glob(text: &str) -> bool {
    text.contains(['*', '?', '['])
}

// A bracket class at `start`: whether `ch` is in it and where it ends, or
// None when the class is not closed (then `[` is literal).
fn bracket_class(p: &[char], start: usize, ch: char) -> Option<(bool, usize)> {
    let mut i = start + 1;
    let negate = matches!(p.get(i), Some('!' | '^'));
    if negate {
        i += 1;
    }
    let mut matched = false;
    let mut first = true;
    while i < p.len() {
        if p[i] == ']' && !first {
            return Some((matched != negate, i + 1));
        }
        first = false;
        if p.get(i + 1) == Some(&'-') && i + 2 < p.len() && p[i + 2] != ']' {
            if p[i] <= ch && ch <= p[i + 2] {
                matched = true;
            }
            i += 3;
        } else {
            if p[i] == ch {
                matched = true;
            }
            i += 1;
        }
    }
    None
}

// Shell pattern match of one path component, without case. `*` also matches
// a leading dot, which fails closed.
fn glob_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    glob_match_chars(&p, name, &mut Vec::new())
}

// As glob_match, with the pattern already lowercased and split into chars.
// `n` holds the lowercased name; pass the same buffer for every entry of a
// folder so it is allocated once.
fn glob_match_chars(p: &[char], name: &str, n: &mut Vec<char>) -> bool {
    n.clear();
    n.extend(name.chars().flat_map(char::to_lowercase));
    let (mut pi, mut ni) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        if let Some(&pc) = p.get(pi) {
            let step = match pc {
                '*' => {
                    star = Some((pi, ni));
                    pi += 1;
                    continue;
                }
                '?' => Some(pi + 1),
                '[' => match bracket_class(p, pi, n[ni]) {
                    Some((true, next)) => Some(next),
                    Some((false, _)) => None,
                    None => (n[ni] == '[').then_some(pi + 1),
                },
                c => (c == n[ni]).then_some(pi + 1),
            };
            if let Some(next) = step {
                pi = next;
                ni += 1;
                continue;
            }
        }
        match star {
            Some((sp, sn)) => {
                pi = sp + 1;
                ni = sn + 1;
                star = Some((sp, sn + 1));
            }
            None => return false,
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

// Components with `.` dropped and `..` applied, as the shell sees a path.
fn lexical(path: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(s) => out.push(s.to_string_lossy().into_owned()),
            Component::ParentDir => {
                out.pop();
            }
            _ => {}
        }
    }
    out
}

// Components as written, with the root as "/", for walking the file system.
fn raw_components(path: &Path) -> Vec<String> {
    path.components()
        .map(|c| match c {
            Component::RootDir => "/".to_string(),
            other => other.as_os_str().to_string_lossy().into_owned(),
        })
        .collect()
}

// True when some path the pattern can name is the key folder or lies in it.
fn could_reach(pattern: &[String], key: &[String]) -> bool {
    let (Some(p), Some(k)) = (pattern.first(), key.first()) else {
        return key.is_empty();
    };
    if p == "**" {
        could_reach(&pattern[1..], key) || could_reach(pattern, &key[1..])
    } else {
        glob_match(p, k) && could_reach(&pattern[1..], &key[1..])
    }
}

struct Scope {
    secret: Secret,
    // The key folder's components, as configured and as resolved.
    keys: Vec<Vec<String>>,
    home: Option<PathBuf>,
    needles: Vec<String>,
    budget: Cell<usize>,
}

impl Scope {
    fn new(config: &Path, home: Option<&Path>) -> Scope {
        let resolved = resolve_with_ancestor(config).unwrap_or_else(|| config.to_path_buf());
        let mut keys = vec![lexical(config)];
        if lexical(&resolved) != keys[0] {
            keys.push(lexical(&resolved));
        }
        Scope {
            secret: Secret::new(&resolved),
            keys,
            home: home.map(Path::to_path_buf),
            needles: needles(config, home),
            budget: Cell::new(WALK_BUDGET),
        }
    }

    fn spend(&self) -> bool {
        let left = self.budget.get();
        if left == 0 {
            return false;
        }
        self.budget.set(left - 1);
        true
    }

    fn spent(&self) -> bool {
        self.budget.get() == 0
    }

    // Expands the components against the file system and calls `visit` on
    // each path they name. Returns true once `visit` does, or when the budget
    // runs out.
    fn walk(&self, cur: PathBuf, comps: &[String], visit: &mut dyn FnMut(&Path) -> bool) -> bool {
        let Some((first, rest)) = comps.split_first() else {
            return visit(&cur);
        };
        if first == "**" {
            return self.walk_tree(cur, rest, visit, &mut HashSet::new());
        }
        if !has_glob(first) {
            return self.walk(cur.join(first), rest, visit);
        }
        let Ok(entries) = std::fs::read_dir(&cur) else {
            return false;
        };
        let pattern: Vec<char> = first.to_lowercase().chars().collect();
        let mut name = Vec::new();
        for entry in entries.flatten() {
            if !self.spend() {
                return true;
            }
            if glob_match_chars(&pattern, &entry.file_name().to_string_lossy(), &mut name)
                && self.walk(entry.path(), rest, visit)
            {
                return true;
            }
        }
        false
    }

    // `**`: tries the rest of the pattern at `cur` and at every folder below
    // it. Links to folders are followed, as the shell may follow them; `seen`
    // holds the folders already read, with links followed, so a link loop is
    // read once.
    fn walk_tree(
        &self,
        cur: PathBuf,
        rest: &[String],
        visit: &mut dyn FnMut(&Path) -> bool,
        seen: &mut HashSet<PathBuf>,
    ) -> bool {
        if self.walk(cur.clone(), rest, visit) {
            return true;
        }
        let Ok(real) = std::fs::canonicalize(&cur) else {
            return false;
        };
        if !seen.insert(real) {
            return false;
        }
        let Ok(entries) = std::fs::read_dir(&cur) else {
            return false;
        };
        for entry in entries.flatten() {
            if !self.spend() {
                return true;
            }
            let path = entry.path();
            if visit(&path) {
                return true;
            }
            if path.is_dir() && self.walk_tree(path, rest, visit, seen) {
                return true;
            }
        }
        false
    }

    fn pattern_names_secret(&self, word: &str, bases: &[PathBuf]) -> bool {
        let Some(path) = expand_tilde(word, self.home.as_deref()) else {
            return false;
        };
        for base in bases {
            let full = base.join(&path);
            let lex = lexical(&full);
            if self.keys.iter().any(|key| could_reach(&lex, key)) {
                return true;
            }
            let secret = &self.secret;
            if self.walk(PathBuf::new(), &raw_components(&full), &mut |p| {
                secret.holds(p)
            }) {
                return true;
            }
            if path.is_absolute() {
                break;
            }
        }
        false
    }

    // Each word gets the full budget, so one large folder does not use up
    // what the next word needs.
    fn word_names_secret(&self, word: &str, bases: &[PathBuf]) -> bool {
        self.budget.set(WALK_BUDGET);
        brace_alternatives(word).iter().any(|alt| {
            names_needle(alt, &self.needles)
                || if has_glob(alt) {
                    self.pattern_names_secret(alt, bases)
                } else {
                    bases.iter().any(|base| {
                        resolves_to_secret(alt, base, &self.secret, self.home.as_deref())
                    })
                }
        })
    }

    // The folders a word in the command may be read from: the working folder,
    // and every folder a `cd`, `pushd` or `-C` names, each joined to the
    // folders before it. The words come without `;`, `&&` and the like, so a
    // bare `cd` (which goes home) cannot be told from one with a target, nor
    // a `cd` command from a `cd` argument: home is added after every `cd` or
    // `pushd`, and the next word that is not an option is taken as its
    // target. Both only add folders, so they can refuse more, never less.
    // None when there are too many folders, or a pattern target runs out of
    // budget.
    fn bases(&self, words: &[String], cwd: &Path) -> Option<Vec<PathBuf>> {
        let mut all = vec![cwd.to_path_buf()];
        let mut current = vec![cwd.to_path_buf()];
        for (i, word) in words.iter().enumerate() {
            if !DIR_WORDS.contains(&word.as_str()) {
                continue;
            }
            if word != "-C"
                && let Some(home) = &self.home
                && !all.contains(home)
            {
                all.push(home.clone());
            }
            let Some(target) = words[i + 1..].iter().find(|w| !w.starts_with('-')) else {
                continue;
            };
            let mut from = current.clone();
            if !from.iter().any(|b| b == cwd) {
                from.push(cwd.to_path_buf());
            }
            let mut next = Vec::new();
            self.budget.set(WALK_BUDGET);
            for alt in brace_alternatives(target) {
                let Some(path) = expand_tilde(&alt, self.home.as_deref()) else {
                    continue;
                };
                for base in &from {
                    let full = base.join(&path);
                    if has_glob(&alt) {
                        let mut found = 0;
                        self.walk(PathBuf::new(), &raw_components(&full), &mut |p| {
                            next.push(p.to_path_buf());
                            found += 1;
                            found >= MAX_DIR_MATCHES
                        });
                    } else {
                        next.push(full);
                    }
                }
            }
            for path in &next {
                if !all.contains(path) {
                    all.push(path.clone());
                }
            }
            if all.len() > MAX_BASES || self.spent() {
                return None;
            }
            current = next;
        }
        Some(all)
    }

    fn command_names_secret(&self, text: &str, cwd: &Path) -> bool {
        let home = self.home.as_ref().map(|h| h.to_string_lossy().into_owned());
        let mut words = Vec::new();
        shell_words(text, home.as_deref(), &mut words, 0);
        let Some(bases) = self.bases(&words, cwd) else {
            return true;
        };
        // A cruder split as well, for text the shell reading mangles; a word
        // both readings give is checked once.
        split_words(text, &mut words);
        let mut checked = HashSet::new();
        words
            .iter()
            .filter(|w| checked.insert(w.as_str()))
            .any(|w| self.word_names_secret(w, &bases) || self.spent())
    }
}

// The tool an event calls and what it passes, in each agent's own words:
// `tool_name` and `tool_input` (Claude Code, Codex, Grok), `toolCall.name`
// and `toolCall.args` (agy), and `toolName` and `input` (pi's `tool_call`
// event, which ag's pi extension hands over as it is).
pub fn tool_call(event: &Value) -> (Option<&str>, Option<&Value>) {
    if let Some(call) = event.get("toolCall") {
        return (call.get("name").and_then(Value::as_str), call.get("args"));
    }
    if let Some(tool) = event.get("toolName") {
        return (tool.as_str(), event.get("input"));
    }
    (
        event.get("tool_name").and_then(Value::as_str),
        event.get("tool_input"),
    )
}

fn names_secret(input: &str, event: Option<&Value>, cwd: &Path, scope: &Scope) -> bool {
    let (tool, tool_input) = event.map(tool_call).unwrap_or((None, None));
    if let (Some(tool), Some(tool_input)) = (tool, tool_input)
        && WRITERS.contains(&tool)
    {
        let mut saw_path = false;
        for field in PATH_FIELDS {
            if let Some(path) = tool_input.get(field).and_then(Value::as_str) {
                saw_path = true;
                if names_needle(path, &scope.needles)
                    || resolves_to_secret(path, cwd, &scope.secret, scope.home.as_deref())
                {
                    return true;
                }
            }
        }
        if saw_path {
            return false;
        }
    }
    if names_needle(input, &scope.needles) {
        return true;
    }
    let mut texts = Vec::new();
    if let Some(event) = event {
        strings(event, &mut texts);
    }
    texts
        .iter()
        .any(|text| scope.command_names_secret(text, cwd))
}

pub fn deny_as_json() -> String {
    serde_json::json!({"decision": "deny", "reason": MESSAGE}).to_string()
}

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Refuse,
    // agy reads the decision from stdout and ignores the exit code.
    RefuseAsJson,
}

// Keys in ~/.config/a3t open every project's vault, so the guard protects
// them in every folder, not only inside a3t repos.
pub fn decide(input: &str, process_cwd: &Path) -> Result<Verdict> {
    let event: Option<Value> = serde_json::from_str(input).ok();
    let session_cwd = event
        .as_ref()
        .and_then(|e| e.get("cwd")?.as_str())
        .map(PathBuf::from);
    let cwd = session_cwd.as_deref().unwrap_or(process_cwd);
    let scope = Scope::new(&config_dir()?, home_dir().as_deref());
    if !names_secret(input, event.as_ref(), cwd, &scope) {
        return Ok(Verdict::Pass);
    }
    let agy = event.is_some_and(|e| e.get("toolCall").is_some());
    Ok(if agy {
        Verdict::RefuseAsJson
    } else {
        Verdict::Refuse
    })
}

#[cfg(test)]
mod tests {
    use super::{
        Scope, Secret, brace_alternatives, glob_match, home_tilde_needle, names_secret,
        resolve_with_ancestor, resolves_to_secret,
    };
    use std::path::{Path, PathBuf};

    #[test]
    fn home_tilde_needle_uses_path_boundaries() {
        assert_eq!(
            home_tilde_needle(Path::new("/Users/sam/.config/a3t"), Path::new("/Users/sam")),
            Some("~/.config/a3t".to_string())
        );
        assert_eq!(
            home_tilde_needle(Path::new("/Users/sam/keys"), Path::new("/Users/sam/")),
            Some("~/keys".to_string())
        );
        assert_eq!(
            home_tilde_needle(Path::new("/Users/sam"), Path::new("/Users/sam")),
            Some("~".to_string())
        );
        assert_eq!(
            home_tilde_needle(Path::new("/Users/sam/keys"), Path::new("/Users/sa")),
            None
        );
    }

    #[test]
    fn resolves_to_secret_expands_bare_tilde() {
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        let home = PathBuf::from(home);
        let home_real = std::fs::canonicalize(&home).unwrap_or_else(|_| home.clone());
        assert!(resolves_to_secret(
            "~",
            Path::new("/"),
            &Secret::new(&home_real),
            Some(&home)
        ));
        assert!(!resolves_to_secret(
            "~",
            Path::new("/"),
            &Secret::new(&home_real.join(".config/a3t-unlikely-subdir")),
            Some(&home)
        ));
    }

    #[test]
    fn resolve_with_ancestor_bounds_total_hops_across_symlink_dag() {
        let root =
            std::env::temp_dir().join(format!("a3t-guard-dag-{}", crate::fs_util::unique_tag()));
        std::fs::create_dir_all(&root).unwrap();

        let l0 = root.join("l0");
        std::os::unix::fs::symlink(root.join("missing"), &l0).unwrap();
        for i in 1..=16 {
            let prev = format!("l{}", i - 1);
            let link = root.join(format!("l{i}"));
            std::os::unix::fs::symlink(format!("{prev}/../{prev}"), &link).unwrap();
        }
        assert!(resolve_with_ancestor(&root.join("l16")).is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_with_ancestor_follows_dangling_symlinks_and_stops_on_cycles() {
        let root =
            std::env::temp_dir().join(format!("a3t-guard-test-{}", crate::fs_util::unique_tag()));
        let config = root.join("config");
        std::fs::create_dir_all(&config).unwrap();
        let config_real = Secret::new(&std::fs::canonicalize(&config).unwrap());

        let dangling = root.join("sneaky-link");
        std::os::unix::fs::symlink(config.join("future-key"), &dangling).unwrap();
        assert!(
            resolves_to_secret(&dangling.display().to_string(), &root, &config_real, None),
            "dangling symlink into config dir must be caught"
        );

        let dir_link = root.join("sneaky-dir");
        std::os::unix::fs::symlink(config.join("missing-sub"), &dir_link).unwrap();
        assert!(
            resolves_to_secret(
                &dir_link.join("identity").display().to_string(),
                &root,
                &config_real,
                None
            ),
            "path through dangling symlink into config dir must be caught"
        );

        let a = root.join("loop-a");
        let b = root.join("loop-b");
        std::os::unix::fs::symlink(&b, &a).unwrap();
        std::os::unix::fs::symlink(&a, &b).unwrap();
        assert!(resolve_with_ancestor(&a).is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn glob_match_handles_stars_marks_classes_and_case() {
        for (pattern, name, expect) in [
            ("a*", "a3t", true),
            ("*", ".config", true),
            ("a?t", "a3t", true),
            ("[a]3t", "a3t", true),
            ("[!b]3t", "a3t", true),
            ("[0-9]3t", "a3t", false),
            ("A*T", "a3t", true),
            ("*3", "a3t", false),
            ("a*b*c", "axxbyyc", true),
            ("[a", "[a", true),
        ] {
            assert_eq!(glob_match(pattern, name), expect, "{pattern} vs {name}");
        }
    }

    #[test]
    fn brace_alternatives_lists_each_choice() {
        assert_eq!(brace_alternatives("x/{a,b}/y"), ["x/a/y", "x/b/y"]);
        assert_eq!(brace_alternatives("a{1..3}t"), ["a*t"]);
        assert_eq!(brace_alternatives("{a,{b,c}}"), ["a", "b", "c"]);
        assert_eq!(brace_alternatives("plain"), ["plain"]);
    }

    struct Fixture {
        root: PathBuf,
        home: PathBuf,
        work: PathBuf,
        scope: Scope,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    // A home with a key folder at ~/.config/a3t, a neighbour folder, a run
    // folder, a link to the key folder elsewhere, and an empty working folder.
    fn fixture() -> Fixture {
        let tmp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let root = tmp.join(format!("guard-cases-{}", crate::fs_util::unique_tag()));
        let home = root.join("home");
        let config = home.join(".config/a3t");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("identity"), "not a real key\n").unwrap();
        std::fs::create_dir_all(home.join(".config/other")).unwrap();
        std::fs::write(home.join(".config/other/x"), "x\n").unwrap();
        let run = root.join("tmp/a3t-run-1/X");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join("x.json"), "{}\n").unwrap();
        std::fs::create_dir_all(root.join("links")).unwrap();
        std::os::unix::fs::symlink(&config, root.join("links/keys-link")).unwrap();
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("notes.md"), "notes\n").unwrap();
        let scope = Scope::new(&config, Some(&home));
        Fixture {
            root,
            home,
            work,
            scope,
        }
    }

    fn refuses(f: &Fixture, command: &str) -> bool {
        let command = command.replace("{root}", &f.root.display().to_string());
        let event = serde_json::json!({
            "tool_name": "Bash",
            "cwd": f.work,
            "tool_input": {"command": command},
        });
        names_secret(&event.to_string(), Some(&event), &f.work, &f.scope)
    }

    // pi's `tool_call` event, as ag's pi extension hands it to `ag guard`.
    fn pi_refuses(f: &Fixture, tool: &str, input: serde_json::Value) -> bool {
        let event = serde_json::json!({
            "type": "tool_call",
            "toolCallId": "call-1",
            "toolName": tool,
            "input": input,
            "cwd": f.work,
        });
        names_secret(&event.to_string(), Some(&event), &f.work, &f.scope)
    }

    #[test]
    fn a_pi_tool_call_maps_to_the_tool_and_its_input() {
        let event = serde_json::json!({"toolName": "bash", "input": {"command": "ls"}});
        let (tool, input) = super::tool_call(&event);
        assert_eq!(tool, Some("bash"));
        assert_eq!(input, Some(&serde_json::json!({"command": "ls"})));
        let claude = serde_json::json!({"tool_name": "Bash", "tool_input": {"command": "ls"}});
        assert_eq!(super::tool_call(&claude).0, Some("Bash"));
        let agy = serde_json::json!({"toolCall": {"name": "run", "args": {"cmd": "ls"}}});
        assert_eq!(super::tool_call(&agy).0, Some("run"));
    }

    #[test]
    fn guard_judges_pi_tool_calls() {
        let f = fixture();
        assert!(pi_refuses(
            &f,
            "bash",
            serde_json::json!({"command": "cat ~/.config/a3t/identity"})
        ));
        assert!(pi_refuses(
            &f,
            "bash",
            serde_json::json!({"command": "cd ~/.config && cat a*/identity"})
        ));
        assert!(pi_refuses(
            &f,
            "read",
            serde_json::json!({"path": "~/.config/a3t/identity"})
        ));
        assert!(pi_refuses(
            &f,
            "write",
            serde_json::json!({"path": "~/.config/a3t/identity", "content": "x"})
        ));
        assert!(pi_refuses(
            &f,
            "edit",
            serde_json::json!({"path": "~/.config/a3t/identity", "edits": [{"oldText": "a", "newText": "b"}]})
        ));
        assert!(!pi_refuses(
            &f,
            "bash",
            serde_json::json!({"command": "ls"})
        ));
        assert!(!pi_refuses(
            &f,
            "read",
            serde_json::json!({"path": "notes.md"})
        ));
        // A file's new text may name the key folder; only its path is judged.
        assert!(!pi_refuses(
            &f,
            "write",
            serde_json::json!({"path": "notes.md", "content": "keys live in ~/.config/a3t"})
        ));
        assert!(!pi_refuses(
            &f,
            "edit",
            serde_json::json!({"path": "notes.md", "edits": [{"oldText": "notes", "newText": "~/.config/a3t"}]})
        ));
    }

    #[test]
    fn guard_refuses_every_spelling_of_the_key_and_run_folders() {
        let f = fixture();
        assert!(f.home.join(".config/a3t/identity").exists());
        for command in [
            // Literal, trailing slash, doubled slash and dot steps.
            "cat ~/.config/a3t/identity",
            "ls ~/.config/a3t/",
            "cat ~/.config//a3t/identity",
            "cat ~/.config/./a3t/../a3t/identity",
            // Patterns.
            "cat ~/.config/a*/identity",
            "cat ~/.config/a?t/identity",
            "cat ~/.config/[a]3t/identity",
            "cat ~/.conf*/a3t/identity",
            "cat ~/.config/*/identity",
            "cat ~/**/identity",
            "cat ~/.config/{x,a3t}/identity",
            "cat ~/.config/a{3..3}t/identity",
            "cat {root}/home/.c*/a*/i*",
            // Case.
            "cat ~/.CONFIG/A3T/identity",
            "cat ~/.Config/A*/identity",
            // Quoting and escapes.
            "cat ~/.config/\"a3t\"/identity",
            "cat ~/.config/a''3t/identity",
            "cat ~/.config/a\\3t/identity",
            "cat \"$HOME\"/.config/'a3t'/identity",
            "cat ${HOME}/.config/a\"3\"t/identity",
            "bash -c 'cat ~/.config/a\"3\"t/identity'",
            "cat ~someone/.config/a*/identity",
            // Text the shell fills in at run time.
            "D=a3t; cat ~/.config/$D/identity",
            "cat ~/.config/$(printf a3t)/identity",
            "cat ~/.config/`echo a3t`/identity",
            "cat ~/.config/$'\\x61'3t/identity",
            "cat ~/.config/$\"a3t\"/identity",
            // A changed working folder.
            "cd ~/.config && cat a3t/identity",
            "cd ~/.config; cd a3t; cat identity",
            "cd ~/.conf*/ && cat a3t/identity",
            "pushd ~/.config >/dev/null && cat a3t/identity",
            "cd && cat .config/a*/identity",
            "tar -C ~/.config -cf - a3t",
            // Links and run folders reached through a pattern.
            "cat {root}/links/keys-l*/identity",
            "cat {root}/tmp/a3t-r?n-1/X/x.json",
            "cat {root}/tmp/*/X/x.json",
        ] {
            assert!(refuses(&f, command), "should refuse: {command}");
        }
    }

    #[test]
    fn guard_lets_ordinary_commands_through() {
        let f = fixture();
        for command in [
            "cat ~/.config/other/x",
            "ls ~/.config",
            "ls ~/.*",
            "cd ~/.config/other && cat x",
            "cat *.md",
            "echo $PATH",
            "grep -rn \"a.*b\" .",
            "git log --format='%H %s' -n 3",
            "find . -name '*.md' -exec wc -l {} +",
            "az secrets run -- just test",
        ] {
            assert!(!refuses(&f, command), "should pass: {command}");
        }
    }

    // `**` follows links to folders: a key folder reached only through a
    // linked folder is still found, and a link loop is read once.
    #[test]
    fn double_star_follows_linked_folders_once() {
        let tmp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let root = tmp.join(format!("guard-links-{}", crate::fs_util::unique_tag()));
        let config = root.join("data/cfg/a3t");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("identity"), "not a real key\n").unwrap();
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::os::unix::fs::symlink(root.join("data/cfg"), home.join(".config")).unwrap();
        let work = root.join("work");
        std::fs::create_dir_all(work.join("a")).unwrap();
        std::fs::write(work.join("a/notes.md"), "notes\n").unwrap();
        std::os::unix::fs::symlink(&work, work.join("a/loop")).unwrap();
        let scope = Scope::new(&config, Some(&home));
        let check = |command: &str| {
            let event = serde_json::json!({
                "tool_name": "Bash",
                "cwd": work,
                "tool_input": {"command": command},
            });
            names_secret(&event.to_string(), Some(&event), &work, &scope)
        };
        assert!(check("cat ~/**/a3t/identity"));
        assert!(!check("ls **/*.md"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
