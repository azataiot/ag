// The vault on the server: every version of every secret, as ciphertext
// that the server cannot open, signed by the device that wrote it. A scope
// is a project's secrets (p/<project>, one layer per environment) or one
// person's own secrets (u/<person>, the layer named global). Each write
// moves the scope's revision, so a client that remembers the revision it
// last saw can tell when a server hands it an older copy.
//
// Reading ciphertext is the one moment a secret leaves the server. Before
// it does, the server checks that the reader may write in the project,
// that an agent session holds a yes for a guarded environment (and uses
// it), and logs who read which names, from which machine.

use super::approvals::ApprovalKind;
use super::{Db, now, sql};
use crate::secrets::store;
use crate::server::Actor;
use crate::{Error, Result};
use base64::Engine;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

// The one layer of a person's own secrets.
pub const GLOBAL: &str = "global";
const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SecretScope {
    Project(String),
    Person(String),
}

impl SecretScope {
    pub fn project(name: &str) -> Result<SecretScope> {
        crate::docs::check_part(name)?;
        Ok(SecretScope::Project(name.to_string()))
    }

    pub fn person(name: &str) -> Result<SecretScope> {
        crate::server::actor::check_person_name(name)?;
        Ok(SecretScope::Person(name.to_string()))
    }

    // The layer names a scope holds: a project's environments, or global.
    pub fn check_env(&self, env: &str) -> Result<()> {
        match self {
            SecretScope::Person(_) if env == GLOBAL => Ok(()),
            SecretScope::Person(_) => Err(Error::invalid(format!(
                "a person's own secrets have one layer, {GLOBAL}"
            ))),
            SecretScope::Project(_) => {
                store::check_env(env).map_err(|e| Error::invalid(e.to_string()))
            }
        }
    }
}

impl fmt::Display for SecretScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SecretScope::Project(p) => write!(f, "p/{p}"),
            SecretScope::Person(p) => write!(f, "u/{p}"),
        }
    }
}

impl FromStr for SecretScope {
    type Err = Error;
    fn from_str(text: &str) -> Result<SecretScope> {
        match text.split_once('/') {
            Some(("p", project)) => SecretScope::project(project),
            Some(("u", person)) => SecretScope::person(person),
            _ => Err(Error::invalid(format!(
                "{text:?} is not a secrets scope: use p/<project> or u/<person>"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SecretKind {
    Value,
    File,
    Deleted,
    Pin,
}

impl SecretKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SecretKind::Value => "value",
            SecretKind::File => "file",
            SecretKind::Deleted => "deleted",
            SecretKind::Pin => "pin",
        }
    }

    fn parse(text: &str) -> SecretKind {
        match text {
            "file" => SecretKind::File,
            "deleted" => SecretKind::Deleted,
            "pin" => SecretKind::Pin,
            _ => SecretKind::Value,
        }
    }

    // The ending of a version's name, as the vault names its files.
    pub fn suffix(self) -> &'static str {
        match self {
            SecretKind::Value => ".value.age",
            SecretKind::File => ".file.age",
            SecretKind::Deleted => ".deleted",
            SecretKind::Pin => ".pin",
        }
    }

    // True for a version that holds a value or a file.
    pub fn sealed(self) -> bool {
        matches!(self, SecretKind::Value | SecretKind::File)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretVersion {
    pub env: String,
    pub name: String,
    // "<stamp>-<machine>.value.age", as the vault names its files.
    pub version: String,
    pub kind: SecretKind,
    // The version a pin points at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    // Base64 ciphertext, only in a read of an environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ciphertext: Option<String>,
    pub signature: String,
    pub device: i64,
    // "Ana/max": the device that signed the version.
    pub device_name: String,
    pub person: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    // The devices its ciphertext was sealed to.
    #[serde(default)]
    pub sealed_to: Vec<i64>,
    pub revision: i64,
    pub created_at: i64,
    // When its value stops working, as seconds since 1970 in UTC. Plain
    // text and not signed: it informs, and never blocks a read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

impl SecretVersion {
    pub fn ciphertext_bytes(&self) -> Result<Option<Vec<u8>>> {
        self.ciphertext
            .as_deref()
            .map(|c| {
                B64.decode(c).map_err(|e| {
                    Error::new(format!("{} has unreadable ciphertext: {e}", self.version))
                })
            })
            .transpose()
    }
}

pub fn encode(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

// The versions of a scope, or of one environment and the base layer under
// it, and the scope's revision when they were read.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretsOfEnv {
    pub scope: String,
    pub revision: i64,
    pub versions: Vec<SecretVersion>,
    // The approval a guarded read used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewSecretVersion {
    pub env: String,
    pub name: String,
    pub version: String,
    pub kind: Option<SecretKind>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub ciphertext: Option<String>,
    pub signature: String,
    pub device: i64,
    #[serde(default)]
    pub sealed_to: Vec<i64>,
    // When a value or file stops working, as seconds since 1970 in UTC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

// A change of the expiry of a version that exists: the version in use
// when `version` is left out.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExpiryChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(flatten)]
    pub expiry: crate::secrets::expiry::ExpiryInput,
}

// New ciphertext for versions that exist, sealed to a scope's recipients
// of now: the server cannot re-encrypt, so a device does.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Rotation {
    pub device: i64,
    pub versions: Vec<NewSecretVersion>,
}

// One read of ciphertext, for the read log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretRead {
    pub id: i64,
    pub at: i64,
    pub person: String,
    pub actor: String,
    #[serde(default)]
    pub session: Option<String>,
    pub machine: String,
    pub scope: String,
    pub env: String,
    pub names: Vec<String>,
    #[serde(default)]
    pub approval: Option<i64>,
}

const VERSION_SELECT: &str = "SELECT v.env, v.name, v.version, v.kind, v.target, v.ciphertext,
    v.signature, v.device_id, p2.name || '/' || d.name, p.name, v.session_id, v.sealed_to,
    v.revision, v.created_at, v.expires_at
    FROM secret_versions v JOIN people p ON p.id = v.person_id
    JOIN devices d ON d.id = v.device_id JOIN people p2 ON p2.id = d.person_id";

fn version_row(
    with_ciphertext: bool,
) -> impl Fn(&rusqlite::Row) -> rusqlite::Result<SecretVersion> {
    move |row| {
        let ciphertext: Option<Vec<u8>> = row.get(5)?;
        let sealed: String = row.get(11)?;
        Ok(SecretVersion {
            env: row.get(0)?,
            name: row.get(1)?,
            version: row.get(2)?,
            kind: SecretKind::parse(&row.get::<_, String>(3)?),
            target: row.get(4)?,
            ciphertext: ciphertext.filter(|_| with_ciphertext).map(|c| encode(&c)),
            signature: row.get(6)?,
            device: row.get(7)?,
            device_name: row.get(8)?,
            person: row.get(9)?,
            session: row.get(10)?,
            sealed_to: ids(&sealed),
            revision: row.get(12)?,
            created_at: row.get(13)?,
            expires_at: row.get(14)?,
        })
    }
}

// The version in use among the versions of one name: what a pin points
// at, while no delete came after it, or else the newest version.
pub fn in_use(versions: &[SecretVersion]) -> Option<&SecretVersion> {
    let newest = versions.iter().max_by(|a, b| a.version.cmp(&b.version))?;
    if newest.kind == SecretKind::Pin {
        let target = versions
            .iter()
            .find(|v| Some(&v.version) == newest.target.as_ref())?;
        let deleted = versions
            .iter()
            .any(|d| d.kind == SecretKind::Deleted && d.version > target.version);
        if !deleted {
            return Some(target);
        }
        return versions
            .iter()
            .filter(|v| v.kind != SecretKind::Pin)
            .max_by(|a, b| a.version.cmp(&b.version));
    }
    Some(newest)
}

fn ids(text: &str) -> Vec<i64> {
    text.split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect()
}

fn id_list(ids: &[i64]) -> String {
    let set: BTreeSet<i64> = ids.iter().copied().collect();
    set.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
}

// A version's name ends with its kind, as the vault's files do, and is
// one plain word with no path in it.
fn check_version(version: &str, kind: SecretKind) -> Result<()> {
    let plain = !version.is_empty()
        && version.len() <= 120
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
        && !version.starts_with('.');
    if !plain || !version.ends_with(kind.suffix()) {
        return Err(Error::invalid(format!(
            "version {version:?} must be a stamp and a machine ending in {}",
            kind.suffix()
        )));
    }
    Ok(())
}

impl Db {
    pub fn scope_revision(&self, scope: &SecretScope) -> Result<i64> {
        Ok(self
            .conn
            .query_row(
                "SELECT revision FROM secret_scopes WHERE scope = ?1",
                [scope.to_string()],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?
            .unwrap_or(0))
    }

    fn bump_revision(&self, scope: &SecretScope) -> Result<i64> {
        self.conn
            .query_row(
                "INSERT INTO secret_scopes (scope, revision) VALUES (?1, 1)
                 ON CONFLICT (scope) DO UPDATE SET revision = revision + 1
                 RETURNING revision",
                [scope.to_string()],
                |row| row.get(0),
            )
            .map_err(sql)
    }

    // The device that signs a write: a live machine of the writer's person.
    fn writing_device(&self, by: &Actor, id: i64) -> Result<String> {
        let device = self.device(id)?;
        if device.person != by.person
            || device.revoked_at.is_some()
            || device.kind != super::DeviceKind::Device
        {
            return Err(Error::permission(format!(
                "device {id} is not a live device of {}",
                by.person
            )));
        }
        Ok(device.label())
    }

    fn check_new(&self, scope: &SecretScope, new: &NewSecretVersion) -> Result<SecretKind> {
        scope.check_env(&new.env)?;
        store::check_name(&new.name).map_err(|e| Error::invalid(e.to_string()))?;
        let Some(kind) = new.kind else {
            return Err(Error::invalid(
                "a secret version needs a kind: value, file, deleted or pin",
            ));
        };
        check_version(&new.version, kind)?;
        if !new.signature.contains("BEGIN SSH SIGNATURE") {
            return Err(Error::invalid("a secret version needs its SSH signature"));
        }
        match (kind.sealed(), &new.ciphertext) {
            (true, Some(c)) => {
                B64.decode(c)
                    .map_err(|e| Error::invalid(format!("ciphertext is not base64: {e}")))?;
            }
            (true, None) => {
                return Err(Error::invalid(format!(
                    "a {} version needs its ciphertext",
                    kind.as_str()
                )));
            }
            (false, Some(_)) => {
                return Err(Error::invalid(format!(
                    "a {} version holds no ciphertext",
                    kind.as_str()
                )));
            }
            (false, None) => {}
        }
        if kind == SecretKind::Pin {
            let target = new
                .target
                .as_deref()
                .ok_or_else(|| Error::invalid("a pin needs the version it points at"))?;
            let found: Option<String> = self
                .conn
                .query_row(
                    "SELECT kind FROM secret_versions
                     WHERE scope = ?1 AND env = ?2 AND name = ?3 AND version = ?4",
                    params![scope.to_string(), new.env, new.name, target],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql)?;
            if !found.is_some_and(|k| SecretKind::parse(&k).sealed()) {
                return Err(Error::invalid(format!(
                    "{} has no version {target} to use",
                    new.name
                )));
            }
        } else if new.target.is_some() {
            return Err(Error::invalid("only a pin points at another version"));
        }
        if let Some(at) = new.expires_at {
            if !kind.sealed() {
                return Err(Error::invalid(format!(
                    "a {} version has no value to expire",
                    kind.as_str()
                )));
            }
            crate::secrets::expiry::ExpiryInput {
                expires_at: Some(at),
                ..Default::default()
            }
            .resolve(now())?;
        }
        Ok(kind)
    }

    // Adds a version: a value, a file, a delete marker or a pin.
    pub fn put_secret(
        &self,
        by: &Actor,
        scope: &SecretScope,
        new: &NewSecretVersion,
    ) -> Result<SecretVersion> {
        self.check_scope(by, scope)?;
        if let SecretScope::Project(project) = scope
            && new.kind != Some(SecretKind::Deleted)
            && let Some(to) = crate::server::rename::renamed_to(self, project)?
        {
            return Err(Error::conflict(format!(
                "{project} has a staged rename to {to}, so it takes only a delete until the rename ends: write the value after the rename ends"
            )));
        }
        let kind = self.check_new(scope, new)?;
        self.writing_device(by, new.device)?;
        let ciphertext = new
            .ciphertext
            .as_deref()
            .map(|c| B64.decode(c))
            .transpose()
            .map_err(|e| Error::invalid(e.to_string()))?;
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        let revision = self.bump_revision(scope)?;
        let inserted = self.conn.execute(
            "INSERT INTO secret_versions (scope, env, name, version, kind, target, ciphertext,
             signature, device_id, person_id, session_id, sealed_to, revision, created_at,
             expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                scope.to_string(),
                new.env,
                new.name,
                new.version,
                kind.as_str(),
                new.target,
                ciphertext,
                new.signature,
                new.device,
                by.person_id,
                by.session_id(),
                id_list(&new.sealed_to),
                revision,
                now(),
                new.expires_at
            ],
        );
        match inserted {
            Err(rusqlite::Error::SqliteFailure(e, _))
                if e.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                return Err(Error::conflict(format!(
                    "{} already has a version {}",
                    new.name, new.version
                )));
            }
            other => {
                other.map_err(sql)?;
            }
        }
        self.record(
            by,
            &format!("secret.{}", kind.as_str()),
            &format!("{scope}/{}/{}", new.env, new.name),
            None,
        )?;
        tx.commit().map_err(sql)?;
        self.secret_version(scope, &new.env, &new.name, &new.version, false)
    }

    // Sets or clears when a version's value stops working: the version in
    // use when none is named. It needs write access to the scope, as a new
    // version does, but no device: an expiry is plain text, not signed.
    pub fn set_secret_expiry(
        &self,
        by: &Actor,
        scope: &SecretScope,
        env: &str,
        name: &str,
        change: &ExpiryChange,
    ) -> Result<SecretVersion> {
        self.check_scope(by, scope)?;
        scope.check_env(env)?;
        store::check_name(name).map_err(|e| Error::invalid(e.to_string()))?;
        let expires_at = change.expiry.resolve(now())?;
        if change.expiry.is_empty() {
            return Err(Error::invalid(
                "give an expiry: expires_at, expires, expires_in, or never to clear it",
            ));
        }
        let versions: Vec<SecretVersion> = self
            .versions_of(scope, &[env], false)?
            .into_iter()
            .filter(|v| v.name == name)
            .collect();
        let target = match &change.version {
            Some(version) => versions.iter().find(|v| &v.version == version),
            None => in_use(&versions),
        };
        let Some(target) = target else {
            return Err(Error::not_found(match &change.version {
                Some(version) => format!("{name} has no version {version} in {env}"),
                None => format!("{name} is not set in {env}"),
            }));
        };
        if !target.kind.sealed() {
            return Err(Error::invalid(format!(
                "{name} is {} in {env}: there is no value to expire",
                target.kind.as_str()
            )));
        }
        let version = target.version.clone();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        let revision = self.bump_revision(scope)?;
        self.conn
            .execute(
                "UPDATE secret_versions SET expires_at = ?5, revision = ?6
                 WHERE scope = ?1 AND env = ?2 AND name = ?3 AND version = ?4",
                params![scope.to_string(), env, name, version, expires_at, revision],
            )
            .map_err(sql)?;
        self.record(by, "secret.expiry", &format!("{scope}/{env}/{name}"), None)?;
        tx.commit().map_err(sql)?;
        self.secret_version(scope, env, name, &version, false)
    }

    fn secret_version(
        &self,
        scope: &SecretScope,
        env: &str,
        name: &str,
        version: &str,
        with_ciphertext: bool,
    ) -> Result<SecretVersion> {
        self.conn
            .query_row(
                &format!(
                    "{VERSION_SELECT} WHERE v.scope = ?1 AND v.env = ?2 AND v.name = ?3 AND v.version = ?4"
                ),
                params![scope.to_string(), env, name, version],
                version_row(with_ciphertext),
            )
            .optional()
            .map_err(sql)?
            .ok_or_else(|| Error::not_found(format!("{name} has no version {version}")))
    }

    fn versions_of(
        &self,
        scope: &SecretScope,
        envs: &[&str],
        with_ciphertext: bool,
    ) -> Result<Vec<SecretVersion>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{VERSION_SELECT} WHERE v.scope = ?1 ORDER BY v.env, v.name, v.version"
            ))
            .map_err(sql)?;
        let rows = stmt
            .query_map([scope.to_string()], version_row(with_ciphertext))
            .map_err(sql)?;
        let all: Vec<SecretVersion> = rows.collect::<std::result::Result<_, _>>().map_err(sql)?;
        Ok(all
            .into_iter()
            .filter(|v| envs.is_empty() || envs.contains(&v.env.as_str()))
            .collect())
    }

    // The secrets of a scope that a delete did not end, as env/name.
    pub(super) fn live_secrets(&self, scope: &SecretScope) -> Result<Vec<String>> {
        let mut by_name: std::collections::BTreeMap<(String, String), Vec<SecretVersion>> =
            std::collections::BTreeMap::new();
        for version in self.versions_of(scope, &[], false)? {
            by_name
                .entry((version.env.clone(), version.name.clone()))
                .or_default()
                .push(version);
        }
        Ok(by_name
            .into_iter()
            .filter(|(_, versions)| in_use(versions).is_some_and(|v| v.kind != SecretKind::Deleted))
            .map(|((env, name), _)| format!("{env}/{name}"))
            .collect())
    }

    // Names, versions, writers and times of a scope, or of one layer of
    // it. No ciphertext, so no read is logged.
    pub fn list_secrets(
        &self,
        by: &Actor,
        scope: &SecretScope,
        env: Option<&str>,
    ) -> Result<SecretsOfEnv> {
        self.check_scope(by, scope)?;
        if let Some(env) = env {
            scope.check_env(env)?;
        }
        let envs: Vec<&str> = env.into_iter().collect();
        Ok(SecretsOfEnv {
            scope: scope.to_string(),
            revision: self.scope_revision(scope)?,
            versions: self.versions_of(scope, &envs, false)?,
            approval: None,
        })
    }

    // The ciphertext of one layer and the base layer under it (a person's
    // global layer alone). An agent session reading a project layer that
    // the approval rules guard uses a yes it holds, and is refused without
    // one. Every read is logged with the names it carried.
    pub fn read_secrets(
        &self,
        by: &Actor,
        scope: &SecretScope,
        env: &str,
        machine: &str,
        guarded: bool,
    ) -> Result<SecretsOfEnv> {
        self.check_scope(by, scope)?;
        scope.check_env(env)?;
        crate::server::actor::check_machine_name(machine)?;
        let mut approval = None;
        if let (SecretScope::Project(project), Some(session)) = (scope, by.session_id()) {
            let guarded = guarded || self.approval_rules(by, project)?.rules.guards_secrets(env);
            if guarded {
                let open = self.open_approval(session, project, ApprovalKind::Secret, env)?;
                match open {
                    Some(a) if a.state == super::ApprovalState::Approved => {
                        approval = Some(self.use_approval(by, a.id)?.id);
                    }
                    Some(a) => {
                        return Err(Error::permission(format!(
                            "the {env} secrets of {project} wait for a person's yes: approval {}",
                            a.id
                        )));
                    }
                    None => {
                        return Err(Error::permission(format!(
                            "the {env} secrets of {project} need a person's yes for this agent session: ask for one first"
                        )));
                    }
                }
            }
        }
        let envs: Vec<&str> = match scope {
            SecretScope::Project(_) if env != store::BASE => vec![env, store::BASE],
            _ => vec![env],
        };
        let versions = self.versions_of(scope, &envs, true)?;
        let names: BTreeSet<&str> = versions.iter().map(|v| v.name.as_str()).collect();
        let names = names.into_iter().collect::<Vec<_>>().join(",");
        self.conn
            .execute(
                "INSERT INTO secret_reads (at, person_id, session_id, actor, machine, scope, env,
                 names, approval_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    now(),
                    by.person_id,
                    by.session_id(),
                    by.to_string(),
                    machine,
                    scope.to_string(),
                    env,
                    names,
                    approval
                ],
            )
            .map_err(sql)?;
        Ok(SecretsOfEnv {
            scope: scope.to_string(),
            revision: self.scope_revision(scope)?,
            versions,
            approval,
        })
    }

    // Replaces the ciphertext of versions that exist with ciphertext a
    // device sealed to the scope's recipients of now. Names, versions and
    // order stay; the signature and the device become the rotating ones.
    pub fn rotate_secrets(
        &self,
        by: &Actor,
        scope: &SecretScope,
        rotation: &Rotation,
    ) -> Result<usize> {
        self.check_scope(by, scope)?;
        self.writing_device(by, rotation.device)?;
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        let revision = self.bump_revision(scope)?;
        for new in &rotation.versions {
            let old = self.secret_version(scope, &new.env, &new.name, &new.version, false)?;
            if !old.kind.sealed() {
                return Err(Error::invalid(format!(
                    "{} {} holds no ciphertext to rotate",
                    new.name, new.version
                )));
            }
            if !new.signature.contains("BEGIN SSH SIGNATURE") {
                return Err(Error::invalid("a rotated version needs its SSH signature"));
            }
            let ciphertext = new
                .ciphertext
                .as_deref()
                .ok_or_else(|| Error::invalid("a rotated version needs its ciphertext"))
                .and_then(|c| B64.decode(c).map_err(|e| Error::invalid(e.to_string())))?;
            self.conn
                .execute(
                    "UPDATE secret_versions SET ciphertext = ?5, signature = ?6, device_id = ?7,
                     sealed_to = ?8, revision = ?9
                     WHERE scope = ?1 AND env = ?2 AND name = ?3 AND version = ?4",
                    params![
                        scope.to_string(),
                        new.env,
                        new.name,
                        new.version,
                        ciphertext,
                        new.signature,
                        rotation.device,
                        id_list(&new.sealed_to),
                        revision
                    ],
                )
                .map_err(sql)?;
        }
        self.record(by, "secret.rotate", &scope.to_string(), None)?;
        tx.commit().map_err(sql)?;
        Ok(rotation.versions.len())
    }

    // The versions holding ciphertext that is not sealed to exactly the
    // scope's recipients of now: a device was added or revoked, or a
    // person's access changed, since.
    pub fn stale_versions(&self, scope: &SecretScope) -> Result<Vec<SecretVersion>> {
        let now: BTreeSet<i64> = self.scope_recipients(scope)?.into_iter().collect();
        Ok(self
            .versions_of(scope, &[], false)?
            .into_iter()
            .filter(|v| v.kind.sealed())
            .filter(|v| v.sealed_to.iter().copied().collect::<BTreeSet<_>>() != now)
            .collect())
    }

    // What the caller may rotate: per scope they may write, the versions
    // whose ciphertext is not sealed to its recipients of now.
    pub fn stale_secrets(&self, by: &Actor) -> Result<Vec<(String, Vec<SecretVersion>)>> {
        let mut out = Vec::new();
        for scope in self.secret_scopes()? {
            if self.check_scope(by, &scope).is_err() {
                continue;
            }
            let stale = self.stale_versions(&scope)?;
            if !stale.is_empty() {
                out.push((scope.to_string(), stale));
            }
        }
        Ok(out)
    }

    // The read log of a scope the caller may write.
    pub fn reads_of(
        &self,
        by: &Actor,
        scope: &SecretScope,
        limit: usize,
    ) -> Result<Vec<SecretRead>> {
        self.check_scope(by, scope)?;
        self.secret_reads(Some(scope), limit)
    }

    // Every scope that holds secrets, in order.
    pub fn secret_scopes(&self) -> Result<Vec<SecretScope>> {
        let mut stmt = self
            .conn
            .prepare("SELECT scope FROM secret_scopes ORDER BY scope")
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(sql)?;
        let mut out = Vec::new();
        for row in rows {
            if let Ok(scope) = row.map_err(sql)?.parse() {
                out.push(scope);
            }
        }
        Ok(out)
    }

    // The newest reads of ciphertext, of one scope or of all.
    pub fn secret_reads(
        &self,
        scope: Option<&SecretScope>,
        limit: usize,
    ) -> Result<Vec<SecretRead>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT r.id, r.at, p.name, r.actor, r.session_id, r.machine, r.scope, r.env,
                 r.names, r.approval_id FROM secret_reads r JOIN people p ON p.id = r.person_id
                 WHERE ?1 IS NULL OR r.scope = ?1 ORDER BY r.id DESC LIMIT ?2",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![scope.map(|s| s.to_string()), limit as i64], |row| {
                let names: String = row.get(8)?;
                Ok(SecretRead {
                    id: row.get(0)?,
                    at: row.get(1)?,
                    person: row.get(2)?,
                    actor: row.get(3)?,
                    session: row.get(4)?,
                    machine: row.get(5)?,
                    scope: row.get(6)?,
                    env: row.get(7)?,
                    names: names
                        .split(',')
                        .filter(|n| !n.is_empty())
                        .map(str::to_string)
                        .collect(),
                    approval: row.get(9)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }
}
