//! Locating, reading and parsing the config file.

use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::error::ConfigError;
use crate::validate::validate_config;

/// Config file names looked for in a project directory, in order. The last two are Mantle's and
/// are read in compatibility mode.
pub const CONFIG_FILE_NAMES: [&str; 4] = [
    "neomantle.yml",
    "neomantle.yaml",
    "mantle.yml",
    "mantle.yaml",
];

/// Where a project's config file is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigLocation {
    /// The directory every path in the config is relative to (the config file's directory).
    pub project_dir: PathBuf,
    /// The config file.
    pub config_path: PathBuf,
    /// True when the file is a Mantle config (`mantle.yml` / `mantle.yaml`).
    pub compat_mode: bool,
}

/// A parsed and validated config together with where it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedConfig {
    /// The directory every path in the config is relative to.
    pub project_dir: PathBuf,
    /// The config file.
    pub config_path: PathBuf,
    /// True when the file is a Mantle config (`mantle.yml` / `mantle.yaml`).
    pub compat_mode: bool,
    /// The parsed config.
    pub config: Config,
}

/// Finds the config file for a project argument, which may be a directory (searched for
/// [`CONFIG_FILE_NAMES`] in order) or the path of a config file.
pub fn locate_config(project: &Path) -> Result<ConfigLocation, ConfigError> {
    // An empty path means "here", as it does for a config file given without a directory.
    let project = if project.as_os_str().is_empty() {
        Path::new(".")
    } else {
        project
    };

    if project.is_dir() {
        for name in CONFIG_FILE_NAMES {
            let candidate = project.join(name);
            if candidate.is_file() {
                return Ok(ConfigLocation {
                    project_dir: project.to_path_buf(),
                    compat_mode: is_mantle_file_name(&candidate),
                    config_path: candidate,
                });
            }
        }
        return Err(ConfigError::ConfigNotFound {
            dir: project.to_path_buf(),
            tried: CONFIG_FILE_NAMES.join(", "),
        });
    }

    if project.is_file() {
        let project_dir = match project.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
            _ => PathBuf::from("."),
        };
        return Ok(ConfigLocation {
            project_dir,
            config_path: project.to_path_buf(),
            compat_mode: is_mantle_file_name(project),
        });
    }

    Err(ConfigError::ProjectNotFound(project.to_path_buf()))
}

fn is_mantle_file_name(path: &Path) -> bool {
    path.file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .is_some_and(|name| name == "mantle.yml" || name == "mantle.yaml")
}

/// Parses config text. `path` is only used in error messages.
pub fn parse_config(text: &str, path: &Path) -> Result<Config, ConfigError> {
    // Editors on Windows like to add a byte order mark, which YAML does not want.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let deserializer = serde_yaml::Deserializer::from_str(text);
    // Enums are written as `variant` or `{ variant: value }` (as in Mantle), not as YAML tags.
    serde_yaml::with::singleton_map_recursive::deserialize(deserializer).map_err(|error| {
        let location = error.location();
        ConfigError::Parse {
            path: path.to_path_buf(),
            message: error.to_string(),
            line: location.as_ref().map(|location| location.line()),
            column: location.as_ref().map(|location| location.column()),
        }
    })
}

/// Locates, reads, parses and validates a project's config. Target-level rules that depend on
/// the environment (files exist, start place present, ...) are checked when the project is
/// resolved for an environment.
pub fn load_config(project: &Path) -> Result<LoadedConfig, ConfigError> {
    let location = locate_config(project)?;
    let text =
        std::fs::read_to_string(&location.config_path).map_err(|source| ConfigError::Read {
            path: location.config_path.clone(),
            source,
        })?;
    let config = parse_config(&text, &location.config_path)?;

    if location.compat_mode {
        log::warn!(
            "Reading Mantle config `{}` in compatibility mode: settings that are not in the file \
             are left as they are on Roblox instead of being reset to Mantle's defaults, and \
             asset aliases are only created for assets with `alias: true`. Rename the file to \
             neomantle.yml to silence this note.",
            location.config_path.display()
        );
    }
    log::debug!("Loaded config file {}", location.config_path.display());

    let problems = validate_config(&config);
    if !problems.is_empty() {
        return Err(ConfigError::Invalid {
            path: location.config_path,
            problems,
        });
    }

    Ok(LoadedConfig {
        project_dir: location.project_dir,
        config_path: location.config_path,
        compat_mode: location.compat_mode,
        config,
    })
}
