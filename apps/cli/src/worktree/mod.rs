// `ag worktree` (alias `ag wt`): list, add, copy, enter and remove the git
// worktrees of the current repository. It came from w3,
// the former worktree tool, which it replaces; the JSON envelope, the
// settings and the exit codes are w3's, so scripts written for w3 keep
// working with `ag worktree` in place of `w3`.

mod add;
mod cd;
pub mod complete;
mod config;
mod current;
mod filter;
mod output;
mod picker;
mod render;
mod slim;

use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use clap::{Args, Subcommand};
use clap_complete::ArgValueCandidates;
use serde_json::json;

use ag_core::worktree as wt;
use config::{Format, Layer, Settings};
use output::{Output, failure};
use render::{Column, Field, Row, parse_list};

#[derive(Args)]
pub struct WorktreeArgs {
    #[arg(
        long,
        global = true,
        value_name = "table|plain|json",
        help = "Output format; JSON never prompts"
    )]
    format: Option<Format>,
    #[command(subcommand)]
    command: WorktreeCommand,
}

#[derive(Subcommand)]
enum WorktreeCommand {
    #[command(
        visible_alias = "ls",
        about = "List the worktrees of the current repository"
    )]
    List(ListArgs),
    #[command(about = "Create a worktree on a new branch and print its path")]
    Add(AddArgs),
    #[command(
        about = "Copy the current worktree, changes included, onto a new branch and print its path"
    )]
    Cp(CpArgs),
    #[command(
        about = "Print the path of one worktree, from a pattern or a picker. Loaded with `ag shell`, it changes directory"
    )]
    Cd(CdArgs),
    #[command(
        visible_alias = "rm",
        about = "Remove one worktree by exact name, branch, or path; keep its branch"
    )]
    Remove(RemoveArgs),
    #[command(
        about = "Delete the ignored build and dependency folders of kept worktrees, keeping their code; shows what it would delete unless --yes"
    )]
    Slim(slim::SlimArgs),
    #[command(about = "Keep a worktree out of slim")]
    Pin(slim::MarkArgs),
    #[command(about = "Let slim take a pinned worktree again")]
    Unpin(slim::MarkArgs),
    #[command(
        about = "Restore a worktree's dependencies: the [git.worktree.slim] warm commands, or the install its lockfiles call for"
    )]
    Warm(slim::MarkArgs),
}

#[derive(Args)]
struct RemoveArgs {
    #[arg(value_name = "TARGET", add = ArgValueCandidates::new(complete::pattern_candidates))]
    target: String,
    #[arg(
        long,
        help = "Discard local changes and ignored files; protected worktrees are still refused"
    )]
    force: bool,
}

#[derive(Args)]
struct CdArgs {
    #[arg(
        value_name = "PATTERN",
        add = ArgValueCandidates::new(complete::pattern_candidates),
        help = "Keep the worktrees whose name or branch matches this regex, case-insensitive unless it has an uppercase letter"
    )]
    pattern: Option<String>,
}

#[derive(Args)]
struct CpArgs {
    #[arg(value_name = "NAME", help = "New branch and directory name")]
    name: String,
    #[arg(
        long,
        value_name = "TEMPLATE",
        help = "Where the worktree goes, default ~/.worktrees/{repo}/{name}"
    )]
    path: Option<String>,
    #[arg(
        long,
        value_name = "FILE",
        help = "Include file relative to the main checkout, default .worktreeinclude, empty copies nothing"
    )]
    include: Option<String>,
}

#[derive(Args)]
struct AddArgs {
    #[arg(value_name = "NAME", help = "New branch and directory name")]
    name: String,
    #[arg(
        short = 'b',
        long,
        value_name = "BRANCH",
        add = ArgValueCandidates::new(complete::branch_candidates),
        help = "Check out this existing branch instead of creating NAME"
    )]
    branch: Option<String>,
    #[arg(
        long,
        value_name = "REF",
        conflicts_with = "branch",
        help = "Start the new branch here, default HEAD"
    )]
    base: Option<String>,
    #[arg(
        long,
        value_name = "TEMPLATE",
        help = "Where the worktree goes, default ~/.worktrees/{repo}/{name}"
    )]
    path: Option<String>,
    #[arg(
        long,
        value_name = "FILE",
        help = "Include file relative to the main checkout, default .worktreeinclude, empty copies nothing"
    )]
    include: Option<String>,
}

#[derive(Args)]
struct ListArgs {
    #[arg(
        long,
        help = "Inspect dirty state and local upstream divergence for each worktree"
    )]
    status: bool,
    #[arg(
        value_name = "PATTERN",
        add = ArgValueCandidates::new(complete::pattern_candidates),
        help = "Keep the rows whose name or branch matches this regex, case-insensitive unless it has an uppercase letter"
    )]
    pattern: Option<String>,
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u8).range(1..=40), help = "SHA characters in table and plain output, default 8")]
    head_length: Option<u8>,
    #[arg(
        long,
        value_name = "LIST",
        help = "Columns for table and plain output, comma-separated: name, branch, head, state, path"
    )]
    columns: Option<String>,
    #[arg(
        long,
        value_name = "LIST",
        help = "Fields for json output, comma-separated: path, head, branch, bare, locked, prunable, current, status"
    )]
    fields: Option<String>,
}

// Whether the arguments name `worktree` (or `wt`) as the command: a parse
// error there is reported in the JSON envelope when JSON is asked for.
pub fn names_worktree(args: &[OsString]) -> bool {
    args.iter()
        .skip(1)
        .filter_map(|arg| arg.to_str())
        .find(|arg| !arg.starts_with('-'))
        .is_some_and(|arg| arg == "worktree" || arg == "wt")
}

// A parse error of `ag worktree`, written as w3 wrote it: in the envelope
// with JSON, as clap's own message without. Help and version exit 0.
pub fn parse_error(args: &[OsString], error: &clap::Error) -> ExitCode {
    let mut output = Output::new(args);
    let code = error.exit_code() as u8;
    if !output.json {
        let _ = error.print();
        return code.into();
    }
    let failure = if code == 0 {
        output.data = json!({"text": error.to_string()});
        None
    } else {
        Some(failure("invalid_arguments", error.to_string(), json!({})))
    };
    if output.finish(failure.as_ref()).is_ok() {
        code.into()
    } else {
        ExitCode::FAILURE
    }
}

pub fn run(args: WorktreeArgs, argv: &[OsString]) -> ExitCode {
    let mut output = Output::new(argv);
    if let Some(format) = args.format {
        output.json = format == Format::Json;
    }
    let result = match args.command {
        WorktreeCommand::List(list_args) => list(list_args, args.format, &mut output),
        WorktreeCommand::Add(add_args) => add(add_args, &mut output),
        WorktreeCommand::Cp(cp_args) => cp(cp_args, &mut output),
        WorktreeCommand::Cd(cd_args) => cd(cd_args, &mut output),
        WorktreeCommand::Remove(remove_args) => remove(remove_args, &mut output),
        WorktreeCommand::Slim(slim_args) => slim::slim(slim_args, &mut output),
        WorktreeCommand::Pin(mark_args) => slim::pin(mark_args, true, &mut output),
        WorktreeCommand::Unpin(mark_args) => slim::pin(mark_args, false, &mut output),
        WorktreeCommand::Warm(mark_args) => slim::warm(mark_args, &mut output),
    };
    let failed = result.is_err();
    let written = output.finish(result.as_ref().err());
    u8::from(failed || written.is_err()).into()
}

const CD_COLUMNS: [Column; 3] = [Column::Name, Column::Branch, Column::Path];
const CD_SEARCH_COLUMNS: [Column; 2] = [Column::Name, Column::Branch];
const CANCELLED: i32 = 130;

fn cd(args: CdArgs, output: &mut Output) -> anyhow::Result<()> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    let matcher = args
        .pattern
        .as_deref()
        .map(|pattern| {
            filter::matcher(pattern).map_err(|error| format!("pattern {pattern}: {error}"))
        })
        .transpose()
        .map_err(anyhow::Error::msg)?;
    let worktrees = wt::list(&cwd)?;
    let current = current::current_index(&worktrees, &cwd);
    let rows = cd::candidates(&worktrees, current, matcher.as_ref());
    let home = std::env::home_dir();
    let labels = render::labels(&rows, &CD_COLUMNS, 0, home.as_deref());
    let picked = match rows.len() {
        0 => {
            return Err(failure(
                "worktree_not_found",
                match &args.pattern {
                    Some(pattern) => format!("no worktree matches {pattern}"),
                    None => "no worktree to go to".into(),
                },
                json!({}),
            ));
        }
        1 => 0,
        count
            if output.json
                || !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) =>
        {
            let scope = match &args.pattern {
                Some(pattern) => format!("match {pattern}, refine the pattern"),
                None => "in the repository, give a pattern".to_string(),
            };
            let candidates = render::records(&rows, &[Field::Path, Field::Branch]);
            return Err(failure(
                "ambiguous_worktree",
                format!(
                    "{count} worktrees {scope} or pick on a terminal:\n{}",
                    labels.join("\n")
                ),
                json!({"candidates": candidates}),
            ));
        }
        _ => {
            let entries = render::labels(&rows, &CD_SEARCH_COLUMNS, 0, None)
                .into_iter()
                .zip(&labels)
                .map(|(searchable, label)| picker::Entry {
                    label: label.clone(),
                    search_end: searchable.chars().count(),
                })
                .collect();
            let start = rows.iter().position(|row| row.current).unwrap_or(0);
            match picker::pick(entries, start).context("cannot draw the picker")? {
                Some(index) => index,
                None => std::process::exit(CANCELLED),
            }
        }
    };
    let path = &rows[picked].worktree.path;
    output.data = json!({"path": path.to_string_lossy()});
    if !output.json {
        println!("{}", path.display());
        if wt::slim::slimmed(path) {
            eprintln!(
                "{} was slimmed; `ag wt warm` restores its dependencies",
                render::name(path)
            );
        }
    }
    Ok(())
}

fn list(args: ListArgs, format: Option<Format>, output: &mut Output) -> anyhow::Result<()> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    let flags = Layer {
        format,
        head_length: args.head_length.map(usize::from),
        columns: args
            .columns
            .as_deref()
            .map(|text| parse_list::<Column>(text).map_err(|error| format!("--columns: {error}")))
            .transpose()
            .map_err(anyhow::Error::msg)?,
        fields: args
            .fields
            .as_deref()
            .map(|text| parse_list::<Field>(text).map_err(|error| format!("--fields: {error}")))
            .transpose()
            .map_err(anyhow::Error::msg)?,
        ..Layer::default()
    };
    let mut settings = settings(flags, &cwd)
        .map_err(|message| failure("invalid_configuration", message, json!({})))?;
    output.json = settings.mode(std::io::stdout().is_terminal()) == Format::Json;
    if args.status && !settings.fields.contains(&Field::Status) {
        settings.fields.push(Field::Status);
    }
    let inspect = args.status || (output.json && settings.fields.contains(&Field::Status));
    let matcher = args
        .pattern
        .as_deref()
        .map(|pattern| {
            filter::matcher(pattern).map_err(|error| format!("pattern {pattern}: {error}"))
        })
        .transpose()
        .map_err(anyhow::Error::msg)?;
    let worktrees = wt::list(&cwd)?;
    let current = current::current_index(&worktrees, &cwd);
    let rows: Vec<Row> = worktrees
        .iter()
        .enumerate()
        .filter(|(_, worktree)| {
            matcher
                .as_ref()
                .is_none_or(|regex| filter::matches(regex, worktree))
        })
        .map(|(index, worktree)| Row {
            worktree,
            current: Some(index) == current,
            status: inspect.then(|| {
                if worktree.bare || worktree.prunable.is_some() {
                    Err("bare or prunable worktree".into())
                } else {
                    wt::status(&worktree.path)
                        .map(|mut status| {
                            status.pinned = wt::slim::pinned(&worktree.path);
                            status.slimmed = wt::slim::slimmed(&worktree.path);
                            status
                        })
                        .map_err(|error| error.to_string())
                }
            }),
        })
        .collect();
    let mode = settings.mode(std::io::stdout().is_terminal());
    if rows.is_empty() && mode == Format::Table {
        return Ok(());
    }
    if output.json {
        output.data = json!({"worktrees": render::records(&rows, &settings.fields)});
        return Ok(());
    }
    let rendered = match mode {
        Format::Table => {
            let home = std::env::home_dir();
            render::table(
                &rows,
                settings.columns_for(mode),
                settings.head_length,
                home.as_deref(),
            )
        }
        Format::Plain => render::plain(&rows, settings.columns_for(mode), settings.head_length),
        Format::Json => render::json(&rows, &settings.fields),
    };
    print!("{rendered}");
    Ok(())
}

fn remove(args: RemoveArgs, output: &mut Output) -> anyhow::Result<()> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    let worktrees = wt::list(&cwd)?;
    let worktree = resolve_target(&worktrees, &cwd, &args.target)?;
    wt::remove_checked(&cwd, &worktree.path, args.force)?;
    output.data = json!({"path": worktree.path.to_string_lossy(), "branch": worktree.branch, "branch_deleted": false, "forced": args.force});
    if !output.json {
        println!("{}", worktree.path.display());
    }
    Ok(())
}

// One worktree by exact name, branch, or path, as `remove` takes it.
fn resolve_target<'a>(
    worktrees: &'a [wt::Worktree],
    cwd: &Path,
    target: &str,
) -> anyhow::Result<&'a wt::Worktree> {
    let path = cwd.join(target).canonicalize().ok();
    let matches: Vec<_> = worktrees
        .iter()
        .filter(|worktree| {
            render::name(&worktree.path) == target
                || worktree.branch.as_deref() == Some(target)
                || worktree.path == Path::new(target)
                || path
                    .as_ref()
                    .is_some_and(|path| worktree.path.canonicalize().ok().as_ref() == Some(path))
        })
        .collect();
    match matches.as_slice() {
        [worktree] => Ok(*worktree),
        [] => Err(failure(
            "worktree_not_found",
            format!("no worktree matches {target}"),
            json!({}),
        )),
        _ => Err(failure(
            "ambiguous_worktree",
            "multiple worktrees match; supply an absolute path",
            json!({
                "candidates": matches.iter().map(|worktree| json!({"path": worktree.path.to_string_lossy(), "branch": worktree.branch})).collect::<Vec<_>>()
            }),
        )),
    }
}

fn add(args: AddArgs, output: &mut Output) -> anyhow::Result<()> {
    wt::validate_name(&args.name)?;
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    let flags = Layer {
        worktree_path: args.path,
        worktree_include: args.include,
        add_base: args.base,
        ..Layer::default()
    };
    let settings = settings(flags, &cwd)
        .map_err(|message| failure("invalid_configuration", message, json!({})))?;
    let worktrees = wt::list(&cwd)?;
    let main = main_checkout(&worktrees)?;
    let target = target(&settings, main, &args.name)?;
    let branch = match &args.branch {
        Some(existing) => wt::Branch::Existing(existing),
        None => wt::Branch::New(&args.name),
    };
    wt::add(&cwd, &target, branch, settings.add_base.as_deref())?;
    output.data = json!({"path": target.to_string_lossy(), "branch": args.branch.as_deref().unwrap_or(&args.name), "copied": [], "skipped": []});
    let copy = (|| {
        if !settings.worktree_include.is_empty() {
            let files = wt::included_files(&main.path, Path::new(&settings.worktree_include))?;
            copy_from(&main.path, &target, &files, output)?;
        }
        Ok(())
    })();
    if let Err(error) = copy {
        let new_branch = args.branch.is_none().then_some(args.name.as_str());
        return Err(rollback(&cwd, &target, new_branch, error, output));
    }
    link_store(&target, output);
    if !output.json {
        println!("{}", target.display());
    }
    Ok(())
}

fn cp(args: CpArgs, output: &mut Output) -> anyhow::Result<()> {
    wt::validate_name(&args.name)?;
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    let flags = Layer {
        worktree_path: args.path,
        worktree_include: args.include,
        ..Layer::default()
    };
    let settings = settings(flags, &cwd)
        .map_err(|message| failure("invalid_configuration", message, json!({})))?;
    let worktrees = wt::list(&cwd)?;
    let main = main_checkout(&worktrees)?;
    let source = current::current_index(&worktrees, &cwd)
        .map(|index| &worktrees[index])
        .ok_or_else(|| anyhow::anyhow!("not inside a worktree"))?;
    let target = target(&settings, main, &args.name)?;
    wt::add(
        &cwd,
        &target,
        wt::Branch::New(&args.name),
        Some(&source.head),
    )?;
    output.data = json!({"path": target.to_string_lossy(), "branch": args.name, "copied": [], "skipped": [], "snapshot": "best_effort"});
    if let Err(error) = carry(
        &source.path,
        &main.path,
        &target,
        &settings.worktree_include,
        output,
    ) {
        return Err(rollback(&cwd, &target, Some(&args.name), error, output));
    }
    link_store(&target, output);
    if !output.json {
        println!("{}", target.display());
    }
    Ok(())
}

// A new worktree of a project gets the links that `ag init` makes, so an
// agent working there finds the project's docs and rules. It is best effort:
// a machine with neither a store nor an ag server, or a worktree with no
// project file, gets none, and a link that fails is a warning, never a
// failed add.
fn link_store(target: &Path, output: &mut Output) {
    output.data["linked"] = json!([]);
    output.data["warnings"] = json!([]);
    let Ok(home) = ag_core::Home::locate() else {
        return;
    };
    // A machine that uses an ag server needs no store for the ./a3t link;
    // its rules come from the server at the session start.
    let server = !matches!(ag_core::remote::Remote::configured(), Ok(None));
    if !server && !home.root.join(".git").exists() {
        return;
    }
    let project = match ag_core::Project::find_optional(target) {
        Ok(Some(project)) if project.root.starts_with(target) => project,
        Ok(_) => return,
        Err(error) => return warn(output, format!("not linked: {error}")),
    };
    let mut linked = Vec::new();
    match ag_core::init::init(&home, &project, server) {
        Ok(_) => linked.push(format!("./{}", ag_core::init::LINK_NAME)),
        Err(error) => return warn(output, format!("not linked: {error}")),
    }
    if !server {
        store_links(&home, &project, &mut linked, output);
    }
    if !output.json {
        for link in &linked {
            eprintln!("linked {link}");
        }
    }
    output.data["linked"] = json!(linked);
}

// The links that come from a store: the project's rules and its worktree
// include file.
fn store_links(
    home: &ag_core::Home,
    project: &ag_core::Project,
    linked: &mut Vec<String>,
    output: &mut Output,
) {
    match ag_core::rules::link(home, project) {
        Ok(true) => linked.push(format!("./{}", ag_core::rules::FILE)),
        Ok(false) => {}
        Err(error) => warn(
            output,
            format!("{} not linked: {error}", ag_core::rules::FILE),
        ),
    }
    let include = ag_core::worktree_include::LINK.link_name;
    match ag_core::worktree_include::link(home, project) {
        Ok(true) => linked.push(format!("./{include}")),
        Ok(false) => {}
        Err(error) => warn(output, format!("{include} not linked: {error}")),
    }
}

fn warn(output: &mut Output, message: String) {
    if !output.json {
        eprintln!("warning: {message}");
    }
    output.data["warnings"]
        .as_array_mut()
        .expect("warnings initialized")
        .push(json!(message));
}

fn rollback(
    repo: &Path,
    target: &Path,
    new_branch: Option<&str>,
    error: anyhow::Error,
    output: &mut Output,
) -> anyhow::Error {
    output.data["rollback"] =
        json!({"ok": false, "worktree_removed": false, "branch_deleted": false});
    if let Err(failure) = wt::remove(repo, target) {
        return output::failure(
            "rollback_failed",
            format!(
                "{error:#}; rollback failed: {failure}; worktree may remain at {}; branch {} retained",
                target.display(),
                new_branch.unwrap_or("(pre-existing)")
            ),
            json!({"cause": format!("{error:#}"), "cleanup_error": failure.to_string()}),
        );
    }
    output.data["rollback"]["worktree_removed"] = json!(true);
    if let Some(branch) = new_branch
        && let Err(failure) = wt::delete_branch(repo, branch)
    {
        return output::failure(
            "rollback_failed",
            format!(
                "{error:#}; rollback failed: {failure}; worktree removed; branch {branch} may remain"
            ),
            json!({"cause": format!("{error:#}"), "cleanup_error": failure.to_string()}),
        );
    }
    output.data["rollback"]["ok"] = json!(true);
    output.data["rollback"]["branch_deleted"] = json!(new_branch.is_some());
    failure("copy_failed", format!("{error:#}"), json!({}))
}

fn carry(
    source: &Path,
    main: &Path,
    target: &Path,
    include: &str,
    output: &mut Output,
) -> anyhow::Result<()> {
    let staged = wt::changes(source, wt::Changes::Staged)?;
    wt::apply(target, &staged, wt::Apply::Index)?;
    let unstaged = wt::changes(source, wt::Changes::Unstaged)?;
    wt::apply(target, &unstaged, wt::Apply::WorkingTree)?;
    copy_from(source, target, &wt::untracked_files(source)?, output)?;
    if !include.is_empty() {
        let files = wt::included_files(source, &main.join(include))?;
        copy_from(source, target, &files, output)?;
    }
    Ok(())
}

fn main_checkout(worktrees: &[wt::Worktree]) -> anyhow::Result<&wt::Worktree> {
    let main = worktrees
        .first()
        .ok_or_else(|| anyhow::anyhow!("no worktree found"))?;
    if main.bare {
        anyhow::bail!("the main checkout is bare, there is nothing to copy from");
    }
    Ok(main)
}

fn target(settings: &Settings, main: &wt::Worktree, name: &str) -> anyhow::Result<PathBuf> {
    let repo = add::directory_name(&main.path.file_name().unwrap_or_default().to_string_lossy())
        .map_err(anyhow::Error::msg)?;
    let directory = add::directory_name(name).map_err(anyhow::Error::msg)?;
    let home = std::env::home_dir();
    let target = add::target_path(&settings.worktree_path, home.as_deref(), &repo, &directory)
        .map_err(anyhow::Error::msg)?;
    if target.exists() {
        anyhow::bail!("{} exists", target.display());
    }
    Ok(target)
}

fn copy_from(
    source: &Path,
    target: &Path,
    files: &[PathBuf],
    output: &mut Output,
) -> anyhow::Result<()> {
    let mut copied = Vec::new();
    let mut skipped = Vec::new();
    for file in files {
        let report = add::copy_included(source, target, std::slice::from_ref(file))
            .map_err(anyhow::Error::msg)?;
        for (key, paths) in [("copied", &report.copied), ("skipped", &report.skipped)] {
            for path in paths {
                output.data[key]
                    .as_array_mut()
                    .expect("copy report initialized")
                    .push(json!(path.to_string_lossy()));
            }
        }
        copied.extend(report.copied);
        skipped.extend(report.skipped);
    }
    if !output.json {
        for file in copied {
            eprintln!("copied {}", file.display());
        }
        for file in skipped {
            eprintln!("skipped {}: not a regular file", file.display());
        }
    }
    Ok(())
}

// The settings, each layer over the one before: the defaults, w3's user
// file, the `[wt]` table of ag's user settings, the project file's legacy
// `[w3]` table, its `[git.worktree]` table, the W3_* variables, the
// A3T_WT_* variables, and the flags.
fn settings(flags: Layer, cwd: &Path) -> Result<Settings, String> {
    let legacy_user = config::legacy_user_file(
        std::env::var("XDG_CONFIG_HOME").ok().as_deref(),
        std::env::home_dir().as_deref(),
    )
    .map(|path| config::load_user_file(&path))
    .transpose()?
    .unwrap_or_default();
    let user = match ag_core::user_settings::file() {
        Ok(path) => config::load_ag_user_file(&path)?,
        Err(_) => Layer::default(),
    };
    let (legacy_repo, repo) = match config::repo_file(cwd) {
        Some(path) => (
            config::load_repo_file(&path)?,
            config::load_git_worktree(&path)?,
        ),
        None => (Layer::default(), Layer::default()),
    };
    let legacy_env = config::from_env(&config::LEGACY_ENV, |name| std::env::var(name).ok())?;
    let env = config::from_env(&config::ENV, |name| std::env::var(name).ok())?;
    Ok(config::resolve(&[
        legacy_user,
        user,
        legacy_repo,
        repo,
        legacy_env,
        env,
        flags,
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn names_worktree_reads_the_first_word() {
        assert!(names_worktree(&args(&["ag", "worktree", "list"])));
        assert!(names_worktree(&args(&["ag", "wt", "--format", "json"])));
        assert!(!names_worktree(&args(&["ag", "docs", "worktree"])));
        assert!(!names_worktree(&args(&["ag"])));
    }
}
