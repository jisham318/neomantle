//! `badge`.

use neomantle_api::badges::{self as api, Badge, CreateBadgeRequest, UpdateBadgeRequest};
use neomantle_api::ops;
use neomantle_config::types::{BadgeInputs, BadgeOutputs};
use neomantle_config::{PaymentSource, ResourceData};
use neomantle_core::{
    DeleteOutcome, DependencyOutputs, ImportHints, ProviderError, ProviderResult, RemoteResource,
    ResourceSpec, ResourceState,
};
use serde_json::Value;

use crate::support::{
    drop_undeclared, icon_needs_upload, parse, put_icon_keys, universe_of, ApiResultExt,
};
use crate::RobloxProvider;

fn nonzero(id: Option<u64>) -> Option<u64> {
    id.filter(|id| *id != 0)
}

/// The optional inputs of a badge: reported by `discover` and `read` only when managed.
const OPTIONAL_KEYS: [&str; 2] = ["description", "enabled"];

/// A badge as inputs, without the icon keys (Roblox cannot report the local file).
/// `discover` and `read` drop the description and the enabled flag again when they are not
/// managed.
fn badge_inputs(badge: &Badge) -> Value {
    BadgeInputs {
        name: badge.name.clone(),
        description: Some(badge.description.clone()),
        enabled: Some(badge.enabled),
        icon_file_path: None,
        icon_file_hash: None,
    }
    .to_value()
}

/// The body of a badge update. The legacy badge `PATCH` has no documented partial form (Mantle
/// always sends name, description and enabled together), and a server that reads a missing
/// `enabled` as `false` would switch a live badge off on a rename. So every update carries all
/// three: `name`, `description` and `enabled` where given, and for the rest what the badge has
/// on Roblox right now (read with the public endpoint, so unmanaged values stay as they are).
async fn complete_update(
    provider: &RobloxProvider,
    id: &str,
    universe_id: u64,
    badge_id: u64,
    name: Option<String>,
    description: Option<String>,
    enabled: Option<bool>,
) -> ProviderResult<UpdateBadgeRequest> {
    let (name, description, enabled) = match (name, description, enabled) {
        (Some(name), Some(description), Some(enabled)) => (name, description, enabled),
        (name, description, enabled) => {
            // No point in reading when the update itself cannot be made: say what is missing.
            provider
                .client
                .require_route(&ops::update_badge(universe_id))
                .await
                .op(id, "updating the badge")?;
            let current = provider
                .client
                .get_badge(badge_id)
                .await
                .op(id, "reading the badge")?;
            (
                name.unwrap_or(current.name),
                description.unwrap_or(current.description),
                enabled.unwrap_or(current.enabled),
            )
        }
    };
    Ok(UpdateBadgeRequest {
        name: Some(name),
        description: Some(description),
        enabled: Some(enabled),
    })
}

fn badge_outputs(badge: &Badge) -> Value {
    BadgeOutputs {
        badge_id: badge.id,
        icon_asset_id: nonzero(badge.icon_image_id),
    }
    .to_value()
}

pub(crate) async fn create_badge(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: BadgeInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let client = &provider.client;

    // Badges are free until the experience's daily quota is used up; after that each one
    // costs Robux, which is only spent with --allow-purchases.
    let free_left = client
        .get_free_badge_quota(universe_id)
        .await
        .op(id, "reading the free badge quota")?;
    let cost = if free_left > 0 {
        0
    } else {
        client
            .get_badge_metadata()
            .await
            .op(id, "reading the badge creation price")?
            .badge_creation_price
    };
    if cost > 0 && !provider.options.allow_purchases {
        return Err(ProviderError::PurchaseRequired {
            robux: cost,
            message: format!(
                "{id}: experience {universe_id} has no free badges left today, so creating \
                 badge \"{}\" has to be paid for",
                inputs.name
            ),
        });
    }

    let icon = match &inputs.icon_file_path {
        Some(path) => Some(provider.read_file(id, path).await?),
        None => None,
    };
    let request = CreateBadgeRequest {
        name: inputs.name.clone(),
        // An unmanaged description starts out empty, an unmanaged badge enabled.
        description: inputs.description.clone().unwrap_or_default(),
        payment_source: match provider.options.payment_source {
            PaymentSource::Personal => api::PaymentSource::User,
            PaymentSource::Group(_) => api::PaymentSource::Group,
        },
        expected_cost: cost,
        enabled: Some(inputs.enabled.unwrap_or(true)),
        icon,
    };
    let badge = client
        .create_badge(universe_id, &request)
        .await
        .op(id, "creating the badge")?;
    if badge.id == 0 {
        return Err(ProviderError::Other(anyhow::anyhow!(
            "{id}: Roblox created the badge but did not report its id"
        )));
    }
    log::info!(
        "{id}: created badge {} \"{}\" ({})",
        badge.id,
        inputs.name,
        if cost > 0 {
            format!("paid {cost} Robux")
        } else {
            format!(
                "free, {} free badge(s) left today",
                free_left.saturating_sub(1)
            )
        }
    );
    Ok(badge_outputs(&badge))
}

pub(crate) async fn update_badge(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    prev: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: BadgeInputs = parse(id, &spec.inputs)?;
    let outputs: BadgeOutputs = parse(id, &prev.outputs)?;
    let universe_id = universe_of(id, deps)?;
    // Previous inputs that cannot be read mean "unknown": everything is sent.
    let before = BadgeInputs::from_value(&prev.inputs).ok();

    // An absent description or enabled flag is not managed: it never causes an update, and an
    // update made for another reason resends what Roblox has for it.
    let mut changed = Vec::new();
    if before.as_ref().map(|b| &b.name) != Some(&inputs.name) {
        changed.push("name");
    }
    if inputs.description.is_some()
        && before.as_ref().map(|b| &b.description) != Some(&inputs.description)
    {
        changed.push("description");
    }
    if inputs.enabled.is_some() && before.as_ref().map(|b| b.enabled) != Some(inputs.enabled) {
        changed.push("enabled");
    }
    if !changed.is_empty() {
        let update = complete_update(
            provider,
            id,
            universe_id,
            outputs.badge_id,
            Some(inputs.name.clone()),
            inputs.description.clone(),
            inputs.enabled,
        )
        .await?;
        provider
            .client
            .update_badge(universe_id, outputs.badge_id, &update)
            .await
            .op(id, "updating the badge")?;
        log::info!(
            "{id}: updated badge {} ({})",
            outputs.badge_id,
            changed.join(", ")
        );
    }

    let mut icon_asset_id = outputs.icon_asset_id;
    let icon_changed = icon_needs_upload(
        &inputs.icon_file_path,
        &inputs.icon_file_hash,
        Some(&before.as_ref().and_then(|b| b.icon_file_hash.clone())),
    );
    if let (true, Some(path)) = (icon_changed, &inputs.icon_file_path) {
        let icon = provider.read_file(id, path).await?;
        let asset_id = provider
            .client
            .update_badge_icon(universe_id, outputs.badge_id, &icon)
            .await
            .op(id, "updating the badge icon")?;
        log::info!(
            "{id}: replaced the icon of badge {} (asset {asset_id})",
            outputs.badge_id
        );
        icon_asset_id = nonzero(Some(asset_id));
    }
    Ok(BadgeOutputs {
        badge_id: outputs.badge_id,
        icon_asset_id,
    }
    .to_value())
}

pub(crate) async fn delete_badge(
    provider: &RobloxProvider,
    prev: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<DeleteOutcome> {
    let id = prev.id.as_str();
    let outputs: BadgeOutputs = parse(id, &prev.outputs)?;
    let universe_id = universe_of(id, deps)?;
    // Name and description are resent as Roblox has them, so retiring changes nothing else.
    let update = complete_update(
        provider,
        id,
        universe_id,
        outputs.badge_id,
        None,
        None,
        Some(false),
    )
    .await?;
    provider
        .client
        .update_badge(universe_id, outputs.badge_id, &update)
        .await
        .op(id, "disabling the badge")?;
    log::info!("{id}: disabled badge {}", outputs.badge_id);
    Ok(DeleteOutcome::Retired(format!(
        "badge {} was disabled (Roblox cannot delete badges)",
        outputs.badge_id
    )))
}

pub(crate) async fn discover_badge(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    deps: &DependencyOutputs,
    hints: &ImportHints,
) -> ProviderResult<Option<RemoteResource>> {
    let id = spec.id.as_str();
    let declared: BadgeInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let badges = provider
        .client
        .list_badges(universe_id)
        .await
        .op(id, "listing badges")?;
    let matches: Vec<&Badge> = badges
        .iter()
        .filter(|badge| badge.name == declared.name)
        .collect();
    let badge = match matches.as_slice() {
        [] => return Ok(None),
        [badge] => *badge,
        many => {
            return Err(ProviderError::InvalidInputs(format!(
                "{id}: {} badges of experience {universe_id} are named \"{}\" (ids {}); rename \
                 all but one so the right one can be adopted",
                many.len(),
                declared.name,
                many.iter()
                    .map(|badge| badge.id.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            )))
        }
    };
    let mut inputs = badge_inputs(badge);
    drop_undeclared(&mut inputs, &spec.inputs, &OPTIONAL_KEYS);
    put_icon_keys(
        &mut inputs,
        declared.icon_file_path.as_ref(),
        declared
            .icon_file_hash
            .as_ref()
            .filter(|_| hints.assume_files_current),
    );
    log::info!("{id}: found badge {}", badge.id);
    Ok(Some(RemoteResource {
        inputs,
        outputs: badge_outputs(badge),
    }))
}

pub(crate) async fn read_badge(
    provider: &RobloxProvider,
    state: &ResourceState,
) -> ProviderResult<Option<RemoteResource>> {
    let id = state.id.as_str();
    let outputs: BadgeOutputs = parse(id, &state.outputs)?;
    let badge = provider
        .client
        .get_badge(outputs.badge_id)
        .await
        .op(id, "reading the badge")?;
    let saved = BadgeInputs::from_value(&state.inputs).ok();
    let mut inputs = badge_inputs(&badge);
    drop_undeclared(&mut inputs, &state.inputs, &OPTIONAL_KEYS);
    put_icon_keys(
        &mut inputs,
        saved.as_ref().and_then(|s| s.icon_file_path.as_ref()),
        saved.as_ref().and_then(|s| s.icon_file_hash.as_ref()),
    );
    Ok(Some(RemoteResource {
        inputs,
        outputs: BadgeOutputs {
            badge_id: outputs.badge_id,
            icon_asset_id: nonzero(badge.icon_image_id),
        }
        .to_value(),
    }))
}
