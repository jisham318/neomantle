//! `secret` (experience secrets, read in game with `HttpService:GetSecret`).
//!
//! The value comes from an environment variable at apply time, is sealed with the experience's
//! public key and is never logged or stored; state only holds its hash.

use neomantle_api::secrets::{self, Secret};
use neomantle_config::types::SecretInputs;
use neomantle_config::ResourceData;
use neomantle_core::{
    DeleteOutcome, DependencyOutputs, ImportHints, ProviderError, ProviderResult, RemoteResource,
    ResourceSpec, ResourceState,
};
use serde_json::{json, Value};

use crate::support::{api_error, parse, universe_of, ApiResultExt};
use crate::RobloxProvider;

/// The sealed value and the id of the key it was sealed with.
async fn seal_value(
    provider: &RobloxProvider,
    id: &str,
    universe_id: u64,
    inputs: &SecretInputs,
) -> ProviderResult<(String, String)> {
    let value = (provider.options.env)(&inputs.env)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            ProviderError::InvalidInputs(format!(
                "{id}: environment variable `{}` is not set; it holds the value of secret `{}`",
                inputs.env, inputs.name
            ))
        })?;
    let key = provider
        .client
        .get_secrets_public_key(universe_id)
        .await
        .op(id, "reading the secrets public key")?;
    let sealed =
        secrets::seal(&key.public_key, value.as_bytes()).op(id, "encrypting the secret value")?;
    Ok((sealed, key.key_id))
}

/// Create (`prev` is `None`) and update. Roblox answers 409 to a create of an existing secret
/// and 404 to an update of a missing one, and either way the declared value is what should end
/// up there.
///
/// An update whose value is not available on this machine (`valueHash` is `null`: the
/// environment variable is unset) leaves the secret alone instead of failing the deploy.
pub(crate) async fn apply_secret(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    prev: Option<&ResourceState>,
    deps: &DependencyOutputs,
) -> ProviderResult<Value> {
    let id = spec.id.as_str();
    let inputs: SecretInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let name = inputs.name.as_str();

    if let (Some(prev), None) = (prev, &inputs.value_hash) {
        // Previous inputs that cannot be read mean the domain is not known to be applied.
        let domain_applied = SecretInputs::from_value(&prev.inputs)
            .is_ok_and(|before| before.domain == inputs.domain);
        if !domain_applied {
            // Roblox takes a new domain only together with the value (the update replaces
            // content, key id and domain as one), so this cannot be done without the variable.
            return Err(ProviderError::InvalidInputs(format!(
                "{id}: the domain of secret `{name}` changed, and Roblox only accepts a new \
                 domain together with the secret's value, but environment variable `{}` is not \
                 set; set it to apply the change",
                inputs.env
            )));
        }
        log::info!(
            "{id}: environment variable `{}` is not set, so secret `{name}` of experience \
             {universe_id} is left as it is",
            inputs.env
        );
        return Ok(prev.outputs.clone());
    }

    let (sealed, key_id) = seal_value(provider, id, universe_id, &inputs).await?;
    let client = &provider.client;
    let domain = inputs.domain.as_deref();

    let create = || client.create_secret(universe_id, name, &sealed, &key_id, domain);
    let update = || client.update_secret(universe_id, name, &sealed, &key_id, domain);
    if prev.is_some() {
        match update().await {
            Ok(_) => log::info!("{id}: updated secret `{name}` of experience {universe_id}"),
            Err(error) if error.is_not_found() => {
                create().await.op(id, "creating the secret")?;
                log::info!(
                    "{id}: secret `{name}` was gone from experience {universe_id}; created it \
                     again"
                );
            }
            Err(error) => return Err(api_error(id, "updating the secret", error)),
        }
    } else {
        match create().await {
            Ok(_) => log::info!("{id}: created secret `{name}` in experience {universe_id}"),
            Err(error) if error.is_conflict() => {
                update().await.op(id, "updating the secret")?;
                log::info!(
                    "{id}: secret `{name}` already existed in experience {universe_id}; updated \
                     it"
                );
            }
            Err(error) => return Err(api_error(id, "creating the secret", error)),
        }
    }
    Ok(json!({}))
}

pub(crate) async fn delete_secret(
    provider: &RobloxProvider,
    prev: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<DeleteOutcome> {
    let id = prev.id.as_str();
    let inputs: SecretInputs = parse(id, &prev.inputs)?;
    let universe_id = universe_of(id, deps)?;
    match provider
        .client
        .delete_secret(universe_id, &inputs.name)
        .await
    {
        Ok(()) => log::info!(
            "{id}: deleted secret `{}` from experience {universe_id}",
            inputs.name
        ),
        Err(error) if error.is_not_found() => log::info!(
            "{id}: secret `{}` was already gone from experience {universe_id}",
            inputs.name
        ),
        Err(error) => return Err(api_error(id, "deleting the secret", error)),
    }
    Ok(DeleteOutcome::Deleted)
}

async fn find_secret(
    provider: &RobloxProvider,
    id: &str,
    universe_id: u64,
    name: &str,
) -> ProviderResult<Option<Secret>> {
    let all = provider
        .client
        .list_secrets(universe_id)
        .await
        .op(id, "listing secrets")?;
    Ok(all.into_iter().find(|secret| secret.id == name))
}

/// The inputs of a secret that exists remotely. `value_hash` is what is known about its value
/// (Roblox never gives a value back); the domain is only reported when `declared` manages it.
fn remote_inputs(secret: &Secret, declared: &SecretInputs, value_hash: Option<String>) -> Value {
    SecretInputs {
        name: declared.name.clone(),
        env: declared.env.clone(),
        value_hash,
        domain: declared
            .domain
            .as_ref()
            .and_then(|_| secret.domain.clone().filter(|domain| !domain.is_empty())),
    }
    .to_value()
}

pub(crate) async fn discover_secret(
    provider: &RobloxProvider,
    spec: &ResourceSpec,
    deps: &DependencyOutputs,
    hints: &ImportHints,
) -> ProviderResult<Option<RemoteResource>> {
    let id = spec.id.as_str();
    let declared: SecretInputs = parse(id, &spec.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let Some(secret) = find_secret(provider, id, universe_id, &declared.name).await? else {
        return Ok(None);
    };
    log::info!("{id}: found secret `{}`", declared.name);
    let value_hash = declared
        .value_hash
        .clone()
        .filter(|_| hints.assume_files_current);
    Ok(Some(RemoteResource {
        inputs: remote_inputs(&secret, &declared, value_hash),
        outputs: json!({}),
    }))
}

pub(crate) async fn read_secret(
    provider: &RobloxProvider,
    state: &ResourceState,
    deps: &DependencyOutputs,
) -> ProviderResult<Option<RemoteResource>> {
    let id = state.id.as_str();
    let saved: SecretInputs = parse(id, &state.inputs)?;
    let universe_id = universe_of(id, deps)?;
    let Some(secret) = find_secret(provider, id, universe_id, &saved.name).await? else {
        // `read` has no way to say "gone" (`None` means "cannot be read, keep the state"). The
        // closest it can report is a secret with no known value and no domain: that never
        // equals a declared value, so the next deploy that has the value writes it, and the
        // write creates the secret again.
        log::warn!(
            "{id}: secret `{}` no longer exists in experience {universe_id}; the next deploy \
             that has its value creates it again",
            saved.name
        );
        return Ok(Some(RemoteResource {
            inputs: SecretInputs {
                name: saved.name.clone(),
                env: saved.env.clone(),
                value_hash: None,
                domain: None,
            }
            .to_value(),
            outputs: json!({}),
        }));
    };
    Ok(Some(RemoteResource {
        inputs: remote_inputs(&secret, &saved, saved.value_hash.clone()),
        outputs: json!({}),
    }))
}
