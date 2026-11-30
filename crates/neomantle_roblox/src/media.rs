//! `experienceIcon` and `experienceThumbnails`.

use std::collections::BTreeMap;

use neomantle_api::assets::AssetPreview;
use neomantle_config::types::{
    ExperienceIconInputs, ExperienceIconOutputs, ExperienceThumbnailsInputs,
    ExperienceThumbnailsOutputs,
};
use neomantle_config::{sha256_hex, ResourceData};
use neomantle_core::{DependencyOutputs, ProviderResult, ResourceSpec, ResourceState};
use serde_json::Value;

use crate::support::{asset_display_name, experience_of, parse, ApiResultExt};
use crate::RobloxProvider;

pub(crate) async fn apply_icon(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: ExperienceIconInputs = parse(id, &spec.inputs)?;
    let experience = experience_of(id, deps)?;
    let owner = provider.creator(id).await?;
    let file = provider.read_file(id, &inputs.file_path).await?;
    let asset_id = provider
        .client
        .set_experience_icon(
            experience.universe_id,
            experience.start_place_id,
            owner,
            &asset_display_name(&inputs.file_path),
            &file,
        )
        .await
        .op(id, "setting the experience icon")?;
    log::info!(
        "{id}: set the icon of experience {} to {} (asset {asset_id})",
        experience.universe_id,
        inputs.file_path
    );
    Ok(ExperienceIconOutputs { asset_id }.to_value())
}

/// Uploads the thumbnails that were not uploaded before and sets the complete ordered list.
/// `prev` is the previous state on update.
pub(crate) async fn apply_thumbnails(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    prev: Option<&ResourceState>,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: ExperienceThumbnailsInputs = parse(id, &spec.inputs)?;
    let experience = experience_of(id, deps)?;
    let owner = provider.creator(id).await?;
    // Outputs that cannot be read (older or damaged state) only cost a re-upload.
    let known: BTreeMap<String, u64> = prev
        .and_then(|prev| ExperienceThumbnailsOutputs::from_value(&prev.outputs).ok())
        .map(|outputs| outputs.asset_ids)
        .unwrap_or_default();

    let mut asset_ids: BTreeMap<String, u64> = BTreeMap::new();
    let mut previews = Vec::with_capacity(inputs.thumbnails.len());
    let mut uploaded = 0usize;
    for thumbnail in &inputs.thumbnails {
        // Read the file only when it has to be hashed or uploaded.
        let mut file = None;
        let hash = match &thumbnail.file_hash {
            Some(hash) => hash.clone(),
            None => {
                let content = provider.read_file(id, &thumbnail.file_path).await?;
                let hash = sha256_hex(&content.bytes);
                file = Some(content);
                hash
            }
        };
        let asset_id = match asset_ids.get(&hash).or_else(|| known.get(&hash)) {
            Some(asset_id) => *asset_id,
            None => {
                let content = match file {
                    Some(content) => content,
                    None => provider.read_file(id, &thumbnail.file_path).await?,
                };
                let asset_id = provider
                    .client
                    .upload_experience_thumbnail(
                        experience.universe_id,
                        owner,
                        &asset_display_name(&thumbnail.file_path),
                        &content,
                    )
                    .await
                    .op(id, "uploading a thumbnail")?;
                log::info!(
                    "{id}: uploaded thumbnail {} (asset {asset_id})",
                    thumbnail.file_path
                );
                uploaded += 1;
                asset_id
            }
        };
        asset_ids.insert(hash, asset_id);
        previews.push(AssetPreview::new(asset_id, thumbnail.alt_text.clone()));
    }

    provider
        .client
        .set_experience_thumbnails(
            experience.universe_id,
            experience.start_place_id,
            owner,
            &previews,
        )
        .await
        .op(id, "setting the experience thumbnails")?;
    log::info!(
        "{id}: set {} thumbnail(s) on experience {} ({uploaded} uploaded, {} reused)",
        previews.len(),
        experience.universe_id,
        previews.len() - uploaded.min(previews.len())
    );
    Ok(ExperienceThumbnailsOutputs { asset_ids }.to_value())
}
