//! `gamePass`, `developerProduct`, `badge`.

use neomantle_config::PaymentSource;
use neomantle_core::{kinds, AuthRequirement, DeleteOutcome, Provider, ProviderError};
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::*;

// --------------------------------------------------------------------------------- gamePass

fn passes_path() -> String {
    format!("/apis/game-passes/v1/universes/{UNIVERSE}/game-passes")
}

fn pass(inputs: Value) -> neomantle_core::ResourceSpec {
    spec(kinds::GAME_PASS, "vip", inputs)
}

#[tokio::test]
async fn game_pass_create_on_sale_with_an_icon() {
    let h = Harness::new(Creds::Key).await;
    let hash = h.file("marketing/vip.png", b"vip icon");
    h.on_json(
        "POST",
        &passes_path(),
        json!({ "gamePassId": 3, "name": "VIP", "isForSale": true, "iconAssetId": 4 }),
    )
    .await;
    let spec = pass(json!({
        "name": "VIP", "description": "Perks", "price": 499,
        "iconFilePath": "marketing/vip.png", "iconFileHash": hash,
    }));

    let outputs = h.provider.create(&spec, &deps()).await.expect("create");

    assert_eq!(outputs, json!({ "gamePassId": 3, "iconAssetId": 4 }));
    assert_eq!(h.calls().await, vec![format!("POST {}", passes_path())]);
    let request = h.request("POST", &passes_path()).await;
    assert!(with_api_key(&request));
    assert_eq!(part_value(&request, "name").as_deref(), Some("VIP"));
    assert_eq!(
        part_value(&request, "description").as_deref(),
        Some("Perks")
    );
    assert_eq!(part_value(&request, "isForSale").as_deref(), Some("true"));
    assert_eq!(part_value(&request, "price").as_deref(), Some("499"));
    assert_eq!(
        part_value(&request, "imageFile").as_deref(),
        Some("vip icon")
    );
    // Reading the new icon id back after a later icon change needs the read scope too.
    assert_eq!(
        h.provider.auth_requirement(&spec),
        AuthRequirement::ApiKey {
            scopes: vec!["game-pass:write".to_owned(), "game-pass:read".to_owned()],
            cookie_fallback: true,
        }
    );
}

#[tokio::test]
async fn game_pass_without_a_price_is_created_off_sale() {
    let h = Harness::new(Creds::Cookie).await;
    h.on_json(
        "POST",
        &passes_path(),
        json!({ "gamePassId": 3, "name": "VIP" }),
    )
    .await;
    let spec = pass(json!({ "name": "VIP", "description": "", "price": null }));

    let outputs = h.provider.create(&spec, &deps()).await.expect("create");

    assert_eq!(outputs, json!({ "gamePassId": 3 }));
    let request = h.request("POST", &passes_path()).await;
    // Same URL, cookie credentials.
    assert!(with_cookie(&request));
    assert_eq!(
        part_names(&request),
        vec!["name", "description", "isForSale"]
    );
    assert_eq!(part_value(&request, "isForSale").as_deref(), Some("false"));
    assert_eq!(
        h.provider.auth_requirement(&spec),
        AuthRequirement::ApiKey {
            scopes: vec!["game-pass:write".to_owned()],
            cookie_fallback: true,
        }
    );
}

#[tokio::test]
async fn game_pass_update_sends_only_what_changed() {
    let h = Harness::new(Creds::Key).await;
    let hash = h.file("vip.png", b"vip icon");
    h.on(
        "PATCH",
        &format!("{}/3", passes_path()),
        ResponseTemplate::new(204),
    )
    .await;
    let before = json!({
        "name": "VIP", "description": "Perks", "price": 499,
        "iconFilePath": "vip.png", "iconFileHash": hash,
    });
    let prev = state(
        kinds::GAME_PASS,
        "vip",
        before.clone(),
        json!({ "gamePassId": 3, "iconAssetId": 4 }),
    );
    let mut after = before;
    after["description"] = json!("More perks");

    let outputs = h
        .provider
        .update(&pass(after), &prev, &deps())
        .await
        .expect("update");

    // The icon did not change: it is not sent and its id is not read back.
    assert_eq!(outputs, json!({ "gamePassId": 3, "iconAssetId": 4 }));
    assert_eq!(h.calls().await, vec![format!("PATCH {}/3", passes_path())]);
    let request = h.request("PATCH", "/game-passes/3").await;
    assert!(with_api_key(&request));
    assert_eq!(part_names(&request), vec!["description"]);
    assert_eq!(
        part_value(&request, "description").as_deref(),
        Some("More perks")
    );
}

/// Regression: an omitted `description` used to be written as `""`, blanking the description
/// of every adopted pass and product. Absent means unmanaged: created empty, never sent again.
#[tokio::test]
async fn an_unmanaged_description_is_created_empty_and_never_sent_again() {
    let h = Harness::new(Creds::Key).await;
    h.on_json("POST", &passes_path(), json!({ "gamePassId": 3 }))
        .await;
    h.on_json("POST", &products_path(), json!({ "productId": 5 }))
        .await;
    h.on(
        "PATCH",
        &format!("{}/3", passes_path()),
        ResponseTemplate::new(204),
    )
    .await;
    h.on(
        "PATCH",
        &format!("{}/5", products_path()),
        ResponseTemplate::new(204),
    )
    .await;

    // Create: Roblox needs a description, so an unmanaged one starts out empty.
    let bare_pass = pass(json!({ "name": "VIP", "price": 499 }));
    let bare_product = product(json!({ "name": "Gems", "price": 99 }));
    h.provider
        .create(&bare_pass, &deps())
        .await
        .expect("create");
    h.provider
        .create(&bare_product, &deps())
        .await
        .expect("create");
    assert_eq!(
        part_value(&h.request("POST", &passes_path()).await, "description").as_deref(),
        Some("")
    );
    assert_eq!(
        part_value(&h.request("POST", &products_path()).await, "description").as_deref(),
        Some("")
    );

    // Update of state that still carries a description (written by an older version, or
    // adopted while the config declared one): the config no longer mentions it, so nothing is
    // sent and Roblox keeps what it has.
    let pass_state = state(
        kinds::GAME_PASS,
        "vip",
        json!({ "name": "VIP", "description": "Perks from Studio", "price": 499 }),
        json!({ "gamePassId": 3 }),
    );
    let product_state = state(
        kinds::DEVELOPER_PRODUCT,
        "gems100",
        json!({ "name": "Gems", "description": "", "price": 99 }),
        json!({ "productId": 5 }),
    );
    let before = h.calls().await.len();
    h.provider
        .update(&bare_pass, &pass_state, &deps())
        .await
        .expect("update");
    h.provider
        .update(&bare_product, &product_state, &deps())
        .await
        .expect("update");
    assert_eq!(h.calls().await.len(), before, "nothing may be sent");

    // An update for another reason does not carry a description either.
    h.provider
        .update(
            &pass(json!({ "name": "VIP+", "price": 499 })),
            &pass_state,
            &deps(),
        )
        .await
        .expect("update");
    h.provider
        .update(
            &product(json!({ "name": "Gems", "price": 149 })),
            &product_state,
            &deps(),
        )
        .await
        .expect("update");
    assert_eq!(
        part_names(&h.request("PATCH", "/game-passes/3").await),
        vec!["name"]
    );
    assert_eq!(
        part_names(&h.request("PATCH", "/developer-products/5").await),
        vec!["isForSale", "price"]
    );
}

#[tokio::test]
async fn unmanaged_descriptions_are_not_reported_by_discover_or_read() {
    let h = Harness::new(Creds::Key).await;
    h.on_json(
        "GET",
        &format!("{}/creator", passes_path()),
        json!({ "gamePasses": [
            { "gamePassId": 3, "name": "VIP", "description": "Perks", "isForSale": true,
              "priceInformation": { "defaultPriceInRobux": 499 } },
        ]}),
    )
    .await;
    h.on_json(
        "GET",
        &format!("{}/3/creator", passes_path()),
        json!({ "gamePassId": 3, "name": "VIP", "description": "Perks", "isForSale": true,
                "priceInformation": { "defaultPriceInRobux": 499 } }),
    )
    .await;
    h.on_json(
        "GET",
        &format!("{}/creator", products_path()),
        json!({ "developerProducts": [
            { "productId": 5, "name": "Gems", "description": "Shiny", "isForSale": true,
              "priceInformation": { "defaultPriceInRobux": 99 } },
        ]}),
    )
    .await;
    h.on_json(
        "GET",
        &format!("{}/5/creator", products_path()),
        json!({ "productId": 5, "name": "Gems", "description": "Shiny", "isForSale": true,
                "priceInformation": { "defaultPriceInRobux": 99 } }),
    )
    .await;

    // Adopted with inputs equal to the config: the first deploy has nothing to change.
    let bare_pass = pass(json!({ "name": "VIP", "price": 499 }));
    let found = h
        .provider
        .discover(&bare_pass, &deps(), &hints(true))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs, bare_pass.inputs);
    let bare_product = product(json!({ "name": "Gems", "price": 99 }));
    let found = h
        .provider
        .discover(&bare_product, &deps(), &hints(true))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs, bare_product.inputs);

    // Refresh projects onto what the saved inputs manage.
    let saved = state(
        kinds::GAME_PASS,
        "vip",
        bare_pass.inputs.clone(),
        json!({ "gamePassId": 3 }),
    );
    let read = h
        .provider
        .read(&saved, &deps())
        .await
        .expect("read")
        .expect("some");
    assert_eq!(read.inputs, bare_pass.inputs);
    let saved = state(
        kinds::DEVELOPER_PRODUCT,
        "gems100",
        bare_product.inputs.clone(),
        json!({ "productId": 5 }),
    );
    let read = h
        .provider
        .read(&saved, &deps())
        .await
        .expect("read")
        .expect("some");
    assert_eq!(read.inputs, bare_product.inputs);
}

#[tokio::test]
async fn game_pass_price_changes_switch_the_sale_state() {
    let h = Harness::new(Creds::Key).await;
    h.on(
        "PATCH",
        &format!("{}/3", passes_path()),
        ResponseTemplate::new(204),
    )
    .await;
    let prev = state(
        kinds::GAME_PASS,
        "vip",
        json!({ "name": "VIP", "description": "", "price": 499 }),
        json!({ "gamePassId": 3 }),
    );

    // Taken off sale.
    h.provider
        .update(
            &pass(json!({ "name": "VIP", "description": "", "price": null })),
            &prev,
            &deps(),
        )
        .await
        .expect("update");
    // Put on sale at a new price.
    h.provider
        .update(
            &pass(json!({ "name": "VIP", "description": "", "price": 99 })),
            &prev,
            &deps(),
        )
        .await
        .expect("update");

    let requests = h.requests().await;
    assert_eq!(part_names(&requests[0]), vec!["isForSale"]);
    assert_eq!(
        part_value(&requests[0], "isForSale").as_deref(),
        Some("false")
    );
    assert_eq!(part_names(&requests[1]), vec!["isForSale", "price"]);
    assert_eq!(
        part_value(&requests[1], "isForSale").as_deref(),
        Some("true")
    );
    assert_eq!(part_value(&requests[1], "price").as_deref(), Some("99"));
}

#[tokio::test]
async fn game_pass_icon_change_uploads_it_and_reads_the_new_asset_id() {
    let h = Harness::new(Creds::Key).await;
    let hash = h.file("vip.png", b"new icon");
    h.on(
        "PATCH",
        &format!("{}/3", passes_path()),
        ResponseTemplate::new(204),
    )
    .await;
    h.on_json(
        "GET",
        &format!("{}/3/creator", passes_path()),
        json!({ "gamePassId": 3, "name": "VIP", "iconAssetId": 9 }),
    )
    .await;
    let prev = state(
        kinds::GAME_PASS,
        "vip",
        json!({ "name": "VIP", "description": "", "price": 499,
                "iconFilePath": "vip.png", "iconFileHash": "old-hash" }),
        json!({ "gamePassId": 3, "iconAssetId": 4 }),
    );
    let spec = pass(json!({
        "name": "VIP", "description": "", "price": 499,
        "iconFilePath": "vip.png", "iconFileHash": hash,
    }));

    let outputs = h
        .provider
        .update(&spec, &prev, &deps())
        .await
        .expect("update");

    assert_eq!(outputs, json!({ "gamePassId": 3, "iconAssetId": 9 }));
    assert_eq!(
        h.calls().await,
        vec![
            format!("PATCH {}/3", passes_path()),
            format!("GET {}/3/creator", passes_path()),
        ]
    );
    let request = h.request("PATCH", "/game-passes/3").await;
    assert_eq!(part_names(&request), vec!["imageFile"]);
    assert_eq!(
        part_value(&request, "imageFile").as_deref(),
        Some("new icon")
    );
}

#[tokio::test]
async fn game_pass_delete_takes_it_off_sale() {
    let h = Harness::new(Creds::Key).await;
    h.on(
        "PATCH",
        &format!("{}/3", passes_path()),
        ResponseTemplate::new(204),
    )
    .await;
    let prev = state(
        kinds::GAME_PASS,
        "vip",
        json!({ "name": "VIP", "description": "", "price": 499 }),
        json!({ "gamePassId": 3 }),
    );

    let outcome = h.provider.delete(&prev, &deps()).await.expect("delete");

    assert!(matches!(outcome, DeleteOutcome::Retired(_)), "{outcome:?}");
    let request = h.request("PATCH", "/game-passes/3").await;
    assert_eq!(part_names(&request), vec!["isForSale"]);
    assert_eq!(part_value(&request, "isForSale").as_deref(), Some("false"));
}

#[tokio::test]
async fn game_pass_discover_matches_by_exact_name() {
    let h = Harness::new(Creds::Key).await;
    h.on_json(
        "GET",
        &format!("{}/creator", passes_path()),
        json!({ "gamePasses": [
            { "gamePassId": 2, "name": "VIP Plus", "description": "x", "isForSale": false },
            { "gamePassId": 3, "name": "VIP", "description": "Perks", "isForSale": true,
              "iconAssetId": 4, "priceInformation": { "defaultPriceInRobux": 499 } },
        ]}),
    )
    .await;
    let declared = pass(json!({
        "name": "VIP", "description": "Perks", "price": 499,
        "iconFilePath": "vip.png", "iconFileHash": "local-hash",
    }));

    // Icons assumed current: the adopted inputs equal the config.
    let found = h
        .provider
        .discover(&declared, &deps(), &hints(true))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs, declared.inputs);
    assert_eq!(found.outputs, json!({ "gamePassId": 3, "iconAssetId": 4 }));
    assert!(with_api_key(&h.requests().await[0]));

    // Otherwise the hash is null, so the first deploy uploads the icon.
    let found = h
        .provider
        .discover(&declared, &deps(), &hints(false))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(
        found.inputs,
        json!({ "name": "VIP", "description": "Perks", "price": 499,
                "iconFilePath": "vip.png", "iconFileHash": null })
    );

    // A pass that is off sale reads back with no price; no icon keys without a declared icon.
    let other = pass(json!({ "name": "VIP Plus", "description": "x", "price": 10 }));
    let found = h
        .provider
        .discover(&other, &deps(), &hints(true))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(
        found.inputs,
        json!({ "name": "VIP Plus", "description": "x", "price": null })
    );
    assert_eq!(found.outputs, json!({ "gamePassId": 2 }));

    let missing = pass(json!({ "name": "Nope", "description": "", "price": null }));
    assert_eq!(
        h.provider
            .discover(&missing, &deps(), &hints(true))
            .await
            .expect("discover"),
        None
    );
}

#[tokio::test]
async fn game_pass_discover_refuses_ambiguous_names() {
    let h = Harness::new(Creds::Key).await;
    h.on_json(
        "GET",
        &format!("{}/creator", passes_path()),
        json!({ "gamePasses": [
            { "gamePassId": 3, "name": "VIP" },
            { "gamePassId": 8, "name": "VIP" },
        ]}),
    )
    .await;
    let declared = pass(json!({ "name": "VIP", "description": "", "price": null }));
    let message = invalid_inputs(h.provider.discover(&declared, &deps(), &hints(true)).await);
    assert!(message.contains("3, 8"), "{message}");
    assert!(message.contains("\"VIP\""), "{message}");
}

#[tokio::test]
async fn game_pass_read_keeps_the_saved_icon_hash() {
    let h = Harness::new(Creds::Key).await;
    h.on_json(
        "GET",
        &format!("{}/3/creator", passes_path()),
        json!({ "gamePassId": 3, "name": "VIP!", "description": "Perks", "isForSale": true,
                "iconAssetId": 5, "priceInformation": { "defaultPriceInRobux": 250 } }),
    )
    .await;
    let saved = state(
        kinds::GAME_PASS,
        "vip",
        json!({ "name": "VIP", "description": "Perks", "price": 499,
                "iconFilePath": "vip.png", "iconFileHash": "saved-hash" }),
        json!({ "gamePassId": 3, "iconAssetId": 4 }),
    );
    let read = h
        .provider
        .read(&saved, &deps())
        .await
        .expect("read")
        .expect("some");
    assert_eq!(
        read.inputs,
        json!({ "name": "VIP!", "description": "Perks", "price": 250,
                "iconFilePath": "vip.png", "iconFileHash": "saved-hash" })
    );
    assert_eq!(read.outputs, json!({ "gamePassId": 3, "iconAssetId": 5 }));
}

// ------------------------------------------------------------------------- developerProduct

fn products_path() -> String {
    format!("/apis/developer-products/v2/universes/{UNIVERSE}/developer-products")
}

fn product(inputs: Value) -> neomantle_core::ResourceSpec {
    spec(kinds::DEVELOPER_PRODUCT, "gems100", inputs)
}

#[tokio::test]
async fn product_create_is_always_on_sale() {
    let h = Harness::new(Creds::Key).await;
    h.on_json(
        "POST",
        &products_path(),
        json!({ "productId": 5, "name": "100 Gems", "isForSale": true }),
    )
    .await;
    let spec = product(json!({ "name": "100 Gems", "description": "Shiny", "price": 99 }));

    let outputs = h.provider.create(&spec, &deps()).await.expect("create");

    assert_eq!(outputs, json!({ "productId": 5 }));
    assert_eq!(h.calls().await, vec![format!("POST {}", products_path())]);
    let request = h.request("POST", &products_path()).await;
    assert!(with_api_key(&request));
    assert_eq!(
        part_names(&request),
        vec!["name", "description", "isForSale", "price"]
    );
    assert_eq!(part_value(&request, "name").as_deref(), Some("100 Gems"));
    assert_eq!(part_value(&request, "isForSale").as_deref(), Some("true"));
    assert_eq!(part_value(&request, "price").as_deref(), Some("99"));
    assert_eq!(
        h.provider.auth_requirement(&spec),
        AuthRequirement::ApiKey {
            scopes: vec!["developer-product:write".to_owned()],
            cookie_fallback: true,
        }
    );
}

#[tokio::test]
async fn product_create_with_an_icon_returns_its_asset_id() {
    let h = Harness::new(Creds::Key).await;
    let hash = h.file("gems.png", b"gems icon");
    h.on_json(
        "POST",
        &products_path(),
        json!({ "productId": 5, "name": "100 Gems", "iconImageAssetId": 61 }),
    )
    .await;
    let spec = product(json!({
        "name": "100 Gems", "description": "", "price": 99,
        "iconFilePath": "gems.png", "iconFileHash": hash,
    }));
    let outputs = h.provider.create(&spec, &deps()).await.expect("create");
    assert_eq!(outputs, json!({ "productId": 5, "iconAssetId": 61 }));
    let request = h.request("POST", &products_path()).await;
    assert_eq!(
        part_value(&request, "imageFile").as_deref(),
        Some("gems icon")
    );
}

#[tokio::test]
async fn product_update_sends_only_what_changed() {
    let h = Harness::new(Creds::Key).await;
    h.on(
        "PATCH",
        &format!("{}/5", products_path()),
        ResponseTemplate::new(204),
    )
    .await;
    let prev = state(
        kinds::DEVELOPER_PRODUCT,
        "gems100",
        json!({ "name": "100 Gems", "description": "Shiny", "price": 99 }),
        json!({ "productId": 5, "iconAssetId": 61 }),
    );
    let spec = product(json!({ "name": "100 Gems", "description": "Shiny", "price": 149 }));

    let outputs = h
        .provider
        .update(&spec, &prev, &deps())
        .await
        .expect("update");

    assert_eq!(outputs, json!({ "productId": 5, "iconAssetId": 61 }));
    assert_eq!(
        h.calls().await,
        vec![format!("PATCH {}/5", products_path())]
    );
    let request = h.request("PATCH", "/developer-products/5").await;
    assert!(with_api_key(&request));
    assert_eq!(part_names(&request), vec!["isForSale", "price"]);
    assert_eq!(part_value(&request, "price").as_deref(), Some("149"));
}

#[tokio::test]
async fn product_create_and_update_support_off_sale() {
    let h = Harness::new(Creds::Key).await;
    h.on_json(
        "POST",
        &products_path(),
        json!({ "productId": 5, "name": "100 Gems", "isForSale": false }),
    )
    .await;
    let off_sale = product(json!({ "name": "100 Gems", "description": "Shiny", "price": null }));

    let outputs = h.provider.create(&off_sale, &deps()).await.expect("create");
    assert_eq!(outputs, json!({ "productId": 5 }));
    let request = h.request("POST", &products_path()).await;
    assert_eq!(
        part_names(&request),
        vec!["name", "description", "isForSale"]
    );
    assert_eq!(part_value(&request, "isForSale").as_deref(), Some("false"));

    // Updating an on-sale product to `price: null` takes it off sale without sending a price.
    h.on(
        "PATCH",
        &format!("{}/5", products_path()),
        ResponseTemplate::new(204),
    )
    .await;
    let prev = state(
        kinds::DEVELOPER_PRODUCT,
        "gems100",
        json!({ "name": "100 Gems", "description": "Shiny", "price": 99 }),
        json!({ "productId": 5 }),
    );
    h.provider
        .update(&off_sale, &prev, &deps())
        .await
        .expect("update off sale");
    let request = h.request("PATCH", "/developer-products/5").await;
    assert_eq!(part_names(&request), vec!["isForSale"]);
    assert_eq!(part_value(&request, "isForSale").as_deref(), Some("false"));
}

#[tokio::test]
async fn product_icon_change_reads_the_new_asset_id() {
    let h = Harness::new(Creds::Key).await;
    let hash = h.file("gems.png", b"new gems icon");
    h.on(
        "PATCH",
        &format!("{}/5", products_path()),
        ResponseTemplate::new(204),
    )
    .await;
    h.on_json(
        "GET",
        &format!("{}/5/creator", products_path()),
        json!({ "productId": 5, "name": "100 Gems", "iconImageAssetId": 62 }),
    )
    .await;
    // Adopted with `assume_files_current` off: the saved hash is null.
    let prev = state(
        kinds::DEVELOPER_PRODUCT,
        "gems100",
        json!({ "name": "100 Gems", "description": "", "price": 99,
                "iconFilePath": "gems.png", "iconFileHash": null }),
        json!({ "productId": 5, "iconAssetId": 61 }),
    );
    let spec = product(json!({
        "name": "100 Gems", "description": "", "price": 99,
        "iconFilePath": "gems.png", "iconFileHash": hash,
    }));

    let outputs = h
        .provider
        .update(&spec, &prev, &deps())
        .await
        .expect("update");

    assert_eq!(outputs, json!({ "productId": 5, "iconAssetId": 62 }));
    let request = h.request("PATCH", "/developer-products/5").await;
    assert_eq!(part_names(&request), vec!["imageFile"]);
}

#[tokio::test]
async fn product_delete_takes_it_off_sale_and_frees_its_name() {
    let h = Harness::new(Creds::Key).await;
    h.on(
        "PATCH",
        &format!("{}/5", products_path()),
        ResponseTemplate::new(204),
    )
    .await;
    let prev = state(
        kinds::DEVELOPER_PRODUCT,
        "gems100",
        json!({ "name": "One Hundred Shiny Gems Bundle", "description": "Shiny", "price": 99 }),
        json!({ "productId": 5 }),
    );

    let outcome = h.provider.delete(&prev, &deps()).await.expect("delete");

    let request = h.request("PATCH", "/developer-products/5").await;
    assert!(with_api_key(&request));
    assert_eq!(part_names(&request), vec!["name", "isForSale"]);
    assert_eq!(part_value(&request, "isForSale").as_deref(), Some("false"));
    let name = part_value(&request, "name").expect("name part");
    // zzz_DEPRECATED(<UTC yyyymmddHHMMSS>)_<name>, cut to 50 characters.
    let (prefix, rest) = name.split_at("zzz_DEPRECATED(".len());
    assert_eq!(prefix, "zzz_DEPRECATED(");
    let (timestamp, rest) = rest.split_at(14);
    assert!(timestamp.chars().all(|c| c.is_ascii_digit()), "{name}");
    assert!(timestamp.starts_with("20"), "{name}");
    assert_eq!(rest, ")_One Hundred Shiny G");
    assert_eq!(name.chars().count(), 50);
    match outcome {
        DeleteOutcome::Retired(what) => assert!(what.contains(&name), "{what}"),
        other => panic!("expected Retired, got {other:?}"),
    }
}

#[tokio::test]
async fn product_discover_and_read() {
    let h = Harness::new(Creds::Key).await;
    h.on_json(
        "GET",
        &format!("{}/creator", products_path()),
        json!({ "developerProducts": [
            { "productId": 5, "name": "100 Gems", "description": "Shiny", "isForSale": true,
              "iconImageAssetId": 61, "priceInformation": { "defaultPriceInRobux": 99 } },
            { "productId": 6, "name": "Retired", "description": "", "isForSale": false,
              "priceInformation": { "defaultPriceInRobux": 10 } },
            { "productId": 7, "name": "Twin", "isForSale": true },
            { "productId": 8, "name": "Twin", "isForSale": true },
        ]}),
    )
    .await;
    h.on_json(
        "GET",
        &format!("{}/5/creator", products_path()),
        json!({ "productId": 5, "name": "100 Gems", "description": "Shiny", "isForSale": true,
                "iconImageAssetId": 61, "priceInformation": { "defaultPriceInRobux": 120 } }),
    )
    .await;

    let declared = product(json!({ "name": "100 Gems", "description": "Shiny", "price": 99 }));
    let found = h
        .provider
        .discover(&declared, &deps(), &hints(false))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs, declared.inputs);
    assert_eq!(found.outputs, json!({ "productId": 5, "iconAssetId": 61 }));

    // Off sale: the price is null so the next deploy puts it back on sale...
    let retired = product(json!({ "name": "Retired", "description": "", "price": 10 }));
    let found = h
        .provider
        .discover(&retired, &deps(), &hints(false))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(
        found.inputs,
        json!({ "name": "Retired", "description": "", "price": null })
    );
    // ...which the update does even though only the sale state differs.
    h.on(
        "PATCH",
        &format!("{}/6", products_path()),
        ResponseTemplate::new(204),
    )
    .await;
    let adopted = state(
        kinds::DEVELOPER_PRODUCT,
        "gems100",
        found.inputs,
        found.outputs,
    );
    h.provider
        .update(&retired, &adopted, &deps())
        .await
        .expect("update");
    let request = h.request("PATCH", "/developer-products/6").await;
    assert_eq!(part_value(&request, "isForSale").as_deref(), Some("true"));
    assert_eq!(part_value(&request, "price").as_deref(), Some("10"));

    let twin = product(json!({ "name": "Twin", "description": "", "price": 1 }));
    let message = invalid_inputs(h.provider.discover(&twin, &deps(), &hints(false)).await);
    assert!(message.contains("7, 8"), "{message}");

    let saved = state(
        kinds::DEVELOPER_PRODUCT,
        "gems100",
        declared.inputs.clone(),
        json!({ "productId": 5 }),
    );
    let read = h
        .provider
        .read(&saved, &deps())
        .await
        .expect("read")
        .expect("some");
    assert_eq!(
        read.inputs,
        json!({ "name": "100 Gems", "description": "Shiny", "price": 120 })
    );
    assert_eq!(read.outputs, json!({ "productId": 5, "iconAssetId": 61 }));
}

#[tokio::test]
async fn managed_pricing_is_sent_on_create_update_and_projected_on_discover_read() {
    let h = Harness::new(Creds::Key).await;
    h.on_json(
        "POST",
        &passes_path(),
        json!({ "gamePassId": 3, "name": "VIP", "isForSale": true, "isManagedPricingEnabled": true }),
    )
    .await;
    h.on_json(
        "POST",
        &products_path(),
        json!({ "productId": 5, "name": "Gems", "isForSale": true, "isManagedPricingEnabled": true }),
    )
    .await;
    h.on(
        "PATCH",
        &format!("{}/3", passes_path()),
        ResponseTemplate::new(204),
    )
    .await;
    h.on(
        "PATCH",
        &format!("{}/5", products_path()),
        ResponseTemplate::new(204),
    )
    .await;
    h.on_json(
        "GET",
        &format!("{}/creator", passes_path()),
        json!({ "gamePasses": [
            { "gamePassId": 3, "name": "VIP", "description": "", "isForSale": true,
              "priceInformation": { "defaultPriceInRobux": 499 }, "isManagedPricingEnabled": false },
        ]}),
    )
    .await;
    h.on_json(
        "GET",
        &format!("{}/3/creator", passes_path()),
        json!({ "gamePassId": 3, "name": "VIP", "description": "", "isForSale": true,
                "priceInformation": { "defaultPriceInRobux": 499 }, "isManagedPricingEnabled": true }),
    )
    .await;
    h.on_json(
        "GET",
        &format!("{}/creator", products_path()),
        json!({ "developerProducts": [
            { "productId": 5, "name": "Gems", "description": "", "isForSale": true,
              "priceInformation": { "defaultPriceInRobux": 99 }, "isManagedPricingEnabled": false },
        ]}),
    )
    .await;
    h.on_json(
        "GET",
        &format!("{}/5/creator", products_path()),
        json!({ "productId": 5, "name": "Gems", "description": "", "isForSale": true,
                "priceInformation": { "defaultPriceInRobux": 99 }, "isManagedPricingEnabled": true }),
    )
    .await;

    // Create sends `isManagedPricingEnabled` when declared.
    let managed_pass = pass(json!({ "name": "VIP", "price": 499, "managedPricing": true }));
    let managed_product = product(json!({ "name": "Gems", "price": 99, "managedPricing": true }));
    h.provider
        .create(&managed_pass, &deps())
        .await
        .expect("create pass");
    h.provider
        .create(&managed_product, &deps())
        .await
        .expect("create product");
    assert_eq!(
        part_value(
            &h.request("POST", &passes_path()).await,
            "isManagedPricingEnabled"
        )
        .as_deref(),
        Some("true")
    );
    assert_eq!(
        part_value(
            &h.request("POST", &products_path()).await,
            "isManagedPricingEnabled"
        )
        .as_deref(),
        Some("true")
    );

    // Update from unmanaged state sends only `isManagedPricingEnabled`.
    let pass_prev = state(
        kinds::GAME_PASS,
        "vip",
        json!({ "name": "VIP", "price": 499 }),
        json!({ "gamePassId": 3 }),
    );
    let prod_prev = state(
        kinds::DEVELOPER_PRODUCT,
        "gems100",
        json!({ "name": "Gems", "price": 99 }),
        json!({ "productId": 5 }),
    );
    h.provider
        .update(&managed_pass, &pass_prev, &deps())
        .await
        .expect("update pass");
    h.provider
        .update(&managed_product, &prod_prev, &deps())
        .await
        .expect("update product");
    assert_eq!(
        part_names(&h.request("PATCH", "/game-passes/3").await),
        vec!["isManagedPricingEnabled"]
    );
    assert_eq!(
        part_names(&h.request("PATCH", "/developer-products/5").await),
        vec!["isManagedPricingEnabled"]
    );

    // Discover reports `managedPricing` only when declared.
    let found_managed = h
        .provider
        .discover(&managed_pass, &deps(), &hints(true))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(
        found_managed.inputs,
        json!({ "name": "VIP", "price": 499, "managedPricing": false })
    );
    let bare_pass = pass(json!({ "name": "VIP", "price": 499 }));
    let found_bare = h
        .provider
        .discover(&bare_pass, &deps(), &hints(true))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found_bare.inputs, bare_pass.inputs);

    let found_managed_prod = h
        .provider
        .discover(&managed_product, &deps(), &hints(true))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(
        found_managed_prod.inputs,
        json!({ "name": "Gems", "price": 99, "managedPricing": false })
    );
    let bare_prod = product(json!({ "name": "Gems", "price": 99 }));
    let found_bare_prod = h
        .provider
        .discover(&bare_prod, &deps(), &hints(true))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found_bare_prod.inputs, bare_prod.inputs);

    // Read reports `managedPricing` when saved inputs manage it.
    let saved_pass = state(
        kinds::GAME_PASS,
        "vip",
        managed_pass.inputs.clone(),
        json!({ "gamePassId": 3 }),
    );
    let read_pass = h
        .provider
        .read(&saved_pass, &deps())
        .await
        .expect("read")
        .expect("some");
    assert_eq!(read_pass.inputs, managed_pass.inputs);

    let saved_prod = state(
        kinds::DEVELOPER_PRODUCT,
        "gems100",
        managed_product.inputs.clone(),
        json!({ "productId": 5 }),
    );
    let read_prod = h
        .provider
        .read(&saved_prod, &deps())
        .await
        .expect("read")
        .expect("some");
    assert_eq!(read_prod.inputs, managed_product.inputs);
}

// ------------------------------------------------------------------------------------ badge

const QUOTA_PATH: &str = "/badges/v1/universes/111/free-badges-quota";
const METADATA_PATH: &str = "/badges/v1/badges/metadata";

fn create_badge_path() -> String {
    format!("/apis/legacy-badges/v1/universes/{UNIVERSE}/badges")
}

fn badge(inputs: Value) -> neomantle_core::ResourceSpec {
    spec(kinds::BADGE, "welcome", inputs)
}

fn welcome(h: &Harness) -> neomantle_core::ResourceSpec {
    let hash = h.file("badge.png", b"badge icon");
    badge(json!({
        "name": "Welcome", "description": "Joined", "enabled": true,
        "iconFilePath": "badge.png", "iconFileHash": hash,
    }))
}

#[tokio::test]
async fn badge_create_is_free_while_the_quota_lasts() {
    let h = Harness::new(Creds::Key).await;
    h.on_json("GET", QUOTA_PATH, json!(3)).await;
    h.on_json(
        "POST",
        &create_badge_path(),
        json!({ "id": 9, "name": "Welcome", "enabled": true, "iconImageId": 77 }),
    )
    .await;
    let spec = welcome(&h);

    let outputs = h.provider.create(&spec, &deps()).await.expect("create");

    assert_eq!(outputs, json!({ "badgeId": 9, "iconAssetId": 77 }));
    // The price is not even looked up while badges are free.
    assert_eq!(
        h.calls().await,
        vec![
            format!("GET {QUOTA_PATH}"),
            format!("POST {}", create_badge_path()),
        ]
    );
    assert!(without_credentials(&h.request("GET", QUOTA_PATH).await));
    let request = h.request("POST", &create_badge_path()).await;
    assert!(with_api_key(&request));
    assert_eq!(part_value(&request, "name").as_deref(), Some("Welcome"));
    assert_eq!(
        part_value(&request, "description").as_deref(),
        Some("Joined")
    );
    assert_eq!(part_value(&request, "expectedCost").as_deref(), Some("0"));
    assert_eq!(
        part_value(&request, "paymentSourceType").as_deref(),
        Some("1")
    );
    assert_eq!(part_value(&request, "isActive").as_deref(), Some("true"));
    assert_eq!(part_value(&request, "files").as_deref(), Some("badge icon"));
    assert_eq!(
        h.provider.auth_requirement(&spec),
        AuthRequirement::ApiKey {
            scopes: vec![
                "legacy-universe.badge:manage-and-spend-robux".to_owned(),
                "legacy-universe.badge:write".to_owned(),
                "legacy-badge:manage".to_owned(),
            ],
            cookie_fallback: true,
        }
    );
}

#[tokio::test]
async fn a_paid_badge_is_refused_without_allow_purchases() {
    let h = Harness::new(Creds::Key).await;
    h.on_json("GET", QUOTA_PATH, json!(0)).await;
    h.on_json("GET", METADATA_PATH, json!({ "badgeCreationPrice": 100 }))
        .await;
    let spec = welcome(&h);

    match h.provider.create(&spec, &deps()).await {
        Err(ProviderError::PurchaseRequired { robux, message }) => {
            assert_eq!(robux, 100);
            assert!(message.contains("badge_welcome"), "{message}");
        }
        other => panic!("expected PurchaseRequired, got {other:?}"),
    }
    // Nothing was created.
    assert_eq!(
        h.calls().await,
        vec![format!("GET {QUOTA_PATH}"), format!("GET {METADATA_PATH}")]
    );
}

#[tokio::test]
async fn a_paid_badge_is_bought_with_allow_purchases_from_the_configured_source() {
    let h = Harness::with(Creds::Key, |options| {
        options.allow_purchases = true;
        options.owner_group_id = Some(5);
        options.payment_source = PaymentSource::Group(5);
    })
    .await;
    h.on_json("GET", QUOTA_PATH, json!(0)).await;
    h.on_json("GET", METADATA_PATH, json!({ "badgeCreationPrice": 100 }))
        .await;
    h.on_json(
        "POST",
        &create_badge_path(),
        json!({ "id": 9, "iconImageId": 77 }),
    )
    .await;
    let spec = welcome(&h);

    let outputs = h.provider.create(&spec, &deps()).await.expect("create");

    assert_eq!(outputs, json!({ "badgeId": 9, "iconAssetId": 77 }));
    let request = h.request("POST", &create_badge_path()).await;
    // The exact price is passed, so Roblox refuses if it changed in the meantime.
    assert_eq!(part_value(&request, "expectedCost").as_deref(), Some("100"));
    assert_eq!(
        part_value(&request, "paymentSourceType").as_deref(),
        Some("2")
    );
}

#[tokio::test]
async fn a_free_price_needs_no_permission() {
    // Roblox reports a price of 0: nothing is spent, so nothing has to be allowed.
    let h = Harness::new(Creds::Key).await;
    h.on_json("GET", QUOTA_PATH, json!(0)).await;
    h.on_json("GET", METADATA_PATH, json!({ "badgeCreationPrice": 0 }))
        .await;
    h.on_json("POST", &create_badge_path(), json!({ "id": 9 }))
        .await;
    let outputs = h
        .provider
        .create(&welcome(&h), &deps())
        .await
        .expect("create");
    assert_eq!(outputs, json!({ "badgeId": 9 }));
}

#[tokio::test]
async fn badge_update_sends_changed_fields_and_the_icon_only_when_it_changed() {
    let h = Harness::new(Creds::Key).await;
    let update_path = "/apis/legacy-badges/v1/badges/9";
    let icon_path = "/apis/legacy-publish/v1/badges/9/icon";
    h.on_json("PATCH", update_path, json!({})).await;
    h.on_json("POST", icon_path, json!({ "targetId": 88 }))
        .await;
    let spec = welcome(&h);
    let prev = state(
        kinds::BADGE,
        "welcome",
        spec.inputs.clone(),
        json!({ "badgeId": 9, "iconAssetId": 77 }),
    );

    // Only `enabled` changes.
    let mut disabled = spec.clone();
    disabled.inputs["enabled"] = json!(false);
    let outputs = h
        .provider
        .update(&disabled, &prev, &deps())
        .await
        .expect("update");
    assert_eq!(outputs, json!({ "badgeId": 9, "iconAssetId": 77 }));
    // Everything is declared, so nothing has to be read; the body is complete all the same.
    assert_eq!(h.calls().await, vec![format!("PATCH {update_path}")]);
    let request = h.request("PATCH", update_path).await;
    assert!(with_api_key(&request));
    assert_eq!(
        body_value(&request),
        json!({ "name": "Welcome", "description": "Joined", "enabled": false })
    );

    // Only the icon changes.
    let mut new_icon = spec.clone();
    new_icon.inputs["iconFileHash"] = json!(h.file("badge.png", b"new badge icon"));
    let outputs = h
        .provider
        .update(&new_icon, &prev, &deps())
        .await
        .expect("update");
    assert_eq!(outputs, json!({ "badgeId": 9, "iconAssetId": 88 }));
    assert_eq!(
        h.calls().await,
        vec![format!("PATCH {update_path}"), format!("POST {icon_path}")]
    );
    let request = h.request("POST", icon_path).await;
    assert!(with_api_key(&request));
    assert_eq!(
        part_value(&request, "Files").as_deref(),
        Some("new badge icon")
    );
}

/// Regression: the legacy badge `PATCH` has no documented partial form; a body without
/// `enabled` could switch a live badge off on a rename. Every update carries name, description
/// and enabled: declared values where there are any, otherwise what Roblox has right now.
#[tokio::test]
async fn badge_update_always_sends_name_description_and_enabled() {
    let h = Harness::new(Creds::Key).await;
    let update_path = "/apis/legacy-badges/v1/badges/9";
    h.on_json("PATCH", update_path, json!({})).await;
    h.on_json(
        "GET",
        "/badges/v1/badges/9",
        json!({ "id": 9, "name": "Welcome", "description": "Written in Studio",
                "enabled": false }),
    )
    .await;
    // Neither description nor enabled is managed.
    let prev = state(
        kinds::BADGE,
        "welcome",
        json!({ "name": "Welcome" }),
        json!({ "badgeId": 9 }),
    );

    h.provider
        .update(&badge(json!({ "name": "Welcome!" })), &prev, &deps())
        .await
        .expect("update");

    assert_eq!(
        h.calls().await,
        vec![
            "GET /badges/v1/badges/9".to_owned(),
            format!("PATCH {update_path}"),
        ]
    );
    // The rename keeps the Studio description and does not re-enable the disabled badge.
    assert_eq!(
        body_value(&h.request("PATCH", update_path).await),
        json!({ "name": "Welcome!", "description": "Written in Studio", "enabled": false })
    );
}

/// Regression: an omitted `description` used to be written as `""` and an omitted `enabled`
/// as `true`, so the first deploy after an import blanked descriptions and re-enabled badges.
#[tokio::test]
async fn an_unmanaged_badge_description_and_enabled_are_never_changed() {
    let h = Harness::new(Creds::Key).await;
    h.on_json("GET", QUOTA_PATH, json!(3)).await;
    h.on_json("POST", &create_badge_path(), json!({ "id": 9 }))
        .await;
    let bare = badge(json!({ "name": "Welcome" }));

    // Create: Roblox needs both, so they start out empty and enabled.
    h.provider.create(&bare, &deps()).await.expect("create");
    let request = h.request("POST", &create_badge_path()).await;
    assert_eq!(part_value(&request, "description").as_deref(), Some(""));
    assert_eq!(part_value(&request, "isActive").as_deref(), Some("true"));

    // Update of state that still carries both (written by an older version): the config does
    // not mention them, so nothing is sent.
    let before = h.calls().await.len();
    let prev = state(
        kinds::BADGE,
        "welcome",
        json!({ "name": "Welcome", "description": "", "enabled": true }),
        json!({ "badgeId": 9 }),
    );
    let outputs = h
        .provider
        .update(&bare, &prev, &deps())
        .await
        .expect("update");
    assert_eq!(outputs, json!({ "badgeId": 9 }));
    assert_eq!(h.calls().await.len(), before, "nothing may be sent");
}

#[tokio::test]
async fn badge_delete_disables_it() {
    let h = Harness::new(Creds::Cookie).await;
    // Cookie route: the same call on badges.roblox.com.
    h.on_json("PATCH", "/badges/v1/badges/9", json!({})).await;
    h.on_json(
        "GET",
        "/badges/v1/badges/9",
        json!({ "id": 9, "name": "Welcome (renamed in Studio)", "description": "Joined",
                "enabled": true }),
    )
    .await;
    let prev = state(
        kinds::BADGE,
        "welcome",
        json!({ "name": "Welcome", "enabled": true }),
        json!({ "badgeId": 9 }),
    );

    let outcome = h.provider.delete(&prev, &deps()).await.expect("delete");

    assert!(matches!(outcome, DeleteOutcome::Retired(_)), "{outcome:?}");
    assert_eq!(
        h.calls().await,
        vec!["GET /badges/v1/badges/9", "PATCH /badges/v1/badges/9"]
    );
    let request = h.request("PATCH", "/badges/v1/badges/9").await;
    assert!(with_cookie(&request));
    // A complete body: name and description as Roblox has them, only `enabled` changes.
    assert_eq!(
        body_value(&request),
        json!({ "name": "Welcome (renamed in Studio)", "description": "Joined",
                "enabled": false })
    );
}

#[tokio::test]
async fn badge_discover_and_read() {
    let h = Harness::new(Creds::None).await;
    h.on_json(
        "GET",
        &format!("/badges/v1/universes/{UNIVERSE}/badges"),
        json!({ "nextPageCursor": null, "data": [
            { "id": 9, "name": "Welcome", "description": "Joined", "enabled": true,
              "iconImageId": 77 },
            { "id": 10, "name": "Twin", "enabled": true },
            { "id": 11, "name": "Twin", "enabled": false },
        ]}),
    )
    .await;
    h.on_json(
        "GET",
        "/badges/v1/badges/9",
        json!({ "id": 9, "name": "Welcome", "description": "Joined", "enabled": false,
                "iconImageId": 78 }),
    )
    .await;
    let declared = badge(json!({
        "name": "Welcome", "description": "Joined", "enabled": true,
        "iconFilePath": "badge.png", "iconFileHash": "local-hash",
    }));

    let found = h
        .provider
        .discover(&declared, &deps(), &hints(true))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs, declared.inputs);
    assert_eq!(found.outputs, json!({ "badgeId": 9, "iconAssetId": 77 }));
    // Badge reads are public: they work with no credentials at all.
    assert!(without_credentials(&h.requests().await[0]));

    let found = h
        .provider
        .discover(&declared, &deps(), &hints(false))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs["iconFileHash"], json!(null));
    assert_eq!(found.inputs["iconFilePath"], json!("badge.png"));

    let twin = badge(json!({ "name": "Twin", "description": "", "enabled": true }));
    let message = invalid_inputs(h.provider.discover(&twin, &deps(), &hints(true)).await);
    assert!(message.contains("10, 11"), "{message}");

    let saved = state(
        kinds::BADGE,
        "welcome",
        declared.inputs.clone(),
        json!({ "badgeId": 9, "iconAssetId": 77 }),
    );
    let read = h
        .provider
        .read(&saved, &deps())
        .await
        .expect("read")
        .expect("some");
    assert_eq!(
        read.inputs,
        json!({ "name": "Welcome", "description": "Joined", "enabled": false,
                "iconFilePath": "badge.png", "iconFileHash": "local-hash" })
    );
    assert_eq!(read.outputs, json!({ "badgeId": 9, "iconAssetId": 78 }));

    // A description and an enabled flag the config does not manage are not reported: the
    // adopted inputs equal the config, so the first deploy leaves the badge as it is.
    let bare = badge(json!({ "name": "Welcome" }));
    let found = h
        .provider
        .discover(&bare, &deps(), &hints(true))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs, bare.inputs);
    let saved = state(
        kinds::BADGE,
        "welcome",
        json!({ "name": "Old name", "enabled": true }),
        json!({ "badgeId": 9 }),
    );
    let read = h
        .provider
        .read(&saved, &deps())
        .await
        .expect("read")
        .expect("some");
    assert_eq!(read.inputs, json!({ "name": "Welcome", "enabled": false }));
}
