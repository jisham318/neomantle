//! `notification` (experience notification strings).

use neomantle_api::notifications::NotificationString;
use neomantle_config::types::{NotificationInputs, NotificationOutputs};
use neomantle_config::ResourceData;
use neomantle_core::{
    DeleteOutcome, DependencyOutputs, ProviderError, ProviderResult, RemoteResource, ResourceSpec,
    ResourceState,
};
use serde_json::Value;

use crate::support::{parse, universe_of, ApiResultExt};
use crate::RobloxProvider;

fn remote(notification: &NotificationString, id: &str) -> RemoteResource {
    RemoteResource {
        inputs: NotificationInputs {
            name: notification.name.clone(),
            content: notification.content.clone(),
        }
        .to_value(),
        outputs: NotificationOutputs { id: id.to_owned() }.to_value(),
    }
}

pub(crate) async fn create_notification(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: NotificationInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let notification_id = provider
        .client
        .create_notification(universe_id, &inputs.name, &inputs.content)
        .await
        .op(id, "creating the notification string")?;
    log::info!(
        "{id}: created notification string {notification_id} \"{}\"",
        inputs.name
    );
    Ok(NotificationOutputs {
        id: notification_id,
    }
    .to_value())
}

pub(crate) async fn update_notification(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    prev: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: NotificationInputs = parse(id, &spec.inputs)?;
    let outputs: NotificationOutputs = parse(id, &prev.outputs)?;
    let universe_id = universe_of(id, deps)?;
    // Previous inputs that cannot be read mean "unknown": everything is sent.
    let before = NotificationInputs::from_value(&prev.inputs).ok();
    let name = (before.as_ref().map(|b| &b.name) != Some(&inputs.name)).then_some(&inputs.name);
    let content =
        (before.as_ref().map(|b| &b.content) != Some(&inputs.content)).then_some(&inputs.content);
    if name.is_some() || content.is_some() {
        provider
            .client
            .update_notification(
                universe_id,
                &outputs.id,
                name.map(String::as_str),
                content.map(String::as_str),
            )
            .await
            .op(id, "updating the notification string")?;
        log::info!(
            "{id}: updated notification string {} ({})",
            outputs.id,
            match (name.is_some(), content.is_some()) {
                (true, true) => "name, content",
                (true, false) => "name",
                _ => "content",
            }
        );
    }
    Ok(outputs.to_value())
}

pub(crate) async fn delete_notification(
    provider: &RobloxProvider,
    prev: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<DeleteOutcome> {
    let id = prev.id.as_str();
    let outputs: NotificationOutputs = parse(id, &prev.outputs)?;
    let universe_id = universe_of(id, deps)?;
    provider
        .client
        .archive_notification(universe_id, &outputs.id)
        .await
        .op(id, "archiving the notification string")?;
    log::info!("{id}: archived notification string {}", outputs.id);
    Ok(DeleteOutcome::Retired(format!(
        "notification string {} was archived (Roblox cannot delete notification strings)",
        outputs.id
    )))
}

pub(crate) async fn discover_notification(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    deps: &DependencyOutputs,
) -> ProviderResult<Option<RemoteResource>> {
    let id = spec.id.as_str();
    let declared: NotificationInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let all = provider
        .client
        .list_notifications(universe_id)
        .await
        .op(id, "listing notification strings")?;
    let matches: Vec<&NotificationString> = all
        .iter()
        .filter(|notification| notification.name == declared.name)
        .collect();
    match matches.as_slice() {
        [] => Ok(None),
        [notification] => {
            log::info!("{id}: found notification string {}", notification.id);
            Ok(Some(remote(notification, &notification.id)))
        }
        many => Err(ProviderError::InvalidInputs(format!(
            "{id}: {} notification strings of experience {universe_id} are named \"{}\" (ids \
             {}); rename all but one so the right one can be adopted",
            many.len(),
            declared.name,
            many.iter()
                .map(|notification| notification.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

pub(crate) async fn read_notification(
    provider: &RobloxProvider,
    state: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<Option<RemoteResource>> {
    let id = state.id.as_str();
    let outputs: NotificationOutputs = parse(id, &state.outputs)?;
    let universe_id = universe_of(id, deps)?;
    let notification = provider
        .client
        .get_notification(universe_id, &outputs.id)
        .await
        .op(id, "reading the notification string")?;
    Ok(Some(remote(&notification, &outputs.id)))
}
