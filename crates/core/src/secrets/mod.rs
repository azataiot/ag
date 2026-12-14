pub mod cache;
pub mod crypto;
pub mod device;
pub mod dotenv;
pub mod expiry;
pub mod guard;
pub mod key_list;
pub mod keys;
pub mod run;
pub mod stamp;
pub mod store;

use crate::{Error, Result};
use std::path::PathBuf;

pub fn config_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("A3T_CONFIG_DIR") {
        return Ok(std::path::absolute(PathBuf::from(dir))?);
    }
    let home = std::env::var_os("HOME").ok_or_else(|| Error::new("HOME is not set"))?;
    Ok(PathBuf::from(home).join(".config").join("a3t"))
}

pub fn run_dir_prefix() -> &'static str {
    "a3t-run-"
}
