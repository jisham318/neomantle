//! Creator configs (`creator-configs-public-api`): key/value pairs read in game through
//! `ConfigService`. Changes are staged in a draft and then published as a new revision.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::client::{to_json, RequestSpec, RobloxClient};
use crate::error::ApiResult;
use crate::ops;
use crate::serde_util;

/// The repository experience configs live in.
pub const IN_EXPERIENCE_CONFIG: &str = "InExperienceConfig";

/// Metadata of the published config.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConfigMetadata {
    /// Version of the published config.
    #[serde(deserialize_with = "serde_util::opt_u64")]
    pub config_version: Option<u64>,
}

/// The published values of a repository.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConfigValues {
    /// Metadata (version).
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub metadata: ConfigMetadata,
    /// Key → arbitrary JSON value.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub entries: Map<String, Value>,
    /// Conditional rules, passed through untouched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conditional_rules: Option<Value>,
}

/// One entry of a draft.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfigDraftEntry {
    /// The staged value (`null` marks a staged deletion).
    pub value: Value,
    /// Optional description.
    pub description: Option<String>,
}

/// The current draft of a repository.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConfigDraft {
    /// Hash for optimistic concurrency; pass it back on the next draft call.
    pub draft_hash: Option<String>,
    /// Key → staged entry.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub entries: Map<String, Value>,
    /// Conditional rules, passed through untouched.
    pub conditional_rules: Option<Value>,
}

impl ConfigDraft {
    /// The staged entry for `key`. Roblox wraps draft values as `{value, description}`; a bare
    /// value is accepted too.
    pub fn entry(&self, key: &str) -> Option<ConfigDraftEntry> {
        let raw = self.entries.get(key)?;
        match raw {
            Value::Object(obj) if obj.contains_key("value") => Some(ConfigDraftEntry {
                value: obj.get("value").cloned().unwrap_or(Value::Null),
                description: obj
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            }),
            other => Some(ConfigDraftEntry {
                value: other.clone(),
                description: None,
            }),
        }
    }
}

/// Body of the draft update calls.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConfigDraftUpdate {
    /// The hash of the draft this update is based on; a mismatch fails the call.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_hash: Option<String>,
    /// Key → value. For a partial update a `null` value deletes the key; for an overwrite the
    /// map is the complete desired state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entries: Option<Map<String, Value>>,
    /// Conditional rules.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conditional_rules: Option<Value>,
}

/// How a published config reaches servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DeploymentStrategy {
    /// All servers at once.
    Immediate,
    /// A 15-minute gradual rollout.
    GradualRollout,
}

/// Body of the publish call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishConfigRequest {
    /// The hash of the draft being published.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_hash: Option<String>,
    /// Revision message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Rollout strategy.
    pub deployment_strategy: DeploymentStrategy,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct DraftHashResponse {
    draft_hash: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct PublishResponse {
    #[serde(deserialize_with = "serde_util::opt_u64")]
    config_version: Option<u64>,
}

impl RobloxClient {
    fn config_url(&self, universe_id: u64, repository: &str, suffix: &str) -> String {
        format!(
            "{}/creator-configs-public-api/v1/configs/universes/{universe_id}/repositories/{repository}{suffix}",
            self.hosts().apis
        )
    }

    /// Reads the published values of a config repository.
    ///
    /// `GET {apis}/creator-configs-public-api/v1/configs/universes/{universeId}/repositories/{repository}`
    /// — scope `universe:read`.
    pub async fn get_config(&self, universe_id: u64, repository: &str) -> ApiResult<ConfigValues> {
        let url = self.config_url(universe_id, repository, "");
        self.execute(&ops::read_configs(universe_id), |_| {
            RequestSpec::get(url.clone())
        })
        .await?
        .json_or_default()
    }

    /// Reads the current draft of a config repository.
    ///
    /// `GET …/repositories/{repository}/draft` — scope `universe:read`.
    pub async fn get_config_draft(
        &self,
        universe_id: u64,
        repository: &str,
    ) -> ApiResult<ConfigDraft> {
        let url = self.config_url(universe_id, repository, "/draft");
        self.execute(&ops::read_configs(universe_id), |_| {
            RequestSpec::get(url.clone())
        })
        .await?
        .json_or_default()
    }

    /// Merges entries into the draft (keys not mentioned are untouched; `null` deletes a key).
    /// Returns the new draft hash.
    ///
    /// `PATCH …/repositories/{repository}/draft` — scope `universe:write`.
    pub async fn patch_config_draft(
        &self,
        universe_id: u64,
        repository: &str,
        update: &ConfigDraftUpdate,
    ) -> ApiResult<Option<String>> {
        let url = self.config_url(universe_id, repository, "/draft");
        let body = to_json(update)?;
        let response: DraftHashResponse = self
            .execute(&ops::write_configs(universe_id), |_| {
                RequestSpec::patch(url.clone()).json(body.clone())
            })
            .await?
            .json_or_default()?;
        Ok(response.draft_hash)
    }

    /// Replaces the draft with the complete desired state (published keys that are omitted
    /// will be removed on publish). Returns the new draft hash.
    ///
    /// `PUT …/repositories/{repository}/draft:overwrite` — scope `universe:write`.
    pub async fn overwrite_config_draft(
        &self,
        universe_id: u64,
        repository: &str,
        update: &ConfigDraftUpdate,
    ) -> ApiResult<Option<String>> {
        let url = self.config_url(universe_id, repository, "/draft:overwrite");
        let body = to_json(update)?;
        let response: DraftHashResponse = self
            .execute(&ops::write_configs(universe_id), |_| {
                RequestSpec::put(url.clone()).json(body.clone())
            })
            .await?
            .json_or_default()?;
        Ok(response.draft_hash)
    }

    /// Discards the draft. Returns the new draft hash.
    ///
    /// `DELETE …/repositories/{repository}/draft` — scope `universe:write`.
    pub async fn reset_config_draft(
        &self,
        universe_id: u64,
        repository: &str,
        draft_hash: Option<&str>,
    ) -> ApiResult<Option<String>> {
        let url = self.config_url(universe_id, repository, "/draft");
        let mut body = Map::new();
        if let Some(hash) = draft_hash {
            body.insert("draftHash".to_owned(), Value::String(hash.to_owned()));
        }
        let body = Value::Object(body);
        let response: DraftHashResponse = self
            .execute(&ops::write_configs(universe_id), |_| {
                RequestSpec::delete(url.clone()).json(body.clone())
            })
            .await?
            .json_or_default()?;
        Ok(response.draft_hash)
    }

    /// Publishes the draft as a new revision and returns the new config version. Not retried
    /// on server errors, because a publish that did go through clears the draft.
    ///
    /// `POST …/repositories/{repository}/publish` — scope `universe:write`.
    pub async fn publish_config(
        &self,
        universe_id: u64,
        repository: &str,
        request: &PublishConfigRequest,
    ) -> ApiResult<Option<u64>> {
        let url = self.config_url(universe_id, repository, "/publish");
        let body = to_json(request)?;
        let response: PublishResponse = self
            .execute(&ops::write_configs(universe_id), |_| {
                RequestSpec::post(url.clone())
                    .json(body.clone())
                    .non_idempotent()
            })
            .await?
            .json_or_default()?;
        Ok(response.config_version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    #[test]
    fn draft_update_serialization() {
        let mut entries = Map::new();
        entries.insert("economy".to_owned(), json!({"rate": 2}));
        entries.insert("old".to_owned(), Value::Null);
        let update = ConfigDraftUpdate {
            draft_hash: Some("abc".to_owned()),
            entries: Some(entries),
            conditional_rules: None,
        };
        assert_eq!(
            serde_json::to_value(&update).expect("json"),
            json!({"draftHash": "abc", "entries": {"economy": {"rate": 2}, "old": null}})
        );
        assert_eq!(
            serde_json::to_value(PublishConfigRequest {
                draft_hash: None,
                message: Some("deploy".to_owned()),
                deployment_strategy: DeploymentStrategy::GradualRollout,
            })
            .expect("json"),
            json!({"message": "deploy", "deploymentStrategy": "GradualRollout"})
        );
    }

    #[test]
    fn draft_entries_unwrap() {
        let draft: ConfigDraft = serde_json::from_value(json!({
            "draftHash": "h",
            "entries": {"a": {"value": [1, 2], "description": "list"}, "b": 5, "c": {"value": null}}
        }))
        .expect("draft");
        assert_eq!(
            draft.entry("a"),
            Some(ConfigDraftEntry {
                value: json!([1, 2]),
                description: Some("list".to_owned())
            })
        );
        assert_eq!(draft.entry("b").map(|e| e.value), Some(json!(5)));
        assert_eq!(draft.entry("c").map(|e| e.value), Some(Value::Null));
        assert_eq!(draft.entry("missing"), None);
    }

    #[test]
    fn published_values_parse() {
        let v: ConfigValues = serde_json::from_value(json!({
            "metadata": {"configVersion": 7},
            "entries": {"k": "v", "n": {"deep": true}}
        }))
        .expect("values");
        assert_eq!(v.metadata.config_version, Some(7));
        assert_eq!(v.entries.len(), 2);
        let empty: ConfigValues =
            serde_json::from_value(json!({"metadata": null, "entries": null}))
                .expect("empty values");
        assert!(empty.entries.is_empty());
    }
}
