#[cfg(test)]
mod tests;

use super::diagnostics;
use crate::project::CONFIG_FILE;
use crate::{Error, Project, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub const SCHEMA: &str = include_str!("../../../../docs/specs/ag-toml/ag.schema.json");

static CONTRACT: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(SCHEMA).expect("bundled schema is JSON"));
static VALIDATOR: LazyLock<jsonschema::Validator> =
    LazyLock::new(|| jsonschema::validator_for(&CONTRACT).expect("bundled schema is valid"));

pub fn check(cwd: &Path, file: Option<&Path>) -> Result<PathBuf> {
    let path = match file {
        Some(file) => cwd.join(file),
        None => Project::find_file(cwd)?.ok_or_else(|| {
            Error::not_found(format!(
                "no {CONFIG_FILE} in {} or any parent folder",
                cwd.display()
            ))
        })?,
    };
    let text = std::fs::read_to_string(&path).map_err(|error| Error::io(&path, error))?;
    let table: toml::Table = text
        .parse()
        .map_err(|error| diagnostics::syntax(&path, &text, error))?;
    let instance = json_value(toml::Value::Table(table));
    if let Err(error) = VALIDATOR.validate(&instance) {
        return Err(diagnostics::constraint(&path, &CONTRACT, &error));
    }
    Ok(path)
}

fn json_value(value: toml::Value) -> Value {
    match value {
        toml::Value::String(s) => Value::String(s),
        toml::Value::Integer(n) => n.into(),
        toml::Value::Float(n) => n.into(),
        toml::Value::Boolean(b) => Value::Bool(b),
        // JSON has no date type. Null passes opaque extension fields and fails typed settings.
        toml::Value::Datetime(_) => Value::Null,
        toml::Value::Array(items) => Value::Array(items.into_iter().map(json_value).collect()),
        toml::Value::Table(table) => {
            Value::Object(table.into_iter().map(|(k, v)| (k, json_value(v))).collect())
        }
    }
}
