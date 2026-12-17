// The vault through the server's API: devices, the ciphertext of secrets,
// the read log and rotation. A scope is a project's secrets, or the
// caller's own (the global layer).

use super::{Remote, encode, scope_path};
use crate::Result;
use crate::server::db::{
    AllowChange, AllowList, Device, ExpiryChange, NewDevice, NewSecretVersion, Recipients,
    Rotation, SecretRead, SecretVersion, SecretsOfEnv,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

// This machine's copy of each project's allow list, read when the server
// cannot be reached, so `ag secrets run` still runs from the copy of the
// vault with the same global secrets.
const ALLOW_COPY: &str = "allowed-globals";

#[derive(Serialize, Deserialize)]
struct AllowCopy {
    url: String,
    list: AllowList,
}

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

    // The global secrets that this person lets a project use. When the
    // server cannot be reached, the copy of the last answer counts.
    pub fn allowed_globals(&self, project: &str) -> Result<AllowList> {
        let path = format!("{}/secrets-allow", scope_path(Some(project))?);
        match self.get::<AllowList>(&path) {
            Ok(list) => {
                self.keep_allow_copy(project, &list);
                Ok(list)
            }
            Err(e) if e.is_unreachable() => self.allow_copy(project).ok_or(e),
            Err(e) => Err(e),
        }
    }

    // Adds and removes names in this person's list of a project.
    pub fn change_allowed_globals(
        &self,
        project: &str,
        add: &[String],
        remove: &[String],
    ) -> Result<AllowList> {
        let list: AllowList = self.send(
            "POST",
            &format!("{}/secrets-allow", scope_path(Some(project))?),
            &AllowChange {
                add: add.to_vec(),
                remove: remove.to_vec(),
            },
        )?;
        self.keep_allow_copy(project, &list);
        Ok(list)
    }

    // A copy that cannot be written only costs the offline run its globals.
    // The file is named by the project this machine asked for, checked
    // already, never by the answer.
    fn keep_allow_copy(&self, project: &str, list: &AllowList) {
        let dir = self.dir.join(ALLOW_COPY);
        let copy = AllowCopy {
            url: self.url.clone(),
            list: AllowList {
                project: project.to_string(),
                changed: false,
                ..list.clone()
            },
        };
        if let Ok(text) = serde_json::to_string(&copy)
            && std::fs::create_dir_all(&dir).is_ok()
        {
            let _ = crate::fs_util::write_atomic(
                &dir.join(format!("{project}.json")),
                text.as_bytes(),
                Some(0o600),
                true,
            );
        }
    }

    fn allow_copy(&self, project: &str) -> Option<AllowList> {
        let path = self.dir.join(ALLOW_COPY).join(format!("{project}.json"));
        let text = std::fs::read_to_string(path).ok()?;
        serde_json::from_str::<AllowCopy>(&text)
            .ok()
            .filter(|c| c.url == self.url && c.list.project == project)
            .map(|c| c.list)
    }
}
