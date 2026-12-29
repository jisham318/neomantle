//! Environment selection and the merge of an environment into the target.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::config::{
    AuthConfig, CodegenTargetConfig, EnvironmentConfig, ExperienceConfigurationConfig,
    ExperienceTargetConfig, OwnerConfig, PaymentsConfig, RestartServersConfig, StateConfig,
    TargetConfig, TargetNamePrefixConfig, TargetSection,
};
use crate::error::ConfigError;
use crate::load::{load_config, LoadedConfig};
use crate::validate::validate_target_filtered;

/// What `HEAD` points at in the project's git repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitBranch {
    /// HEAD is on this branch.
    Branch(String),
    /// HEAD is detached (a tag or commit is checked out, as CI systems often do).
    Detached,
}

/// Which balance pays for Robux purchases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaymentSource {
    /// The authenticated user.
    Personal,
    /// The group with this id.
    Group(u64),
}

/// A project resolved for one environment: everything a command needs, with the environment's
/// name prefix, access and overrides already merged into `target`.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedProject {
    /// The directory every path in the config is relative to.
    pub project_dir: PathBuf,
    /// The config file that was read.
    pub config_path: PathBuf,
    /// True when the config is a Mantle file (`mantle.yml` / `mantle.yaml`).
    pub compat_mode: bool,
    /// Label of the selected environment; the key of its resources in the state file.
    pub environment_label: String,
    /// Where to find credentials.
    pub auth: AuthConfig,
    /// Who owns created resources.
    pub owner: OwnerConfig,
    /// Whose balance pays for purchases; see [`ResolvedProject::payment_source`].
    pub payments: PaymentsConfig,
    /// Where the state file is kept.
    pub state: StateConfig,
    /// Whether to tag the commit after a deploy that published a place.
    pub tag_commit: bool,
    /// The fully merged experience target.
    pub target: ExperienceTargetConfig,
    /// The merged target's `restartServers` block, if any.
    pub restart_servers: Option<RestartServersConfig>,
    /// The merged target's `codegen` entries, if any.
    pub codegen: Vec<CodegenTargetConfig>,
}

impl ResolvedProject {
    /// `payments` resolved against `owner`.
    pub fn payment_source(&self) -> PaymentSource {
        match (self.payments, self.owner) {
            (PaymentsConfig::Personal, _) | (_, OwnerConfig::Personal) => PaymentSource::Personal,
            (PaymentsConfig::Owner | PaymentsConfig::Group, OwnerConfig::Group(id)) => {
                PaymentSource::Group(id)
            }
        }
    }
}

/// Outcome of resolving a project for the current invocation.
#[derive(Debug, Clone, PartialEq)]
pub enum Resolution {
    /// An environment was selected.
    Resolved(Box<ResolvedProject>),
    /// No environment's `branches` match the current git branch. This is not an error: the
    /// command has nothing to do and should exit successfully.
    NoEnvironment {
        /// The current git branch.
        branch: String,
    },
}

impl Resolution {
    /// The resolved project, if an environment was selected.
    pub fn into_resolved(self) -> Option<ResolvedProject> {
        match self {
            Resolution::Resolved(project) => Some(*project),
            Resolution::NoEnvironment { .. } => None,
        }
    }
}

/// Asks git which branch is checked out in `project_dir`.
pub fn git_current_branch(project_dir: &Path) -> Result<GitBranch, ConfigError> {
    let git_error = |message: String| ConfigError::Git {
        dir: project_dir.to_path_buf(),
        message,
    };

    let output = Command::new("git")
        .args(["symbolic-ref", "--short", "-q", "HEAD"])
        .current_dir(project_dir)
        .output()
        .map_err(|error| git_error(format!("could not run git ({error})")))?;

    if output.status.success() {
        let branch = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        return Ok(if branch.is_empty() {
            GitBranch::Detached
        } else {
            GitBranch::Branch(branch)
        });
    }
    // With -q, `git symbolic-ref` exits 1 without a message when HEAD is not a branch.
    if output.status.code() == Some(1) {
        return Ok(GitBranch::Detached);
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    Err(git_error(if stderr.is_empty() {
        format!("git exited with {}", output.status)
    } else {
        stderr
    }))
}

/// True when any of the globs matches the branch. As in Mantle, `*` also matches `/`.
pub fn branch_matches(branch: &str, patterns: &[String]) -> bool {
    patterns
        .iter()
        .any(|pattern| glob::Pattern::new(pattern).is_ok_and(|pattern| pattern.matches(branch)))
}

/// Loads the project and resolves it for `environment`, or for the current git branch when
/// `environment` is `None`.
pub fn load_project(project: &Path, environment: Option<&str>) -> Result<Resolution, ConfigError> {
    load_project_filtered(project, environment, None)
}

/// Like [`load_project`], but validates only the target sections in `only` (plus `codegen`).
/// Passing `None` validates every section; passing `Some(&[])` skips all target file checks.
pub fn load_project_filtered(
    project: &Path,
    environment: Option<&str>,
    only: Option<&[TargetSection]>,
) -> Result<Resolution, ConfigError> {
    let loaded = load_config(project)?;
    resolve_project_filtered(&loaded, environment, &git_current_branch, only)
}

/// Resolves a loaded config for one environment.
///
/// With `environment` the environment with that label is used and git is not consulted.
/// Otherwise `branch_lookup` is called with the project directory and the first environment
/// whose `branches` match is used; no match gives [`Resolution::NoEnvironment`], and a detached
/// HEAD is an error. The merged target is validated (including that referenced files exist).
pub fn resolve_project(
    loaded: &LoadedConfig,
    environment: Option<&str>,
    branch_lookup: &dyn Fn(&Path) -> Result<GitBranch, ConfigError>,
) -> Result<Resolution, ConfigError> {
    resolve_project_filtered(loaded, environment, branch_lookup, None)
}

/// Like [`resolve_project`], but validates only the sections listed in `only` (plus `codegen`).
pub fn resolve_project_filtered(
    loaded: &LoadedConfig,
    environment: Option<&str>,
    branch_lookup: &dyn Fn(&Path) -> Result<GitBranch, ConfigError>,
    only: Option<&[TargetSection]>,
) -> Result<Resolution, ConfigError> {
    let config = &loaded.config;

    let selected = match environment {
        Some(label) => config
            .environments
            .iter()
            .find(|environment| environment.label == label)
            .ok_or_else(|| ConfigError::UnknownEnvironment {
                label: label.to_owned(),
                path: loaded.config_path.clone(),
                available: config
                    .environments
                    .iter()
                    .map(|environment| environment.label.clone())
                    .collect(),
            })?,
        None => {
            let branch = match branch_lookup(&loaded.project_dir)? {
                GitBranch::Branch(branch) => branch,
                GitBranch::Detached => {
                    return Err(ConfigError::DetachedHead {
                        dir: loaded.project_dir.clone(),
                    })
                }
            };
            let matching = config
                .environments
                .iter()
                .find(|environment| branch_matches(&branch, &environment.branches));
            match matching {
                Some(environment) => environment,
                None => return Ok(Resolution::NoEnvironment { branch }),
            }
        }
    };

    let TargetConfig::Experience(base) = &config.target;
    let target = merge_environment(selected, base)?;

    let problems = validate_target_filtered(&target, &loaded.project_dir, only);
    if !problems.is_empty() {
        return Err(ConfigError::Invalid {
            path: loaded.config_path.clone(),
            problems,
        });
    }

    Ok(Resolution::Resolved(Box::new(ResolvedProject {
        project_dir: loaded.project_dir.clone(),
        config_path: loaded.config_path.clone(),
        compat_mode: loaded.compat_mode,
        environment_label: selected.label.clone(),
        auth: config.auth.clone(),
        owner: config.owner,
        payments: config.payments,
        state: config.state.clone(),
        tag_commit: selected.tag_commit,
        restart_servers: target.restart_servers,
        codegen: target.codegen.clone().unwrap_or_default(),
        target,
    })))
}

/// Applies an environment to the target, in this order:
///
/// 1. `targetNamePrefix` is put in front of the name of every place that has a name,
/// 2. `targetAccess` replaces `configuration.playability`,
/// 3. `targetOverrides` is deep-merged over the result: mappings merge per key, sequences and
///    scalars replace, `null` values in the override are ignored.
pub fn merge_environment(
    environment: &EnvironmentConfig,
    target: &ExperienceTargetConfig,
) -> Result<ExperienceTargetConfig, ConfigError> {
    let mut target = target.clone();

    if let Some(prefix) = &environment.target_name_prefix {
        let prefix = match prefix {
            TargetNamePrefixConfig::EnvironmentLabel => {
                format!("[{}] ", environment.label.to_uppercase())
            }
            TargetNamePrefixConfig::Custom(prefix) => prefix.clone(),
        };
        let names = target
            .places
            .iter_mut()
            .flat_map(|places| places.values_mut())
            .filter_map(|place| place.configuration.as_mut())
            .filter_map(|configuration| configuration.name.as_mut());
        for name in names {
            *name = format!("{prefix}{name}");
        }
    }

    if let Some(access) = environment.target_access {
        target
            .configuration
            .get_or_insert_with(ExperienceConfigurationConfig::default)
            .playability = Some(access);
    }

    if let Some(overrides) = &environment.target_overrides {
        let merge_error = |error: serde_json::Error| ConfigError::Merge {
            label: environment.label.clone(),
            message: error.to_string(),
        };
        // Unset options are skipped when serializing, so an override only ever carries the keys
        // that were written in the config. (Mantle serialized defaults here, which made any
        // override `configuration` block reset `paidAccess` and `privateServers`.)
        let mut merged = serde_json::to_value(&target).map_err(merge_error)?;
        let overrides = serde_json::to_value(overrides).map_err(merge_error)?;
        deep_merge(&mut merged, overrides);
        target = serde_json::from_value(merged).map_err(merge_error)?;
    }

    Ok(target)
}

/// Mantle's override rule: mappings merge per key, everything else replaces, `null` is ignored.
fn deep_merge(base: &mut Value, overrides: Value) {
    match (base, overrides) {
        (Value::Object(base), Value::Object(overrides)) => {
            for (key, value) in overrides {
                if value.is_null() {
                    continue;
                }
                match base.get_mut(&key) {
                    Some(existing) => deep_merge(existing, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (base, overrides) => *base = overrides,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn deep_merge_rules() {
        let mut base = json!({
            "scalar": 1,
            "list": [1, 2, 3],
            "map": { "kept": true, "replaced": "old", "nested": { "a": 1 } },
            "untouched": "yes",
            "enumLike": { "price": 5 },
        });
        deep_merge(
            &mut base,
            json!({
                "scalar": 2,
                "list": [9],
                "map": { "replaced": "new", "nested": { "b": 2 }, "added": null, "extra": 1 },
                "untouched": null,
                "enumLike": "disabled",
                "new": { "x": 1 },
            }),
        );
        assert_eq!(
            base,
            json!({
                "scalar": 2,
                "list": [9],
                "map": { "kept": true, "replaced": "new", "nested": { "a": 1, "b": 2 }, "extra": 1 },
                "untouched": "yes",
                "enumLike": "disabled",
                "new": { "x": 1 },
            })
        );
    }
}
