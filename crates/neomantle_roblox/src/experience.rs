//! `experience`, `experienceActivation`, `experienceSettings` and `experienceLegacySettings`.

use std::collections::BTreeMap;

use neomantle_api::universes::{
    self as api, avatar_asset_type, AvatarAssetOverride, AvatarScales, DevelopUniverse,
    UniverseConfiguration, UniversePermissions, UniverseUpdate,
};
use neomantle_api::{ops, ApiError, Creator, Patch};
use neomantle_config::types::{
    AvatarAnimationType, AvatarAssetOverrides, AvatarCollisionType, AvatarScaleConstraints,
    AvatarType, ExperienceActivationInputs, ExperienceInputs, ExperienceLegacySettingsInputs,
    ExperienceOutputs, ExperienceSettingsInputs, Genre, PriceSetting, ScaleConstraint, SocialLink,
    SocialLinkType,
};
use neomantle_config::ResourceData;
use neomantle_core::{
    kinds, DeleteOutcome, DependencyOutputs, ImportHints, ProviderError, ProviderResult,
    RemoteResource, ResourceSpec, ResourceState,
};
use serde_json::{json, Value};

use crate::support::{
    api_error, applied_inputs, changed, dependency_moved, parse, project, project_deep,
    universe_of, ApiResultExt,
};
use crate::RobloxProvider;

// ------------------------------------------------------------------------------- experience

pub(crate) async fn create_experience(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
) -> ProviderResult<Value> {
    let inputs: ExperienceInputs = parse(&spec.id, &spec.inputs)?;
    let created = provider
        .client
        .create_universe(inputs.group_id)
        .await
        .op(&spec.id, "creating the experience")?;
    if created.universe_id == 0 || created.root_place_id == 0 {
        return Err(ProviderError::Other(anyhow::anyhow!(
            "{}: Roblox created the experience but did not report its universe id and start \
             place id",
            spec.id
        )));
    }
    log::info!(
        "{}: created experience {} (start place {}){}",
        spec.id,
        created.universe_id,
        created.root_place_id,
        match inputs.group_id {
            Some(group_id) => format!(" owned by group {group_id}"),
            None => String::new(),
        }
    );
    Ok(ExperienceOutputs {
        universe_id: created.universe_id,
        start_place_id: created.root_place_id,
    }
    .to_value())
}

/// The owner (when Roblox reports one) and the start place of an experience. Uses Open Cloud
/// when an API key can read it and the public endpoint otherwise.
async fn read_experience(
    provider: &RobloxProvider,
    id: &str,
    universe_id: u64,
) -> ProviderResult<(Option<Creator>, u64)> {
    let client = &provider.client;
    let mut found: Option<(Option<Creator>, Option<u64>)> = None;
    if provider.available(&ops::get_universe(universe_id)).await {
        match client.get_universe(universe_id).await {
            Ok(universe) => found = Some((universe.owner(), universe.root_place_id())),
            Err(error) if error.is_auth() => {
                log::debug!("{id}: the API key cannot read experience {universe_id}; using the public endpoint");
            }
            Err(error) => return Err(api_error(id, "reading the experience", error)),
        }
    }
    let (owner, root_place) = match found {
        Some(found) => found,
        None => {
            let universe = client
                .get_universe_public(universe_id)
                .await
                .op(id, "reading the experience")?;
            (universe.owner(), universe.root_place_id)
        }
    };
    let root_place = root_place.filter(|place| *place != 0).ok_or_else(|| {
        ProviderError::Other(anyhow::anyhow!(
            "{id}: experience {universe_id} has no start place"
        ))
    })?;
    Ok((owner, root_place))
}

pub(crate) async fn discover_experience(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    hints: &ImportHints,
) -> ProviderResult<Option<RemoteResource>> {
    let inputs: ExperienceInputs = parse(&spec.id, &spec.inputs)?;
    let universe_id = hints.experience_id;
    if universe_id == 0 {
        return Err(ProviderError::InvalidInputs(format!(
            "{}: importing needs the id of the experience (--experience-id)",
            spec.id
        )));
    }
    let (owner, start_place_id) = read_experience(provider, &spec.id, universe_id).await?;
    // Adopting an experience under the wrong owner would make the next deploy replace it with a
    // brand-new one, so a mismatch is an error rather than a difference.
    let group_id = match (owner, inputs.group_id) {
        (Some(Creator::Group(actual)), Some(wanted)) if actual == wanted => Some(actual),
        (Some(Creator::Group(actual)), Some(wanted)) => {
            return Err(ProviderError::InvalidInputs(format!(
                "{}: experience {universe_id} is owned by group {actual}, but the config says \
                 `owner: {{ group: {wanted} }}`; set `owner: {{ group: {actual} }}`",
                spec.id
            )))
        }
        (Some(Creator::Group(actual)), None) => {
            return Err(ProviderError::InvalidInputs(format!(
                "{}: experience {universe_id} is owned by group {actual}, but the config says \
                 `owner: personal`; set `owner: {{ group: {actual} }}`",
                spec.id
            )))
        }
        (Some(Creator::User(user)), Some(wanted)) => {
            return Err(ProviderError::InvalidInputs(format!(
                "{}: experience {universe_id} is owned by user {user}, but the config says \
                 `owner: {{ group: {wanted} }}`; set `owner: personal`",
                spec.id
            )))
        }
        (Some(Creator::User(_)), None) => None,
        (None, declared) => {
            log::warn!(
                "{}: Roblox did not report the owner of experience {universe_id}; assuming it \
                 matches the config",
                spec.id
            );
            declared
        }
    };
    log::info!(
        "{}: found experience {universe_id} (start place {start_place_id})",
        spec.id
    );
    Ok(Some(RemoteResource {
        inputs: ExperienceInputs { group_id }.to_value(),
        outputs: ExperienceOutputs {
            universe_id,
            start_place_id,
        }
        .to_value(),
    }))
}

pub(crate) async fn read_experience_state(
    provider: &RobloxProvider,
    state: &ResourceState,
) -> ProviderResult<Option<RemoteResource>> {
    let outputs: ExperienceOutputs = parse(&state.id, &state.outputs)?;
    let (owner, start_place_id) = read_experience(provider, &state.id, outputs.universe_id).await?;
    let inputs = match owner {
        Some(Creator::Group(group_id)) => ExperienceInputs {
            group_id: Some(group_id),
        }
        .to_value(),
        Some(Creator::User(_)) => ExperienceInputs { group_id: None }.to_value(),
        None => state.inputs.clone(),
    };
    Ok(Some(RemoteResource {
        inputs,
        outputs: ExperienceOutputs {
            universe_id: outputs.universe_id,
            start_place_id,
        }
        .to_value(),
    }))
}

/// Roblox cannot delete an experience, so the most a delete can do is take it offline: it is
/// deactivated when a credential allows that and left as it is otherwise (DESIGN §6.1). This is
/// best effort, which is why deleting an experience has no auth requirement.
pub(crate) async fn delete_experience(
    provider: &RobloxProvider,
    prev: &ResourceState,
) -> ProviderResult<DeleteOutcome> {
    let id = prev.id.as_str();
    let universe_id =
        match ExperienceOutputs::from_value(&prev.outputs) {
            Ok(outputs) if outputs.universe_id != 0 => outputs.universe_id,
            // Nothing says which experience this was, so there is nothing to deactivate.
            _ => return Ok(DeleteOutcome::Forgotten(
                "left as it is: the state does not record which experience this was, and Roblox \
                 cannot delete experiences"
                    .to_owned(),
            )),
        };
    match provider
        .client
        .set_universe_active(universe_id, false)
        .await
    {
        Ok(()) => {
            log::info!("{id}: deactivated experience {universe_id}");
            Ok(DeleteOutcome::Retired(
                "deactivated; Roblox cannot delete experiences".to_owned(),
            ))
        }
        Err(ApiError::MissingAuth { .. }) => {
            log::info!(
                "{id}: no available credential can deactivate experience {universe_id}; it is \
                 left as it is"
            );
            Ok(DeleteOutcome::Forgotten(format!(
                "left as it is: Roblox cannot delete experiences, and no available credential \
                 can deactivate experience {universe_id} (that takes an API key with scope {} or \
                 a .ROBLOSECURITY cookie)",
                ops::set_universe_active(universe_id).scopes.join(", ")
            )))
        }
        Err(error) => Err(api_error(id, "deactivating the experience", error)),
    }
}

// --------------------------------------------------------------------- experienceActivation

/// Who can play an experience, as far as the public endpoint tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Privacy {
    Public,
    FriendsOnly,
    Private,
    /// A value this version does not know (or none at all).
    Unknown,
}

impl Privacy {
    /// Parses `privacyType` (`Public`, `FriendsOnly`, `Private`), ignoring case and separators.
    fn of(universe: &DevelopUniverse) -> Privacy {
        let normalized: String = universe
            .privacy_type
            .as_deref()
            .unwrap_or_default()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        match normalized.as_str() {
            "public" => Privacy::Public,
            "friendsonly" | "friends" => Privacy::FriendsOnly,
            "private" => Privacy::Private,
            _ => Privacy::Unknown,
        }
    }

    /// `Some(true)` friends-only, `Some(false)` public, `None` when it cannot be told.
    fn friends_only(self) -> Option<bool> {
        match self {
            Privacy::Public => Some(false),
            Privacy::FriendsOnly => Some(true),
            Privacy::Private | Privacy::Unknown => None,
        }
    }
}

/// The reason reported when friends-only playability needs a cookie.
pub(crate) const FRIENDS_ONLY_REASON: &str =
    "switching an experience between public and friends-only has no Open Cloud API (it is the \
     `isFriendsOnly` setting of the legacy experience configuration)";

async fn set_friends_only(
    provider: &RobloxProvider,
    id: &str,
    universe_id: u64,
    friends_only: bool,
) -> ProviderResult<()> {
    if !provider
        .available(&ops::UPDATE_UNIVERSE_CONFIGURATION)
        .await
    {
        return Err(ProviderError::MissingAuth(format!(
            "{id}: the experience has to be made {}, but {FRIENDS_ONLY_REASON}; it needs a \
             .ROBLOSECURITY cookie (set the ROBLOSECURITY environment variable or log in to \
             Roblox Studio)",
            if friends_only {
                "friends-only"
            } else {
                "public"
            }
        )));
    }
    let patch = UniverseConfiguration {
        is_friends_only: Some(friends_only),
        ..UniverseConfiguration::default()
    };
    provider
        .client
        .update_universe_configuration(universe_id, &patch)
        .await
        .op(id, "updating the friends-only setting")?;
    log::info!("{id}: set experience {universe_id} to friendsOnly={friends_only}");
    Ok(())
}

async fn set_active(
    provider: &RobloxProvider,
    id: &str,
    universe_id: u64,
    active: bool,
) -> ProviderResult<()> {
    provider
        .client
        .set_universe_active(universe_id, active)
        .await
        .op(
            id,
            if active {
                "activating the experience"
            } else {
                "deactivating the experience"
            },
        )?;
    log::info!(
        "{id}: {} experience {universe_id}",
        if active { "activated" } else { "deactivated" }
    );
    Ok(())
}

pub(crate) async fn apply_activation(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: ExperienceActivationInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let client = &provider.client;

    if !inputs.is_active {
        set_active(provider, id, universe_id, false).await?;
        return Ok(json!({}));
    }
    match inputs.friends_only {
        None => set_active(provider, id, universe_id, true).await?,
        // Restrict first, then go live: the experience is never public in between.
        Some(true) => {
            let remote = client
                .get_universe_public(universe_id)
                .await
                .op(id, "reading the experience's privacy")?;
            if Privacy::of(&remote) != Privacy::FriendsOnly {
                set_friends_only(provider, id, universe_id, true).await?;
            }
            set_active(provider, id, universe_id, true).await?;
        }
        Some(false) => {
            // Read before changing anything: opening up a live friends-only experience takes
            // the cookie-only setting, and without a cookie that has to fail here, not after
            // the experience was activated.
            let before = client
                .get_universe_public(universe_id)
                .await
                .op(id, "reading the experience's privacy")?;
            match Privacy::of(&before) {
                Privacy::Public => set_active(provider, id, universe_id, true).await?,
                Privacy::FriendsOnly => {
                    // Fails without a cookie, with nothing changed yet.
                    set_friends_only(provider, id, universe_id, false).await?;
                    set_active(provider, id, universe_id, true).await?;
                }
                // An inactive experience does not say whether it is friends-only (and neither
                // does a privacy value this version does not know): go live, then look again.
                // This order never needs a cookie when the experience turns out to be public.
                Privacy::Private | Privacy::Unknown => {
                    set_active(provider, id, universe_id, true).await?;
                    open_up_after_activation(provider, id, universe_id).await?;
                }
            }
        }
    }
    Ok(json!({}))
}

/// The second half of `{isActive: true, friendsOnly: false}` for an experience whose privacy
/// could not be read before it was activated.
async fn open_up_after_activation(
    provider: &RobloxProvider,
    id: &str,
    universe_id: u64,
) -> ProviderResult<()> {
    let remote = provider
        .client
        .get_universe_public(universe_id)
        .await
        .op(id, "reading the experience's privacy")?;
    match Privacy::of(&remote) {
        Privacy::Public => Ok(()),
        Privacy::FriendsOnly => set_friends_only(provider, id, universe_id, false)
            .await
            .map_err(|error| match error {
                ProviderError::MissingAuth(message) => ProviderError::MissingAuth(format!(
                    "{message}. The experience was inactive, which hides this setting; it is \
                     active now and playable by friends only"
                )),
                other => other,
            }),
        Privacy::Private | Privacy::Unknown => {
            if provider
                .available(&ops::UPDATE_UNIVERSE_CONFIGURATION)
                .await
            {
                set_friends_only(provider, id, universe_id, false).await
            } else {
                log::warn!(
                    "{id}: Roblox reports privacy {:?} for experience {universe_id} right after \
                     activating it, so it could not be checked that it is public rather than \
                     friends-only",
                    remote.privacy_type.as_deref().unwrap_or("(none)")
                );
                Ok(())
            }
        }
    }
}

/// `discover` and `read`: the activation as the public endpoint reports it, projected onto the
/// keys of `declared`.
pub(crate) async fn read_activation(
    provider: &RobloxProvider,
    id: &str,
    declared: &Value,
    deps: &DependencyOutputs,
) -> ProviderResult<Option<RemoteResource>> {
    let universe_id = universe_of(id, deps)?;
    let remote = provider
        .client
        .get_universe_public(universe_id)
        .await
        .op(id, "reading the experience's activation")?;
    let full = ExperienceActivationInputs {
        is_active: remote.is_active,
        friends_only: Privacy::of(&remote).friends_only(),
    };
    let mut inputs = project(full.to_value(), declared);
    // `isActive` is always part of the inputs, declared or not.
    if let Some(map) = inputs.as_object_mut() {
        map.insert("isActive".to_owned(), Value::Bool(remote.is_active));
    }
    Ok(Some(RemoteResource {
        inputs,
        outputs: json!({}),
    }))
}

// ----------------------------------------------------------------------- experienceSettings

fn api_link_type(kind: SocialLinkType) -> Option<api::SocialLinkType> {
    api::SocialLinkType::ALL
        .into_iter()
        .find(|candidate| candidate.field_name() == kind.universe_field())
}

fn config_link_type(kind: api::SocialLinkType) -> Option<SocialLinkType> {
    SocialLinkType::ALL
        .into_iter()
        .find(|candidate| candidate.universe_field() == kind.field_name())
}

/// The settings an apply has to send: every declared one when nothing is known to be applied
/// (`before` is `None`), otherwise only the ones whose value differs from what was applied.
/// `socialLinks` is one value: the complete set, sent when the set changed.
fn settings_to_send(
    inputs: &ExperienceSettingsInputs,
    before: Option<&ExperienceSettingsInputs>,
) -> ExperienceSettingsInputs {
    ExperienceSettingsInputs {
        desktop_enabled: changed(&inputs.desktop_enabled, before.map(|b| &b.desktop_enabled)),
        mobile_enabled: changed(&inputs.mobile_enabled, before.map(|b| &b.mobile_enabled)),
        tablet_enabled: changed(&inputs.tablet_enabled, before.map(|b| &b.tablet_enabled)),
        console_enabled: changed(&inputs.console_enabled, before.map(|b| &b.console_enabled)),
        vr_enabled: changed(&inputs.vr_enabled, before.map(|b| &b.vr_enabled)),
        private_servers: changed(&inputs.private_servers, before.map(|b| &b.private_servers)),
        voice_chat_enabled: changed(
            &inputs.voice_chat_enabled,
            before.map(|b| &b.voice_chat_enabled),
        ),
        social_links: changed(&inputs.social_links, before.map(|b| &b.social_links)),
    }
}

/// Whether `prev` was applied to another experience than the one in `deps`.
fn experience_moved(prev: Option<&ResourceState>, deps: &DependencyOutputs) -> bool {
    prev.is_some_and(|prev| dependency_moved(prev, deps, kinds::EXPERIENCE, "universeId"))
}

/// Create (`prev` is `None`: every declared setting is sent) and update (only the settings
/// that changed are sent; when none did, nothing is called).
pub(crate) async fn apply_settings(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    prev: Option<&ResourceState>,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let declared: ExperienceSettingsInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let before: Option<ExperienceSettingsInputs> =
        applied_inputs(prev, experience_moved(prev, deps));
    let inputs = settings_to_send(&declared, before.as_ref());

    let mut update = UniverseUpdate {
        desktop_enabled: inputs.desktop_enabled,
        mobile_enabled: inputs.mobile_enabled,
        tablet_enabled: inputs.tablet_enabled,
        console_enabled: inputs.console_enabled,
        vr_enabled: inputs.vr_enabled,
        voice_chat_enabled: inputs.voice_chat_enabled,
        private_server_price_robux: match inputs.private_servers {
            None => Patch::Keep,
            Some(PriceSetting::Disabled) => Patch::Clear,
            Some(PriceSetting::Price(price)) => Patch::Set(price),
        },
        ..UniverseUpdate::default()
    };
    if let Some(links) = &inputs.social_links {
        let mut complete = BTreeMap::new();
        for (kind, link) in links {
            let api_kind = api_link_type(*kind).ok_or_else(|| {
                ProviderError::InvalidInputs(format!(
                    "{id}: social link type `{}` is not supported",
                    kind.as_str()
                ))
            })?;
            complete.insert(
                api_kind,
                api::SocialLink {
                    title: link.title.clone(),
                    uri: link.uri.clone(),
                },
            );
        }
        update.replace_social_links(&complete);
    }

    let mask = update.field_mask();
    if mask.is_empty() {
        log::debug!("{id}: no setting of experience {universe_id} changed; nothing is sent");
        return Ok(json!({}));
    }
    provider
        .client
        .update_universe(universe_id, &update)
        .await
        .op(id, "updating the experience settings")?;
    log::info!(
        "{id}: updated experience {universe_id} settings ({})",
        mask.join(", ")
    );
    Ok(json!({}))
}

pub(crate) async fn read_settings(
    provider: &RobloxProvider,
    id: &str,
    declared: &Value,
    deps: &DependencyOutputs,
) -> ProviderResult<Option<RemoteResource>> {
    let universe_id = universe_of(id, deps)?;
    let universe = provider
        .client
        .get_universe(universe_id)
        .await
        .op(id, "reading the experience settings")?;
    let social_links = universe
        .social_links()
        .into_iter()
        .filter_map(|(kind, link)| {
            config_link_type(kind).map(|kind| {
                (
                    kind,
                    SocialLink {
                        title: link.title,
                        uri: link.uri,
                    },
                )
            })
        })
        .collect();
    // Open Cloud leaves out fields that hold their default (false).
    let flag = |value: Option<bool>| Some(value.unwrap_or(false));
    let full = ExperienceSettingsInputs {
        desktop_enabled: flag(universe.desktop_enabled),
        mobile_enabled: flag(universe.mobile_enabled),
        tablet_enabled: flag(universe.tablet_enabled),
        console_enabled: flag(universe.console_enabled),
        vr_enabled: flag(universe.vr_enabled),
        private_servers: Some(
            match universe
                .private_server_price_robux
                .and_then(|price| u32::try_from(price).ok())
            {
                Some(price) => PriceSetting::Price(price),
                None => PriceSetting::Disabled,
            },
        ),
        voice_chat_enabled: flag(universe.voice_chat_enabled),
        social_links: Some(social_links),
    };
    Ok(Some(RemoteResource {
        inputs: project(full.to_value(), declared),
        outputs: json!({}),
    }))
}

// ----------------------------------------------------------------- experienceLegacySettings

/// The avatar slots of `avatarAssetOverrides`, as (Roblox asset type id, declared asset id).
fn override_slots(overrides: &AvatarAssetOverrides) -> [(u32, Option<u64>); 10] {
    use avatar_asset_type as slot;
    [
        (slot::FACE, overrides.face),
        (slot::HEAD, overrides.head),
        (slot::TORSO, overrides.torso),
        (slot::LEFT_ARM, overrides.left_arm),
        (slot::RIGHT_ARM, overrides.right_arm),
        (slot::LEFT_LEG, overrides.left_leg),
        (slot::RIGHT_LEG, overrides.right_leg),
        (slot::T_SHIRT, overrides.t_shirt),
        (slot::SHIRT, overrides.shirt),
        (slot::PANTS, overrides.pants),
    ]
}

/// Lays the declared minimums (or maximums) over the current scales.
fn merge_scales(
    current: Option<AvatarScales>,
    constraints: &AvatarScaleConstraints,
    pick: fn(&ScaleConstraint) -> Option<f64>,
) -> Option<AvatarScales> {
    let declared = |constraint: &Option<ScaleConstraint>| constraint.as_ref().and_then(pick);
    let overlay = [
        declared(&constraints.height),
        declared(&constraints.width),
        declared(&constraints.head),
        declared(&constraints.body_type),
        declared(&constraints.proportions),
    ];
    if overlay.iter().all(Option::is_none) {
        return None;
    }
    let mut scales = current.unwrap_or_default();
    let [height, width, head, body_type, proportion] = overlay;
    scales.height = height.or(scales.height);
    scales.width = width.or(scales.width);
    scales.head = head.or(scales.head);
    scales.body_type = body_type.or(scales.body_type);
    scales.proportion = proportion.or(scales.proportion);
    Some(scales)
}

/// The declared overrides laid over the current list; slots the config does not mention keep
/// what Roblox has (player choice when Roblox lists nothing for them).
fn merge_overrides(
    current: Option<Vec<AvatarAssetOverride>>,
    overrides: &AvatarAssetOverrides,
) -> Vec<AvatarAssetOverride> {
    let current = current.unwrap_or_default();
    override_slots(overrides)
        .into_iter()
        .map(|(asset_type_id, declared)| match declared {
            Some(asset_id) => AvatarAssetOverride {
                asset_type_id,
                is_player_choice: false,
                asset_id: Some(asset_id),
            },
            None => current
                .iter()
                .find(|entry| entry.asset_type_id == asset_type_id)
                .cloned()
                .unwrap_or(AvatarAssetOverride {
                    asset_type_id,
                    is_player_choice: true,
                    asset_id: None,
                }),
        })
        .collect()
}

/// The legacy settings an apply has to send; see [`settings_to_send`]. Scale constraints and
/// asset overrides are each one value.
fn legacy_settings_to_send(
    inputs: &ExperienceLegacySettingsInputs,
    before: Option<&ExperienceLegacySettingsInputs>,
) -> ExperienceLegacySettingsInputs {
    ExperienceLegacySettingsInputs {
        genre: changed(&inputs.genre, before.map(|b| &b.genre)),
        paid_access: changed(&inputs.paid_access, before.map(|b| &b.paid_access)),
        studio_access_to_apis_allowed: changed(
            &inputs.studio_access_to_apis_allowed,
            before.map(|b| &b.studio_access_to_apis_allowed),
        ),
        allow_third_party_sales: changed(
            &inputs.allow_third_party_sales,
            before.map(|b| &b.allow_third_party_sales),
        ),
        allow_third_party_teleports: changed(
            &inputs.allow_third_party_teleports,
            before.map(|b| &b.allow_third_party_teleports),
        ),
        avatar_type: changed(&inputs.avatar_type, before.map(|b| &b.avatar_type)),
        avatar_animation_type: changed(
            &inputs.avatar_animation_type,
            before.map(|b| &b.avatar_animation_type),
        ),
        avatar_collision_type: changed(
            &inputs.avatar_collision_type,
            before.map(|b| &b.avatar_collision_type),
        ),
        avatar_scale_constraints: changed(
            &inputs.avatar_scale_constraints,
            before.map(|b| &b.avatar_scale_constraints),
        ),
        avatar_asset_overrides: changed(
            &inputs.avatar_asset_overrides,
            before.map(|b| &b.avatar_asset_overrides),
        ),
    }
}

/// Create (`prev` is `None`: every declared setting is sent) and update (only the settings
/// that changed are sent; when none did, nothing is called).
pub(crate) async fn apply_legacy_settings(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    prev: Option<&ResourceState>,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let declared: ExperienceLegacySettingsInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let client = &provider.client;
    let before: Option<ExperienceLegacySettingsInputs> =
        applied_inputs(prev, experience_moved(prev, deps));
    let inputs = legacy_settings_to_send(&declared, before.as_ref());

    let mut patch = UniverseConfiguration {
        genre: inputs
            .genre
            .map(|genre| api::Genre::from_name(genre.roblox_name())),
        studio_access_to_apis_allowed: inputs.studio_access_to_apis_allowed,
        universe_avatar_type: inputs
            .avatar_type
            .map(|value| api::AvatarType::from_name(value.roblox_name())),
        universe_animation_type: inputs
            .avatar_animation_type
            .map(|value| api::AvatarAnimationType::from_name(value.roblox_name())),
        universe_collision_type: inputs
            .avatar_collision_type
            .map(|value| api::AvatarCollisionType::from_name(value.roblox_name())),
        ..UniverseConfiguration::default()
    };
    match inputs.paid_access {
        None => {}
        Some(PriceSetting::Disabled) => patch.is_for_sale = Some(false),
        Some(PriceSetting::Price(price)) => {
            patch.is_for_sale = Some(true);
            patch.price = Some(u64::from(price));
        }
    }
    if inputs.allow_third_party_sales.is_some() || inputs.allow_third_party_teleports.is_some() {
        patch.permissions = Some(UniversePermissions {
            is_third_party_purchase_allowed: inputs.allow_third_party_sales,
            is_third_party_teleport_allowed: inputs.allow_third_party_teleports,
            ..UniversePermissions::default()
        });
    }
    // Scales and overrides are whole objects on Roblox's side: read what is there and change
    // only the declared members, so undeclared ones stay as they are.
    if inputs.avatar_scale_constraints.is_some() || inputs.avatar_asset_overrides.is_some() {
        let current = client
            .get_universe_configuration(universe_id)
            .await
            .op(id, "reading the legacy experience settings")?;
        if let Some(constraints) = &inputs.avatar_scale_constraints {
            patch.universe_avatar_min_scales =
                merge_scales(current.universe_avatar_min_scales, constraints, |c| c.min);
            patch.universe_avatar_max_scales =
                merge_scales(current.universe_avatar_max_scales, constraints, |c| c.max);
        }
        if let Some(overrides) = &inputs.avatar_asset_overrides {
            patch.universe_avatar_asset_overrides = Some(merge_overrides(
                current.universe_avatar_asset_overrides,
                overrides,
            ));
        }
    }

    if patch == UniverseConfiguration::default() {
        log::debug!("{id}: no legacy setting of experience {universe_id} changed; nothing is sent");
        return Ok(json!({}));
    }
    client
        .update_universe_configuration(universe_id, &patch)
        .await
        .op(id, "updating the legacy experience settings")?;
    let fields: Vec<String> = inputs
        .to_value()
        .as_object()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    log::info!(
        "{id}: updated experience {universe_id} legacy settings ({})",
        fields.join(", ")
    );
    Ok(json!({}))
}

/// The legacy configuration as typed inputs with every field Roblox reported.
fn legacy_inputs_of(configuration: &UniverseConfiguration) -> ExperienceLegacySettingsInputs {
    let permissions = configuration.permissions.as_ref();
    let min = configuration
        .universe_avatar_min_scales
        .clone()
        .unwrap_or_default();
    let max = configuration
        .universe_avatar_max_scales
        .clone()
        .unwrap_or_default();
    let range = |min: Option<f64>, max: Option<f64>| Some(ScaleConstraint { min, max });
    let overrides = configuration
        .universe_avatar_asset_overrides
        .clone()
        .unwrap_or_default();
    let forced = |asset_type_id: u32| {
        overrides
            .iter()
            .find(|entry| entry.asset_type_id == asset_type_id && !entry.is_player_choice)
            .and_then(|entry| entry.asset_id)
    };
    use avatar_asset_type as slot;
    ExperienceLegacySettingsInputs {
        genre: configuration
            .genre
            .and_then(|genre| Genre::from_roblox_name(genre.as_str())),
        paid_access: configuration.is_for_sale.map(|for_sale| {
            if for_sale {
                PriceSetting::Price(
                    u32::try_from(configuration.price.unwrap_or(0)).unwrap_or(u32::MAX),
                )
            } else {
                PriceSetting::Disabled
            }
        }),
        studio_access_to_apis_allowed: configuration.studio_access_to_apis_allowed,
        allow_third_party_sales: permissions.and_then(|p| p.is_third_party_purchase_allowed),
        allow_third_party_teleports: permissions.and_then(|p| p.is_third_party_teleport_allowed),
        avatar_type: configuration
            .universe_avatar_type
            .and_then(|value| AvatarType::from_roblox_name(value.as_str())),
        avatar_animation_type: configuration
            .universe_animation_type
            .and_then(|value| AvatarAnimationType::from_roblox_name(value.as_str())),
        avatar_collision_type: configuration
            .universe_collision_type
            .and_then(|value| AvatarCollisionType::from_roblox_name(value.as_str())),
        avatar_scale_constraints: Some(AvatarScaleConstraints {
            height: range(min.height, max.height),
            width: range(min.width, max.width),
            head: range(min.head, max.head),
            body_type: range(min.body_type, max.body_type),
            proportions: range(min.proportion, max.proportion),
        }),
        avatar_asset_overrides: Some(AvatarAssetOverrides {
            face: forced(slot::FACE),
            head: forced(slot::HEAD),
            torso: forced(slot::TORSO),
            left_arm: forced(slot::LEFT_ARM),
            right_arm: forced(slot::RIGHT_ARM),
            left_leg: forced(slot::LEFT_LEG),
            right_leg: forced(slot::RIGHT_LEG),
            t_shirt: forced(slot::T_SHIRT),
            shirt: forced(slot::SHIRT),
            pants: forced(slot::PANTS),
        }),
    }
}

/// `discover` and `read`. Without a cookie the settings cannot be read: that is reported as
/// "nothing found" with a warning instead of failing the whole import or refresh.
pub(crate) async fn read_legacy_settings(
    provider: &RobloxProvider,
    id: &str,
    declared: &Value,
    deps: &DependencyOutputs,
) -> ProviderResult<Option<RemoteResource>> {
    let universe_id = universe_of(id, deps)?;
    if !provider.available(&ops::GET_UNIVERSE_CONFIGURATION).await {
        log::warn!(
            "{id}: the legacy experience settings can only be read with a .ROBLOSECURITY cookie \
             and none is available; they were not read"
        );
        return Ok(None);
    }
    let configuration = provider
        .client
        .get_universe_configuration(universe_id)
        .await
        .op(id, "reading the legacy experience settings")?;
    Ok(Some(RemoteResource {
        inputs: project_deep(legacy_inputs_of(&configuration).to_value(), declared),
        outputs: json!({}),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn universe(privacy: Option<&str>) -> DevelopUniverse {
        DevelopUniverse {
            privacy_type: privacy.map(str::to_owned),
            ..DevelopUniverse::default()
        }
    }

    #[test]
    fn privacy_values_are_read_tolerantly() {
        assert_eq!(Privacy::of(&universe(Some("Public"))), Privacy::Public);
        assert_eq!(Privacy::of(&universe(Some("PUBLIC"))), Privacy::Public);
        assert_eq!(
            Privacy::of(&universe(Some("FriendsOnly"))),
            Privacy::FriendsOnly
        );
        assert_eq!(
            Privacy::of(&universe(Some("friends_only"))),
            Privacy::FriendsOnly
        );
        assert_eq!(Privacy::of(&universe(Some("Private"))), Privacy::Private);
        assert_eq!(Privacy::of(&universe(Some("Hologram"))), Privacy::Unknown);
        assert_eq!(Privacy::of(&universe(None)), Privacy::Unknown);
        assert_eq!(Privacy::Private.friends_only(), None);
    }

    #[test]
    fn every_social_link_type_maps_both_ways() {
        for kind in SocialLinkType::ALL {
            let api_kind = api_link_type(kind).expect("api type");
            assert_eq!(config_link_type(api_kind), Some(kind));
        }
    }

    #[test]
    fn overrides_keep_undeclared_slots() {
        let current = vec![AvatarAssetOverride {
            asset_type_id: avatar_asset_type::SHIRT,
            is_player_choice: false,
            asset_id: Some(7),
        }];
        let declared = AvatarAssetOverrides {
            face: Some(5),
            ..AvatarAssetOverrides::default()
        };
        let merged = merge_overrides(Some(current), &declared);
        assert_eq!(merged.len(), 10);
        assert_eq!(merged[0].asset_type_id, avatar_asset_type::FACE);
        assert_eq!(merged[0].asset_id, Some(5));
        assert!(!merged[0].is_player_choice);
        let shirt = merged
            .iter()
            .find(|entry| entry.asset_type_id == avatar_asset_type::SHIRT)
            .expect("shirt");
        assert_eq!(shirt.asset_id, Some(7));
        let pants = merged
            .iter()
            .find(|entry| entry.asset_type_id == avatar_asset_type::PANTS)
            .expect("pants");
        assert!(pants.is_player_choice);
    }

    #[test]
    fn scales_overlay_only_declared_members() {
        let current = AvatarScales {
            height: Some(0.9),
            width: Some(0.7),
            depth: Some(1.0),
            ..AvatarScales::default()
        };
        let constraints = AvatarScaleConstraints {
            height: Some(ScaleConstraint {
                min: Some(0.95),
                max: None,
            }),
            ..AvatarScaleConstraints::default()
        };
        let min = merge_scales(Some(current.clone()), &constraints, |c| c.min).expect("min");
        assert_eq!(min.height, Some(0.95));
        assert_eq!(min.width, Some(0.7));
        assert_eq!(min.depth, Some(1.0));
        // No maximum is declared, so the maximums are not sent at all.
        assert_eq!(merge_scales(Some(current), &constraints, |c| c.max), None);
    }
}
