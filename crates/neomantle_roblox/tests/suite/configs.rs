//! `config` (creator configs).

use neomantle_core::{kinds, AuthRequirement, DeleteOutcome, Provider};
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::*;

fn repository_path(suffix: &str) -> String {
    format!(
        "/apis/creator-configs-public-api/v1/configs/universes/{UNIVERSE}/repositories/InExperienceConfig{suffix}"
    )
}

fn config(mode: &str, strategy: &str, entries: Value) -> neomantle_core::ResourceSpec {
    spec(
        kinds::CONFIG,
        "singleton",
        json!({
            "repository": "InExperienceConfig",
            "mode": mode,
            "strategy": strategy,
            "entries": entries,
        }),
    )
}

/// Mounts the published config and the staging and publish endpoints.
async fn mount(h: &Harness, version: u64, published: Value) {
    h.on_json(
        "GET",
        &repository_path(""),
        json!({ "metadata": { "configVersion": version }, "entries": published }),
    )
    .await;
    h.on_json(
        "PATCH",
        &repository_path("/draft"),
        json!({ "draftHash": "patched" }),
    )
    .await;
    h.on_json(
        "PUT",
        &repository_path("/draft:overwrite"),
        json!({ "draftHash": "overwritten" }),
    )
    .await;
    h.on_json(
        "POST",
        &repository_path("/publish"),
        json!({ "configVersion": version + 1 }),
    )
    .await;
}

#[tokio::test]
async fn managed_create_patches_the_declared_entries_and_publishes() {
    let h = Harness::new(Creds::Key).await;
    mount(&h, 3, json!({ "theirs": 1 })).await;
    let spec = config(
        "managed",
        "immediate",
        json!({ "economy": { "rate": 2 }, "motd": "hi" }),
    );

    let outputs = h.provider.create(&spec, &deps()).await.expect("create");

    assert_eq!(outputs, json!({ "configVersion": 4 }));
    assert_eq!(
        h.calls().await,
        vec![
            format!("GET {}", repository_path("")),
            format!("PATCH {}", repository_path("/draft")),
            format!("POST {}", repository_path("/publish")),
        ]
    );
    let patch = h.request("PATCH", "/draft").await;
    assert!(with_api_key(&patch));
    // Keys this config never declared are not mentioned, so they stay.
    assert_eq!(
        body_value(&patch),
        json!({ "entries": { "economy": { "rate": 2 }, "motd": "hi" } })
    );
    let publish = h.request("POST", "/publish").await;
    assert!(with_api_key(&publish));
    let body = body_value(&publish);
    // The hash the staging call returned guards the publish.
    assert_eq!(body["draftHash"], json!("patched"));
    assert_eq!(body["deploymentStrategy"], json!("Immediate"));
    assert_eq!(
        h.provider.auth_requirement(&spec),
        AuthRequirement::ApiKey {
            scopes: vec!["universe:read".to_owned(), "universe:write".to_owned()],
            cookie_fallback: false,
        }
    );
}

#[tokio::test]
async fn managed_update_deletes_keys_that_are_no_longer_declared() {
    let h = Harness::new(Creds::Key).await;
    mount(
        &h,
        7,
        json!({ "economy": { "rate": 2 }, "old": true, "theirs": 1 }),
    )
    .await;
    let prev = state(
        kinds::CONFIG,
        "singleton",
        config(
            "managed",
            "immediate",
            json!({ "economy": { "rate": 2 }, "old": true, "longGone": 0 }),
        )
        .inputs,
        json!({ "configVersion": 7 }),
    );
    let spec = config(
        "managed",
        "gradualRollout",
        json!({ "economy": { "rate": 3 } }),
    );

    let outputs = h
        .provider
        .update(&spec, &prev, &deps())
        .await
        .expect("update");

    assert_eq!(outputs, json!({ "configVersion": 8 }));
    let patch = h.request("PATCH", "/draft").await;
    // `old` was ours and is dropped; `longGone` no longer exists remotely; `theirs` was never
    // ours and is left alone.
    assert_eq!(
        body_value(&patch),
        json!({ "entries": { "economy": { "rate": 3 }, "old": null } })
    );
    let publish = h.request("POST", "/publish").await;
    assert_eq!(
        body_value(&publish)["deploymentStrategy"],
        json!("GradualRollout")
    );
}

#[tokio::test]
async fn nothing_is_staged_or_published_when_nothing_would_change() {
    let h = Harness::new(Creds::Key).await;
    mount(&h, 7, json!({ "economy": { "rate": 2 }, "theirs": 1 })).await;
    let spec = config("managed", "immediate", json!({ "economy": { "rate": 2 } }));
    // The strategy changed in the config, which alone is nothing to publish.
    let prev = state(
        kinds::CONFIG,
        "singleton",
        config(
            "managed",
            "gradualRollout",
            json!({ "economy": { "rate": 2 } }),
        )
        .inputs,
        json!({ "configVersion": 5 }),
    );

    let outputs = h
        .provider
        .update(&spec, &prev, &deps())
        .await
        .expect("update");

    // The version Roblox reports, not the stale saved one.
    assert_eq!(outputs, json!({ "configVersion": 7 }));
    assert_eq!(
        h.calls().await,
        vec![format!("GET {}", repository_path(""))]
    );
}

#[tokio::test]
async fn exclusive_overwrites_the_draft_with_exactly_the_declared_entries() {
    let h = Harness::new(Creds::Key).await;
    mount(&h, 3, json!({ "economy": { "rate": 2 }, "theirs": 1 })).await;
    let spec = config(
        "exclusive",
        "immediate",
        json!({ "economy": { "rate": 2 } }),
    );

    let outputs = h.provider.create(&spec, &deps()).await.expect("create");

    assert_eq!(outputs, json!({ "configVersion": 4 }));
    assert_eq!(
        h.calls().await,
        vec![
            format!("GET {}", repository_path("")),
            format!("PUT {}", repository_path("/draft:overwrite")),
            format!("POST {}", repository_path("/publish")),
        ]
    );
    let overwrite = h.request("PUT", "/draft:overwrite").await;
    assert!(with_api_key(&overwrite));
    assert_eq!(
        body_value(&overwrite),
        json!({ "entries": { "economy": { "rate": 2 } } })
    );
    assert_eq!(
        body_value(&h.request("POST", "/publish").await)["draftHash"],
        json!("overwritten")
    );
}

#[tokio::test]
async fn exclusive_that_already_matches_publishes_nothing() {
    let h = Harness::new(Creds::Key).await;
    mount(&h, 3, json!({ "economy": { "rate": 2 } })).await;
    let spec = config(
        "exclusive",
        "immediate",
        json!({ "economy": { "rate": 2 } }),
    );
    let outputs = h.provider.create(&spec, &deps()).await.expect("create");
    assert_eq!(outputs, json!({ "configVersion": 3 }));
    assert_eq!(
        h.calls().await,
        vec![format!("GET {}", repository_path(""))]
    );
}

#[tokio::test]
async fn seed_adds_missing_keys_and_never_overwrites() {
    let h = Harness::new(Creds::Key).await;
    mount(&h, 3, json!({ "economy": { "rate": 99 } })).await;
    let spec = config(
        "seed",
        "immediate",
        json!({ "economy": { "rate": 2 }, "motd": "hi" }),
    );
    // Even a key this config used to declare is not deleted in seed mode.
    let prev = state(
        kinds::CONFIG,
        "singleton",
        config(
            "seed",
            "immediate",
            json!({ "economy": { "rate": 1 }, "gone": 1 }),
        )
        .inputs,
        json!({ "configVersion": 3 }),
    );

    let outputs = h
        .provider
        .update(&spec, &prev, &deps())
        .await
        .expect("update");

    assert_eq!(outputs, json!({ "configVersion": 4 }));
    let patch = h.request("PATCH", "/draft").await;
    // Only the key that does not exist yet; the existing one keeps its remote value.
    assert_eq!(body_value(&patch), json!({ "entries": { "motd": "hi" } }));
}

#[tokio::test]
async fn seed_with_every_key_present_publishes_nothing() {
    let h = Harness::new(Creds::Key).await;
    mount(
        &h,
        3,
        json!({ "economy": { "rate": 99 }, "motd": "theirs" }),
    )
    .await;
    let spec = config(
        "seed",
        "immediate",
        json!({ "economy": { "rate": 2 }, "motd": "hi" }),
    );
    let outputs = h.provider.create(&spec, &deps()).await.expect("create");
    assert_eq!(outputs, json!({ "configVersion": 3 }));
    assert_eq!(
        h.calls().await,
        vec![format!("GET {}", repository_path(""))]
    );
}

#[tokio::test]
async fn a_repository_that_was_never_published_reads_as_empty() {
    let h = Harness::new(Creds::Key).await;
    h.on(
        "GET",
        &repository_path(""),
        ResponseTemplate::new(404).set_body_json(json!({ "code": "NOT_FOUND", "message": "x" })),
    )
    .await;
    h.on_json(
        "PATCH",
        &repository_path("/draft"),
        json!({ "draftHash": "h" }),
    )
    .await;
    h.on_json(
        "POST",
        &repository_path("/publish"),
        json!({ "configVersion": 1 }),
    )
    .await;
    let spec = config("managed", "immediate", json!({ "motd": "hi" }));
    let outputs = h.provider.create(&spec, &deps()).await.expect("create");
    assert_eq!(outputs, json!({ "configVersion": 1 }));
}

#[tokio::test]
async fn config_discover_follows_the_mode() {
    let h = Harness::new(Creds::Key).await;
    mount(
        &h,
        7,
        json!({ "economy": { "rate": 99 }, "motd": "hi", "theirs": 1 }),
    )
    .await;
    let entries = json!({ "economy": { "rate": 2 }, "motd": "hi", "missing": true });

    // managed: the declared keys that exist, with their remote values.
    let managed = config("managed", "gradualRollout", entries.clone());
    let found = h
        .provider
        .discover(&managed, &deps(), &hints(false))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(
        found.inputs,
        config(
            "managed",
            "gradualRollout",
            json!({ "economy": { "rate": 99 }, "motd": "hi" })
        )
        .inputs
    );
    assert_eq!(found.outputs, json!({ "configVersion": 7 }));

    // exclusive: everything that is published.
    let exclusive = config("exclusive", "immediate", entries.clone());
    let found = h
        .provider
        .discover(&exclusive, &deps(), &hints(false))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(
        found.inputs["entries"],
        json!({ "economy": { "rate": 99 }, "motd": "hi", "theirs": 1 })
    );

    // seed: existing keys count as satisfied with the declared values; missing keys are left
    // out, so only they make the next deploy do something.
    let seed = config("seed", "immediate", entries);
    let found = h
        .provider
        .discover(&seed, &deps(), &hints(false))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(
        found.inputs["entries"],
        json!({ "economy": { "rate": 2 }, "motd": "hi" })
    );

    // Reads only: nothing was staged or published.
    assert!(h
        .calls()
        .await
        .iter()
        .all(|call| *call == format!("GET {}", repository_path(""))));
}

#[tokio::test]
async fn config_read_uses_the_saved_inputs_and_delete_is_forgotten() {
    let h = Harness::new(Creds::Key).await;
    mount(&h, 9, json!({ "motd": "changed on the site" })).await;
    let saved = state(
        kinds::CONFIG,
        "singleton",
        config("managed", "immediate", json!({ "motd": "hi", "gone": 1 })).inputs,
        json!({ "configVersion": 7 }),
    );

    let read = h
        .provider
        .read(&saved, &deps())
        .await
        .expect("read")
        .expect("some");
    assert_eq!(
        read.inputs,
        config(
            "managed",
            "immediate",
            json!({ "motd": "changed on the site" })
        )
        .inputs
    );
    assert_eq!(read.outputs, json!({ "configVersion": 9 }));

    assert!(matches!(
        h.provider.delete(&saved, &deps()).await.expect("delete"),
        DeleteOutcome::Forgotten(_)
    ));
    assert_eq!(
        h.calls().await,
        vec![format!("GET {}", repository_path(""))]
    );
}

#[tokio::test]
async fn configs_need_an_api_key() {
    let h = Harness::new(Creds::Cookie).await;
    let spec = config("managed", "immediate", json!({ "motd": "hi" }));
    let message = missing_auth(h.provider.create(&spec, &deps()).await);
    assert!(message.contains("universe:read"), "{message}");
    assert!(h.calls().await.is_empty());
}
