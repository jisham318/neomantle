//! Roblox resource providers for neomantle. See docs/DESIGN.md §4 and §6.
//!
//! [`RobloxProvider`] implements [`Provider`] by dispatching on the resource kind to one module
//! per kind (or small group of kinds); every module calls Roblox through
//! [`neomantle_api::RobloxClient`], which picks the API key or the cookie per operation.
//!
//! The public surface below (`ProviderOptions`, `RobloxProvider::new`, `check_auth`,
//! `AuthCheck`, `AuthVia`) is a contract with the CLI crate: keep the signatures.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use neomantle_api::{Creator, RobloxClient};
use neomantle_config::types::{ConfigOutputs, ExperienceInputs};
use neomantle_config::{PaymentSource, ResourceData};
use neomantle_core::{
    kinds, AuthRequirement, DeleteOutcome, DependencyOutputs, ImportHints, Provider, ProviderError,
    ProviderResult, RemoteResource, ResourceSpec, ResourceState,
};
use serde_json::Value;

mod asset;
mod auth;
mod badge;
mod commerce;
mod creator_config;
mod experience;
mod media;
mod notification;
mod place;
mod secret;
mod support;

/// Looks up an environment variable (injected so tests need not touch the process environment).
pub type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Everything the provider needs besides the HTTP client.
#[derive(Clone)]
pub struct ProviderOptions {
    /// Directory the config file lives in; `filePath` inputs are relative to it.
    pub project_dir: PathBuf,
    /// `owner: { group: <id> }` from the config, or `None` for a personal owner.
    pub owner_group_id: Option<u64>,
    /// Which balance pays for Robux purchases (badges).
    pub payment_source: PaymentSource,
    /// `--allow-purchases`.
    pub allow_purchases: bool,
    /// Environment lookup used for secret values.
    pub env: EnvLookup,
}

/// The [`Provider`] implementation that talks to Roblox.
#[derive(Clone)]
pub struct RobloxProvider {
    client: RobloxClient,
    options: ProviderOptions,
    /// The user who owns uploads when no group does; looked up once, shared by clones.
    creator: Arc<tokio::sync::OnceCell<Creator>>,
}

impl RobloxProvider {
    pub fn new(client: RobloxClient, options: ProviderOptions) -> Self {
        RobloxProvider {
            client,
            options,
            creator: Arc::new(tokio::sync::OnceCell::new()),
        }
    }

    pub fn client(&self) -> &RobloxClient {
        &self.client
    }
}

/// Which credential satisfies a requirement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthVia {
    /// Public endpoint, nothing needed.
    None,
    ApiKey,
    Cookie,
}

/// Result of checking one [`AuthRequirement`] against the available credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthCheck {
    Ok(AuthVia),
    /// Neither credential can do it. `message` tells the user what to add (scopes and/or cookie).
    Missing {
        missing_scopes: Vec<String>,
        message: String,
    },
}

/// Checks a requirement without calling the operation itself (only the cached API-key
/// introspection, and resolving the cookie if the requirement can only be met by one).
///
/// `universe_id` is the experience the operation targets when known (from state); scopes are then
/// checked against that experience. `owner_group_id` is the asset owner for `asset*` scopes.
pub async fn check_auth(
    client: &RobloxClient,
    requirement: &AuthRequirement,
    universe_id: Option<u64>,
    owner_group_id: Option<u64>,
) -> AuthCheck {
    auth::check_auth(client, requirement, universe_id, owner_group_id).await
}

fn unsupported(kind: &str) -> ProviderError {
    ProviderError::Unsupported(format!(
        "resource kind `{kind}` is not known to this version of neomantle"
    ))
}

/// The `universeId` of an `experience` resource's outputs, tolerating anything else in them.
fn universe_id_of(experience_outputs: &Value) -> Option<u64> {
    experience_outputs.get("universeId").and_then(Value::as_u64)
}

fn forgotten(reason: &str) -> ProviderResult<DeleteOutcome> {
    Ok(DeleteOutcome::Forgotten(reason.to_owned()))
}

#[async_trait]
impl Provider for RobloxProvider {
    fn requires_replace(&self, kind: &str, prev_inputs: &Value, next_inputs: &Value) -> bool {
        match kind {
            // An experience cannot change owner; a different group means a different experience.
            kinds::EXPERIENCE => match (
                ExperienceInputs::from_value(prev_inputs),
                ExperienceInputs::from_value(next_inputs),
            ) {
                (Ok(prev), Ok(next)) => prev.group_id != next.group_id,
                _ => prev_inputs != next_inputs,
            },
            kinds::ASSET => asset::asset_requires_replace(prev_inputs, next_inputs),
            _ => false,
        }
    }

    fn replace_on_dependency_change(
        &self,
        _kind: &str,
        dependency_kind: &str,
        prev_outputs: Option<&Value>,
        next_outputs: Option<&Value>,
    ) -> bool {
        // Everything inside an experience belongs to that experience, so a different universe
        // means different resources. Nothing else forces a replace: a new start place in the
        // same universe, or a new id of a place or an asset, is followed by an in-place update.
        if dependency_kind != kinds::EXPERIENCE {
            return false;
        }
        let Some(prev) = prev_outputs else {
            // Not recorded what this resource was applied against: the parent's identity cannot
            // be shown to have changed.
            return false;
        };
        let Some(next) = next_outputs else {
            // The experience itself is about to be created or replaced.
            return true;
        };
        match (universe_id_of(prev), universe_id_of(next)) {
            (Some(prev), Some(next)) => prev != next,
            // An unreadable id is not evidence of a different experience.
            _ => false,
        }
    }

    fn auth_requirement(&self, spec: &ResourceSpec) -> AuthRequirement {
        auth::auth_requirement(spec)
    }

    fn delete_auth_requirement(&self, state: &ResourceState) -> AuthRequirement {
        auth::delete_auth_requirement(state)
    }

    async fn create(&self, spec: &ResourceSpec, deps: &DependencyOutputs) -> ProviderResult<Value> {
        match spec.kind.as_str() {
            kinds::EXPERIENCE => experience::create_experience(self, spec).await,
            kinds::EXPERIENCE_ACTIVATION => experience::apply_activation(self, spec, deps).await,
            kinds::EXPERIENCE_SETTINGS => experience::apply_settings(self, spec, None, deps).await,
            kinds::EXPERIENCE_LEGACY_SETTINGS => {
                experience::apply_legacy_settings(self, spec, None, deps).await
            }
            kinds::EXPERIENCE_ICON => media::apply_icon(self, spec, deps).await,
            kinds::EXPERIENCE_THUMBNAILS => media::apply_thumbnails(self, spec, None, deps).await,
            kinds::PLACE => place::create_place(self, spec, deps).await,
            kinds::PLACE_FILE => place::publish_place_file(self, spec, deps).await,
            kinds::PLACE_SETTINGS => place::apply_place_settings(self, spec, None, deps).await,
            kinds::PLACE_LEGACY_SETTINGS => {
                place::apply_place_legacy_settings(self, spec, None, deps).await
            }
            kinds::GAME_PASS => commerce::create_game_pass(self, spec, deps).await,
            kinds::DEVELOPER_PRODUCT => commerce::create_product(self, spec, deps).await,
            kinds::BADGE => badge::create_badge(self, spec, deps).await,
            kinds::ASSET => asset::create_asset(self, spec).await,
            kinds::ASSET_ALIAS => asset::create_alias(self, spec, deps).await,
            kinds::NOTIFICATION => notification::create_notification(self, spec, deps).await,
            kinds::CONFIG => creator_config::apply_config(self, spec, None, deps).await,
            kinds::SECRET => secret::apply_secret(self, spec, None, deps).await,
            other => Err(unsupported(other)),
        }
    }

    async fn update(
        &self,
        spec: &ResourceSpec,
        prev: &ResourceState,
        deps: &DependencyOutputs,
    ) -> ProviderResult<Value> {
        match spec.kind.as_str() {
            // Nothing about an experience itself can be updated (a new owner is a replace).
            kinds::EXPERIENCE => Ok(prev.outputs.clone()),
            kinds::EXPERIENCE_ACTIVATION => experience::apply_activation(self, spec, deps).await,
            kinds::EXPERIENCE_SETTINGS => {
                experience::apply_settings(self, spec, Some(prev), deps).await
            }
            kinds::EXPERIENCE_LEGACY_SETTINGS => {
                experience::apply_legacy_settings(self, spec, Some(prev), deps).await
            }
            kinds::EXPERIENCE_ICON => media::apply_icon(self, spec, deps).await,
            kinds::EXPERIENCE_THUMBNAILS => {
                media::apply_thumbnails(self, spec, Some(prev), deps).await
            }
            kinds::PLACE => place::update_place(spec, prev, deps),
            kinds::PLACE_FILE => place::publish_place_file(self, spec, deps).await,
            kinds::PLACE_SETTINGS => {
                place::apply_place_settings(self, spec, Some(prev), deps).await
            }
            kinds::PLACE_LEGACY_SETTINGS => {
                place::apply_place_legacy_settings(self, spec, Some(prev), deps).await
            }
            kinds::GAME_PASS => commerce::update_game_pass(self, spec, prev, deps).await,
            kinds::DEVELOPER_PRODUCT => commerce::update_product(self, spec, prev, deps).await,
            kinds::BADGE => badge::update_badge(self, spec, prev, deps).await,
            kinds::ASSET => asset::update_asset(self, spec, prev).await,
            kinds::ASSET_ALIAS => asset::update_alias(self, spec, prev, deps).await,
            kinds::NOTIFICATION => notification::update_notification(self, spec, prev, deps).await,
            kinds::CONFIG => creator_config::apply_config(self, spec, Some(prev), deps).await,
            kinds::SECRET => secret::apply_secret(self, spec, Some(prev), deps).await,
            other => Err(unsupported(other)),
        }
    }

    async fn delete(
        &self,
        prev: &ResourceState,
        deps: &DependencyOutputs,
    ) -> ProviderResult<DeleteOutcome> {
        match prev.kind.as_str() {
            kinds::EXPERIENCE => experience::delete_experience(self, prev).await,
            // Dropping `playability` / `targetAccess` from the config means "no longer
            // managed", not "take the experience offline". (Destroying an environment still
            // deactivates it: that is the `experience` kind's own delete.)
            kinds::EXPERIENCE_ACTIVATION => forgotten(
                "whether the experience is active, and for whom, is left as it is on Roblox",
            ),
            kinds::EXPERIENCE_SETTINGS
            | kinds::EXPERIENCE_LEGACY_SETTINGS
            | kinds::PLACE_SETTINGS
            | kinds::PLACE_LEGACY_SETTINGS => forgotten("settings are left as they are on Roblox"),
            kinds::EXPERIENCE_ICON => forgotten("the icon is left as it is on Roblox"),
            kinds::EXPERIENCE_THUMBNAILS => {
                forgotten("the thumbnails are left as they are on Roblox")
            }
            kinds::PLACE => place::delete_place(self, prev, deps).await,
            kinds::PLACE_FILE => forgotten("a published place version cannot be withdrawn"),
            kinds::GAME_PASS => commerce::delete_game_pass(self, prev, deps).await,
            kinds::DEVELOPER_PRODUCT => commerce::delete_product(self, prev, deps).await,
            kinds::BADGE => badge::delete_badge(self, prev, deps).await,
            kinds::ASSET => {
                forgotten("the asset is kept because a published place may still use it")
            }
            kinds::ASSET_ALIAS => asset::delete_alias(self, prev, deps).await,
            kinds::NOTIFICATION => notification::delete_notification(self, prev, deps).await,
            kinds::CONFIG => forgotten("the published config entries are left as they are"),
            kinds::SECRET => secret::delete_secret(self, prev, deps).await,
            other => Err(unsupported(other)),
        }
    }

    async fn discover(
        &self,
        spec: &ResourceSpec,
        deps: &DependencyOutputs,
        hints: &ImportHints,
    ) -> ProviderResult<Option<RemoteResource>> {
        let id = spec.id.as_str();
        match spec.kind.as_str() {
            kinds::EXPERIENCE => experience::discover_experience(self, spec, hints).await,
            kinds::EXPERIENCE_ACTIVATION => {
                experience::read_activation(self, id, &spec.inputs, deps).await
            }
            kinds::EXPERIENCE_SETTINGS => {
                experience::read_settings(self, id, &spec.inputs, deps).await
            }
            kinds::EXPERIENCE_LEGACY_SETTINGS => {
                experience::read_legacy_settings(self, id, &spec.inputs, deps).await
            }
            kinds::PLACE => place::discover_place(self, spec, deps, hints).await,
            kinds::PLACE_SETTINGS => place::read_place_settings(self, id, &spec.inputs, deps).await,
            kinds::PLACE_LEGACY_SETTINGS => {
                place::read_place_legacy_settings(self, id, &spec.inputs, deps).await
            }
            kinds::GAME_PASS => commerce::discover_game_pass(self, spec, deps, hints).await,
            kinds::DEVELOPER_PRODUCT => commerce::discover_product(self, spec, deps, hints).await,
            kinds::BADGE => badge::discover_badge(self, spec, deps, hints).await,
            kinds::ASSET_ALIAS => asset::discover_alias(self, spec, deps).await,
            kinds::NOTIFICATION => notification::discover_notification(self, spec, deps).await,
            kinds::CONFIG => creator_config::read_config(self, id, &spec.inputs, None, deps).await,
            kinds::SECRET => secret::discover_secret(self, spec, deps, hints).await,
            // Files Roblox cannot identify (icon, thumbnails, place files, uploaded assets):
            // the first deploy applies them.
            kinds::EXPERIENCE_ICON
            | kinds::EXPERIENCE_THUMBNAILS
            | kinds::PLACE_FILE
            | kinds::ASSET => Ok(None),
            other => Err(unsupported(other)),
        }
    }

    async fn read(
        &self,
        state: &ResourceState,
        deps: &DependencyOutputs,
    ) -> ProviderResult<Option<RemoteResource>> {
        let id = state.id.as_str();
        match state.kind.as_str() {
            kinds::EXPERIENCE => experience::read_experience_state(self, state).await,
            kinds::EXPERIENCE_ACTIVATION => {
                experience::read_activation(self, id, &state.inputs, deps).await
            }
            kinds::EXPERIENCE_SETTINGS => {
                experience::read_settings(self, id, &state.inputs, deps).await
            }
            kinds::EXPERIENCE_LEGACY_SETTINGS => {
                experience::read_legacy_settings(self, id, &state.inputs, deps).await
            }
            kinds::PLACE => place::read_place(state, deps),
            kinds::PLACE_SETTINGS => {
                place::read_place_settings(self, id, &state.inputs, deps).await
            }
            kinds::PLACE_LEGACY_SETTINGS => {
                place::read_place_legacy_settings(self, id, &state.inputs, deps).await
            }
            kinds::GAME_PASS => commerce::read_game_pass(self, state, deps).await,
            kinds::DEVELOPER_PRODUCT => commerce::read_product(self, state, deps).await,
            kinds::BADGE => badge::read_badge(self, state).await,
            kinds::NOTIFICATION => notification::read_notification(self, state, deps).await,
            kinds::CONFIG => {
                let saved_version = ConfigOutputs::from_value(&state.outputs)
                    .ok()
                    .map(|outputs| outputs.config_version);
                creator_config::read_config(self, id, &state.inputs, saved_version, deps).await
            }
            kinds::SECRET => secret::read_secret(self, state, deps).await,
            // These cannot be read back; the saved state is kept as it is.
            _ => Ok(None),
        }
    }
}
