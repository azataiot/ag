// The vault through the server's API: devices, the ciphertext of secrets,
// the read log and rotation. A scope is a project's secrets, or the
// caller's own (the global layer).

use super::{Remote, encode, scope_path};
use crate::Result;
use crate::server::db::{
    Device, ExpiryChange, NewDevice, NewSecretVersion, Recipients, Rotation, SecretRead,
    SecretVersion, SecretsOfEnv,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rotated {
    pub rotated: usize,
}

// What a scope still needs rotated: the versions whose ciphertext is not
// sealed to exactly its recipients of now.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stale {
    pub scope: String,
    pub versions: Vec<SecretVersion>,
}

impl Remote {
    pub fn devices(&self, revoked: bool) -> Result<Vec<Device>> {
        self.get(&format!("/devices?revoked={revoked}"))
    }

    pub fn add_device(&self, new: &NewDevice) -> Result<Device> {
        self.send("POST", "/devices", new)
    }

    pub fn vouch_device(&self, id: i64, by: i64, signature: &str) -> Result<Device> {
        self.send(
            "POST",
            &format!("/devices/{id}/sign"),
            &json!({"by": by, "signature": signature}),
        )
    }

    pub fn revoke_device(&self, id: i64) -> Result<Device> {
        self.call("DELETE", &format!("/devices/{id}"), None)
    }

    // `project` None is the caller's own secrets.
    pub fn recipients(&self, project: Option<&str>) -> Result<Recipients> {
        self.get(&format!("{}/secrets-recipients", scope_path(project)?))
    }

    pub fn list_secrets(&self, project: Option<&str>, env: Option<&str>) -> Result<SecretsOfEnv> {
        let query = env
            .map(|e| format!("?env={}", encode(e)))
            .unwrap_or_default();
        self.get(&format!("{}/secrets{query}", scope_path(project)?))
    }

    // The ciphertext of a layer and the base layer under it. The server
    // logs the read, and uses an agent session's yes for a guarded layer.
    pub fn read_secrets(
        &self,
        project: Option<&str>,
        env: &str,
        guarded: bool,
    ) -> Result<SecretsOfEnv> {
        self.get(&format!(
            "{}/secrets/{}?machine={}&guarded={guarded}",
            scope_path(project)?,
            encode(env),
            encode(&self.machine)
        ))
    }

    pub fn put_secret(
        &self,
        project: Option<&str>,
        new: &NewSecretVersion,
    ) -> Result<SecretVersion> {
        self.send(
            "PUT",
            &format!(
                "{}/secrets/{}/{}",
                scope_path(project)?,
                encode(&new.env),
                encode(&new.name)
            ),
            new,
        )
    }

    // Sets or clears when a secret stops working: the version in use, or
    // the version the change names.
    pub fn set_secret_expiry(
        &self,
        project: Option<&str>,
        env: &str,
        name: &str,
        change: &ExpiryChange,
    ) -> Result<SecretVersion> {
        self.send(
            "PUT",
            &format!(
                "{}/secrets/{}/{}/expiry",
                scope_path(project)?,
                encode(env),
                encode(name)
            ),
            change,
        )
    }

    pub fn rotate_secrets(&self, project: Option<&str>, rotation: &Rotation) -> Result<Rotated> {
        self.send(
            "POST",
            &format!("{}/secrets-rotate", scope_path(project)?),
            rotation,
        )
    }

    pub fn stale_secrets(&self) -> Result<Vec<Stale>> {
        self.get("/secrets/stale")
    }

    pub fn secret_reads(&self, project: Option<&str>, limit: usize) -> Result<Vec<SecretRead>> {
        self.get(&format!(
            "{}/secrets-reads?limit={limit}",
            scope_path(project)?
        ))
    }
}
