// Devices: the public keys of each person's machines, and of their recovery
// key. A machine registers itself with a card signed by its own SSH key;
// another device may vouch for it by signing the card too. The server keeps
// the cards and the signatures but never decides trust: each client checks
// them against the keys it trusts (see secrets::device).

use super::secrets::SecretScope;
use super::{Db, Level, now, sql};
use crate::server::Actor;
use crate::{Error, Result};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::str::FromStr;

pub const RECOVERY: &str = "recovery";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
    #[default]
    Device,
    Recovery,
}

impl DeviceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            DeviceKind::Device => "device",
            DeviceKind::Recovery => "recovery",
        }
    }

    fn parse(text: &str) -> DeviceKind {
        if text == "recovery" {
            DeviceKind::Recovery
        } else {
            DeviceKind::Device
        }
    }
}

// One device's signature over another's card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSignature {
    pub by: i64,
    // "Ana/max": the person and the name of the device that signed.
    pub by_name: String,
    pub signature: String,
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: i64,
    pub person: String,
    pub name: String,
    pub kind: DeviceKind,
    // The age public key that secrets are sealed to.
    pub recipient: String,
    // The SSH public key that signed the card: the device's own, or for a
    // recovery key, the device that added it.
    pub signer: String,
    pub signature: String,
    pub created_at: i64,
    #[serde(default)]
    pub revoked_at: Option<i64>,
    // Other devices' signatures over this card.
    #[serde(default)]
    pub vouched: Vec<DeviceSignature>,
}

impl Device {
    // "Ana/max".
    pub fn label(&self) -> String {
        format!("{}/{}", self.person, self.name)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewDevice {
    pub name: String,
    #[serde(default)]
    pub kind: DeviceKind,
    pub recipient: String,
    pub signer: String,
    pub signature: String,
}

// Who a scope's secrets are sealed to: the live devices of the people who
// may write there, by id, and every live device, so a client can follow the
// signatures that make them trusted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Recipients {
    pub scope: String,
    pub revision: i64,
    pub recipients: Vec<i64>,
    pub devices: Vec<Device>,
}

const DEVICE_SELECT: &str = "SELECT d.id, p.name, d.name, d.kind, d.recipient, d.signer,
    d.signature, d.created_at, d.revoked_at FROM devices d JOIN people p ON p.id = d.person_id";

fn device_row(row: &rusqlite::Row) -> rusqlite::Result<Device> {
    Ok(Device {
        id: row.get(0)?,
        person: row.get(1)?,
        name: row.get(2)?,
        kind: DeviceKind::parse(&row.get::<_, String>(3)?),
        recipient: row.get(4)?,
        signer: row.get(5)?,
        signature: row.get(6)?,
        created_at: row.get(7)?,
        revoked_at: row.get(8)?,
        vouched: Vec::new(),
    })
}

fn person_only(by: &Actor, what: &str) -> Result<()> {
    if by.agent.is_some() {
        return Err(Error::permission(format!(
            "only a person's token can {what}, not an agent session's"
        )));
    }
    Ok(())
}

fn ssh_key(line: &str) -> Result<String> {
    crate::secrets::device::key_of(line).ok_or_else(|| {
        Error::invalid("signer must be an SSH public key, such as ssh-ed25519 AAAA…")
    })
}

impl Db {
    // A person registers one of their machines, or their recovery key.
    // Registering the same keys again changes nothing.
    pub fn add_device(&self, by: &Actor, new: &NewDevice) -> Result<Device> {
        person_only(by, "register a device")?;
        let name = new.name.trim();
        match new.kind {
            DeviceKind::Device => crate::server::actor::check_machine_name(name)?,
            DeviceKind::Recovery if name == RECOVERY => {}
            DeviceKind::Recovery => {
                return Err(Error::invalid(format!(
                    "a recovery key is named {RECOVERY}"
                )));
            }
        }
        age::pq::Recipient::from_str(new.recipient.trim())
            .map_err(|e| Error::invalid(format!("recipient is not an ag public key: {e}")))?;
        let signer = ssh_key(&new.signer)?;
        if !new.signature.contains("BEGIN SSH SIGNATURE") {
            return Err(Error::invalid("signature must be an SSH signature"));
        }
        if new.kind == DeviceKind::Recovery
            && !self
                .devices_of(by.person_id)?
                .iter()
                .any(|d| d.kind == DeviceKind::Device && d.signer == signer)
        {
            return Err(Error::invalid(
                "a recovery key is signed by one of your registered devices: register this machine first",
            ));
        }
        if let Some(live) = self.live_device(by.person_id, name)? {
            if live.recipient == new.recipient.trim() && live.signer == signer {
                return Ok(live);
            }
            return Err(Error::conflict(format!(
                "{} already has a device named {name} with other keys: revoke it first with `ag devices revoke {}`",
                by.person, live.id
            )));
        }
        self.conn
            .execute(
                "INSERT INTO devices (person_id, name, kind, recipient, signer, signature, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    by.person_id,
                    name,
                    new.kind.as_str(),
                    new.recipient.trim(),
                    signer,
                    new.signature,
                    now()
                ],
            )
            .map_err(sql)?;
        let id = self.conn.last_insert_rowid();
        self.record(by, "device.add", &format!("{}/{name}", by.person), None)?;
        self.device(id)
    }

    fn live_device(&self, person_id: i64, name: &str) -> Result<Option<Device>> {
        let found = self
            .conn
            .query_row(
                &format!(
                    "{DEVICE_SELECT} WHERE d.person_id = ?1 AND d.name = ?2 AND d.revoked_at IS NULL"
                ),
                params![person_id, name],
                device_row,
            )
            .optional()
            .map_err(sql)?;
        match found {
            Some(d) => Ok(Some(self.with_vouches(d)?)),
            None => Ok(None),
        }
    }

    fn devices_of(&self, person_id: i64) -> Result<Vec<Device>> {
        self.query_devices(
            &format!(
                "{DEVICE_SELECT} WHERE d.person_id = ?1 AND d.revoked_at IS NULL ORDER BY d.id"
            ),
            params![person_id],
        )
    }

    fn query_devices(&self, query: &str, args: impl rusqlite::Params) -> Result<Vec<Device>> {
        let mut stmt = self.conn.prepare(query).map_err(sql)?;
        let rows = stmt.query_map(args, device_row).map_err(sql)?;
        let found: Vec<Device> = rows.collect::<std::result::Result<_, _>>().map_err(sql)?;
        found.into_iter().map(|d| self.with_vouches(d)).collect()
    }

    fn with_vouches(&self, mut device: Device) -> Result<Device> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT s.by_device, p.name || '/' || d.name, s.signature, s.created_at
                 FROM device_signatures s JOIN devices d ON d.id = s.by_device
                 JOIN people p ON p.id = d.person_id
                 WHERE s.device_id = ?1 ORDER BY s.created_at",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([device.id], |row| {
                Ok(DeviceSignature {
                    by: row.get(0)?,
                    by_name: row.get(1)?,
                    signature: row.get(2)?,
                    at: row.get(3)?,
                })
            })
            .map_err(sql)?;
        device.vouched = rows.collect::<std::result::Result<_, _>>().map_err(sql)?;
        Ok(device)
    }

    pub fn device(&self, id: i64) -> Result<Device> {
        let found = self
            .conn
            .query_row(
                &format!("{DEVICE_SELECT} WHERE d.id = ?1"),
                [id],
                device_row,
            )
            .optional()
            .map_err(sql)?
            .ok_or_else(|| Error::not_found(format!("no device {id}")))?;
        self.with_vouches(found)
    }

    // Every device, the revoked ones too when asked, by person and name.
    pub fn devices(&self, revoked: bool) -> Result<Vec<Device>> {
        self.query_devices(
            &format!(
                "{DEVICE_SELECT} WHERE ?1 OR d.revoked_at IS NULL ORDER BY p.name, d.name, d.id"
            ),
            [revoked],
        )
    }

    // One of the person's devices signs another device's card. The
    // signature is checked by each client, not here.
    pub fn vouch_device(
        &self,
        by: &Actor,
        id: i64,
        by_device: i64,
        signature: &str,
    ) -> Result<Device> {
        person_only(by, "vouch for a device")?;
        let signer = self.device(by_device)?;
        if signer.person != by.person
            || signer.revoked_at.is_some()
            || signer.kind != DeviceKind::Device
        {
            return Err(Error::permission(format!(
                "device {by_device} is not a live device of {}",
                by.person
            )));
        }
        let target = self.device(id)?;
        if target.revoked_at.is_some() {
            return Err(Error::conflict(format!("device {id} is revoked")));
        }
        if id == by_device {
            return Err(Error::invalid("a device cannot vouch for itself"));
        }
        if !signature.contains("BEGIN SSH SIGNATURE") {
            return Err(Error::invalid("signature must be an SSH signature"));
        }
        self.conn
            .execute(
                "INSERT INTO device_signatures (device_id, by_device, signature, created_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (device_id, by_device) DO UPDATE SET signature = ?3, created_at = ?4",
                params![id, by_device, signature, now()],
            )
            .map_err(sql)?;
        self.record(by, "device.trust", &target.label(), None)?;
        self.device(id)
    }

    // A person revokes one of their own devices. Every scope it could
    // read then needs rotating, which the secrets pages show.
    pub fn revoke_device(&self, by: &Actor, id: i64) -> Result<Device> {
        person_only(by, "revoke a device")?;
        let device = self.device(id)?;
        if device.person != by.person {
            return Err(Error::permission(format!(
                "device {id} belongs to {}, not {}",
                device.person, by.person
            )));
        }
        if device.revoked_at.is_some() {
            return Ok(device);
        }
        self.conn
            .execute(
                "UPDATE devices SET revoked_at = ?2 WHERE id = ?1",
                params![id, now()],
            )
            .map_err(sql)?;
        self.record(by, "device.revoke", &device.label(), None)?;
        self.device(id)
    }

    // The people whose devices a scope's secrets are sealed to: the people
    // who may write in a project (everyone, while it names no one), or the
    // person whose own secrets they are.
    pub(super) fn scope_people(&self, scope: &SecretScope) -> Result<Vec<i64>> {
        let query = match scope {
            SecretScope::Person(_) => {
                "SELECT id FROM people WHERE name = ?1 AND removed_at IS NULL"
            }
            SecretScope::Project(_) => {
                "SELECT p.id FROM people p WHERE p.removed_at IS NULL AND (
                    NOT EXISTS (SELECT 1 FROM access WHERE project = ?1)
                    OR EXISTS (SELECT 1 FROM access a WHERE a.project = ?1
                        AND a.person_id = p.id AND a.level = 'write'))
                 ORDER BY p.id"
            }
        };
        let key = match scope {
            SecretScope::Person(person) => person,
            SecretScope::Project(project) => project,
        };
        let mut stmt = self.conn.prepare(query).map_err(sql)?;
        let rows = stmt.query_map([key], |row| row.get(0)).map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    // The live devices that a scope's secrets are sealed to now, by id.
    pub fn scope_recipients(&self, scope: &SecretScope) -> Result<Vec<i64>> {
        let mut out = Vec::new();
        for person in self.scope_people(scope)? {
            out.extend(self.devices_of(person)?.into_iter().map(|d| d.id));
        }
        out.sort();
        Ok(out)
    }

    // Refuses an actor who may not read or write a scope's secrets.
    pub(super) fn check_scope(&self, by: &Actor, scope: &SecretScope) -> Result<()> {
        match scope {
            SecretScope::Person(person) if *person == by.person => Ok(()),
            SecretScope::Person(person) => Err(Error::permission(format!(
                "the own secrets of {person} are theirs alone"
            ))),
            SecretScope::Project(project) => self.check_access(by, project, Level::Write),
        }
    }

    pub fn recipients(&self, by: &Actor, scope: &SecretScope) -> Result<Recipients> {
        self.check_scope(by, scope)?;
        Ok(Recipients {
            scope: scope.to_string(),
            revision: self.scope_revision(scope)?,
            recipients: self.scope_recipients(scope)?,
            devices: self.devices(false)?,
        })
    }
}
