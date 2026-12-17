// `ag runner`, `ag run` and `ag runs`: agents that the ag server starts.
//
// A runner works on one machine as one person. It tells the server which
// harnesses and projects it can run, waits for a run asked for it, makes a
// worktree of the project's repo on a branch of its own, and starts the
// harness there with the run's agent session token. It sends the output as
// it comes, stops the harness when someone asks, and says how it ended.

use crate::secrets_cmd::Outcome;
use ag_core::remote::{self, Remote};
use ag_core::server::db::{Claimed, MAX_CHUNK, NewRun, NewRunner, Run, RunEnd, RunState, RunWake};
use ag_core::{Error, Project, Result};
use clap::Subcommand;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CONFIG: &str = "runner.toml";
// The runner's own folder in the client folder: worktrees and run files.
const FOLDER: &str = "runner";
// A runner adds this token to the browser pool's address.
pub const BROWSER_TOKEN_ENV: &str = "AG_BROWSER_TOKEN";
// What a run's harness finds in its environment.
const RUN_ENV: &str = "AG_RUN";
const TASK_ENV: &str = "AG_TASK";
const BROWSER_ENV: &str = "AG_BROWSER_ENDPOINT";
// The agent variables of the shell that started the runner, which the
// harness must not take for its own.
const AGENT_VARS: [&str; 7] = [
    ag_core::agent::OVERRIDE,
    ag_core::agent::LEGACY_OVERRIDE,
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDECODE",
    "CODEX_THREAD_ID",
    "GROK_SESSION_ID",
    "ANTIGRAVITY_CONVERSATION_ID",
];
const PUSH_EVERY: Duration = Duration::from_millis(1000);

#[derive(Subcommand)]
pub enum RunnerAction {
    /// Do runs on this machine: wait for runs asked for you, run each harness in a worktree of its own
    Start {
        /// The runner's name, the machine's name on the server (default: this machine's `ag remote` name)
        #[arg(long)]
        name: Option<String>,
        /// A project's repo on this machine, as PROJECT=PATH. Repeat for more; runner.toml adds others
        #[arg(long = "repo", value_name = "PROJECT=PATH")]
        repos: Vec<String>,
        /// A harness this runner starts, such as claude or codex (default: those found on PATH)
        #[arg(long = "harness")]
        harnesses: Vec<String>,
        /// How many runs at once
        #[arg(long, default_value_t = 1)]
        slots: i64,
        /// Do one run, or none if none comes, and stop
        #[arg(long)]
        once: bool,
        /// How long each look for a run waits on the server, in seconds
        #[arg(long, default_value_t = 20)]
        wait: u64,
    },
    /// The runners of the server, and when each was last seen
    List,
}

#[derive(Subcommand)]
pub enum RunsAction {
    /// The runs that go on, or with --state those that ended too
    List {
        /// active (queued and running, the default), queued, running, done, failed, stopped or all
        #[arg(long, default_value = "active")]
        state: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// One run: who asked, where it runs, how it ended
    Show { id: i64 },
    /// A run's output; --follow waits for more until it ends
    Log {
        id: i64,
        #[arg(long)]
        follow: bool,
    },
    /// Stop a run: a queued one at once, a running one when its runner hears
    Stop { id: i64 },
}

// runner.toml in the client folder.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    // Each project's repo on this machine.
    #[serde(default)]
    pub repos: BTreeMap<String, PathBuf>,
    // The command of each harness, with {prompt}, {mcp_config}, {run} and
    // {task} in its words.
    #[serde(default)]
    pub harness: BTreeMap<String, HarnessConfig>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessConfig {
    pub command: Vec<String>,
    // How it resumes a closed session for mail, with {resume} and
    // {prompt} in its words.
    #[serde(default)]
    pub resume: Option<Vec<String>>,
}

fn server() -> Result<Remote> {
    Remote::configured()?.ok_or_else(|| {
        Error::invalid("runs live on an ag server: set one with `ag remote set <url>`")
    })
}

pub fn read_config(dir: &Path) -> Result<Config> {
    let path = dir.join(CONFIG);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            toml::from_str(&text).map_err(|e| Error::invalid(format!("{}: {e}", path.display())))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(Error::io(&path, e)),
    }
}

// The command a harness runs with, before its words are filled in. A run
// with a browser pool hands Claude Code a config for Playwright MCP.
fn command_of(config: &Config, harness: &str) -> Option<Vec<String>> {
    if let Some(found) = config.harness.get(harness) {
        return Some(found.command.clone());
    }
    let words: &[&str] = match harness {
        "claude" => &[
            "claude",
            "-p",
            "{prompt}",
            "--permission-mode",
            "acceptEdits",
            "--mcp-config",
            "{mcp_config}",
        ],
        "codex" => &["codex", "exec", "--full-auto", "{prompt}"],
        // Not a harness: Rex types a nudge into an agent's live pane.
        "rex" => &["rex", "send", "--submit", "-b", "{block}", "{prompt}"],
        _ => return None,
    };
    Some(words.iter().map(|w| w.to_string()).collect())
}

// The command that resumes a closed session of a harness, for mail that
// wakes its agent.
fn resume_of(config: &Config, harness: &str) -> Option<Vec<String>> {
    if let Some(found) = config.harness.get(harness) {
        return found.resume.clone();
    }
    let words: &[&str] = match harness {
        "claude" => &[
            "claude",
            "--resume",
            "{resume}",
            "-p",
            "{prompt}",
            "--permission-mode",
            "acceptEdits",
        ],
        "codex" => &["codex", "exec", "resume", "{resume}", "{prompt}"],
        _ => return None,
    };
    Some(words.iter().map(|w| w.to_string()).collect())
}

// Puts a wake's session and Rex block in a command's words, before the
// prompt goes in.
fn with_wake(words: &[String], wake: &RunWake) -> Vec<String> {
    words
        .iter()
        .map(|w| {
            w.replace("{resume}", wake.resume.as_deref().unwrap_or_default())
                .replace("{block}", wake.rex_block.as_deref().unwrap_or_default())
        })
        .collect()
}

// Fills in a command's words. With no browser there is no MCP config, so
// a word that names it goes, with the flag before it.
fn fill(
    words: &[String],
    prompt: &str,
    mcp_config: Option<&Path>,
    run: i64,
    task: Option<i64>,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in words {
        if word.contains("{mcp_config}") {
            let Some(config) = mcp_config else {
                if out.last().is_some_and(|w| w.starts_with('-')) {
                    out.pop();
                }
                continue;
            };
            out.push(word.replace("{mcp_config}", &config.display().to_string()));
            continue;
        }
        out.push(
            word.replace("{run}", &run.to_string())
                .replace("{task}", &task.map(|t| t.to_string()).unwrap_or_default())
                .replace("{prompt}", prompt),
        );
    }
    out
}

fn on_path(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

// The browser pool's address with this runner's token, if it has one.
fn browser_address(endpoint: &str, token: Option<&str>) -> String {
    match token.filter(|t| !t.is_empty()) {
        Some(token) => {
            let token: String = url::form_urlencoded::byte_serialize(token.as_bytes()).collect();
            format!("{endpoint}?token={token}")
        }
        None => endpoint.to_string(),
    }
}

fn mcp_config(address: &str) -> String {
    serde_json::json!({
        "mcpServers": {
            "browser": {
                "command": "npx",
                "args": ["@playwright/mcp@latest", "--cdp-endpoint", address],
            }
        }
    })
    .to_string()
}

fn write_private(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| Error::io(path, e))?;
    file.write_all(text.as_bytes())
        .map_err(|e| Error::io(path, e))
}

fn repos(cwd: &Path, named: &[String], config: &Config) -> Result<BTreeMap<String, PathBuf>> {
    let mut repos: BTreeMap<String, PathBuf> = config
        .repos
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for pair in named {
        let (project, path) = pair
            .split_once('=')
            .ok_or_else(|| Error::invalid(format!("{pair:?} is not PROJECT=PATH")))?;
        repos.insert(project.to_string(), PathBuf::from(path));
    }
    if repos.is_empty()
        && let Some(project) = Project::find_optional(cwd)?
    {
        let top = ag_core::git::run(cwd, &["rev-parse", "--show-toplevel"])?;
        repos.insert(project.name, PathBuf::from(top.trim()));
    }
    let mut checked = BTreeMap::new();
    for (project, path) in repos {
        ag_core::docs::check_part(&project)?;
        let path = std::path::absolute(&path).map_err(|e| Error::io(&path, e))?;
        if !path.join(".git").exists() {
            return Err(Error::invalid(format!(
                "{} is not a git repo, for the project {project}",
                path.display()
            )));
        }
        checked.insert(project, path);
    }
    if checked.is_empty() {
        return Err(Error::invalid(
            "the runner knows no repo: start it in a project, or name one with --repo PROJECT=PATH",
        ));
    }
    Ok(checked)
}

struct Runner {
    remote: Remote,
    name: String,
    folder: PathBuf,
    config: Config,
    repos: BTreeMap<String, PathBuf>,
    browser_token: Option<String>,
}

pub fn runner(cwd: &Path, action: RunnerAction) -> Result<Vec<String>> {
    let remote = server()?;
    match action {
        RunnerAction::List => {
            let runners = remote.runners()?;
            if runners.is_empty() {
                return Ok(vec![
                    "no runners yet: start one with `ag runner start`".into(),
                ]);
            }
            Ok(runners
                .iter()
                .map(|r| {
                    format!(
                        "{}\t{}\t{}\t{}\tseen {}",
                        r.name,
                        r.person,
                        r.harnesses.join(","),
                        r.projects.join(","),
                        ag_core::server::utc(r.last_seen_at)
                    )
                })
                .collect())
        }
        RunnerAction::Start {
            name,
            repos: named,
            harnesses,
            slots,
            once,
            wait,
        } => {
            let dir = remote::dir()?;
            let config = read_config(&dir)?;
            let name = name.unwrap_or_else(|| remote.machine.clone());
            if name == "unknown" {
                return Err(Error::invalid(
                    "name this runner with --name, or set this machine's name with `ag remote set`",
                ));
            }
            let repos = repos(cwd, &named, &config)?;
            let harnesses: Vec<String> = if harnesses.is_empty() {
                ["claude", "codex", "rex"]
                    .iter()
                    .map(|h| h.to_string())
                    .chain(config.harness.keys().cloned())
                    .filter(|h| {
                        command_of(&config, h)
                            .is_some_and(|c| c.first().is_some_and(|p| on_path(p)))
                    })
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect()
            } else {
                harnesses
            };
            if harnesses.is_empty() {
                return Err(Error::invalid(
                    "no harness to run: none of claude, codex and rex is on PATH; name one with --harness",
                ));
            }
            for harness in &harnesses {
                if command_of(&config, harness).is_none() {
                    return Err(Error::invalid(format!(
                        "ag knows no command for {harness}: give one in {} under [harness.{harness}]",
                        dir.join(CONFIG).display()
                    )));
                }
            }
            let registered = remote.register_runner(&NewRunner {
                name: name.clone(),
                harnesses: harnesses.clone(),
                projects: repos.keys().cloned().collect(),
                slots: Some(slots),
            })?;
            println!(
                "runner {} of {} runs {} for {}",
                registered.name,
                registered.person,
                registered.harnesses.join(", "),
                registered.projects.join(", ")
            );
            let runner = Arc::new(Runner {
                remote,
                name,
                folder: dir.join(FOLDER),
                config,
                repos,
                browser_token: std::env::var(BROWSER_TOKEN_ENV).ok(),
            });
            serve(runner, slots, once, wait)?;
            Ok(Vec::new())
        }
    }
}

fn serve(runner: Arc<Runner>, slots: i64, once: bool, wait: u64) -> Result<()> {
    if once {
        match runner.remote.claim_run(&runner.name, wait)? {
            Some(claimed) => runner.work(claimed),
            None => println!("no run came"),
        }
        return Ok(());
    }
    let mut working: Vec<std::thread::JoinHandle<()>> = Vec::new();
    loop {
        working.retain(|h| !h.is_finished());
        if working.len() as i64 >= slots {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        let claimed = match runner.remote.claim_run(&runner.name, wait) {
            Ok(claimed) => claimed,
            Err(e) => {
                eprintln!("ag runner: {e}");
                std::thread::sleep(Duration::from_secs(5));
                continue;
            }
        };
        if let Some(claimed) = claimed {
            let runner = runner.clone();
            working.push(std::thread::spawn(move || runner.work(claimed)));
        }
    }
}

// Output that waits to go to the server, and whether the harness ended.
#[derive(Default)]
struct Pending {
    bytes: Vec<u8>,
}

impl Pending {
    // The text that is ready: whole characters only, so a character split
    // between two reads goes whole in the next push.
    fn take(&mut self, all: bool) -> String {
        let ready = match std::str::from_utf8(&self.bytes) {
            Ok(_) => self.bytes.len(),
            Err(e) if e.error_len().is_none() && !all => e.valid_up_to(),
            Err(_) => self.bytes.len(),
        };
        let taken: Vec<u8> = self.bytes.drain(..ready).collect();
        String::from_utf8_lossy(&taken).into_owned()
    }
}

impl Runner {
    fn work(&self, claimed: Claimed) {
        let run = &claimed.run;
        println!(
            "run {} in {}: {}",
            run.id,
            run.project,
            first_line(&run.prompt)
        );
        let end = match self.start(&claimed) {
            Ok(end) => end,
            Err(e) => {
                let _ = self.remote.run_output(run.id, format!("ag runner: {e}\n"));
                RunEnd {
                    note: Some(e.to_string()),
                    ..Default::default()
                }
            }
        };
        match self.remote.end_run(run.id, &end) {
            Ok(ended) => println!("run {} {}", ended.id, ended.state.as_str()),
            Err(e) => eprintln!("ag runner: cannot end run {}: {e}", run.id),
        }
    }

    fn start(&self, claimed: &Claimed) -> Result<RunEnd> {
        let run = &claimed.run;
        if let Some(wake) = &run.wake {
            return self.wake(claimed, wake);
        }
        let repo = self.repos.get(&run.project).ok_or_else(|| {
            Error::not_found(format!("this runner has no repo for {}", run.project))
        })?;
        let words = command_of(&self.config, &run.harness).ok_or_else(|| {
            Error::not_found(format!("this runner has no command for {}", run.harness))
        })?;
        let branch = format!("ag/run-{}", run.id);
        let worktree = self
            .folder
            .join("worktrees")
            .join(&run.project)
            .join(format!("run-{}", run.id));
        if worktree.exists() {
            return Err(Error::conflict(format!(
                "{} is there already",
                worktree.display()
            )));
        }
        if let Some(parent) = worktree.parent() {
            std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
        }
        ag_core::worktree::add(
            repo,
            &worktree,
            ag_core::worktree::Branch::New(&branch),
            Some("HEAD"),
        )
        .map_err(|e| Error::new(format!("cannot make the worktree: {e}")))?;
        let mut end = RunEnd {
            branch: Some(branch),
            worktree: Some(worktree.display().to_string()),
            ..Default::default()
        };
        let files = self.folder.join("runs").join(format!("run-{}", run.id));
        let address = claimed
            .browser
            .as_deref()
            .map(|e| browser_address(e, self.browser_token.as_deref()));
        let mcp = match &address {
            Some(address) => {
                std::fs::create_dir_all(&files).map_err(|e| Error::io(&files, e))?;
                let path = files.join("mcp.json");
                write_private(&path, &mcp_config(address))?;
                Some(path)
            }
            None => None,
        };
        let words = fill(&words, &run.prompt, mcp.as_deref(), run.id, run.task);
        let result = self.harness(run, &words, &worktree, &claimed.token, address.as_deref());
        let _ = std::fs::remove_dir_all(&files);
        end.exit_code = result?;
        Ok(end)
    }

    // Mail wakes an agent: the harness resumes its closed session in the
    // folder it worked in, or Rex types the prompt into its idle pane.
    // Neither makes a worktree or a branch.
    fn wake(&self, claimed: &Claimed, wake: &RunWake) -> Result<RunEnd> {
        let run = &claimed.run;
        let (words, folder) = if wake.kind == "nudge" {
            let words = command_of(&self.config, "rex")
                .ok_or_else(|| Error::not_found("this runner has no command for rex"))?;
            std::fs::create_dir_all(&self.folder).map_err(|e| Error::io(&self.folder, e))?;
            (words, self.folder.clone())
        } else {
            let words = resume_of(&self.config, &run.harness).ok_or_else(|| {
                Error::not_found(format!(
                    "this runner cannot resume a session of {}: give a resume command under [harness.{}]",
                    run.harness, run.harness
                ))
            })?;
            let folder = wake
                .folder
                .as_deref()
                .map(PathBuf::from)
                .filter(|f| f.is_dir())
                .or_else(|| self.repos.get(&run.project).cloned())
                .ok_or_else(|| {
                    Error::not_found(format!(
                        "no folder to resume @{} in: its session's folder is not here, and this runner has no repo for {}",
                        wake.agent, run.project
                    ))
                })?;
            (words, folder)
        };
        let words = fill(
            &with_wake(&words, wake),
            &run.prompt,
            None,
            run.id,
            run.task,
        );
        let exit_code = self.harness(run, &words, &folder, &claimed.token, None)?;
        Ok(RunEnd {
            exit_code,
            note: Some(format!("woke @{} for message {}", wake.agent, wake.mail)),
            ..Default::default()
        })
    }

    // Runs the harness to its end and returns its exit code; a harness that
    // a signal ended answers 128 and the signal's number.
    fn harness(
        &self,
        run: &Run,
        words: &[String],
        worktree: &Path,
        token: &str,
        browser: Option<&str>,
    ) -> Result<Option<i64>> {
        let (program, args) = words
            .split_first()
            .ok_or_else(|| Error::invalid(format!("the command of {} is empty", run.harness)))?;
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(worktree)
            .env(remote::URL_ENV, &self.remote.url)
            .env(remote::TOKEN_ENV, token)
            .env(RUN_ENV, run.id.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for var in AGENT_VARS {
            command.env_remove(var);
        }
        command.env_remove(TASK_ENV).env_remove(BROWSER_ENV);
        if let Some(task) = run.task {
            command.env(TASK_ENV, task.to_string());
        }
        if let Some(browser) = browser {
            command.env(BROWSER_ENV, browser);
        }
        let mut child = command
            .spawn()
            .map_err(|e| Error::new(format!("cannot start {program}: {e}")))?;
        let pending = Arc::new(Mutex::new(Pending::default()));
        let mut readers = Vec::new();
        let streams: [Option<Box<dyn Read + Send>>; 2] = [
            child
                .stdout
                .take()
                .map(|s| Box::new(s) as Box<dyn Read + Send>),
            child
                .stderr
                .take()
                .map(|s| Box::new(s) as Box<dyn Read + Send>),
        ];
        for mut stream in streams.into_iter().flatten() {
            let pending = pending.clone();
            readers.push(std::thread::spawn(move || {
                let mut buf = [0u8; 8192];
                while let Ok(n) = stream.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .bytes
                        .extend_from_slice(&buf[..n]);
                }
            }));
        }
        let mut killed = false;
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|e| Error::new(e.to_string()))? {
                break status;
            }
            std::thread::sleep(PUSH_EVERY);
            let text = pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take(false);
            if self.push(run.id, text) && !killed {
                let _ = child.kill();
                killed = true;
            }
        };
        for reader in readers {
            let _ = reader.join();
        }
        let text = pending.lock().unwrap_or_else(|e| e.into_inner()).take(true);
        self.push(run.id, text);
        use std::os::unix::process::ExitStatusExt;
        Ok(status
            .code()
            .map(i64::from)
            .or_else(|| status.signal().map(|s| 128 + i64::from(s))))
    }

    // Sends output in parts the server takes; says whether to stop.
    fn push(&self, id: i64, text: String) -> bool {
        let mut stop = false;
        let mut rest = text.as_str();
        loop {
            let mut cut = rest.len().min(MAX_CHUNK);
            while !rest.is_char_boundary(cut) {
                cut -= 1;
            }
            let (part, after) = rest.split_at(cut);
            match self.remote.run_output(id, part.to_string()) {
                Ok(asked) => stop |= asked,
                Err(e) => eprintln!("ag runner: cannot send the output of run {id}: {e}"),
            }
            rest = after;
            if rest.is_empty() {
                return stop;
            }
        }
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

// "3  running  demo  claude on dev  Fix the login"
fn line(run: &Run) -> String {
    let place = match (&run.runner, &run.machine) {
        (Some(runner), _) => format!("{} on {runner}", run.harness),
        (None, Some(machine)) => format!("{} for {machine}", run.harness),
        (None, None) => run.harness.clone(),
    };
    format!(
        "{}\t{}\t{}\t{place}\t{}",
        run.id,
        run.state.as_str(),
        run.project,
        first_line(&run.prompt)
    )
}

pub struct Asked {
    pub prompt: Vec<String>,
    pub task: Option<i64>,
    pub project: Option<String>,
    pub harness: Option<String>,
    pub machine: Option<String>,
    pub follow: bool,
}

// `ag run`: ask for a run on one of your runners.
pub fn ask(cwd: &Path, asked: Asked) -> Result<Outcome> {
    let remote = server()?;
    let project = match (asked.project, asked.task) {
        (Some(project), _) => Some(project),
        (None, Some(task)) => Some(crate::tasks_cmd::project_of(&remote, task, None)?),
        (None, None) => crate::tasks_cmd::here(cwd),
    }
    .ok_or_else(|| {
        Error::invalid("name the run's project with --project, or run this in a project")
    })?;
    let prompt = asked.prompt.join(" ");
    let run = remote.start_run(&NewRun {
        project,
        prompt: Some(prompt).filter(|p| !p.trim().is_empty()),
        task: asked.task,
        harness: asked.harness,
        machine: asked.machine,
    })?;
    let mut lines = vec![format!(
        "asked for run {} in {}: {} on {}",
        run.id,
        run.project,
        run.harness,
        run.machine.as_deref().unwrap_or("any runner of yours")
    )];
    if !asked.follow {
        return Ok(lines.into());
    }
    for line in lines.drain(..) {
        println!("{line}");
    }
    follow(&remote, run.id)
}

fn follow(remote: &Remote, id: i64) -> Result<Outcome> {
    use std::io::Write;
    let mut from = 0;
    loop {
        let log = remote.run_log(id, from)?;
        print!("{}", log.text);
        let _ = std::io::stdout().flush();
        from = log.next;
        if log.state.ended() {
            let run = remote.run(id)?;
            let code = if run.state == RunState::Done { 0 } else { 1 };
            return Ok(Outcome {
                lines: vec![ended(&run)],
                code,
            });
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn ended(run: &Run) -> String {
    let mut text = format!("run {} {}", run.id, run.state.as_str());
    if let Some(code) = run.exit_code {
        text.push_str(&format!(", exit {code}"));
    }
    if let Some(branch) = &run.branch {
        text.push_str(&format!(", on the branch {branch}"));
    }
    if let Some(note) = &run.note {
        text.push_str(&format!(": {note}"));
    }
    text
}

// `ag runs`: the runs on the server.
pub fn runs(cwd: &Path, action: Option<RunsAction>) -> Result<Outcome> {
    let remote = server()?;
    let action = action.unwrap_or(RunsAction::List {
        state: "active".into(),
        project: None,
    });
    let lines = match action {
        RunsAction::List { state, project } => {
            let project = project.or_else(|| crate::tasks_cmd::here(cwd));
            let runs = remote.runs(project.as_deref(), &state)?;
            if runs.is_empty() {
                vec!["no runs".to_string()]
            } else {
                runs.iter().map(line).collect()
            }
        }
        RunsAction::Show { id } => {
            let run = remote.run(id)?;
            let mut lines = vec![line(&run), format!("asked by {}", run.asked_by)];
            if let Some(task) = run.task {
                lines.push(format!("for task {task}"));
            }
            if let Some(worktree) = &run.worktree {
                lines.push(format!("in {worktree}"));
            }
            if run.state.ended() {
                lines.push(ended(&run));
            }
            lines.push(String::new());
            lines.extend(run.prompt.lines().map(str::to_string));
            lines
        }
        RunsAction::Log { id, follow: true } => return follow(&remote, id),
        RunsAction::Log { id, follow: false } => {
            let log = remote.run_log(id, 0)?;
            let mut lines = Vec::new();
            if log.from > 0 {
                lines.push(format!("(the first {} bytes are no longer kept)", log.from));
            }
            lines.extend(log.text.lines().map(str::to_string));
            lines
        }
        RunsAction::Stop { id } => {
            let run = remote.stop_run(id)?;
            vec![if run.state.ended() {
                ended(&run)
            } else {
                format!("run {id} stops when its runner hears")
            }]
        }
    };
    Ok(lines.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn a_command_drops_the_mcp_config_with_no_browser() {
        let claude = command_of(&Config::default(), "claude").unwrap();
        assert_eq!(
            fill(&claude, "Fix it", None, 3, None),
            words(&["claude", "-p", "Fix it", "--permission-mode", "acceptEdits"])
        );
        let with = fill(&claude, "Fix it", Some(Path::new("/r/mcp.json")), 3, None);
        assert_eq!(&with[5..], &words(&["--mcp-config", "/r/mcp.json"]));
        let own = words(&["h", "--run={run}", "--task={task}", "{prompt}"]);
        assert_eq!(
            fill(&own, "go", None, 3, Some(7)),
            words(&["h", "--run=3", "--task=7", "go"])
        );
    }

    #[test]
    fn the_browser_address_takes_the_runners_token() {
        assert_eq!(
            browser_address("wss://pool.example/chromium", Some("a b&c")),
            "wss://pool.example/chromium?token=a+b%26c"
        );
        assert_eq!(
            browser_address("wss://pool.example", None),
            "wss://pool.example"
        );
    }

    #[test]
    fn output_goes_in_whole_characters() {
        let mut pending = Pending::default();
        pending.bytes.extend_from_slice("añ".as_bytes());
        pending.bytes.pop();
        assert_eq!(pending.take(false), "a");
        pending.bytes.push(0xb1);
        assert_eq!(pending.take(false), "ñ");
    }
}
