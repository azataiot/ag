//! The environment variables ag reads, and the former names that still work.
//!
//! Each variable is named `AG_*`. Its former name, the same name with
//! `A3T_` in place of `AG_`, still works for one release: the new name wins
//! when both are set, and a variable read under its former name only says
//! once, on stderr, which name to set instead. Commands whose output an
//! agent reads whole, such as the agent hooks, call [`quiet`] so that no
//! note reaches it.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

const PREFIX: &str = "AG_";
const LEGACY_PREFIX: &str = "A3T_";

static QUIET: AtomicBool = AtomicBool::new(false);
static SAID: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Keeps the notes on former names off stderr for the rest of this process.
pub fn quiet() {
    QUIET.store(true, Ordering::Relaxed);
}

/// The former name of an `AG_*` variable: `AG_HOME` was `A3T_HOME`. A name
/// without the prefix has none.
pub fn legacy_name(name: &str) -> Option<String> {
    name.strip_prefix(PREFIX)
        .map(|rest| format!("{LEGACY_PREFIX}{rest}"))
}

/// The value of `name`, an `AG_*` variable, or else of its former name.
pub fn var_os(name: &str) -> Option<OsString> {
    lookup(name, |n| std::env::var_os(n))
}

/// As [`var_os`], for a value that must be text: a value that is not is
/// unset, as `std::env::var(..).ok()` has it.
pub fn var(name: &str) -> Option<String> {
    lookup(name, |n| std::env::var(n).ok())
}

/// The lookup behind [`var`] and [`var_os`], with the environment given,
/// and the former name that answered, if one did.
pub fn lookup_with<T>(name: &str, get: impl Fn(&str) -> Option<T>) -> (Option<T>, Option<String>) {
    if let Some(value) = get(name) {
        return (Some(value), None);
    }
    match legacy_name(name) {
        Some(old) => match get(&old) {
            Some(value) => (Some(value), Some(old)),
            None => (None, None),
        },
        None => (None, None),
    }
}

fn lookup<T>(name: &str, get: impl Fn(&str) -> Option<T>) -> Option<T> {
    let (value, old) = lookup_with(name, get);
    if let Some(old) = old {
        note_once(&old, &former_variable(&old, name));
    }
    value
}

/// The note for a variable that is set only under its former name.
pub fn former_variable(old: &str, new: &str) -> String {
    format!(
        "ag: {old} is the former name of {new} and stops working in a later release: set {new} instead"
    )
}

/// Prints `text` on stderr once in this process for each `key`, unless the
/// command keeps quiet.
pub fn note_once(key: &str, text: &str) {
    if QUIET.load(Ordering::Relaxed) {
        return;
    }
    let first = SAID
        .lock()
        .map(|mut said| said.insert(key.to_string()))
        .unwrap_or(false);
    if first {
        eprintln!("{text}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(vars: &[(&str, &str)]) -> HashMap<String, String> {
        vars.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn the_new_name_wins_over_the_former_one() {
        let vars = env(&[("AG_HOME", "/new"), ("A3T_HOME", "/old")]);
        let (value, old) = lookup_with("AG_HOME", |n| vars.get(n).cloned());
        assert_eq!(value.as_deref(), Some("/new"));
        assert_eq!(old, None);
    }

    #[test]
    fn the_former_name_alone_still_works_and_is_named() {
        let vars = env(&[("A3T_HOME", "/old")]);
        let (value, old) = lookup_with("AG_HOME", |n| vars.get(n).cloned());
        assert_eq!(value.as_deref(), Some("/old"));
        assert_eq!(old.as_deref(), Some("A3T_HOME"));
        let note = former_variable("A3T_HOME", "AG_HOME");
        assert!(note.contains("set AG_HOME instead"), "{note}");
    }

    #[test]
    fn neither_name_is_none() {
        let vars = env(&[("A3T_OTHER", "x")]);
        assert_eq!(
            lookup_with("AG_HOME", |n| vars.get(n).cloned()),
            (None, None)
        );
        assert_eq!(legacy_name("AG_WT_PATH").as_deref(), Some("A3T_WT_PATH"));
        assert_eq!(legacy_name("HOME"), None);
    }
}
