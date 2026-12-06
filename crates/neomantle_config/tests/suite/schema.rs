//! The generated JSON schema.

use neomantle_config::json_schema;
use serde_json::Value;

fn schema() -> Value {
    serde_json::from_str(&json_schema()).expect("the schema is valid JSON")
}

/// Resolves `#/definitions/<name>` references.
fn resolve<'a>(root: &'a Value, node: &'a Value) -> &'a Value {
    let reference = node
        .get("$ref")
        .or_else(|| node.pointer("/allOf/0/$ref"))
        .or_else(|| node.pointer("/anyOf/0/$ref"))
        .and_then(Value::as_str);
    match reference {
        Some(reference) => {
            let pointer = reference.trim_start_matches('#');
            root.pointer(pointer)
                .unwrap_or_else(|| panic!("dangling reference {reference}"))
        }
        None => node,
    }
}

/// Follows a path of property names from the root, resolving references on the way.
fn property<'a>(root: &'a Value, path: &[&str]) -> &'a Value {
    let mut node = root;
    for name in path {
        node = resolve(root, node);
        node = node
            .pointer(&format!("/properties/{name}"))
            .unwrap_or_else(|| panic!("no property `{name}` on the way to {path:?}"));
    }
    node
}

#[test]
fn schema_is_valid_pretty_json_with_a_title() {
    let text = json_schema();
    assert!(text.contains('\n'), "the schema should be pretty-printed");
    let schema = schema();
    assert!(schema["$schema"]
        .as_str()
        .unwrap()
        .contains("json-schema.org"));
    assert_eq!(schema["title"], "neomantle.yml");
    assert_eq!(schema["type"], "object");
    // Unknown keys are errors, and the schema says so.
    assert_eq!(schema["additionalProperties"], false);
    let required: Vec<&str> = schema["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(required, ["environments", "target"]);
}

#[test]
fn schema_has_every_top_level_key() {
    let schema = schema();
    for key in [
        "auth",
        "owner",
        "payments",
        "state",
        "environments",
        "target",
    ] {
        assert!(
            schema["properties"].get(key).is_some(),
            "missing top-level key {key}"
        );
    }
}

#[test]
fn schema_mentions_the_new_keys() {
    let text = json_schema();
    for key in [
        "apiKeyEnv",
        "cookieEnv",
        "endpoint",
        "versionType",
        "altText",
        "alias",
        "configs",
        "secrets",
        "restartServers",
        "bleedOffMinutes",
        "closeAllVersions",
        "gradualRollout",
        "placeFileChanged",
        "targetOverrides",
        "localKey",
        "managedPricing",
    ] {
        assert!(
            text.contains(&format!("\"{key}\"")),
            "the schema should mention `{key}`"
        );
    }
}

#[test]
fn schema_describes_the_experience_block() {
    let root = schema();
    let experience_path = ["target"];
    let target = resolve(&root, property(&root, &experience_path));
    // `target` is an externally tagged enum with the single variant `experience`.
    let text = target.to_string();
    assert!(text.contains("experience"), "got: {text}");

    let experience = root
        .pointer("/definitions/ExperienceTargetConfig")
        .expect("ExperienceTargetConfig definition");
    assert_eq!(experience["additionalProperties"], false);
    for key in [
        "configuration",
        "places",
        "icon",
        "thumbnails",
        "socialLinks",
        "products",
        "passes",
        "badges",
        "assets",
        "spatialVoice",
        "notifications",
        "configs",
        "secrets",
        "restartServers",
    ] {
        let property = experience["properties"]
            .get(key)
            .unwrap_or_else(|| panic!("missing experience key {key}"));
        assert!(
            property["description"]
                .as_str()
                .is_some_and(|d| !d.is_empty()),
            "experience key {key} should have a description"
        );
    }
    // No setting of the experience is required.
    assert!(experience.get("required").is_none());

    let place = root
        .pointer("/definitions/PlaceTargetConfig")
        .expect("PlaceTargetConfig definition");
    for key in ["file", "versionType", "configuration"] {
        assert!(
            place["properties"].get(key).is_some(),
            "missing place key {key}"
        );
    }

    let restart = root
        .pointer("/definitions/RestartServersConfig/properties")
        .expect("RestartServersConfig definition");
    for key in ["when", "bleedOffMinutes", "closeAllVersions"] {
        assert!(
            restart.get(key).is_some(),
            "missing restartServers key {key}"
        );
    }
}

#[test]
fn schema_enums_list_their_values() {
    let text = json_schema();
    for value in [
        "personal",
        "townAndCity",
        "playerChoice",
        "robloxOptimized",
        "reservedSlots",
        "environmentLabel",
        "published",
        "saved",
        "managed",
        "exclusive",
        "seed",
        "immediate",
        "never",
        "always",
        "friends",
        "vr",
    ] {
        assert!(
            text.contains(&format!("\"{value}\"")),
            "the schema should list `{value}`"
        );
    }
}

#[test]
fn schema_thumbnails_and_assets_accept_both_forms() {
    let root = schema();
    for definition in ["ThumbnailConfig", "AssetConfig"] {
        let forms = root
            .pointer(&format!("/definitions/{definition}/anyOf"))
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("{definition} should be an anyOf"));
        assert_eq!(forms.len(), 2);
        assert!(
            forms.iter().any(|form| form["type"] == "string"),
            "{definition} should accept a plain string"
        );
    }
    let details = root
        .pointer("/definitions/AssetDetailsConfig/properties")
        .expect("AssetDetailsConfig");
    for key in ["file", "name", "alias"] {
        assert!(details.get(key).is_some());
    }
}
