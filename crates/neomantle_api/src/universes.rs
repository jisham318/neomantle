//! Experiences (universes): Open Cloud v2 read/update, activation, server restarts, and the
//! cookie-only legacy configuration and creation endpoints.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::auth::Route;
use crate::client::{to_json, RequestSpec, RobloxClient};
use crate::error::ApiResult;
use crate::ops;
use crate::serde_util::{self, api_enum};

/// The baseplate template Roblox (and Mantle) use for new experiences and places.
pub const BASEPLATE_TEMPLATE_PLACE_ID: u64 = 95206881;

/// A change to one optional field of a resource that is updated with a field mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Patch<T> {
    /// Leave the field alone (not named in the mask).
    #[default]
    Keep,
    /// Set the field to this value.
    Set(T),
    /// Remove / disable: the field is named in the mask with no value.
    Clear,
}

impl<T> Patch<T> {
    /// `Some(v)` → `Set(v)`, `None` → `Clear`.
    pub fn from_option(value: Option<T>) -> Self {
        match value {
            Some(v) => Patch::Set(v),
            None => Patch::Clear,
        }
    }

    /// True for [`Patch::Keep`].
    pub fn is_keep(&self) -> bool {
        matches!(self, Patch::Keep)
    }
}

/// A social link shown on the experience page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SocialLink {
    /// Link text.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub title: String,
    /// Link URL.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub uri: String,
}

/// The seven social link slots of a universe (one link per type).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SocialLinkType {
    /// `facebookSocialLink`
    Facebook,
    /// `twitterSocialLink`
    Twitter,
    /// `youtubeSocialLink`
    Youtube,
    /// `twitchSocialLink`
    Twitch,
    /// `discordSocialLink`
    Discord,
    /// `robloxGroupSocialLink`
    RobloxGroup,
    /// `guildedSocialLink`
    Guilded,
}

impl SocialLinkType {
    /// Every link type, in field-mask order.
    pub const ALL: [SocialLinkType; 7] = [
        SocialLinkType::Facebook,
        SocialLinkType::Twitter,
        SocialLinkType::Youtube,
        SocialLinkType::Twitch,
        SocialLinkType::Discord,
        SocialLinkType::RobloxGroup,
        SocialLinkType::Guilded,
    ];

    /// The `Universe` field holding this link.
    pub const fn field_name(&self) -> &'static str {
        match self {
            SocialLinkType::Facebook => "facebookSocialLink",
            SocialLinkType::Twitter => "twitterSocialLink",
            SocialLinkType::Youtube => "youtubeSocialLink",
            SocialLinkType::Twitch => "twitchSocialLink",
            SocialLinkType::Discord => "discordSocialLink",
            SocialLinkType::RobloxGroup => "robloxGroupSocialLink",
            SocialLinkType::Guilded => "guildedSocialLink",
        }
    }
}

/// Who owns a universe or an asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Creator {
    /// A user id.
    User(u64),
    /// A group id.
    Group(u64),
}

impl Creator {
    /// The scope target for API-key checks.
    pub fn scope_target(&self) -> crate::ScopeTarget {
        match self {
            Creator::User(id) => crate::ScopeTarget::User(*id),
            Creator::Group(id) => crate::ScopeTarget::Group(*id),
        }
    }
}

/// `Universe` as returned by `GET /cloud/v2/universes/{id}`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Universe {
    /// `universes/{id}`.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub path: String,
    /// RFC 3339 creation time.
    pub create_time: Option<String>,
    /// RFC 3339 update time.
    pub update_time: Option<String>,
    /// Name (read-only; mirrors the root place).
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub display_name: String,
    /// Description (read-only; mirrors the root place).
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub description: String,
    /// `users/{id}` when user-owned.
    pub user: Option<String>,
    /// `groups/{id}` when group-owned.
    pub group: Option<String>,
    /// `PUBLIC` | `PRIVATE` | `VISIBILITY_UNSPECIFIED`.
    pub visibility: Option<String>,
    /// Facebook link, absent when unset.
    pub facebook_social_link: Option<SocialLink>,
    /// Twitter / X link.
    pub twitter_social_link: Option<SocialLink>,
    /// YouTube link.
    pub youtube_social_link: Option<SocialLink>,
    /// Twitch link.
    pub twitch_social_link: Option<SocialLink>,
    /// Discord link.
    pub discord_social_link: Option<SocialLink>,
    /// Roblox group link.
    pub roblox_group_social_link: Option<SocialLink>,
    /// Guilded link.
    pub guilded_social_link: Option<SocialLink>,
    /// Whether voice chat is enabled.
    pub voice_chat_enabled: Option<bool>,
    /// Read-only age rating enum.
    pub age_rating: Option<String>,
    /// Private server price; absent = private servers disabled, 0 = free.
    pub private_server_price_robux: Option<i64>,
    /// Playable on desktop.
    pub desktop_enabled: Option<bool>,
    /// Playable on phones.
    pub mobile_enabled: Option<bool>,
    /// Playable on tablets.
    pub tablet_enabled: Option<bool>,
    /// Playable on consoles.
    pub console_enabled: Option<bool>,
    /// Playable in VR.
    pub vr_enabled: Option<bool>,
    /// `universes/{u}/places/{p}`.
    pub root_place: Option<String>,
}

impl Universe {
    /// The universe id parsed from `path`.
    pub fn id(&self) -> Option<u64> {
        serde_util::trailing_id(&self.path)
    }

    /// The root (start) place id parsed from `rootPlace`.
    pub fn root_place_id(&self) -> Option<u64> {
        self.root_place.as_deref().and_then(serde_util::trailing_id)
    }

    /// The owner parsed from `user` / `group`.
    pub fn owner(&self) -> Option<Creator> {
        if let Some(id) = self
            .group
            .as_deref()
            .filter(|g| !g.is_empty())
            .and_then(serde_util::trailing_id)
        {
            return Some(Creator::Group(id));
        }
        self.user
            .as_deref()
            .filter(|u| !u.is_empty())
            .and_then(serde_util::trailing_id)
            .map(Creator::User)
    }

    /// The link of one type, if set.
    pub fn social_link(&self, kind: SocialLinkType) -> Option<&SocialLink> {
        match kind {
            SocialLinkType::Facebook => self.facebook_social_link.as_ref(),
            SocialLinkType::Twitter => self.twitter_social_link.as_ref(),
            SocialLinkType::Youtube => self.youtube_social_link.as_ref(),
            SocialLinkType::Twitch => self.twitch_social_link.as_ref(),
            SocialLinkType::Discord => self.discord_social_link.as_ref(),
            SocialLinkType::RobloxGroup => self.roblox_group_social_link.as_ref(),
            SocialLinkType::Guilded => self.guilded_social_link.as_ref(),
        }
    }

    /// All links that are set (an empty `uri` counts as unset).
    pub fn social_links(&self) -> BTreeMap<SocialLinkType, SocialLink> {
        SocialLinkType::ALL
            .iter()
            .filter_map(|kind| {
                self.social_link(*kind)
                    .filter(|l| !l.uri.is_empty())
                    .map(|l| (*kind, l.clone()))
            })
            .collect()
    }
}

/// A partial update of a universe. Only fields that are set end up in the field mask.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UniverseUpdate {
    /// Playable on desktop.
    pub desktop_enabled: Option<bool>,
    /// Playable on phones.
    pub mobile_enabled: Option<bool>,
    /// Playable on tablets.
    pub tablet_enabled: Option<bool>,
    /// Playable on consoles.
    pub console_enabled: Option<bool>,
    /// Playable in VR.
    pub vr_enabled: Option<bool>,
    /// Voice chat.
    pub voice_chat_enabled: Option<bool>,
    /// Private servers: `Set(price)` enables them (0 = free), `Clear` disables them (the field
    /// is named in the mask and sent as `null`; Roblox then shuts down active private servers).
    pub private_server_price_robux: Patch<u32>,
    /// Social links: `Some(link)` sets the slot, `None` removes it (named in the mask, omitted
    /// from the body); types absent from the map are left alone.
    pub social_links: BTreeMap<SocialLinkType, Option<SocialLink>>,
}

impl UniverseUpdate {
    /// Makes `links` the complete set: listed types are set, every other type is removed.
    pub fn replace_social_links(&mut self, links: &BTreeMap<SocialLinkType, SocialLink>) {
        for kind in SocialLinkType::ALL {
            self.social_links.insert(kind, links.get(&kind).cloned());
        }
    }

    /// True when nothing would be changed.
    pub fn is_empty(&self) -> bool {
        self.field_mask().is_empty()
    }

    /// The `updateMask` field names, in a stable order.
    pub fn field_mask(&self) -> Vec<&'static str> {
        let mut mask = Vec::new();
        let flags = [
            ("desktopEnabled", self.desktop_enabled),
            ("mobileEnabled", self.mobile_enabled),
            ("tabletEnabled", self.tablet_enabled),
            ("consoleEnabled", self.console_enabled),
            ("vrEnabled", self.vr_enabled),
            ("voiceChatEnabled", self.voice_chat_enabled),
        ];
        for (name, value) in flags {
            if value.is_some() {
                mask.push(name);
            }
        }
        if !self.private_server_price_robux.is_keep() {
            mask.push("privateServerPriceRobux");
        }
        for kind in SocialLinkType::ALL {
            if self.social_links.contains_key(&kind) {
                mask.push(kind.field_name());
            }
        }
        mask
    }

    /// The JSON body: values for fields being set, `null` for a disabled private server
    /// price, nothing for removed social links.
    pub fn body(&self) -> Value {
        let mut body = Map::new();
        let flags = [
            ("desktopEnabled", self.desktop_enabled),
            ("mobileEnabled", self.mobile_enabled),
            ("tabletEnabled", self.tablet_enabled),
            ("consoleEnabled", self.console_enabled),
            ("vrEnabled", self.vr_enabled),
            ("voiceChatEnabled", self.voice_chat_enabled),
        ];
        for (name, value) in flags {
            if let Some(v) = value {
                body.insert(name.to_owned(), Value::Bool(v));
            }
        }
        match self.private_server_price_robux {
            Patch::Keep => {}
            Patch::Set(price) => {
                body.insert("privateServerPriceRobux".to_owned(), json!(price));
            }
            Patch::Clear => {
                body.insert("privateServerPriceRobux".to_owned(), Value::Null);
            }
        }
        for kind in SocialLinkType::ALL {
            if let Some(Some(link)) = self.social_links.get(&kind) {
                body.insert(
                    kind.field_name().to_owned(),
                    json!({ "title": link.title, "uri": link.uri }),
                );
            }
        }
        Value::Object(body)
    }
}

/// Public universe details from `GET develop.roblox.com/v1/universes/{id}`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DevelopUniverse {
    /// Universe id.
    #[serde(deserialize_with = "serde_util::u64_or_zero")]
    pub id: u64,
    /// Name.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub name: String,
    /// Description.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub description: String,
    /// Archived flag.
    pub is_archived: bool,
    /// Root place id.
    #[serde(deserialize_with = "serde_util::opt_u64")]
    pub root_place_id: Option<u64>,
    /// Whether the experience is active (public).
    pub is_active: bool,
    /// `Public` | `Private` | `FriendsOnly`.
    pub privacy_type: Option<String>,
    /// `User` | `Group`.
    pub creator_type: Option<String>,
    /// Owner user or group id.
    #[serde(deserialize_with = "serde_util::opt_u64")]
    pub creator_target_id: Option<u64>,
    /// Owner name.
    pub creator_name: Option<String>,
    /// Creation time.
    pub created: Option<String>,
    /// Update time.
    pub updated: Option<String>,
    /// Audience enum values.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub audiences: Vec<Value>,
}

impl DevelopUniverse {
    /// The owner, from `creatorType` + `creatorTargetId`.
    pub fn owner(&self) -> Option<Creator> {
        let id = self.creator_target_id?;
        match self.creator_type.as_deref() {
            Some(t) if t.eq_ignore_ascii_case("group") => Some(Creator::Group(id)),
            Some(t) if t.eq_ignore_ascii_case("user") => Some(Creator::User(id)),
            _ => None,
        }
    }
}

/// Body of `POST /cloud/v2/universes/{id}:restartServers`. `Default` restarts servers running
/// older versions immediately.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestartServersRequest {
    /// Places to restart; all active places when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place_ids: Option<Vec<u64>>,
    /// Restart servers on the current version as well as older ones.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub close_all_versions: Option<bool>,
    /// Stop matchmaking into old servers and let them drain instead of shutting them down.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bleed_off_servers: Option<bool>,
    /// Drain window in minutes (1–60), used with `bleed_off_servers`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bleed_off_duration_minutes: Option<u32>,
}

api_enum! {
    /// Legacy experience genre.
    pub enum Genre {
        All = ("All", 0), Tutorial = ("Tutorial", 1), Scary = ("Scary", 2),
        TownAndCity = ("TownAndCity", 3), War = ("War", 4), Funny = ("Funny", 5),
        Fantasy = ("Fantasy", 6), Adventure = ("Adventure", 7), SciFi = ("SciFi", 8),
        Pirate = ("Pirate", 9), Fps = ("FPS", 10), Rpg = ("RPG", 11), Sports = ("Sports", 12),
        Ninja = ("Ninja", 13), WildWest = ("WildWest", 14),
    }
}

api_enum! {
    /// Legacy playable device.
    pub enum PlayableDevice {
        Computer = ("Computer", 1), Phone = ("Phone", 2), Tablet = ("Tablet", 3),
        Console = ("Console", 4), Vr = ("VR", 5), Tv = ("TV", 6),
    }
}

api_enum! {
    /// Avatar type forced by the experience.
    pub enum AvatarType {
        MorphToR6 = ("MorphToR6", 1), PlayerChoice = ("PlayerChoice", 2),
        MorphToR15 = ("MorphToR15", 3),
    }
}

api_enum! {
    /// Avatar animation setting.
    pub enum AvatarAnimationType {
        Standard = ("Standard", 1), PlayerChoice = ("PlayerChoice", 2),
    }
}

api_enum! {
    /// Avatar collision setting.
    pub enum AvatarCollisionType {
        InnerBox = ("InnerBox", 1), OuterBox = ("OuterBox", 2),
    }
}

api_enum! {
    /// Avatar joint positioning setting.
    pub enum AvatarJointPositioningType {
        Standard = ("Standard", 1), ArtistIntent = ("ArtistIntent", 2),
    }
}

/// Avatar scale limits. Roblox returns (and Mantle sends) these as strings, so they are
/// serialized as strings and read from either strings or numbers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AvatarScales {
    /// Height scale.
    #[serde(
        deserialize_with = "serde_util::opt_f64",
        serialize_with = "serde_util::opt_f64_as_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub height: Option<f64>,
    /// Width scale.
    #[serde(
        deserialize_with = "serde_util::opt_f64",
        serialize_with = "serde_util::opt_f64_as_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub width: Option<f64>,
    /// Head scale.
    #[serde(
        deserialize_with = "serde_util::opt_f64",
        serialize_with = "serde_util::opt_f64_as_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub head: Option<f64>,
    /// Depth scale (not sent by Mantle).
    #[serde(
        deserialize_with = "serde_util::opt_f64",
        serialize_with = "serde_util::opt_f64_as_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub depth: Option<f64>,
    /// Proportion scale.
    #[serde(
        deserialize_with = "serde_util::opt_f64",
        serialize_with = "serde_util::opt_f64_as_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub proportion: Option<f64>,
    /// Body type scale.
    #[serde(
        deserialize_with = "serde_util::opt_f64",
        serialize_with = "serde_util::opt_f64_as_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub body_type: Option<f64>,
}

/// One avatar asset override (`assetTypeID` is the Roblox asset type id, e.g. 18 = Face).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AvatarAssetOverride {
    /// Asset type id of the slot.
    #[serde(rename = "assetTypeID")]
    pub asset_type_id: u32,
    /// True = players keep their own asset.
    #[serde(rename = "isPlayerChoice")]
    pub is_player_choice: bool,
    /// The forced asset when `is_player_choice` is false.
    #[serde(
        rename = "assetID",
        deserialize_with = "serde_util::opt_u64",
        skip_serializing_if = "Option::is_none"
    )]
    pub asset_id: Option<u64>,
}

/// Roblox asset type ids of the avatar slots that
/// [`UniverseConfiguration::universe_avatar_asset_overrides`] can override.
pub mod avatar_asset_type {
    /// T-shirt.
    pub const T_SHIRT: u32 = 2;
    /// Shirt.
    pub const SHIRT: u32 = 11;
    /// Pants.
    pub const PANTS: u32 = 12;
    /// Head.
    pub const HEAD: u32 = 17;
    /// Face.
    pub const FACE: u32 = 18;
    /// Torso.
    pub const TORSO: u32 = 27;
    /// Right arm.
    pub const RIGHT_ARM: u32 = 28;
    /// Left arm.
    pub const LEFT_ARM: u32 = 29;
    /// Left leg.
    pub const LEFT_LEG: u32 = 30;
    /// Right leg.
    pub const RIGHT_LEG: u32 = 31;
}

/// Third-party permissions (PascalCase keys on the wire).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct UniversePermissions {
    /// Allow teleports to other experiences.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_third_party_teleport_allowed: Option<bool>,
    /// Allow third-party assets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_third_party_asset_allowed: Option<bool>,
    /// Allow third-party sales.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_third_party_purchase_allowed: Option<bool>,
    /// Allow client-initiated teleports.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_client_teleport_allowed: Option<bool>,
}

/// Legacy universe configuration (`develop.roblox.com/v{1,2}/universes/{id}/configuration`).
///
/// Used for both reading and patching. Every field is optional and `None` fields are not
/// serialized, so a patch only touches what is set (DESIGN §1.3).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UniverseConfiguration {
    /// Universe id (responses only).
    #[serde(
        deserialize_with = "serde_util::opt_u64",
        skip_serializing_if = "Option::is_none"
    )]
    pub id: Option<u64>,
    /// Name (prefer the root place's `displayName` through Open Cloud).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Genre.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genre: Option<Genre>,
    /// Playable devices (prefer Open Cloud `*Enabled`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playable_devices: Option<Vec<PlayableDevice>>,
    /// Avatar type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub universe_avatar_type: Option<AvatarType>,
    /// Avatar animation type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub universe_animation_type: Option<AvatarAnimationType>,
    /// Avatar collision type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub universe_collision_type: Option<AvatarCollisionType>,
    /// Avatar joint positioning type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub universe_joint_positioning_type: Option<AvatarJointPositioningType>,
    /// Minimum avatar scales.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub universe_avatar_min_scales: Option<AvatarScales>,
    /// Maximum avatar scales.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub universe_avatar_max_scales: Option<AvatarScales>,
    /// Avatar asset overrides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub universe_avatar_asset_overrides: Option<Vec<AvatarAssetOverride>>,
    /// Private servers enabled (prefer Open Cloud `privateServerPriceRobux`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_private_servers: Option<bool>,
    /// Private server price.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub private_server_price: Option<u64>,
    /// Paid access enabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_for_sale: Option<bool>,
    /// Paid access price in Robux.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price: Option<u64>,
    /// Studio access to API services.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub studio_access_to_apis_allowed: Option<bool>,
    /// Third-party permissions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions: Option<UniversePermissions>,
    /// Friends only (user-owned) / group members only (group-owned).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_friends_only: Option<bool>,
    /// Archived.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_archived: Option<bool>,
}

/// `GET develop.roblox.com/v1/universes/{id}/configuration/vip-servers`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VipServersConfiguration {
    /// Whether private servers are enabled.
    pub is_enabled: bool,
    /// Price in Robux.
    pub price: Option<i64>,
    /// Active private servers.
    pub active_servers_count: Option<i64>,
    /// Active subscriptions.
    pub active_subscriptions_count: Option<i64>,
}

/// Result of creating an experience.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CreatedUniverse {
    /// The new universe id.
    #[serde(deserialize_with = "serde_util::u64_or_zero")]
    pub universe_id: u64,
    /// Its root (start) place id.
    #[serde(deserialize_with = "serde_util::u64_or_zero")]
    pub root_place_id: u64,
}

impl RobloxClient {
    /// Reads an experience.
    ///
    /// `GET {apis}/cloud/v2/universes/{universeId}` — API key; no scope listed by Roblox.
    pub async fn get_universe(&self, universe_id: u64) -> ApiResult<Universe> {
        let url = format!("{}/cloud/v2/universes/{universe_id}", self.hosts().apis);
        self.execute(&ops::get_universe(universe_id), |_| {
            RequestSpec::get(url.clone())
        })
        .await?
        .json()
    }

    /// Updates the fields of an experience that Open Cloud covers: playable devices, private
    /// servers, voice chat, social links. An empty update just reads the experience.
    ///
    /// `PATCH {apis}/cloud/v2/universes/{universeId}?updateMask=…` — scope `universe:write`.
    pub async fn update_universe(
        &self,
        universe_id: u64,
        update: &UniverseUpdate,
    ) -> ApiResult<Universe> {
        let mask = update.field_mask();
        if mask.is_empty() {
            return self.get_universe(universe_id).await;
        }
        let url = format!("{}/cloud/v2/universes/{universe_id}", self.hosts().apis);
        let mask = mask.join(",");
        let body = update.body();
        self.execute(&ops::update_universe(universe_id), |_| {
            RequestSpec::patch(url.clone())
                .query("updateMask", &mask)
                .json(body.clone())
        })
        .await?
        .json_or_default()
    }

    /// Reads the public details of an experience (active flag, owner, root place).
    ///
    /// `GET {develop}/v1/universes/{universeId}` — public, no credentials.
    pub async fn get_universe_public(&self, universe_id: u64) -> ApiResult<DevelopUniverse> {
        let url = format!("{}/v1/universes/{universe_id}", self.hosts().develop);
        self.execute(&ops::GET_UNIVERSE_PUBLIC, |_| RequestSpec::get(url.clone()))
            .await?
            .json()
    }

    /// Makes an experience public (`active = true`) or private.
    ///
    /// API key: `POST {apis}/legacy-develop/v1/universes/{universeId}/activate|deactivate` —
    /// scope `legacy-universe:manage`.
    /// Cookie: `POST {develop}/v1/universes/{universeId}/activate|deactivate`.
    pub async fn set_universe_active(&self, universe_id: u64, active: bool) -> ApiResult<()> {
        let verb = if active { "activate" } else { "deactivate" };
        let hosts = self.hosts();
        self.execute(&ops::set_universe_active(universe_id), |route| {
            RequestSpec::post(match route {
                Route::Cookie => format!("{}/v1/universes/{universe_id}/{verb}", hosts.develop),
                _ => format!(
                    "{}/legacy-develop/v1/universes/{universe_id}/{verb}",
                    hosts.apis
                ),
            })
        })
        .await?;
        Ok(())
    }

    /// Restarts the experience's servers. Never repeated after the request was sent (a second
    /// restart would shut down the servers that just came up), except on 429.
    ///
    /// `POST {apis}/cloud/v2/universes/{universeId}:restartServers` — scope `universe:write`.
    pub async fn restart_servers(
        &self,
        universe_id: u64,
        request: &RestartServersRequest,
    ) -> ApiResult<()> {
        let url = format!(
            "{}/cloud/v2/universes/{universe_id}:restartServers",
            self.hosts().apis
        );
        let body = to_json(request)?;
        self.execute(&ops::restart_servers(universe_id), |_| {
            RequestSpec::post(url.clone())
                .json(body.clone())
                .non_idempotent()
        })
        .await?;
        Ok(())
    }

    /// Reads the legacy configuration (genre, avatar settings, paid access, …).
    ///
    /// `GET {develop}/v1/universes/{universeId}/configuration` — cookie only.
    pub async fn get_universe_configuration(
        &self,
        universe_id: u64,
    ) -> ApiResult<UniverseConfiguration> {
        let url = format!(
            "{}/v1/universes/{universe_id}/configuration",
            self.hosts().develop
        );
        self.execute(&ops::GET_UNIVERSE_CONFIGURATION, |_| {
            RequestSpec::get(url.clone())
        })
        .await?
        .json()
    }

    /// Patches the legacy configuration; only the fields set in `patch` are sent.
    ///
    /// `PATCH {develop}/v2/universes/{universeId}/configuration` — cookie only.
    pub async fn update_universe_configuration(
        &self,
        universe_id: u64,
        patch: &UniverseConfiguration,
    ) -> ApiResult<UniverseConfiguration> {
        let url = format!(
            "{}/v2/universes/{universe_id}/configuration",
            self.hosts().develop
        );
        let body = to_json(patch)?;
        self.execute(&ops::UPDATE_UNIVERSE_CONFIGURATION, |_| {
            RequestSpec::patch(url.clone()).json(body.clone())
        })
        .await?
        .json_or_default()
    }

    /// Reads the legacy private (VIP) server configuration.
    ///
    /// `GET {develop}/v1/universes/{universeId}/configuration/vip-servers` — cookie only.
    pub async fn get_vip_servers_configuration(
        &self,
        universe_id: u64,
    ) -> ApiResult<VipServersConfiguration> {
        let url = format!(
            "{}/v1/universes/{universe_id}/configuration/vip-servers",
            self.hosts().develop
        );
        self.execute(&ops::GET_VIP_SERVERS, |_| RequestSpec::get(url.clone()))
            .await?
            .json()
    }

    /// Creates an experience from the baseplate template, owned by `group_id` or by the
    /// cookie's user. Never retried after the request was sent.
    ///
    /// `POST {apis}/universes/v1/universes/create[?groupId=]` — cookie only.
    pub async fn create_universe(&self, group_id: Option<u64>) -> ApiResult<CreatedUniverse> {
        let url = format!("{}/universes/v1/universes/create", self.hosts().apis);
        self.execute(&ops::CREATE_UNIVERSE, |_| {
            RequestSpec::post(url.clone())
                .query_opt("groupId", group_id)
                .json(json!({ "templatePlaceId": BASEPLATE_TEMPLATE_PLACE_ID }))
                .non_idempotent()
        })
        .await?
        .json()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn mask_and_body_for_devices_and_voice() {
        let update = UniverseUpdate {
            desktop_enabled: Some(true),
            vr_enabled: Some(false),
            voice_chat_enabled: Some(true),
            ..UniverseUpdate::default()
        };
        assert_eq!(
            update.field_mask(),
            vec!["desktopEnabled", "vrEnabled", "voiceChatEnabled"]
        );
        assert_eq!(
            update.body(),
            json!({"desktopEnabled": true, "vrEnabled": false, "voiceChatEnabled": true})
        );
        assert!(!update.is_empty());
        assert!(UniverseUpdate::default().is_empty());
    }

    #[test]
    fn private_servers_set_free_and_disable() {
        let mut update = UniverseUpdate {
            private_server_price_robux: Patch::Set(250),
            ..UniverseUpdate::default()
        };
        assert_eq!(update.field_mask(), vec!["privateServerPriceRobux"]);
        assert_eq!(update.body(), json!({"privateServerPriceRobux": 250}));

        update.private_server_price_robux = Patch::Set(0);
        assert_eq!(update.body(), json!({"privateServerPriceRobux": 0}));

        // Disabling = in the mask, null in the body.
        update.private_server_price_robux = Patch::Clear;
        assert_eq!(update.field_mask(), vec!["privateServerPriceRobux"]);
        assert_eq!(update.body(), json!({"privateServerPriceRobux": null}));
    }

    #[test]
    fn social_links_set_and_remove() {
        let mut update = UniverseUpdate::default();
        update.social_links.insert(
            SocialLinkType::Discord,
            Some(SocialLink {
                title: "Discord".to_owned(),
                uri: "https://discord.gg/x".to_owned(),
            }),
        );
        update.social_links.insert(SocialLinkType::Twitter, None);
        // Mask order follows SocialLinkType::ALL, not insertion order.
        assert_eq!(
            update.field_mask(),
            vec!["twitterSocialLink", "discordSocialLink"]
        );
        // The removed link is in the mask but not in the body.
        assert_eq!(
            update.body(),
            json!({"discordSocialLink": {"title": "Discord", "uri": "https://discord.gg/x"}})
        );
    }

    #[test]
    fn replace_social_links_names_all_seven() {
        let mut links = BTreeMap::new();
        links.insert(
            SocialLinkType::Youtube,
            SocialLink {
                title: "YT".to_owned(),
                uri: "https://youtube.com/c".to_owned(),
            },
        );
        let mut update = UniverseUpdate::default();
        update.replace_social_links(&links);
        assert_eq!(
            update.field_mask(),
            vec![
                "facebookSocialLink",
                "twitterSocialLink",
                "youtubeSocialLink",
                "twitchSocialLink",
                "discordSocialLink",
                "robloxGroupSocialLink",
                "guildedSocialLink"
            ]
        );
        assert_eq!(
            update.body(),
            json!({"youtubeSocialLink": {"title": "YT", "uri": "https://youtube.com/c"}})
        );
    }

    #[test]
    fn universe_parses_live_shape() {
        let u: Universe = serde_json::from_str(
            r#"{"path":"universes/1","createTime":"2024-01-01T00:00:00Z","updateTime":"x",
                "displayName":"Game","description":"d","group":"groups/7000001",
                "visibility":"PRIVATE","voiceChatEnabled":true,"ageRating":"AGE_RATING_UNSPECIFIED",
                "desktopEnabled":true,"mobileEnabled":true,"tabletEnabled":true,"consoleEnabled":true,
                "vrEnabled":false,"rootPlace":"universes/1/places/2","templateRootPlace":""}"#,
        )
        .expect("universe");
        assert_eq!(u.id(), Some(1));
        assert_eq!(u.root_place_id(), Some(2));
        assert_eq!(u.owner(), Some(Creator::Group(7000001)));
        assert_eq!(u.private_server_price_robux, None);
        assert!(u.social_links().is_empty());

        let u: Universe = serde_json::from_str(
            r#"{"path":"universes/5","user":"users/77","privateServerPriceRobux":0,
                "discordSocialLink":{"title":"D","uri":"https://discord.gg/a"}}"#,
        )
        .expect("universe");
        assert_eq!(u.owner(), Some(Creator::User(77)));
        assert_eq!(u.private_server_price_robux, Some(0));
        assert_eq!(u.social_links().len(), 1);
    }

    #[test]
    fn legacy_configuration_only_serializes_what_is_set() {
        let patch = UniverseConfiguration {
            genre: Some(Genre::Fps),
            playable_devices: Some(vec![PlayableDevice::Computer, PlayableDevice::Vr]),
            universe_avatar_type: Some(AvatarType::MorphToR15),
            universe_avatar_min_scales: Some(AvatarScales {
                height: Some(0.9),
                width: Some(1.0),
                ..AvatarScales::default()
            }),
            universe_avatar_asset_overrides: Some(vec![AvatarAssetOverride {
                asset_type_id: 18,
                is_player_choice: false,
                asset_id: Some(5),
            }]),
            permissions: Some(UniversePermissions {
                is_third_party_teleport_allowed: Some(true),
                ..UniversePermissions::default()
            }),
            is_for_sale: Some(true),
            price: Some(25),
            ..UniverseConfiguration::default()
        };
        assert_eq!(
            serde_json::to_value(&patch).expect("json"),
            json!({
                "genre": "FPS",
                "playableDevices": ["Computer", "VR"],
                "universeAvatarType": "MorphToR15",
                "universeAvatarMinScales": {"height": "0.9", "width": "1"},
                "universeAvatarAssetOverrides": [{"assetTypeID": 18, "isPlayerChoice": false, "assetID": 5}],
                "permissions": {"IsThirdPartyTeleportAllowed": true},
                "isForSale": true,
                "price": 25
            })
        );
        assert_eq!(
            serde_json::to_value(UniverseConfiguration::default()).expect("json"),
            json!({})
        );
    }

    #[test]
    fn legacy_configuration_reads_names_numbers_and_unknowns() {
        let c: UniverseConfiguration = serde_json::from_str(
            r#"{"id":1,"genre":"RPG","playableDevices":[1,"Phone"],"universeAvatarType":3,
                "universeAnimationType":"PlayerChoice","universeCollisionType":"OuterBox",
                "universeJointPositioningType":"Hologram",
                "universeAvatarMinScales":{"height":"0.90","width":0.7,"bodyType":"0"},
                "universeAvatarAssetOverrides":[{"assetTypeID":18,"isPlayerChoice":true,"assetID":null}],
                "permissions":{"IsThirdPartyPurchaseAllowed":false},
                "price":null,"isForSaleInFiat":false}"#,
        )
        .expect("configuration");
        assert_eq!(c.genre, Some(Genre::Rpg));
        assert_eq!(
            c.playable_devices,
            Some(vec![PlayableDevice::Computer, PlayableDevice::Phone])
        );
        assert_eq!(c.universe_avatar_type, Some(AvatarType::MorphToR15));
        assert_eq!(
            c.universe_joint_positioning_type,
            Some(AvatarJointPositioningType::Unknown)
        );
        let scales = c.universe_avatar_min_scales.expect("scales");
        assert_eq!(scales.height, Some(0.9));
        assert_eq!(scales.width, Some(0.7));
        assert_eq!(scales.body_type, Some(0.0));
        assert_eq!(c.price, None);
    }
}
