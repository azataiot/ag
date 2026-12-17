use crate::secrets::config_dir;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const FILE: &str = "config.toml";
const DEFAULT_OWNER: &str = "owner";
// A comment author with this prefix is an agent, so the owner cannot have it.
pub const AGENT_PREFIX: &str = "agent@";

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UserSettings {
    #[serde(default, skip_serializing_if = "Owner::is_empty")]
    owner: Owner,
    #[serde(default, skip_serializing_if = "HubSettings::is_empty")]
    hub: HubSettings,
    // `ag worktree` reads its own `[wt]` table; kept as written so that an
    // update of the other settings does not drop it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wt: Option<toml::Table>,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Owner {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

impl Owner {
    fn is_empty(&self) -> bool {
        self.name.is_none()
    }
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct HubSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    namespace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    second_copy: bool,
}

impl HubSettings {
    fn is_empty(&self) -> bool {
        *self == HubSettings::default()
    }
}

pub struct HubAccess {
    pub endpoint: String,
    pub namespace: String,
    pub token_name: String,
    pub second_copy: bool,
}

#[derive(Debug, Default)]
pub struct Update {
    pub owner: Option<String>,
    pub hub_endpoint: Option<String>,
    pub hub_namespace: Option<String>,
    pub hub_token: Option<String>,
}

impl Update {
    fn is_empty(&self) -> bool {
        self.owner.is_none()
            && self.hub_endpoint.is_none()
            && self.hub_namespace.is_none()
            && self.hub_token.is_none()
    }
}

pub fn file() -> Result<PathBuf> {
    Ok(config_dir()?.join(FILE))
}

fn check_owner(name: &str) -> Result<()> {
    if name.trim().is_empty() || name != name.trim() || name.chars().any(char::is_control) {
        return Err(Error::new(format!(
            "owner name {name:?} must be one line of text with no space at its ends"
        )));
    }
    if name.starts_with(AGENT_PREFIX) {
        return Err(Error::new(format!(
            "owner name {name:?} must not start with {AGENT_PREFIX}: that prefix marks an agent"
        )));
    }
    Ok(())
}

pub(crate) fn check_word(what: &str, value: &str) -> Result<()> {
    if value.is_empty() || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(Error::new(format!(
            "{what} {value:?} must be one word with no space"
        )));
    }
    Ok(())
}

// A hub endpoint carries a bearer token, so non-loopback hosts require https.
pub(crate) fn check_hub_endpoint(value: &str) -> Result<()> {
    check_word("hub endpoint", value)?;
    let trimmed = value.trim_end_matches('/');
    let (https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(Error::new(format!(
            "hub endpoint {value:?} must start with https:// (or http:// on loopback)"
        )));
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains(['?', '#', '@']) {
        return Err(Error::new(format!(
            "hub endpoint {value:?} must name a valid host"
        )));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !authority.ends_with(']') => (h, Some(p)),
        _ => (authority, None),
    };
    if host.is_empty() || !port.is_none_or(|p| p.parse::<u16>().is_ok_and(|p| p > 0)) {
        return Err(Error::new(format!(
            "hub endpoint {value:?} must name a valid host and port"
        )));
    }
    let loopback = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
    if !https && !loopback {
        return Err(Error::new(format!(
            "hub endpoint {value:?} must use https:// for a non-loopback host"
        )));
    }
    Ok(())
}

impl UserSettings {
    pub fn load() -> Result<UserSettings> {
        let path = file()?;
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(UserSettings::default());
            }
            Err(e) => return Err(Error::new(format!("cannot read {}: {e}", path.display()))),
        };
        let settings: UserSettings = toml::from_str(&text).map_err(|e| {
            Error::new(format!(
                "{} is not valid, fix or remove it: {e}",
                path.display()
            ))
        })?;
        if let Some(name) = &settings.owner.name {
            check_owner(name)?;
        }
        if let Some(endpoint) = &settings.hub.endpoint {
            check_hub_endpoint(endpoint)?;
        }
        Ok(settings)
    }

    pub fn owner(&self) -> &str {
        self.owner.name.as_deref().unwrap_or(DEFAULT_OWNER)
    }

    pub fn hub(&self) -> Result<HubAccess> {
        let hub = &self.hub;
        match (&hub.endpoint, &hub.namespace, &hub.token) {
            (Some(endpoint), Some(namespace), Some(token)) => Ok(HubAccess {
                endpoint: endpoint.trim_end_matches('/').to_string(),
                namespace: namespace.clone(),
                token_name: token.clone(),
                second_copy: hub.second_copy,
            }),
            _ => Err(Error::new(format!(
                "the hub is not set up in {}. Run `ag setup --hub-endpoint <url> --hub-namespace <name> --hub-token <secret name>`",
                file()?.display()
            ))),
        }
    }

    // Writes the values that are given and keeps the others. None when the
    // file already holds them.
    pub fn update(update: Update) -> Result<Option<PathBuf>> {
        if update.is_empty() {
            return Ok(None);
        }
        let mut settings = UserSettings::load()?;
        let before = toml::to_string(&settings).map_err(|e| Error::new(e.to_string()))?;
        if let Some(name) = update.owner {
            check_owner(&name)?;
            settings.owner.name = Some(name);
        }
        if let Some(endpoint) = update.hub_endpoint {
            check_hub_endpoint(&endpoint)?;
            settings.hub.endpoint = Some(endpoint);
        }
        if let Some(namespace) = update.hub_namespace {
            check_word("hub namespace", &namespace)?;
            settings.hub.namespace = Some(namespace);
        }
        if let Some(token) = update.hub_token {
            check_word("hub token name", &token)?;
            settings.hub.token = Some(token);
        }
        let after = toml::to_string(&settings).map_err(|e| Error::new(e.to_string()))?;
        if after == before {
            return Ok(None);
        }
        let path = file()?;
        if let Some(parent) = path.parent() {
            crate::fs_util::ensure_private_dir(parent)?;
        }
        crate::fs_util::write_atomic(&path, after.as_bytes(), Some(0o600), true)?;
        Ok(Some(path))
    }
}

#[cfg(test)]
mod tests {
    use super::check_hub_endpoint;

    #[test]
    fn hub_endpoint_requires_https_off_loopback() {
        assert!(check_hub_endpoint("https://xet.example").is_ok());
        assert!(check_hub_endpoint("https://xet.example:8443/sub").is_ok());
        assert!(check_hub_endpoint("http://127.0.0.1:8080").is_ok());
        assert!(check_hub_endpoint("http://localhost:8080").is_ok());
        assert!(check_hub_endpoint("http://[::1]:8080").is_ok());
        assert!(check_hub_endpoint("http://xet.example").is_err());
        assert!(check_hub_endpoint("ftp://xet.example").is_err());
        assert!(check_hub_endpoint("https://user@xet.example").is_err());
        assert!(check_hub_endpoint("https://").is_err());
    }
}
