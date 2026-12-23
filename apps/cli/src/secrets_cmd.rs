use ag_core::secrets::expiry::ExpiryInput;
use ag_core::secrets::guard;
use ag_core::{Error, Project, Result};
use clap::{Args, Subcommand};
use std::io::{IsTerminal, Read};
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum KeyAction {
    /// Create this machine's key and signing key, and register this machine
    /// as a device of yours on the ag server. On macOS the key goes into the
    /// keychain, and a key file moves there
    Init,
    /// Create the offline recovery key, store it in the macOS keychain and
    /// register it on the ag server
    Recovery,
}

#[derive(Args)]
pub struct Target {
    /// Use the global layer instead of this project
    #[arg(long, conflicts_with = "env")]
    pub global: bool,
    /// Use this environment of the project (default: base)
    #[arg(long)]
    pub env: Option<String>,
}

// When a value stops working: an exact date or a length of time from now.
// It is stored in UTC.
#[derive(Args)]
pub struct Until {
    /// When the value stops working: a date (2027-03-01, start of the day in
    /// UTC) or an RFC 3339 time (2027-03-01T09:00:00+03:00)
    #[arg(long, conflicts_with = "expires_in")]
    pub expires: Option<String>,
    /// How long until the value stops working, from now: 30 or 30d (days),
    /// 12w (weeks), 1y (365 days) or 48h (hours)
    #[arg(long)]
    pub expires_in: Option<String>,
}

impl Until {
    pub fn input(&self, never: bool) -> ExpiryInput {
        ExpiryInput {
            expires_at: None,
            expires: self.expires.clone(),
            expires_in: self.expires_in.clone(),
            never,
        }
    }
}

#[derive(Subcommand)]
pub enum SecretsAction {
    /// Add a new version of a secret. The value comes from stdin, never an argument
    Set {
        name: String,
        #[command(flatten)]
        target: Target,
        /// Store this file as a file secret
        #[arg(long)]
        file: Option<PathBuf>,
        #[command(flatten)]
        until: Until,
    },
    /// Show when a secret stops working, or set or clear it. Without
    /// --expires, --expires-in or --never it shows the expiry
    Expiry {
        name: String,
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        until: Until,
        /// Clear the expiry: the value does not stop working
        #[arg(long, conflicts_with_all = ["expires", "expires_in"])]
        never: bool,
    },
    /// List names, layers and versions, never values
    List { pattern: Option<String> },
    /// Run a command with this project's secrets
    Run {
        #[arg(long)]
        env: Option<String>,
        /// Show each name and its layer instead of running anything
        #[arg(long)]
        explain: bool,
        /// Keep the value of a name that the environment already holds
        #[arg(long)]
        keep_existing: bool,
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// List every version of a secret
    History {
        name: String,
        #[command(flatten)]
        target: Target,
    },
    /// Make an older version the one in use
    Use {
        name: String,
        version: String,
        #[command(flatten)]
        target: Target,
    },
    /// Mark a secret deleted on every machine
    Delete {
        name: String,
        #[command(flatten)]
        target: Target,
    },
    /// Import the names and values of a dotenv file. It prints counts, never a value
    Import {
        file: PathBuf,
        #[command(flatten)]
        target: Target,
        /// Compare with the values in use and write nothing
        #[arg(long)]
        check: bool,
    },
    /// Let this project use a global secret. The list is yours, on the ag server, never in the repo
    Allow { name: String },
    /// Stop this project from using a global secret
    Disallow { name: String },
    /// Re-encrypt every secret to the current recipients
    Rotate,
    /// Ask the server whether the secrets of an old project name may be
    /// copied into this one: it exits 1 until a stage of the rename closes
    /// this name to the same people and devices
    CopyCheck { from: String },
}

pub struct Outcome {
    pub lines: Vec<String>,
    pub code: i32,
}

impl From<Vec<String>> for Outcome {
    fn from(lines: Vec<String>) -> Self {
        Outcome { lines, code: 0 }
    }
}

pub fn key(action: KeyAction) -> Result<Outcome> {
    Ok(match action {
        KeyAction::Init => crate::vault_cmd::key_init()?,
        KeyAction::Recovery => crate::vault_cmd::recovery(true)?,
    }
    .into())
}

// Secrets live on the ag server only. A store's git vault is read by
// `ag migrate --vault`, which moves its secrets there, and by nothing else.
pub fn secrets(cwd: &std::path::Path, action: SecretsAction) -> Result<Outcome> {
    crate::vault_cmd::secrets(cwd, action)
}

pub fn guard() -> Result<Outcome> {
    use std::io::Read;
    // An agent reads all of stderr as the reason, so a panic of the check says
    // nothing there. The verdict covers it.
    let say_panic = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut bytes = Vec::new();
    let read = std::io::stdin().read_to_end(&mut bytes);
    let whole = read.is_ok() && std::str::from_utf8(&bytes).is_ok();
    let input = String::from_utf8_lossy(&bytes);
    let cwd = std::env::current_dir().ok().filter(|_| whole);
    let verdict = match &cwd {
        Some(cwd) => guard::decide(&input, cwd),
        None => guard::no_result(&input),
    };
    let (lines, code) = match verdict {
        guard::Verdict::Pass => {
            std::panic::set_hook(say_panic);
            match crate::approvals_cmd::gate(&input, &cwd.unwrap_or_default()) {
                None => (vec![], 0),
                Some(why)
                    if serde_json::from_str::<serde_json::Value>(&input)
                        .is_ok_and(|e| e.get("toolCall").is_some()) =>
                {
                    (
                        vec![serde_json::json!({"decision": "deny", "reason": why}).to_string()],
                        0,
                    )
                }
                Some(why) => {
                    eprintln!("{why}");
                    (vec![], 2)
                }
            }
        }
        guard::Verdict::Refuse(refusal) => {
            eprintln!("{refusal}");
            (vec![], 2)
        }
        guard::Verdict::RefuseAsJson(refusal) => (vec![guard::deny_as_json(&refusal)], 0),
    };
    Ok(Outcome { lines, code })
}

// The global secrets that the project may use: the person's own list on
// the ag server, and a list that the project file still holds until
// `ag migrate` moves it.
pub fn globals(project: &Project) -> Result<Vec<String>> {
    let mut names = crate::vault_cmd::allowed_globals(&project.name)?;
    for name in project.listed_globals() {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Ok(names)
}

pub fn allow_line(changed: bool, done: &str) -> String {
    if changed {
        format!("{done}. The list is yours, on the ag server: each of your machines uses it")
    } else {
        format!("{done} already: nothing changed")
    }
}

// What a disallow says. A list in the project file still grants the name:
// say so, and do not report that access ended.
pub fn disallowed(project: &Project, name: &str, changed: bool) -> Outcome {
    if project.listed_globals().iter().any(|n| n == name) {
        let mut lines = Vec::new();
        if changed {
            lines.push(format!(
                "{name} is off your list of {} on the ag server",
                project.name
            ));
        }
        lines.push(format!(
            "{} still uses {name}: {} lists it in [secrets] global. Remove it there",
            project.name,
            project.file.display()
        ));
        return Outcome { lines, code: 1 };
    }
    vec![allow_line(
        changed,
        &format!("{} no longer uses {name}", project.name),
    )]
    .into()
}

pub fn read_value(name: &str) -> Result<Vec<u8>> {
    let bytes = if std::io::stdin().is_terminal() {
        rpassword::prompt_password(format!("value for {name}: "))?.into_bytes()
    } else {
        let mut bytes = Vec::new();
        std::io::stdin().read_to_end(&mut bytes)?;
        bytes
    };
    normalize_value(bytes)
}

fn normalize_value(mut bytes: Vec<u8>) -> Result<Vec<u8>> {
    if bytes.ends_with(b"\n") {
        bytes.pop();
        if bytes.ends_with(b"\r") {
            bytes.pop();
        }
    }
    if bytes.is_empty() {
        return Err(Error::new("no value on stdin"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::normalize_value;

    #[test]
    fn normalize_value_strips_single_lf_or_crlf_and_rejects_empty() {
        assert!(normalize_value(Vec::new()).is_err());
        assert!(normalize_value(b"\n".to_vec()).is_err());
        assert!(normalize_value(b"\r\n".to_vec()).is_err());
        assert_eq!(normalize_value(b"secret\n".to_vec()).unwrap(), b"secret");
        assert_eq!(normalize_value(b"secret\r\n".to_vec()).unwrap(), b"secret");
        assert_eq!(normalize_value(b"a\nb\n".to_vec()).unwrap(), b"a\nb");
    }
}
