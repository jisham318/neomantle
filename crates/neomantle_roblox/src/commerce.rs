//! `gamePass` and `developerProduct`.

use chrono::{DateTime, Utc};
use neomantle_api::developer_products::{DeveloperProduct, DeveloperProductWrite};
use neomantle_api::game_passes::{GamePass, GamePassWrite};
use neomantle_config::types::{
    DeveloperProductInputs, DeveloperProductOutputs, GamePassInputs, GamePassOutputs,
};
use neomantle_config::ResourceData;
use neomantle_core::{
    DeleteOutcome, DependencyOutputs, ImportHints, ProviderError, ProviderResult, RemoteResource,
    ResourceSpec, ResourceState,
};
use serde::Deserialize;
use serde_json::Value;

use crate::support::{
    drop_undeclared, icon_needs_upload, parse, put_icon_keys, truncate_chars, universe_of,
    ApiResultExt,
};
use crate::RobloxProvider;

/// Roblox's limit on developer product names.
const PRODUCT_NAME_LIMIT: usize = 50;

/// Optional inputs of passes and products: reported by `discover` and `read` only when managed.
const OPTIONAL_KEYS: [&str; 2] = ["description", "managedPricing"];

fn nonzero(id: Option<u64>) -> Option<u64> {
    id.filter(|id| *id != 0)
}

// --------------------------------------------------------------------------------- gamePass

fn game_pass_outputs(pass: &GamePass) -> Value {
    GamePassOutputs {
        game_pass_id: pass.game_pass_id,
        icon_asset_id: nonzero(pass.icon_asset_id),
    }
    .to_value()
}

/// A game pass as inputs, without the icon keys (Roblox cannot report the local file).
/// `discover` and `read` drop optional settings again when they are not managed.
fn game_pass_inputs(pass: &GamePass) -> Value {
    GamePassInputs {
        name: pass.name.clone(),
        description: Some(pass.description.clone()),
        price: if pass.is_for_sale {
            pass.price().and_then(|price| u32::try_from(price).ok())
        } else {
            None
        },
        managed_pricing: pass.is_managed_pricing_enabled,
        icon_file_path: None,
        icon_file_hash: None,
    }
    .to_value()
}

pub(crate) async fn create_game_pass(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: GamePassInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let icon = match &inputs.icon_file_path {
        Some(path) => Some(provider.read_file(id, path).await?),
        None => None,
    };
    let write = GamePassWrite {
        name: Some(inputs.name.clone()),
        // An unmanaged description starts out empty.
        description: Some(inputs.description.clone().unwrap_or_default()),
        is_for_sale: Some(inputs.price.is_some()),
        price: inputs.price.map(u64::from),
        is_managed_pricing_enabled: inputs.managed_pricing,
        icon,
        ..GamePassWrite::default()
    };
    let pass = provider
        .client
        .create_game_pass(universe_id, &write)
        .await
        .op(id, "creating the game pass")?;
    if pass.game_pass_id == 0 {
        return Err(ProviderError::Other(anyhow::anyhow!(
            "{id}: Roblox created the game pass but did not report its id"
        )));
    }
    log::info!(
        "{id}: created game pass {} \"{}\" ({})",
        pass.game_pass_id,
        inputs.name,
        match inputs.price {
            Some(price) => format!("on sale for {price} Robux"),
            None => "off sale".to_owned(),
        }
    );
    Ok(game_pass_outputs(&pass))
}

pub(crate) async fn update_game_pass(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    prev: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: GamePassInputs = parse(id, &spec.inputs)?;
    let outputs: GamePassOutputs = parse(id, &prev.outputs)?;
    let universe_id = universe_of(id, deps)?;
    // Previous inputs that cannot be read mean "unknown": everything is sent.
    let before = GamePassInputs::from_value(&prev.inputs).ok();

    let mut write = GamePassWrite::default();
    let mut changed = Vec::new();
    if before.as_ref().map(|b| &b.name) != Some(&inputs.name) {
        write.name = Some(inputs.name.clone());
        changed.push("name");
    }
    // An absent description is not managed: it is never sent, so Roblox keeps what it has.
    if let Some(description) = &inputs.description {
        if before.as_ref().and_then(|b| b.description.as_ref()) != Some(description) {
            write.description = Some(description.clone());
            changed.push("description");
        }
    }
    if before.as_ref().map(|b| b.price) != Some(inputs.price) {
        write.is_for_sale = Some(inputs.price.is_some());
        write.price = inputs.price.map(u64::from);
        changed.push("price");
    }
    if let Some(managed_pricing) = inputs.managed_pricing {
        if before.as_ref().and_then(|b| b.managed_pricing) != Some(managed_pricing) {
            write.is_managed_pricing_enabled = Some(managed_pricing);
            changed.push("managedPricing");
        }
    }
    let icon_changed = icon_needs_upload(
        &inputs.icon_file_path,
        &inputs.icon_file_hash,
        Some(&before.as_ref().and_then(|b| b.icon_file_hash.clone())),
    );
    if let (true, Some(path)) = (icon_changed, &inputs.icon_file_path) {
        write.icon = Some(provider.read_file(id, path).await?);
        changed.push("icon");
    }

    let mut icon_asset_id = outputs.icon_asset_id;
    if !changed.is_empty() {
        provider
            .client
            .update_game_pass(universe_id, outputs.game_pass_id, &write)
            .await
            .op(id, "updating the game pass")?;
        log::info!(
            "{id}: updated game pass {} ({})",
            outputs.game_pass_id,
            changed.join(", ")
        );
        if icon_changed {
            // The update answers 204, so the new icon's asset id has to be read back.
            icon_asset_id = match provider
                .client
                .get_game_pass(universe_id, outputs.game_pass_id)
                .await
            {
                Ok(pass) => nonzero(pass.icon_asset_id),
                Err(error) => {
                    log::warn!(
                        "{id}: the icon was updated but its new asset id could not be read: \
                         {error}"
                    );
                    None
                }
            };
        }
    }
    Ok(GamePassOutputs {
        game_pass_id: outputs.game_pass_id,
        icon_asset_id,
    }
    .to_value())
}

pub(crate) async fn delete_game_pass(
    provider: &RobloxProvider,
    prev: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<DeleteOutcome> {
    let id = prev.id.as_str();
    let outputs: GamePassOutputs = parse(id, &prev.outputs)?;
    let universe_id = universe_of(id, deps)?;
    let write = GamePassWrite {
        is_for_sale: Some(false),
        ..GamePassWrite::default()
    };
    provider
        .client
        .update_game_pass(universe_id, outputs.game_pass_id, &write)
        .await
        .op(id, "taking the game pass off sale")?;
    log::info!("{id}: took game pass {} off sale", outputs.game_pass_id);
    Ok(DeleteOutcome::Retired(format!(
        "game pass {} was taken off sale (Roblox cannot delete game passes)",
        outputs.game_pass_id
    )))
}

pub(crate) async fn discover_game_pass(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    deps: &DependencyOutputs,
    hints: &ImportHints,
) -> ProviderResult<Option<RemoteResource>> {
    let id = spec.id.as_str();
    let declared: GamePassInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let passes = provider
        .client
        .list_game_passes(universe_id)
        .await
        .op(id, "listing game passes")?;
    let matches: Vec<&GamePass> = passes
        .iter()
        .filter(|pass| pass.name == declared.name)
        .collect();
    let pass = match matches.as_slice() {
        [] => return Ok(None),
        [pass] => *pass,
        many => {
            return Err(ProviderError::InvalidInputs(format!(
                "{id}: {} game passes of experience {universe_id} are named \"{}\" (ids {}); \
                 rename all but one so the right one can be adopted",
                many.len(),
                declared.name,
                join_ids(many.iter().map(|pass| pass.game_pass_id))
            )))
        }
    };
    let mut inputs = game_pass_inputs(pass);
    drop_undeclared(&mut inputs, &spec.inputs, &OPTIONAL_KEYS);
    put_icon_keys(
        &mut inputs,
        declared.icon_file_path.as_ref(),
        declared
            .icon_file_hash
            .as_ref()
            .filter(|_| hints.assume_files_current),
    );
    log::info!("{id}: found game pass {}", pass.game_pass_id);
    Ok(Some(RemoteResource {
        inputs,
        outputs: game_pass_outputs(pass),
    }))
}

pub(crate) async fn read_game_pass(
    provider: &RobloxProvider,
    state: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<Option<RemoteResource>> {
    let id = state.id.as_str();
    let outputs: GamePassOutputs = parse(id, &state.outputs)?;
    let universe_id = universe_of(id, deps)?;
    let pass = provider
        .client
        .get_game_pass(universe_id, outputs.game_pass_id)
        .await
        .op(id, "reading the game pass")?;
    let saved = GamePassInputs::from_value(&state.inputs).ok();
    let mut inputs = game_pass_inputs(&pass);
    drop_undeclared(&mut inputs, &state.inputs, &OPTIONAL_KEYS);
    put_icon_keys(
        &mut inputs,
        saved.as_ref().and_then(|s| s.icon_file_path.as_ref()),
        saved.as_ref().and_then(|s| s.icon_file_hash.as_ref()),
    );
    Ok(Some(RemoteResource {
        inputs,
        outputs: GamePassOutputs {
            game_pass_id: outputs.game_pass_id,
            icon_asset_id: nonzero(pass.icon_asset_id),
        }
        .to_value(),
    }))
}

fn join_ids(ids: impl Iterator<Item = u64>) -> String {
    ids.map(|id| id.to_string()).collect::<Vec<_>>().join(", ")
}

// ------------------------------------------------------------------------- developerProduct

fn product_outputs(product: &DeveloperProduct) -> Value {
    DeveloperProductOutputs {
        product_id: product.product_id,
        icon_asset_id: nonzero(product.icon_image_asset_id),
    }
    .to_value()
}

/// A developer product as inputs, without the icon keys. A product that is off sale has no
/// price to report: `price` is `null`, which never equals a declared price, so the next deploy
/// puts it back on sale.
fn product_inputs(product: &DeveloperProduct) -> Value {
    let price = if product.is_for_sale {
        product.price().and_then(|price| u32::try_from(price).ok())
    } else {
        None
    };
    let mut inputs = DeveloperProductInputs {
        name: product.name.clone(),
        description: Some(product.description.clone()),
        price: price.unwrap_or(0),
        managed_pricing: product.is_managed_pricing_enabled,
        icon_file_path: None,
        icon_file_hash: None,
    }
    .to_value();
    if price.is_none() {
        if let Some(map) = inputs.as_object_mut() {
            map.insert("price".to_owned(), Value::Null);
        }
    }
    inputs
}

/// `zzz_DEPRECATED(<UTC yyyymmddHHMMSS>)_<name>`, cut to Roblox's name limit. Product names
/// are unique per experience, so a retired product must give its name up.
fn retired_product_name(name: &str, now: DateTime<Utc>) -> String {
    truncate_chars(
        &format!("zzz_DEPRECATED({})_{name}", now.format("%Y%m%d%H%M%S")),
        PRODUCT_NAME_LIMIT,
    )
}

pub(crate) async fn create_product(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: DeveloperProductInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let icon = match &inputs.icon_file_path {
        Some(path) => Some(provider.read_file(id, path).await?),
        None => None,
    };
    let write = DeveloperProductWrite {
        name: Some(inputs.name.clone()),
        // An unmanaged description starts out empty.
        description: Some(inputs.description.clone().unwrap_or_default()),
        is_for_sale: Some(true),
        price: Some(u64::from(inputs.price)),
        is_managed_pricing_enabled: inputs.managed_pricing,
        icon,
    };
    let product = provider
        .client
        .create_developer_product(universe_id, &write)
        .await
        .op(id, "creating the developer product")?;
    if product.product_id == 0 {
        return Err(ProviderError::Other(anyhow::anyhow!(
            "{id}: Roblox created the developer product but did not report its id"
        )));
    }
    log::info!(
        "{id}: created developer product {} \"{}\" for {} Robux",
        product.product_id,
        inputs.name,
        inputs.price
    );
    Ok(product_outputs(&product))
}

pub(crate) async fn update_product(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    prev: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: DeveloperProductInputs = parse(id, &spec.inputs)?;
    let outputs: DeveloperProductOutputs = parse(id, &prev.outputs)?;
    let universe_id = universe_of(id, deps)?;
    // Previous inputs that cannot be read (an adopted product that was off sale has no price)
    // mean "unknown": everything is sent.
    let before = DeveloperProductInputs::from_value(&prev.inputs).ok();

    let mut write = DeveloperProductWrite::default();
    let mut changed = Vec::new();
    if before.as_ref().map(|b| &b.name) != Some(&inputs.name) {
        write.name = Some(inputs.name.clone());
        changed.push("name");
    }
    // An absent description is not managed: it is never sent, so Roblox keeps what it has.
    if let Some(description) = &inputs.description {
        if before.as_ref().and_then(|b| b.description.as_ref()) != Some(description) {
            write.description = Some(description.clone());
            changed.push("description");
        }
    }
    if before.as_ref().map(|b| b.price) != Some(inputs.price) {
        // A product is always on sale at its price.
        write.is_for_sale = Some(true);
        write.price = Some(u64::from(inputs.price));
        changed.push("price");
    }
    if let Some(managed_pricing) = inputs.managed_pricing {
        if before.as_ref().and_then(|b| b.managed_pricing) != Some(managed_pricing) {
            write.is_managed_pricing_enabled = Some(managed_pricing);
            changed.push("managedPricing");
        }
    }
    let icon_changed = icon_needs_upload(
        &inputs.icon_file_path,
        &inputs.icon_file_hash,
        Some(&before.as_ref().and_then(|b| b.icon_file_hash.clone())),
    );
    if let (true, Some(path)) = (icon_changed, &inputs.icon_file_path) {
        write.icon = Some(provider.read_file(id, path).await?);
        changed.push("icon");
    }

    let mut icon_asset_id = outputs.icon_asset_id;
    if !changed.is_empty() {
        provider
            .client
            .update_developer_product(universe_id, outputs.product_id, &write)
            .await
            .op(id, "updating the developer product")?;
        log::info!(
            "{id}: updated developer product {} ({})",
            outputs.product_id,
            changed.join(", ")
        );
        if icon_changed {
            // The update answers 204, so the new icon's asset id has to be read back.
            icon_asset_id = match provider
                .client
                .get_developer_product(universe_id, outputs.product_id)
                .await
            {
                Ok(product) => nonzero(product.icon_image_asset_id),
                Err(error) => {
                    log::warn!(
                        "{id}: the icon was updated but its new asset id could not be read: \
                         {error}"
                    );
                    None
                }
            };
        }
    }
    Ok(DeveloperProductOutputs {
        product_id: outputs.product_id,
        icon_asset_id,
    }
    .to_value())
}

/// The one field of the saved inputs a retire needs, readable even when the rest is not.
#[derive(Deserialize)]
struct Named {
    #[serde(default)]
    name: String,
}

pub(crate) async fn delete_product(
    provider: &RobloxProvider,
    prev: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<DeleteOutcome> {
    let id = prev.id.as_str();
    let outputs: DeveloperProductOutputs = parse(id, &prev.outputs)?;
    let universe_id = universe_of(id, deps)?;
    let name = Named::deserialize(&prev.inputs)
        .map(|named| named.name)
        .unwrap_or_default();
    let retired_name = retired_product_name(&name, Utc::now());
    let write = DeveloperProductWrite {
        name: Some(retired_name.clone()),
        is_for_sale: Some(false),
        ..DeveloperProductWrite::default()
    };
    provider
        .client
        .update_developer_product(universe_id, outputs.product_id, &write)
        .await
        .op(id, "retiring the developer product")?;
    log::info!(
        "{id}: took developer product {} off sale and renamed it \"{retired_name}\"",
        outputs.product_id
    );
    Ok(DeleteOutcome::Retired(format!(
        "developer product {} was taken off sale and renamed \"{retired_name}\" (Roblox cannot \
         delete developer products)",
        outputs.product_id
    )))
}

pub(crate) async fn discover_product(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    deps: &DependencyOutputs,
    hints: &ImportHints,
) -> ProviderResult<Option<RemoteResource>> {
    let id = spec.id.as_str();
    let declared: DeveloperProductInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let products = provider
        .client
        .list_developer_products(universe_id)
        .await
        .op(id, "listing developer products")?;
    let matches: Vec<&DeveloperProduct> = products
        .iter()
        .filter(|product| product.name == declared.name)
        .collect();
    let product = match matches.as_slice() {
        [] => return Ok(None),
        [product] => *product,
        many => {
            return Err(ProviderError::InvalidInputs(format!(
                "{id}: {} developer products of experience {universe_id} are named \"{}\" (ids \
                 {}); rename all but one so the right one can be adopted",
                many.len(),
                declared.name,
                join_ids(many.iter().map(|product| product.product_id))
            )))
        }
    };
    let mut inputs = product_inputs(product);
    drop_undeclared(&mut inputs, &spec.inputs, &OPTIONAL_KEYS);
    put_icon_keys(
        &mut inputs,
        declared.icon_file_path.as_ref(),
        declared
            .icon_file_hash
            .as_ref()
            .filter(|_| hints.assume_files_current),
    );
    log::info!("{id}: found developer product {}", product.product_id);
    Ok(Some(RemoteResource {
        inputs,
        outputs: product_outputs(product),
    }))
}

pub(crate) async fn read_product(
    provider: &RobloxProvider,
    state: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<Option<RemoteResource>> {
    let id = state.id.as_str();
    let outputs: DeveloperProductOutputs = parse(id, &state.outputs)?;
    let universe_id = universe_of(id, deps)?;
    let product = provider
        .client
        .get_developer_product(universe_id, outputs.product_id)
        .await
        .op(id, "reading the developer product")?;
    let saved = DeveloperProductInputs::from_value(&state.inputs).ok();
    let mut inputs = product_inputs(&product);
    drop_undeclared(&mut inputs, &state.inputs, &OPTIONAL_KEYS);
    put_icon_keys(
        &mut inputs,
        saved.as_ref().and_then(|s| s.icon_file_path.as_ref()),
        saved.as_ref().and_then(|s| s.icon_file_hash.as_ref()),
    );
    Ok(Some(RemoteResource {
        inputs,
        outputs: DeveloperProductOutputs {
            product_id: outputs.product_id,
            icon_asset_id: nonzero(product.icon_image_asset_id),
        }
        .to_value(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    #[test]
    fn retired_names_carry_a_utc_timestamp_and_fit_the_limit() {
        let now = Utc
            .with_ymd_and_hms(2026, 3, 4, 5, 6, 7)
            .single()
            .expect("valid time");
        assert_eq!(
            retired_product_name("100 Gems", now),
            "zzz_DEPRECATED(20260304050607)_100 Gems"
        );
        let long = retired_product_name(&"é".repeat(60), now);
        assert_eq!(long.chars().count(), PRODUCT_NAME_LIMIT);
        assert!(long.starts_with("zzz_DEPRECATED(20260304050607)_é"));
    }

    #[test]
    fn off_sale_products_report_a_null_price() {
        let mut product = DeveloperProduct {
            product_id: 5,
            name: "Gems".to_owned(),
            description: "d".to_owned(),
            is_for_sale: false,
            ..DeveloperProduct::default()
        };
        assert_eq!(
            product_inputs(&product),
            json!({"name": "Gems", "description": "d", "price": null})
        );
        product.is_for_sale = true;
        product.price_information = Some(neomantle_api::game_passes::PriceInformation {
            default_price_in_robux: Some(99),
            enabled_features: Vec::new(),
        });
        assert_eq!(
            product_inputs(&product),
            json!({"name": "Gems", "description": "d", "price": 99})
        );
    }

    #[test]
    fn off_sale_passes_report_no_price() {
        let pass = GamePass {
            game_pass_id: 3,
            name: "VIP".to_owned(),
            is_for_sale: false,
            price_information: Some(neomantle_api::game_passes::PriceInformation {
                default_price_in_robux: Some(499),
                enabled_features: Vec::new(),
            }),
            ..GamePass::default()
        };
        assert_eq!(
            game_pass_inputs(&pass),
            json!({"name": "VIP", "description": "", "price": null})
        );
    }
}
