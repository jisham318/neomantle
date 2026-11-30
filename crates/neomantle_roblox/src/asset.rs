//! `asset` and `assetAlias`.

use neomantle_api::asset_aliases::AssetAlias;
use neomantle_api::assets::{self as api, AssetMetadataUpdate, CreateAssetRequest};
use neomantle_api::ops;
use neomantle_config::types::{
    AssetAliasInputs, AssetAliasOutputs, AssetInputs, AssetOutputs, AssetType,
};
use neomantle_config::ResourceData;
use neomantle_core::{
    kinds, DeleteOutcome, DependencyOutputs, ProviderError, ProviderResult, RemoteResource,
    ResourceSpec, ResourceState,
};
use serde_json::Value;

use crate::support::{api_error, parse, universe_of, ApiResultExt};
use crate::RobloxProvider;

// ------------------------------------------------------------------------------------ asset

fn api_asset_type(asset_type: AssetType) -> api::AssetType {
    match asset_type {
        // `Image`, not `Decal`: the id is what goes into texture and image properties.
        AssetType::Image => api::AssetType::Image,
        AssetType::Audio => api::AssetType::Audio,
        AssetType::Model => api::AssetType::Model,
        AssetType::Video => api::AssetType::Video,
    }
}

/// DESIGN §6.1: the content of images, audio and video is immutable, so a new file or a new
/// type means a new asset; models are updated in place.
pub(crate) fn asset_requires_replace(prev_inputs: &Value, next_inputs: &Value) -> bool {
    let (Ok(prev), Ok(next)) = (
        AssetInputs::from_value(prev_inputs),
        AssetInputs::from_value(next_inputs),
    ) else {
        // Inputs that cannot be read cannot be updated in place either.
        return prev_inputs != next_inputs;
    };
    if prev.asset_type != next.asset_type {
        return true;
    }
    next.asset_type != AssetType::Model && prev.file_hash != next.file_hash
}

/// The upload fee an asset upload accepts: nothing, unless purchases are allowed (then Roblox
/// charges whatever the fee is).
pub(crate) fn expected_upload_price(allow_purchases: bool) -> Option<u64> {
    if allow_purchases {
        None
    } else {
        Some(0)
    }
}

pub(crate) async fn create_asset(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: AssetInputs = parse(id, &spec.inputs)?;
    let creator = provider.creator(id).await?;
    let file = provider.read_file(id, &inputs.file_path).await?;
    let mut request = CreateAssetRequest::new(
        api_asset_type(inputs.asset_type),
        inputs.name.clone(),
        String::new(),
        creator,
    );
    // Without --allow-purchases the upload must be free: Roblox then refuses an upload that
    // has a fee instead of charging it. "No Robux by surprise" does not rest on a default.
    request.expected_price = expected_upload_price(provider.options.allow_purchases);
    let asset = provider
        .client
        .create_asset(&request, &file)
        .await
        .op(id, "uploading the asset")?;
    let asset_id = asset.id().filter(|id| *id != 0).ok_or_else(|| {
        ProviderError::Other(anyhow::anyhow!(
            "{id}: Roblox finished the upload but did not report an asset id"
        ))
    })?;
    log::info!(
        "{id}: uploaded {} as {} asset {asset_id} \"{}\"",
        inputs.file_path,
        inputs.asset_type.as_str(),
        inputs.name
    );
    Ok(AssetOutputs { asset_id }.to_value())
}

pub(crate) async fn update_asset(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    prev: &ResourceState,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: AssetInputs = parse(id, &spec.inputs)?;
    let outputs: AssetOutputs = parse(id, &prev.outputs)?;
    let before = AssetInputs::from_value(&prev.inputs).ok();
    let content_changed = before.as_ref().map(|b| &b.file_hash) != Some(&inputs.file_hash)
        || inputs.file_hash.is_none();
    let name_changed = before.as_ref().map(|b| &b.name) != Some(&inputs.name);

    if content_changed && inputs.asset_type != AssetType::Model {
        // The engine replaces these instead (see `asset_requires_replace`).
        return Err(ProviderError::Unsupported(format!(
            "{id}: the content of {} asset {} cannot be changed in place; it has to be replaced \
             by a new asset",
            inputs.asset_type.as_str(),
            outputs.asset_id
        )));
    }
    if !content_changed && !name_changed {
        return Ok(outputs.to_value());
    }

    let owner = provider.creator(id).await?.scope_target();
    if content_changed {
        let file = provider.read_file(id, &inputs.file_path).await?;
        provider
            .client
            .update_asset_content(outputs.asset_id, &file, owner)
            .await
            .op(id, "uploading the new asset content")?;
        log::info!(
            "{id}: uploaded {} as a new version of model asset {}",
            inputs.file_path,
            outputs.asset_id
        );
    }
    if name_changed {
        let update = AssetMetadataUpdate {
            display_name: Some(inputs.name.clone()),
            ..AssetMetadataUpdate::default()
        };
        provider
            .client
            .update_asset_metadata(outputs.asset_id, &update, owner)
            .await
            .op(id, "renaming the asset")?;
        log::info!(
            "{id}: renamed asset {} to \"{}\"",
            outputs.asset_id,
            inputs.name
        );
    }
    Ok(outputs.to_value())
}

// ------------------------------------------------------------------------------- assetAlias

/// The asset id of the `asset` dependency.
fn asset_of(id: &str, deps: &DependencyOutputs) -> ProviderResult<u64> {
    let dependency = deps.first_of_kind(kinds::ASSET).ok_or_else(|| {
        ProviderError::InvalidInputs(format!(
            "{id}: the asset it names is not available (missing `asset` dependency)"
        ))
    })?;
    let outputs: AssetOutputs = parse(id, &dependency.outputs)?;
    Ok(outputs.asset_id)
}

/// The alias name as it exists on Roblox: the saved output, or the saved input for state
/// written without outputs.
fn saved_alias_name(prev: &ResourceState) -> ProviderResult<String> {
    if let Ok(outputs) = AssetAliasOutputs::from_value(&prev.outputs) {
        return Ok(outputs.name);
    }
    let inputs: AssetAliasInputs = parse(&prev.id, &prev.inputs)?;
    Ok(inputs.name)
}

/// Every alias of the experience (cookie only, like every alias call).
async fn list_aliases(
    provider: &RobloxProvider,
    id: &str,
    universe_id: u64,
) -> ProviderResult<Vec<AssetAlias>> {
    provider
        .client
        .list_asset_aliases(universe_id)
        .await
        .op(id, "listing asset aliases")
}

/// Creates the alias, or takes over one of that name that already exists. `import` never adopts
/// an alias (its asset cannot be discovered), so on the first deploy after an import the name is
/// usually taken already: a plain create would then fail or add a second alias of that name.
pub(crate) async fn create_alias(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: AssetAliasInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let asset_id = asset_of(id, deps)?;
    let existing = list_aliases(provider, id, universe_id)
        .await?
        .into_iter()
        .find(|alias| alias.name == inputs.name);
    match existing {
        Some(alias) if alias.target_id == Some(asset_id) => {
            log::info!(
                "{id}: alias \"{}\" already points at asset {asset_id} in experience \
                 {universe_id}",
                inputs.name
            );
        }
        Some(alias) => {
            provider
                .client
                .update_asset_alias(universe_id, asset_id, &inputs.name, &inputs.name)
                .await
                .op(id, "pointing the existing asset alias at the asset")?;
            log::info!(
                "{id}: alias \"{}\" already existed in experience {universe_id} ({}); it now \
                 points at asset {asset_id}",
                inputs.name,
                match alias.target_id {
                    Some(target) => format!("for asset {target}"),
                    None => "with no readable target".to_owned(),
                }
            );
        }
        None => {
            provider
                .client
                .create_asset_alias(universe_id, asset_id, &inputs.name)
                .await
                .op(id, "creating the asset alias")?;
            log::info!(
                "{id}: created alias \"{}\" for asset {asset_id} in experience {universe_id}",
                inputs.name
            );
        }
    }
    Ok(AssetAliasOutputs { name: inputs.name }.to_value())
}

pub(crate) async fn update_alias(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    prev: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: AssetAliasInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let asset_id = asset_of(id, deps)?;
    let previous_name = saved_alias_name(prev)?;
    provider
        .client
        .update_asset_alias(universe_id, asset_id, &previous_name, &inputs.name)
        .await
        .op(id, "updating the asset alias")?;
    log::info!(
        "{id}: alias \"{previous_name}\" is now \"{}\" for asset {asset_id}",
        inputs.name
    );
    Ok(AssetAliasOutputs { name: inputs.name }.to_value())
}

/// Deletes the alias, but only while it still points at the asset this entry made it for.
/// Roblox deletes aliases by name, and the name may have a new owner by now: when a file is
/// swapped (`logo.png` becomes `logo.jpg`, same alias name) the new entry claims the name before
/// this delete runs.
pub(crate) async fn delete_alias(
    provider: &RobloxProvider,
    prev: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<DeleteOutcome> {
    let id = prev.id.as_str();
    let universe_id = universe_of(id, deps)?;
    let name = saved_alias_name(prev)?;
    let Some(asset_id) = asset_of(id, deps).ok().filter(|asset_id| *asset_id != 0) else {
        return Ok(DeleteOutcome::Forgotten(format!(
            "alias \"{name}\" is left as it is: the state does not say which asset it was made \
             for, so it cannot be told apart from an alias of the same name made since"
        )));
    };
    let targets: Vec<Option<u64>> = list_aliases(provider, id, universe_id)
        .await?
        .into_iter()
        .filter(|alias| alias.name == name)
        .map(|alias| alias.target_id)
        .collect();
    if targets.is_empty() {
        return Ok(DeleteOutcome::Forgotten(format!(
            "alias \"{name}\" no longer exists in experience {universe_id}"
        )));
    }
    if targets.iter().any(|target| *target != Some(asset_id)) {
        return Ok(DeleteOutcome::Forgotten(format!(
            "alias \"{name}\" is left as it is: it no longer points at asset {asset_id}, so it \
             belongs to something else now"
        )));
    }
    match provider.client.delete_asset_alias(universe_id, &name).await {
        Ok(()) => log::info!("{id}: deleted alias \"{name}\" from experience {universe_id}"),
        Err(error) if error.is_not_found() => {
            log::info!("{id}: alias \"{name}\" was already gone from experience {universe_id}");
        }
        Err(error) => return Err(api_error(id, "deleting the asset alias", error)),
    }
    Ok(DeleteOutcome::Deleted)
}

pub(crate) async fn discover_alias(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    deps: &DependencyOutputs,
) -> ProviderResult<Option<RemoteResource>> {
    let id = spec.id.as_str();
    let inputs: AssetAliasInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    if !provider.available(&ops::ASSET_ALIASES).await {
        log::warn!(
            "{id}: asset aliases can only be read with a .ROBLOSECURITY cookie and none is \
             available; the alias was not looked up"
        );
        return Ok(None);
    }
    let aliases = list_aliases(provider, id, universe_id).await?;
    let Some(alias) = aliases.iter().find(|alias| alias.name == inputs.name) else {
        return Ok(None);
    };
    log::info!("{id}: found alias \"{}\"", alias.name);
    Ok(Some(RemoteResource {
        inputs: AssetAliasInputs {
            name: alias.name.clone(),
        }
        .to_value(),
        outputs: AssetAliasOutputs {
            name: alias.name.clone(),
        }
        .to_value(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn inputs(asset_type: &str, hash: &str) -> Value {
        json!({"filePath": "a/b.x", "fileHash": hash, "assetType": asset_type, "name": "b"})
    }

    #[test]
    fn uploads_are_free_unless_purchases_are_allowed() {
        assert_eq!(expected_upload_price(false), Some(0));
        assert_eq!(expected_upload_price(true), None);
    }

    #[test]
    fn replace_rules() {
        for immutable in ["image", "audio", "video"] {
            assert!(asset_requires_replace(
                &inputs(immutable, "aa"),
                &inputs(immutable, "bb")
            ));
            assert!(!asset_requires_replace(
                &inputs(immutable, "aa"),
                &inputs(immutable, "aa")
            ));
        }
        // Models update in place.
        assert!(!asset_requires_replace(
            &inputs("model", "aa"),
            &inputs("model", "bb")
        ));
        // A type change is always a new asset.
        assert!(asset_requires_replace(
            &inputs("model", "aa"),
            &inputs("image", "aa")
        ));
        assert!(asset_requires_replace(
            &inputs("image", "aa"),
            &inputs("model", "aa")
        ));
        // A rename alone is not.
        let mut renamed = inputs("image", "aa");
        renamed["name"] = json!("other");
        assert!(!asset_requires_replace(&inputs("image", "aa"), &renamed));
    }
}
