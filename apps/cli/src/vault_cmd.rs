// The vault on the ag server: `ag secrets`, `ag key`, `ag devices`, and
// `ag migrate --vault`, which moves the secrets of an old store's git vault
// there. Secrets live on the server only.

use crate::secrets_cmd::{self, Outcome, SecretsAction};
use ag_core::remote::Remote;
use ag_core::secrets::cache::{self, Vault};
use ag_core::secrets::crypto::Payload;
use ag_core::secrets::store::{self, BASE, Layer};
use ag_core::secrets::{crypto, device, dotenv, expiry, keys, run, stamp};
use ag_core::server::db::{DeviceKind, SecretKind};
use ag_core::{Error, Home, Project, Result};
use clap::Subcommand;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Subcommand)]
pub enum DevicesAction {
    /// List every device on the ag server and whether this machine trusts it
    List,
    /// Trust a device by signing its card, after checking its fingerprint
    Trust {
        id: i64,
        /// Its signing key's SHA256 fingerprint, as `ag devices` shows it on
        /// that machine
        #[arg(long)]
        fingerprint: String,
    },
    /// Stop sealing secrets to one of your devices. Rotate afterwards
    Revoke { id: i64 },
    /// Register the recovery key that `ag key recovery` stored, or an old
    /// store's, as a device of yours
    Recovery,
}

// Secrets and machine keys need an ag server, and every command that
// needs one says the same thing when there is none.
fn remote() -> Result<Remote> {
    crate::remote_cmd::require("secrets and machine keys live")
}

pub fn devices(action: Option<DevicesAction>) -> Result<Outcome> {
    let remote = remote()?;
    let vault = Vault::open(&remote)?;
    Ok(match action.unwrap_or(DevicesAction::List) {
        DevicesAction::List => list_devices(&vault)?.into(),
        DevicesAction::Trust { id, fingerprint } => {
            let trust = vault.trust()?;
            let Some(target) = trust.devices.iter().find(|d| d.id == id) else {
                return Err(Error::not_found(format!("no device {id} on the ag server")));
            };
            let found = device::fingerprint(&target.signer)?;
            if found != fingerprint.trim() {
                return Err(Error::new(format!(
                    "device {id} ({}) has the fingerprint {found}, not {}: not trusted",
                    target.label(),
                    fingerprint.trim()
                )));
            }
            let device = vault.vouch(id)?;
            vec![
                format!(
                    "{} (device {id}) is trusted by this machine now",
                    device.label()
                ),
                "run `ag secrets rotate` so the secrets it may read open there".to_string(),
            ]
            .into()
        }
        DevicesAction::Revoke { id } => {
            let device = remote.revoke_device(id)?;
            vec![
                format!(
                    "{} (device {id}) is revoked: nothing new is sealed to it",
                    device.label()
                ),
                "run `ag secrets rotate`, and change at their source the values it could read"
                    .to_string(),
            ]
            .into()
        }
        DevicesAction::Recovery => register_recovery(&vault, &stored_recovery()?)?.into(),
    })
}

// The public half of the recovery key this machine stored, or else of the
// one in an old store's git vault, which `ag migrate --vault` registers too.
fn stored_recovery() -> Result<String> {
    if let Some(public) = keys::recovery_public()? {
        return Ok(public);
    }
    let old = Home::locate()?
        .vault()
        .join("recipients")
        .join(keys::RECOVERY_TAG);
    std::fs::read_to_string(old)
        .map_err(|_| Error::new("there is no recovery key: run `ag key recovery` first"))
}

fn register_recovery(vault: &Vault, public: &str) -> Result<Vec<String>> {
    let device = vault.register_recovery(public)?;
    Ok(vec![
        format!(
            "the recovery key is device {} of {}",
            device.id, device.person
        ),
        "run `ag secrets rotate` so every secret also opens with it".to_string(),
    ])
}

// `ag key init`: this machine's key and signing key, made here if they are
// missing, and this machine registered as a device of its person on the
// server. A device that the person's other devices do not trust yet reads
// nothing until one of them vouches for it and rotates, so it says how.
pub fn key_init() -> Result<Vec<String>> {
    let remote = remote()?;
    let mut lines = keys::init(&remote.machine)?;
    let vault = Vault::open(&remote)?;
    let mine = vault.register()?;
    let print = device::fingerprint(&mine.signer)?;
    lines.push(format!(
        "this machine is device {} ({}) on {}, fingerprint {print}",
        mine.id,
        mine.label(),
        remote.url
    ));
    let trust = vault.trust()?;
    let others: Vec<_> = trust
        .devices
        .iter()
        .filter(|d| {
            d.person == vault.me
                && d.kind == DeviceKind::Device
                && d.revoked_at.is_none()
                && d.id != mine.id
        })
        .collect();
    if others.is_empty() {
        return Ok(lines);
    }
    let vouched = trust
        .devices
        .iter()
        .any(|d| d.id == mine.id && !d.vouched.is_empty());
    if !vouched {
        lines.push(format!(
            "your other devices do not trust this machine yet: on one of them run `ag devices trust {} --fingerprint {print}`, then `ag secrets rotate`",
            mine.id
        ));
    }
    let untrusted: Vec<String> = others
        .iter()
        .filter(|d| !trust.live.contains(&d.id))
        .map(|d| format!("{} (device {})", d.label(), d.id))
        .collect();
    if !untrusted.is_empty() {
        lines.push(format!(
            "this machine does not trust {} yet: check each with `ag devices`, then run `ag devices trust <id> --fingerprint <fingerprint>` here",
            untrusted.join(", ")
        ));
    }
    Ok(lines)
}

// `ag key recovery`: a new offline recovery key, stored in the keychain and
// registered on the server. An existing key is never replaced.
pub fn recovery(create: bool) -> Result<Vec<String>> {
    let remote = remote()?;
    let vault = Vault::open(&remote)?;
    if !create {
        return register_recovery(&vault, &stored_recovery()?);
    }
    let mut lines = keys::recovery()?;
    let public = keys::recovery_public()?
        .ok_or_else(|| Error::new("the recovery key was stored, but cannot be read back"))?;
    let registered = register_recovery(&vault, &public).map_err(|e| {
        Error::new(format!(
            "the recovery key is stored, but was not registered on the ag server: {e}. Run `ag devices recovery`"
        ))
    })?;
    lines.extend(registered);
    Ok(lines)
}

fn list_devices(vault: &Vault) -> Result<Vec<String>> {
    let trust = vault.trust()?;
    let mine = vault.this_device(&trust.devices).ok().map(|d| d.id);
    let mut lines = Vec::new();
    for d in &trust.devices {
        let state = if d.revoked_at.is_some() {
            "revoked"
        } else if trust.live.contains(&d.id) {
            "trusted"
        } else {
            "not trusted"
        };
        let kind = match d.kind {
            DeviceKind::Device => "",
            DeviceKind::Recovery => "  recovery key",
        };
        let this = if Some(d.id) == mine {
            "  (this machine)"
        } else {
            ""
        };
        let print = device::fingerprint(&d.signer).unwrap_or_else(|_| "?".to_string());
        let print = if d.kind == DeviceKind::Recovery {
            format!("added by {print}")
        } else {
            print
        };
        lines.push(format!(
            "{}  {}  {state}  {print}{kind}{this}",
            d.id,
            d.label()
        ));
    }
    if lines.is_empty() {
        lines.push("no devices yet: run `ag key init` on each machine".to_string());
    }
    Ok(lines)
}

fn layer(cwd: &Path, global: bool, env: Option<&str>) -> Result<Layer> {
    if global {
        return Ok(Layer::Global);
    }
    Layer::project(&Project::find(cwd)?.name, env)
}

fn read_payload(name: &str, file: Option<&Path>) -> Result<Payload> {
    Ok(match file {
        Some(path) => Payload::file(
            path.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .ok_or_else(|| Error::new("--file needs a file path"))?,
            std::fs::read(path)?,
        ),
        None => Payload::value(secrets_cmd::read_value(name)?),
    })
}

// `ag secrets` against the server.
pub fn secrets(cwd: &Path, action: SecretsAction) -> Result<Outcome> {
    let remote = remote()?;
    Ok(match action {
        SecretsAction::Set {
            name,
            target,
            file,
            until,
        } => {
            let layer = layer(cwd, target.global, target.env.as_deref())?;
            // The expiry is checked before the value, so a typo costs no
            // typing, and resolved after it, so "in 1h" counts from the write.
            let until = until.input(false);
            until.resolve(expiry::now())?;
            let payload = read_payload(&name, file.as_deref())?;
            let expires_at = until.resolve(expiry::now())?;
            Vault::open(&remote)?
                .set(&layer, &name, &payload, expires_at)?
                .into()
        }
        SecretsAction::Expiry {
            name,
            target,
            until,
            never,
        } => {
            let layer = layer(cwd, target.global, target.env.as_deref())?;
            vec![Vault::open(&remote)?.expiry(&layer, &name, &until.input(never))?].into()
        }
        SecretsAction::List { pattern } => {
            let project = Project::find(cwd).ok();
            let allowed = match &project {
                Some(p) => secrets_cmd::globals(p)?,
                None => Vec::new(),
            };
            let name = project.map(|p| p.name);
            Vault::open(&remote)?
                .list(name.as_deref(), pattern.as_deref(), &allowed)?
                .into()
        }
        // The list is the person's own, on the server, and the secret is
        // checked there too.
        SecretsAction::Allow { name } => {
            let project = Project::find(cwd)?;
            store::check_name(&name)?;
            let own = remote.list_secrets(None, Some(ag_core::server::db::GLOBAL))?;
            let mut versions: Vec<_> = own
                .versions
                .into_iter()
                .filter(|v| v.name == name && v.kind != SecretKind::Pin)
                .collect();
            versions.sort_by(|a, b| a.version.cmp(&b.version));
            if versions
                .last()
                .is_none_or(|v| v.kind == SecretKind::Deleted)
            {
                return Err(Error::new(format!(
                    "{name} is not set in the global layer: set it first with `ag secrets set --global {name}`"
                )));
            }
            let list =
                remote.change_allowed_globals(&project.name, std::slice::from_ref(&name), &[])?;
            vec![secrets_cmd::allow_line(
                list.changed,
                &format!("{} may use {name}", project.name),
            )]
            .into()
        }
        SecretsAction::Disallow { name } => {
            let project = Project::find(cwd)?;
            store::check_name(&name)?;
            let list =
                remote.change_allowed_globals(&project.name, &[], std::slice::from_ref(&name))?;
            secrets_cmd::disallowed(&project, &name, list.changed)
        }
        SecretsAction::Run {
            env,
            explain,
            keep_existing,
            command,
        } => {
            let project = Project::find(cwd)?;
            let globals = secrets_cmd::globals(&project)?;
            if let Some(notice) = project.allow_list_notice() {
                eprintln!("note: {notice}");
            }
            if explain {
                return Ok(Vault::open(&remote)?
                    .explain(&project.name, env.as_deref(), &globals, keep_existing)?
                    .into());
            }
            let guarded =
                crate::approvals_cmd::secrets_gate(&project, env.as_deref(), &command, true)?;
            let env_name = env.as_deref().unwrap_or(BASE);
            let fetched = Vault::open(&remote).and_then(|vault| {
                vault.fetch(&project.name, env_name, guarded, !globals.is_empty())
            });
            match fetched {
                Ok(()) => {}
                Err(e) if e.is_unreachable() => {
                    if guarded {
                        return Err(Error::permission(format!(
                            "the ag server cannot be reached, and the {env_name} secrets of {} are guarded: a guarded layer needs a fresh yes, so it never runs from this machine's copy",
                            project.name
                        )));
                    }
                    let at = Vault::offline(&project.name, env_name)?;
                    eprintln!(
                        "note: the ag server cannot be reached ({e}): running from this machine's copy, read at {} UTC",
                        stamp::from_millis(at * 1000)
                    );
                }
                Err(e) => return Err(e),
            }
            let code = run::run(
                &cache::cache_home()?,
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
        SecretsAction::History { name, target } => Vault::open(&remote)?
            .history(&layer(cwd, target.global, target.env.as_deref())?, &name)?
            .into(),
        SecretsAction::Use {
            name,
            version,
            target,
        } => vec![Vault::open(&remote)?.pin(
            &layer(cwd, target.global, target.env.as_deref())?,
            &name,
            &version,
        )?]
        .into(),
        SecretsAction::Delete { name, target } => vec![
            Vault::open(&remote)?
                .delete(&layer(cwd, target.global, target.env.as_deref())?, &name)?,
        ]
        .into(),
        SecretsAction::Import {
            file,
            target,
            check,
        } => {
            let layer = layer(cwd, target.global, target.env.as_deref())?;
            let text = std::fs::read_to_string(&file)
                .map_err(|e| Error::new(format!("cannot read {}: {e}", file.display())))?;
            let entries = dotenv::parse(&text)?;
            import(&Vault::open(&remote)?, &layer, &entries, check)?
        }
        SecretsAction::Rotate => Vault::open(&remote)?.rotate(None)?.into(),
        SecretsAction::CopyCheck { from } => {
            let check = remote.copy_check(&Project::find(cwd)?.name, &from)?;
            let ready = format!("ready to copy from {} to {}", check.from, check.to);
            if check.problems.is_empty() {
                vec![format!("{ready}: yes")].into()
            } else {
                Outcome {
                    lines: vec![format!("{ready}: no: {}", check.problems.join("; "))],
                    code: 1,
                }
            }
        }
    })
}

// A dotenv file into one layer: each name whose value differs from the
// one in use gets a new version. It prints counts, never a value.
fn import(vault: &Vault, layer: &Layer, entries: &[dotenv::Entry], check: bool) -> Result<Outcome> {
    let values: Vec<(&str, &str)> = entries
        .iter()
        .filter_map(|e| e.value.as_deref().map(|v| (e.name.as_str(), v)))
        .collect();
    let skipped = entries.len() - values.len();
    if values.is_empty() {
        return Err(Error::new("the file holds no value to import"));
    }
    for (name, value) in &values {
        store::check_name(name)?;
        if value.contains('\0') {
            return Err(Error::new(format!("{name}: a value must have no NUL byte")));
        }
    }
    // The values in use, read (and logged) once, to compare.
    match layer {
        Layer::Global => vault.fetch_own()?,
        Layer::Project { project, env } => vault.fetch(project, env, false, false)?,
    }
    let identity = keys::load_identity()?;
    let dir = layer.dir(vault.cache());
    let in_use = |name: &str| -> Result<Option<Vec<u8>>> {
        let item = dir.join(name);
        let Some(v) = store::current(&item)? else {
            return Ok(None);
        };
        if v.kind != store::Kind::Value {
            return Ok(None);
        }
        Ok(
            match crypto::open(&identity, &std::fs::read(item.join(&v.file))?)? {
                Payload::Value(bytes) => Some(bytes.to_vec()),
                Payload::File { .. } => None,
            },
        )
    };
    let mut differ = Vec::new();
    for (name, value) in &values {
        if in_use(name)?.as_deref() != Some(value.as_bytes()) {
            differ.push((*name, *value));
        }
    }
    let read = values.len();
    let unchanged = read - differ.len();
    let mut lines = Vec::new();
    if check {
        lines.extend(differ.iter().map(|(n, _)| format!("{n} differs")));
        lines.push(format!(
            "read {read}, skipped {skipped}, unchanged {unchanged}, differ {}",
            differ.len()
        ));
        return Ok(Outcome {
            code: if differ.is_empty() { 0 } else { 1 },
            lines,
        });
    }
    let mut notes = BTreeSet::new();
    for (name, value) in &differ {
        let set = vault.set(
            layer,
            name,
            &Payload::value(value.as_bytes().to_vec()),
            None,
        )?;
        notes.extend(set.into_iter().skip(1));
    }
    lines.extend(notes);
    lines.push(format!(
        "read {read}, skipped {skipped}, set {}, unchanged {unchanged}, on the ag server",
        differ.len()
    ));
    Ok(lines.into())
}

// `ag migrate --vault`: registers this machine as a device of its person,
// and copies the git vault's secrets to the server, each sealed again to
// the devices of the people who may write in its project. A version the
// server holds already is left as it is, so every machine may run it.
pub fn migrate(home: &Home, yes: bool) -> Result<Vec<String>> {
    let remote = remote()?;
    let vault = Vault::open(&remote)?;
    let local = cache::local_versions(home)?;
    let recovery =
        std::fs::read_to_string(home.vault().join("recipients").join(keys::RECOVERY_TAG)).ok();
    let mut scopes: BTreeMap<String, usize> = BTreeMap::new();
    for v in &local {
        let scope = match &v.layer {
            Layer::Global => format!("your own ({})", vault.me),
            Layer::Project { project, .. } => project.clone(),
        };
        *scopes.entry(scope).or_default() += 1;
    }
    if !yes {
        let mut lines = vec![
            "ag migrate --vault would:".to_string(),
            format!(
                "  register this machine ({}) as a device of {} on {}",
                remote.machine, vault.me, remote.url
            ),
        ];
        if recovery.is_some() {
            lines.push("  register the vault's recovery key as a device".to_string());
        }
        for (scope, count) in &scopes {
            lines.push(format!(
                "  copy {count} version(s) of {scope} secrets, sealed again to the devices that may read them"
            ));
        }
        match home.all_allowed_globals() {
            Ok(lists) if !lists.is_empty() => lines.push(format!(
                "  add the store's lists of the global secrets that {} may use to your own lists on the server",
                lists.keys().cloned().collect::<Vec<_>>().join(", ")
            )),
            Ok(_) => {}
            Err(e) => lines.push(format!("  not copy the store's allow lists: {e}")),
        }
        lines
            .push("nothing changed yet: run it again with --yes to make these changes".to_string());
        return Ok(lines);
    }
    let mut lines = Vec::new();
    let mine = vault.register()?;
    lines.push(format!(
        "this machine is device {} ({}), fingerprint {}",
        mine.id,
        mine.label(),
        device::fingerprint(&mine.signer)?
    ));
    if let Some(text) = &recovery {
        match vault.register_recovery(text) {
            Ok(d) => lines.push(format!("the recovery key is device {}", d.id)),
            Err(e) => lines.push(format!("the recovery key was not registered: {e}")),
        }
    }
    let trust = vault.trust()?;
    let mut sealing = BTreeMap::new();
    let mut sent = 0;
    let mut kept = 0;
    let mut failed: BTreeSet<String> = BTreeSet::new();
    // The pins the server already holds, so a second run adds none.
    let mut pinned: BTreeMap<(Option<String>, String, String), Option<String>> = BTreeMap::new();
    let mut held: BTreeMap<Option<String>, BTreeSet<(String, String, String)>> = BTreeMap::new();
    for v in &local {
        let (project, env) = match &v.layer {
            Layer::Global => (None, ag_core::server::db::GLOBAL.to_string()),
            Layer::Project { project, env } => (Some(project.clone()), env.clone()),
        };
        if v.kind == SecretKind::Pin {
            let key = (project.clone(), env.clone(), v.name.clone());
            if !pinned.contains_key(&key) {
                let newest = remote
                    .list_secrets(project.as_deref(), Some(&env))
                    .ok()
                    .and_then(|l| {
                        l.versions
                            .into_iter()
                            .filter(|s| {
                                s.env == env && s.name == v.name && s.kind == SecretKind::Pin
                            })
                            .max_by(|a, b| a.version.cmp(&b.version))
                    })
                    .and_then(|s| s.target);
                pinned.insert(key.clone(), newest);
            }
            if pinned[&key] == v.target {
                kept += 1;
                continue;
            }
        }
        let scope = project
            .clone()
            .unwrap_or_else(|| format!("your own ({})", vault.me));
        if failed.contains(&scope) {
            continue;
        }
        // Versions another machine already copied are not opened again: this
        // machine may not hold the key they were sealed to.
        if v.kind != SecretKind::Pin {
            if !held.contains_key(&project) {
                let names = remote
                    .list_secrets(project.as_deref(), None)
                    .map(|l| {
                        l.versions
                            .into_iter()
                            .map(|s| (s.env, s.name, s.version))
                            .collect::<BTreeSet<_>>()
                    })
                    .unwrap_or_default();
                held.insert(project.clone(), names);
            }
            if held[&project].contains(&(env.clone(), v.name.clone(), v.version.clone())) {
                kept += 1;
                continue;
            }
        }
        match vault.upload(v, &trust, &mut sealing) {
            Ok(true) => sent += 1,
            Ok(false) => kept += 1,
            Err(e) => {
                lines.push(format!("{scope}: not copied: {e}"));
                failed.insert(scope);
            }
        }
    }
    lines.push(format!(
        "copied {sent} version(s) to the server, {kept} were there already"
    ));
    lines.extend(Vault::sealing_note(&sealing));
    lines.extend(copy_allow_lists(home, &remote));
    if !failed.is_empty() {
        lines.push(
            "not every secret was copied: fix the above and run `ag migrate --vault --yes` again"
                .to_string(),
        );
        return Ok(lines);
    }
    lines.push(
        "the secrets are on the ag server now. The git vault stays as it was, as a backup"
            .to_string(),
    );
    Ok(lines)
}

// Adds the store's lists of the global secrets each project may use to the
// person's own lists on the server: a union, so every machine may run it and
// none undoes another's. A list that cannot go is named, and the move goes
// on: its project's secrets are the server's to give anyway.
fn copy_allow_lists(home: &Home, remote: &Remote) -> Vec<String> {
    let lists = match home.all_allowed_globals() {
        Ok(lists) => lists,
        Err(e) => return vec![format!("the store's allow lists were not copied: {e}")],
    };
    let mut lines = Vec::new();
    let mut added = Vec::new();
    for (project, names) in &lists {
        match remote.change_allowed_globals(project, names, &[]) {
            Ok(list) if list.changed => added.push(project.clone()),
            Ok(_) => {}
            Err(e) => lines.push(format!("the allow list of {project} was not copied: {e}")),
        }
    }
    if !lists.is_empty() {
        lines.insert(
            0,
            if added.is_empty() {
                "the store's allow lists were on the server already".to_string()
            } else {
                format!(
                    "added the store's allow lists of {} to your own lists on the server",
                    added.join(", ")
                )
            },
        );
    }
    lines
}

// The global secrets that this person lets a project use, from the server,
// or from this machine's copy of the last answer when it cannot be reached.
pub fn allowed_globals(project: &str) -> Result<Vec<String>> {
    Ok(remote()?.allowed_globals(project)?.names)
}

// One text secret of a project, for ag's own use, such as the hub token.
pub fn value(project: &Project, name: &str) -> Result<Option<String>> {
    let globals = secrets_cmd::globals(project)?;
    cache::value(&remote()?, &project.name, &globals, name)
}
