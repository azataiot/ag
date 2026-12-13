use crate::secrets_cmd;
use ag_core::docs::Listed;
use ag_core::user_settings::UserSettings;
use ag_core::{Home, Project, Result, datasets, pages, sheets};
use clap::{Args, Subcommand};
use std::path::{Path, PathBuf};

#[derive(Subcommand)]
pub enum SheetsAction {
    /// Write one tab from a CSV file, and add the tab to the sheet
    Set {
        name: String,
        #[arg(long)]
        tab: String,
        file: PathBuf,
    },
    /// Sheet names and their tabs, in order
    List,
    /// Print one tab as CSV
    Get {
        name: String,
        #[arg(long)]
        tab: String,
    },
}

#[derive(Args)]
pub struct KeepArgs {
    /// An existing path that holds the copy kept off the hub
    #[arg(long)]
    keep: Option<PathBuf>,
    /// Where the kept copy is, when it is not a path on this machine
    #[arg(long)]
    keep_note: Option<String>,
    /// Record a --keep copy in another form, such as an archive. Needs --keep-note
    #[arg(long)]
    keep_any: bool,
}

#[derive(Subcommand)]
pub enum DataAction {
    /// Upload a folder or file and pin the new revision
    Push {
        name: String,
        path: PathBuf,
        /// dataset or model, for a new repo. An existing one keeps its kind
        #[arg(long)]
        kind: Option<String>,
        #[command(flatten)]
        keep: KeepArgs,
    },
    /// Record a repo that is already on the hub
    Add {
        name: String,
        repo: String,
        #[arg(long, default_value = "dataset")]
        kind: String,
        #[arg(long)]
        revision: Option<String>,
        #[command(flatten)]
        keep: KeepArgs,
    },
    /// Download the pinned revision, by default into ./data/NAME
    Pull {
        name: String,
        #[arg(long)]
        to: Option<PathBuf>,
    },
    /// Datasets of this project and the state of their kept copies
    List,
}

#[derive(Subcommand)]
pub enum PagesAction {
    /// Copy an HTML file, or a folder with index.html, into the project's pages
    Add { name: String, path: PathBuf },
    /// Page names and sizes
    List,
}

pub fn sheets(home: &Home, cwd: &Path, action: SheetsAction) -> Result<Vec<String>> {
    let project = Project::find(cwd)?;
    match action {
        SheetsAction::Set { name, tab, file } => {
            let csv = std::fs::read_to_string(&file)
                .map_err(|e| ag_core::Error::new(format!("{}: {e}", file.display())))?;
            sheets::set(home, &project.name, &name, &tab, &csv)?;
            Ok(vec![format!("{name}: tab {tab} written")])
        }
        SheetsAction::List => Ok(warned(sheets::list(home, &project.name)?)
            .into_iter()
            .map(|s| format!("{}: {}", s.name, s.tabs.join(", ")))
            .collect()),
        SheetsAction::Get { name, tab } => {
            let csv = sheets::read_tab(home, &project.name, &name, &tab)?;
            std::io::Write::write_all(&mut std::io::stdout(), csv.as_bytes())?;
            Ok(vec![])
        }
    }
}

pub fn pages(home: &Home, cwd: &Path, action: PagesAction) -> Result<Vec<String>> {
    let project = Project::find(cwd)?;
    match action {
        PagesAction::Add { name, path } => {
            pages::add(home, &project.name, &name, &path)?;
            Ok(vec![format!("{name}: added")])
        }
        PagesAction::List => Ok(warned(pages::list(home, &project.name)?)
            .into_iter()
            .map(|p| format!("{} {} bytes", p.name, p.bytes))
            .collect()),
    }
}

pub fn data(home: &Home, cwd: &Path, action: DataAction) -> Result<Vec<String>> {
    let project = Project::find(cwd)?;
    if let DataAction::List = action {
        let machine = home.settings()?.machine;
        let listing = datasets::list(home, &project.name)?;
        let unreadable = listing
            .unreadable
            .into_iter()
            .map(|n| format!("{n}  unreadable: fix or remove its file in the store"));
        return Ok(listing
            .datasets
            .into_iter()
            .map(|d| {
                format!(
                    "{}  {}  {}  {}  {}",
                    d.name,
                    d.repo,
                    &d.revision[..d.revision.len().min(12)],
                    d.pushed_at,
                    datasets::keep_state(&d, &machine).label()
                )
            })
            .chain(unreadable)
            .collect());
    }
    let access = UserSettings::load()?.hub()?;
    let token_name = access.token_name.clone();
    let globals = secrets_cmd::globals(home, &project)?;
    if !globals.contains(&token_name) {
        return Err(ag_core::Error::new(format!(
            "this project does not use the hub token: run `ag secrets allow {token_name}` in it"
        )));
    }
    let token = ag_core::secrets::run::value(home, &project.name, &globals, &token_name)?
        .ok_or_else(|| {
            ag_core::Error::new(format!(
                "no {token_name} in the vault: set it with `ag secrets set --global {token_name}`"
            ))
        })?;
    let hub = datasets::hub(access, token);
    let keep_arg = |k: KeepArgs| datasets::KeepArg {
        path: k.keep,
        note: k.keep_note,
        any: k.keep_any,
    };
    match action {
        DataAction::Push {
            name,
            path,
            kind,
            keep,
        } => Ok(vec![datasets::push(
            home,
            &hub,
            &project.name,
            &name,
            &path,
            kind.as_deref(),
            &keep_arg(keep),
        )?]),
        DataAction::Add {
            name,
            repo,
            kind,
            revision,
            keep,
        } => Ok(vec![datasets::add(
            home,
            &hub,
            &project.name,
            &name,
            datasets::HubRepo {
                repo: &repo,
                kind: &kind,
                revision: revision.as_deref(),
            },
            &keep_arg(keep),
        )?]),
        DataAction::Pull { name, to } => Ok(vec![datasets::pull(
            home,
            &hub,
            &project.name,
            &project.root,
            &name,
            to.as_deref(),
        )?]),
        DataAction::List => unreachable!("handled above"),
    }
}

fn warned<T>(listing: Listed<T>) -> Vec<T> {
    for bad in &listing.unreadable {
        eprintln!("a3t: cannot read {bad}");
    }
    listing.items
}
