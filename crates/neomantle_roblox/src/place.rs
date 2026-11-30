//! `place`, `placeFile`, `placeSettings` and `placeLegacySettings`.

use neomantle_api::ops;
use neomantle_api::places::{self as api, LegacyPlaceUpdate, PlaceUpdate, PlaceVersionType};
use neomantle_config::types::{
    PlaceFileInputs, PlaceFileOutputs, PlaceInputs, PlaceLegacySettingsInputs, PlaceOutputs,
    PlaceSettingsInputs, SocialSlotType, VersionType,
};
use neomantle_config::ResourceData;
use neomantle_core::{
    kinds, DeleteOutcome, DependencyOutputs, ImportHints, ProviderError, ProviderResult,
    RemoteResource, ResourceSpec, ResourceState,
};
use serde_json::{json, Value};

use crate::support::{
    applied_inputs, changed, dependency_moved, experience_of, parse, place_of, project,
    universe_of, ApiResultExt,
};
use crate::RobloxProvider;

// ------------------------------------------------------------------------------------ place

/// The place label: the part of the resource id after `place_`.
fn place_label(id: &str) -> &str {
    id.strip_prefix("place_").unwrap_or(id)
}

pub(crate) async fn create_place(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: PlaceInputs = parse(id, &spec.inputs)?;
    let experience = experience_of(id, deps)?;
    if inputs.is_start {
        // The start place was created together with the experience.
        return Ok(PlaceOutputs {
            place_id: experience.start_place_id,
        }
        .to_value());
    }
    let place_id = provider
        .client
        .create_place(experience.universe_id)
        .await
        .op(id, "creating the place")?;
    log::info!(
        "{id}: created place {place_id} in experience {}",
        experience.universe_id
    );
    Ok(PlaceOutputs { place_id }.to_value())
}

pub(crate) fn update_place(
    spec: &ResourceSpec,
    prev: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: PlaceInputs = parse(id, &spec.inputs)?;
    if inputs.is_start {
        let experience = experience_of(id, deps)?;
        return Ok(PlaceOutputs {
            place_id: experience.start_place_id,
        }
        .to_value());
    }
    // A place has nothing to update; it keeps its id (Mantle created a second place here).
    let outputs: PlaceOutputs = parse(id, &prev.outputs)?;
    Ok(outputs.to_value())
}

pub(crate) async fn delete_place(
    provider: &RobloxProvider,
    prev: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<DeleteOutcome> {
    let id = prev.id.as_str();
    let inputs: PlaceInputs = parse(id, &prev.inputs)?;
    if inputs.is_start {
        return Ok(DeleteOutcome::Forgotten(
            "the start place cannot be removed from its experience".to_owned(),
        ));
    }
    let outputs: PlaceOutputs = parse(id, &prev.outputs)?;
    let experience = experience_of(id, deps)?;
    if outputs.place_id == experience.start_place_id {
        return Ok(DeleteOutcome::Forgotten(format!(
            "place {} is the start place of experience {} and cannot be removed",
            outputs.place_id, experience.universe_id
        )));
    }
    provider
        .client
        .remove_place(experience.universe_id, outputs.place_id)
        .await
        .op(id, "removing the place from the experience")?;
    log::info!(
        "{id}: removed place {} from experience {}",
        outputs.place_id,
        experience.universe_id
    );
    Ok(DeleteOutcome::Deleted)
}

pub(crate) async fn discover_place(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    deps: &DependencyOutputs,
    hints: &ImportHints,
) -> ProviderResult<Option<RemoteResource>> {
    let id = spec.id.as_str();
    let inputs: PlaceInputs = parse(id, &spec.inputs)?;
    let experience = experience_of(id, deps)?;
    let found = |place_id: u64| {
        Ok(Some(RemoteResource {
            inputs: PlaceInputs {
                is_start: inputs.is_start,
            }
            .to_value(),
            outputs: PlaceOutputs { place_id }.to_value(),
        }))
    };
    if inputs.is_start {
        return found(experience.start_place_id);
    }

    let label = place_label(id);
    let places = provider
        .client
        .list_places(experience.universe_id)
        .await
        .op(id, "listing the places of the experience")?;

    if let Some(&place_id) = hints.place_ids.get(label) {
        if place_id == experience.start_place_id {
            return Err(ProviderError::InvalidInputs(format!(
                "{id}: place {place_id} is the start place of experience {}; it cannot also be \
                 place `{label}`",
                experience.universe_id
            )));
        }
        if !places.iter().any(|place| place.id == place_id) {
            return Err(ProviderError::InvalidInputs(format!(
                "{id}: place {place_id} (given with --place {label}={place_id}) does not belong \
                 to experience {}",
                experience.universe_id
            )));
        }
        log::info!("{id}: found place {place_id}");
        return found(place_id);
    }

    let unclaimed: Vec<String> = places
        .iter()
        .filter(|place| {
            place.id != experience.start_place_id
                && !hints.place_ids.values().any(|claimed| *claimed == place.id)
        })
        .map(|place| format!("{} (\"{}\")", place.id, place.name))
        .collect();
    if unclaimed.is_empty() {
        return Ok(None);
    }
    Err(ProviderError::InvalidInputs(format!(
        "{id}: experience {} has places that no --place option claims: {}. Pass \
         `--place {label}=<id>` to adopt one of them as place `{label}`",
        experience.universe_id,
        unclaimed.join(", ")
    )))
}

pub(crate) fn read_place(
    state: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<Option<RemoteResource>> {
    let inputs: PlaceInputs = parse(&state.id, &state.inputs)?;
    if !inputs.is_start {
        return Ok(None);
    }
    let experience = experience_of(&state.id, deps)?;
    Ok(Some(RemoteResource {
        inputs: state.inputs.clone(),
        outputs: PlaceOutputs {
            place_id: experience.start_place_id,
        }
        .to_value(),
    }))
}

// -------------------------------------------------------------------------------- placeFile

pub(crate) async fn publish_place_file(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: PlaceFileInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let place_id = place_of(id, deps)?;
    let file = provider.read_file(id, &inputs.file_path).await?;
    let version_type = match inputs.version_type {
        VersionType::Published => PlaceVersionType::Published,
        VersionType::Saved => PlaceVersionType::Saved,
    };
    let version = provider
        .client
        .publish_place(universe_id, place_id, &file, version_type)
        .await
        .op(id, "publishing the place file")?;
    log::info!(
        "{id}: {} {} to place {place_id} as version {version}",
        match version_type {
            PlaceVersionType::Published => "published",
            PlaceVersionType::Saved => "saved",
        },
        inputs.file_path
    );
    Ok(PlaceFileOutputs { version }.to_value())
}

// ---------------------------------------------------------------------------- placeSettings

/// Whether `prev` was applied to another place than the one in `deps` (the start place of an
/// experience can change): the settings then have to be written to the new place in full.
fn place_moved(prev: Option<&ResourceState>, deps: &DependencyOutputs) -> bool {
    prev.is_some_and(|prev| {
        dependency_moved(prev, deps, kinds::PLACE, "placeId")
            || dependency_moved(prev, deps, kinds::EXPERIENCE, "universeId")
    })
}

/// Create (`prev` is `None`: every declared setting is sent) and update (only the settings
/// that changed are sent; when none did, nothing is called).
pub(crate) async fn apply_place_settings(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    prev: Option<&ResourceState>,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: PlaceSettingsInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let place_id = place_of(id, deps)?;
    let before: Option<PlaceSettingsInputs> = applied_inputs(prev, place_moved(prev, deps));
    let before = before.as_ref();
    let update = PlaceUpdate {
        display_name: changed(&inputs.name, before.map(|b| &b.name)),
        description: changed(&inputs.description, before.map(|b| &b.description)),
        server_size: changed(
            &inputs.max_player_count,
            before.map(|b| &b.max_player_count),
        ),
    };
    let mask = update.field_mask();
    if mask.is_empty() {
        log::debug!("{id}: no setting of place {place_id} changed; nothing is sent");
        return Ok(json!({}));
    }
    provider
        .client
        .update_place(universe_id, place_id, &update)
        .await
        .op(id, "updating the place settings")?;
    log::info!("{id}: updated place {place_id} ({})", mask.join(", "));
    Ok(json!({}))
}

pub(crate) async fn read_place_settings(
    provider: &RobloxProvider,
    id: &str,
    declared: &Value,
    deps: &DependencyOutputs,
) -> ProviderResult<Option<RemoteResource>> {
    let universe_id = universe_of(id, deps)?;
    let place_id = place_of(id, deps)?;
    let place = provider
        .client
        .get_place(universe_id, place_id)
        .await
        .op(id, "reading the place settings")?;
    let full = PlaceSettingsInputs {
        name: Some(place.display_name),
        description: Some(place.description),
        max_player_count: place.server_size,
    };
    Ok(Some(RemoteResource {
        inputs: project(full.to_value(), declared),
        outputs: json!({}),
    }))
}

// ---------------------------------------------------------------------- placeLegacySettings

fn api_slot_type(slot_type: SocialSlotType) -> api::SocialSlotType {
    match slot_type {
        SocialSlotType::Automatic => api::SocialSlotType::Automatic,
        SocialSlotType::Empty => api::SocialSlotType::Empty,
        SocialSlotType::Custom => api::SocialSlotType::Custom,
    }
}

fn config_slot_type(slot_type: api::SocialSlotType) -> Option<SocialSlotType> {
    match slot_type {
        api::SocialSlotType::Automatic => Some(SocialSlotType::Automatic),
        api::SocialSlotType::Empty => Some(SocialSlotType::Empty),
        api::SocialSlotType::Custom => Some(SocialSlotType::Custom),
        api::SocialSlotType::Unknown => None,
    }
}

/// Create (`prev` is `None`: every declared setting is sent) and update (only the settings
/// that changed are sent; when none did, nothing is called). The server fill type and its slot
/// count are one setting: Roblox reads the count together with the `Custom` type.
pub(crate) async fn apply_place_legacy_settings(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    prev: Option<&ResourceState>,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: PlaceLegacySettingsInputs = parse(id, &spec.inputs)?;
    let place_id = place_of(id, deps)?;
    let before: Option<PlaceLegacySettingsInputs> = applied_inputs(prev, place_moved(prev, deps));
    let before = before.as_ref();
    let server_fill_changed = before.is_none_or(|b| {
        b.social_slot_type != inputs.social_slot_type
            || b.custom_social_slots_count != inputs.custom_social_slots_count
    });
    let mut update = LegacyPlaceUpdate {
        allow_copying: changed(&inputs.allow_copying, before.map(|b| &b.allow_copying)),
        ..LegacyPlaceUpdate::default()
    };
    if server_fill_changed {
        update.social_slot_type = inputs.social_slot_type.map(api_slot_type);
        update.custom_social_slots_count = inputs.custom_social_slots_count;
    }
    if update == LegacyPlaceUpdate::default() {
        log::debug!("{id}: no legacy setting of place {place_id} changed; nothing is sent");
        return Ok(json!({}));
    }
    provider
        .client
        .update_place_legacy(place_id, &update)
        .await
        .op(id, "updating the legacy place settings")?;
    let mut fields: Vec<&str> = Vec::new();
    if update.allow_copying.is_some() {
        fields.push("allowCopying");
    }
    if update.social_slot_type.is_some() {
        fields.push("socialSlotType");
    }
    if update.custom_social_slots_count.is_some() {
        fields.push("customSocialSlotsCount");
    }
    log::info!(
        "{id}: updated place {place_id} legacy settings ({})",
        fields.join(", ")
    );
    Ok(json!({}))
}

/// `discover` and `read`; without a cookie nothing is read (with a warning).
pub(crate) async fn read_place_legacy_settings(
    provider: &RobloxProvider,
    id: &str,
    declared: &Value,
    deps: &DependencyOutputs,
) -> ProviderResult<Option<RemoteResource>> {
    let place_id = place_of(id, deps)?;
    if !provider.available(&ops::GET_PLACE_LEGACY).await {
        log::warn!(
            "{id}: the legacy place settings can only be read with a .ROBLOSECURITY cookie and \
             none is available; they were not read"
        );
        return Ok(None);
    }
    let place = provider
        .client
        .get_place_legacy(place_id)
        .await
        .op(id, "reading the legacy place settings")?;
    let full = PlaceLegacySettingsInputs {
        allow_copying: place.allow_copying,
        social_slot_type: place.social_slot_type.and_then(config_slot_type),
        custom_social_slots_count: place.custom_social_slots_count,
    };
    Ok(Some(RemoteResource {
        inputs: project(full.to_value(), declared),
        outputs: json!({}),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_is_the_id_without_the_kind() {
        assert_eq!(place_label("place_start"), "start");
        assert_eq!(place_label("place_lobby_two"), "lobby_two");
    }
}
