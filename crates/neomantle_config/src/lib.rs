//! neomantle.yml parsing, environment resolution and the desired resource graph. See docs/DESIGN.md.
//!
//! The usual flow:
//!
//! 1. [`load_project`] (or [`load_config`] + [`resolve_project`]) finds and parses the config,
//!    picks the environment and merges it into the target, giving a [`ResolvedProject`] or
//!    [`Resolution::NoEnvironment`].
//! 2. [`build_desired`] turns the resolved project into `Vec<ResourceSpec>` for the engine.
//! 3. The provider reads each spec's inputs with the typed structs in [`types`].
//!
//! [`json_schema`] gives the JSON schema of the config file.

pub mod config;
pub mod desired;
pub mod error;
pub mod load;
pub mod project;
pub mod schema;
pub mod types;
pub mod validate;

pub use config::*;
pub use desired::{build_desired, build_desired_filtered, file_hash, process_env, sha256_hex};
pub use error::{ConfigError, ConfigProblem};
pub use load::{
    load_config, locate_config, parse_config, ConfigLocation, LoadedConfig, CONFIG_FILE_NAMES,
};
pub use project::{
    branch_matches, git_current_branch, load_project, load_project_filtered, merge_environment,
    resolve_project, resolve_project_filtered, GitBranch, PaymentSource, Resolution,
    ResolvedProject,
};
pub use schema::json_schema;
pub use types::ResourceData;
pub use validate::{
    is_valid_secret_name, social_link_type, validate_config, validate_target,
    validate_target_filtered,
};
