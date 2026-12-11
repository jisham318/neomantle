//! Typed inputs and outputs of every resource kind (docs/DESIGN.md section 6).
//!
//! These structs are the wire format: `ResourceSpec::inputs`, `ResourceState::inputs` and
//! `ResourceState::outputs` are their JSON form (camelCase keys). They are stored in the state
//! file and consumed by the provider crate, so changing a field is a state format change.
//!
//! Serialization rules:
//!
//! * A field marked optional in the design table (`name?`) is left out of the JSON when `None`.
//!   Absent means unmanaged: the provider never sends it on an update (for `description` and
//!   `enabled` of passes, products and badges it creates with `""` / `true`, as Roblox needs a
//!   value there).
//! * A field the table describes as nullable (`gamePass.price`, `secret.valueHash`) and every
//!   `fileHash` is always written, as `null` when `None`. A `null` file hash only occurs in
//!   imported state (Roblox cannot report it); the desired graph always carries a hash.
//! * Unknown keys are ignored when reading, so newer state files stay readable.

use std::collections::BTreeMap;

use neomantle_core::kinds;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::ConfigError;

pub use crate::config::{
    AvatarAnimationType, AvatarAssetOverrides, AvatarCollisionType, AvatarScaleConstraints,
    AvatarType, ConfigMode, ConfigStrategy, Genre, ScaleConstraint, VersionType,
};

/// The creator config repository neomantle manages.
pub const CONFIG_REPOSITORY: &str = "InExperienceConfig";

/// Implemented by every `...Inputs` and `...Outputs` struct: conversion to and from the JSON
/// values carried by `ResourceSpec` and `ResourceState`.
pub trait ResourceData: Serialize + DeserializeOwned {
    /// The resource kind (one of `neomantle_core::kinds`).
    const KIND: &'static str;
    /// `"inputs"` or `"outputs"`.
    const ROLE: &'static str;

    /// The JSON object form of this value.
    fn to_value(&self) -> Value {
        // These types only hold strings, numbers, booleans, lists and string-keyed maps, which
        // always serialize; the fallback keeps this infallible without a panic path.
        serde_json::to_value(self).unwrap_or_else(|_| Value::Object(Map::new()))
    }

    /// Parses the JSON form. `null` is read as an empty object, unknown keys are ignored.
    fn from_value(value: &Value) -> Result<Self, ConfigError> {
        let parsed = if value.is_null() {
            Self::deserialize(&Value::Object(Map::new()))
        } else {
            Self::deserialize(value)
        };
        parsed.map_err(|error| ConfigError::ResourceData {
            kind: Self::KIND,
            role: Self::ROLE,
            message: error.to_string(),
        })
    }
}

macro_rules! resource_data {
    ($kind:expr => $inputs:ty, $outputs:ty) => {
        impl ResourceData for $inputs {
            const KIND: &'static str = $kind;
            const ROLE: &'static str = "inputs";
        }
        impl ResourceData for $outputs {
            const KIND: &'static str = $kind;
            const ROLE: &'static str = "outputs";
        }
    };
}

macro_rules! empty_outputs {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
        pub struct $name {}
    };
}

// ---------------------------------------------------------------------------------------------
// experience
// ---------------------------------------------------------------------------------------------

/// Inputs of `experience_singleton`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperienceInputs {
    /// Id of the owning group; absent for a personally owned experience.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<u64>,
}

/// Outputs of `experience_singleton`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperienceOutputs {
    pub universe_id: u64,
    pub start_place_id: u64,
}

resource_data!(kinds::EXPERIENCE => ExperienceInputs, ExperienceOutputs);

// ---------------------------------------------------------------------------------------------
// experienceActivation
// ---------------------------------------------------------------------------------------------

/// Inputs of `experienceActivation_singleton`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperienceActivationInputs {
    pub is_active: bool,
    /// Who can play an active experience. `Some(true)` = playable only by friends (user-owned
    /// experience) or group members (group-owned experience); `Some(false)` = public;
    /// `None` = not managed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub friends_only: Option<bool>,
}

empty_outputs!(
    /// Outputs of `experienceActivation_singleton` (none).
    ExperienceActivationOutputs
);

resource_data!(kinds::EXPERIENCE_ACTIVATION => ExperienceActivationInputs, ExperienceActivationOutputs);

// ---------------------------------------------------------------------------------------------
// experienceSettings (Open Cloud universe fields)
// ---------------------------------------------------------------------------------------------

/// A feature that is either off or sold at a price. JSON: `"disabled"` or `{"price": n}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PriceSetting {
    Disabled,
    /// Price in Robux; 0 is free.
    Price(u32),
}

impl PriceSetting {
    /// The price, when enabled.
    pub fn price(&self) -> Option<u32> {
        match self {
            PriceSetting::Disabled => None,
            PriceSetting::Price(price) => Some(*price),
        }
    }

    pub fn is_enabled(&self) -> bool {
        matches!(self, PriceSetting::Price(_))
    }
}

/// The site a social link points to. Roblox allows one link per site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SocialLinkType {
    Facebook,
    Twitter,
    #[serde(rename = "youtube")]
    YouTube,
    Twitch,
    Discord,
    RobloxGroup,
    Guilded,
}

impl SocialLinkType {
    /// Every site type.
    pub const ALL: [SocialLinkType; 7] = [
        SocialLinkType::Facebook,
        SocialLinkType::Twitter,
        SocialLinkType::YouTube,
        SocialLinkType::Twitch,
        SocialLinkType::Discord,
        SocialLinkType::RobloxGroup,
        SocialLinkType::Guilded,
    ];

    /// The key used in `experienceSettings.socialLinks`, e.g. `robloxGroup`.
    pub fn as_str(&self) -> &'static str {
        match self {
            SocialLinkType::Facebook => "facebook",
            SocialLinkType::Twitter => "twitter",
            SocialLinkType::YouTube => "youtube",
            SocialLinkType::Twitch => "twitch",
            SocialLinkType::Discord => "discord",
            SocialLinkType::RobloxGroup => "robloxGroup",
            SocialLinkType::Guilded => "guilded",
        }
    }

    /// The field of the Open Cloud `Universe` resource that holds this link, e.g.
    /// `robloxGroupSocialLink`.
    pub fn universe_field(&self) -> &'static str {
        match self {
            SocialLinkType::Facebook => "facebookSocialLink",
            SocialLinkType::Twitter => "twitterSocialLink",
            SocialLinkType::YouTube => "youtubeSocialLink",
            SocialLinkType::Twitch => "twitchSocialLink",
            SocialLinkType::Discord => "discordSocialLink",
            SocialLinkType::RobloxGroup => "robloxGroupSocialLink",
            SocialLinkType::Guilded => "guildedSocialLink",
        }
    }
}

/// One social link, as Open Cloud represents it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SocialLink {
    pub title: String,
    pub uri: String,
}

/// Inputs of `experienceSettings_singleton`. Every field is optional; absent means unmanaged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperienceSettingsInputs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mobile_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tablet_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vr_enabled: Option<bool>,
    /// `"disabled"` or `{"price": n}`; free private servers are price 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_servers: Option<PriceSetting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_chat_enabled: Option<bool>,
    /// The complete set of social links: site types missing from the map are removed on Roblox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub social_links: Option<BTreeMap<SocialLinkType, SocialLink>>,
}

empty_outputs!(
    /// Outputs of `experienceSettings_singleton` (none).
    ExperienceSettingsOutputs
);

resource_data!(kinds::EXPERIENCE_SETTINGS => ExperienceSettingsInputs, ExperienceSettingsOutputs);

// ---------------------------------------------------------------------------------------------
// experienceLegacySettings (cookie-only universe fields)
// ---------------------------------------------------------------------------------------------

/// Inputs of `experienceLegacySettings_singleton`. Every field is optional; absent means
/// unmanaged. Enum values use the config spelling (`naval`, `r15`, `outerBox`, ...); see
/// `roblox_name()` on each enum for the legacy API spelling.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperienceLegacySettingsInputs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub genre: Option<Genre>,
    /// `"disabled"` or `{"price": n}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid_access: Option<PriceSetting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub studio_access_to_apis_allowed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_third_party_sales: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_third_party_teleports: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_type: Option<AvatarType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_animation_type: Option<AvatarAnimationType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_collision_type: Option<AvatarCollisionType>,
    /// `{height?, width?, head?, bodyType?, proportions?}`, each `{min?, max?}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_scale_constraints: Option<AvatarScaleConstraints>,
    /// `{face?, head?, torso?, leftArm?, rightArm?, leftLeg?, rightLeg?, tshirt?, shirt?, pants?}`
    /// asset ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_asset_overrides: Option<AvatarAssetOverrides>,
}

empty_outputs!(
    /// Outputs of `experienceLegacySettings_singleton` (none).
    ExperienceLegacySettingsOutputs
);

resource_data!(kinds::EXPERIENCE_LEGACY_SETTINGS => ExperienceLegacySettingsInputs, ExperienceLegacySettingsOutputs);

// ---------------------------------------------------------------------------------------------
// experienceIcon
// ---------------------------------------------------------------------------------------------

/// Inputs of `experienceIcon_singleton`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperienceIconInputs {
    /// Path relative to the project directory.
    pub file_path: String,
    /// Lowercase hex SHA-256 of the file; `null` only in imported state.
    #[serde(default)]
    pub file_hash: Option<String>,
}

/// Outputs of `experienceIcon_singleton`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperienceIconOutputs {
    pub asset_id: u64,
}

resource_data!(kinds::EXPERIENCE_ICON => ExperienceIconInputs, ExperienceIconOutputs);

// ---------------------------------------------------------------------------------------------
// experienceThumbnails
// ---------------------------------------------------------------------------------------------

/// One thumbnail of `experienceThumbnails_singleton`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThumbnailInput {
    /// Path relative to the project directory.
    pub file_path: String,
    /// Lowercase hex SHA-256 of the file; `null` only in imported state.
    #[serde(default)]
    pub file_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_text: Option<String>,
}

/// Inputs of `experienceThumbnails_singleton`: the complete, ordered thumbnail list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperienceThumbnailsInputs {
    pub thumbnails: Vec<ThumbnailInput>,
}

/// Outputs of `experienceThumbnails_singleton`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperienceThumbnailsOutputs {
    /// File hash to the id of the uploaded image asset.
    #[serde(default)]
    pub asset_ids: BTreeMap<String, u64>,
}

resource_data!(kinds::EXPERIENCE_THUMBNAILS => ExperienceThumbnailsInputs, ExperienceThumbnailsOutputs);

// ---------------------------------------------------------------------------------------------
// place, placeFile, placeSettings, placeLegacySettings
// ---------------------------------------------------------------------------------------------

/// Inputs of `place_<label>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceInputs {
    /// True for the experience's root place (label `start`).
    pub is_start: bool,
}

/// Outputs of `place_<label>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceOutputs {
    pub place_id: u64,
}

resource_data!(kinds::PLACE => PlaceInputs, PlaceOutputs);

/// Inputs of `placeFile_<label>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceFileInputs {
    /// Path relative to the project directory.
    pub file_path: String,
    /// Lowercase hex SHA-256 of the file; `null` only in imported state.
    #[serde(default)]
    pub file_hash: Option<String>,
    /// `published` or `saved`.
    pub version_type: VersionType,
}

/// Outputs of `placeFile_<label>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceFileOutputs {
    /// The place version number the upload produced.
    pub version: u64,
}

resource_data!(kinds::PLACE_FILE => PlaceFileInputs, PlaceFileOutputs);

/// Inputs of `placeSettings_<label>` (Open Cloud place fields). Absent means unmanaged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceSettingsInputs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_player_count: Option<u32>,
}

empty_outputs!(
    /// Outputs of `placeSettings_<label>` (none).
    PlaceSettingsOutputs
);

resource_data!(kinds::PLACE_SETTINGS => PlaceSettingsInputs, PlaceSettingsOutputs);

/// How the servers of a place are filled (`socialSlotType` of the legacy place API).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SocialSlotType {
    /// Roblox optimized.
    Automatic,
    /// Fill servers to the maximum.
    Empty,
    /// Reserve `customSocialSlotsCount` slots.
    Custom,
}

/// Inputs of `placeLegacySettings_<label>` (cookie-only place fields). Absent means unmanaged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceLegacySettingsInputs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_copying: Option<bool>,
    /// `Automatic`, `Empty` or `Custom`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub social_slot_type: Option<SocialSlotType>,
    /// Only with `socialSlotType: Custom`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_social_slots_count: Option<u32>,
}

empty_outputs!(
    /// Outputs of `placeLegacySettings_<label>` (none).
    PlaceLegacySettingsOutputs
);

resource_data!(kinds::PLACE_LEGACY_SETTINGS => PlaceLegacySettingsInputs, PlaceLegacySettingsOutputs);

// ---------------------------------------------------------------------------------------------
// gamePass, developerProduct, badge
// ---------------------------------------------------------------------------------------------

/// Inputs of `gamePass_<label>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GamePassInputs {
    pub name: String,
    /// Absent = not managed (created empty, never sent on update).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Price in Robux; `null` means off sale (a pass without a price is taken off sale, it is
    /// not "unmanaged"). Always written.
    #[serde(default)]
    pub price: Option<u32>,
    /// Absent = not managed (left at Roblox's default on create, never sent on update).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_pricing: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_file_hash: Option<String>,
}

/// Outputs of `gamePass_<label>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GamePassOutputs {
    pub game_pass_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_asset_id: Option<u64>,
}

resource_data!(kinds::GAME_PASS => GamePassInputs, GamePassOutputs);

/// Inputs of `developerProduct_<label>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeveloperProductInputs {
    pub name: String,
    /// Absent = not managed (created empty, never sent on update).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Price in Robux; `null` means off sale (a product without a price is taken off sale, it is
    /// not "unmanaged"). Always written.
    #[serde(default)]
    pub price: Option<u32>,
    /// Absent = not managed (left at Roblox's default on create, never sent on update).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_pricing: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_file_hash: Option<String>,
}

/// Outputs of `developerProduct_<label>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeveloperProductOutputs {
    pub product_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_asset_id: Option<u64>,
}

resource_data!(kinds::DEVELOPER_PRODUCT => DeveloperProductInputs, DeveloperProductOutputs);

/// Inputs of `badge_<label>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BadgeInputs {
    pub name: String,
    /// Absent = not managed (created empty, never changed on update).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Absent = not managed (created enabled, never changed on update).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_file_hash: Option<String>,
}

/// Outputs of `badge_<label>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BadgeOutputs {
    pub badge_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_asset_id: Option<u64>,
}

resource_data!(kinds::BADGE => BadgeInputs, BadgeOutputs);

// ---------------------------------------------------------------------------------------------
// asset, assetAlias
// ---------------------------------------------------------------------------------------------

/// The type of an uploaded asset, decided by its file extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AssetType {
    Image,
    Audio,
    Model,
    Video,
}

impl AssetType {
    /// `image`, `audio`, `model` or `video`.
    pub fn as_str(&self) -> &'static str {
        match self {
            AssetType::Image => "image",
            AssetType::Audio => "audio",
            AssetType::Model => "model",
            AssetType::Video => "video",
        }
    }

    /// The asset type for a file extension (without the dot, any case).
    pub fn from_extension(extension: &str) -> Option<AssetType> {
        match extension.to_ascii_lowercase().as_str() {
            "bmp" | "gif" | "jpeg" | "jpg" | "png" | "tga" => Some(AssetType::Image),
            "mp3" | "ogg" | "wav" | "flac" => Some(AssetType::Audio),
            "fbx" | "gltf" | "glb" | "rbxm" | "rbxmx" => Some(AssetType::Model),
            "mp4" | "mov" => Some(AssetType::Video),
            _ => None,
        }
    }

    /// The folder experience aliases of this type live in (`Images`, `Audio`); `None` for types
    /// that cannot have an alias.
    pub fn alias_folder(&self) -> Option<&'static str> {
        match self {
            AssetType::Image => Some("Images"),
            AssetType::Audio => Some("Audio"),
            AssetType::Model | AssetType::Video => None,
        }
    }
}

/// Inputs of `asset_<path>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetInputs {
    /// Path relative to the project directory, with forward slashes.
    pub file_path: String,
    /// Lowercase hex SHA-256 of the file; `null` only in imported state.
    #[serde(default)]
    pub file_hash: Option<String>,
    /// `image`, `audio`, `model` or `video`.
    pub asset_type: AssetType,
    /// Display name of the asset.
    pub name: String,
}

/// Outputs of `asset_<path>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetOutputs {
    pub asset_id: u64,
}

resource_data!(kinds::ASSET => AssetInputs, AssetOutputs);

/// Inputs of `assetAlias_<path>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetAliasInputs {
    /// Alias name including its folder, e.g. `Images/logo`.
    pub name: String,
}

/// Outputs of `assetAlias_<path>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetAliasOutputs {
    /// The alias name as it exists on Roblox.
    pub name: String,
}

resource_data!(kinds::ASSET_ALIAS => AssetAliasInputs, AssetAliasOutputs);

// ---------------------------------------------------------------------------------------------
// notification
// ---------------------------------------------------------------------------------------------

/// Inputs of `notification_<label>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationInputs {
    pub name: String,
    pub content: String,
}

/// Outputs of `notification_<label>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationOutputs {
    /// Id of the notification string (a UUID).
    pub id: String,
}

resource_data!(kinds::NOTIFICATION => NotificationInputs, NotificationOutputs);

// ---------------------------------------------------------------------------------------------
// config
// ---------------------------------------------------------------------------------------------

/// Inputs of `config_singleton`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigInputs {
    /// The creator config repository; always [`CONFIG_REPOSITORY`].
    pub repository: String,
    /// `managed`, `exclusive` or `seed`.
    pub mode: ConfigMode,
    /// `immediate` or `gradualRollout`.
    pub strategy: ConfigStrategy,
    /// Config key to its JSON value.
    #[serde(default)]
    pub entries: BTreeMap<String, Value>,
}

/// Outputs of `config_singleton`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigOutputs {
    /// The config version the last publish produced.
    pub config_version: u64,
}

resource_data!(kinds::CONFIG => ConfigInputs, ConfigOutputs);

// ---------------------------------------------------------------------------------------------
// secret
// ---------------------------------------------------------------------------------------------

/// Inputs of `secret_<name>`. The secret's value is never part of the inputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretInputs {
    /// Secret name (its id on Roblox).
    pub name: String,
    /// Name of the environment variable the value is read from at apply time.
    pub env: String,
    /// Lowercase hex SHA-256 of the value; `null` while the environment variable is unset.
    /// Always written.
    #[serde(default)]
    pub value_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
}

empty_outputs!(
    /// Outputs of `secret_<name>` (none).
    SecretOutputs
);

resource_data!(kinds::SECRET => SecretInputs, SecretOutputs);
