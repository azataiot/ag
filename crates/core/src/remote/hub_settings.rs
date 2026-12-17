// The server's hub settings for datasets, through its API: anyone signed
// in reads them, and an admin changes them.

use super::Remote;
use crate::Result;
use crate::server::db::{HubChange, HubSettings};

impl Remote {
    pub fn hub_settings(&self) -> Result<HubSettings> {
        self.get("/settings/hub")
    }

    pub fn set_hub_settings(&self, change: &HubChange) -> Result<HubSettings> {
        self.send("PUT", "/settings/hub", change)
    }
}
