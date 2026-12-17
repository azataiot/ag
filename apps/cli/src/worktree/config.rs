use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use serde::Deserialize;

use crate::worktree::render::{Column, Field, parse_list};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Table,
    Plain,
    Json,
}

impl FromStr for Format {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "table" => Ok(Format::Table),
            "plain" => Ok(Format::Plain),
            "json" => Ok(Format::Json),
            other => Err(format!("unknown format: {other}")),
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Layer {
    pub format: Option<Format>,
    pub format_tty: Option<Format>,
    pub format_pipe: Option<Format>,
    pub head_length: Option<usize>,
    pub table_columns: Option<Vec<Column>>,
    pub plain_columns: Option<Vec<Column>>,
    pub columns: Option<Vec<Column>>,
    pub fields: Option<Vec<Field>>,
    pub worktree_path: Option<String>,
    pub worktree_include: Option<String>,
    pub add_base: Option<String>,
    pub slim: SlimLayer,
}

// `slim` settings: older_than and warm replace the ones before, extra and
// exclude add to them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SlimLayer {
    pub older_than: Option<Duration>,
    pub extra: Vec<String>,
    pub exclude: Vec<String>,
    pub warm: Option<Vec<String>>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Settings {
    pub format: Option<Format>,
    pub format_tty: Format,
    pub format_pipe: Format,
    pub head_length: usize,
    pub table_columns: Vec<Column>,
    pub plain_columns: Vec<Column>,
    pub columns: Option<Vec<Column>>,
    pub fields: Vec<Field>,
    pub worktree_path: String,
    pub worktree_include: String,
    pub add_base: Option<String>,
    pub slim_older_than: Option<Duration>,
    pub slim_dirs: Vec<String>,
    pub slim_exclude: Vec<String>,
    pub warm: Option<Vec<String>>,
}

impl Settings {
    pub fn mode(&self, is_terminal: bool) -> Format {
        self.format.unwrap_or(if is_terminal {
            self.format_tty
        } else {
            self.format_pipe
        })
    }

    pub fn columns_for(&self, mode: Format) -> &[Column] {
        self.columns.as_deref().unwrap_or(match mode {
            Format::Table => &self.table_columns,
            Format::Plain | Format::Json => &self.plain_columns,
        })
    }
}

pub fn resolve(layers: &[Layer]) -> Settings {
    let mut settings = Settings {
        format: None,
        format_tty: Format::Table,
        format_pipe: Format::Plain,
        head_length: 8,
        table_columns: vec![
            Column::Name,
            Column::Branch,
            Column::Head,
            Column::State,
            Column::Path,
        ],
        plain_columns: vec![Column::Path, Column::Head, Column::Branch, Column::State],
        columns: None,
        fields: vec![
            Field::Path,
            Field::Head,
            Field::Branch,
            Field::Bare,
            Field::Locked,
            Field::Prunable,
            Field::Current,
        ],
        worktree_path: "~/.worktrees/{repo}/{name}".to_string(),
        worktree_include: ".worktreeinclude".to_string(),
        add_base: None,
        slim_older_than: None,
        slim_dirs: ag_core::worktree::slim::DEFAULT_DIRS
            .iter()
            .map(|dir| dir.to_string())
            .collect(),
        slim_exclude: Vec::new(),
        warm: None,
    };
    for layer in layers {
        if let Some(format) = layer.format {
            settings.format = Some(format);
        }
        if let Some(format) = layer.format_tty {
            settings.format_tty = format;
        }
        if let Some(format) = layer.format_pipe {
            settings.format_pipe = format;
        }
        if let Some(length) = layer.head_length {
            settings.head_length = length;
        }
        if let Some(columns) = &layer.table_columns {
            settings.table_columns = columns.clone();
        }
        if let Some(columns) = &layer.plain_columns {
            settings.plain_columns = columns.clone();
        }
        if let Some(columns) = &layer.columns {
            settings.columns = Some(columns.clone());
        }
        if let Some(fields) = &layer.fields {
            settings.fields = fields.clone();
        }
        if let Some(path) = &layer.worktree_path {
            settings.worktree_path = path.clone();
        }
        if let Some(include) = &layer.worktree_include {
            settings.worktree_include = include.clone();
        }
        if let Some(base) = &layer.add_base {
            settings.add_base = Some(base.clone());
        }
        if let Some(age) = layer.slim.older_than {
            settings.slim_older_than = Some(age);
        }
        settings.slim_dirs.extend(layer.slim.extra.iter().cloned());
        settings
            .slim_exclude
            .extend(layer.slim.exclude.iter().cloned());
        if let Some(warm) = &layer.slim.warm {
            settings.warm = Some(warm.clone());
        }
    }
    settings
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    head_length: Option<usize>,
    format: Option<FormatSection>,
    table: Option<ColumnsSection>,
    plain: Option<ColumnsSection>,
    json: Option<FieldsSection>,
    worktree: Option<WorktreeSection>,
    add: Option<AddSection>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorktreeSection {
    path: Option<String>,
    include: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct AddSection {
    base: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FormatSection {
    tty: Option<Format>,
    pipe: Option<Format>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ColumnsSection {
    columns: Option<Vec<Column>>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FieldsSection {
    fields: Option<Vec<Field>>,
}

impl FileConfig {
    fn into_layer(self) -> Result<Layer, String> {
        let format = self.format.unwrap_or_default();
        let worktree = self.worktree.unwrap_or_default();
        let add = self.add.unwrap_or_default();
        Ok(Layer {
            format: None,
            format_tty: format.tty,
            format_pipe: format.pipe,
            head_length: self.head_length.map(head_length).transpose()?,
            table_columns: self.table.and_then(|section| section.columns),
            plain_columns: self.plain.and_then(|section| section.columns),
            columns: None,
            fields: self.json.and_then(|section| section.fields),
            worktree_path: worktree.path,
            worktree_include: worktree.include,
            add_base: add.base,
            slim: SlimLayer::default(),
        })
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct UserConfig {
    head_length: Option<usize>,
    path: Option<String>,
    include: Option<String>,
    base: Option<String>,
    format: Option<FormatSection>,
    table: Option<ColumnsSection>,
    plain: Option<ColumnsSection>,
    json: Option<FieldsSection>,
    slim: Option<UserSlim>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct UserSlim {
    older_than: Option<String>,
    #[serde(default)]
    extra: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectSlim {
    older_than: Option<String>,
    #[serde(default)]
    extra: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
    warm: Option<Vec<String>>,
}

impl UserConfig {
    fn into_layer(self) -> Result<Layer, String> {
        let format = self.format.unwrap_or_default();
        Ok(Layer {
            format: None,
            format_tty: format.tty,
            format_pipe: format.pipe,
            head_length: self
                .head_length
                .map(head_length)
                .transpose()
                .map_err(|error| format!("[wt]: {error}"))?,
            table_columns: self.table.and_then(|section| section.columns),
            plain_columns: self.plain.and_then(|section| section.columns),
            columns: None,
            fields: self.json.and_then(|section| section.fields),
            worktree_path: self.path,
            worktree_include: self.include,
            add_base: self.base,
            slim: match self.slim {
                Some(slim) => SlimLayer {
                    older_than: slim
                        .older_than
                        .as_deref()
                        .map(parse_age)
                        .transpose()
                        .map_err(|error| format!("[wt.slim] older_than: {error}"))?,
                    extra: slim.extra,
                    exclude: slim.exclude,
                    warm: None,
                },
                None => SlimLayer::default(),
            },
        })
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct GitWorktree {
    path: Option<String>,
    base: Option<String>,
    // Read by `ag init`; named here so that it is not an unknown key.
    #[allow(dead_code)]
    include_source: Option<IncludeSource>,
    slim: Option<ProjectSlim>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum IncludeSource {
    Store,
    Repo,
    None,
}

// An age such as 30m, 12h, 7d or 2w.
pub fn parse_age(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let unit = text.chars().last().ok_or("an age such as 7d is needed")?;
    let seconds = match unit {
        'm' => 60,
        'h' => 60 * 60,
        'd' => 24 * 60 * 60,
        'w' => 7 * 24 * 60 * 60,
        _ => {
            return Err(format!(
                "{text}: give a number and m, h, d or w, such as 7d"
            ));
        }
    };
    let count: u64 = text[..text.len() - 1]
        .parse()
        .map_err(|_| format!("{text}: give a number and m, h, d or w, such as 7d"))?;
    Ok(Duration::from_secs(count * seconds))
}

const HEAD_LENGTH_RANGE: &str = "head_length must be 1 to 40";

fn head_length(value: usize) -> Result<usize, String> {
    if (1..=40).contains(&value) {
        Ok(value)
    } else {
        Err(HEAD_LENGTH_RANGE.to_string())
    }
}

// The legacy w3 user file, read so that settings made for w3 keep working.
pub fn legacy_user_file(xdg_config_home: Option<&str>, home: Option<&Path>) -> Option<PathBuf> {
    match xdg_config_home.filter(|dir| !dir.is_empty()) {
        Some(dir) => Some(Path::new(dir).join("w3/config.toml")),
        None => home.map(|home| home.join(".config/w3/config.toml")),
    }
}

// The nearest project file, `ag.toml`. A folder with only the former
// `az.toml` is an error that says to rename it.
pub fn repo_file(cwd: &Path) -> Result<Option<PathBuf>, String> {
    ag_core::Project::find_file(cwd).map_err(|error| error.to_string())
}

pub fn load_user_file(path: &Path) -> Result<Layer, String> {
    let Some(text) = read(path)? else {
        return Ok(Layer::default());
    };
    let config: FileConfig = toml::from_str(&text).map_err(|error| at(path, error.message()))?;
    config.into_layer().map_err(|error| at(path, &error))
}

// The `[wt]` table of ag's own user settings file.
pub fn load_ag_user_file(path: &Path) -> Result<Layer, String> {
    let Some(mut table) = read_table(path)? else {
        return Ok(Layer::default());
    };
    let Some(section) = table.remove("wt") else {
        return Ok(Layer::default());
    };
    let config: UserConfig = section
        .try_into()
        .map_err(|error: toml::de::Error| at(path, &format!("[wt]: {}", error.message())))?;
    config.into_layer().map_err(|error| at(path, &error))
}

// The legacy `[w3]` table of a project file.
pub fn load_repo_file(path: &Path) -> Result<Layer, String> {
    let Some(mut table) = read_table(path)? else {
        return Ok(Layer::default());
    };
    let Some(section) = table.remove("w3") else {
        return Ok(Layer::default());
    };
    let config: FileConfig = section
        .try_into()
        .map_err(|error: toml::de::Error| at(path, error.message()))?;
    config.into_layer().map_err(|error| at(path, &error))
}

// `[git.worktree]` of a project file: where worktrees go and where new
// branches start. Other keys of the table belong to other commands.
pub fn load_git_worktree(path: &Path) -> Result<Layer, String> {
    let Some(table) = read_table(path)? else {
        return Ok(Layer::default());
    };
    let Some(worktree) = table.get("git").and_then(|git| git.get("worktree")) else {
        return Ok(Layer::default());
    };
    let config: GitWorktree = worktree
        .clone()
        .try_into()
        .map_err(|error: toml::de::Error| {
            at(path, &format!("[git.worktree]: {}", error.message()))
        })?;
    let slim = match config.slim {
        Some(slim) => SlimLayer {
            older_than: slim
                .older_than
                .as_deref()
                .map(parse_age)
                .transpose()
                .map_err(|error| at(path, &format!("[git.worktree.slim] older_than: {error}")))?,
            extra: slim.extra,
            exclude: slim.exclude,
            warm: slim.warm,
        },
        None => SlimLayer::default(),
    };
    Ok(Layer {
        worktree_path: config.path,
        add_base: config.base,
        slim,
        ..Layer::default()
    })
}

fn read_table(path: &Path) -> Result<Option<toml::Table>, String> {
    let Some(text) = read(path)? else {
        return Ok(None);
    };
    toml::from_str(&text)
        .map(Some)
        .map_err(|error: toml::de::Error| at(path, error.message()))
}

fn read(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(at(path, &error.to_string())),
    }
}

fn at(path: &Path, message: &str) -> String {
    format!("{}: {message}", path.display())
}

// The names of the environment variables of one generation.
pub struct EnvNames {
    pub format: &'static str,
    pub head_length: &'static str,
    pub columns: &'static str,
    pub fields: &'static str,
    pub path: &'static str,
    pub include: &'static str,
    pub base: &'static str,
}

pub const ENV: EnvNames = EnvNames {
    format: "AG_WT_FORMAT",
    head_length: "AG_WT_HEAD_LENGTH",
    columns: "AG_WT_COLUMNS",
    fields: "AG_WT_FIELDS",
    path: "AG_WT_PATH",
    include: "AG_WT_INCLUDE",
    base: "AG_WT_BASE",
};

// The names w3 read. They still work, and the names above win.
pub const LEGACY_ENV: EnvNames = EnvNames {
    format: "W3_FORMAT",
    head_length: "W3_HEAD_LENGTH",
    columns: "W3_COLUMNS",
    fields: "W3_FIELDS",
    path: "W3_WORKTREE_PATH",
    include: "W3_WORKTREE_INCLUDE",
    base: "W3_ADD_BASE",
};

pub fn from_env(names: &EnvNames, var: impl Fn(&str) -> Option<String>) -> Result<Layer, String> {
    let mut layer = Layer::default();
    if let Some(value) = var(names.format) {
        layer.format = Some(
            value
                .parse()
                .map_err(|error| format!("{}: {error}", names.format))?,
        );
    }
    if let Some(value) = var(names.head_length) {
        let length = value
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|length| head_length(length).ok())
            .ok_or_else(|| format!("{}: {HEAD_LENGTH_RANGE}", names.head_length))?;
        layer.head_length = Some(length);
    }
    if let Some(value) = var(names.columns) {
        layer.columns =
            Some(parse_list(&value).map_err(|error| format!("{}: {error}", names.columns))?);
    }
    if let Some(value) = var(names.fields) {
        layer.fields =
            Some(parse_list(&value).map_err(|error| format!("{}: {error}", names.fields))?);
    }
    layer.worktree_path = var(names.path);
    layer.worktree_include = var(names.include);
    layer.add_base = var(names.base);
    Ok(layer)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = r#"
head_length = 12

[format]
tty = "plain"
pipe = "json"

[table]
columns = ["name", "path"]

[plain]
columns = ["path"]

[json]
fields = ["path", "current"]

[worktree]
path = "~/wt/{repo}/{name}"
include = ".w3include"

[add]
base = "origin/main"
"#;

    fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    fn full_layer() -> Layer {
        Layer {
            format: None,
            format_tty: Some(Format::Plain),
            format_pipe: Some(Format::Json),
            head_length: Some(12),
            table_columns: Some(vec![Column::Name, Column::Path]),
            plain_columns: Some(vec![Column::Path]),
            columns: None,
            fields: Some(vec![Field::Path, Field::Current]),
            worktree_path: Some("~/wt/{repo}/{name}".to_string()),
            worktree_include: Some(".w3include".to_string()),
            add_base: Some("origin/main".to_string()),
            slim: SlimLayer::default(),
        }
    }

    #[test]
    fn format_names_round_trip_and_reject_unknown() {
        assert_eq!("table".parse::<Format>(), Ok(Format::Table));
        assert_eq!("plain".parse::<Format>(), Ok(Format::Plain));
        assert_eq!("json".parse::<Format>(), Ok(Format::Json));
        assert_eq!(
            "yaml".parse::<Format>(),
            Err("unknown format: yaml".to_string())
        );
    }

    #[test]
    fn user_file_reads_every_knob() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write(tmp.path(), "config.toml", FULL);
        assert_eq!(load_user_file(&path), Ok(full_layer()));
    }

    #[test]
    fn repo_file_reads_only_the_w3_table() {
        let tmp = tempfile::tempdir().unwrap();
        let text = format!(
            "[project]\nname = \"x\"\n\n[workflow]\nbranch = \"direct\"\n\n[w3]\n{}",
            FULL.replacen("[format]", "[w3.format]", 1)
                .replacen("[table]", "[w3.table]", 1)
                .replacen("[plain]", "[w3.plain]", 1)
                .replacen("[json]", "[w3.json]", 1)
                .replacen("[worktree]", "[w3.worktree]", 1)
                .replacen("[add]", "[w3.add]", 1)
        );
        let path = write(tmp.path(), "ag.toml", &text);
        assert_eq!(load_repo_file(&path), Ok(full_layer()));
    }

    #[test]
    fn repo_file_without_a_w3_table_is_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write(tmp.path(), "ag.toml", "[project]\nname = \"x\"\n");
        assert_eq!(load_repo_file(&path), Ok(Layer::default()));
    }

    #[test]
    fn a_missing_file_is_an_empty_layer() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(
            load_user_file(&tmp.path().join("none.toml")),
            Ok(Layer::default())
        );
    }

    #[test]
    fn an_unknown_key_names_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write(tmp.path(), "config.toml", "head_len = 3\n");
        let error = load_user_file(&path).unwrap_err();
        assert!(error.starts_with(&path.display().to_string()), "{error}");
        assert!(error.contains("head_len"), "{error}");
    }

    #[test]
    fn an_unknown_column_in_a_file_names_the_file_and_the_column() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write(tmp.path(), "config.toml", "[table]\ncolumns = [\"nope\"]\n");
        let error = load_user_file(&path).unwrap_err();
        assert!(error.starts_with(&path.display().to_string()), "{error}");
        assert!(error.contains("unknown column: nope"), "{error}");
    }

    #[test]
    fn head_length_out_of_range_is_rejected_with_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        for text in ["head_length = 0\n", "head_length = 41\n"] {
            let path = write(tmp.path(), "config.toml", text);
            let error = load_user_file(&path).unwrap_err();
            assert!(error.starts_with(&path.display().to_string()), "{error}");
            assert!(error.contains("head_length must be 1 to 40"), "{error}");
        }
    }

    #[test]
    fn env_reads_every_variable() {
        let layer = from_env(&LEGACY_ENV, |name| match name {
            "W3_FORMAT" => Some("json".into()),
            "W3_HEAD_LENGTH" => Some("40".into()),
            "W3_COLUMNS" => Some("head, name".into()),
            "W3_FIELDS" => Some("current".into()),
            "W3_WORKTREE_PATH" => Some("/tmp/{name}".into()),
            "W3_WORKTREE_INCLUDE" => Some(String::new()),
            "W3_ADD_BASE" => Some("main".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(
            layer,
            Layer {
                format: Some(Format::Json),
                head_length: Some(40),
                columns: Some(vec![Column::Head, Column::Name]),
                fields: Some(vec![Field::Current]),
                worktree_path: Some("/tmp/{name}".into()),
                worktree_include: Some(String::new()),
                add_base: Some("main".into()),
                ..Layer::default()
            }
        );
    }

    #[test]
    fn env_errors_name_the_variable() {
        let bad_columns = from_env(&LEGACY_ENV, |name| {
            (name == "W3_COLUMNS").then(|| "nope".to_string())
        });
        assert_eq!(
            bad_columns,
            Err("W3_COLUMNS: unknown column: nope".to_string())
        );
        let bad_length = from_env(&LEGACY_ENV, |name| {
            (name == "W3_HEAD_LENGTH").then(|| "0".to_string())
        });
        assert_eq!(
            bad_length,
            Err("W3_HEAD_LENGTH: head_length must be 1 to 40".to_string())
        );
        let not_a_number = from_env(&LEGACY_ENV, |name| {
            (name == "W3_HEAD_LENGTH").then(|| "x".to_string())
        });
        assert_eq!(
            not_a_number,
            Err("W3_HEAD_LENGTH: head_length must be 1 to 40".to_string())
        );
    }

    #[test]
    fn empty_env_is_an_empty_layer() {
        assert_eq!(from_env(&LEGACY_ENV, |_| None), Ok(Layer::default()));
        assert_eq!(from_env(&ENV, |_| None), Ok(Layer::default()));
    }

    #[test]
    fn defaults_when_no_layer_sets_anything() {
        let settings = resolve(&[Layer::default()]);
        assert_eq!(settings.format, None);
        assert_eq!(settings.format_tty, Format::Table);
        assert_eq!(settings.format_pipe, Format::Plain);
        assert_eq!(settings.head_length, 8);
        assert_eq!(
            settings.table_columns,
            vec![
                Column::Name,
                Column::Branch,
                Column::Head,
                Column::State,
                Column::Path
            ]
        );
        assert_eq!(
            settings.plain_columns,
            vec![Column::Path, Column::Head, Column::Branch, Column::State]
        );
        assert_eq!(settings.columns, None);
        assert_eq!(settings.worktree_path, "~/.worktrees/{repo}/{name}");
        assert_eq!(settings.worktree_include, ".worktreeinclude");
        assert_eq!(settings.add_base, None);
        assert_eq!(
            settings.fields,
            vec![
                Field::Path,
                Field::Head,
                Field::Branch,
                Field::Bare,
                Field::Locked,
                Field::Prunable,
                Field::Current
            ]
        );
    }

    #[test]
    fn a_later_layer_wins_only_where_it_speaks() {
        let first = full_layer();
        let second = Layer {
            head_length: Some(4),
            format: Some(Format::Table),
            ..Layer::default()
        };
        let settings = resolve(&[first, second]);
        assert_eq!(settings.head_length, 4);
        assert_eq!(settings.format, Some(Format::Table));
        assert_eq!(settings.format_tty, Format::Plain);
        assert_eq!(settings.table_columns, vec![Column::Name, Column::Path]);
        assert_eq!(settings.worktree_path, "~/wt/{repo}/{name}");
        assert_eq!(settings.add_base.as_deref(), Some("origin/main"));
    }

    #[test]
    fn an_empty_include_at_a_later_layer_disables_copying() {
        let second = Layer {
            worktree_include: Some(String::new()),
            ..Layer::default()
        };
        let settings = resolve(&[full_layer(), second]);
        assert_eq!(settings.worktree_include, "");
    }

    #[test]
    fn mode_prefers_the_forced_format_then_the_terminal() {
        let mut settings = resolve(&[full_layer()]);
        assert_eq!(settings.mode(true), Format::Plain);
        assert_eq!(settings.mode(false), Format::Json);
        settings.format = Some(Format::Table);
        assert_eq!(settings.mode(true), Format::Table);
        assert_eq!(settings.mode(false), Format::Table);
    }

    #[test]
    fn columns_for_the_active_mode_prefer_the_override() {
        let mut settings = resolve(&[full_layer()]);
        assert_eq!(
            settings.columns_for(Format::Table),
            &[Column::Name, Column::Path]
        );
        assert_eq!(settings.columns_for(Format::Plain), &[Column::Path]);
        settings.columns = Some(vec![Column::Head]);
        assert_eq!(settings.columns_for(Format::Table), &[Column::Head]);
        assert_eq!(settings.columns_for(Format::Plain), &[Column::Head]);
    }

    #[test]
    fn legacy_user_file_follows_xdg_then_home() {
        assert_eq!(
            legacy_user_file(Some("/xdg"), Some(Path::new("/home/me"))),
            Some(PathBuf::from("/xdg/w3/config.toml"))
        );
        assert_eq!(
            legacy_user_file(None, Some(Path::new("/home/me"))),
            Some(PathBuf::from("/home/me/.config/w3/config.toml"))
        );
        assert_eq!(legacy_user_file(None, None), None);
    }

    #[test]
    fn repo_file_walks_up_and_stops_at_the_root() {
        let tmp = tempfile::tempdir().unwrap();
        let deep = tmp.path().join("a/b/c");
        std::fs::create_dir_all(&deep).unwrap();
        assert_eq!(repo_file(&deep), Ok(None));
        let former = write(&tmp.path().join("a"), "az.toml", "");
        let error = repo_file(&deep).unwrap_err();
        assert!(error.contains("rename it to ag.toml"), "{error}");
        assert!(error.contains(&former.display().to_string()), "{error}");
        let current = write(&tmp.path().join("a"), "ag.toml", "");
        assert_eq!(repo_file(&deep), Ok(Some(current)));
        let nearer = write(&tmp.path().join("a/b"), "ag.toml", "");
        assert_eq!(repo_file(&deep), Ok(Some(nearer)));
    }

    #[test]
    fn env_reads_the_ag_names() {
        let layer = from_env(&ENV, |name| match name {
            "AG_WT_FORMAT" => Some("plain".into()),
            "AG_WT_HEAD_LENGTH" => Some("10".into()),
            "AG_WT_COLUMNS" => Some("name".into()),
            "AG_WT_FIELDS" => Some("path".into()),
            "AG_WT_PATH" => Some("/tmp/{repo}/{name}".into()),
            "AG_WT_INCLUDE" => Some(".include".into()),
            "AG_WT_BASE" => Some("origin/main".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(
            layer,
            Layer {
                format: Some(Format::Plain),
                head_length: Some(10),
                columns: Some(vec![Column::Name]),
                fields: Some(vec![Field::Path]),
                worktree_path: Some("/tmp/{repo}/{name}".into()),
                worktree_include: Some(".include".into()),
                add_base: Some("origin/main".into()),
                ..Layer::default()
            }
        );
        let error = from_env(&ENV, |name| {
            (name == "AG_WT_FORMAT").then(|| "yaml".to_string())
        });
        assert_eq!(error, Err("AG_WT_FORMAT: unknown format: yaml".to_string()));
    }

    #[test]
    fn ag_user_file_reads_the_wt_table() {
        let tmp = tempfile::tempdir().unwrap();
        let text = "[owner]\nname = \"someone\"\n\n[wt]\nhead_length = 12\npath = \"~/wt/{repo}/{name}\"\ninclude = \".w3include\"\nbase = \"origin/main\"\n\n[wt.format]\ntty = \"plain\"\npipe = \"json\"\n\n[wt.table]\ncolumns = [\"name\", \"path\"]\n\n[wt.plain]\ncolumns = [\"path\"]\n\n[wt.json]\nfields = [\"path\", \"current\"]\n";
        let path = write(tmp.path(), "config.toml", text);
        assert_eq!(load_ag_user_file(&path), Ok(full_layer()));
    }

    #[test]
    fn ag_user_file_without_a_wt_table_is_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write(tmp.path(), "config.toml", "[owner]\nname = \"someone\"\n");
        assert_eq!(load_ag_user_file(&path), Ok(Layer::default()));
        assert_eq!(
            load_ag_user_file(&tmp.path().join("none.toml")),
            Ok(Layer::default())
        );
    }

    #[test]
    fn ag_user_file_rejects_an_unknown_wt_key() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write(tmp.path(), "config.toml", "[wt]\nheadlength = 3\n");
        let error = load_ag_user_file(&path).unwrap_err();
        assert!(
            error.contains("[wt]") && error.contains("headlength"),
            "{error}"
        );
        let path = write(tmp.path(), "config.toml", "[wt]\nhead_length = 0\n");
        let error = load_ag_user_file(&path).unwrap_err();
        assert!(error.contains(HEAD_LENGTH_RANGE), "{error}");
    }

    #[test]
    fn git_worktree_reads_path_and_base() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write(
            tmp.path(),
            "ag.toml",
            "[project]\nname = \"x\"\n\n[git.worktree]\npath = \"/srv/{repo}/{name}\"\nbase = \"origin/main\"\ninclude_source = \"repo\"\n",
        );
        assert_eq!(
            load_git_worktree(&path),
            Ok(Layer {
                worktree_path: Some("/srv/{repo}/{name}".into()),
                add_base: Some("origin/main".into()),
                ..Layer::default()
            })
        );
    }

    #[test]
    fn git_worktree_rejects_unknown_keys_and_values() {
        let tmp = tempfile::tempdir().unwrap();
        for (text, word) in [
            ("[git.worktree]\nstart_from = \"remote\"\n", "start_from"),
            ("[git.worktree]\ninclude_source = \"local\"\n", "local"),
            ("[git.worktree]\npath = 3\n", "[git.worktree]"),
        ] {
            let path = write(tmp.path(), "ag.toml", text);
            let error = load_git_worktree(&path).unwrap_err();
            assert!(error.contains(word), "{error}");
        }
    }

    #[test]
    fn a_project_file_without_git_worktree_is_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write(tmp.path(), "ag.toml", "[git]\nbase_branch = \"main\"\n");
        assert_eq!(load_git_worktree(&path), Ok(Layer::default()));
    }

    #[test]
    fn ages_take_minutes_hours_days_or_weeks() {
        assert_eq!(parse_age("30m"), Ok(Duration::from_secs(30 * 60)));
        assert_eq!(parse_age("12h"), Ok(Duration::from_secs(12 * 3600)));
        assert_eq!(parse_age("7d"), Ok(Duration::from_secs(7 * 86400)));
        assert_eq!(parse_age(" 2w "), Ok(Duration::from_secs(14 * 86400)));
        for bad in ["", "7", "d", "7y", "-1d", "1.5d"] {
            assert!(parse_age(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn git_worktree_reads_the_slim_table() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write(
            tmp.path(),
            "ag.toml",
            "[git.worktree.slim]\nolder_than = \"7d\"\nextra = [\"dist\"]\nexclude = [\".venv\"]\nwarm = [\"pnpm install\"]\n",
        );
        assert_eq!(
            load_git_worktree(&path),
            Ok(Layer {
                slim: SlimLayer {
                    older_than: Some(Duration::from_secs(7 * 86400)),
                    extra: vec!["dist".into()],
                    exclude: vec![".venv".into()],
                    warm: Some(vec!["pnpm install".into()]),
                },
                ..Layer::default()
            })
        );
        for (text, word) in [
            ("[git.worktree.slim]\nolder_than = \"7y\"\n", "older_than"),
            ("[git.worktree.slim]\nkeep = [\"x\"]\n", "keep"),
        ] {
            let path = write(tmp.path(), "ag.toml", text);
            let error = load_git_worktree(&path).unwrap_err();
            assert!(error.contains(word), "{error}");
        }
    }

    #[test]
    fn the_user_slim_table_takes_no_warm_commands() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write(
            tmp.path(),
            "config.toml",
            "[wt.slim]\nolder_than = \"3d\"\nextra = [\"build\"]\n",
        );
        assert_eq!(
            load_ag_user_file(&path).unwrap().slim,
            SlimLayer {
                older_than: Some(Duration::from_secs(3 * 86400)),
                extra: vec!["build".into()],
                ..SlimLayer::default()
            }
        );
        let path = write(tmp.path(), "config.toml", "[wt.slim]\nwarm = [\"x\"]\n");
        assert!(load_ag_user_file(&path).unwrap_err().contains("warm"));
    }

    #[test]
    fn slim_folders_add_up_and_the_last_age_wins() {
        let user = Layer {
            slim: SlimLayer {
                older_than: Some(Duration::from_secs(60)),
                extra: vec!["build".into()],
                exclude: vec![".venv".into()],
                warm: None,
            },
            ..Layer::default()
        };
        let project = Layer {
            slim: SlimLayer {
                older_than: Some(Duration::from_secs(120)),
                extra: vec!["dist".into()],
                exclude: Vec::new(),
                warm: Some(vec!["make deps".into()]),
            },
            ..Layer::default()
        };
        let settings = resolve(&[user, project]);
        assert_eq!(settings.slim_older_than, Some(Duration::from_secs(120)));
        assert!(settings.slim_dirs.contains(&"target".to_string()));
        assert!(
            settings
                .slim_dirs
                .ends_with(&["build".into(), "dist".into()])
        );
        assert_eq!(settings.slim_exclude, [".venv"]);
        assert_eq!(settings.warm, Some(vec!["make deps".to_string()]));
    }
}
