// The vault through the server's API: devices, the ciphertext of secrets,
// the read log and rotation. A scope is a project's secrets, or the
// caller's own (the global layer).

use super::{Remote, encode, scope_path};
use crate::Result;
use crate::server::db::{
    AllowChange, AllowList, Device, ExpiryChange, NewDevice, NewSecretVersion, Recipients,
    Rotation, SecretRead, SecretVersion, SecretsOfEnv,
};
use crate::server::rename::CopyCheck;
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

// About the most one rotation request holds, well under the 2 MB that an
// ag server takes by default.
const ROTATE_PART: usize = 1024 * 1024;

// The versions in order, in parts whose JSON stays within `limit`. A
// version larger than that goes in a part of its own.
fn rotation_parts(
    versions: &[NewSecretVersion],
    limit: usize,
) -> Result<Vec<Vec<NewSecretVersion>>> {
    let mut parts: Vec<Vec<NewSecretVersion>> = Vec::new();
    let mut size = 0;
    for version in versions {
        let len = serde_json::to_string(version)
            .map_err(|e| crate::Error::new(e.to_string()))?
            .len()
            + 1;
        match parts.last_mut() {
            Some(part) if size + len <= limit => part.push(version.clone()),
            _ => {
                parts.push(vec![version.clone()]);
                size = 0;
            }
        }
        size += len;
    }
    Ok(parts)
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

    pub fn copy_check(&self, project: &str, from: &str) -> Result<CopyCheck> {
        self.get(&format!(
            "{}/secrets-copy?from={}",
            scope_path(Some(project))?,
            encode(from)
        ))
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

    // A rotation goes in parts of about `ROTATE_PART` each, so a whole
    // scope fits the body limit of any ag server, old ones too. Each part
    // stands on its own on the server: when one fails, the parts before it
    // are rotated, and the next rotation finds only the rest stale.
    pub fn rotate_secrets(&self, project: Option<&str>, rotation: &Rotation) -> Result<Rotated> {
        let path = format!("{}/secrets-rotate", scope_path(project)?);
        let mut rotated = 0;
        for versions in rotation_parts(&rotation.versions, ROTATE_PART)? {
            let part = Rotation {
                device: rotation.device,
                versions,
            };
            rotated += self.send::<Rotated>("POST", &path, &part)?.rotated;
        }
        Ok(Rotated { rotated })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn version(name: &str, bytes: usize) -> NewSecretVersion {
        NewSecretVersion {
            env: "base".to_string(),
            name: name.to_string(),
            version: "v1".to_string(),
            ciphertext: Some("A".repeat(bytes)),
            ..Default::default()
        }
    }

    fn size(part: &[NewSecretVersion]) -> usize {
        serde_json::to_string(part).unwrap().len()
    }

    #[test]
    fn a_rotation_goes_in_parts_within_the_limit_and_in_order() {
        let versions: Vec<_> = (0..12)
            .map(|i| version(&format!("S{i}"), 300 * 1024))
            .collect();
        let parts = rotation_parts(&versions, ROTATE_PART).unwrap();
        assert!(parts.len() > 1);
        assert!(parts.iter().all(|p| size(p) <= ROTATE_PART + 1024));
        let names: Vec<_> = parts.iter().flatten().map(|v| v.name.clone()).collect();
        let wanted: Vec<_> = versions.iter().map(|v| v.name.clone()).collect();
        assert_eq!(names, wanted);
    }

    #[test]
    fn a_version_over_the_limit_goes_alone() {
        let versions = vec![
            version("SMALL", 10),
            version("LARGE", 2 * ROTATE_PART),
            version("TINY", 10),
        ];
        let parts = rotation_parts(&versions, ROTATE_PART).unwrap();
        let names: Vec<Vec<&str>> = parts
            .iter()
            .map(|p| p.iter().map(|v| v.name.as_str()).collect())
            .collect();
        assert_eq!(names, vec![vec!["SMALL"], vec!["LARGE"], vec!["TINY"]]);
    }

    #[test]
    fn a_small_rotation_is_one_part() {
        let versions = vec![version("A", 10), version("B", 10)];
        assert_eq!(rotation_parts(&versions, ROTATE_PART).unwrap().len(), 1);
        assert!(rotation_parts(&[], ROTATE_PART).unwrap().is_empty());
    }
}
