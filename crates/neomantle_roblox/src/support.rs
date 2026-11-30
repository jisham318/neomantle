//! Helpers shared by every resource module: typed inputs, dependency lookups, error mapping,
//! projection of remote values onto declared keys, files and the upload creator.

use std::path::Path;

use neomantle_api::{ApiError, Creator, FileContent, OperationAuth};
use neomantle_config::types::{ExperienceOutputs, PlaceOutputs};
use neomantle_config::ResourceData;
use neomantle_core::{kinds, DependencyOutputs, ProviderError, ProviderResult, ResourceState};
use serde_json::{Map, Value};

use crate::RobloxProvider;

/// Roblox's limit on asset display names.
const ASSET_NAME_LIMIT: usize = 50;

/// Parses the JSON inputs or outputs of resource `id` into their typed form.
pub(crate) fn parse<T: ResourceData>(id: &str, value: &Value) -> ProviderResult<T> {
    T::from_value(value).map_err(|error| ProviderError::InvalidInputs(format!("{id}: {error}")))
}

/// Maps an API error to a provider error, naming the resource and the operation.
pub(crate) fn api_error(id: &str, operation: &str, error: ApiError) -> ProviderError {
    match error {
        ApiError::MissingAuth { message, .. } => ProviderError::MissingAuth(message),
        other => ProviderError::Other(anyhow::anyhow!("{id}: {operation} failed: {other}")),
    }
}

/// `result.op(id, "creating the game pass")?` — see [`api_error`].
pub(crate) trait ApiResultExt<T> {
    fn op(self, id: &str, operation: &str) -> ProviderResult<T>;
}

impl<T> ApiResultExt<T> for Result<T, ApiError> {
    fn op(self, id: &str, operation: &str) -> ProviderResult<T> {
        self.map_err(|error| api_error(id, operation, error))
    }
}

/// The outputs of the `experience` dependency (universe id and start place id).
pub(crate) fn experience_of(
    id: &str,
    deps: &DependencyOutputs,
) -> ProviderResult<ExperienceOutputs> {
    let dependency = deps.first_of_kind(kinds::EXPERIENCE).ok_or_else(|| {
        ProviderError::InvalidInputs(format!(
            "{id}: the experience it belongs to is not available (missing `experience` dependency)"
        ))
    })?;
    let outputs: ExperienceOutputs = parse(id, &dependency.outputs)?;
    if outputs.universe_id == 0 {
        return Err(ProviderError::InvalidInputs(format!(
            "{id}: the experience dependency has no universe id"
        )));
    }
    Ok(outputs)
}

/// The universe id of the `experience` dependency.
pub(crate) fn universe_of(id: &str, deps: &DependencyOutputs) -> ProviderResult<u64> {
    Ok(experience_of(id, deps)?.universe_id)
}

/// The place id of the `place` dependency.
pub(crate) fn place_of(id: &str, deps: &DependencyOutputs) -> ProviderResult<u64> {
    let dependency = deps.first_of_kind(kinds::PLACE).ok_or_else(|| {
        ProviderError::InvalidInputs(format!(
            "{id}: the place it belongs to is not available (missing `place` dependency)"
        ))
    })?;
    let outputs: PlaceOutputs = parse(id, &dependency.outputs)?;
    if outputs.place_id == 0 {
        return Err(ProviderError::InvalidInputs(format!(
            "{id}: the place dependency has no place id"
        )));
    }
    Ok(outputs.place_id)
}

/// Keeps only the top-level keys of `full` that `declared` also has. This is what makes an
/// adopted resource compare equal to its config when Roblox already matches: settings the config
/// does not mention are not reported.
pub(crate) fn project(full: Value, declared: &Value) -> Value {
    let (Value::Object(full), Some(declared)) = (full, declared.as_object()) else {
        return Value::Object(Map::new());
    };
    Value::Object(
        full.into_iter()
            .filter(|(key, _)| declared.contains_key(key))
            .collect(),
    )
}

/// Like [`project`], but recursively through nested objects: a nested object in `full` only
/// keeps the keys the corresponding object in `declared` has.
pub(crate) fn project_deep(full: Value, declared: &Value) -> Value {
    match (full, declared) {
        (Value::Object(full), Value::Object(declared)) => Value::Object(
            full.into_iter()
                .filter_map(|(key, value)| {
                    declared
                        .get(&key)
                        .map(|declared| (key, project_deep(value, declared)))
                })
                .collect(),
        ),
        (full, _) => full,
    }
}

/// Removes from `inputs` every one of `keys` that `declared` does not have. Used by `discover`
/// and `read` for optional inputs: a setting the config does not mention is not reported, so it
/// stays unmanaged instead of showing up as a difference.
pub(crate) fn drop_undeclared(inputs: &mut Value, declared: &Value, keys: &[&str]) {
    let Some(map) = inputs.as_object_mut() else {
        return;
    };
    for key in keys {
        if declared.get(key).is_none() {
            map.remove(*key);
        }
    }
}

/// Whether the hard dependency of `kind` is another remote object than the one `prev` was last
/// applied against: its `id_key` output (`universeId`, `placeId`) differs from the recorded one.
/// State that records nothing about its dependencies counts as current (see
/// `ResourceState::applied_dependencies`).
pub(crate) fn dependency_moved(
    prev: &ResourceState,
    deps: &DependencyOutputs,
    kind: &str,
    id_key: &str,
) -> bool {
    let Some(applied) = &prev.applied_dependencies else {
        return false;
    };
    deps.iter()
        .filter(|(_, dependency)| dependency.kind == kind)
        .any(|(id, dependency)| {
            applied.get(id).map(|recorded| recorded.get(id_key))
                != Some(dependency.outputs.get(id_key))
        })
}

/// The inputs an update can compare against: what was last applied to the same remote object.
/// `None` on create, when the previous inputs cannot be read, and when `moved` says the resource
/// now sits on another remote object; every declared value is sent then.
pub(crate) fn applied_inputs<T: ResourceData>(
    prev: Option<&ResourceState>,
    moved: bool,
) -> Option<T> {
    prev.filter(|_| !moved)
        .and_then(|prev| T::from_value(&prev.inputs).ok())
}

/// What an update sends for one optional setting: the declared value when it differs from the
/// one applied before, nothing when it is the same or not declared. `before` is `None` when
/// nothing is known to be applied (see [`applied_inputs`]): every declared value is sent.
///
/// Re-sending an unchanged value is not harmless on Roblox: writing the private server price
/// cancels subscriptions, writing the avatar type can shut servers down.
pub(crate) fn changed<T: Clone + PartialEq>(
    next: &Option<T>,
    before: Option<&Option<T>>,
) -> Option<T> {
    match before {
        Some(before) if before == next => None,
        _ => next.clone(),
    }
}

/// Whether a declared icon has to be uploaded: always when nothing was applied before
/// (`prev_hash` is `None`), otherwise when its hash differs from the one applied before or is
/// unknown.
pub(crate) fn icon_needs_upload(
    path: &Option<String>,
    hash: &Option<String>,
    prev_hash: Option<&Option<String>>,
) -> bool {
    path.is_some()
        && match prev_hash {
            None => true,
            Some(prev_hash) => hash.is_none() || prev_hash != hash,
        }
}

/// Writes the icon keys of imported or refreshed inputs: the local path as declared, and the
/// hash Roblox cannot report (`null` when it is not known to match the local file).
pub(crate) fn put_icon_keys(inputs: &mut Value, path: Option<&String>, hash: Option<&String>) {
    let Some(map) = inputs.as_object_mut() else {
        return;
    };
    map.remove("iconFilePath");
    map.remove("iconFileHash");
    if let Some(path) = path {
        map.insert("iconFilePath".to_owned(), Value::String(path.clone()));
        map.insert(
            "iconFileHash".to_owned(),
            hash.map_or(Value::Null, |hash| Value::String(hash.clone())),
        );
    }
}

/// A display name for an uploaded image: the file stem, cut to Roblox's limit.
pub(crate) fn asset_display_name(file_path: &str) -> String {
    let stem = Path::new(file_path)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("image");
    truncate_chars(stem, ASSET_NAME_LIMIT)
}

/// The first `limit` characters of `text`.
pub(crate) fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

impl RobloxProvider {
    /// Reads a project file named by a `filePath` input.
    pub(crate) async fn read_file(&self, id: &str, file_path: &str) -> ProviderResult<FileContent> {
        let path = self.options.project_dir.join(file_path);
        FileContent::read(&path)
            .await
            .map_err(|error| ProviderError::Other(anyhow::anyhow!("{id}: {error}")))
    }

    /// Whether `operation` can run with the available credentials. Resolves the cookie when the
    /// operation needs one.
    pub(crate) async fn available(&self, operation: &OperationAuth) -> bool {
        self.client.route_for(operation).await.is_available()
    }

    /// Who owns uploads: the configured group, otherwise the user the API key acts as, otherwise
    /// the user the cookie is logged in as. Resolved once.
    pub(crate) async fn creator(&self, id: &str) -> ProviderResult<Creator> {
        if let Some(group_id) = self.options.owner_group_id {
            return Ok(Creator::Group(group_id));
        }
        self.creator
            .get_or_try_init(|| async {
                if let Some(user_id) = self.client.authorized_user_id().await {
                    return Ok(Creator::User(user_id));
                }
                match self.client.authenticated_user().await {
                    Ok(user) if user.id != 0 => Ok(Creator::User(user.id)),
                    Ok(_) => Err(ProviderError::Other(anyhow::anyhow!(
                        "{id}: Roblox did not report the id of the logged-in user"
                    ))),
                    Err(ApiError::MissingAuth { message, .. }) => {
                        Err(ProviderError::MissingAuth(format!(
                            "cannot tell which user owns uploads: the API key did not report the \
                             user it acts as, and {message}"
                        )))
                    }
                    Err(error) => Err(api_error(id, "reading the logged-in user", error)),
                }
            })
            .await
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn project_keeps_declared_top_level_keys_only() {
        let full = json!({"a": 1, "b": {"x": 1, "y": 2}, "c": 3});
        let declared = json!({"a": 9, "b": {"x": 0}});
        assert_eq!(
            project(full.clone(), &declared),
            json!({"a": 1, "b": {"x": 1, "y": 2}})
        );
        assert_eq!(
            project_deep(full, &declared),
            json!({"a": 1, "b": {"x": 1}})
        );
        assert_eq!(project(json!({"a": 1}), &Value::Null), json!({}));
    }

    #[test]
    fn undeclared_optional_keys_are_dropped() {
        let mut inputs = json!({"name": "VIP", "description": "d", "enabled": true});
        drop_undeclared(
            &mut inputs,
            &json!({"name": "x", "enabled": false}),
            &["description", "enabled"],
        );
        assert_eq!(inputs, json!({"name": "VIP", "enabled": true}));
    }

    #[test]
    fn only_changed_and_newly_declared_values_are_sent() {
        // Unchanged: nothing. Changed: the new value. Newly declared: the value.
        assert_eq!(changed(&Some(1), Some(&Some(1))), None);
        assert_eq!(changed(&Some(2), Some(&Some(1))), Some(2));
        assert_eq!(changed(&Some(2), Some(&None)), Some(2));
        // No longer declared: nothing is sent (and nothing is reset).
        assert_eq!(changed(&None::<u8>, Some(&Some(1))), None);
        // Nothing known to be applied: everything declared.
        assert_eq!(changed(&Some(1), None), Some(1));
        assert_eq!(changed(&None::<u8>, None), None);
    }

    #[test]
    fn a_dependency_has_moved_when_its_id_differs_from_the_recorded_one() {
        use neomantle_core::DependencyOutput;
        use std::collections::BTreeMap;

        let deps = |place_id: u64| {
            let mut map = BTreeMap::new();
            map.insert(
                "place_start".to_owned(),
                DependencyOutput {
                    kind: kinds::PLACE.to_owned(),
                    outputs: json!({"placeId": place_id}),
                },
            );
            DependencyOutputs(map)
        };
        let mut prev = ResourceState {
            id: "placeSettings_start".to_owned(),
            kind: kinds::PLACE_SETTINGS.to_owned(),
            inputs: json!({}),
            outputs: json!({}),
            depends_on: Vec::new(),
            applied_dependencies: None,
        };
        // Nothing recorded: assumed current.
        assert!(!dependency_moved(&prev, &deps(2), kinds::PLACE, "placeId"));
        let mut applied = BTreeMap::new();
        applied.insert("place_start".to_owned(), json!({"placeId": 1, "extra": 1}));
        prev.applied_dependencies = Some(applied);
        assert!(!dependency_moved(&prev, &deps(1), kinds::PLACE, "placeId"));
        assert!(dependency_moved(&prev, &deps(2), kinds::PLACE, "placeId"));
        // A dependency that was not recorded at all is not known to be the same object.
        prev.applied_dependencies = Some(BTreeMap::new());
        assert!(dependency_moved(&prev, &deps(1), kinds::PLACE, "placeId"));
    }

    #[test]
    fn icon_upload_decision() {
        let path = Some("icon.png".to_owned());
        let hash = Some("aa".to_owned());
        // Create: always when declared.
        assert!(icon_needs_upload(&path, &hash, None));
        assert!(!icon_needs_upload(&None, &None, None));
        // Update: only when the hash changed or is unknown.
        assert!(!icon_needs_upload(&path, &hash, Some(&hash)));
        assert!(icon_needs_upload(
            &path,
            &hash,
            Some(&Some("bb".to_owned()))
        ));
        assert!(icon_needs_upload(&path, &hash, Some(&None)));
        assert!(icon_needs_upload(&path, &None, Some(&None)));
        assert!(!icon_needs_upload(&None, &None, Some(&hash)));
    }

    #[test]
    fn icon_keys_of_imported_inputs() {
        let mut inputs = json!({"name": "VIP"});
        put_icon_keys(&mut inputs, Some(&"a.png".to_owned()), None);
        assert_eq!(
            inputs,
            json!({"name": "VIP", "iconFilePath": "a.png", "iconFileHash": null})
        );
        put_icon_keys(
            &mut inputs,
            Some(&"a.png".to_owned()),
            Some(&"ff".to_owned()),
        );
        assert_eq!(inputs["iconFileHash"], json!("ff"));
        put_icon_keys(&mut inputs, None, Some(&"ff".to_owned()));
        assert_eq!(inputs, json!({"name": "VIP"}));
    }

    #[test]
    fn display_names_are_file_stems_within_the_limit() {
        assert_eq!(asset_display_name("marketing/icon.png"), "icon");
        assert_eq!(asset_display_name(""), "image");
        let long = format!("{}.png", "x".repeat(80));
        assert_eq!(asset_display_name(&long).chars().count(), 50);
        assert_eq!(truncate_chars("héllo", 2), "hé");
    }
}
