//! `config` (creator configs, read in game through `ConfigService`).

use std::collections::{BTreeMap, BTreeSet};

use neomantle_api::configs::{
    ConfigDraftUpdate, ConfigValues, DeploymentStrategy, PublishConfigRequest,
};
use neomantle_config::types::{ConfigInputs, ConfigMode, ConfigOutputs, ConfigStrategy};
use neomantle_config::ResourceData;
use neomantle_core::{
    DependencyOutputs, ProviderResult, RemoteResource, ResourceSpec, ResourceState,
};
use serde_json::{Map, Value};

use crate::support::{api_error, parse, universe_of, ApiResultExt};
use crate::RobloxProvider;

/// The revision message of every publish.
const PUBLISH_MESSAGE: &str = "Published by neomantle";

/// How the draft is staged before a publish.
enum Staging {
    /// Merge these entries into the draft; `null` deletes a key.
    Patch(Map<String, Value>),
    /// Make the draft exactly these entries.
    Overwrite(Map<String, Value>),
}

/// The published config; a repository that was never published reads as empty.
async fn published_config(
    provider: &RobloxProvider,
    id: &str,
    universe_id: u64,
    repository: &str,
) -> ProviderResult<ConfigValues> {
    match provider.client.get_config(universe_id, repository).await {
        Ok(values) => Ok(values),
        Err(error) if error.is_not_found() => Ok(ConfigValues::default()),
        Err(error) => Err(api_error(id, "reading the published config", error)),
    }
}

/// What has to be staged to get from `published` to the declared state under the config's
/// mode, or `None` when the published config already satisfies it.
/// `previous_keys` are the keys of the previously applied inputs.
fn plan_staging(
    inputs: &ConfigInputs,
    previous_keys: &BTreeSet<String>,
    published: &Map<String, Value>,
) -> Option<Staging> {
    match inputs.mode {
        ConfigMode::Managed => {
            // Keys this config used to declare and no longer does are deleted; keys it never
            // declared are someone else's and stay.
            let dropped: Vec<&String> = previous_keys
                .iter()
                .filter(|key| !inputs.entries.contains_key(*key) && published.contains_key(*key))
                .collect();
            let differs = inputs
                .entries
                .iter()
                .any(|(key, value)| published.get(key) != Some(value));
            if !differs && dropped.is_empty() {
                return None;
            }
            let mut entries: Map<String, Value> = inputs
                .entries
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            for key in dropped {
                entries.insert(key.clone(), Value::Null);
            }
            Some(Staging::Patch(entries))
        }
        ConfigMode::Exclusive => {
            let same = published.len() == inputs.entries.len()
                && inputs
                    .entries
                    .iter()
                    .all(|(key, value)| published.get(key) == Some(value));
            if same {
                return None;
            }
            Some(Staging::Overwrite(
                inputs
                    .entries
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect(),
            ))
        }
        ConfigMode::Seed => {
            // Only keys that do not exist yet; an existing key is never touched.
            let missing: Map<String, Value> = inputs
                .entries
                .iter()
                .filter(|(key, _)| !published.contains_key(*key))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            if missing.is_empty() {
                return None;
            }
            Some(Staging::Patch(missing))
        }
    }
}

/// Create and update. `prev` is the previous state on update.
pub(crate) async fn apply_config(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    prev: Option<&ResourceState>,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: ConfigInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let repository = inputs.repository.as_str();
    let client = &provider.client;

    let previous_keys: BTreeSet<String> = prev
        .and_then(|prev| ConfigInputs::from_value(&prev.inputs).ok())
        .map(|previous| previous.entries.into_keys().collect())
        .unwrap_or_default();
    let published = published_config(provider, id, universe_id, repository).await?;

    let Some(staging) = plan_staging(&inputs, &previous_keys, &published.entries) else {
        let saved_version = prev
            .and_then(|prev| ConfigOutputs::from_value(&prev.outputs).ok())
            .map(|outputs| outputs.config_version);
        log::info!(
            "{id}: the published {repository} config of experience {universe_id} already \
             matches; nothing was published"
        );
        return Ok(ConfigOutputs {
            config_version: published
                .metadata
                .config_version
                .or(saved_version)
                .unwrap_or(0),
        }
        .to_value());
    };

    let (draft_hash, summary) = match staging {
        Staging::Patch(entries) => {
            let deleted = entries.values().filter(|value| value.is_null()).count();
            let summary = format!("{} key(s) set, {deleted} deleted", entries.len() - deleted);
            let update = ConfigDraftUpdate {
                draft_hash: None,
                entries: Some(entries),
                conditional_rules: None,
            };
            let hash = client
                .patch_config_draft(universe_id, repository, &update)
                .await
                .op(id, "staging the config changes")?;
            (hash, summary)
        }
        Staging::Overwrite(entries) => {
            let summary = format!("replaced by exactly {} key(s)", entries.len());
            let update = ConfigDraftUpdate {
                draft_hash: None,
                entries: Some(entries),
                // Rules are not managed here; pass the published ones through untouched.
                conditional_rules: published.conditional_rules.clone(),
            };
            let hash = client
                .overwrite_config_draft(universe_id, repository, &update)
                .await
                .op(id, "staging the complete config")?;
            (hash, summary)
        }
    };

    // Publishing with the hash the staging call returned fails if someone else changed the
    // draft in between, instead of publishing their half-finished edit.
    let request = PublishConfigRequest {
        draft_hash,
        message: Some(PUBLISH_MESSAGE.to_owned()),
        deployment_strategy: match inputs.strategy {
            ConfigStrategy::Immediate => DeploymentStrategy::Immediate,
            ConfigStrategy::GradualRollout => DeploymentStrategy::GradualRollout,
        },
    };
    let published_version = client
        .publish_config(universe_id, repository, &request)
        .await
        .op(id, "publishing the config")?;
    let config_version = match published_version {
        Some(version) => version,
        None => {
            // The publish went through but did not say which version it made.
            published_config(provider, id, universe_id, repository)
                .await?
                .metadata
                .config_version
                .unwrap_or(0)
        }
    };
    log::info!(
        "{id}: published {repository} config version {config_version} of experience \
         {universe_id} ({summary}, {})",
        inputs.strategy.roblox_name()
    );
    Ok(ConfigOutputs { config_version }.to_value())
}

/// `discover` and `read`: the published entries as the config's mode sees them.
///
/// * `managed`: the declared keys that exist, with their published values;
/// * `exclusive`: every published entry;
/// * `seed`: the declared keys that exist, with the **declared** values (seed never overwrites,
///   so an existing key is satisfied whatever it holds); missing keys are left out.
pub(crate) async fn read_config(
    provider: &RobloxProvider,
    id: &str,
    declared: &Value,
    saved_version: Option<u64>,
    deps: &DependencyOutputs,
) -> ProviderResult<Option<RemoteResource>> {
    let declared: ConfigInputs = parse(id, declared)?;
    let universe_id = universe_of(id, deps)?;
    let published = published_config(provider, id, universe_id, &declared.repository).await?;
    let entries: BTreeMap<String, Value> = match declared.mode {
        ConfigMode::Managed => declared
            .entries
            .keys()
            .filter_map(|key| {
                published
                    .entries
                    .get(key)
                    .map(|value| (key.clone(), value.clone()))
            })
            .collect(),
        ConfigMode::Exclusive => published
            .entries
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
        ConfigMode::Seed => declared
            .entries
            .iter()
            .filter(|(key, _)| published.entries.contains_key(*key))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    };
    Ok(Some(RemoteResource {
        inputs: ConfigInputs {
            repository: declared.repository,
            mode: declared.mode,
            strategy: declared.strategy,
            entries,
        }
        .to_value(),
        outputs: ConfigOutputs {
            config_version: published
                .metadata
                .config_version
                .or(saved_version)
                .unwrap_or(0),
        }
        .to_value(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn inputs(mode: ConfigMode, entries: Value) -> ConfigInputs {
        ConfigInputs {
            repository: "InExperienceConfig".to_owned(),
            mode,
            strategy: ConfigStrategy::Immediate,
            entries: entries
                .as_object()
                .expect("object")
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        }
    }

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().expect("object").clone()
    }

    fn keys(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn patch(staging: Option<Staging>) -> Value {
        match staging {
            Some(Staging::Patch(entries)) => Value::Object(entries),
            Some(Staging::Overwrite(_)) => panic!("expected a patch, got an overwrite"),
            None => panic!("expected a patch, got nothing"),
        }
    }

    #[test]
    fn managed_sets_declared_keys_and_deletes_dropped_ones() {
        let declared = inputs(ConfigMode::Managed, json!({"a": 1, "b": {"x": true}}));
        let published = map(json!({"a": 1, "b": {"x": false}, "old": 5, "theirs": 9}));
        assert_eq!(
            patch(plan_staging(
                &declared,
                &keys(&["a", "old", "gone"]),
                &published
            )),
            // `gone` no longer exists remotely and `theirs` was never declared.
            json!({"a": 1, "b": {"x": true}, "old": null})
        );
        // Nothing to do when the declared keys match and nothing was dropped.
        let published = map(json!({"a": 1, "b": {"x": true}, "theirs": 9}));
        assert!(plan_staging(&declared, &keys(&["a", "b"]), &published).is_none());
    }

    #[test]
    fn exclusive_overwrites_unless_identical() {
        let declared = inputs(ConfigMode::Exclusive, json!({"a": 1}));
        match plan_staging(&declared, &keys(&[]), &map(json!({"a": 1, "extra": 2}))) {
            Some(Staging::Overwrite(entries)) => {
                assert_eq!(Value::Object(entries), json!({"a": 1}));
            }
            _ => panic!("expected an overwrite"),
        }
        assert!(plan_staging(&declared, &keys(&[]), &map(json!({"a": 1}))).is_none());
    }

    #[test]
    fn seed_only_adds_missing_keys() {
        let declared = inputs(ConfigMode::Seed, json!({"a": 1, "b": 2}));
        assert_eq!(
            patch(plan_staging(
                &declared,
                &keys(&["a", "dropped"]),
                &map(json!({"a": 100, "dropped": 1}))
            )),
            json!({"b": 2})
        );
        assert!(plan_staging(&declared, &keys(&[]), &map(json!({"a": 100, "b": 200}))).is_none());
    }
}
