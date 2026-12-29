//! What every command starts with: the resolved project, its state backend, the provider.

use std::collections::HashSet;
use std::sync::Arc;

use anyhow::Context;
use neomantle_api::RobloxClient;
use neomantle_config::{
    build_desired_filtered, load_project_filtered, process_env, RemoteStateConfig, Resolution,
    ResolvedProject, StateConfig, TargetSection,
};
use neomantle_core::{kinds, resource_id, ResourceSpec, ResourceState, SINGLETON};
use neomantle_engine::{LocalBackend, S3Backend, S3Config, StateBackend, StateSession};
use neomantle_roblox::{ProviderOptions, RobloxProvider};

use crate::cli::ProjectArgs;
use crate::credentials::{self, CredentialSources};
use crate::term;

/// Loads the config and resolves the environment. `None` means no environment matches the
/// current branch: that was reported, and the command has nothing to do (exit 0).
pub fn load(args: &ProjectArgs) -> anyhow::Result<Option<ResolvedProject>> {
    load_filtered(args, None)
}

/// Like [`load`], but validates only the target sections in `only` (plus `codegen`).
pub fn load_filtered(
    args: &ProjectArgs,
    only: Option<&[TargetSection]>,
) -> anyhow::Result<Option<ResolvedProject>> {
    match load_project_filtered(&args.project, args.environment.as_deref(), only)? {
        Resolution::Resolved(project) => {
            term::note(&format!(
                "Project {} (environment {})",
                project.config_path.display(),
                project.environment_label
            ));
            Ok(Some(*project))
        }
        Resolution::NoEnvironment { branch } => {
            term::note(&format!(
                "No environment in the config matches the current git branch `{branch}`; nothing \
                 to do. Pass --environment <label> to pick one."
            ));
            Ok(None)
        }
    }
}

pub fn s3_config(remote: &RemoteStateConfig) -> S3Config {
    S3Config {
        region: remote.region.clone(),
        bucket: remote.bucket.clone(),
        key: remote.key.clone(),
        endpoint: remote.endpoint.clone(),
    }
}

/// The state backend the config asks for.
pub fn backend(project: &ResolvedProject) -> anyhow::Result<Box<dyn StateBackend>> {
    Ok(match &project.state {
        StateConfig::Local => Box::new(LocalBackend::new(&project.project_dir, None)),
        StateConfig::LocalKey(key) => {
            Box::new(LocalBackend::new(&project.project_dir, Some(key.as_str())))
        }
        StateConfig::Remote(remote) => {
            Box::new(S3Backend::new(s3_config(remote)).context("cannot use the remote state")?)
        }
    })
}

/// Reads the environment's resources without locking, for commands that change nothing.
/// Returns them with the backend's location, for messages.
pub async fn read_state(project: &ResolvedProject) -> anyhow::Result<(Vec<ResourceState>, String)> {
    let backend = backend(project)?;
    let location = backend.location();
    let file = backend.load().await?.unwrap_or_default();
    Ok((
        file.resources(&project.environment_label).to_vec(),
        location,
    ))
}

/// Locks and loads the state for a command that changes it.
pub async fn open_session(project: &ResolvedProject) -> anyhow::Result<StateSession> {
    let backend = backend(project)?;
    Ok(StateSession::open(backend, project.environment_label.clone()).await?)
}

/// The resources the config asks for. Hashes every file the config references.
pub fn desired(project: &ResolvedProject) -> anyhow::Result<Vec<ResourceSpec>> {
    desired_filtered(project, None)
}

/// Like [`desired`], but only builds specs for the sections in `only`.
pub fn desired_filtered(
    project: &ResolvedProject,
    only: Option<&[TargetSection]>,
) -> anyhow::Result<Vec<ResourceSpec>> {
    Ok(build_desired_filtered(project, &process_env, only)?)
}

/// The `neomantle_core::kinds` constants belonging to the given target sections.
pub fn allowed_kinds(sections: &[TargetSection]) -> HashSet<&'static str> {
    sections
        .iter()
        .flat_map(|section| section.resource_kinds().iter().copied())
        .collect()
}

/// The credentials found for a project, and the client and provider built on them.
pub struct Roblox {
    pub sources: CredentialSources,
    pub client: RobloxClient,
    pub provider: RobloxProvider,
}

pub fn provider_options(project: &ResolvedProject, allow_purchases: bool) -> ProviderOptions {
    ProviderOptions {
        project_dir: project.project_dir.clone(),
        owner_group_id: project.owner.group_id(),
        payment_source: project.payment_source(),
        allow_purchases,
        env: Arc::new(process_env),
    }
}

/// Picks the credentials and builds the client and provider. Makes no request, and does not
/// look for a Roblox Studio login (that happens only if an operation needs a cookie).
pub fn connect(project: &ResolvedProject, allow_purchases: bool) -> anyhow::Result<Roblox> {
    let sources = credentials::select(&project.auth, &process_env);
    let client = sources.client()?;
    let provider = RobloxProvider::new(client.clone(), provider_options(project, allow_purchases));
    Ok(Roblox {
        sources,
        client,
        provider,
    })
}

fn experience(resources: &[ResourceState]) -> Option<&ResourceState> {
    let id = resource_id(kinds::EXPERIENCE, SINGLETON);
    resources.iter().find(|resource| resource.id == id)
}

/// The experience's universe id, when the state has one.
pub fn universe_id(resources: &[ResourceState]) -> Option<u64> {
    experience(resources)?.outputs.get("universeId")?.as_u64()
}

/// The experience's start place id, when the state has one.
pub fn start_place_id(resources: &[ResourceState]) -> Option<u64> {
    experience(resources)?.outputs.get("startPlaceId")?.as_u64()
}

/// `1 resource`, `3 resources`.
pub fn count(n: usize, singular: &str) -> String {
    if n == 1 {
        format!("1 {singular}")
    } else {
        format!("{n} {singular}s")
    }
}

#[cfg(test)]
pub mod test_support {
    use neomantle_core::ResourceState;
    use serde_json::Value;

    pub fn state(id: &str, kind: &str, inputs: Value, outputs: Value) -> ResourceState {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "kind": kind,
            "inputs": inputs,
            "outputs": outputs,
        }))
        .unwrap()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::test_support::state;
    use super::*;

    #[test]
    fn ids_come_from_the_experience_entry_only() {
        let resources = vec![
            state("place_start", "place", json!({}), json!({"placeId": 2})),
            state(
                "experience_singleton",
                "experience",
                json!({}),
                json!({"universeId": 4000000001u64, "startPlaceId": 50000000000001u64}),
            ),
        ];
        assert_eq!(universe_id(&resources), Some(4000000001));
        assert_eq!(start_place_id(&resources), Some(50000000000001));
        assert_eq!(universe_id(&resources[..1]), None);
        // A hand-edited state with the wrong type is "unknown", not a crash.
        let odd = vec![state(
            "experience_singleton",
            "experience",
            json!({}),
            json!({"universeId": "12"}),
        )];
        assert_eq!(universe_id(&odd), None);
    }

    #[test]
    fn counts_are_pluralised() {
        assert_eq!(count(0, "resource"), "0 resources");
        assert_eq!(count(1, "resource"), "1 resource");
        assert_eq!(count(2, "resource"), "2 resources");
    }
}
