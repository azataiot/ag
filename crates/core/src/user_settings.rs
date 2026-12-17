use crate::secrets::config_dir;
use crate::{Error, Result};
use std::path::PathBuf;

// This machine's own settings, such as the `[wt]` table of `ag worktree`.
const FILE: &str = "config.toml";
// A comment author with this prefix is an agent, so the owner cannot have it.
pub const AGENT_PREFIX: &str = "agent@";

pub struct HubAccess {
    pub endpoint: String,
    pub namespace: String,
    pub token_name: String,
    pub second_copy: bool,
}

pub fn file() -> Result<PathBuf> {
    Ok(config_dir()?.join(FILE))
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
