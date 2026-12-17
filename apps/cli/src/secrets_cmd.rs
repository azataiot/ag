use ag_core::secrets::crypto::Payload;
use ag_core::secrets::expiry::ExpiryInput;
use ag_core::secrets::store::{self, Layer};
use ag_core::secrets::{dotenv, guard, keys, run};
use ag_core::{Error, Home, Project, Result, sync};
use clap::{Args, Subcommand};
use std::io::{IsTerminal, Read};
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum KeyAction {
    /// Create this machine's key and signing key, and add them to the vault.
    /// On macOS the key goes into the keychain, and a key file moves there
    Init,
    /// Create the offline recovery key and store it in the macOS keychain
    Recovery,
    /// Trust the vault commits of a machine that joined
    Approve {
        machine: String,
        /// Expected SHA256 fingerprint of the machine's signing key
        #[arg(long)]
        fingerprint: Option<String>,
    },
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
// It is stored in UTC, and needs the vault on the ag server.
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

const EXPIRY_NEEDS_SERVER: &str =
    "an expiry needs the vault on the ag server: run `ag migrate --vault` first";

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
        /// Compare with the store and write nothing
        #[arg(long)]
        check: bool,
    },
    /// Let this project use a global secret. The list lives in the store, or on the ag server once the vault is there, never in the repo
    Allow { name: String },
    /// Stop this project from using a global secret
    Disallow { name: String },
    /// Re-encrypt every secret to the current recipients
    Rotate,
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

pub fn key(home: &Home, action: KeyAction) -> Result<Outcome> {
    Ok(match action {
        KeyAction::Init => keys::init(home, &home.settings()?.machine)?,
        KeyAction::Recovery => keys::recovery(home)?,
        KeyAction::Approve {
            machine,
            fingerprint,
        } => {
            let line = match fingerprint {
                Some(fp) => keys::approve(home, &machine, &fp)?,
                None => approve_interactive(home, &machine)?,
            };
            vec![line]
        }
    }
    .into())
}

fn approve_interactive(home: &Home, machine: &str) -> Result<String> {
    let pending = keys::pending_signer(home, machine)?;
    if !std::io::stdin().is_terminal() {
        return Err(Error::new(format!(
            "remote signer for {machine} has fingerprint {}. Verify it on {machine} (`ag key init`), then run `ag key approve {machine} --fingerprint {}`",
            pending.fingerprint, pending.fingerprint
        )));
    }
    use std::io::Write;
    eprint!(
        "remote signer for {machine} has fingerprint {}.\nApprove this machine? [y/N]: ",
        pending.fingerprint
    );
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    let yes = matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes");
    if !yes {
        return Err(Error::new(format!("{machine} was not approved")));
    }
    keys::approve(home, machine, &pending.fingerprint)
}

pub fn secrets(home: &Home, cwd: &std::path::Path, action: SecretsAction) -> Result<Outcome> {
    // Once `ag migrate --vault` moved them, secrets live on the ag server,
    // and so do the lists of the global secrets each project may use.
    if crate::vault_cmd::on_server() {
        return crate::vault_cmd::secrets(home, cwd, action);
    }
    let machine = || home.settings().map(|s| s.machine);
    Ok(match action {
        SecretsAction::Set {
            name,
            target,
            file,
            until,
        } => {
            if !until.input(false).is_empty() {
                return Err(Error::new(EXPIRY_NEEDS_SERVER));
            }
            let layer = layer(cwd, &target)?;
            let payload = match file {
                Some(path) => Payload::file(
                    path.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .ok_or_else(|| Error::new("--file needs a file path"))?,
                    std::fs::read(&path)?,
                ),
                None => Payload::value(read_value(&name)?),
            };
            let mut lines = vec![store::set(home, &layer, &name, &payload, &machine()?)?];
            lines.extend(sync::send_secrets(home, &[layer.dir(home).join(&name)]));
            lines.into()
        }
        SecretsAction::List { pattern } => {
            let project = Project::find(cwd).ok();
            let allowed = match &project {
                Some(p) => globals(home, p)?,
                None => Vec::new(),
            };
            let name = project.map(|p| p.name);
            store::list(home, name.as_deref(), pattern.as_deref(), &allowed)?.into()
        }
        SecretsAction::Allow { name } => {
            let project = Project::find(cwd)?;
            if !store::global_is_set(home, &name)? {
                return Err(Error::new(format!(
                    "{name} is not set in the global layer: set it first with `ag secrets set --global {name}`"
                )));
            }
            let changed =
                home.change_allowed_globals(&project.name, std::slice::from_ref(&name), &[])?;
            vec![allow_line(
                changed,
                &format!("{} may use {name}", project.name),
                List::Store,
            )]
            .into()
        }
        SecretsAction::Disallow { name } => {
            let project = Project::find(cwd)?;
            store::check_name(&name)?;
            let changed =
                home.change_allowed_globals(&project.name, &[], std::slice::from_ref(&name))?;
            disallowed(&project, &name, changed, List::Store)
        }
        SecretsAction::Run {
            env,
            explain,
            keep_existing,
            command,
        } => {
            let project = Project::find(cwd)?;
            let globals = globals(home, &project)?;
            if let Some(notice) = project.allow_list_notice() {
                eprintln!("note: {notice}");
            }
            if explain {
                run::explain(home, &project.name, env.as_deref(), &globals, keep_existing)?.into()
            } else {
                crate::approvals_cmd::secrets_gate(&project, env.as_deref(), &command, false)?;
                let code = run::run(
                    home,
                    &project.name,
                    env.as_deref(),
                    &globals,
                    keep_existing,
                    &command,
                )?;
                Outcome {
                    lines: vec![],
                    code,
                }
            }
        }
        SecretsAction::History { name, target } => {
            store::history(home, &layer(cwd, &target)?, &name)?.into()
        }
        SecretsAction::Use {
            name,
            version,
            target,
        } => {
            let layer = layer(cwd, &target)?;
            let mut lines = vec![store::pin(home, &layer, &name, &version)?];
            lines.extend(sync::send_secrets(home, &[layer.dir(home).join(&name)]));
            lines.into()
        }
        SecretsAction::Delete { name, target } => {
            let layer = layer(cwd, &target)?;
            let mut lines = vec![store::delete(home, &layer, &name, &machine()?)?];
            lines.extend(sync::send_secrets(home, &[layer.dir(home).join(&name)]));
            lines.into()
        }
        SecretsAction::Import {
            file,
            target,
            check,
        } => {
            let layer = layer(cwd, &target)?;
            let text = std::fs::read_to_string(&file)
                .map_err(|e| Error::new(format!("cannot read {}: {e}", file.display())))?;
            let entries = dotenv::parse(&text)?;
            let imported = store::import(home, &layer, &entries, &machine()?, check)?;
            let mut lines = imported.lines;
            // Only the secrets that this import wrote go out now.
            if !imported.changed.is_empty() {
                let dir = layer.dir(home);
                let paths: Vec<_> = imported.changed.iter().map(|n| dir.join(n)).collect();
                lines.extend(sync::send_secrets(home, &paths));
            }
            Outcome {
                lines,
                code: if imported.ok { 0 } else { 1 },
            }
        }
        SecretsAction::Expiry { .. } => return Err(Error::new(EXPIRY_NEEDS_SERVER)),
        SecretsAction::Rotate => store::rotate(home)?.into(),
    })
}

pub fn guard() -> Result<Outcome> {
    use std::io::Read;
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    let cwd = std::env::current_dir()?;
    let (lines, code) = match guard::decide(&input, &cwd)? {
        guard::Verdict::Pass => match crate::approvals_cmd::gate(&input, &cwd) {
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
        },
        guard::Verdict::Refuse => {
            eprintln!("{}", guard::MESSAGE);
            (vec![], 2)
        }
        guard::Verdict::RefuseAsJson => (vec![guard::deny_as_json()], 0),
    };
    Ok(Outcome { lines, code })
}

fn layer(cwd: &std::path::Path, target: &Target) -> Result<Layer> {
    if target.global {
        return Ok(Layer::Global);
    }
    Layer::project(&Project::find(cwd)?.name, target.env.as_deref())
}

// The global secrets that the project may use: the list in the store, or
// the person's own list on the ag server once the vault is there, and a list
// that the project file still holds until `ag migrate` moves it.
pub fn globals(home: &Home, project: &Project) -> Result<Vec<String>> {
    let mut names = if crate::vault_cmd::on_server() {
        crate::vault_cmd::allowed_globals(&project.name)?
    } else {
        home.allowed_globals(&project.name)?
    };
    for name in project.listed_globals() {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Ok(names)
}

// Where a project's list of global secrets lives.
#[derive(Clone, Copy)]
pub enum List {
    Store,
    Server,
}

pub fn allow_line(changed: bool, done: &str, list: List) -> String {
    match (changed, list) {
        (false, _) => format!("{done} already: nothing changed"),
        (true, List::Store) => {
            format!("{done}. The list is in the store: `ag sync` sends it to the other machines")
        }
        (true, List::Server) => {
            format!("{done}. The list is yours, on the ag server: each of your machines uses it")
        }
    }
}

// What a disallow says. A list in the project file still grants the name:
// say so, and do not report that access ended.
pub fn disallowed(project: &Project, name: &str, changed: bool, list: List) -> Outcome {
    if project.listed_globals().iter().any(|n| n == name) {
        let mut lines = Vec::new();
        if changed {
            lines.push(match list {
                List::Store => format!("{name} is off the store list of {}", project.name),
                List::Server => format!(
                    "{name} is off your list of {} on the ag server",
                    project.name
                ),
            });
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
        list,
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
