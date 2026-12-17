// The hub that datasets and models go to. With an ag server it is the
// server's, one for the whole team, since it names the team's namespace on
// the hub; anyone reads it and an admin changes it with `ag data hub`.
// Without a server it is in this machine's config.toml, as `ag setup`
// wrote it.
//
// It lives apart from data_cmd so that the datasets commands can change
// without touching where their hub comes from.

use ag_core::remote::Remote;
use ag_core::server::db::{HubChange, HubSettings};
use ag_core::user_settings::{HubAccess, UserSettings};
use ag_core::{Error, Result};
use clap::Args;

#[derive(Args)]
pub struct HubArgs {
    /// The hub's address, such as https://xet.example. An empty value clears it
    #[arg(long)]
    pub endpoint: Option<String>,
    /// The team's namespace on the hub, where new repos go
    #[arg(long)]
    pub namespace: Option<String>,
    /// The name of the global secret that holds the hub token, never the token
    #[arg(long = "token-name")]
    pub token_name: Option<String>,
    /// Whether the hub keeps a second copy, so a push needs no --keep
    #[arg(long, value_name = "true|false")]
    pub second_copy: Option<bool>,
}

impl HubArgs {
    fn change(self) -> HubChange {
        HubChange {
            endpoint: self.endpoint,
            namespace: self.namespace,
            token: self.token_name,
            second_copy: self.second_copy,
        }
    }
}

// What `ag data` reaches the hub with: the server's settings when this
// machine uses one, otherwise this machine's config.toml.
pub fn hub_access() -> Result<HubAccess> {
    match Remote::configured()? {
        Some(remote) => remote.hub_settings()?.access(),
        None => UserSettings::load()?.hub(),
    }
}

// `ag data hub`: prints the server's hub settings, or sets the ones given.
pub fn run(args: HubArgs) -> Result<Vec<String>> {
    let remote = Remote::configured()?.ok_or_else(|| {
        Error::new(
            "the hub settings live on the ag server, and this machine uses none: run `ag remote set <url>`, or without a server set them with `ag setup --hub-endpoint <url> --hub-namespace <name> --hub-token <secret name>`",
        )
    })?;
    let change = args.change();
    if change.is_empty() {
        return Ok(shown(&remote.hub_settings()?));
    }
    let mut lines = shown(&remote.set_hub_settings(&change)?);
    lines.push("the hub settings are on the ag server, for every machine".to_string());
    Ok(lines)
}

fn shown(settings: &HubSettings) -> Vec<String> {
    if settings.is_empty() {
        return vec![
            "the ag server has no hub for datasets yet: an admin sets it with `ag data hub --endpoint <url> --namespace <name> --token-name <secret name>`"
                .to_string(),
        ];
    }
    let or_unset = |v: &Option<String>| v.clone().unwrap_or_else(|| "(not set)".to_string());
    vec![
        format!("endpoint     {}", or_unset(&settings.endpoint)),
        format!("namespace    {}", or_unset(&settings.namespace)),
        format!("token name   {}", or_unset(&settings.token)),
        format!("second copy  {}", settings.second_copy),
    ]
}
