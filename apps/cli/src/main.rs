mod agents_cmd;
mod approvals_cmd;
mod assets;
mod data_cmd;
mod data_hub;
mod docs_cmd;
mod feedback_cmd;
mod hub_cmd;
mod mail_bridge;
mod mail_cmd;
mod mail_import;
mod mail_log;
mod mail_watch;
mod mermaid;
mod remote_cmd;
mod rules_cmd;
mod runner_cmd;
mod secrets_cmd;
mod serve;
mod server_cmd;
mod shell;
mod tasks_cmd;
mod vault_cmd;
mod view;
mod worktree;

use ag_core::{
    Home, Project, config, doctor, init, migrate, rules, setup, sync, update, user_settings,
    user_settings::UserSettings, worktree_include,
};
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
    /// Clone the store and the vault into ~/.a3t on this machine
    Setup {
        #[arg(long)]
        store_remote: Option<String>,
        #[arg(long)]
        vault_remote: Option<String>,
        #[arg(long, help = "Set up without the vault, for a web host")]
        no_vault: bool,
        #[arg(long, help = "The address of the web view, such as https://ag.example")]
        web_url: Option<String>,
        #[arg(
            long,
            help = "The address of the web view for this machine only, when it differs"
        )]
        web_url_here: Option<String>,
        #[arg(long, help = "Your name on the comments you write in the web view")]
        owner: Option<String>,
        #[arg(long, help = "The address of your Xet hub, for `ag data`")]
        hub_endpoint: Option<String>,
        #[arg(long, help = "Your namespace on the hub")]
        hub_namespace: Option<String>,
        #[arg(long, help = "The name of the global secret that holds the hub token")]
        hub_token: Option<String>,
        #[arg(
            long,
            help = "Make git read your global ignore from user/gitignore in the store"
        )]
        global_gitignore: bool,
        #[arg(
            long,
            requires = "global_gitignore",
            help = "Lose the ignore rules of this machine that the store file lacks"
        )]
        drop: bool,
    },
    /// Wait for the owner's Send on a doc, or answer the round with --done
    Review {
        doc: String,
        #[arg(long)]
        user: bool,
        #[arg(
            long,
            conflicts_with = "user",
            help = "The project of the doc, from any folder"
        )]
        project: Option<String>,
        #[arg(
            long,
            help = "Mark the open round answered. With an ag server only the round is written; without one the store syncs"
        )]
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
        #[arg(required = true)]
        words: Vec<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Only docs with this `type:`
        #[arg(long = "type", value_name = "TYPE")]
        kind: Option<String>,
        /// Only docs with this `disposition:`, finished ones too
        #[arg(long)]
        disposition: Option<String>,
        /// Also show finished docs: done, final, declined, superseded or archived
        #[arg(long)]
        all: bool,
    },
    /// Print the web address of a doc: the server's page when this machine uses one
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
    /// Link this repo to its project folder as ./a3t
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
    /// Commit ag's own changes, pull with rebase and push, for the store and the vault
    Sync {
        #[arg(
            long,
            help = "Take only the project of this folder; the edits of other projects stay on this machine"
        )]
        here: bool,
        #[arg(
            long,
            conflicts_with = "here",
            help = "List the changed files of each project and change nothing"
        )]
        plan: bool,
    },
    /// Report the clones, their remotes and this repo's link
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
    /// Move this project and this machine from the former names to ag
    Migrate {
        #[arg(long, help = "Make the changes; without it, only print them")]
        yes: bool,
        #[arg(
            long,
            help = "Move this machine's secrets to the ag server and register it as a device"
        )]
        vault: bool,
        #[arg(
            long,
            help = "Copy az.toml to ag.toml and keep az.toml, instead of renaming it"
        )]
        keep: bool,
    },
    /// Agent hook: refuse a tool call that names an a3t key or a decrypted secret
    Guard,
    /// Agent hooks for a repo whose ag.toml says store = "a3t"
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
    /// Serve the store as web pages: docs, comments, sheets, pages
    Serve {
        /// Address to listen on
        #[arg(long, default_value = "127.0.0.1:3410")]
        listen: String,
        /// A host name the server answers, such as ag.example. Repeat for more
        #[arg(long = "allow-host")]
        allow_hosts: Vec<String>,
        /// Optional separate host name dedicated to /pages/ so full JS pages run on their own origin
        #[arg(long = "pages-host")]
        pages_host: Option<String>,
        /// Require this access token on every request (default: none, or A3T_SERVE_TOKEN)
        #[arg(long)]
        token: Option<String>,
    },
    /// The agent sessions that work now, and where: their project, worktree and branch
    Sessions,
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
    /// HTML pages, served by the web view with their assets
    Pages {
        #[command(subcommand)]
        action: PagesAction,
    },
    /// Project datasets on the Xet hub: add, push, pull, list
    Data {
        #[command(subcommand)]
        action: DataAction,
    },
    /// Agent memory: link it into the store, list it, read it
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
    let project = std::env::current_dir()
        .ok()
        .and_then(|cwd| Project::find_optional(&cwd).ok().flatten());
    if let Some(note) = project
        .as_ref()
        .and_then(|p| migrate::config_notice(p, name))
    {
        eprintln!("{note}");
    }
}

fn main() -> ExitCode {
    let name = invoked_name();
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
    notices(name, &cli.command);
    match cli.command {
        Command::Worktree(worktree_args) => return worktree::run(worktree_args, &args),
        Command::Shell { shell, w3 } => return shell_cmd(name, shell, w3),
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

// Links the project's skills into the repo, from the server's copy when this
// machine uses one, and says how to write them. With a server, the project's
// rules come from its copy too, linked as the session-start hook links them,
// so that init and the hook agree. A failed fetch or link does not undo the
// init: the session-start hook tries again.
fn init_kit(
    home: &Home,
    project: &Project,
    remote: ag_core::Result<Option<ag_core::remote::Remote>>,
) -> Vec<String> {
    let mut lines = Vec::new();
    let linked = match remote {
        Ok(Some(remote)) => {
            let mirror = remote.mirror();
            match remote.fetch_kit(Some(&project.name)) {
                Ok(_) => {
                    lines.extend(init_server_rules(&mirror, project));
                    ag_core::skills::link(&mirror, &project.name, &project.root)
                }
                Err(e) => {
                    lines.push(format!(
                        "rules: not linked yet ({e}); the session-start hook links them"
                    ));
                    Err(e)
                }
            }
        }
        Ok(None) => ag_core::skills::link(home, &project.name, &project.root),
        Err(e) => Err(e),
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

// Links the project's rules from the server's copy, in place of a link that
// the store made.
fn init_server_rules(mirror: &Home, project: &Project) -> Vec<String> {
    let said = match ag_core::kit::link_project_rules(mirror, project) {
        Ok(said) => said,
        Err(e) => {
            return vec![format!(
                "rules: not linked yet ({e}); the session-start hook links them"
            )];
        }
    };
    let source = ag_core::kit::rules_file(mirror, ag_core::docs::Scope::Project(&project.name));
    let mut lines: Vec<String> = said
        .into_iter()
        .filter(|l| !l.ends_with(": linked from the server"))
        .collect();
    if std::fs::read_link(project.root.join(rules::FILE)).is_ok_and(|t| t == source) {
        lines.insert(0, format!("./{} -> {}", rules::FILE, source.display()));
    }
    lines
}

// The commands that an ag server answers when this machine uses one. Any
// other command, or a machine with no server, gets the Cli back.
fn served(cli: Cli, cwd: &std::path::Path) -> ag_core::Result<Result<Vec<String>, Cli>> {
    let serves = matches!(
        &cli.command,
        Command::Review { .. }
            | Command::Comments { .. }
            | Command::Search { .. }
            | Command::Docs { .. }
            | Command::Url { .. }
            | Command::Memory {
                action: MemoryAction::List
                    | MemoryAction::Read { .. }
                    | MemoryAction::Show { .. }
                    | MemoryAction::Link { .. }
            }
            | Command::Skills { .. }
            | Command::Rules { .. }
            | Command::Brief { .. }
            | Command::Sheets { .. }
            | Command::Pages { .. }
            | Command::Data { .. }
    );
    if !serves {
        return Ok(Err(cli));
    }
    let Some(remote) = ag_core::remote::Remote::configured()? else {
        return Ok(Err(cli));
    };
    let lines = match cli.command {
        Command::Review {
            doc,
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
            words,
            limit,
            kind,
            disposition,
            all,
        } => remote_cmd::search(&remote, words, limit, kind, disposition, all)?,
        Command::Docs { action } => remote_cmd::docs(&remote, cwd, action)?,
        Command::Url { doc, user, project } => remote_cmd::url(&remote, cwd, &doc, user, project)?,
        Command::Memory { action } => remote_cmd::memory(&remote, cwd, action)?,
        // Rules and skills come from the server's copy on this machine,
        // fetched fresh first.
        Command::Skills { action } if action.is_hub() => {
            hub_cmd::run(&hub_cmd::Hub::Server(&remote), cwd, action)?
        }
        Command::Skills { action } => {
            let here = ag_core::Project::find_optional(cwd)?;
            let mut lines = remote.fetch_kit(here.as_ref().map(|p| p.name.as_str()))?;
            lines.extend(agents_cmd::skills(&remote.mirror(), cwd, action)?);
            lines
        }
        Command::Rules {
            action: action @ RulesAction::Install { .. },
        } => {
            let mut lines = remote.fetch_kit(None)?;
            lines.extend(agents_cmd::rules(&remote.mirror(), cwd, action)?);
            lines
        }
        Command::Rules { action } => rules_cmd::remote(&remote, cwd, action)?,
        Command::Brief { address } => remote_cmd::brief(&remote, &address)?,
        Command::Sheets { action } => data_cmd::sheets_served(&remote, cwd, action)?,
        Command::Pages { action } => data_cmd::pages_served(&remote, cwd, action)?,
        Command::Data {
            action: DataAction::Hub(args),
        } => data_hub::run(args)?,
        Command::Data { action } => data_cmd::data_served(&remote, cwd, action)?,
        _ => unreachable!("only the served commands reach here"),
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
    if let Command::Migrate { yes, keep, vault } = cli.command {
        if vault {
            let home = ag_core::Home::locate()?;
            return Ok(vault_cmd::migrate(&home, yes)?.into());
        }
        return migrate_cmd(yes, keep);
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
    if let Command::Sessions = cli.command {
        return Ok(remote_cmd::sessions()?.into());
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
    // With an ag server, the doc commands go to it, and need no store.
    let cli = match served(cli, &cwd)? {
        Ok(lines) => return Ok(lines.into()),
        Err(cli) => cli,
    };
    let home = Home::locate()?;
    let lines = match cli.command {
        Command::Setup {
            store_remote,
            vault_remote,
            no_vault,
            web_url,
            web_url_here,
            owner,
            hub_endpoint,
            hub_namespace,
            hub_token,
            global_gitignore,
            drop,
        } => {
            let remotes = setup::remotes(&home, store_remote, vault_remote, no_vault)?;
            let global_ignore = if global_gitignore {
                setup::GlobalIgnore::FromStore { drop }
            } else {
                setup::GlobalIgnore::Keep
            };
            let mut lines = setup::setup(
                &home,
                &remotes,
                setup::WebUrl {
                    shared: web_url.as_deref(),
                    here: web_url_here.as_deref(),
                },
                global_ignore,
            )?;
            let written = UserSettings::update(user_settings::Update {
                owner,
                hub_endpoint,
                hub_namespace,
                hub_token,
            })?;
            if let Some(path) = written {
                lines.push(format!("{} written", path.display()));
            }
            lines
        }
        Command::Init => {
            let project = Project::find(&cwd)?;
            // A machine that uses an ag server needs no store: the project's
            // folder is then only this machine's cache.
            let remote = ag_core::remote::Remote::configured();
            let server = !matches!(remote, Ok(None));
            let dir = init::init(&home, &project, server)?;
            let mut lines = vec![format!("./{} -> {}", init::LINK_NAME, dir.display())];
            // A refused rules link does not hold back the other link. With
            // a server, the rules come from its copy, linked below.
            let rules_linked = match &remote {
                Ok(Some(_)) => Ok(false),
                _ => rules::link(&home, &project),
            };
            let include_linked = worktree_include::link(&home, &project);
            if rules_linked? {
                lines.push(format!(
                    "./{} -> {}",
                    rules::FILE,
                    rules::target().display()
                ));
            }
            if include_linked? {
                lines.push(format!(
                    "./{} -> {}",
                    worktree_include::LINK.link_name,
                    worktree_include::LINK.target().display()
                ));
            }
            lines.extend(init_kit(&home, &project, remote));
            lines
        }
        Command::Path { user: true } => vec![home.user().display().to_string()],
        Command::Path { user: false } => {
            let project = Project::find(&cwd)?;
            vec![home.project(&project.name).display().to_string()]
        }
        Command::Review {
            doc,
            user,
            project,
            done,
            poll,
            timeout,
        } => docs_cmd::review(
            &home,
            &cwd,
            ReviewRequest {
                doc,
                user,
                project,
                done,
                poll,
                timeout,
            },
        )?,
        Command::Brief { address } => docs_cmd::brief(&home, &address)?,
        Command::Docs { action } => docs_cmd::docs(&home, &cwd, action)?,
        Command::Search {
            words,
            limit,
            kind,
            disposition,
            all,
        } => docs_cmd::search(&home, words, limit, kind, disposition, all)?,
        Command::Url { doc, user, project } => docs_cmd::url(&home, &cwd, &doc, user, project)?,
        Command::Sync { here, plan } => {
            // Only these two read the folder's project: a plain sync works
            // from any folder, also one with a broken az.toml.
            let current = || Project::find_optional(&cwd).map(|p| p.map(|p| p.name));
            // With a server, the sync keeps doc edits on this machine and
            // says so; the docs it would have pushed are still checked.
            let remote = if plan {
                None
            } else {
                ag_core::remote::Remote::configured().ok().flatten()
            };
            let pushed = remote
                .as_ref()
                .map(|_| docs_cmd::outgoing_docs(&home))
                .unwrap_or_default();
            let mut lines = if plan {
                sync::plan(&home, current()?.as_deref())?
            } else if here {
                let Some(project) = current()? else {
                    return Err(ag_core::Error::new(format!(
                        "--here needs a folder with an ag.toml, and {} has none",
                        cwd.display()
                    )));
                };
                sync::sync_project(&home, &project)?
            } else {
                sync::sync(&home)?
            };
            // The docs the sync pushed are checked too, diagrams and all,
            // from the files the sync listed, so no git command is added.
            if !plan {
                let mut checked = pushed.clone();
                checked.extend(docs_cmd::docs_of(&ag_core::screen::take_listed()));
                if here {
                    let project = current()?;
                    checked.retain(|(p, _)| p == &project);
                }
                checked.sort();
                checked.dedup();
                lines.extend(docs_cmd::outgoing_problems(&home, &checked));
            }
            lines
        }
        // Each line prints as soon as it is known, so a slow check never
        // leaves the screen empty.
        Command::Doctor => {
            doctor::report(&home, &cwd, &mut |line| println!("{line}"));
            Vec::new()
        }
        Command::Key { action } => return secrets_cmd::key(&home, action),
        Command::Secrets { action } => return secrets_cmd::secrets(&home, &cwd, action),
        Command::Devices { action } => return vault_cmd::devices(&home, action),
        Command::Guard
        | Command::Hook { .. }
        | Command::Update { .. }
        | Command::Config { .. }
        | Command::Worktree(_)
        | Command::Shell { .. }
        | Command::Migrate { .. }
        | Command::Server { .. }
        | Command::Remote { .. }
        | Command::Sessions
        | Command::Tasks { .. }
        | Command::Approvals { .. }
        | Command::Feedback { .. }
        | Command::Mail { .. }
        | Command::Run { .. }
        | Command::Runs { .. }
        | Command::Runner { .. } => {
            unreachable!("handled above")
        }
        Command::Hooks { action } => agents_cmd::hooks(&home, action)?,
        Command::Rules { action } => agents_cmd::rules(&home, &cwd, action)?,
        Command::Serve {
            listen,
            allow_hosts,
            pages_host,
            token,
        } => {
            let token = token.or_else(|| {
                std::env::var(serve::TOKEN_ENV)
                    .ok()
                    .filter(|t| !t.is_empty())
            });
            serve::serve(
                home,
                &listen,
                &allow_hosts,
                pages_host.as_deref(),
                token.as_deref(),
                None,
            )?;
            vec![]
        }
        Command::Sheets { action } => data_cmd::sheets(&home, &cwd, action)?,
        Command::Pages { action } => data_cmd::pages(&home, &cwd, action)?,
        Command::Data {
            action: DataAction::Hub(args),
        } => data_hub::run(args)?,
        Command::Data { action } => data_cmd::data(&home, &cwd, action)?,
        Command::Memory { action } => agents_cmd::memory(&home, &cwd, action)?,
        Command::Skills { action } if action.is_hub() => {
            hub_cmd::run(&hub_cmd::Hub::Store(&home), &cwd, action)?
        }
        Command::Skills { action } => agents_cmd::skills(&home, &cwd, action)?,
        Command::Comments {
            doc,
            user,
            project,
            action,
        } => docs_cmd::comments(&home, &cwd, &doc, user, project, action)?,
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

fn migrate_cmd(yes: bool, keep: bool) -> ag_core::Result<Outcome> {
    let cwd = std::env::current_dir()?;
    let exe = invoked_path();
    let store = ag_core::Home::locate()
        .ok()
        .filter(|home| home.settings().is_ok());
    let plan = migrate::plan(&cwd, exe.as_deref(), keep, store.as_ref())?;
    let mut lines = Vec::new();
    if plan.steps.is_empty() {
        lines.push("nothing to move: this project and this command already use ag".to_string());
    } else if yes {
        lines.extend(
            migrate::apply(&plan)?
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
