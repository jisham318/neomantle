//! Shared contracts between the three halves of `neomantle_core`:
//!
//! * `desired` turns a resolved config into a list of [`ResourceSpec`]s,
//! * `engine` plans and applies the difference between specs and saved [`ResourceState`]s,
//! * `providers` implement [`Provider`] by calling Roblox.
//!
//! The engine never looks inside `inputs` / `outputs`: they are opaque JSON objects that only the
//! provider for that `kind` understands. This keeps the engine testable with a fake provider.
//!
//! This file is the contract. Change it only together with docs/DESIGN.md.

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Stable identifier of a resource inside one environment, e.g. `experience_singleton`,
/// `place_start`, `gamePass_vip`. Formed as `<kind>_<label>`; see docs/DESIGN.md for the full list.
pub type ResourceId = String;

/// What the config says should exist.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceSpec {
    pub id: ResourceId,
    /// One of the constants in [`kinds`].
    pub kind: String,
    /// JSON object, camelCase keys. Typed per kind in `resources::types`.
    pub inputs: Value,
    /// Hard dependencies. The dependency's outputs are passed to the provider, and a change in a
    /// dependency's outputs makes this resource change too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<ResourceId>,
    /// Ordering only: this resource is applied after these, but their changes never affect it.
    /// Example: the start place file is published after every other place file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order_after: Vec<ResourceId>,
}

/// What the last successful apply recorded for a resource.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceState {
    pub id: ResourceId,
    pub kind: String,
    /// Inputs as last applied (or as read from Roblox by `import`/`refresh`).
    pub inputs: Value,
    /// JSON object produced by the provider (remote ids, versions, asset ids, ...).
    pub outputs: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<ResourceId>,
    /// The outputs of each hard dependency that this resource was last applied against, keyed by
    /// dependency id. Written and compared by the engine only. When a dependency's outputs change
    /// but this resource then fails or is skipped, the stale record makes the next run retry it
    /// instead of seeing a no-op, and lets the provider see exactly what changed. `None` (entries
    /// from `import`, or written by an older version) means "assume current"; the engine fills
    /// it in the next time the resource is applied or found unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_dependencies: Option<BTreeMap<ResourceId, Value>>,
}

/// One dependency as seen by a provider call.
#[derive(Debug, Clone, PartialEq)]
pub struct DependencyOutput {
    pub kind: String,
    pub outputs: Value,
}

/// Outputs of the hard dependencies of the resource being operated on, keyed by resource id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DependencyOutputs(pub BTreeMap<ResourceId, DependencyOutput>);

impl DependencyOutputs {
    pub fn get(&self, id: &str) -> Option<&DependencyOutput> {
        self.0.get(id)
    }

    /// The first dependency of the given kind (most resources have exactly one per kind).
    pub fn first_of_kind(&self, kind: &str) -> Option<&DependencyOutput> {
        self.0.values().find(|d| d.kind == kind)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&ResourceId, &DependencyOutput)> {
        self.0.iter()
    }
}

/// Which credential a provider call needs. Reported by `doctor` and by the plan.
///
/// Serialized with camelCase variant names and field names, like everything around it:
/// `"none"`, `{"apiKey": {"scopes": [...], "cookieFallback": true}}`, `{"cookie": {"reason": ...}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum AuthRequirement {
    /// No credential (public endpoint).
    None,
    /// An API key carrying every one of these scopes (`"universe:write"` form). When
    /// `cookie_fallback` is true the same operation also works with a `.ROBLOSECURITY` cookie.
    ApiKey {
        scopes: Vec<String>,
        cookie_fallback: bool,
    },
    /// Open Cloud has no coverage: a `.ROBLOSECURITY` cookie is the only way.
    Cookie { reason: String },
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    /// The operation would spend Robux and `--allow-purchases` was not given.
    #[error("{message} (costs {robux} Robux; rerun with --allow-purchases to allow it)")]
    PurchaseRequired { robux: u64, message: String },
    /// No usable credential for this operation. `message` says which scope to add to the API key
    /// and/or that a cookie is required.
    #[error("{0}")]
    MissingAuth(String),
    /// The resource kind or a field of it cannot be managed (for example: Roblox has no API for it).
    #[error("{0}")]
    Unsupported(String),
    #[error("{0}")]
    InvalidInputs(String),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub type ProviderResult<T> = Result<T, ProviderError>;

/// What `delete` did. Roblox cannot truly delete most things.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteOutcome {
    /// Gone from Roblox.
    Deleted,
    /// Roblox has no delete; the resource was retired instead (taken off sale, archived, renamed,
    /// deactivated). The string says what was done, for the log.
    Retired(String),
    /// Nothing was done on Roblox; the resource is only forgotten from state. The string says why.
    Forgotten(String),
}

/// A remote resource found by `discover` or re-read by `read`.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteResource {
    /// Inputs reconstructed from Roblox. Fields Roblox cannot report (file hashes, secret values)
    /// are `null`, which never equals a desired value, so the next deploy re-applies them.
    pub inputs: Value,
    pub outputs: Value,
}

/// Hints for `import`: ids the user gave on the command line.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImportHints {
    pub experience_id: u64,
    /// place label -> place id, for places other than the start place.
    pub place_ids: BTreeMap<String, u64>,
    /// When true, files Roblox cannot report a hash for (icons of passes, products and badges)
    /// are assumed to match the local files, so the first deploy does not upload them again.
    /// When false their hash is recorded as `null` and the first deploy re-applies them.
    pub assume_files_current: bool,
}

/// Implemented by `providers::RobloxProvider` (and by fakes in tests).
#[async_trait]
pub trait Provider: Send + Sync {
    /// True when going from `prev_inputs` to `next_inputs` cannot be done in place and the engine
    /// must delete the old resource and create a new one.
    fn requires_replace(&self, kind: &str, prev_inputs: &Value, next_inputs: &Value) -> bool;

    /// Called when the outputs of a hard dependency of kind `dependency_kind` differ (or may
    /// differ) from the ones this resource was last applied against. True means the resource must
    /// be replaced (its parent is a different remote object now); false means an in-place update
    /// is enough.
    ///
    /// `prev_outputs` is what the resource was applied against, `None` when that is not recorded.
    /// `next_outputs` is the dependency's current outputs, `None` when they are not known yet
    /// (during planning, when the dependency itself is about to be created or replaced).
    ///
    /// Implementations must answer false when they cannot tell that the parent's identity
    /// changed: a wrong "replace" retires and re-creates real resources.
    fn replace_on_dependency_change(
        &self,
        kind: &str,
        dependency_kind: &str,
        prev_outputs: Option<&Value>,
        next_outputs: Option<&Value>,
    ) -> bool;

    /// The credential needed to create or update this resource. Must not touch the network.
    fn auth_requirement(&self, spec: &ResourceSpec) -> AuthRequirement;

    /// The credential needed to delete or retire the resource recorded in `state`, that is, what
    /// [`Provider::delete`] would call for it. This is not what creating it needed: many kinds
    /// are only forgotten on delete, and a kind created with one operation may be removed with
    /// another.
    ///
    /// [`AuthRequirement::None`] when the delete calls nothing that needs a credential (the
    /// outcome is [`DeleteOutcome::Forgotten`]), and also when what it calls is best effort and
    /// must not hold up a deploy for lack of a credential. Anything else means the delete fails
    /// without that credential, so a deploy that plans it is refused before it starts.
    ///
    /// Must not touch the network.
    fn delete_auth_requirement(&self, state: &ResourceState) -> AuthRequirement;

    /// Creates the resource and returns its outputs.
    async fn create(&self, spec: &ResourceSpec, deps: &DependencyOutputs) -> ProviderResult<Value>;

    /// Updates the resource in place and returns its new outputs.
    async fn update(
        &self,
        spec: &ResourceSpec,
        prev: &ResourceState,
        deps: &DependencyOutputs,
    ) -> ProviderResult<Value>;

    /// Deletes or retires the resource.
    async fn delete(
        &self,
        prev: &ResourceState,
        deps: &DependencyOutputs,
    ) -> ProviderResult<DeleteOutcome>;

    /// `import`: find the remote resource that corresponds to `spec` (by id hint or natural key
    /// such as its name). `Ok(None)` means there is none; the next deploy creates it.
    async fn discover(
        &self,
        spec: &ResourceSpec,
        deps: &DependencyOutputs,
        hints: &ImportHints,
    ) -> ProviderResult<Option<RemoteResource>>;

    /// `refresh`: re-read a resource already in state. `Ok(None)` means this kind cannot be read
    /// back, and the saved state is kept as is.
    async fn read(
        &self,
        state: &ResourceState,
        deps: &DependencyOutputs,
    ) -> ProviderResult<Option<RemoteResource>>;
}

/// Resource kind names. The resource id is `<kind>_<label>`, with label `singleton` for kinds that
/// exist once per experience.
pub mod kinds {
    pub const EXPERIENCE: &str = "experience";
    pub const EXPERIENCE_ACTIVATION: &str = "experienceActivation";
    /// Open Cloud universe fields: playable devices, private servers, voice chat, social links.
    pub const EXPERIENCE_SETTINGS: &str = "experienceSettings";
    /// Cookie-only universe fields: genre, avatar settings, paid access, Studio API access, ...
    pub const EXPERIENCE_LEGACY_SETTINGS: &str = "experienceLegacySettings";
    pub const EXPERIENCE_ICON: &str = "experienceIcon";
    pub const EXPERIENCE_THUMBNAILS: &str = "experienceThumbnails";
    pub const PLACE: &str = "place";
    pub const PLACE_FILE: &str = "placeFile";
    /// Open Cloud place fields: name, description, server size.
    pub const PLACE_SETTINGS: &str = "placeSettings";
    /// Cookie-only place fields: allow copying, server fill.
    pub const PLACE_LEGACY_SETTINGS: &str = "placeLegacySettings";
    pub const GAME_PASS: &str = "gamePass";
    pub const DEVELOPER_PRODUCT: &str = "developerProduct";
    pub const BADGE: &str = "badge";
    pub const ASSET: &str = "asset";
    pub const ASSET_ALIAS: &str = "assetAlias";
    pub const NOTIFICATION: &str = "notification";
    /// Creator config repository (`InExperienceConfig`).
    pub const CONFIG: &str = "config";
    pub const SECRET: &str = "secret";

    pub const ALL: &[&str] = &[
        EXPERIENCE,
        EXPERIENCE_ACTIVATION,
        EXPERIENCE_SETTINGS,
        EXPERIENCE_LEGACY_SETTINGS,
        EXPERIENCE_ICON,
        EXPERIENCE_THUMBNAILS,
        PLACE,
        PLACE_FILE,
        PLACE_SETTINGS,
        PLACE_LEGACY_SETTINGS,
        GAME_PASS,
        DEVELOPER_PRODUCT,
        BADGE,
        ASSET,
        ASSET_ALIAS,
        NOTIFICATION,
        CONFIG,
        SECRET,
    ];
}

/// `<kind>_<label>`.
pub fn resource_id(kind: &str, label: &str) -> ResourceId {
    format!("{kind}_{label}")
}

pub const SINGLETON: &str = "singleton";
