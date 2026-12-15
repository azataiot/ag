// A person's notifications through the server's API: what came since a
// cursor, and the settings that decide what counts. These always go with
// the person's own token, even from inside an agent's shell, since the
// notifications are the person's and an agent session may not read them.

use super::{Remote, answer_error, encode};
use crate::server::db::{Notices, NotifyChange, NotifyPrefs};
use crate::{Error, Result};
use serde::de::DeserializeOwned;

impl Remote {
    // What came since `after`, waiting up to `wait` seconds when nothing
    // has. With no cursor, only where the cursor stands now.
    pub fn notices(&self, after: Option<&str>, wait: u64) -> Result<Notices> {
        let mut path = format!("/notify?wait={wait}");
        if let Some(after) = after {
            path.push_str(&format!("&after={}", encode(after)));
        }
        self.person_call("GET", &path, None)
    }

    pub fn notify_settings(&self) -> Result<NotifyPrefs> {
        self.person_call("GET", "/notify/settings", None)
    }

    pub fn set_notify_settings(&self, change: &NotifyChange) -> Result<NotifyPrefs> {
        let body = serde_json::to_string(change).map_err(|e| Error::new(e.to_string()))?;
        self.person_call("PUT", "/notify/settings", Some(body))
    }

    fn person_call<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Option<String>,
    ) -> Result<T> {
        if self.has_session_token() {
            return Err(Error::permission(
                "this shell holds an agent session's token: notifications need a person's token, from `ag remote login`",
            ));
        }
        let (status, text) = self.raw(method, path, &self.person_token, body)?;
        if (200..300).contains(&status) {
            return serde_json::from_str(&text).map_err(|e| {
                Error::new(format!(
                    "the ag server at {} sent an answer ag cannot read: {e}",
                    self.url
                ))
            });
        }
        Err(answer_error(status, &text, &self.url))
    }
}
