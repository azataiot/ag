use super::{config_dir, message_text, run_dir_prefix};
use crate::Result;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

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

fn named_needle<'a>(text: &str, needles: &'a [String]) -> Option<&'a str> {
    let text = normalized(text);
    needles
        .iter()
        .map(String::as_str)
        .find(|n| text.contains(*n))
}

// The text as the needles are searched in it.
fn normalized(text: &str) -> String {
    text.replace("\\/", "/").to_lowercase()
}

// Where the needle starts in the text as written, in characters. One letter
// can take more bytes in lowercase, so each byte keeps the place of its letter.
fn needle_position(text: &str, needle: &str) -> Option<usize> {
    let at = normalized(text).find(needle)?;
    let mut places = Vec::new();
    let mut chars = text.chars().enumerate().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '\\' && chars.peek().is_some_and(|(_, next)| *next == '/') {
            continue;
        }
        let bytes: usize = c.to_lowercase().map(char::len_utf8).sum();
        places.resize(places.len() + bytes, i);
    }
    places.get(at).copied()
}

// Fail closed and stay simple: refuse any hook input that names the key
// folder or a run folder, however the command around it is written.
pub fn check(input: &str) -> Result<bool> {
    let config = config_dir()?;
    Ok(named_needle(input, &needles(&config, home_dir().as_deref())).is_some())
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
// The longest that a check may take. It must be well below the time that the
// hook of the guard has.
const TIME_LIMIT: Duration = Duration::from_secs(5);
// That of the main thread, which the checks were made for.
const STACK: usize = 8 << 20;
// The tools that hand a text to a shell, and the fields that hold it.
const SHELLS: [&str; 3] = ["Bash", "bash", "run_command"];
const COMMAND_FIELDS: [&str; 2] = ["command", "CommandLine"];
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

// The names that one check found absent. The file system is asked for them once
// and not again for each word and folder. On macOS an absent name in `/home` is
// a question to the automounter, which can take 20 ms each time.
#[derive(Default)]
struct Lookups {
    absent: RefCell<HashSet<OsString>>,
    // Whether a path that was looked up leads into a special place.
    special: Cell<bool>,
    #[cfg(test)]
    asked: RefCell<Vec<PathBuf>>,
    #[cfg(test)]
    always_ask: Cell<bool>,
}

impl Lookups {
    fn canonicalize(&self, path: &Path) -> Option<PathBuf> {
        self.answer(path, |p| std::fs::canonicalize(p))
    }

    fn read_link(&self, path: &Path) -> Option<PathBuf> {
        self.answer(path, |p| std::fs::read_link(p))
    }

    fn read_dir(&self, path: &Path) -> Option<std::fs::ReadDir> {
        self.answer(path, |p| std::fs::read_dir(p))
    }

    fn answer<T>(&self, path: &Path, look: impl FnOnce(&Path) -> std::io::Result<T>) -> Option<T> {
        if self.keeps() && path.ancestors().any(|p| self.is_absent(p)) {
            return None;
        }
        self.ask(path);
        let answer = look(path);
        if let Err(e) = &answer
            && e.kind() == ErrorKind::NotFound
        {
            self.keep_absent(path);
        }
        answer.ok()
    }

    fn note_place(&self, path: &Path) {
        if enters_special_place(path) {
            self.special.set(true);
        }
    }

    fn is_absent(&self, path: &Path) -> bool {
        self.absent.borrow().contains(path.as_os_str())
    }

    // "Not found" for a path does not say that nothing is there: `realpath`
    // says it for places in `/.vol` that can be read, and for a dangling link.
    // So only the first name on the way that has no entry of its own is kept,
    // and only when it is in a real folder.
    fn keep_absent(&self, path: &Path) {
        let mut way: Vec<&Path> = path.ancestors().collect();
        way.retain(|p| !p.as_os_str().is_empty());
        for name in way.into_iter().rev() {
            self.ask(name);
            match std::fs::symlink_metadata(name) {
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::NotFound && in_real_folder(name) => {
                    let name = name.as_os_str().to_owned();
                    self.absent.borrow_mut().insert(name);
                    return;
                }
                Err(_) => return,
            }
        }
    }

    #[cfg(test)]
    fn ask(&self, path: &Path) {
        self.asked.borrow_mut().push(path.to_path_buf());
    }

    #[cfg(not(test))]
    fn ask(&self, _: &Path) {}

    #[cfg(test)]
    fn keeps(&self) -> bool {
        !self.always_ask.get()
    }

    #[cfg(not(test))]
    fn keeps(&self) -> bool {
        true
    }
}

// Whether an absent name is an ordinary one in an ordinary folder, so that
// nothing can be below it.
fn in_real_folder(name: &Path) -> bool {
    let (Some(last), Some(parent)) = (name.file_name(), name.parent()) else {
        return false;
    };
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    std::fs::canonicalize(parent)
        .is_ok_and(|real| !has_special_name(name) && !has_special_name(&real.join(last)))
}

// Names that macOS gives a meaning of their own, and that can lead somewhere
// while they look absent: `/.vol/<device>/<inode>`, `<file>/..namedfork/data`,
// and `/.nofollow/<path>` and `/.resolve/<flags>/<path>`. Any hidden name in
// the root counts, because a later system can add one.
fn has_special_name(path: &Path) -> bool {
    let mut names = path.components().filter_map(|c| match c {
        Component::Normal(name) => Some(name.to_string_lossy().to_lowercase()),
        _ => None,
    });
    let first = names.next();
    first
        .as_ref()
        .is_some_and(|n| path.is_absolute() && n.starts_with('.'))
        || first
            .into_iter()
            .chain(names)
            .any(|n| n == ".vol" || n.starts_with(".."))
}

// The places in the root where macOS reads a name as a number or a flag, and not
// as the name of an entry: `/.vol/<device>/<inode>`, `/.nofollow/<path>` and
// `/.resolve/<flags>/<path>`. They can name any file, so the text of such a path
// does not say which file it is, and a walk can miss what is there.
const SPECIAL_PLACES: [&str; 3] = [".vol", ".nofollow", ".resolve"];

fn is_special_place(name: &OsStr) -> bool {
    let name = name.to_string_lossy().to_lowercase();
    if !has_glob(&name) {
        return SPECIAL_PLACES.contains(&name.as_str());
    }
    // `/*` matches these places too, and so does `/.*l`, which is a common
    // shape of a regular expression. Only a pattern that spells the start of
    // the name, the dot and the letter after it, is meant for the place.
    let start = name.replace("[.]", ".");
    SPECIAL_PLACES.iter().any(|place| {
        let (dot, letter) = (&place[..1], &place[1..2]);
        let spelled = start.strip_prefix(dot).is_some_and(|rest| {
            rest.starts_with(letter) || rest.starts_with(&format!("[{letter}]"))
        });
        spelled && glob_match(&name, place)
    })
}

// Whether the path, as it is written, goes to something in a special place. One
// that leaves it with `..` counts: the folder above is not the one in the text.
fn enters_special_place(path: &Path) -> bool {
    let mut way = Vec::new();
    path.is_absolute()
        && path.components().any(|part| {
            match part {
                Component::Normal(name) => way.push(name),
                Component::ParentDir => drop(way.pop()),
                _ => return false,
            }
            way.len() == 2 && is_special_place(way[0])
        })
}

// Resolves a path by following links on the path itself or on its nearest
// existing ancestor, including dangling symlinks and `..` in the missing tail.
pub(crate) fn resolve_with_ancestor(path: &Path) -> Option<PathBuf> {
    resolve_with(path, &Lookups::default())
}

fn resolve_with(path: &Path, lookups: &Lookups) -> Option<PathBuf> {
    let mut remaining = MAX_SYMLINK_HOPS;
    resolve_with_ancestor_budget(path, &mut remaining, lookups)
}

fn resolve_with_ancestor_budget(
    path: &Path,
    remaining: &mut usize,
    lookups: &Lookups,
) -> Option<PathBuf> {
    lookups.note_place(path);
    if let Some(real) = lookups.canonicalize(path) {
        lookups.note_place(&real);
        return Some(real);
    }
    let mut tail = Vec::new();
    let mut cur = path;
    while let Some(comp) = cur.components().next_back() {
        tail.push(comp);
        cur = cur.parent()?;
        if let Some(mut real) = lookups.canonicalize(cur) {
            for part in tail.into_iter().rev() {
                match part {
                    std::path::Component::Normal(s) => {
                        real.push(s);
                        if let Some(resolved) = lookups.canonicalize(&real) {
                            real = resolved;
                        } else if let Some(target) = lookups.read_link(&real) {
                            if *remaining == 0 {
                                return None;
                            }
                            *remaining -= 1;
                            let next = if target.is_absolute() {
                                target
                            } else {
                                real.parent().map_or(target.clone(), |p| p.join(&target))
                            };
                            real = resolve_with_ancestor_budget(&next, remaining, lookups)?;
                        }
                    }
                    std::path::Component::ParentDir => {
                        real.pop();
                    }
                    std::path::Component::CurDir => {}
                    _ => return None,
                }
                lookups.note_place(&real);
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
    lookups: Lookups,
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
            lookups: Lookups::default(),
        }
    }

    // True when the path, with every link in it followed, lies in the key
    // folder or in a run folder.
    fn holds(&self, path: &Path) -> bool {
        resolve_with(path, &self.lookups).is_some_and(|real| self.covers(&real))
    }

    // As `holds`, for a folder that a pattern is looked up in: what the pattern
    // names is in it, also when it lists no entry that matches.
    fn holds_folder(&self, folder: &Path) -> bool {
        resolve_with(folder, &self.lookups).is_some_and(|real| {
            self.lookups.note_place(&real.join(UNKNOWN));
            self.covers(&real)
        })
    }

    fn covers(&self, real: &Path) -> bool {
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

// The names of fields that a refusal may say. Any other name is text of the
// call, which can be a secret.
const FIELDS: [&str; 14] = [
    "command",
    "CommandLine",
    "description",
    "file_path",
    "notebook_path",
    "path",
    "Path",
    "pattern",
    "glob",
    "cwd",
    "transcript_path",
    "url",
    "prompt",
    "query",
];

// Every text in the value, with the name of the field that holds it.
fn strings<'a>(value: &'a Value, source: Source, out: &mut Vec<(Source, &'a str)>) {
    match value {
        Value::String(text) => out.push((source, text)),
        Value::Array(items) => items.iter().for_each(|v| strings(v, source, out)),
        Value::Object(map) => map.iter().for_each(|(key, v)| {
            let known = FIELDS.iter().find(|name| *name == key);
            let source = known.map_or(Source::OtherField, |name| Source::Field(name));
            strings(v, source, out);
        }),
        _ => {}
    }
}

// A word of a command, and where it starts in the whole text, in characters.
struct Word {
    text: String,
    at: usize,
}

// Where a text that is read as a command comes from in the whole text.
#[derive(Clone, Copy)]
enum Origin {
    // Copied as it is, from this place on.
    Copied(usize),
    // Made by removing the quotes of the word that starts here.
    Unquoted(usize),
}

impl Origin {
    fn at(self, i: usize) -> usize {
        match self {
            Origin::Copied(from) => from + i,
            Origin::Unquoted(word) => word,
        }
    }

    fn inner(self, i: usize) -> Origin {
        match self {
            Origin::Copied(from) => Origin::Copied(from + i),
            Origin::Unquoted(_) => self,
        }
    }
}

// The plain split at quotes and operators. It stays beside the shell reading
// below as a second view of the same text.
fn split_words(text: &str, out: &mut Vec<Word>) {
    let mut word = String::new();
    let mut at = 0;
    for (i, c) in text.chars().chain([' ']).enumerate() {
        if !c.is_whitespace() && !WORD_BREAKS.contains(c) {
            word.push(c);
            continue;
        }
        if !word.is_empty() {
            let text = std::mem::take(&mut word);
            out.push(Word { text, at });
        }
        at = i + 1;
    }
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
fn shell_words(text: &str, origin: Origin, home: Option<&str>, out: &mut Vec<Word>, depth: usize) {
    let chars: Vec<char> = text.chars().collect();
    let mut word = String::new();
    let mut start = 0;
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
                } else if word.is_empty() && !quoted {
                    start = i + 2;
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
            '$' => i = expansion(&chars, i, home, &mut word, out, depth, origin),
            '`' => {
                let end = chars[i + 1..]
                    .iter()
                    .position(|&c| c == '`')
                    .map_or(chars.len(), |p| i + 1 + p);
                let inner = slice(&chars, i + 1, end);
                nested(&inner, origin.inner(i + 1), home, out, depth);
                word.push_str(UNKNOWN);
                i = end + 1;
            }
            c if !in_double && (c.is_whitespace() || SHELL_BREAKS.contains(c)) => {
                finish(&mut word, origin.at(start), quoted, home, out, depth);
                quoted = false;
                i += 1;
                start = i;
            }
            c => {
                word.push(c);
                i += 1;
            }
        }
    }
    finish(&mut word, origin.at(start), quoted, home, out, depth);
}

fn finish(
    word: &mut String,
    at: usize,
    quoted: bool,
    home: Option<&str>,
    out: &mut Vec<Word>,
    depth: usize,
) {
    if word.is_empty() {
        return;
    }
    let text = std::mem::take(word);
    // A quoted word can be a whole command (`sh -c 'cat ...'`).
    if quoted {
        nested(&text, Origin::Unquoted(at), home, out, depth);
    }
    out.push(Word { text, at });
}

fn nested(text: &str, origin: Origin, home: Option<&str>, out: &mut Vec<Word>, depth: usize) {
    if depth < MAX_NESTING {
        shell_words(text, origin, home, out, depth + 1);
    }
}

// Handles the `$` at `i` and returns the index after what it consumed.
fn expansion(
    chars: &[char],
    i: usize,
    home: Option<&str>,
    word: &mut String,
    out: &mut Vec<Word>,
    depth: usize,
    origin: Origin,
) -> usize {
    let value = |name: &str| match (name, home) {
        ("HOME", Some(home)) => home.to_string(),
        _ => UNKNOWN.to_string(),
    };
    match chars.get(i + 1) {
        Some('(') => {
            let end = closing(chars, i + 1, '(', ')');
            let inner = slice(chars, i + 2, end);
            nested(&inner, origin.inner(i + 2), home, out, depth);
            word.push_str(UNKNOWN);
            end + 1
        }
        Some('{') => {
            let end = closing(chars, i + 1, '{', '}');
            let inner = slice(chars, i + 2, end);
            word.push_str(&value(&inner));
            // A default such as `${X:-path}` can hold a path of its own.
            nested(&inner, origin.inner(i + 2), home, out, depth);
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

// Whether `..` leads back to the root somewhere in the text of the path.
fn climbs_to_root(path: &Path) -> bool {
    let mut depth = 0usize;
    path.is_absolute()
        && path.components().any(|part| {
            match part {
                Component::Normal(_) => depth += 1,
                Component::ParentDir => depth = depth.saturating_sub(1),
                _ => return false,
            }
            depth == 0
        })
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

// What a walk along a pattern comes to.
enum Step<'a> {
    // A path that the pattern names.
    Named(&'a Path),
    // A folder whose entries are compared with a part of the pattern.
    Listed(&'a Path),
}

// A folder that a word in a command may be read from.
#[derive(Clone)]
struct Base {
    path: PathBuf,
    // Found only because a pattern such as `$X` matches every folder of the
    // root. It is searched for keys, but does not make a word a special path.
    in_passing: bool,
}

impl Base {
    fn add(self, all: &mut Vec<Base>) {
        match all.iter_mut().find(|b| b.path == self.path) {
            Some(known) => known.in_passing &= self.in_passing,
            None => all.push(self),
        }
    }
}

type Visit<'a> = &'a mut dyn FnMut(Step<'_>) -> bool;

struct Scope {
    secret: Secret,
    // The key folder's components, as configured and as resolved.
    keys: Vec<Vec<String>>,
    home: Option<PathBuf>,
    needles: Vec<String>,
    budget: Cell<usize>,
    // Whether the walk is in a special place that it came to in passing.
    in_passing: Cell<bool>,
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
            in_passing: Cell::new(false),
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
    fn walk(&self, cur: PathBuf, comps: &[String], visit: Visit<'_>) -> bool {
        let Some((first, rest)) = comps.split_first() else {
            return visit(Step::Named(&cur));
        };
        if first == "**" {
            return self.walk_tree(cur, rest, visit, &mut HashSet::new());
        }
        if !has_glob(first) {
            return self.walk(cur.join(first), rest, visit);
        }
        if visit(Step::Listed(&cur)) {
            return true;
        }
        let Some(entries) = self.secret.lookups.read_dir(&cur) else {
            return false;
        };
        let pattern: Vec<char> = first.to_lowercase().chars().collect();
        let mut name = Vec::new();
        for entry in entries.flatten() {
            if !self.spend() {
                return true;
            }
            let entry_name = entry.file_name();
            if !glob_match_chars(&pattern, &entry_name.to_string_lossy(), &mut name) {
                continue;
            }
            let mut walk = || self.walk(entry.path(), rest, visit);
            let hit = if is_special_place(OsStr::new(first)) {
                walk()
            } else {
                self.in_passing(&cur, &entry_name, walk)
            };
            if hit {
                return true;
            }
        }
        false
    }

    // A pattern such as `/*/x` also goes through the special places, because the
    // root lists them. That alone does not say that the pattern is for them.
    fn in_passing(&self, folder: &Path, entry: &OsStr, walk: impl FnOnce() -> bool) -> bool {
        let lookups = &self.secret.lookups;
        if !is_special_place(entry)
            || lookups.canonicalize(folder).as_deref() != Some(Path::new("/"))
        {
            return walk();
        }
        let before = self.in_passing.replace(true);
        let hit = self.without_note(walk);
        self.in_passing.set(before);
        hit
    }

    // Runs the check, and forgets the special places that it came to.
    fn without_note(&self, check: impl FnOnce() -> bool) -> bool {
        let special = &self.secret.lookups.special;
        let before = special.get();
        let hit = check();
        special.set(before);
        hit
    }

    fn in_base(&self, base: &Base, check: impl FnOnce() -> bool) -> bool {
        if base.in_passing {
            self.without_note(check)
        } else {
            check()
        }
    }

    // `**`: tries the rest of the pattern at `cur` and at every folder below
    // it. Links to folders are followed, as the shell may follow them; `seen`
    // holds the folders already read, with links followed, so a link loop is
    // read once.
    fn walk_tree(
        &self,
        cur: PathBuf,
        rest: &[String],
        visit: Visit<'_>,
        seen: &mut HashSet<PathBuf>,
    ) -> bool {
        if visit(Step::Listed(&cur)) || self.walk(cur.clone(), rest, visit) {
            return true;
        }
        let Some(real) = self.secret.lookups.canonicalize(&cur) else {
            return false;
        };
        if !seen.insert(real) {
            return false;
        }
        let Some(entries) = self.secret.lookups.read_dir(&cur) else {
            return false;
        };
        for entry in entries.flatten() {
            if !self.spend() {
                return true;
            }
            let path = entry.path();
            if self.in_passing(&cur, &entry.file_name(), || {
                visit(Step::Named(&path))
                    || path.is_dir() && self.walk_tree(path, rest, visit, seen)
            }) {
                return true;
            }
        }
        false
    }

    fn pattern_names_secret(&self, word: &str, bases: &[Base]) -> bool {
        let Some(path) = expand_tilde(word, self.home.as_deref()) else {
            return false;
        };
        for base in bases {
            if self.in_base(base, || self.pattern_hits(&base.path.join(&path))) {
                return true;
            }
            if path.is_absolute() {
                break;
            }
        }
        false
    }

    fn pattern_hits(&self, full: &Path) -> bool {
        let lex = lexical(full);
        if self.keys.iter().any(|key| could_reach(&lex, key)) {
            return true;
        }
        let secret = &self.secret;
        // This only notes the place: the search for a key goes on.
        secret.lookups.note_place(full);
        let mut visit = |step: Step<'_>| match step {
            Step::Named(path) => secret.holds(path),
            Step::Listed(folder) => secret.holds_folder(folder),
        };
        if self.walk(PathBuf::new(), &raw_components(full), &mut visit) {
            return true;
        }
        // A file system goes up from the target of a link, and `cd` goes up in
        // the text. So a pattern after `..` can be in the root for `cd` alone.
        let Some((top, rest)) = lex.split_first() else {
            return false;
        };
        let root = Path::new("/");
        climbs_to_root(full)
            && has_glob(top)
            && SPECIAL_PLACES.iter().any(|place| {
                glob_match(top, place)
                    && self.in_passing(root, OsStr::new(place), || {
                        self.walk(root.join(place), rest, &mut visit)
                    })
            })
    }

    // Each word gets the full budget, so one large folder does not use up
    // what the next word needs. A word of a message is no pattern: no shell
    // expands it, and it opens no file in a special place.
    fn word_hit(&self, word: &Word, bases: &[Base], in_message: bool) -> Option<Hit> {
        self.budget.set(WALK_BUDGET);
        self.secret.lookups.special.set(false);
        let rule = brace_alternatives(&word.text).iter().find_map(|alt| {
            if named_needle(alt, &self.needles).is_some() {
                return Some(Rule::Spelling);
            }
            if in_message && has_glob(alt) {
                return None;
            }
            let (rule, found) = if has_glob(alt) {
                (Rule::Pattern, self.pattern_names_secret(alt, bases))
            } else {
                let home = self.home.as_deref();
                let found = bases.iter().any(|base| {
                    self.in_base(base, || {
                        resolves_to_secret(alt, &base.path, &self.secret, home)
                    })
                });
                (Rule::Path, found)
            };
            found.then_some(rule)
        });
        let rule = if self.spent() {
            Rule::TooManyFiles
        } else if let Some(rule) = rule {
            rule
        } else if !in_message && self.secret.lookups.special.get() {
            Rule::SpecialPath
        } else {
            return None;
        };
        Some(Hit { rule, at: word.at })
    }

    // The folders a word in the command may be read from: the working folder,
    // and every folder a `cd`, `pushd` or `-C` names, each joined to the
    // folders before it. The words come without `;`, `&&` and the like, so a
    // bare `cd` (which goes home) cannot be told from one with a target, nor
    // a `cd` command from a `cd` argument: home is added after every `cd` or
    // `pushd`, and the next word that is not an option is taken as its
    // target. Both only add folders, so they can refuse more, never less.
    // A hit when there are too many folders, or a pattern target runs out of
    // budget. In the text of a message, which starts at `message`, no `cd`
    // runs: there the search ends, and the folders found so far count.
    fn bases(
        &self,
        words: &[Word],
        cwd: &Path,
        message: usize,
    ) -> std::result::Result<Vec<Base>, Hit> {
        let named = |path: &Path| Base {
            path: path.to_path_buf(),
            in_passing: false,
        };
        let mut all = vec![named(cwd)];
        let mut current = all.clone();
        for (i, word) in words.iter().enumerate() {
            if !DIR_WORDS.contains(&word.text.as_str()) {
                continue;
            }
            if word.text != "-C"
                && let Some(home) = &self.home
            {
                named(home).add(&mut all);
            }
            let Some(target) = words[i + 1..].iter().find(|w| !w.text.starts_with('-')) else {
                continue;
            };
            let mut from = current.clone();
            named(cwd).add(&mut from);
            let mut next: Vec<Base> = Vec::new();
            self.budget.set(WALK_BUDGET);
            for alt in brace_alternatives(&target.text) {
                let Some(path) = expand_tilde(&alt, self.home.as_deref()) else {
                    continue;
                };
                for base in &from {
                    let full = base.path.join(&path);
                    let in_passing = base.in_passing && !path.is_absolute();
                    if has_glob(&alt) {
                        let mut found = 0;
                        self.walk(PathBuf::new(), &raw_components(&full), &mut |step| {
                            let Step::Named(path) = step else {
                                return false;
                            };
                            next.push(Base {
                                path: path.to_path_buf(),
                                in_passing: in_passing || self.in_passing.get(),
                            });
                            found += 1;
                            found >= MAX_DIR_MATCHES
                        });
                    } else {
                        next.push(Base {
                            path: full,
                            in_passing,
                        });
                    }
                }
            }
            for base in &next {
                base.clone().add(&mut all);
            }
            if all.len() > MAX_BASES || self.spent() {
                if word.at >= message {
                    all.truncate(MAX_BASES);
                    break;
                }
                let rule = if all.len() > MAX_BASES {
                    Rule::TooManyFolders
                } else {
                    Rule::TooManyFiles
                };
                return Err(Hit { rule, at: word.at });
            }
            current = next;
        }
        Ok(all)
    }

    // `message` is where the text of a message starts, in characters.
    fn command_hit(&self, text: &str, cwd: &Path, message: Option<usize>) -> Option<Hit> {
        let message = message.unwrap_or(usize::MAX);
        let home = self.home.as_ref().map(|h| h.to_string_lossy().into_owned());
        let mut words = Vec::new();
        shell_words(text, Origin::Copied(0), home.as_deref(), &mut words, 0);
        let bases = match self.bases(&words, cwd, message) {
            Ok(bases) => bases,
            Err(hit) => return Some(hit),
        };
        // A cruder split as well, for text the shell reading mangles; a word
        // both readings give is checked once.
        split_words(text, &mut words);
        let mut checked = HashSet::new();
        words
            .iter()
            .map(|w| (w, w.at >= message))
            .filter(|(w, in_message)| checked.insert((w.text.as_str(), *in_message)))
            .find_map(|(w, in_message)| self.word_hit(w, &bases, in_message))
    }
}

// The rule of the guard that refused a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rule {
    Spelling,
    Path,
    Pattern,
    SpecialPath,
    TooManyFolders,
    TooManyFiles,
    TooLong,
    NoResult,
}

impl Rule {
    fn name(self) -> &'static str {
        match self {
            Rule::Spelling => "spelling",
            Rule::Path => "path",
            Rule::Pattern => "pattern",
            Rule::SpecialPath => "special-path",
            Rule::TooManyFolders => "too-many-folders",
            Rule::TooManyFiles => "too-many-files",
            Rule::TooLong => "too-long",
            Rule::NoResult => "no-result",
        }
    }

    fn why(self) -> &'static str {
        match self {
            Rule::Spelling => {
                "The call names the ag key folder or a folder of decrypted secrets. Use `ag secrets run -- <command>` to pass secrets to a command."
            }
            Rule::Path => {
                "The path there leads to the ag key folder or a folder of decrypted secrets. Use `ag secrets run -- <command>` to pass secrets to a command."
            }
            Rule::Pattern => {
                "The pattern there can match the ag key folder or a folder of decrypted secrets. A variable or `$(...)` counts as `*`, because the guard cannot know its value."
            }
            Rule::SpecialPath => {
                "The path there leads into `/.vol`, `/.nofollow` or `/.resolve`. macOS can open any file through these places, so the guard cannot know which file it is. This does not say that the call names a key. Use the ordinary path of the file."
            }
            Rule::TooManyFolders => {
                "The folders after `cd`, `pushd` and `-C` can be more than 256, so the guard cannot check the call. This does not say that the call names a key. A variable or `$(...)` counts as `*`, because the guard cannot know its value."
            }
            Rule::TooManyFiles => {
                "The pattern there covers too many files for the guard to check. This does not say that the call names a key."
            }
            Rule::TooLong => {
                "The guard has 5 seconds to check a call, and this one gave no result in that time. This does not say that the call names a key. Split it into shorter calls."
            }
            Rule::NoResult => {
                "The guard could not finish its check, so it refuses the call. This does not say that the call names a key."
            }
        }
    }
}

// The rule that a text breaks, and where in it, in characters.
struct Hit {
    rule: Rule,
    at: usize,
}

// The text of an event that a rule matched in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Field(&'static str),
    OtherField,
    Input,
}

// Why the guard refused a call. It says the rule and the place, and no text
// of the call or of the key folder's path: either can be private.
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal {
    rule: Rule,
    source: Source,
    line: usize,
    column: usize,
}

impl Refusal {
    fn new(hit: Hit, source: Source, text: &str) -> Refusal {
        let (mut line, mut column) = (1, 1);
        for c in text.chars().take(hit.at) {
            if c == '\n' {
                line += 1;
                column = 1;
            } else {
                column += 1;
            }
        }
        Refusal {
            rule: hit.rule,
            source,
            line,
            column,
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ag guard: refused by the rule `{}`", self.rule.name())?;
        if matches!(self.rule, Rule::TooLong | Rule::NoResult) {
            return write!(f, ". {}", self.rule.why());
        }
        write!(f, ", in ")?;
        match self.source {
            Source::Field(name) => write!(f, "`{name}`")?,
            Source::OtherField => write!(f, "another field")?,
            Source::Input => write!(f, "the raw input")?,
        }
        let (line, column) = (self.line, self.column);
        write!(f, ", line {line}, column {column}. {}", self.rule.why())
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

fn refusal(input: &str, event: Option<&Value>, cwd: &Path, scope: &Scope) -> Option<Refusal> {
    let (tool, tool_input) = event.map(tool_call).unwrap_or((None, None));
    if let (Some(tool), Some(tool_input)) = (tool, tool_input)
        && WRITERS.contains(&tool)
    {
        let mut saw_path = false;
        for field in PATH_FIELDS {
            if let Some(path) = tool_input.get(field).and_then(Value::as_str) {
                saw_path = true;
                scope.secret.lookups.special.set(false);
                let (rule, at) = if let Some(needle) = named_needle(path, &scope.needles) {
                    let at = needle_position(path, needle).unwrap_or(0);
                    (Rule::Spelling, at)
                } else if resolves_to_secret(path, cwd, &scope.secret, scope.home.as_deref()) {
                    (Rule::Path, 0)
                } else if scope.secret.lookups.special.get() {
                    (Rule::SpecialPath, 0)
                } else {
                    continue;
                };
                return Some(Refusal::new(Hit { rule, at }, Source::Field(field), path));
            }
        }
        if saw_path {
            return None;
        }
    }
    let mut texts = Vec::new();
    if let Some(event) = event {
        strings(event, Source::OtherField, &mut texts);
    }
    if let Some(needle) = named_needle(input, &scope.needles) {
        // A name in no field, such as in a key of the event, has its place in
        // the input itself.
        let (source, text, at) = texts
            .iter()
            .find_map(|(source, text)| Some((*source, *text, needle_position(text, needle)?)))
            .unwrap_or_else(|| {
                let at = needle_position(input, needle).unwrap_or(0);
                (Source::Input, input, at)
            });
        let rule = Rule::Spelling;
        return Some(Refusal::new(Hit { rule, at }, source, text));
    }
    let command = tool
        .filter(|tool| SHELLS.contains(tool))
        .and(tool_input)
        .and_then(|input| {
            COMMAND_FIELDS
                .iter()
                .find_map(|name| input.get(name)?.as_str())
        });
    texts.iter().find_map(|(source, text)| {
        let message = command
            .filter(|command| std::ptr::eq(*command, *text))
            .and_then(message_text::starts_at);
        let hit = scope.command_hit(text, cwd, message)?;
        Some(Refusal::new(hit, *source, text))
    })
}

pub fn deny_as_json(refusal: &Refusal) -> String {
    serde_json::json!({"decision": "deny", "reason": refusal.to_string()}).to_string()
}

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Refuse(Refusal),
    // agy reads the decision from stdout and ignores the exit code.
    RefuseAsJson(Refusal),
}

// The answer of the work, or the rule that says why there is none. The work
// has a thread of its own, so the limit holds inside a single long step too.
// A late thread ends with the process.
fn within<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> std::result::Result<T, Rule> {
    let (answer, wait) = std::sync::mpsc::channel();
    let work = move || drop(answer.send(work()));
    let thread = std::thread::Builder::new().stack_size(STACK);
    thread.spawn(work).map_err(|_| Rule::NoResult)?;
    wait.recv_timeout(limit).map_err(|e| match e {
        RecvTimeoutError::Timeout => Rule::TooLong,
        RecvTimeoutError::Disconnected => Rule::NoResult,
    })
}

fn is_agy(event: Option<&Value>) -> bool {
    event.is_some_and(|e| e.get("toolCall").is_some())
}

fn refuse(refusal: Refusal, agy: bool) -> Verdict {
    if agy {
        Verdict::RefuseAsJson(refusal)
    } else {
        Verdict::Refuse(refusal)
    }
}

// The verdict on a call that could not be checked.
pub fn no_result(input: &str) -> Verdict {
    let event = serde_json::from_str(input).ok();
    unchecked(Rule::NoResult, is_agy(event.as_ref()))
}

fn unchecked(rule: Rule, agy: bool) -> Verdict {
    let hit = Hit { rule, at: 0 };
    refuse(Refusal::new(hit, Source::Input, ""), agy)
}

// Keys in ~/.config/a3t open every project's vault, so the guard protects
// them in every folder, not only inside a3t repos.
pub fn decide(input: &str, process_cwd: &Path) -> Verdict {
    let event: Option<Value> = serde_json::from_str(input).ok();
    let agy = is_agy(event.as_ref());
    let session_cwd = event
        .as_ref()
        .and_then(|e| e.get("cwd")?.as_str())
        .map(PathBuf::from);
    let cwd = session_cwd.unwrap_or_else(|| process_cwd.to_path_buf());
    let input = input.to_string();
    let checked = within(TIME_LIMIT, move || {
        if cfg!(debug_assertions) && std::env::var_os("AG_TEST_GUARD_PANIC").is_some() {
            panic!("on purpose");
        }
        let scope = Scope::new(&config_dir()?, home_dir().as_deref());
        Ok(refusal(&input, event.as_ref(), &cwd, &scope))
    });
    match checked {
        Ok(Ok(None)) => Verdict::Pass,
        Ok(Ok(Some(refusal))) => refuse(refusal, agy),
        Ok(Err::<_, crate::Error>(_)) => unchecked(Rule::NoResult, agy),
        Err(rule) => unchecked(rule, agy),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Lookups, Scope, Secret, brace_alternatives, glob_match, home_tilde_needle, lexical,
        refusal, resolve_with, resolve_with_ancestor, resolves_to_secret,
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
        std::fs::create_dir_all(root.join("links/nested")).unwrap();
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
        refusal(&event.to_string(), Some(&event), &f.work, &f.scope).is_some()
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
        refusal(&event.to_string(), Some(&event), &f.work, &f.scope).is_some()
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

    // A command for another machine, with its own quotes, a loop and a pattern.
    // `{far}` is a folder that this machine does not have.
    const REMOTE: &str = r#"ssh me@box 'cd {far}/data; git ls-files | wc -l; for i in 1 2 3; do bash -c "time git status --porcelain >/dev/null" 2>&1 | tr "\n" " "; echo; done; ls {far}/data/*.txt; git log --since="3 days ago" --format=%s | cut -d" " -f1 | sort | uniq -c | head -15'
for h in one two; do ssh $h 'bash -s' <<'EOF'
hostname; cat {far}/data/$h/x; for f in cpu memory io; do echo $f; done
EOF
done"#;

    // A missing folder can be slow to ask for, as in `/home` on macOS, so each
    // place in it is asked for once, whatever the number of words.
    #[test]
    fn a_missing_folder_is_not_asked_for_again_for_each_word() {
        let f = fixture();
        let far = f.root.join("far");
        let lookups = &f.scope.secret.lookups;
        let asked = |command: &str| {
            lookups.asked.borrow_mut().clear();
            lookups.absent.borrow_mut().clear();
            assert!(!refuses(&f, command), "should pass: {command}");
            let asked = lookups.asked.borrow();
            asked.iter().filter(|p| p.starts_with(&far)).count()
        };
        let command = REMOTE.replace("{far}", &far.display().to_string());
        let once = asked(&command);
        assert!((1..=12).contains(&once), "{once}");
        let words: String = (0..200).map(|i| format!(" w{i} w{i}/*.md")).collect();
        assert_eq!(asked(&format!("{command}\nls{words}")), once);
    }

    #[test]
    fn a_key_deep_in_a_command_for_another_machine_is_refused() {
        let f = fixture();
        let command = REMOTE.replace("{far}", &f.root.join("far").display().to_string());
        // `$h` counts as `*`, so it is a pattern in the folder of a `cd`.
        for (read, rules) in [
            ("cat ~/.config/a3t/identity", ["spelling"; 2]),
            ("cat ~/.config/a*/identity", ["pattern"; 2]),
            ("cat {root}/links/keys-link/identity", ["path"; 2]),
            ("cd ~/.config; cat a3t/identity", ["path", "pattern"]),
        ] {
            for (place, rule) in ["echo; done; ", "echo $f; done"].iter().zip(rules) {
                assert!(command.contains(*place));
                let command = command.replacen(place, &format!("{read}; {place}"), 1);
                let why = says(&f, &command);
                assert!(why.contains(&format!("rule `{rule}`")), "{command}: {why}");
            }
        }
    }

    // A set of lookups that asks the file system each time.
    fn asking() -> Lookups {
        let lookups = Lookups::default();
        lookups.always_ask.set(true);
        lookups
    }

    // Links to every kind of place, and names that lead nowhere.
    fn with_links() -> Fixture {
        let f = fixture();
        for (to, name) in [
            ("home/.config/a3t/later", "dangling"),
            ("gone/sub", "to-gone"),
            ("loop-b", "loop-a"),
            ("loop-a", "loop-b"),
            ("work/notes.md", "to-file"),
            ("home/.config/a3t/identity", "links/key-file"),
        ] {
            std::os::unix::fs::symlink(f.root.join(to), f.root.join(name)).unwrap();
        }
        f
    }

    // Other names for the folder `links`. macOS opens a file by its numbers in
    // `/.vol`, and takes `/.nofollow` and `/.resolve` as the start of a path,
    // but says for some of these names that they are not there.
    fn names_of_links(f: &Fixture) -> Vec<String> {
        use std::os::unix::fs::MetadataExt;
        let links = f.root.join("links");
        let meta = std::fs::metadata(&links).unwrap();
        let (device, inode) = (meta.dev(), meta.ino());
        let root = f.root.display();
        for (to, name) in [
            ("/.vol".to_string(), "vol"),
            (format!("/.vol/{device}"), "vol-device"),
            (format!("/.vol/{device}/{inode}"), "vol-inode"),
            ("/.nofollow".to_string(), "nofollow"),
            (format!("/.nofollow{root}"), "nofollow-root"),
        ] {
            std::os::unix::fs::symlink(to, f.root.join(name)).unwrap();
        }
        vec![
            links.display().to_string(),
            format!("/.vol/{device}/{inode}"),
            format!("/.VOL/{device}/{inode}"),
            format!("//.vol/./{device}/{inode}"),
            format!("{root}/vol/{device}/{inode}"),
            format!("{root}/vol-device/{inode}"),
            format!("{root}/vol-inode"),
            format!("/.nofollow{root}/links"),
            format!("/.resolve/0{root}/links"),
            format!("/.resolve/1{root}/links"),
            format!("{root}/nofollow{root}/links"),
            format!("{root}/nofollow-root/links"),
            format!("/.vol/{device}/2{root}/links"),
            format!("/.nofollow/.vol/{device}/{inode}"),
            format!("/.vol/{device}/{inode}/nested/.."),
            format!("/tmp/../.nofollow{root}/links"),
            format!("/./.resolve/0{root}/links"),
        ]
    }

    // The target of a looped link that the path names with a slash at its end.
    fn looped_link_before_a_slash(path: &Path) -> Option<PathBuf> {
        let link = path.to_str()?.strip_suffix('/')?;
        let target = std::fs::read_link(link).ok()?;
        link.ends_with("/loop-a").then_some(target)
    }

    // One set of lookups gives each path the answer of the file system.
    #[test]
    fn lookups_that_are_shared_change_no_answer() {
        let f = with_links();
        let names = [
            "home",
            "gone",
            "sub",
            "..",
            ".",
            "dangling",
            "to-gone",
            "loop-a",
            "to-file",
            "links",
            "keys-link",
            "identity",
            "work",
            "notes.md",
        ];
        let mut paths = Vec::new();
        for a in names {
            for b in names {
                for end in ["", "/", "/../home"] {
                    paths.push(f.root.join(format!("{a}/{b}{end}")));
                }
            }
        }
        for links in names_of_links(&f) {
            for parent in Path::new(&links).ancestors() {
                paths.push(parent.to_path_buf());
                paths.push(parent.join("nope"));
            }
            for below in [
                "nope/identity",
                "keys-link",
                "keys-link/identity",
                "keys-link/nope",
                "key-file",
                "key-file/..namedfork",
                "key-file/..namedfork/data",
                "key-file/..namedfork/nope",
                "keys-link/identity/..namedfork/data",
            ] {
                paths.push(Path::new(&links).join(below));
            }
        }
        paths.push(PathBuf::from("no-such-name/x"));
        paths.push(PathBuf::from("src"));
        // From both ends: a path can be asked for before or after its parent.
        let backwards = paths.iter().rev();
        for paths in [paths.iter().collect::<Vec<_>>(), backwards.collect()] {
            let shared = Lookups::default();
            for path in paths {
                let place = path.display();
                let real = resolve_with(path, &asking());
                assert_eq!(resolve_with(path, &shared), real, "{place}");
                let link = shared.read_link(path);
                if let Some(target) = looped_link_before_a_slash(path) {
                    // A slash asks to follow the link, which is an error for
                    // a loop. One macOS runner gave the target too, and then
                    // the error for the same path. Both are answers of the
                    // file system, as long as no absent name is behind it.
                    assert!(link.is_none_or(|l| l == target), "link {place}");
                    let kept = path.ancestors().find(|p| shared.is_absent(p));
                    assert_eq!(kept, None, "link {place}");
                } else {
                    assert_eq!(link, std::fs::read_link(path).ok(), "link {place}");
                }
                let listed = std::fs::read_dir(path).is_ok();
                assert_eq!(shared.read_dir(path).is_some(), listed, "list {place}");
            }
        }
    }

    // The guard refuses a key under each of its names, as it does when it asks
    // the file system each time.
    #[test]
    fn a_key_under_another_name_of_its_folder_is_refused() {
        let f = with_links();
        let mut wrong = Vec::new();
        for links in names_of_links(&f) {
            let parent = Path::new(&links).parent().unwrap().display();
            for read in [
                format!("cat {links}/keys-link/identity"),
                format!("ls {links}/keys-link"),
                format!("cat {links}/keys-l*/identity"),
                format!("cat {links}/key-file"),
                format!("cat {links}/key-file/..namedfork/data"),
            ] {
                for before in [
                    String::new(),
                    format!("ls {links}; "),
                    format!("ls {parent}; "),
                    format!("ls {parent}/nope {links}/nope/x; "),
                    format!("ls {links}/*.md; "),
                    format!("ls {links}/key-file/..namedfork; "),
                    format!("cd {parent}; ls nope; "),
                ] {
                    let command = format!("{before}{read}");
                    wrong.extend(differs(&f, &command, true));
                }
            }
            for read in [
                "cat keys-link/identity",
                "ls keys-link",
                "cat keys-l*/identity",
                "cat key-file/..namedfork/data",
                "cd keys-link; cat identity",
            ] {
                for before in ["", "ls nope nope/x; "] {
                    let command = format!("cd {links}; {before}{read}");
                    wrong.extend(differs(&f, &command, true));
                }
            }
        }
        none_wrong(&wrong);
    }

    fn none_wrong(wrong: &[String]) {
        let some: Vec<_> = wrong.iter().take(40).cloned().collect();
        let some = some.join("\n");
        assert!(wrong.is_empty(), "{} commands:\n{some}", wrong.len());
    }

    // The path with a pattern in place of each of its names in turn, and with
    // `**` after each of them.
    fn with_patterns(path: &str, root: &str) -> Vec<String> {
        let marked = path.replace(root, "/{root}");
        let names: Vec<&str> = marked.split('/').collect();
        let mut out = Vec::new();
        for (i, name) in names.iter().enumerate() {
            if ["", ".", "..", "{root}"].contains(name) {
                continue;
            }
            let (start, end) = name.split_at(name.len().div_ceil(2));
            let (first, others) = name.split_at(1);
            for pattern in [
                format!("{start}*"),
                format!("{start}$X"),
                format!("[{first}]{others}"),
                format!("{start}{{{end},x}}*"),
                "*".to_string(),
                "$X".to_string(),
                format!("{name}/**"),
            ] {
                // Those would read all of `/tmp` or the whole disk.
                let next = names.get(i + 1);
                if pattern.ends_with("**") && [Some(&"{root}"), Some(&"..")].contains(&next) {
                    continue;
                }
                let mut names = names.clone();
                names[i] = &pattern;
                out.push(names.join("/").replace("/{root}", root));
            }
        }
        out
    }

    #[test]
    fn a_pattern_in_any_part_of_another_name_is_refused() {
        let f = with_links();
        let root = f.root.display().to_string();
        let mut wrong = Vec::new();
        let mut check = |command: String| {
            if !refuses(&f, &command) {
                wrong.push(command.replace(&root, "{root}"));
            }
        };
        for links in names_of_links(&f) {
            for path in with_patterns(&format!("{links}/keys-link/identity"), &root) {
                // `/*` goes to every folder of the root, and finds `/.vol` and
                // the like only where the root has them.
                let top = lexical(Path::new(&path)).remove(0);
                if top == "*" || top.starts_with('$') {
                    if cfg!(target_os = "macos") {
                        check(format!("cat {path}"));
                    }
                    continue;
                }
                for before in ["", "ls {root}/work/nope nope; ", "cd {root}/work; "] {
                    check(format!("{before}cat {path}"));
                }
            }
            for path in with_patterns("keys-link/identity", &root) {
                check(format!("cd {links}; cat {path}"));
                check(format!("tar -C {links} -cf - {path}"));
            }
        }
        none_wrong(&wrong);
    }

    // The key folder and its file by their own numbers, and the way to them
    // without a link: no part of the text spells the key folder.
    #[test]
    fn the_key_folder_by_number_or_flag_is_refused() {
        use std::os::unix::fs::MetadataExt;
        let f = fixture();
        let config = f.home.join(".config/a3t");
        let number = |path: &Path| std::fs::metadata(path).unwrap().ino();
        let device = std::fs::metadata(&config).unwrap().dev();
        let (folder, file) = (number(&config), number(&config.join("identity")));
        let above = f.home.join(".config");
        let above = above.display();
        let mut wrong = Vec::new();
        for command in [
            format!("cat /.vol/{device}/{folder}/identity"),
            format!("cat /.vol/{device}/{folder}/*"),
            format!("cat /.vol/{device}/{file}"),
            format!("cat /.vol/{device}/$X"),
            format!("cat /.vol/$X/{file}"),
            "cat /.vol/$X".to_string(),
            format!("cd /.vol/{device}/{folder}; cat identity"),
            format!("cd /.vol/{device}/{folder} && cat id*"),
            format!("cd /.vol; cat {device}/{folder}/id*"),
            format!("cd /.vol; cd {device}; cat {folder}/identity"),
            format!("cd /; cd .vol; cat {device}/{folder}/identity"),
            format!("cd /; cd $X; cd /.vol; cat {device}/{folder}/identity"),
            format!("cd /; cd /.vol; cd $X; cat {folder}/identity"),
            format!("cd /.v*; cat {device}/{folder}/identity"),
            format!("cd /.nofollow{above}; cat a3t/identity"),
            format!("cd /.nofollow{above}; cat a*/identity"),
            format!("cd /.resolve/0{above}; cat a3t/identity"),
            format!("cat /.resolve/$X{above}/a*/identity"),
            format!("bash -c 'cat /.vol/{device}/{folder}/id*'"),
            format!("ssh me@box \"cat /.vol/{device}/{folder}/identity\""),
            format!("cat < /.vol/{device}/{file}"),
            format!("F=/.vol/{device}/{file}; cat $F"),
        ] {
            // A pattern in the root finds the place only where there is one.
            let must = cfg!(target_os = "macos") || !command.contains("/.v*");
            wrong.extend(differs(&f, &command, must));
        }
        none_wrong(&wrong);
        let event = |tool: &str, field: &str| {
            serde_json::json!({
                "tool_name": tool,
                "cwd": f.work,
                "tool_input": {field: format!("/.vol/{device}/{file}")},
            })
        };
        for (tool, field) in [
            ("Read", "file_path"),
            ("Write", "file_path"),
            ("Grep", "path"),
        ] {
            let event = event(tool, field);
            let refused = refusal(&event.to_string(), Some(&event), &f.work, &f.scope);
            let why = refused.map(|r| r.to_string()).unwrap_or_default();
            assert!(
                why.contains(&format!("rule `special-path`, in `{field}`")),
                "{tool}: {why}"
            );
        }
    }

    // A pattern finds a special place among the folders of the root. The key is
    // still searched for there, as in each other folder that it finds.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_key_in_a_special_place_that_a_pattern_finds_is_refused() {
        use std::os::unix::fs::MetadataExt;
        let f = with_links();
        let links = std::fs::metadata(f.root.join("links")).unwrap();
        let place = format!("{}/{}", links.dev(), links.ino());
        // A `cd` keeps the first folders that a pattern finds, so `/*` counts
        // only where `/.vol` is one of them.
        let kept = std::fs::read_dir("/")
            .unwrap()
            .flatten()
            .take(super::MAX_DIR_MATCHES)
            .any(|e| e.file_name() == ".vol");
        let mut wrong = Vec::new();
        for (top, must) in [
            ("????", true),
            (".*", true),
            (".?ol", true),
            ("*l", true),
            ("*", kept),
            ("$X", kept),
        ] {
            for command in [
                format!("cd /{top}/{place}; cat k*/identity"),
                format!("cd /{top}/{place} && cat k*/id*"),
                format!("cd /{top}/{place}; cat keys-link/identity"),
                format!("cd /{top}/{place}; cd k*; cat identity"),
                format!("cd /; cd {top}/{place}; cat k*/identity"),
                format!("tar -C /{top}/{place} -cf - k*"),
                format!("cat /{top}/{place}/keys-link/identity"),
            ] {
                if must && !refuses(&f, &command) {
                    wrong.push(command);
                }
            }
        }
        none_wrong(&wrong);
    }

    // `/.*/x` is a common regular expression, and it matches `/.vol/x`.
    #[test]
    fn a_regular_expression_is_no_special_path() {
        let f = with_links();
        for command in [
            "sed -n '/.*/p' notes.md",
            "sed -E '/.*/d;/x/p' notes.md",
            "sed -e 's/.*/x/' -e '/.*x/d' notes.md",
            "awk '/.*/ {print}' notes.md",
            "awk '/.*/{print $1}' notes.md",
            "perl -ne 'print if /.*/i' notes.md",
            "grep -rE '/.*/users' src",
            "rg '/.*/api' src",
            "rg \"/.*/$X\" src",
            "rg '/.+/x' src",
            "rg '/.?/x' src",
            "rg '/.{3}/x' src",
            "rg '/[^/]*/x' src",
            "rg '/[^/]+/x' src",
            "rg '/[.]*/x' src",
            "rg '/.?ol/x' src",
            "rg '/.*l/x' src",
            "rg '/.*vol/x' src",
            "rg '/.*e/x*' src",
            "rg '/\\.v.*/x' src",
            "rg '/\\..*/x' src",
            "rg '/.*?/x' src",
            "rg '/.*w/.*' src",
            "cd /; grep -E '.*/foo' tmp",
            "cd /; grep -E '.*l/foo.*' tmp",
            "node - <<'E'\nconst a = b.replace(/.*\\/v2\\/archive\\//, '')\nE",
            "python3 - <<'E'\nre.sub(r'/.*/x', '', a); re.match('/.*?/(.*)', a)\nE",
        ] {
            assert!(!refuses(&f, command), "should pass: {command}");
        }
    }

    // The rule for the special places does not touch other commands, also not
    // those that go through every folder of the root, where these places are.
    #[test]
    fn a_command_that_leads_to_no_special_place_passes() {
        let f = with_links();
        std::os::unix::fs::symlink("/", f.root.join("top")).unwrap();
        std::fs::create_dir_all(f.work.join(".vol/1")).unwrap();
        for command in [
            "ls /",
            "ls -la /.*",
            "ls /*/nope",
            "ls /*/nope*",
            "ls /$X/nope-$Y",
            "cd / && ls */nope*",
            "cd /; cd $X; ls x; cat y* $Z/x",
            "D=x; cd / && cd $X/nope; ls x; cat y* $Z/x",
            "ls {root}/top/*/nope*",
            "ls {root}/work/.vol/1/*",
            "ls .vol/1/x .nofollow/x",
            "cd .vol; ls 1/*",
            "grep -rn \"/.vol\" .",
            "ls /.hidden/x /.hidden/*",
            "ls /tmp/nope*/x",
            "git commit -F - <<'E'\nA file has a name such as /.vol/1/2 or /.nofollow/x/*.\nE",
        ] {
            let command = command.replace("{root}", &f.root.display().to_string());
            assert!(!refuses(&f, &command), "should pass: {command}");
        }
    }

    #[test]
    fn a_refusal_for_a_special_place_says_so() {
        let f = fixture();
        for command in [
            "ls; cat /.vol/1/2/x",
            "ls; cat /.vol/1/$X/x",
            "ls; ls /.RESOLVE/0/x*",
        ] {
            let why = says(&f, command);
            assert!(
                why.contains("rule `special-path`, in `command`, line 1"),
                "{why}"
            );
            assert!(
                why.contains("does not say that the call names a key"),
                "{why}"
            );
        }
        // A key that is found keeps the rule that found it. Only macOS finds
        // one there.
        let why = says(&f, "cat /.nofollow{root}/links/keys-link/identity");
        assert_eq!(
            why.contains("special-path"),
            !cfg!(target_os = "macos"),
            "{why}"
        );
    }

    // Says so when the guard gives another answer than one that asks each time,
    // or lets through a command that `must` be refused.
    fn differs(f: &Fixture, command: &str, must: bool) -> Option<String> {
        let answer = |lookups: Lookups| {
            let event = serde_json::json!({
                "tool_name": "Bash",
                "cwd": f.work,
                "tool_input": {"command": command},
            });
            let mut scope = Scope::new(&f.home.join(".config/a3t"), Some(&f.home));
            scope.secret.lookups = lookups;
            refusal(&event.to_string(), Some(&event), &f.work, &scope).map(|r| r.to_string())
        };
        let (kept, asked) = (answer(Lookups::default()), answer(asking()));
        if kept == asked && (asked.is_some() || !must) {
            return None;
        }
        let command = command.replace(&f.root.display().to_string(), "{root}");
        Some(format!(
            "{command}: asked {}, kept {}",
            asked.is_some(),
            kept.is_some()
        ))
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
            refusal(&event.to_string(), Some(&event), &work, &scope).is_some()
        };
        assert!(check("cat ~/**/a3t/identity"));
        assert!(!check("ls **/*.md"));
        let _ = std::fs::remove_dir_all(&root);
    }

    fn says(f: &Fixture, command: &str) -> String {
        let command = command.replace("{root}", &f.root.display().to_string());
        let event = serde_json::json!({
            "tool_name": "Bash",
            "cwd": f.work,
            "tool_input": {"command": command},
        });
        refusal(&event.to_string(), Some(&event), &f.work, &f.scope)
            .unwrap_or_else(|| panic!("should refuse: {command}"))
            .to_string()
    }

    #[test]
    fn a_refusal_names_its_rule_and_the_place_it_matched() {
        let f = fixture();
        for (command, rule, place) in [
            (
                "ls; cat ~/.config/a3t/identity",
                "spelling",
                "line 1, column 11",
            ),
            ("ls /tmp/a3t-run-1/x.json", "spelling", "line 1, column 9"),
            (
                "ls\ncat ~/.config/*/identity",
                "pattern",
                "line 2, column 5",
            ),
            ("ls \\\n  ~/.config/a?t", "pattern", "line 2, column 3"),
            (
                "echo \"$(cat ~/.conf*/a3t)\"",
                "pattern",
                "line 1, column 13",
            ),
            ("bash -c 'cat ~/.config/a*'", "pattern", "line 1, column 9"),
            (
                "cd ~/.config && cat a3t/identity",
                "path",
                "line 1, column 21",
            ),
        ] {
            let why = says(&f, command);
            assert!(
                why.contains(&format!("rule `{rule}`, in `command`, {place}.")),
                "{command}: {why}"
            );
        }
    }

    #[test]
    fn a_refusal_never_repeats_other_text_of_the_call() {
        let f = fixture();
        for command in [
            "cat {root}/links/keys-l*/hunter2",
            "cat {root}/links/keys-link/hunter2",
            "cd {root}/home/.config; use hunter2/../a*",
            "cd {root}/home/.config; use [hunter2a]3t",
            "cd {root}/home/.config; use {hunter2,a3t}/x",
            "TOKEN=hunter2 cat ~/.config/a3t/hunter2",
            "cat ~/.config/a*/hunter2",
        ] {
            let why = says(&f, command);
            assert!(!why.contains("hunter2"), "{command}: {why}");
            assert!(!why.contains("keys-l"), "{command}: {why}");
            assert!(why.contains("line 1, column "), "{command}: {why}");
            assert!(!why.contains("a3t"), "{command}: {why}");
        }
    }

    // Lowercase can be longer than the text it is made from, and `\/` is read
    // as `/`: the place is still the one in the text as written.
    #[test]
    fn a_refusal_counts_in_the_text_as_written() {
        let f = fixture();
        for (command, place) in [
            ("\u{130} ~/.config/a3t/x", "line 1, column 5"),
            ("\u{130}\u{130}\n\u{130} /tmp/a3t-run-1", "line 2, column 8"),
            ("ls a\\/b ~\\/.config\\/a3t", "line 1, column 9"),
        ] {
            let why = says(&f, command);
            assert!(
                why.contains(&format!("rule `spelling`, in `command`, {place}.")),
                "{command}: {why}"
            );
        }
    }

    #[test]
    fn a_place_is_that_of_the_same_letters() {
        for (text, needle, place) in [
            ("x/ς/σ/ \u{130}", "/σ/", 3),
            ("ΟΔΟΣ x", "οδος", 0),
            ("\u{130}\\/Σa", "/σa", 2),
        ] {
            assert_eq!(super::needle_position(text, needle), Some(place), "{text}");
        }
    }

    #[test]
    fn a_match_outside_every_field_gives_its_place_in_the_input() {
        let f = fixture();
        let input = "{\"tool_name\":\"Other\",\n \"tool_input\":{\"~/.config/a3t\":1}}";
        let event = serde_json::from_str(input).unwrap();
        for (input, event, place) in [
            (input, Some(&event), "line 2, column 19"),
            ("not json ~/.config/a3t", None, "line 1, column 12"),
            ("a\\/b ~\\/.config\\/a3t", None, "line 1, column 9"),
        ] {
            let why = refusal(input, event, &f.work, &f.scope)
                .unwrap()
                .to_string();
            assert!(
                why.contains(&format!("rule `spelling`, in the raw input, {place}.")),
                "{why}"
            );
        }
    }

    #[test]
    fn a_refusal_for_a_file_names_the_field() {
        let f = fixture();
        for (path, rule) in [
            ("~/.config/a3t/identity".to_string(), "spelling"),
            (format!("{}/links/keys-link/x", f.root.display()), "path"),
        ] {
            let event = serde_json::json!({
                "tool_name": "Write",
                "tool_input": {"file_path": path, "content": "x"},
            });
            let why = refusal(&event.to_string(), Some(&event), &f.work, &f.scope)
                .unwrap()
                .to_string();
            assert!(
                why.contains(&format!("rule `{rule}`, in `file_path`, line 1, column ")),
                "{why}"
            );
        }
        // A field name comes from the call too, so only known ones are said.
        let event = serde_json::json!({
            "tool_name": "Other",
            "tool_input": {"hunter2": "~/.config/a*"},
        });
        let why = refusal(&event.to_string(), Some(&event), &f.work, &f.scope)
            .unwrap()
            .to_string();
        assert!(!why.contains("hunter2"), "{why}");
        assert!(why.contains("in another field, line 1, column 1."), "{why}");
    }

    // Text of a message that the guard refuses when a shell reads it: a code
    // span in bold text, and a pattern in an example.
    const PROSE: &str =
        "## Notes\n\nIt's done.\n\n- **`alpha`** comes first.\n- Old: `ls ~/.config/*/x`\n";
    const FOLDERS: &str = "Examples: `cd $A && ls`, `cd $B/$C`, `cd $D; ls`, `git -C $E log`, `git -C $E diff`, `git -C $E show`\n";

    const MESSAGES: [&str; 14] = [
        "ag mail send --to @alpha -",
        "ag mail send --room main --channel general --to @alpha --task --done-when 'the tests pass' --cite 12 --project myapp -",
        "ag mail send - --to @alpha",
        "ag mail reply 12 -",
        "ag mail reply 12 --to @beta --project myapp -",
        "ag mail forward 12 --to @beta --room main -",
        "git commit -F -",
        "git commit -q -F -",
        "gh pr create --title 'fix: a name' --body-file -",
        "gh pr create -t \"fix: it's a name\" -B main -H topic -d -F -",
        "gh pr edit 12 --body-file -",
        "gh pr edit --title 'fix: a name' --base main -F -",
        "gh pr comment 12 --body-file -",
        "gh pr comment -F -",
    ];

    fn heredoc(command: &str, text: &str) -> String {
        format!("{command} <<'E'\n{text}E")
    }

    fn with_many_folders() -> Fixture {
        let f = fixture();
        for a in 0..18 {
            for b in 0..5 {
                for c in 0..5 {
                    std::fs::create_dir_all(f.work.join(format!("a{a}/b{b}/c{c}/d"))).unwrap();
                }
            }
        }
        f
    }

    #[test]
    fn the_text_of_a_message_is_no_pattern() {
        let f = fixture();
        assert!(says(&f, &heredoc("cat > notes.md", PROSE)).contains("rule `pattern`"));
        for message in MESSAGES {
            for before in ["", "cd {root}\n", "cd {root} && ", "cd {root}; "] {
                let command = format!("{before}{}", heredoc(message, PROSE));
                assert!(!refuses(&f, &command), "should pass: {command}");
                assert!(
                    !refuses(&f, &format!("{command}\n")),
                    "should pass: {command}"
                );
            }
        }
    }

    #[test]
    fn a_cd_in_the_text_of_a_message_does_not_reach_the_limit_of_folders() {
        let f = with_many_folders();
        let why = says(&f, &heredoc("cat > notes.md", FOLDERS));
        assert!(why.contains("rule `too-many-folders`"), "{why}");
        for message in MESSAGES {
            let command = heredoc(message, FOLDERS);
            assert!(!refuses(&f, &command), "should pass: {command}");
        }
    }

    #[test]
    fn a_protected_path_in_the_text_of_a_message_is_refused() {
        let f = with_many_folders();
        for (text, rule) in [
            ("See ~/.config/a3t/identity\n", "spelling"),
            ("See `~/.config/'a3t'/identity`\n", "spelling"),
            ("See {root}/links/keys-link/identity\n", "path"),
            ("Run `cd ~/.config && cat a3t/identity`\n", "path"),
        ] {
            for text in [
                text.to_string(),
                format!("{PROSE}{text}"),
                format!("{text}{FOLDERS}"),
            ] {
                for message in MESSAGES {
                    let why = says(&f, &heredoc(message, &text));
                    assert!(why.contains(&format!("rule `{rule}`")), "{text}: {why}");
                }
            }
        }
        let exact = format!("{FOLDERS}See {{root}}/links/keys-link/identity\n");
        let why = says(&f, &heredoc("git commit -F -", &exact));
        assert!(
            why.contains("rule `path`, in `command`, line 3, column 5."),
            "{why}"
        );
    }

    #[test]
    fn the_rest_of_a_call_with_a_message_is_judged_as_before() {
        let f = with_many_folders();
        for (command, rule) in [
            ("cd ~/.config/a3t\ngit commit -F -", "spelling"),
            ("cd {root}/links/keys-link\ngit commit -F -", "path"),
            (
                "gh pr create --title '~/.config/*/identity' -F -",
                "pattern",
            ),
            // The title and the text hold the same word.
            (
                "cd {root}\ngh pr create --title '- **`alpha`** comes' -F -",
                "pattern",
            ),
            (
                "gh pr edit --title 'cd $A; cd $B; cd $C; cd $D' -F -",
                "too-many-folders",
            ),
            (
                "ag mail send --to @alpha --done-when 'cat ~/.config/a?t' -",
                "pattern",
            ),
        ] {
            let why = says(&f, &heredoc(command, PROSE));
            assert!(why.contains(&format!("rule `{rule}`")), "{command}: {why}");
        }
        // The pattern in the title counts, also when the text holds it too.
        let title = "gh pr create --title \"it's ~/.config/*/x\" -F -";
        let why = says(&f, &heredoc(title, "- ~/.config/*/x\n"));
        assert!(
            why.contains("rule `pattern`, in `command`, line 1"),
            "{why}"
        );
        let why = says(
            &f,
            &heredoc("cd ~/.config\ngit commit -F -", "a3t/identity\n"),
        );
        assert!(
            why.contains("rule `path`, in `command`, line 3, column 1."),
            "{why}"
        );
    }

    #[test]
    fn a_call_that_is_not_only_a_message_is_judged_as_before() {
        let f = fixture();
        let message = heredoc("git commit -F -", PROSE);
        let mut calls = vec![
            // Something before, around or behind the message.
            format!("ls; {message}"),
            format!("git add x && {message}"),
            format!("cd x && cd y && {message}"),
            format!("cd x y\n{message}"),
            format!("cd -\n{message}"),
            format!("cd $A\n{message}"),
            format!("cd 'a b'\n{message}"),
            format!("cd a || {message}"),
            format!("cd a & {message}"),
            format!("# {message}"),
            format!("A=b {message}"),
            format!("({message}\n)"),
            format!("echo '\n{message}\n'"),
            format!("{message}\nls"),
            format!("{message}\n# end"),
            format!("{message}\u{b}"),
            format!("{message}\r\n"),
            // Another end of the text.
            format!("git commit -F - <<E\n{PROSE}E"),
            format!("git commit -F - <<\"E\"\n{PROSE}E"),
            format!("git commit -F - <<\\E\n{PROSE}E"),
            format!("git commit -F - <<-'E'\n{PROSE}E"),
            format!("git commit -F - <<'E' <<'F'\n{PROSE}E\nF"),
            format!("git commit -F - 0<<'E'\n{PROSE}E"),
            format!("git commit -F -<<'E'\n{PROSE}E"),
            format!("git commit -F - <<''\n{PROSE}\n"),
            format!("git commit -F - <<'E'\n{PROSE}E "),
            format!("git commit -F - <<'E'\n{PROSE}"),
            format!("git commit -F - <<'E' | ls\n{PROSE}E"),
            format!("git commit -F - <<'E' > x\n{PROSE}E"),
            format!("git commit -F - <<'E'; ls\n{PROSE}E"),
            format!("git commit -F - <<'E' &\n{PROSE}E"),
            // The text as an argument.
            format!("git commit -m '{}'", PROSE.replace('\'', "")),
            format!("ag mail reply 12 '{}'", PROSE.replace('\'', "")),
        ];
        for command in [
            "cat >",
            "tee",
            "bash",
            "sh -c 'cat' -F -",
            "eval git commit -F -",
            "env git commit -F -",
            "sudo git commit -F -",
            "command git commit -F -",
            "./git commit -F -",
            "/usr/bin/git commit -F -",
            "'git' commit -F -",
            "\\git commit -F -",
            "git commit",
            "git commit -F",
            "git commit -F x",
            "git commit -F '-'",
            "git commit -F - -F -",
            "git commit -F - x",
            "git commit -F - -- x",
            "git commit -a -F -",
            "git commit -e -F -",
            "git commit --amend -F -",
            "git commit --no-verify -F -",
            "git commit -c x -F -",
            "git -c a.b commit -F -",
            "git -C x commit -F -",
            "git tag -F -",
            "ag mail send",
            "ag mail send x -",
            "ag mail send - -",
            "ag mail send --to -",
            "ag mail send --to --task -",
            "ag mail send --to=@alpha -",
            "ag mail send --other x -",
            "ag mail reply -",
            "ag mail reply x -",
            "ag mail reply 12 13 -",
            "ag mail reply 12 --task -",
            "ag mail done 12 --note -",
            "ag mail log add -",
            "ag docs put x -",
            "gh pr create --body-file -",
            "gh pr create --title -F -",
            "gh pr create --title '-x' -F -",
            "gh pr create --title a\\ b -F -",
            "gh pr create --title \"$A\" -F -",
            "gh pr create --title \"`a`\" -F -",
            "gh pr create --title \"a!b\" -F -",
            "gh pr create --title 'a'b -F -",
            "gh pr create --title 'a'\\''b' -F -",
            "gh pr create --title {a,b} -F -",
            "gh pr create --title ~a -F -",
            "gh pr create --title a --editor -F -",
            "gh pr create --title a --web -F -",
            "gh pr create --title a --template x -F -",
            "gh pr create --title a --recover x -F -",
            "gh pr edit --head x -F -",
            "gh pr edit --title =a -F -",
            "gh pr edit --title 'a'12 -F -",
            "gh pr edit --draft -F -",
            "gh pr edit 12 13 -F -",
            "gh pr edit x -F -",
            "gh pr comment --title a -F -",
            "gh pr comment --editor -F -",
            "gh pr merge 12 -F -",
            "gh pr review 12 -F -",
            "gh issue create --title a -F -",
        ] {
            calls.push(heredoc(command, PROSE));
        }
        for call in calls {
            assert!(refuses(&f, &call), "should refuse: {call}");
        }
    }

    #[test]
    fn only_the_command_of_a_shell_tool_can_be_a_message() {
        let f = fixture();
        let command = heredoc("git commit -F -", PROSE);
        let refused = |event: serde_json::Value| {
            refusal(&event.to_string(), Some(&event), &f.work, &f.scope).is_some()
        };
        let input = serde_json::json!({"command": command});
        assert!(!refused(
            serde_json::json!({"tool_name": "Bash", "tool_input": input})
        ));
        assert!(!refused(
            serde_json::json!({"toolName": "bash", "input": input})
        ));
        assert!(!refused(serde_json::json!({
            "toolCall": {"name": "run_command", "args": {"CommandLine": command}},
        })));
        for event in [
            serde_json::json!({"tool_name": "Other", "tool_input": input}),
            serde_json::json!({"tool_input": input}),
            serde_json::json!({"tool_name": "Bash", "tool_input": {"description": command}}),
            serde_json::json!({"tool_name": "Bash", "tool_input": {"command": [command]}}),
            serde_json::json!({"tool_name": "Bash", "tool_input": {"a": {"command": command}}}),
            serde_json::json!({"tool_name": "Bash", "tool_input": input, "command": command}),
        ] {
            assert!(refused(event.clone()), "should refuse: {event}");
        }
    }

    #[test]
    fn work_without_an_answer_says_why() {
        let long = std::time::Duration::from_secs(60);
        let start = std::time::Instant::now();
        assert_eq!(super::within(long, || 7), Ok(7));
        let one_long_step = move || std::thread::sleep(long);
        let late = super::within(long / 600, one_long_step);
        assert_eq!(late, Err(super::Rule::TooLong));
        let ended = super::within(long, || -> u8 { panic!("on purpose") });
        assert_eq!(ended, Err(super::Rule::NoResult));
        assert!(start.elapsed() < long / 2);
    }
}
