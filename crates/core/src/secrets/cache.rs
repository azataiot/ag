// The vault of a machine whose secrets live on an ag server.
//
// `ag migrate --vault` turns it on: it registers the machine as a device of
// its person and copies the git vault's secrets up. From then on every
// `ag secrets` command works against the server, and nothing reaches the
// vault's git repo.
//
// What a machine reads keeps the vault's own layout under ~/.ag/vault-cache,
// as ciphertext only: global/<NAME>/<version> for the person's own secrets
// and projects/<p>/<env>/<NAME>/<version>. So `ag secrets run` resolves and
// decrypts exactly as it does with the git vault, and runs from that copy
// when the server cannot be reached, for a layer that no approval rule
// guards. Every version is checked against the signature of a device this
// machine trusts before it enters the copy, and the copy remembers each
// scope's revision, so an older answer from the server is refused.

use super::crypto::{self, Payload};
use super::device::{self, DeviceCard};
use super::expiry::{self, ExpiryInput};
use super::store::{self, BASE, Layer};
use super::{keys, stamp};
use crate::remote::Remote;
use crate::server::db::{
    Device, DeviceKind, ExpiryChange, GLOBAL, NewDevice, NewSecretVersion, RECOVERY, Rotation,
    SecretKind, SecretVersion, SecretsOfEnv, encode_ciphertext,
};
use crate::{Error, Home, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;

const MODE: &str = "vault";
const ON_SERVER: &str = "server";
const CACHE: &str = "vault-cache";
const META: &str = "meta.json";

// True when this machine's secrets live on its ag server.
pub fn on_server() -> bool {
    crate::remote::dir()
        .ok()
        .and_then(|dir| std::fs::read_to_string(dir.join(MODE)).ok())
        .is_some_and(|t| t.trim() == ON_SERVER)
}

pub fn set_on_server() -> Result<()> {
    let dir = crate::remote::dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| Error::io(&dir, e))?;
    crate::fs_util::write_atomic(
        &dir.join(MODE),
        format!("{ON_SERVER}\n").as_bytes(),
        Some(0o644),
        true,
    )
}

// The copy's root, laid out as a store, so its vault() is the copy.
pub fn cache_home() -> Result<Home> {
    Ok(Home {
        root: crate::remote::dir()?.join(CACHE),
    })
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Meta {
    #[serde(default)]
    url: String,
    // The newest revision of each scope this machine has read.
    #[serde(default)]
    revisions: BTreeMap<String, i64>,
    // Each layer in the copy: p/<project>/<env> or u/<person>/global.
    #[serde(default)]
    layers: BTreeMap<String, LayerMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LayerMeta {
    read_at: i64,
    guarded: bool,
}

fn layer_key(scope: &str, env: &str) -> String {
    format!("{scope}/{env}")
}

// Where a layer lives on the server: a project, or the caller's own.
fn place(layer: &Layer) -> (Option<&str>, &str) {
    match layer {
        Layer::Global => (None, GLOBAL),
        Layer::Project { project, env } => (Some(project.as_str()), env.as_str()),
    }
}

fn scope_name(project: Option<&str>, me: &str) -> String {
    match project {
        Some(p) => format!("p/{p}"),
        None => format!("u/{me}"),
    }
}

fn stamp_of(version: &str) -> &str {
    version.split_once('-').map(|(s, _)| s).unwrap_or(version)
}

// The machine name as the vault's file names carry it.
fn tag_of(version: &str) -> &str {
    version
        .split_once('-')
        .map(|(_, rest)| rest.split('.').next().unwrap_or(""))
        .unwrap_or("")
}

fn kind_label(kind: Option<SecretKind>) -> &'static str {
    match kind {
        Some(SecretKind::Value) => "Value",
        Some(SecretKind::File) => "File",
        Some(_) => "Deleted",
        None => "",
    }
}

fn current(versions: &[SecretVersion]) -> Option<&SecretVersion> {
    crate::server::db::in_use(versions)
}

pub struct Vault<'a> {
    remote: &'a Remote,
    pub me: String,
    cache: Home,
}

// The devices a server lists and which of them this machine trusts: live
// ones to seal to, and all of them, revoked too, to check old signatures.
pub struct Trust {
    pub devices: Vec<Device>,
    pub live: HashSet<i64>,
    pub ever: HashSet<i64>,
}

impl<'a> Vault<'a> {
    pub fn open(remote: &'a Remote) -> Result<Vault<'a>> {
        let me = remote.whoami()?.person;
        Ok(Vault {
            remote,
            me,
            cache: cache_home()?,
        })
    }

    pub fn cache(&self) -> &Home {
        &self.cache
    }

    pub fn trust(&self) -> Result<Trust> {
        let devices = self.remote.devices(true)?;
        let roots = device::roots()?;
        let live = device::trusted(&devices, &roots);
        let all: Vec<Device> = devices
            .iter()
            .cloned()
            .map(|mut d| {
                d.revoked_at = None;
                d
            })
            .collect();
        let ever = device::trusted(&all, &roots);
        Ok(Trust {
            devices,
            live,
            ever,
        })
    }

    // This machine's device on the server: a live device of its person
    // whose signing key is this machine's.
    pub fn this_device(&self, devices: &[Device]) -> Result<Device> {
        let own = device::own_signer()?;
        devices
            .iter()
            .find(|d| {
                d.person == self.me
                    && d.kind == DeviceKind::Device
                    && d.revoked_at.is_none()
                    && device::key_of(&d.signer).as_deref() == Some(own.as_str())
            })
            .cloned()
            .ok_or_else(|| {
                Error::new(format!(
                    "this machine is not a device of {} on the ag server: run `ag migrate --vault`",
                    self.me
                ))
            })
    }

    // Registers this machine as a device of its person. Registering it
    // again changes nothing.
    pub fn register(&self) -> Result<Device> {
        let recipient = keys::load_identity()?.to_public().to_string();
        let signer = device::own_signer()?;
        let name = self.remote.machine.clone();
        let card = device::card_text(&DeviceCard {
            person: &self.me,
            name: &name,
            kind: DeviceKind::Device,
            recipient: &recipient,
            signer: &signer,
        });
        let signature = device::sign(device::CARD, &card)?;
        self.remote.add_device(&NewDevice {
            name,
            kind: DeviceKind::Device,
            recipient,
            signer,
            signature,
        })
    }

    // Registers a recovery key's public key, signed by this machine.
    pub fn register_recovery(&self, recipient: &str) -> Result<Device> {
        let recipient = recipient.trim();
        age::pq::Recipient::from_str(recipient)
            .map_err(|e| Error::new(format!("the recovery key is not an ag public key: {e}")))?;
        let signer = device::own_signer()?;
        let card = device::card_text(&DeviceCard {
            person: &self.me,
            name: RECOVERY,
            kind: DeviceKind::Recovery,
            recipient,
            signer: &signer,
        });
        let signature = device::sign(device::CARD, &card)?;
        self.remote.add_device(&NewDevice {
            name: RECOVERY.to_string(),
            kind: DeviceKind::Recovery,
            recipient: recipient.to_string(),
            signer,
            signature,
        })
    }

    // This machine vouches for another device by signing its card.
    pub fn vouch(&self, id: i64) -> Result<Device> {
        let trust = self.trust()?;
        let mine = self.this_device(&trust.devices)?;
        let target = trust
            .devices
            .iter()
            .find(|d| d.id == id && d.revoked_at.is_none())
            .ok_or_else(|| Error::not_found(format!("no live device {id}")))?;
        let card = device::card_text(&DeviceCard::from(target));
        if target.kind == DeviceKind::Device
            && !device::verify(device::CARD, &target.signer, &card, &target.signature)
        {
            return Err(Error::new(format!(
                "the card of device {id} is not signed by its own key: not vouching for it"
            )));
        }
        let signature = device::sign(device::VOUCH, &device::vouch_text(&card))?;
        self.remote.vouch_device(id, mine.id, &signature)
    }

    // Who a layer's new ciphertext is sealed to: the scope's recipients
    // that this machine trusts. Those it does not trust are named, so the
    // writer can vouch for them and rotate.
    fn sealing(&self, project: Option<&str>, trust: &Trust) -> Result<(Vec<Device>, Vec<String>)> {
        let found = self.remote.recipients(project)?;
        let mut seal = Vec::new();
        let mut left = Vec::new();
        for id in &found.recipients {
            let Some(d) = trust.devices.iter().find(|d| d.id == *id) else {
                continue;
            };
            if trust.live.contains(id) {
                seal.push(d.clone());
            } else {
                left.push(format!("{} (device {id})", d.label()));
            }
        }
        if seal.is_empty() {
            return Err(Error::new(format!(
                "no device that this machine trusts may read {}: check them with `ag devices`, then run `ag devices trust <id>`",
                found.scope
            )));
        }
        Ok((seal, left))
    }

    fn sealed(seal: &[Device], payload: &Payload) -> Result<Vec<u8>> {
        let recipients: Vec<age::pq::Recipient> = seal
            .iter()
            .map(|d| {
                age::pq::Recipient::from_str(&d.recipient)
                    .map_err(|e| Error::new(format!("{} has a bad public key: {e}", d.label())))
            })
            .collect::<Result<_>>()?;
        crypto::seal(&recipients, payload)
    }

    fn not_sealed_line(left: &[String]) -> Option<String> {
        (!left.is_empty()).then(|| {
            format!(
                "not sealed to {}: this machine does not trust them yet. Check each with `ag devices`, run `ag devices trust <id>`, then `ag secrets rotate`",
                left.join(", ")
            )
        })
    }

    fn versions_of(&self, project: Option<&str>, env: &str) -> Result<Vec<SecretVersion>> {
        Ok(self
            .remote
            .list_secrets(project, Some(env))?
            .versions
            .into_iter()
            .filter(|v| v.env == env)
            .collect())
    }

    // The next version name of an item: a stamp after its newest one, and
    // this machine's tag.
    fn next_version(
        &self,
        project: Option<&str>,
        env: &str,
        name: &str,
        kind: SecretKind,
    ) -> Result<String> {
        let last = self
            .versions_of(project, env)?
            .iter()
            .filter(|v| v.name == name)
            .map(|v| stamp_of(&v.version).to_string())
            .max();
        Ok(format!(
            "{}-{}{}",
            stamp::now_after(last.as_deref()),
            store::machine_tag(&self.remote.machine),
            kind.suffix()
        ))
    }

    fn sign_version(
        scope: &str,
        new: &NewSecretVersion,
        ciphertext: Option<&[u8]>,
    ) -> Result<String> {
        let kind = new.kind.unwrap_or(SecretKind::Value);
        device::sign(
            device::SECRET,
            &device::version_text(
                scope,
                &new.env,
                &new.name,
                &new.version,
                kind.as_str(),
                new.target.as_deref(),
                ciphertext,
            ),
        )
    }

    pub fn set(
        &self,
        layer: &Layer,
        name: &str,
        payload: &Payload,
        expires_at: Option<i64>,
    ) -> Result<Vec<String>> {
        store::check_name(name)?;
        if let Payload::Value(bytes) = payload
            && (bytes.contains(&0) || std::str::from_utf8(bytes).is_err())
        {
            return Err(Error::new(format!(
                "{name}: a value must be UTF-8 text with no NUL byte, store it with --file"
            )));
        }
        let (project, env) = place(layer);
        let trust = self.trust()?;
        let mine = self.this_device(&trust.devices)?;
        let (seal, left) = self.sealing(project, &trust)?;
        let kind = match payload {
            Payload::Value(_) => SecretKind::Value,
            Payload::File { .. } => SecretKind::File,
        };
        let ciphertext = Self::sealed(&seal, payload)?;
        let mut new = NewSecretVersion {
            env: env.to_string(),
            name: name.to_string(),
            version: self.next_version(project, env, name, kind)?,
            kind: Some(kind),
            ciphertext: Some(encode_ciphertext(&ciphertext)),
            device: mine.id,
            sealed_to: seal.iter().map(|d| d.id).collect(),
            expires_at,
            ..Default::default()
        };
        new.signature =
            Self::sign_version(&scope_name(project, &self.me), &new, Some(&ciphertext))?;
        self.remote.put_secret(project, &new)?;
        let mut lines = vec![format!(
            "{name} set in {} as {}, on the ag server",
            layer.label(),
            new.version
        )];
        if let Some(at) = expires_at {
            lines.push(format!("{name} {}", expiry::describe(at, expiry::now())));
        }
        lines.extend(Self::not_sealed_line(&left));
        Ok(lines)
    }

    pub fn delete(&self, layer: &Layer, name: &str) -> Result<String> {
        store::check_name(name)?;
        let (project, env) = place(layer);
        let mine = self.this_device(&self.remote.devices(false)?)?;
        let mut new = NewSecretVersion {
            env: env.to_string(),
            name: name.to_string(),
            version: self.next_version(project, env, name, SecretKind::Deleted)?,
            kind: Some(SecretKind::Deleted),
            device: mine.id,
            ..Default::default()
        };
        new.signature = Self::sign_version(&scope_name(project, &self.me), &new, None)?;
        self.remote.put_secret(project, &new)?;
        Ok(format!(
            "{name} deleted in {}, on the ag server",
            layer.label()
        ))
    }

    fn item_versions(&self, layer: &Layer, name: &str) -> Result<Vec<SecretVersion>> {
        let (project, env) = place(layer);
        Ok(self
            .versions_of(project, env)?
            .into_iter()
            .filter(|v| v.name == name)
            .collect())
    }

    pub fn pin(&self, layer: &Layer, name: &str, version: &str) -> Result<String> {
        store::check_name(name)?;
        let all = self.item_versions(layer, name)?;
        let sealed: Vec<&SecretVersion> = all
            .iter()
            .filter(|v| matches!(v.kind, SecretKind::Value | SecretKind::File))
            .collect();
        let exact = sealed.iter().find(|v| v.version == version).copied();
        let prefixed: Vec<&SecretVersion> = sealed
            .iter()
            .filter(|v| v.version.starts_with(version))
            .copied()
            .collect();
        if exact.is_none() && prefixed.len() > 1 {
            return Err(Error::new(format!(
                "{version:?} matches {} versions of {name}: give the full name from history",
                prefixed.len()
            )));
        }
        let Some(chosen) = exact.or(prefixed.first().copied()) else {
            return Err(Error::new(format!(
                "{name} has no usable version {version:?} in {}",
                layer.label()
            )));
        };
        if all
            .iter()
            .any(|d| d.kind == SecretKind::Deleted && d.version > chosen.version)
        {
            return Err(Error::new(format!(
                "{name} was deleted after {} in {}: set a new value instead",
                chosen.version,
                layer.label()
            )));
        }
        let target = chosen.version.clone();
        let (project, env) = place(layer);
        let mine = self.this_device(&self.remote.devices(false)?)?;
        let mut new = NewSecretVersion {
            env: env.to_string(),
            name: name.to_string(),
            version: self.next_version(project, env, name, SecretKind::Pin)?,
            kind: Some(SecretKind::Pin),
            target: Some(target.clone()),
            device: mine.id,
            ..Default::default()
        };
        new.signature = Self::sign_version(&scope_name(project, &self.me), &new, None)?;
        self.remote.put_secret(project, &new)?;
        Ok(format!("{name} in {} now uses {target}", layer.label()))
    }

    pub fn history(&self, layer: &Layer, name: &str) -> Result<Vec<String>> {
        store::check_name(name)?;
        let all = self.item_versions(layer, name)?;
        let now = current(&all).map(|v| v.version.clone());
        let now_secs = expiry::now();
        let mut lines: Vec<String> = all
            .iter()
            .filter(|v| v.kind != SecretKind::Pin)
            .map(|v| {
                let mark = if Some(&v.version) == now.as_ref() {
                    "*"
                } else {
                    " "
                };
                let until = v
                    .expires_at
                    .map(|at| format!("  {}", expiry::describe(at, now_secs)))
                    .unwrap_or_default();
                format!(
                    "{mark} {}  {}  {}  by {}{until}",
                    stamp_of(&v.version),
                    tag_of(&v.version),
                    kind_label(Some(v.kind)),
                    v.device_name
                )
            })
            .collect();
        lines.sort();
        Ok(lines)
    }

    // Shows, sets or clears when the value in use stops working. The
    // expiry is plain text on the server: no value is read or sealed.
    pub fn expiry(&self, layer: &Layer, name: &str, input: &ExpiryInput) -> Result<String> {
        store::check_name(name)?;
        let now = expiry::now();
        if input.is_empty() {
            let all = self.item_versions(layer, name)?;
            let Some(v) = current(&all).filter(|v| v.kind.sealed()) else {
                return Err(Error::new(format!(
                    "{name} is not set in {}",
                    layer.label()
                )));
            };
            return Ok(match v.expires_at {
                Some(at) => format!("{name} in {} {}", layer.label(), expiry::describe(at, now)),
                None => format!("{name} in {} has no expiry", layer.label()),
            });
        }
        let (project, env) = place(layer);
        let change = ExpiryChange {
            version: None,
            expiry: input.clone(),
        };
        let v = self.remote.set_secret_expiry(project, env, name, &change)?;
        Ok(match v.expires_at {
            Some(at) => format!("{name} in {} {}", layer.label(), expiry::describe(at, now)),
            None => format!("{name} in {} no longer expires", layer.label()),
        })
    }

    // Names, layers and versions, never values: the person's own secrets,
    // and with a project, its layers.
    pub fn list(
        &self,
        project: Option<&str>,
        pattern: Option<&str>,
        allowed: &[String],
    ) -> Result<Vec<String>> {
        let mut lines = Vec::new();
        let now = expiry::now();
        let mut scopes = vec![(None, self.remote.list_secrets(None, None)?)];
        if let Some(p) = project {
            scopes.push((Some(p), self.remote.list_secrets(Some(p), None)?));
        }
        for (project, listed) in scopes {
            let mut items: BTreeMap<(String, String), Vec<SecretVersion>> = BTreeMap::new();
            for v in listed.versions {
                items
                    .entry((v.env.clone(), v.name.clone()))
                    .or_default()
                    .push(v);
            }
            for ((env, name), versions) in items {
                if pattern.is_some_and(|p| !store::glob_match(p, &name)) {
                    continue;
                }
                let count = versions
                    .iter()
                    .filter(|v| v.kind != SecretKind::Pin)
                    .count();
                let in_use = current(&versions);
                let kind = kind_label(in_use.map(|v| v.kind));
                let mark = if project.is_none() && allowed.contains(&name) {
                    "  allowed"
                } else {
                    ""
                };
                let until = in_use
                    .filter(|v| v.kind.sealed())
                    .and_then(|v| v.expires_at)
                    .map(|at| format!("  {}", expiry::describe(at, now)))
                    .unwrap_or_default();
                lines.push(format!(
                    "{name}  {env}  {kind}  {count} version(s){mark}{until}"
                ));
            }
        }
        Ok(lines)
    }

    // Checks every version against the signature of a device this machine
    // trusts, and refuses an answer older than one already seen.
    fn check(&self, read: &SecretsOfEnv, trust: &Trust, meta: &Meta) -> Result<()> {
        if let Some(seen) = meta.revisions.get(&read.scope)
            && read.revision < *seen
        {
            return Err(Error::new(format!(
                "the ag server sent revision {} of {}, older than revision {seen} that this machine read before: refused. If the server was restored from a backup, remove {} and run it again",
                read.revision,
                read.scope,
                self.cache.root.display()
            )));
        }
        for v in &read.versions {
            let Some(signer) = trust.devices.iter().find(|d| d.id == v.device) else {
                return Err(Error::new(format!(
                    "{} {} is signed by device {}, which the server does not list",
                    v.name, v.version, v.device
                )));
            };
            if !trust.ever.contains(&signer.id) {
                return Err(Error::new(format!(
                    "{} {} is signed by {} (device {}), which this machine does not trust: check it with `ag devices`, then run `ag devices trust {}`",
                    v.name,
                    v.version,
                    signer.label(),
                    signer.id,
                    signer.id
                )));
            }
            let ciphertext = v.ciphertext_bytes()?;
            let text = device::version_text(
                &read.scope,
                &v.env,
                &v.name,
                &v.version,
                v.kind.as_str(),
                v.target.as_deref(),
                ciphertext.as_deref(),
            );
            if !device::verify(device::SECRET, &signer.signer, &text, &v.signature) {
                return Err(Error::new(format!(
                    "{} {} does not match its signature: refused",
                    v.name, v.version
                )));
            }
        }
        Ok(())
    }

    // Writes the layers of a read into a store at `into`, each one whole.
    fn write(into: &Home, layers: &[Layer], read: &SecretsOfEnv) -> Result<()> {
        for layer in layers {
            let (_, env) = place(layer);
            let dir = layer.dir(into);
            let parent = dir.parent().expect("a layer has a parent").to_path_buf();
            crate::fs_util::ensure_private_dir(&parent)?;
            let mut items: BTreeMap<&str, Vec<&SecretVersion>> = BTreeMap::new();
            for v in read.versions.iter().filter(|v| v.env == env) {
                items.entry(&v.name).or_default().push(v);
            }
            let tag = crate::fs_util::unique_tag();
            let staging = parent.join(format!(".staging-{tag}"));
            std::fs::create_dir(&staging).map_err(|e| Error::io(&staging, e))?;
            for (name, mut versions) in items {
                let item = staging.join(name);
                std::fs::create_dir(&item).map_err(|e| Error::io(&item, e))?;
                versions.sort_by(|a, b| a.version.cmp(&b.version));
                for v in &versions {
                    match v.kind {
                        SecretKind::Pin => {}
                        SecretKind::Deleted => write_file(&item.join(&v.version), b"")?,
                        _ => {
                            let bytes = v.ciphertext_bytes()?.unwrap_or_default();
                            write_file(&item.join(&v.version), &bytes)?;
                            if let Some(at) = v.expires_at {
                                write_file(
                                    &expiry::sidecar(&item.join(&v.version)),
                                    format!("{at}\n").as_bytes(),
                                )?;
                            }
                        }
                    }
                }
                if let Some(last) = versions.last()
                    && last.kind == SecretKind::Pin
                    && let Some(target) = &last.target
                {
                    write_file(&item.join("pin"), format!("{target}\n").as_bytes())?;
                }
            }
            crate::fs_util::replace_dir_atomic(
                &staging,
                &dir,
                &parent.join(format!(".old-{tag}")),
            )?;
        }
        Ok(())
    }

    fn meta(&self) -> Meta {
        std::fs::read_to_string(self.cache.root.join(META))
            .ok()
            .and_then(|t| serde_json::from_str::<Meta>(&t).ok())
            .filter(|m| m.url == self.remote.url)
            .unwrap_or_default()
    }

    fn save_meta(&self, meta: &mut Meta) -> Result<()> {
        meta.url = self.remote.url.clone();
        let text = serde_json::to_string_pretty(meta).map_err(|e| Error::new(e.to_string()))?;
        crate::fs_util::ensure_private_dir(&self.cache.root)?;
        crate::fs_util::write_atomic(
            &self.cache.root.join(META),
            text.as_bytes(),
            Some(0o600),
            true,
        )
    }

    // Reads a project layer (with base under it) and, when the project may
    // use some, the person's own secrets into the copy. The server logs
    // the read, and an agent session's read of a guarded layer uses its yes.
    pub fn fetch(&self, project: &str, env: &str, guarded: bool, globals: bool) -> Result<()> {
        let trust = self.trust()?;
        let mut meta = self.meta();
        let read = self.remote.read_secrets(Some(project), env, guarded)?;
        self.check(&read, &trust, &meta)?;
        let mut layers = vec![Layer::project(project, Some(env))?];
        if env != BASE {
            layers.push(Layer::project(project, None)?);
        }
        Self::write(&self.cache, &layers, &read)?;
        meta.revisions.insert(read.scope.clone(), read.revision);
        let at = crate::server::db::now();
        meta.layers.insert(
            layer_key(&read.scope, env),
            LayerMeta {
                read_at: at,
                guarded,
            },
        );
        if env != BASE {
            let base = layer_key(&read.scope, BASE);
            let base_guarded = meta.layers.get(&base).is_some_and(|l| l.guarded);
            meta.layers.insert(
                base,
                LayerMeta {
                    read_at: at,
                    guarded: base_guarded,
                },
            );
        }
        if globals {
            self.fetch_global(&trust, &mut meta)?;
        }
        self.save_meta(&mut meta)
    }

    // Reads the person's own secrets, the global layer, into the copy.
    pub fn fetch_own(&self) -> Result<()> {
        let trust = self.trust()?;
        let mut meta = self.meta();
        self.fetch_global(&trust, &mut meta)?;
        self.save_meta(&mut meta)
    }

    fn fetch_global(&self, trust: &Trust, meta: &mut Meta) -> Result<()> {
        let own = self.remote.read_secrets(None, GLOBAL, false)?;
        self.check(&own, trust, meta)?;
        Self::write(&self.cache, &[Layer::Global], &own)?;
        meta.revisions.insert(own.scope.clone(), own.revision);
        meta.layers.insert(
            layer_key(&own.scope, GLOBAL),
            LayerMeta {
                read_at: crate::server::db::now(),
                guarded: false,
            },
        );
        Ok(())
    }

    // A layer that the copy holds and may run from without the server:
    // the time it was read, or why not. A guarded layer never runs from
    // the copy, since its yes has to be fresh.
    pub fn offline(project: &str, env: &str) -> Result<i64> {
        let cache = cache_home()?;
        let meta: Meta = std::fs::read_to_string(cache.root.join(META))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let key = layer_key(&format!("p/{project}"), env);
        match meta.layers.get(&key) {
            None => Err(Error::unreachable(format!(
                "the ag server cannot be reached, and this machine has no copy of the {env} secrets of {project}"
            ))),
            Some(l) if l.guarded => Err(Error::permission(format!(
                "the ag server cannot be reached, and the {env} secrets of {project} are guarded: a guarded layer needs a fresh yes, so it never runs from this machine's copy"
            ))),
            Some(l) => Ok(l.read_at),
        }
    }

    // A project's names and versions as empty files in a store at `into`,
    // to explain a run without reading any ciphertext.
    pub fn outline(&self, project: &str, env: &str, globals: bool, into: &Home) -> Result<()> {
        let blank = |read: SecretsOfEnv| SecretsOfEnv {
            versions: read
                .versions
                .into_iter()
                .map(|mut v| {
                    if matches!(v.kind, SecretKind::Value | SecretKind::File) {
                        v.ciphertext = Some(String::new());
                    }
                    v
                })
                .collect(),
            ..read
        };
        let mut layers = vec![Layer::project(project, None)?];
        if env != BASE {
            layers.push(Layer::project(project, Some(env))?);
        }
        Self::write(
            into,
            &layers,
            &blank(self.remote.list_secrets(Some(project), None)?),
        )?;
        if globals {
            let own = self.remote.list_secrets(None, Some(GLOBAL))?;
            Self::write(into, &[Layer::Global], &blank(own))?;
        }
        Ok(())
    }

    // Each name a run would set and its layer, from the server's list of
    // names alone: no ciphertext is read, so no read is logged.
    pub fn explain(
        &self,
        project: &str,
        env: Option<&str>,
        globals: &[String],
        keep_existing: bool,
    ) -> Result<Vec<String>> {
        let env_name = env.unwrap_or(BASE);
        let temp =
            std::env::temp_dir().join(format!("ag-outline-{}", crate::fs_util::unique_tag()));
        crate::fs_util::ensure_private_dir(&temp)?;
        let into = Home { root: temp.clone() };
        let found = self
            .outline(project, env_name, !globals.is_empty(), &into)
            .and_then(|()| super::run::explain(&into, project, env, globals, keep_existing));
        let _ = std::fs::remove_dir_all(&temp);
        found
    }

    // Re-seals what this person may write and that is not sealed to its
    // scope's devices of now. A version this machine cannot open is named.
    pub fn rotate(&self, only: Option<&str>) -> Result<Vec<String>> {
        let trust = self.trust()?;
        let mine = self.this_device(&trust.devices)?;
        let identity = keys::load_identity()?;
        let stale = self.remote.stale_secrets()?;
        let mut lines = Vec::new();
        let mut total = 0;
        for scope in stale {
            let project = match scope.scope.split_once('/') {
                Some(("p", p)) => Some(p.to_string()),
                Some(("u", person)) if person == self.me => None,
                _ => continue,
            };
            if only.is_some_and(|o| project.as_deref() != Some(o)) {
                continue;
            }
            let (seal, left) = self.sealing(project.as_deref(), &trust)?;
            let envs: BTreeSet<String> = scope.versions.iter().map(|v| v.env.clone()).collect();
            let wanted: BTreeSet<(&str, &str, &str)> = scope
                .versions
                .iter()
                .map(|v| (v.env.as_str(), v.name.as_str(), v.version.as_str()))
                .collect();
            let mut versions = Vec::new();
            let mut unopened = Vec::new();
            for env in envs {
                let read = self.remote.read_secrets(project.as_deref(), &env, false)?;
                let mut meta = self.meta();
                self.check(&read, &trust, &meta)?;
                meta.revisions.insert(read.scope.clone(), read.revision);
                self.save_meta(&mut meta)?;
                for v in read.versions.iter().filter(|v| {
                    v.env == env
                        && wanted.contains(&(v.env.as_str(), v.name.as_str(), v.version.as_str()))
                }) {
                    let Some(old) = v.ciphertext_bytes()? else {
                        continue;
                    };
                    let Ok(payload) = crypto::open(&identity, &old) else {
                        unopened.push(format!("{} {}", v.name, v.version));
                        continue;
                    };
                    let ciphertext = Self::sealed(&seal, &payload)?;
                    let mut new = NewSecretVersion {
                        env: v.env.clone(),
                        name: v.name.clone(),
                        version: v.version.clone(),
                        kind: Some(v.kind),
                        ciphertext: Some(encode_ciphertext(&ciphertext)),
                        device: mine.id,
                        sealed_to: seal.iter().map(|d| d.id).collect(),
                        ..Default::default()
                    };
                    new.signature = Self::sign_version(&scope.scope, &new, Some(&ciphertext))?;
                    versions.push(new);
                }
            }
            if !versions.is_empty() {
                let done = self.remote.rotate_secrets(
                    project.as_deref(),
                    &Rotation {
                        device: mine.id,
                        versions,
                    },
                )?;
                total += done.rotated;
                lines.push(format!(
                    "{}: re-encrypted {} version(s) to {}",
                    scope.scope,
                    done.rotated,
                    seal.iter()
                        .map(Device::label)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            if !unopened.is_empty() {
                lines.push(format!(
                    "{}: this machine cannot open {}, so another device has to rotate them",
                    scope.scope,
                    unopened.join(", ")
                ));
            }
            lines.extend(Self::not_sealed_line(&left));
        }
        if lines.is_empty() {
            lines.push(
                "every secret is sealed to its devices of now: nothing to rotate".to_string(),
            );
        } else if total > 0 {
            lines.push(
                "if a device or a person lost access, change these values at their source too"
                    .to_string(),
            );
        }
        Ok(lines)
    }

    // Sends one version of the git vault up, sealed again to the scope's
    // devices and signed by this machine. A version the server holds
    // already is left as it is.
    pub fn upload(
        &self,
        local: &LocalVersion,
        trust: &Trust,
        sealing: &mut BTreeMap<Option<String>, (Vec<Device>, Vec<String>)>,
    ) -> Result<bool> {
        let (project, env) = place(&local.layer);
        let mine = self.this_device(&trust.devices)?;
        let key = project.map(str::to_string);
        if !sealing.contains_key(&key) {
            sealing.insert(key.clone(), self.sealing(project, trust)?);
        }
        let (seal, _) = &sealing[&key];
        let mut new = NewSecretVersion {
            env: env.to_string(),
            name: local.name.clone(),
            version: local.version.clone(),
            kind: Some(local.kind),
            target: local.target.clone(),
            device: mine.id,
            ..Default::default()
        };
        let ciphertext = match local.kind {
            SecretKind::Value | SecretKind::File => {
                let identity = keys::load_identity()?;
                let bytes = std::fs::read(&local.path).map_err(|e| Error::io(&local.path, e))?;
                let payload = crypto::open(&identity, &bytes)?;
                let sealed = Self::sealed(seal, &payload)?;
                new.ciphertext = Some(encode_ciphertext(&sealed));
                new.sealed_to = seal.iter().map(|d| d.id).collect();
                Some(sealed)
            }
            _ => None,
        };
        new.signature =
            Self::sign_version(&scope_name(project, &self.me), &new, ciphertext.as_deref())?;
        match self.remote.put_secret(project, &new) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == crate::error::ErrorKind::Conflict => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub fn sealing_note(
        sealing: &BTreeMap<Option<String>, (Vec<Device>, Vec<String>)>,
    ) -> Vec<String> {
        sealing
            .values()
            .filter_map(|(_, left)| Self::not_sealed_line(left))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

// One text secret of a project, read from the server for ag's own use,
// such as the hub token. It is never printed.
pub fn value(
    remote: &Remote,
    project: &str,
    globals: &[String],
    name: &str,
) -> Result<Option<String>> {
    let vault = Vault::open(remote)?;
    vault.fetch(project, BASE, false, !globals.is_empty())?;
    super::run::value(vault.cache(), project, globals, name)
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::write(path, bytes).map_err(|e| Error::io(path, e))
}

// One version of the git vault, as `ag migrate --vault` sends it up: a
// pin in use becomes a pin version after the newest one.
pub struct LocalVersion {
    pub layer: Layer,
    pub name: String,
    pub version: String,
    pub kind: SecretKind,
    pub path: PathBuf,
    pub target: Option<String>,
}

pub fn local_versions(home: &Home) -> Result<Vec<LocalVersion>> {
    let mut out = Vec::new();
    let mut layers = vec![Layer::Global];
    for project in store::projects(home)? {
        for env in store::environments(home, &project)? {
            layers.push(Layer::project(&project, Some(&env))?);
        }
    }
    for layer in layers {
        let dir = layer.dir(home);
        for name in store::names(&dir)? {
            let item = dir.join(&name);
            let versions = store::versions(&item)?;
            for v in &versions {
                out.push(LocalVersion {
                    layer: layer.clone(),
                    name: name.clone(),
                    version: v.file.clone(),
                    kind: match v.kind {
                        store::Kind::Value => SecretKind::Value,
                        store::Kind::File => SecretKind::File,
                        store::Kind::Deleted => SecretKind::Deleted,
                    },
                    path: item.join(&v.file),
                    target: None,
                });
            }
            let Some(last) = versions.last() else {
                continue;
            };
            if item.join("pin").is_file()
                && let Some(now) = store::current(&item)?
                && now.file != last.file
            {
                out.push(LocalVersion {
                    layer: layer.clone(),
                    name: name.clone(),
                    version: format!(
                        "{}-{}{}",
                        stamp::now_after(Some(stamp_of(&last.file))),
                        tag_of(&now.file),
                        SecretKind::Pin.suffix()
                    ),
                    kind: SecretKind::Pin,
                    path: item.join("pin"),
                    target: Some(now.file),
                });
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(version: &str, kind: SecretKind, target: Option<&str>) -> SecretVersion {
        SecretVersion {
            env: "base".into(),
            name: "A".into(),
            version: version.into(),
            kind,
            target: target.map(str::to_string),
            ciphertext: None,
            signature: String::new(),
            device: 1,
            device_name: "ana/max".into(),
            person: "ana".into(),
            session: None,
            sealed_to: Vec::new(),
            revision: 1,
            created_at: 0,
            expires_at: None,
        }
    }

    #[test]
    fn current_follows_a_pin_until_a_later_delete() {
        let one = version("1-max.value.age", SecretKind::Value, None);
        let two = version("2-max.value.age", SecretKind::Value, None);
        let pin = version("3-max.pin", SecretKind::Pin, Some("1-max.value.age"));
        let all = vec![one.clone(), two.clone(), pin.clone()];
        assert_eq!(current(&all).unwrap().version, one.version);
        let gone = version("4-max.deleted", SecretKind::Deleted, None);
        let all = vec![one, two, pin, gone.clone()];
        assert_eq!(current(&all).unwrap().version, gone.version);
    }

    #[test]
    fn names_of_a_version() {
        assert_eq!(
            stamp_of("20261214T101010Z-max.value.age"),
            "20261214T101010Z"
        );
        assert_eq!(tag_of("20261214T101010Z-max.value.age"), "max");
    }
}
