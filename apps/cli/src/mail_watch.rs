// `ag mail watch`: hold the server's notification feed open and show each
// notice on this machine's desktop, with a sound, so a person hears of mail
// that names them and of questions that wait on them without watching a
// page. On macOS it uses terminal-notifier when it is installed, which can
// open the notice's page on a click, and AppleScript otherwise. On Linux it
// uses notify-send. `AG_NOTIFY_COMMAND` names a program of one's own to run
// instead, with the title, the text and the page's address as its
// arguments. Where none of these works, the notice is printed with a bell.

use ag_core::remote::Remote;
use ag_core::server::db::{MailNotify, Notice, NotifyChange, NotifyPrefs};
use ag_core::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub(crate) const COMMAND_ENV: &str = "AG_NOTIFY_COMMAND";
// How long one read of the feed waits on the server.
const SERVER_WAIT: u64 = ag_core::remote::LONG_POLL;
// How long to wait before reading again after the server could not be
// reached, at first and at most.
const RETRY_FIRST: Duration = Duration::from_secs(5);
const RETRY_MOST: Duration = Duration::from_secs(120);
const LAUNCHD_LABEL: &str = "ag.mail-watch";

pub(crate) struct Watch {
    pub(crate) sound: String,
    // Print each notice only, with no desktop notification.
    pub(crate) print_only: bool,
    // Stop after this long; for scripts and tests.
    pub(crate) stop_after: Option<Duration>,
}

pub(crate) fn run(remote: &Remote, watch: &Watch) -> Result<Vec<String>> {
    let started = remote.notices(None, 0)?;
    let mut cursor = started.cursor;
    let way = if watch.print_only {
        Way::Print
    } else {
        Way::find()
    };
    println!(
        "Watching {} for {}; notices go to {}. Ctrl-C stops.",
        remote.url,
        describe(started.prefs),
        way.name()
    );
    let until = watch.stop_after.map(|d| Instant::now() + d);
    let mut retry = RETRY_FIRST;
    let mut down = false;
    loop {
        let wait = match until {
            Some(until) => {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Ok(Vec::new());
                }
                left.as_secs().clamp(1, SERVER_WAIT)
            }
            None => SERVER_WAIT,
        };
        match remote.notices(Some(&cursor), wait) {
            Ok(found) => {
                if down {
                    println!("The server answers again.");
                    down = false;
                }
                retry = RETRY_FIRST;
                cursor = found.cursor;
                for notice in &found.notices {
                    let url = format!("{}{}", remote.url, notice.path);
                    println!("{}: {} ({url})", notice.title, notice.body);
                    if let Err(e) = way.show(notice, &url, &watch.sound) {
                        eprintln!("ag: cannot show a notification: {e}");
                    }
                }
            }
            // A token the server no longer takes, or a person who may not
            // read this, will not change by waiting.
            Err(e) if matches!(e.kind(), ErrorKind::Permission | ErrorKind::Invalid) => {
                return Err(e);
            }
            Err(e) => {
                if !down {
                    eprintln!("ag: {e}; trying again");
                    down = true;
                }
                std::thread::sleep(retry);
                retry = (retry * 2).min(RETRY_MOST);
            }
        }
    }
}

pub(crate) fn settings(
    remote: &Remote,
    mail: Option<String>,
    approvals: Option<String>,
) -> Result<Vec<String>> {
    let change = NotifyChange {
        mail: mail.as_deref().map(MailNotify::parse).transpose()?,
        approvals: approvals.as_deref().map(on_off).transpose()?,
    };
    let prefs = if change == NotifyChange::default() {
        remote.notify_settings()?
    } else {
        remote.set_notify_settings(&change)?
    };
    Ok(vec![
        format!("mail: {}", prefs.mail.as_str()),
        format!("approvals: {}", if prefs.approvals { "on" } else { "off" }),
    ])
}

fn on_off(text: &str) -> Result<bool> {
    match text {
        "on" | "yes" | "true" => Ok(true),
        "off" | "no" | "false" => Ok(false),
        other => Err(Error::invalid(format!(
            "{other:?} is not on or off: say whether questions that wait on you notify you"
        ))),
    }
}

fn describe(prefs: NotifyPrefs) -> String {
    let mail = match prefs.mail {
        MailNotify::Addressed => Some("mail to you"),
        MailNotify::All => Some("all mail that reaches you"),
        MailNotify::Off => None,
    };
    let approvals = prefs.approvals.then_some("questions that wait on you");
    match (mail, approvals) {
        (Some(m), Some(a)) => format!("{m} and {a}"),
        (Some(m), None) => m.to_string(),
        (None, Some(a)) => a.to_string(),
        (None, None) => {
            "nothing (both are off: turn them on with `ag mail notify` or the web console)"
                .to_string()
        }
    }
}

// How a notice reaches the desktop.
enum Way {
    Own(String),
    TerminalNotifier(PathBuf),
    AppleScript,
    NotifySend(PathBuf),
    Print,
}

impl Way {
    fn find() -> Way {
        if let Ok(command) = std::env::var(COMMAND_ENV)
            && !command.trim().is_empty()
        {
            return Way::Own(command);
        }
        if cfg!(target_os = "macos") {
            return match on_path("terminal-notifier") {
                Some(path) => Way::TerminalNotifier(path),
                None => Way::AppleScript,
            };
        }
        match on_path("notify-send") {
            Some(path) => Way::NotifySend(path),
            None => Way::Print,
        }
    }

    fn name(&self) -> String {
        match self {
            Way::Own(command) => format!("{command} ({COMMAND_ENV})"),
            Way::TerminalNotifier(_) => "terminal-notifier".into(),
            Way::AppleScript => "macOS notifications".into(),
            Way::NotifySend(_) => "notify-send".into(),
            Way::Print => "this terminal".into(),
        }
    }

    fn show(&self, notice: &Notice, url: &str, sound: &str) -> Result<()> {
        let quiet = sound.is_empty() || sound.eq_ignore_ascii_case("none");
        let mut command = match self {
            Way::Own(program) => {
                let mut c = Command::new(program);
                c.args([&notice.title, &notice.body, url]);
                c
            }
            Way::TerminalNotifier(path) => {
                let mut c = Command::new(path);
                c.args(["-title", "ag", "-subtitle", &notice.title])
                    .args(["-message", &notice.body, "-open", url])
                    .args(["-group", &format!("ag-{}-{}", notice.kind, notice.id)]);
                if !quiet {
                    c.args(["-sound", sound]);
                }
                c
            }
            // The texts go in as arguments, so nothing in them is read as
            // AppleScript.
            Way::AppleScript => {
                let mut c = Command::new("osascript");
                let script = if quiet {
                    "display notification (item 2 of argv) with title \"ag\" subtitle (item 1 of argv)"
                } else {
                    "display notification (item 2 of argv) with title \"ag\" subtitle (item 1 of argv) sound name (item 3 of argv)"
                };
                c.args(["-e", "on run argv", "-e", script, "-e", "end run"])
                    .args([&notice.title, &notice.body, sound]);
                c
            }
            Way::NotifySend(path) => {
                let mut c = Command::new(path);
                c.args(["--app-name", "ag", &notice.title, &notice.body]);
                c
            }
            Way::Print => {
                if !quiet {
                    print!("\x07");
                }
                return Ok(());
            }
        };
        let status = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| Error::new(format!("cannot run {}: {e}", self.name())))?;
        if status.status.success() {
            Ok(())
        } else {
            Err(Error::new(format!(
                "{} failed: {}",
                self.name(),
                String::from_utf8_lossy(&status.stderr).trim()
            )))
        }
    }
}

fn on_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .chain(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from))
        .map(|dir| dir.join(program))
        .find(|candidate| is_program(candidate))
}

fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

// A launchd agent that starts the watch at login and again if it stops.
// Saved as ~/Library/LaunchAgents/ag.mail-watch.plist and loaded with
// `launchctl bootstrap gui/$(id -u) <file>`.
pub(crate) fn launchd_plist(sound: &str) -> Result<String> {
    let exe = std::env::current_exe()
        .map_err(|e| Error::new(format!("cannot find this ag's own path: {e}")))?;
    let home = std::env::var("HOME").unwrap_or_default();
    let mut env = vec![
        ("HOME".to_string(), home.clone()),
        (
            "PATH".to_string(),
            "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin".to_string(),
        ),
    ];
    for name in [ag_core::remote::URL_ENV, COMMAND_ENV] {
        if let Ok(value) = std::env::var(name)
            && !value.is_empty()
        {
            env.push((name.to_string(), value));
        }
    }
    let env: String = env
        .iter()
        .map(|(k, v)| {
            format!(
                "\t\t<key>{}</key>\n\t\t<string>{}</string>\n",
                xml(k),
                xml(v)
            )
        })
        .collect();
    let log = format!("{home}/Library/Logs/ag-mail-watch.log");
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LAUNCHD_LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{}</string>
		<string>mail</string>
		<string>watch</string>
		<string>--sound</string>
		<string>{}</string>
	</array>
	<key>EnvironmentVariables</key>
	<dict>
{env}	</dict>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<true/>
	<key>ThrottleInterval</key>
	<integer>30</integer>
	<key>ProcessType</key>
	<string>Interactive</string>
	<key>StandardOutPath</key>
	<string>{}</string>
	<key>StandardErrorPath</key>
	<string>{}</string>
</dict>
</plist>
"#,
        xml(&exe.display().to_string()),
        xml(sound),
        xml(&log),
        xml(&log),
    ))
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launchd_agent_runs_this_ag_with_its_sound() {
        let plist = launchd_plist("Glass & Co").unwrap();
        assert!(plist.contains("<string>ag.mail-watch</string>"));
        assert!(plist.contains("<string>watch</string>"));
        assert!(plist.contains("<string>Glass &amp; Co</string>"));
        assert!(plist.contains("<key>KeepAlive</key>"));
    }

    #[test]
    fn settings_say_what_is_watched() {
        assert_eq!(
            describe(NotifyPrefs::default()),
            "mail to you and questions that wait on you"
        );
        assert!(on_off("maybe").is_err());
        assert!(on_off("on").unwrap());
    }
}
