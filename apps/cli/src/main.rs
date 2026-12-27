mod agents_cmd;
mod approvals_cmd;
mod assets;
mod data_cmd;
mod data_hub;
mod docs_cmd;
mod feedback_cmd;
mod hub_cmd;
mod long_poll;
mod mail_bridge;
mod mail_cmd;
mod mail_import;
mod mail_log;
mod mail_watch;
mod mermaid;
mod note_cmd;
mod remote_cmd;
mod rules_cmd;
mod runner_cmd;
mod secrets_cmd;
mod serve;
mod server_cmd;
mod shell;
mod tags_cmd;
mod tasks_cmd;
mod vault_cmd;
mod view;
mod worktree;

use ag_core::{Home, Project, config, doctor, init, migrate, rules, update};
use agents_cmd::{HookEvent, HooksAction, MemoryAction, RulesAction, SkillsAction};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use clap_complete::CompleteEnv;
use data_cmd::{DataAction, PagesAction, SheetsAction};
use docs_cmd::{CommentAction, DocsAction, ReviewRequest};
use secrets_cmd::{KeyAction, Outcome, SecretsAction};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "ag",
    version,
    about = "ag: docs, sheets, pages, memory, skills and secrets for your coding agents"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Gone: an ag server holds the shared data. It takes any arguments
    /// and says what to run instead
    #[command(hide = true)]
    Setup {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
        _ignored: Vec<std::ffi::OsString>,
    },
    /// Wait for the owner's Send on a doc, or answer the round with --done
    Review {
        doc: String,
        /// With --done, the id of the round to close. Without it, the round
        /// that this session read last, and none when no such round is kept
        #[arg(requires = "done")]
        round: Option<String>,
        #[arg(long)]
        user: bool,
        #[arg(
            long,
            conflicts_with = "user",
            help = "The project of the doc, from any folder"
        )]
        project: Option<String>,
        #[arg(long, help = "Mark the round that you read answered")]
        // A flag, and the id a second positional: as the flag's value, the
        // id would take the doc of `--done <doc>`.
        done: bool,
        #[arg(long, default_value_t = 30, help = "Seconds between pulls")]
        poll: u64,
        #[arg(long, default_value_t = 86_400, help = "Seconds to wait in all")]
        timeout: u64,
    },
    /// Print what an agent needs to join the work on a doc or a sheet
    Brief {
        /// The web path or the full address of the doc or the sheet
        address: String,
    },
    /// Search every doc, in all projects and your own
    Search {
        /// Words to find; a `#name` keeps only the docs with that tag
        #[arg(required_unless_present = "tag")]
        words: Vec<String>,
        /// Only docs with this tag; give it again, or a comma list, and
        /// every tag must match
        #[arg(long, value_name = "TAG", value_delimiter = ',')]
        tag: Vec<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Only docs with this `type:`
        #[arg(long = "type", value_name = "TYPE")]
        kind: Option<String>,
        /// Retired with the field
        #[arg(long, hide = true)]
        disposition: Option<String>,
        /// Also show finished docs: done, dropped, declined or superseded
        #[arg(long)]
        all: bool,
    },
    /// Print the web address of a doc: its page on the ag server
    Url {
        doc: String,
        #[arg(long)]
        user: bool,
        #[arg(
            long,
            conflicts_with = "user",
            help = "The project of the doc, from any folder"
        )]
        project: Option<String>,
    },
    /// Link this repo to its project folder as ./.ag
    Init,
    /// Git worktrees: list, add, copy, enter and remove them
    #[command(visible_alias = "wt")]
    Worktree(worktree::WorktreeArgs),
    /// Print the shell code that makes `ag worktree cd` change directory and adds completion
    Shell {
        #[arg(value_name = "SHELL", help = "The shell of the rc file")]
        shell: shell::Shell,
        #[arg(long, help = "Also define `w3` as `ag worktree`, for hands used to w3")]
        w3: bool,
    },
    /// Read or validate project settings from ag.toml
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Print this project's folder, or with --user the folder for docs that span projects
    Path {
        #[arg(long)]
        user: bool,
    },
    /// Gone: an ag server holds the shared data. It takes any arguments
    /// and says what to run instead
    #[command(hide = true)]
    Sync {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
        _ignored: Vec<std::ffi::OsString>,
    },
    /// Check this machine: its ag server, machine key, hooks and links
    Doctor,
    /// This machine's keys
    Key {
        #[command(subcommand)]
        action: KeyAction,
    },
    /// The devices that secrets on the ag server are sealed to
    Devices {
        #[command(subcommand)]
        action: Option<vault_cmd::DevicesAction>,
    },
    /// Secrets: set, list, run, history, use, delete, rotate
    Secrets {
        #[command(subcommand)]
        action: SecretsAction,
    },
    /// Install the latest release of ag, or the release of a tag
    Update {
        #[arg(help = "A release tag such as v0.2.0, also an older one")]
        tag: Option<String>,
        #[arg(
            long,
            conflicts_with = "tag",
            help = "Print the installed and the latest version, change nothing"
        )]
        check: bool,
        #[arg(
            long,
            help = "Download with gh instead of HTTPS, for a private release repo"
        )]
        gh: bool,
    },
    /// Move this repo and this machine from the former names to ag: ~/.a3t to ~/.ag/store, ./a3t to ./.ag
    Migrate {
        #[arg(long, help = "Make the changes; without it, only print them")]
        yes: bool,
        #[arg(
            long,
            help = "Move this machine's secrets to the ag server and register it as a device"
        )]
        vault: bool,
    },
    /// Agent hook: refuse a tool call that names an ag key or a decrypted secret
    Guard,
    /// Agent hooks: link a project from the ag server as a session starts
    Hook {
        #[command(subcommand)]
        event: HookEvent,
    },
    /// Agent hook entries: write them into an agent's settings
    Hooks {
        #[command(subcommand)]
        action: HooksAction,
    },
    /// The rules agents read: a project's AGENTS.md or the global rules, to read, write or link
    Rules {
        #[command(subcommand)]
        action: RulesAction,
    },
    /// Gone: the web view is the ag server's. It takes any arguments and
    /// says where to go instead
    #[command(hide = true)]
    Serve {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
        _ignored: Vec<std::ffi::OsString>,
    },
    /// The agent sessions that work now, and where: their project, worktree and branch
    Sessions {
        #[command(subcommand)]
        action: Option<remote_cmd::SessionsAction>,
    },
    /// Tags, such as #macos, that docs and tasks carry across projects
    Tags {
        #[command(subcommand)]
        action: Option<tags_cmd::TagsAction>,
    },
    /// The tasks on the ag server: add, claim, hand off and finish them
    Tasks {
        #[command(subcommand)]
        action: tasks_cmd::TasksAction,
    },
    /// Questions agents ask people: approve or deny them, or wait for an answer
    Approvals {
        #[command(subcommand)]
        action: approvals_cmd::ApprovalsAction,
    },
    /// Feedback on ag itself: report a bug, a missing command or wrong docs, and see what came of it
    Feedback {
        #[command(subcommand)]
        action: feedback_cmd::FeedbackAction,
    },
    /// Write to people and agents in rooms and channels on the ag server
    Mail {
        #[command(subcommand)]
        action: mail_cmd::MailAction,
    },
    /// Ask one of your runners to start an agent on some work, such as a task
    Run {
        /// What the agent is to do; with --task, the task's text is the default
        prompt: Vec<String>,
        /// The task the run works on: its agent claims it
        #[arg(long)]
        task: Option<i64>,
        /// The project (default: this folder's, or the task's)
        #[arg(long)]
        project: Option<String>,
        /// The harness to start, such as claude or codex (default: claude)
        #[arg(long)]
        agent: Option<String>,
        /// The runner's machine (default: any of your runners)
        #[arg(long)]
        on: Option<String>,
        /// Print the run's output as it comes, until it ends
        #[arg(long)]
        follow: bool,
    },
    /// The runs on the ag server: list them, read one's output, stop one
    Runs {
        #[command(subcommand)]
        action: Option<runner_cmd::RunsAction>,
    },
    /// This machine's runner, which starts agents for the runs asked of it
    Runner {
        #[command(subcommand)]
        action: runner_cmd::RunnerAction,
    },
    /// Use an ag server for docs, comments and review: set it, log in, check it
    #[command(after_help = remote_cmd::SANDBOX_HELP)]
    Remote {
        #[command(subcommand)]
        action: remote_cmd::RemoteAction,
    },
    /// The ag server's data folder: set it up, add people, manage tokens
    Server {
        /// The server's data folder (default: AG_SERVER_HOME, or ~/.ag/server)
        #[arg(long, global = true)]
        data: Option<PathBuf>,
        #[command(subcommand)]
        action: server_cmd::ServerAction,
    },
    /// Sheets: tables with tabs, one CSV file per tab
    Sheets {
        #[command(subcommand)]
        action: SheetsAction,
    },
    /// HTML pages on the ag server, served with their assets
    Pages {
        #[command(subcommand)]
        action: PagesAction,
    },
    /// Project datasets on the Xet hub: add, push, pull, list
    Data {
        #[command(subcommand)]
        action: DataAction,
    },
    /// Your own notes on the ag server: add, show, edit, search
    Note {
        #[command(subcommand)]
        action: Option<note_cmd::NoteAction>,
    },
    /// Agent memory on the ag server: link it, list it, read it
    Memory {
        #[command(subcommand)]
        action: MemoryAction,
    },
    /// Skills: the hub and this project's skills
    Skills {
        #[command(subcommand)]
        action: SkillsAction,
    },
    /// Documents: check questions or fold flat documents into folders
    Docs {
        #[command(subcommand)]
        action: DocsAction,
    },
    /// Read a doc's comments, or answer one
    Comments {
        /// The doc name in this project's docs folder
        doc: String,
        /// The doc is in the user scope, not in this project
        #[arg(long)]
        user: bool,
        #[arg(
            long,
            conflicts_with = "user",
            help = "The project of the doc, from any folder"
        )]
        project: Option<String>,
        #[command(subcommand)]
        action: Option<CommentAction>,
    },
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Validate the nearest ag.toml or a specific file
    Check {
        #[arg(long)]
        file: Option<std::path::PathBuf>,
    },
    /// Print the bundled ag.toml JSON Schema
    Schema,
    /// Print a [workflow] value with its default applied
    Get { key: String },
}

// The command answers to the name it was called by. `ag` is the name; `az`
// is the former one, which works the same and says once, on a terminal,
// that it is on its way out.
fn invoked_name() -> &'static str {
    let called = std::env::args_os().next().map(PathBuf::from);
    // `a3t` was a link to `az` in installs made with `just install`.
    match called
        .as_deref()
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
    {
        Some(update::LEGACY_NAME | "a3t") => update::LEGACY_NAME,
        _ => update::NAME,
    }
}

// The path that the command was called by, before any link is followed:
// `ag migrate` puts the new name beside it.
fn invoked_path() -> Option<PathBuf> {
    let called = PathBuf::from(std::env::args_os().next()?);
    if called.components().count() > 1 {
        return Some(called);
    }
    first_on_path(called.file_name()?.to_str()?)
}

fn first_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

fn notices(name: &str, command: &Command) {
    // Agents and scripts read stdout and the exit code; these go to a
    // person at a terminal only, and never from an agent hook.
    if matches!(
        command,
        Command::Guard | Command::Hook { .. } | Command::Migrate { .. } | Command::Shell { .. }
    ) || !std::io::stderr().is_terminal()
    {
        return;
    }
    if name == update::LEGACY_NAME {
        eprintln!("{}", migrate::command_notice(name));
    }
}

// `ag serve` served a store's web view; the web view is now the ag
// server's, so the command only says where to go.
const NO_DISPOSITION: &str = "the `disposition` field is gone, so no search filters by it: a doc's `status` and `work` say where it stands. Use `ag search --all` to search finished docs too";
const SERVE_GONE: &str = "`ag serve` is gone: the web view is the ag server's. Run `ag server import <store>` and `ag server start` on the machine that serves, and `ag remote set <url>` then `ag remote login` on the others.";

// `ag setup` and `ag sync` made and synced the store, a git repo of the
// shared data; an ag server holds that data now. Both stay for one release
// to say so.
const SETUP_GONE: &str = "`ag setup` is gone: an ag server holds the docs, sheets, memory, skills and secrets. Run `ag remote set <url>` then `ag remote login` to use one, or `ag server init` to run one on this machine, and `ag server import <store>` there to move an old store.";
const SYNC_GONE: &str = "`ag sync` is gone: an ag server holds the docs, sheets, memory, skills and secrets, and every change goes to it at once. Run `ag remote set <url>` then `ag remote login` to use one, or `ag server init` to run one on this machine, and `ag server import <store>` there to move an old store.";

fn main() -> ExitCode {
    let name = invoked_name();
    // A shell's completion request prints only the completions.
    if std::env::var_os("COMPLETE").is_some_and(|v| !v.is_empty()) {
        ag_core::env::quiet();
    }
    // `COMPLETE=<shell> ag` prints the completion that `ag shell` loads,
    // and answers the shell's completion requests.
    CompleteEnv::with_factory(move || Cli::command().name(name).bin_name(name)).complete();
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let matches = match Cli::command()
        .name(name)
        .bin_name(name)
        .try_get_matches_from(&args)
    {
        Ok(matches) => matches,
        Err(e) if worktree::names_worktree(&args) => return worktree::parse_error(&args, &e),
        Err(e) => e.exit(),
    };
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    // An agent reads all that a hook prints, so a note on a former name
    // never reaches it.
    if matches!(cli.command, Command::Guard | Command::Hook { .. }) {
        ag_core::env::quiet();
    }
    notices(name, &cli.command);
    match cli.command {
        Command::Worktree(worktree_args) => return worktree::run(worktree_args, &args),
        Command::Shell { shell, w3 } => return shell_cmd(name, shell, w3),
        Command::Serve { .. } => {
            eprintln!("{name}: {SERVE_GONE}");
            return ExitCode::from(2);
        }
        Command::Setup { .. } => {
            eprintln!("{name}: {SETUP_GONE}");
            return ExitCode::from(2);
        }
        Command::Sync { .. } => {
            eprintln!("{name}: {SYNC_GONE}");
            return ExitCode::from(2);
        }
        _ => {}
    }
    match run(cli) {
        Ok(Outcome { lines, code }) => {
            for line in lines {
                println!("{line}");
            }
            ExitCode::from(u8::try_from(code).unwrap_or(1))
        }
        Err(e) => {
            eprintln!("{name}: {e}");
            ExitCode::FAILURE
        }
    }
}

// Links the project's rules, its `.worktreeinclude` and its skills from
// this machine's copy of the server's, as the session-start hook links them,
// so that init and the hook agree. A failed fetch or link does not undo the
// init: the session-start hook tries again.
fn init_kit(project: &Project, remote: &ag_core::remote::Remote) -> Vec<String> {
    let mut lines = Vec::new();
    let mirror = remote.mirror();
    let linked = match remote.fetch_kit(Some(&project.name)) {
        Ok(said) => {
            lines.extend(said);
            lines.extend(init_server_links(&mirror, project));
            ag_core::skills::link(&mirror, &project.name, &project.root)
        }
        Err(e) => {
            lines.push(format!(
                "rules: not linked yet ({e}); the session-start hook links them"
            ));
            Err(e)
        }
    };
    match linked {
        Ok(linked) => lines.extend(
            linked
                .into_iter()
                .filter(|l| l != "skills: nothing to change"),
        ),
        Err(e) => lines.push(format!(
            "skills: not linked yet ({e}); the session-start hook links them"
        )),
    }
    lines.push(
        "skills: `ag skills new <name>` writes this project's own skill, `ag skills enable <hub skill>` adds a hub skill, and each session start syncs them"
            .to_string(),
    );
    lines
}

// Links the project's rules and its `.worktreeinclude` from the server's
// copy, in place of a link that an old store made.
fn init_server_links(mirror: &Home, project: &Project) -> Vec<String> {
    use ag_core::kit;
    let mut said = match kit::link_project_rules(mirror, project) {
        Ok(said) => said,
        Err(e) => {
            return vec![format!(
                "rules: not linked yet ({e}); the session-start hook links them"
            )];
        }
    };
    match kit::link_project_include(mirror, project) {
        Ok(more) => said.extend(more),
        Err(e) => said.push(format!(
            "{}: not linked yet ({e}); the session-start hook links it",
            kit::WORKTREE_INCLUDE_LINK
        )),
    }
    let mut lines: Vec<String> = said
        .into_iter()
        .filter(|l| !l.ends_with(": linked from the server"))
        .collect();
    let sources = [
        (
            kit::WORKTREE_INCLUDE_LINK,
            kit::worktree_include_file(mirror, &project.name),
        ),
        (
            rules::FILE,
            kit::rules_file(mirror, ag_core::docs::Scope::Project(&project.name)),
        ),
    ];
    for (name, source) in sources {
        if std::fs::read_link(project.root.join(name)).is_ok_and(|t| t == source) {
            lines.insert(0, format!("./{name} -> {}", source.display()));
        }
    }
    lines
}

// What a shared command needs from the ag server, as the message of a
// machine that uses none says it: "docs live on an ag server: …".
fn lives(command: &Command) -> &'static str {
    match command {
        Command::Review { .. }
        | Command::Comments { .. }
        | Command::Search { .. }
        | Command::Docs { .. }
        | Command::Url { .. } => "docs live",
        Command::Brief { .. } => "docs and sheets live",
        Command::Memory { .. } => "agent memory lives",
        Command::Note { .. } => "notes live",
        Command::Skills { .. } => "skills live",
        Command::Rules { .. } => "rules live",
        Command::Sheets { .. } => "sheets live",
        Command::Pages { .. } => "pages live",
        Command::Data {
            action: DataAction::Hub(_),
        } => "the hub settings live",
        Command::Data { .. } => "datasets live",
        Command::Init => "a project's rules and skills live",
        _ => "the shared data lives",
    }
}

// The commands of the shared data, which the ag server answers. A few read
// only files of this machine and need none: `docs check --path`, `docs list`
// and `docs get` with `--legacy`, and `skills check <path>`. Any other
// command gets the Cli back.
fn served(cli: Cli, cwd: &std::path::Path) -> ag_core::Result<Result<Vec<String>, Cli>> {
    let shared = matches!(
        &cli.command,
        Command::Review { .. }
            | Command::Comments { .. }
            | Command::Search { .. }
            | Command::Docs { .. }
            | Command::Url { .. }
            | Command::Memory { .. }
            | Command::Note { .. }
            | Command::Skills { .. }
            | Command::Rules { .. }
            | Command::Brief { .. }
            | Command::Sheets { .. }
            | Command::Pages { .. }
            | Command::Data { .. }
    );
    if !shared {
        return Ok(Err(cli));
    }
    match &cli.command {
        Command::Docs {
            action: DocsAction::Check {
                path: Some(path), ..
            },
        } => return Ok(Ok(docs_cmd::check_path(cwd, path)?)),
        Command::Docs { action } => {
            if let Some(lines) = docs_cmd::legacy(cwd, action)? {
                return Ok(Ok(lines));
            }
        }
        Command::Skills {
            action: SkillsAction::Check { path: Some(path) },
        } => return Ok(Ok(agents_cmd::check_skill_path(cwd, path)?)),
        // A hook never fails a session, a server or none.
        Command::Note {
            action: Some(note_cmd::NoteAction::Hook { event }),
        } => return Ok(Ok(note_cmd::hook(*event))),
        _ => {}
    }
    let remote = remote_cmd::require(lives(&cli.command))?;
    let lines = match cli.command {
        Command::Review {
            doc,
            round,
            user,
            project,
            done,
            poll,
            timeout,
        } => remote_cmd::review(
            &remote,
            cwd,
            ReviewRequest {
                doc,
                round,
                user,
                project,
                done,
                poll,
                timeout,
            },
        )?,
        Command::Comments {
            doc,
            user,
            project,
            action,
        } => remote_cmd::comments(&remote, cwd, &doc, user, project, action)?,
        Command::Search {
            mut words,
            tag,
            limit,
            kind,
            disposition,
            all,
        } => {
            if disposition.is_some() {
                return Err(ag_core::Error::invalid(NO_DISPOSITION));
            }
            words.extend(
                tag.iter()
                    .map(|t| format!("#{}", t.trim_start_matches('#'))),
            );
            remote_cmd::search(&remote, words, limit, kind, all)?
        }
        Command::Docs { action } => remote_cmd::docs(&remote, cwd, action)?,
        Command::Url { doc, user, project } => remote_cmd::url(&remote, cwd, &doc, user, project)?,
        Command::Memory { action } => remote_cmd::memory(&remote, cwd, action)?,
        Command::Note { action } => note_cmd::run(&remote, action)?,
        // Rules and skills come from the server's copy on this machine,
        // fetched fresh first.
        Command::Skills { action } if action.is_hub() => {
            hub_cmd::run(&hub_cmd::Hub(&remote), cwd, action)?
        }
        Command::Skills { action } => {
            let here = ag_core::Project::find_optional(cwd)?;
            let mut lines = remote.fetch_kit(here.as_ref().map(|p| p.name.as_str()))?;
            lines.extend(agents_cmd::skills(&remote.mirror(), cwd, action)?);
            lines
        }
        Command::Rules {
            action: RulesAction::Install { agent, all },
        } => {
            let lines = remote.fetch_kit(None)?;
            agents_cmd::install_rules(&remote.mirror(), agent, all, lines)?
        }
        Command::Rules { action } => rules_cmd::remote(&remote, cwd, action)?,
        Command::Brief { address } => remote_cmd::brief(&remote, &address)?,
        Command::Sheets { action } => data_cmd::sheets_served(&remote, cwd, action)?,
        Command::Pages { action } => data_cmd::pages_served(&remote, cwd, action)?,
        Command::Data {
            action: DataAction::Hub(args),
        } => data_hub::run(args)?,
        Command::Data { action } => data_cmd::data_served(&remote, cwd, action)?,
        _ => unreachable!("only the shared commands reach here"),
    };
    Ok(Ok(lines))
}

fn run(cli: Cli) -> ag_core::Result<Outcome> {
    if let Command::Guard = cli.command {
        return secrets_cmd::guard();
    }
    if let Command::Hook { event } = &cli.command {
        return Ok(agents_cmd::run_hook(event));
    }
    if let Command::Migrate { yes, vault } = cli.command {
        if vault {
            let home = ag_core::Home::locate()?;
            return Ok(vault_cmd::migrate(&home, yes)?.into());
        }
        return migrate_cmd(yes);
    }
    if let Command::Update { tag, check, gh } = &cli.command {
        return Ok(update::update(tag.as_deref(), *check, *gh)?.into());
    }
    if let Command::Config { action } = cli.command {
        let lines = match action {
            ConfigAction::Check { file } => {
                let path = config::check(&std::env::current_dir()?, file.as_deref())?;
                vec![path.display().to_string()]
            }
            ConfigAction::Schema => vec![config::SCHEMA.trim_end_matches('\n').to_string()],
            ConfigAction::Get { key } => {
                let project = Project::find(&std::env::current_dir()?)?;
                vec![config::get(&project, &key)?]
            }
        };
        return Ok(lines.into());
    }
    if let Command::Server { data, action } = cli.command {
        return server_cmd::run(data, action);
    }
    if let Command::Remote { action } = cli.command {
        return Ok(remote_cmd::run(action)?.into());
    }
    if let Command::Sessions { action } = cli.command {
        return Ok(remote_cmd::sessions(action)?.into());
    }
    if let Command::Tags { action } = cli.command {
        return Ok(tags_cmd::run(&std::env::current_dir()?, action)?.into());
    }
    if let Command::Tasks { action } = cli.command {
        return Ok(tasks_cmd::run(&std::env::current_dir()?, action)?.into());
    }
    if let Command::Approvals { action } = cli.command {
        return Ok(approvals_cmd::run(&std::env::current_dir()?, action)?.into());
    }
    if let Command::Feedback { action } = cli.command {
        return Ok(feedback_cmd::run(&std::env::current_dir()?, action)?.into());
    }
    if let Command::Mail { action } = cli.command {
        return Ok(mail_cmd::run(&std::env::current_dir()?, action)?.into());
    }
    if let Command::Run {
        prompt,
        task,
        project,
        agent,
        on,
        follow,
    } = cli.command
    {
        return runner_cmd::ask(
            &std::env::current_dir()?,
            runner_cmd::Asked {
                prompt,
                task,
                project,
                harness: agent,
                machine: on,
                follow,
            },
        );
    }
    if let Command::Runs { action } = cli.command {
        return runner_cmd::runs(&std::env::current_dir()?, action);
    }
    if let Command::Runner { action } = cli.command {
        return Ok(runner_cmd::runner(&std::env::current_dir()?, action)?.into());
    }
    let cwd = std::env::current_dir()?;
    // The shared data is the ag server's: those commands go to it.
    let cli = match served(cli, &cwd)? {
        Ok(lines) => return Ok(lines.into()),
        Err(cli) => cli,
    };
    // This machine's cache of the server's data: ~/.ag/store, or AG_HOME.
    let home = Home::locate()?;
    let lines = match cli.command {
        Command::Init => {
            let project = Project::find(&cwd)?;
            let remote = remote_cmd::require(lives(&Command::Init))?;
            let dir = init::init(&home, &project)?;
            let mut lines = vec![format!("./{} -> {}", init::LINK_NAME, dir.display())];
            lines.extend(init_kit(&project, &remote));
            lines
        }
        Command::Path { user: true } => vec![home.user().display().to_string()],
        Command::Path { user: false } => {
            let project = Project::find(&cwd)?;
            vec![home.project(&project.name).display().to_string()]
        }
        // Each line prints as soon as it is known, so a slow check never
        // leaves the screen empty.
        Command::Doctor => {
            let healthy = doctor::report(&home, &cwd, &mut |line| println!("{line}"));
            return Ok(Outcome {
                lines: Vec::new(),
                code: i32::from(!healthy),
            });
        }
        Command::Key { action } => return secrets_cmd::key(action),
        Command::Secrets { action } => return secrets_cmd::secrets(&cwd, action),
        Command::Devices { action } => return vault_cmd::devices(action),
        Command::Hooks { action } => agents_cmd::hooks(&home, action)?,
        Command::Guard
        | Command::Hook { .. }
        | Command::Update { .. }
        | Command::Config { .. }
        | Command::Worktree(_)
        | Command::Shell { .. }
        | Command::Migrate { .. }
        | Command::Server { .. }
        | Command::Remote { .. }
        | Command::Sessions { .. }
        | Command::Tags { .. }
        | Command::Tasks { .. }
        | Command::Approvals { .. }
        | Command::Feedback { .. }
        | Command::Mail { .. }
        | Command::Run { .. }
        | Command::Runs { .. }
        | Command::Runner { .. }
        | Command::Serve { .. }
        | Command::Setup { .. }
        | Command::Sync { .. }
        | Command::Review { .. }
        | Command::Comments { .. }
        | Command::Search { .. }
        | Command::Docs { .. }
        | Command::Url { .. }
        | Command::Memory { .. }
        | Command::Note { .. }
        | Command::Skills { .. }
        | Command::Rules { .. }
        | Command::Brief { .. }
        | Command::Sheets { .. }
        | Command::Pages { .. }
        | Command::Data { .. } => {
            unreachable!("handled above")
        }
    };
    Ok(lines.into())
}

fn shell_cmd(name: &str, shell: shell::Shell, w3: bool) -> ExitCode {
    // The path the command was called by, so that `az shell` completes `az`.
    let exe = invoked_path()
        .and_then(|path| std::path::absolute(path).ok())
        .or_else(|| std::env::current_exe().ok());
    match exe {
        Some(exe) => {
            print!("{}", shell::script(shell, name, &exe, w3));
            ExitCode::SUCCESS
        }
        None => {
            eprintln!("{name}: cannot find the {name} binary");
            ExitCode::FAILURE
        }
    }
}

fn migrate_cmd(yes: bool) -> ag_core::Result<Outcome> {
    let cwd = std::env::current_dir()?;
    let exe = invoked_path();
    // A list of global secrets in the project file moves to the person's
    // own lists on the ag server.
    let server = ag_core::remote::Remote::configured().ok().flatten();
    let machine = migrate::Machine::locate()?;
    let plan = migrate::plan(&cwd, exe.as_deref(), &machine, server.is_some())?;
    let mut lines = Vec::new();
    if plan.steps.is_empty() {
        lines.push(
            "nothing to move: this machine, this repo and this command already use ag".to_string(),
        );
    } else if yes {
        lines.extend(
            migrate::apply(
                &plan,
                server.as_ref().map(|r| r as &dyn migrate::AllowLists),
                server.as_ref().map(|r| r as &dyn migrate::SkillLinks),
            )?
            .into_iter()
            .map(|done| format!("done: {done}")),
        );
    } else {
        lines.push("ag migrate would:".to_string());
        lines.extend(
            plan.steps
                .iter()
                .map(|step| format!("  {}", step.describe())),
        );
        lines
            .push("nothing changed yet: run it again with --yes to make these changes".to_string());
    }
    lines.extend(plan.notes.iter().map(|note| format!("note: {note}")));
    if let Some(note) = path_note(exe.as_deref()) {
        lines.push(format!("note: {note}"));
    }
    Ok(lines.into())
}

// `ag` is also The Silver Searcher's command. If another `ag` comes first on
// PATH, the new name runs that one.
fn path_note(exe: Option<&Path>) -> Option<String> {
    let ours = std::fs::canonicalize(exe?).ok()?;
    let first = first_on_path(update::NAME)?;
    if std::fs::canonicalize(&first).ok()? == ours {
        return None;
    }
    Some(format!(
        "{} comes first on PATH and is another program: put {} before it, or keep calling {}",
        first.display(),
        ours.parent()?.display(),
        update::LEGACY_NAME
    ))
}
