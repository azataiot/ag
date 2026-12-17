// The hub that datasets and models go to, for the whole server: its
// address, the team's namespace on it, the name of the global secret that
// holds the token, and whether a second copy is kept. They name the team's
// place on the hub, so they live here and not on each machine. Anyone who
// signs in reads them, since `ag data` needs them on every machine; only an
// admin changes them. No token is kept here, only the name of the secret.

use super::Db;
use crate::server::Actor;
use crate::user_settings::{HubAccess, check_hub_endpoint, check_word};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

pub const HUB_ENDPOINT: &str = "hub.endpoint";
pub const HUB_NAMESPACE: &str = "hub.namespace";
pub const HUB_TOKEN: &str = "hub.token";
pub const HUB_SECOND_COPY: &str = "hub.second_copy";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    // The name of the global secret that holds the hub token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default)]
    pub second_copy: bool,
}

// A change: each value given is set, an empty text clears it, and a value
// left out stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second_copy: Option<bool>,
}

impl HubChange {
    pub fn is_empty(&self) -> bool {
        *self == HubChange::default()
    }
}

impl HubSettings {
    pub fn is_empty(&self) -> bool {
        *self == HubSettings::default()
    }

    // What `ag data` needs, or what to run when a value is missing.
    pub fn access(&self) -> Result<HubAccess> {
        match (&self.endpoint, &self.namespace, &self.token) {
            (Some(endpoint), Some(namespace), Some(token)) => Ok(HubAccess {
                endpoint: endpoint.trim_end_matches('/').to_string(),
                namespace: namespace.clone(),
                token_name: token.clone(),
                second_copy: self.second_copy,
            }),
            _ => Err(Error::new(
                "the ag server has no hub for datasets yet: an admin sets it with `ag data hub --endpoint <url> --namespace <name> --token-name <secret name>`",
            )),
        }
    }
}

// A value to set: None for one left out or given empty.
fn given(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|v| !v.is_empty())
}

impl Db {
    pub fn hub_settings(&self) -> Result<HubSettings> {
        let second_copy = match self.setting(HUB_SECOND_COPY)?.as_deref() {
            None | Some("false") => false,
            Some("true") => true,
            Some(other) => {
                return Err(Error::new(format!(
                    "{HUB_SECOND_COPY} on the server is {other:?}, not true or false: set it again with `ag data hub --second-copy true|false`"
                )));
            }
        };
        Ok(HubSettings {
            endpoint: self.setting(HUB_ENDPOINT)?,
            namespace: self.setting(HUB_NAMESPACE)?,
            token: self.setting(HUB_TOKEN)?,
            second_copy,
        })
    }

    // Only an admin changes them, never an agent, and each change is in the
    // event log with who made it.
    pub fn set_hub_settings(&self, by: &Actor, change: &HubChange) -> Result<HubSettings> {
        if !self.is_admin(by)? {
            return Err(Error::permission(match &by.agent {
                Some(_) => "an agent never changes the hub settings: an admin of the ag server does, with `ag data hub` in their own terminal".to_string(),
                None => format!(
                    "{} is not an admin of the ag server: an admin changes the hub settings, and the server's host names admins with `ag server admin add <name>`",
                    by.person
                ),
            }));
        }
        if change.is_empty() {
            return Err(Error::invalid(
                "the change names no hub setting: give --endpoint, --namespace, --token-name or --second-copy",
            ));
        }
        if let Some(endpoint) = given(&change.endpoint) {
            check_hub_endpoint(endpoint).map_err(|e| Error::invalid(e.to_string()))?;
        }
        if let Some(namespace) = given(&change.namespace) {
            check_word("hub namespace", namespace).map_err(|e| Error::invalid(e.to_string()))?;
        }
        if let Some(token) = given(&change.token) {
            crate::secrets::store::check_name(token)
                .map_err(|e| Error::invalid(format!("hub token name {token:?}: {e}")))?;
        }
        let before = self.hub_settings()?;
        for (key, value) in [
            (HUB_ENDPOINT, &change.endpoint),
            (HUB_NAMESPACE, &change.namespace),
            (HUB_TOKEN, &change.token),
        ] {
            if value.is_some() {
                self.set_setting(key, given(value))?;
            }
        }
        if let Some(second_copy) = change.second_copy {
            let value = second_copy.then_some("true");
            self.set_setting(HUB_SECOND_COPY, value)?;
        }
        let after = self.hub_settings()?;
        if after != before {
            self.record(by, "hub.settings", "hub", None)?;
        }
        Ok(after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(db: &Db, name: &str) -> Actor {
        db.add_person(name).unwrap();
        db.authenticate(&db.add_person_token(name, "").unwrap())
            .unwrap()
            .unwrap()
    }

    #[test]
    fn an_admin_sets_them_and_another_person_may_not() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let sam = person(&db, "Sam");
        assert!(db.hub_settings().unwrap().is_empty());
        assert!(db.hub_settings().unwrap().access().is_err());

        let set = db
            .set_hub_settings(
                &ana,
                &HubChange {
                    endpoint: Some("https://xet.example/".into()),
                    namespace: Some("acme".into()),
                    token: Some("HUB_TOKEN".into()),
                    second_copy: Some(true),
                },
            )
            .unwrap();
        let access = set.access().unwrap();
        assert_eq!(access.endpoint, "https://xet.example");
        assert_eq!(access.namespace, "acme");
        assert_eq!(access.token_name, "HUB_TOKEN");
        assert!(access.second_copy);
        assert_eq!(db.events(10).unwrap()[0].action, "hub.settings");

        let refused = db.set_hub_settings(
            &sam,
            &HubChange {
                namespace: Some("other".into()),
                ..Default::default()
            },
        );
        assert!(refused.unwrap_err().to_string().contains("not an admin"));
        assert_eq!(
            db.hub_settings().unwrap().namespace.as_deref(),
            Some("acme")
        );

        // A value left out stays, and an empty one clears.
        let changed = db
            .set_hub_settings(
                &ana,
                &HubChange {
                    namespace: Some(String::new()),
                    second_copy: Some(false),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(changed.namespace, None);
        assert_eq!(changed.token.as_deref(), Some("HUB_TOKEN"));
        assert!(!changed.second_copy);
    }

    #[test]
    fn bad_values_change_nothing() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        for change in [
            HubChange::default(),
            HubChange {
                endpoint: Some("http://xet.example".into()),
                ..Default::default()
            },
            HubChange {
                namespace: Some("two words".into()),
                ..Default::default()
            },
            HubChange {
                token: Some("not a name".into()),
                ..Default::default()
            },
        ] {
            assert!(db.set_hub_settings(&ana, &change).is_err(), "{change:?}");
        }
        assert!(db.hub_settings().unwrap().is_empty());
    }
}
