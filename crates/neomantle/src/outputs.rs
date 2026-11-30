//! The shapes `neomantle outputs` prints (docs/DESIGN.md section 8).

use neomantle_core::{kinds, ResourceState};
use serde_json::{Map, Value};

/// The part of a resource id after `<kind>_`: the label from the config, or for assets the file
/// path.
fn label(resource: &ResourceState) -> &str {
    resource
        .id
        .strip_prefix(resource.kind.as_str())
        .and_then(|rest| rest.strip_prefix('_'))
        .unwrap_or(&resource.id)
}

fn outputs_object(resource: &ResourceState) -> Map<String, Value> {
    match &resource.outputs {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    }
}

/// Outputs grouped by config section:
///
/// ```json
/// {"experience": {"universeId": 1, "startPlaceId": 2},
///  "places": {"start": {"placeId": 2, "version": 7}},
///  "passes": {}, "products": {}, "badges": {}, "assets": {}, "notifications": {}}
/// ```
///
/// `places.<label>` merges the outputs of `place_<label>` and `placeFile_<label>`; `assets` is
/// keyed by file path; `config` is only present when the state has a config resource. Labels
/// are sorted.
pub fn grouped(resources: &[ResourceState]) -> Value {
    let mut sorted: Vec<&ResourceState> = resources.iter().collect();
    // By id, but place files after places: `places.<label>` then lists `placeId` before
    // `version`, and the labels come out sorted.
    sorted.sort_by_key(|resource| (resource.kind == kinds::PLACE_FILE, resource.id.as_str()));

    let mut experience = Map::new();
    let mut places = Map::new();
    let mut passes = Map::new();
    let mut products = Map::new();
    let mut badges = Map::new();
    let mut assets = Map::new();
    let mut notifications = Map::new();
    let mut config = None;

    for resource in sorted {
        let section = match resource.kind.as_str() {
            kinds::EXPERIENCE => {
                experience.extend(outputs_object(resource));
                continue;
            }
            kinds::CONFIG => {
                config = Some(outputs_object(resource));
                continue;
            }
            kinds::PLACE | kinds::PLACE_FILE => &mut places,
            kinds::GAME_PASS => &mut passes,
            kinds::DEVELOPER_PRODUCT => &mut products,
            kinds::BADGE => &mut badges,
            kinds::ASSET => &mut assets,
            kinds::NOTIFICATION => &mut notifications,
            _ => continue,
        };
        let entry = section
            .entry(label(resource).to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(entry) = entry {
            entry.extend(outputs_object(resource));
        }
    }

    let mut root = Map::new();
    root.insert("experience".to_owned(), Value::Object(experience));
    root.insert("places".to_owned(), Value::Object(places));
    root.insert("passes".to_owned(), Value::Object(passes));
    root.insert("products".to_owned(), Value::Object(products));
    root.insert("badges".to_owned(), Value::Object(badges));
    root.insert("assets".to_owned(), Value::Object(assets));
    root.insert("notifications".to_owned(), Value::Object(notifications));
    if let Some(config) = config {
        root.insert("config".to_owned(), Value::Object(config));
    }
    Value::Object(root)
}

/// `{ "<resource id>": { "kind": ..., "outputs": {...} } }`, sorted by id.
pub fn raw(resources: &[ResourceState]) -> Value {
    let mut sorted: Vec<&ResourceState> = resources.iter().collect();
    sorted.sort_by(|a, b| a.id.cmp(&b.id));
    let mut root = Map::new();
    for resource in sorted {
        let mut entry = Map::new();
        entry.insert("kind".to_owned(), Value::String(resource.kind.clone()));
        entry.insert("outputs".to_owned(), resource.outputs.clone());
        root.insert(resource.id.clone(), Value::Object(entry));
    }
    Value::Object(root)
}

/// Pretty JSON with a trailing newline.
pub fn to_json(value: &Value) -> anyhow::Result<String> {
    let mut text = serde_json::to_string_pretty(value)?;
    text.push('\n');
    Ok(text)
}

pub fn to_yaml(value: &Value) -> anyhow::Result<String> {
    Ok(serde_yaml::to_string(value)?)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;
    use crate::context::test_support::state;

    /// A state as a deploy of the full example would leave it, in no particular order.
    fn realistic_state() -> Vec<ResourceState> {
        vec![
            state(
                "placeFile_start",
                "placeFile",
                json!({}),
                json!({"version": 7}),
            ),
            state(
                "experience_singleton",
                "experience",
                json!({"groupId": 1234567}),
                json!({"universeId": 4000000001u64, "startPlaceId": 50000000000001u64}),
            ),
            state(
                "experienceActivation_singleton",
                "experienceActivation",
                json!({"isActive": true}),
                json!({}),
            ),
            state(
                "experienceSettings_singleton",
                "experienceSettings",
                json!({}),
                json!({}),
            ),
            state(
                "experienceIcon_singleton",
                "experienceIcon",
                json!({}),
                json!({"assetId": 501}),
            ),
            state(
                "experienceThumbnails_singleton",
                "experienceThumbnails",
                json!({}),
                json!({"assetIds": {"abc": 502}}),
            ),
            state(
                "place_start",
                "place",
                json!({"isStart": true}),
                json!({"placeId": 50000000000001u64}),
            ),
            state(
                "place_arena",
                "place",
                json!({"isStart": false}),
                json!({"placeId": 90000000001u64}),
            ),
            state(
                "placeFile_arena",
                "placeFile",
                json!({}),
                json!({"version": 3}),
            ),
            state(
                "placeSettings_start",
                "placeSettings",
                json!({"name": "Sky Arena"}),
                json!({}),
            ),
            state(
                "gamePass_vip",
                "gamePass",
                json!({}),
                json!({"gamePassId": 3, "iconAssetId": 4}),
            ),
            state(
                "gamePass_founder",
                "gamePass",
                json!({}),
                json!({"gamePassId": 31}),
            ),
            state(
                "developerProduct_gems100",
                "developerProduct",
                json!({}),
                json!({"productId": 5, "iconAssetId": 55}),
            ),
            state(
                "badge_welcome",
                "badge",
                json!({}),
                json!({"badgeId": 9, "iconAssetId": 91}),
            ),
            state(
                "asset_marketing/logo.png",
                "asset",
                json!({}),
                json!({"assetId": 6}),
            ),
            state(
                "asset_assets/sounds/win_1.ogg",
                "asset",
                json!({}),
                json!({"assetId": 61}),
            ),
            state(
                "assetAlias_marketing/logo.png",
                "assetAlias",
                json!({}),
                json!({"name": "Images/logo"}),
            ),
            state(
                "notification_invite",
                "notification",
                json!({}),
                json!({"id": "0b3c-notif"}),
            ),
            state(
                "config_singleton",
                "config",
                json!({}),
                json!({"configVersion": 12}),
            ),
            state("secret_MATCHMAKER_TOKEN", "secret", json!({}), json!({})),
        ]
    }

    #[test]
    fn groups_a_realistic_state_by_config_section() {
        assert_eq!(
            grouped(&realistic_state()),
            json!({
                "experience": {"universeId": 4000000001u64, "startPlaceId": 50000000000001u64},
                "places": {
                    "arena": {"placeId": 90000000001u64, "version": 3},
                    "start": {"placeId": 50000000000001u64, "version": 7},
                },
                "passes": {
                    "founder": {"gamePassId": 31},
                    "vip": {"gamePassId": 3, "iconAssetId": 4},
                },
                "products": {"gems100": {"productId": 5, "iconAssetId": 55}},
                "badges": {"welcome": {"badgeId": 9, "iconAssetId": 91}},
                "assets": {
                    "assets/sounds/win_1.ogg": {"assetId": 61},
                    "marketing/logo.png": {"assetId": 6},
                },
                "notifications": {"invite": {"id": "0b3c-notif"}},
                "config": {"configVersion": 12},
            })
        );
    }

    #[test]
    fn sections_are_always_present_and_in_a_fixed_order() {
        let minimal = vec![state(
            "experience_singleton",
            "experience",
            json!({}),
            json!({"universeId": 1, "startPlaceId": 2}),
        )];
        let text = to_json(&grouped(&minimal)).unwrap();
        let keys: Vec<&str> = text
            .lines()
            .filter_map(|line| line.strip_prefix("  \""))
            .filter_map(|line| line.split('"').next())
            .collect();
        assert_eq!(
            keys,
            [
                "experience",
                "places",
                "passes",
                "products",
                "badges",
                "assets",
                "notifications"
            ]
        );
        assert!(text.ends_with("}\n"));
        assert_eq!(
            grouped(&[]),
            json!({
                "experience": {}, "places": {}, "passes": {}, "products": {}, "badges": {},
                "assets": {}, "notifications": {},
            })
        );
    }

    #[test]
    fn a_place_published_before_its_place_entry_is_listed_still_merges() {
        // `placeFile_x` sorts before `place_x`; the merge must not depend on which comes first.
        let resources = vec![
            state(
                "placeFile_lobby",
                "placeFile",
                json!({}),
                json!({"version": 2}),
            ),
            state("place_lobby", "place", json!({}), json!({"placeId": 44})),
        ];
        assert_eq!(
            to_json(&grouped(&resources)["places"]).unwrap(),
            "{\n  \"lobby\": {\n    \"placeId\": 44,\n    \"version\": 2\n  }\n}\n"
        );
    }

    #[test]
    fn odd_state_entries_do_not_break_the_output() {
        let resources = vec![
            // Outputs that are not an object, and an id that does not follow `<kind>_<label>`.
            state("gamePass_vip", "gamePass", json!({}), Value::Null),
            state("handwritten", "badge", json!({}), json!({"badgeId": 1})),
        ];
        let value = grouped(&resources);
        assert_eq!(value["passes"], json!({"vip": {}}));
        assert_eq!(value["badges"], json!({"handwritten": {"badgeId": 1}}));
    }

    #[test]
    fn raw_lists_every_resource_by_id() {
        let value = raw(&realistic_state());
        let ids: Vec<&String> = value.as_object().unwrap().keys().collect();
        let mut sorted = ids.clone();
        sorted.sort();
        assert_eq!(ids, sorted);
        assert_eq!(ids.len(), realistic_state().len());
        assert_eq!(
            value["placeFile_start"],
            json!({"kind": "placeFile", "outputs": {"version": 7}})
        );
        assert_eq!(
            value["assetAlias_marketing/logo.png"],
            json!({"kind": "assetAlias", "outputs": {"name": "Images/logo"}})
        );
        assert_eq!(
            value["secret_MATCHMAKER_TOKEN"],
            json!({"kind": "secret", "outputs": {}})
        );
    }

    #[test]
    fn yaml_has_the_same_content() {
        let value = grouped(&realistic_state());
        let yaml = to_yaml(&value).unwrap();
        let reread: Value = serde_yaml::from_str(&yaml).unwrap();
        assert_eq!(reread, value);
        assert!(yaml.contains("universeId: 4000000001"), "{yaml}");
        assert!(yaml.contains("marketing/logo.png:"), "{yaml}");
    }
}
