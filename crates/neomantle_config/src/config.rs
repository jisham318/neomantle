//! The `neomantle.yml` schema.
//!
//! Every optional setting is an `Option` with no neomantle-side default: a setting that is absent
//! from the config is not managed on Roblox (docs/DESIGN.md, principle 3). Doc comments on the
//! fields become the descriptions of the generated JSON schema.

use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;

use schemars::JsonSchema;
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

/// Label of the place that is the experience's root place. It must always be configured.
pub const START_PLACE_LABEL: &str = "start";

/// A neomantle project: one Roblox experience deployed to one or more environments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    /// Where to find credentials. Optional: without it the standard environment variables
    /// (`NEOMANTLE_API_KEY`, `ROBLOX_API_KEY`, `MANTLE_OPEN_CLOUD_API_KEY`, `ROBLOSECURITY`) are
    /// used.
    #[serde(default)]
    pub auth: AuthConfig,

    /// Who owns the resources neomantle creates: `personal` (the authenticated user) or
    /// `{ group: <groupId> }`. Defaults to `personal`.
    #[serde(default)]
    pub owner: OwnerConfig,

    /// Whose Robux balance pays for resources that cost Robux: `owner` (whoever `owner` is),
    /// `personal` or `group`. Defaults to `owner`. Nothing is ever purchased without
    /// `--allow-purchases`.
    #[serde(default)]
    pub payments: PaymentsConfig,

    /// Where the state file is kept: `local` (`.neomantle-state.yml` next to the config),
    /// `{ localKey: <name> }` (`<name>.neomantle-state.yml`) or `{ remote: { ... } }` (an
    /// S3-compatible bucket). Defaults to `local`.
    #[serde(default)]
    pub state: StateConfig,

    /// The environments this project can be deployed to. The environment is picked with
    /// `--environment <label>` or by matching the current git branch against `branches`.
    pub environments: Vec<EnvironmentConfig>,

    /// What to deploy.
    pub target: TargetConfig,
}

/// Names of the environment variables that hold the credentials.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuthConfig {
    /// Name of the environment variable that holds the Open Cloud API key. When unset,
    /// `NEOMANTLE_API_KEY`, `ROBLOX_API_KEY` and `MANTLE_OPEN_CLOUD_API_KEY` are tried in order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,

    /// Name of the environment variable that holds the `.ROBLOSECURITY` cookie. When unset,
    /// `ROBLOSECURITY` is used. The cookie is only needed for the few operations Open Cloud does
    /// not cover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cookie_env: Option<String>,
}

/// Who owns the resources of the project.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum OwnerConfig {
    /// The user the credentials belong to.
    #[default]
    Personal,
    /// The group with this id.
    Group(u64),
}

impl OwnerConfig {
    /// The group id, when the owner is a group.
    pub fn group_id(&self) -> Option<u64> {
        match self {
            OwnerConfig::Personal => None,
            OwnerConfig::Group(id) => Some(*id),
        }
    }
}

/// Whose Robux balance pays for purchases.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PaymentsConfig {
    /// The balance of whoever `owner` is.
    #[default]
    Owner,
    /// The authenticated user's balance.
    Personal,
    /// The owning group's balance. Requires a group owner.
    Group,
}

/// Where the state file is kept.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum StateConfig {
    /// `.neomantle-state.yml` in the project directory.
    #[default]
    Local,
    /// `<key>.neomantle-state.yml` in the project directory.
    LocalKey(String),
    /// An object in an S3-compatible bucket.
    Remote(RemoteStateConfig),
}

/// An S3-compatible location for the state file. Credentials come from the usual AWS
/// environment variables and profiles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoteStateConfig {
    /// Region name, e.g. `us-west-2` (or `auto` for stores such as Cloudflare R2).
    pub region: String,

    /// Bucket name.
    pub bucket: String,

    /// Object key prefix. The object is stored as `<key>.neomantle-state.yml`.
    pub key: String,

    /// Endpoint URL of an S3-compatible store that is not AWS (Cloudflare R2, MinIO, ...). Leave
    /// unset for AWS S3.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
}

/// One deployment environment (for example `staging` or `production`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EnvironmentConfig {
    /// Unique name of the environment. Used with `--environment` and as the key of the
    /// environment's resources in the state file.
    pub label: String,

    /// Git branch globs (e.g. `main`, `release/*`). Without `--environment`, the first
    /// environment with a glob matching the current branch is deployed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<String>,

    /// Tag the commit with `<placeLabel>-v<version>` after a successful deploy that published a
    /// new place version, and push the tags. Defaults to false.
    #[serde(default, skip_serializing_if = "is_false")]
    pub tag_commit: bool,

    /// Prefix added to the name of every place that has a `configuration.name`:
    /// `environmentLabel` gives `[LABEL] ` (upper-cased label and a space), `{ custom: "..." }`
    /// gives exactly that text. Places without a configured name are left alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_name_prefix: Option<TargetNamePrefixConfig>,

    /// Overrides `target.experience.configuration.playability` for this environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_access: Option<PlayabilityConfig>,

    /// An experience block (the same shape as `target.experience`) merged over the target for
    /// this environment, after the name prefix and access: mappings merge per key, lists and
    /// plain values replace, and `null` values are ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_overrides: Option<ExperienceTargetConfig>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// How place names are prefixed in an environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TargetNamePrefixConfig {
    /// `[LABEL] `: the environment label in upper case, in brackets, followed by a space.
    EnvironmentLabel,
    /// Exactly this text (no space is added).
    Custom(String),
}

/// Who can play the experience.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PlayabilityConfig {
    /// Everyone. The experience is activated.
    Public,
    /// Only people with edit access. The experience is deactivated.
    Private,
    /// Friends of the owner (or members of the owning group). The experience is activated.
    Friends,
}

/// Alias kept for readers coming from Mantle, where `targetAccess` had its own type.
pub type TargetAccessConfig = PlayabilityConfig;

/// What a project deploys. The only target type is an experience.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TargetConfig {
    /// A Roblox experience.
    Experience(ExperienceTargetConfig),
}

impl TargetConfig {
    /// The experience this target describes.
    pub fn experience(&self) -> &ExperienceTargetConfig {
        match self {
            TargetConfig::Experience(experience) => experience,
        }
    }
}

/// A Roblox experience and everything in it. Any key left out is not managed by neomantle.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExperienceTargetConfig {
    /// Experience-wide settings. Each setting left out keeps its current value on Roblox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration: Option<ExperienceConfigurationConfig>,

    /// The places of the experience, keyed by a label of your choice. The label `start` is
    /// required and is the experience's root place; its name and description are the
    /// experience's name and description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub places: Option<BTreeMap<String, PlaceTargetConfig>>,

    /// Path of the experience icon image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,

    /// The experience thumbnails in display order. Each entry is an image path or
    /// `{ file, altText }`. When set, this is the complete list: other thumbnails are removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnails: Option<Vec<ThumbnailConfig>>,

    /// Social links shown on the experience page. The site is inferred from the URL and Roblox
    /// allows one link per site. When set, this is the complete list: other links are removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub social_links: Option<Vec<SocialLinkConfig>>,

    /// Developer products, keyed by a label of your choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub products: Option<BTreeMap<String, ProductConfig>>,

    /// Game passes, keyed by a label of your choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passes: Option<BTreeMap<String, PassConfig>>,

    /// Badges, keyed by a label of your choice. Creating a badge can cost Robux once the free
    /// daily quota is used up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badges: Option<BTreeMap<String, BadgeConfig>>,

    /// Assets to upload. Each entry is a path or glob (`assets/*`), or
    /// `{ file, name, alias }` to set the asset name or to create an experience alias for it.
    /// Supported: images (bmp gif jpeg jpg png tga), audio (mp3 ogg wav flac), models (fbx gltf
    /// glb rbxm rbxmx) and video (mp4 mov). Paths must stay inside the project directory. A
    /// glob skips files of other types (`Thumbs.db`, `.DS_Store`) and must match at least one
    /// asset file: an entry that matches nothing is an error, because it usually means the
    /// build step did not run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets: Option<Vec<AssetConfig>>,

    /// Spatial voice chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spatial_voice: Option<SpatialVoiceConfig>,

    /// Experience notification strings, keyed by a label of your choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notifications: Option<BTreeMap<String, NotificationConfig>>,

    /// Creator configs (read in game with ConfigService), published to the `InExperienceConfig`
    /// repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configs: Option<ConfigsConfig>,

    /// Experience secrets (read in game with `HttpService:GetSecret`), keyed by secret name.
    /// Values come from environment variables and are never written to the config or the state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secrets: Option<BTreeMap<String, SecretConfig>>,

    /// Whether to restart the experience's servers after a deploy. This is a post-deploy action,
    /// not a resource. By default servers are never restarted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_servers: Option<RestartServersConfig>,

    /// Generated ID files (Luau, Luau + `.d.ts`, or JSON) mapping resource labels to their Roblox
    /// IDs. Written automatically after `deploy` and `import`, and on demand with
    /// `neomantle codegen`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codegen: Option<Vec<CodegenTargetConfig>>,
}

/// Experience-wide settings. Every key is optional; an absent key is not touched on Roblox.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExperienceConfigurationConfig {
    /// The experience's genre.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub genre: Option<Genre>,

    /// The devices the experience can be played on. Devices not listed are disabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playable_devices: Option<Vec<PlayableDevice>>,

    /// Who can play: `public`, `private` or `friends`. `public` and `friends` activate the
    /// experience, `private` deactivates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playability: Option<PlayabilityConfig>,

    /// Paid access: `disabled` or `{ price: <robux> }`. Cannot be combined with private servers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid_access: Option<PaidAccessConfig>,

    /// Private servers: `disabled`, `free` or `{ price: <robux> }`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_servers: Option<PrivateServersConfig>,

    /// Whether Roblox Studio may call the experience's data stores and other cloud APIs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_studio_access_to_apis: Option<bool>,

    /// Whether items not owned by the experience's owner may be sold in the experience.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_third_party_sales: Option<bool>,

    /// Whether players may be teleported to experiences owned by someone else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_third_party_teleports: Option<bool>,

    /// Which avatar rig is allowed: `r6`, `r15` or `playerChoice`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_type: Option<AvatarType>,

    /// Which avatar animations are allowed: `standard` or `playerChoice`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_animation_type: Option<AvatarAnimationType>,

    /// The avatar collision model: `outerBox` or `innerBox`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_collision_type: Option<AvatarCollisionType>,

    /// Limits on avatar scaling. Each dimension takes an optional `min` and `max`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_scale_constraints: Option<AvatarScaleConstraints>,

    /// Asset ids that replace parts of every player's avatar. A part left out stays the player's
    /// choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_asset_overrides: Option<AvatarAssetOverrides>,
}

/// An experience genre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Genre {
    All,
    Adventure,
    Building,
    Comedy,
    Fighting,
    Fps,
    Horror,
    Medieval,
    Military,
    Naval,
    Rpg,
    SciFi,
    Sports,
    TownAndCity,
    Western,
}

impl Genre {
    /// Every genre, in declaration order.
    pub const ALL: [Genre; 15] = [
        Genre::All,
        Genre::Adventure,
        Genre::Building,
        Genre::Comedy,
        Genre::Fighting,
        Genre::Fps,
        Genre::Horror,
        Genre::Medieval,
        Genre::Military,
        Genre::Naval,
        Genre::Rpg,
        Genre::SciFi,
        Genre::Sports,
        Genre::TownAndCity,
        Genre::Western,
    ];

    /// The name Roblox's universe configuration API uses for this genre.
    pub fn roblox_name(&self) -> &'static str {
        match self {
            Genre::All => "All",
            Genre::Adventure => "Adventure",
            Genre::Building => "Tutorial",
            Genre::Comedy => "Funny",
            Genre::Fighting => "Ninja",
            Genre::Fps => "FPS",
            Genre::Horror => "Scary",
            Genre::Medieval => "Fantasy",
            Genre::Military => "War",
            Genre::Naval => "Pirate",
            Genre::Rpg => "RPG",
            Genre::SciFi => "SciFi",
            Genre::Sports => "Sports",
            Genre::TownAndCity => "TownAndCity",
            Genre::Western => "WildWest",
        }
    }

    /// The genre for a name used by Roblox's universe configuration API.
    pub fn from_roblox_name(name: &str) -> Option<Genre> {
        Genre::ALL
            .into_iter()
            .find(|genre| genre.roblox_name() == name)
    }
}

/// A device class an experience can be played on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PlayableDevice {
    Computer,
    Phone,
    Tablet,
    Console,
    Vr,
}

/// Paid access to the experience.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PaidAccessConfig {
    /// The experience is free to play.
    Disabled,
    /// Players pay this many Robux to play.
    Price(u32),
}

/// Private servers of the experience.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PrivateServersConfig {
    /// Private servers are not available.
    Disabled,
    /// Private servers are available for free.
    Free,
    /// Private servers cost this many Robux per month.
    Price(u32),
}

/// Which avatar rig the experience allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AvatarType {
    R6,
    R15,
    PlayerChoice,
}

impl AvatarType {
    /// The name Roblox's universe configuration API uses (`universeAvatarType`).
    pub fn roblox_name(&self) -> &'static str {
        match self {
            AvatarType::R6 => "MorphToR6",
            AvatarType::R15 => "MorphToR15",
            AvatarType::PlayerChoice => "PlayerChoice",
        }
    }

    /// The avatar type for a `universeAvatarType` value.
    pub fn from_roblox_name(name: &str) -> Option<AvatarType> {
        [AvatarType::R6, AvatarType::R15, AvatarType::PlayerChoice]
            .into_iter()
            .find(|value| value.roblox_name() == name)
    }
}

/// Which avatar animations the experience allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AvatarAnimationType {
    Standard,
    PlayerChoice,
}

impl AvatarAnimationType {
    /// The name Roblox's universe configuration API uses (`universeAnimationType`).
    pub fn roblox_name(&self) -> &'static str {
        match self {
            AvatarAnimationType::Standard => "Standard",
            AvatarAnimationType::PlayerChoice => "PlayerChoice",
        }
    }

    /// The animation type for a `universeAnimationType` value.
    pub fn from_roblox_name(name: &str) -> Option<AvatarAnimationType> {
        [
            AvatarAnimationType::Standard,
            AvatarAnimationType::PlayerChoice,
        ]
        .into_iter()
        .find(|value| value.roblox_name() == name)
    }
}

/// The avatar collision model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AvatarCollisionType {
    OuterBox,
    InnerBox,
}

impl AvatarCollisionType {
    /// The name Roblox's universe configuration API uses (`universeCollisionType`).
    pub fn roblox_name(&self) -> &'static str {
        match self {
            AvatarCollisionType::OuterBox => "OuterBox",
            AvatarCollisionType::InnerBox => "InnerBox",
        }
    }

    /// The collision type for a `universeCollisionType` value.
    pub fn from_roblox_name(name: &str) -> Option<AvatarCollisionType> {
        [AvatarCollisionType::OuterBox, AvatarCollisionType::InnerBox]
            .into_iter()
            .find(|value| value.roblox_name() == name)
    }
}

/// A range for one avatar scale dimension.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScaleConstraint {
    /// Smallest allowed scale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,

    /// Largest allowed scale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
}

/// Limits on avatar scaling.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AvatarScaleConstraints {
    /// Height scale (Roblox allows 0.9 to 1.05).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<ScaleConstraint>,

    /// Width scale (Roblox allows 0.7 to 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<ScaleConstraint>,

    /// Head scale (Roblox allows 0.95 to 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<ScaleConstraint>,

    /// Body type scale (Roblox allows 0 to 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_type: Option<ScaleConstraint>,

    /// Proportions scale (Roblox allows 0 to 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proportions: Option<ScaleConstraint>,
}

/// Asset ids that replace parts of every player's avatar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AvatarAssetOverrides {
    /// Asset id of the face.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<u64>,

    /// Asset id of the head.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<u64>,

    /// Asset id of the torso.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub torso: Option<u64>,

    /// Asset id of the left arm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_arm: Option<u64>,

    /// Asset id of the right arm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right_arm: Option<u64>,

    /// Asset id of the left leg.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_leg: Option<u64>,

    /// Asset id of the right leg.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right_leg: Option<u64>,

    /// Asset id of the T-shirt.
    #[serde(default, rename = "tshirt", skip_serializing_if = "Option::is_none")]
    pub t_shirt: Option<u64>,

    /// Asset id of the shirt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shirt: Option<u64>,

    /// Asset id of the pants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pants: Option<u64>,
}

/// One place of the experience.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlaceTargetConfig {
    /// Path of the place file (`.rbxl` or `.rbxlx`) to publish. Without it the place exists but
    /// its contents are not managed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,

    /// How the place file is published: `published` (the default) makes it live, `saved` only
    /// saves it as the latest version in Studio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_type: Option<VersionType>,

    /// Settings of the place. Each setting left out keeps its current value on Roblox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration: Option<PlaceConfigurationConfig>,
}

/// How a place file is published.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum VersionType {
    /// The new version goes live.
    #[default]
    Published,
    /// The new version is saved but not published.
    Saved,
}

impl VersionType {
    /// The value of the `versionType` query parameter of the place publishing API.
    pub fn roblox_name(&self) -> &'static str {
        match self {
            VersionType::Published => "Published",
            VersionType::Saved => "Saved",
        }
    }
}

/// Settings of a place.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlaceConfigurationConfig {
    /// Display name of the place. The start place's name is also the experience's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    /// Description of the place. The start place's description is also the experience's
    /// description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// Maximum number of players in one server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_player_count: Option<u32>,

    /// Whether other creators may copy the place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_copying: Option<bool>,

    /// How servers are filled: `robloxOptimized`, `maximum` or `{ reservedSlots: <n> }`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_fill: Option<ServerFillConfig>,
}

/// How Roblox fills the servers of a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ServerFillConfig {
    /// Roblox decides how full servers get.
    RobloxOptimized,
    /// Servers are filled to the maximum player count.
    Maximum,
    /// Servers are filled up to the maximum minus this many reserved slots.
    ReservedSlots(u32),
}

/// A thumbnail: an image path, or an image path with alt text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum ThumbnailConfig {
    /// Path of the image file.
    File(String),
    /// Image file with alt text.
    Detailed(ThumbnailDetailsConfig),
}

impl ThumbnailConfig {
    /// Path of the image file, as written in the config.
    pub fn file(&self) -> &str {
        match self {
            ThumbnailConfig::File(file) => file,
            ThumbnailConfig::Detailed(details) => &details.file,
        }
    }

    /// The alt text, if any.
    pub fn alt_text(&self) -> Option<&str> {
        match self {
            ThumbnailConfig::File(_) => None,
            ThumbnailConfig::Detailed(details) => details.alt_text.as_deref(),
        }
    }
}

impl<'de> Deserialize<'de> for ThumbnailConfig {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value =
            deserializer.deserialize_any(StringOrMapping::<ThumbnailDetailsConfig>::new(
                "an image path or a mapping with `file` and optional `altText`",
            ))?;
        Ok(match value {
            StringOr::String(file) => ThumbnailConfig::File(file),
            StringOr::Mapping(details) => ThumbnailConfig::Detailed(details),
        })
    }
}

/// A thumbnail with alt text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThumbnailDetailsConfig {
    /// Path of the image file.
    pub file: String,

    /// Text describing the image for players who cannot see it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_text: Option<String>,
}

/// A social link on the experience page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SocialLinkConfig {
    /// Text shown for the link.
    pub title: String,

    /// The link. Its host decides the site type: facebook.com, twitter.com or x.com, youtube.com,
    /// twitch.tv, discord.gg or discord.com, roblox.com (a group page) or guilded.gg.
    pub url: String,
}

/// A developer product.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProductConfig {
    /// Display name. Must be unique among the experience's products.
    pub name: String,

    /// Description shown to players. When left out the description is not managed: it is
    /// created empty and never changed afterwards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// Price in Robux. A product without a `price` is off sale: leaving the price out takes the
    /// product off sale on Roblox; it does not mean "leave the price alone".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<u32>,

    /// Whether Roblox's managed pricing (regional pricing and price optimization) is enabled.
    /// When left out this is not managed: Roblox keeps its default on create and its current
    /// setting on update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_pricing: Option<bool>,

    /// Path of the icon image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// A game pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PassConfig {
    /// Display name.
    pub name: String,

    /// Description shown to players. When left out the description is not managed: it is
    /// created empty and never changed afterwards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// Price in Robux. A pass without a `price` is off sale: leaving the price out takes the
    /// pass off sale on Roblox (as Mantle does); it does not mean "leave the price alone".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<u32>,

    /// Whether Roblox's managed pricing (regional pricing and price optimization) is enabled.
    /// When left out this is not managed: Roblox keeps its default on create and its current
    /// setting on update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_pricing: Option<bool>,

    /// Path of the icon image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// A badge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BadgeConfig {
    /// Display name.
    pub name: String,

    /// Description shown to players. When left out the description is not managed: it is
    /// created empty and never changed afterwards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// Path of the icon image.
    pub icon: String,

    /// Whether the badge can be awarded. When left out this is not managed: the badge is
    /// created enabled and never enabled or disabled afterwards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// An asset entry: a path or glob, or a single file with a name and/or an alias.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum AssetConfig {
    /// A file path or glob such as `assets/*`. Each matching file is uploaded under its file
    /// name without the extension.
    Pattern(String),
    /// A file (or glob) with explicit settings.
    Detailed(AssetDetailsConfig),
}

impl AssetConfig {
    /// The path or glob, as written in the config.
    pub fn file(&self) -> &str {
        match self {
            AssetConfig::Pattern(pattern) => pattern,
            AssetConfig::Detailed(details) => &details.file,
        }
    }
}

impl<'de> Deserialize<'de> for AssetConfig {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = deserializer.deserialize_any(StringOrMapping::<AssetDetailsConfig>::new(
            "a file path or glob, or a mapping with `file` and optional `name` and `alias`",
        ))?;
        Ok(match value {
            StringOr::String(pattern) => AssetConfig::Pattern(pattern),
            StringOr::Mapping(details) => AssetConfig::Detailed(details),
        })
    }
}

/// An asset with explicit settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssetDetailsConfig {
    /// Path of the file. A glob is allowed when `name` is not set.
    pub file: String,

    /// Name of the asset (and of its alias). Defaults to the file name without the extension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    /// Create an experience alias (`rbxgameasset://Images/<name>` or `Audio/<name>`) for the
    /// asset. Only for image and audio assets; needs the cookie. Without it, read the asset id
    /// from `neomantle outputs`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<bool>,
}

/// Spatial voice chat settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpatialVoiceConfig {
    /// Whether spatial voice chat is enabled in the experience.
    pub enabled: bool,
}

/// An experience notification string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NotificationConfig {
    /// Name of the notification string in the Creator Dashboard. Defaults to the label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    /// The notification text. It must contain `{experienceName}` and may contain
    /// `{displayName}`.
    pub content: String,
}

/// Creator configs published to the experience's `InExperienceConfig` repository.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigsConfig {
    /// How the listed entries relate to what is already on Roblox: `managed` (the default) sets
    /// the listed keys and leaves other keys alone, `exclusive` also deletes keys that are not
    /// listed, `seed` only creates keys that do not exist yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ConfigMode>,

    /// How a new config version is rolled out: `immediate` (the default) or `gradualRollout`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<ConfigStrategy>,

    /// Path of a JSON or YAML file holding an object of entries. Entries listed inline under
    /// `entries` win over entries with the same key in the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,

    /// Config entries: key to any JSON value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entries: Option<BTreeMap<String, serde_json::Value>>,
}

/// How configured entries relate to the entries already on Roblox.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ConfigMode {
    /// Listed keys are created or updated; other keys are left alone.
    #[default]
    Managed,
    /// Listed keys are created or updated; every other key is deleted.
    Exclusive,
    /// Listed keys are created if missing; existing keys are never changed.
    Seed,
}

/// How a new config version is rolled out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ConfigStrategy {
    /// All servers get the new version at once.
    #[default]
    Immediate,
    /// The new version is rolled out to servers gradually.
    GradualRollout,
}

impl ConfigStrategy {
    /// The `deploymentStrategy` value of the creator configs publish API.
    pub fn roblox_name(&self) -> &'static str {
        match self {
            ConfigStrategy::Immediate => "Immediate",
            ConfigStrategy::GradualRollout => "GradualRollout",
        }
    }
}

/// An experience secret. The value is read from an environment variable at deploy time.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SecretConfig {
    /// Name of the environment variable holding the secret's value. Defaults to the secret's
    /// name. While the variable is unset an existing secret is left alone; creating the secret
    /// or changing its `domain` needs the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,

    /// Domain the secret may be sent to, e.g. `api.example.com` or `*.example.com`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
}

/// Whether and how servers are restarted after a deploy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestartServersConfig {
    /// When to restart: `never` (the default), `placeFileChanged` (only when a place file was
    /// published by this deploy) or `always`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<RestartWhen>,

    /// Soft restart: give players this many minutes (1-60) before old servers shut down.
    /// Without it servers restart right away.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bleed_off_minutes: Option<u32>,

    /// Also restart servers that already run the latest version. Without it only servers on
    /// older versions are restarted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_all_versions: Option<bool>,
}

impl RestartServersConfig {
    /// `when`, with the default (`never`) applied.
    pub fn effective_when(&self) -> RestartWhen {
        self.when.unwrap_or_default()
    }
}

/// When servers are restarted after a deploy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RestartWhen {
    /// Servers are not restarted.
    #[default]
    Never,
    /// Servers are restarted when the deploy published at least one place file.
    PlaceFileChanged,
    /// Servers are restarted after every successful deploy.
    Always,
}

/// One generated ID file written after `deploy` / `import` and by `neomantle codegen`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CodegenTargetConfig {
    /// Output file path, relative to the project directory (for example `src/shared/ids.luau` or
    /// `ids.json`).
    pub path: String,

    /// Output format: `luau` or `json`. When omitted, inferred from `path`'s extension
    /// (`.luau` / `.lua` -> `luau`, `.json` -> `json`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<CodegenFormat>,

    /// Also write a sibling `.d.ts` declaration file for roblox-ts alongside the `.luau` file
    /// (`foo.luau` -> `foo.d.ts`, `init.luau` -> `index.d.ts`). Only valid for `luau` format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dts: Option<bool>,

    /// Which resource sections to include. When omitted, all sections are included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include: Option<Vec<CodegenSection>>,
}

impl CodegenTargetConfig {
    /// The configured format, or inferred from `path`'s file extension when `format` is omitted.
    pub fn effective_format(&self) -> Option<CodegenFormat> {
        self.format
            .or_else(|| CodegenFormat::from_path(std::path::Path::new(&self.path)))
    }

    /// Whether to emit a sibling `.d.ts` declaration file.
    pub fn effective_dts(&self) -> bool {
        self.dts.unwrap_or(false)
    }
}

/// Output format of a generated ID file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CodegenFormat {
    /// A `--!strict` Luau module returning frozen tables of Roblox IDs.
    Luau,
    /// A JSON object mapping resource labels to Roblox IDs.
    Json,
}

impl CodegenFormat {
    /// Infers the format from a file path's extension (`.luau` / `.lua` -> `Luau`,
    /// `.json` -> `Json`).
    pub fn from_path(path: &std::path::Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        match ext.to_ascii_lowercase().as_str() {
            "luau" | "lua" => Some(CodegenFormat::Luau),
            "json" => Some(CodegenFormat::Json),
            _ => None,
        }
    }
}

/// A resource section that can be included in a generated ID file.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum CodegenSection {
    Experience,
    Places,
    Passes,
    Products,
    Badges,
    Assets,
    Notifications,
}

impl CodegenSection {
    /// Every section, in canonical output order.
    pub const ALL: [CodegenSection; 7] = [
        CodegenSection::Experience,
        CodegenSection::Places,
        CodegenSection::Passes,
        CodegenSection::Products,
        CodegenSection::Badges,
        CodegenSection::Assets,
        CodegenSection::Notifications,
    ];

    /// The key name used in generated files (`experience`, `places`, ...).
    pub fn as_str(&self) -> &'static str {
        match self {
            CodegenSection::Experience => "experience",
            CodegenSection::Places => "places",
            CodegenSection::Passes => "passes",
            CodegenSection::Products => "products",
            CodegenSection::Badges => "badges",
            CodegenSection::Assets => "assets",
            CodegenSection::Notifications => "notifications",
        }
    }
}

/// A top-level resource section of `target.experience`, used by `--only` to scope a `plan` or
/// `deploy` to a subset of resources without requiring unrelated files (such as place `.rbxl`
/// files or live-config JSON) to exist on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TargetSection {
    Experience,
    Places,
    Passes,
    Products,
    Badges,
    Assets,
    Notifications,
    Configs,
    Secrets,
}

impl TargetSection {
    /// The `neomantle_core::kinds` constants belonging to this section.
    pub fn resource_kinds(self) -> &'static [&'static str] {
        use neomantle_core::kinds;
        match self {
            TargetSection::Experience => &[
                kinds::EXPERIENCE,
                kinds::EXPERIENCE_ACTIVATION,
                kinds::EXPERIENCE_SETTINGS,
                kinds::EXPERIENCE_LEGACY_SETTINGS,
                kinds::EXPERIENCE_ICON,
                kinds::EXPERIENCE_THUMBNAILS,
            ],
            TargetSection::Places => &[
                kinds::PLACE,
                kinds::PLACE_FILE,
                kinds::PLACE_SETTINGS,
                kinds::PLACE_LEGACY_SETTINGS,
            ],
            TargetSection::Passes => &[kinds::GAME_PASS],
            TargetSection::Products => &[kinds::DEVELOPER_PRODUCT],
            TargetSection::Badges => &[kinds::BADGE],
            TargetSection::Assets => &[kinds::ASSET, kinds::ASSET_ALIAS],
            TargetSection::Notifications => &[kinds::NOTIFICATION],
            TargetSection::Configs => &[kinds::CONFIG],
            TargetSection::Secrets => &[kinds::SECRET],
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TargetSection::Experience => "experience",
            TargetSection::Places => "places",
            TargetSection::Passes => "passes",
            TargetSection::Products => "products",
            TargetSection::Badges => "badges",
            TargetSection::Assets => "assets",
            TargetSection::Notifications => "notifications",
            TargetSection::Configs => "configs",
            TargetSection::Secrets => "secrets",
        }
    }
}

/// Result of deserializing a value that is either a plain string or a mapping.
enum StringOr<T> {
    String(String),
    Mapping(T),
}

/// Visitor for "string or mapping" settings. Unlike `#[serde(untagged)]`, errors inside the
/// mapping form (unknown keys, wrong types) are reported as they are, with their location.
struct StringOrMapping<T> {
    expecting: &'static str,
    marker: PhantomData<T>,
}

impl<T> StringOrMapping<T> {
    fn new(expecting: &'static str) -> Self {
        StringOrMapping {
            expecting,
            marker: PhantomData,
        }
    }
}

impl<'de, T: Deserialize<'de>> Visitor<'de> for StringOrMapping<T> {
    type Value = StringOr<T>;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str(self.expecting)
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        Ok(StringOr::String(value.to_owned()))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
        Ok(StringOr::String(value))
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        T::deserialize(de::value::MapAccessDeserializer::new(map)).map(StringOr::Mapping)
    }
}
