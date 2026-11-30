//! `secret`.

use std::sync::Arc;

use base64::Engine;
use crypto_box::aead::OsRng;
use crypto_box::SecretKey;
use neomantle_config::sha256_hex;
use neomantle_core::{kinds, AuthRequirement, DeleteOutcome, Provider};
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::*;

const VALUE: &str = "s3cr3t-matchmaker-token";

fn secrets_path() -> String {
    format!("/apis/cloud/v2/universes/{UNIVERSE}/secrets")
}

fn secret(domain: Option<&str>) -> neomantle_core::ResourceSpec {
    let mut inputs = json!({
        "name": "MATCHMAKER_TOKEN",
        "env": "MATCHMAKER_TOKEN_VALUE",
        "valueHash": sha256_hex(VALUE.as_bytes()),
    });
    if let Some(domain) = domain {
        inputs["domain"] = json!(domain);
    }
    spec(kinds::SECRET, "MATCHMAKER_TOKEN", inputs)
}

/// A provider whose environment has the secret's value, and the key pair whose public half the
/// mock server hands out.
async fn harness(creds: Creds) -> (Harness, SecretKey) {
    let h = Harness::with(creds, |options| {
        options.env = Arc::new(|name| (name == "MATCHMAKER_TOKEN_VALUE").then(|| VALUE.to_owned()));
    })
    .await;
    let key = SecretKey::generate(&mut OsRng);
    let public = base64::engine::general_purpose::STANDARD.encode(key.public_key().as_bytes());
    h.on_json(
        "GET",
        &format!("{}/public-key", secrets_path()),
        json!({ "secret": public, "key_id": "key-1" }),
    )
    .await;
    (h, key)
}

/// Opens the sealed value of a create or update request body.
fn unseal(key: &SecretKey, body: &Value) -> String {
    let sealed = base64::engine::general_purpose::STANDARD
        .decode(body["secret"].as_str().expect("sealed value"))
        .expect("base64");
    String::from_utf8(key.unseal(&sealed).expect("sealed for the served key")).expect("utf-8")
}

#[tokio::test]
async fn secret_create_seals_the_value_with_the_experience_key() {
    let (h, key) = harness(Creds::Key).await;
    h.on_json("POST", &secrets_path(), json!({ "id": "MATCHMAKER_TOKEN" }))
        .await;
    let spec = secret(Some("*.example.com"));

    let outputs = h.provider.create(&spec, &deps()).await.expect("create");

    assert_eq!(outputs, json!({}));
    assert_eq!(
        h.calls().await,
        vec![
            format!("GET {}/public-key", secrets_path()),
            format!("POST {}", secrets_path()),
        ]
    );
    let request = h.request("POST", &secrets_path()).await;
    assert!(with_api_key(&request));
    let body = body_value(&request);
    assert_eq!(body["id"], json!("MATCHMAKER_TOKEN"));
    assert_eq!(body["key_id"], json!("key-1"));
    assert_eq!(body["domain"], json!("*.example.com"));
    // Round trip: what was sent opens with the private key to exactly the value.
    assert_eq!(unseal(&key, &body), VALUE);
    // And the value itself never travels in the clear.
    assert!(!body_text(&request).contains(VALUE));
    assert_eq!(
        h.provider.auth_requirement(&spec),
        AuthRequirement::ApiKey {
            scopes: vec![
                "universe.secret:read".to_owned(),
                "universe.secret:write".to_owned()
            ],
            cookie_fallback: false,
        }
    );
}

#[tokio::test]
async fn secret_create_updates_instead_when_it_already_exists() {
    let (h, key) = harness(Creds::Key).await;
    h.on(
        "POST",
        &secrets_path(),
        ResponseTemplate::new(409)
            .set_body_json(json!({ "code": "ALREADY_EXISTS", "message": "Secret exists" })),
    )
    .await;
    let update_path = format!("{}/MATCHMAKER_TOKEN", secrets_path());
    h.on_json("PATCH", &update_path, json!({ "id": "MATCHMAKER_TOKEN" }))
        .await;

    let outputs = h
        .provider
        .create(&secret(None), &deps())
        .await
        .expect("create");

    assert_eq!(outputs, json!({}));
    assert_eq!(
        h.calls().await,
        vec![
            format!("GET {}/public-key", secrets_path()),
            format!("POST {}", secrets_path()),
            format!("PATCH {update_path}"),
        ]
    );
    let request = h.request("PATCH", &update_path).await;
    assert!(with_api_key(&request));
    let body = body_value(&request);
    assert_eq!(unseal(&key, &body), VALUE);
    assert_eq!(body["key_id"], json!("key-1"));
    // No domain is declared, so none is sent.
    assert_eq!(body.get("domain"), None);
    assert_eq!(body.get("id"), None);
}

#[tokio::test]
async fn secret_update_patches_the_sealed_value() {
    let (h, key) = harness(Creds::Key).await;
    let update_path = format!("{}/MATCHMAKER_TOKEN", secrets_path());
    h.on_json("PATCH", &update_path, json!({})).await;
    let spec = secret(Some("api.example.com"));
    let mut before = spec.inputs.clone();
    before["valueHash"] = json!("hash-of-the-old-value");
    let prev = state(kinds::SECRET, "MATCHMAKER_TOKEN", before, json!({}));

    let outputs = h
        .provider
        .update(&spec, &prev, &deps())
        .await
        .expect("update");

    assert_eq!(outputs, json!({}));
    assert_eq!(
        h.calls().await,
        vec![
            format!("GET {}/public-key", secrets_path()),
            format!("PATCH {update_path}"),
        ]
    );
    let body = body_value(&h.request("PATCH", &update_path).await);
    assert_eq!(unseal(&key, &body), VALUE);
    assert_eq!(body["domain"], json!("api.example.com"));
}

#[tokio::test]
async fn secret_update_recreates_a_secret_that_is_gone() {
    let (h, key) = harness(Creds::Key).await;
    let update_path = format!("{}/MATCHMAKER_TOKEN", secrets_path());
    h.on(
        "PATCH",
        &update_path,
        ResponseTemplate::new(404).set_body_json(json!({ "code": "NOT_FOUND", "message": "x" })),
    )
    .await;
    h.on_json("POST", &secrets_path(), json!({})).await;
    let spec = secret(None);
    let prev = state(
        kinds::SECRET,
        "MATCHMAKER_TOKEN",
        spec.inputs.clone(),
        json!({}),
    );

    h.provider
        .update(&spec, &prev, &deps())
        .await
        .expect("update");

    let body = body_value(&h.request("POST", &secrets_path()).await);
    assert_eq!(body["id"], json!("MATCHMAKER_TOKEN"));
    assert_eq!(unseal(&key, &body), VALUE);
}

#[tokio::test]
async fn an_unset_variable_is_invalid_inputs_naming_it() {
    let h = Harness::new(Creds::Key).await;
    let message = invalid_inputs(h.provider.create(&secret(None), &deps()).await);
    assert!(message.contains("MATCHMAKER_TOKEN_VALUE"), "{message}");
    assert!(message.contains("not set"), "{message}");
    // Nothing is fetched or sent for a value that does not exist.
    assert!(h.calls().await.is_empty());

    // An empty value counts as unset, as it does when the config is hashed.
    let empty = Harness::with(Creds::Key, |options| {
        options.env = Arc::new(|_| Some(String::new()));
    })
    .await;
    invalid_inputs(empty.provider.create(&secret(None), &deps()).await);
}

/// The spec of the secret on a machine where its environment variable is not set.
fn secret_without_a_value(domain: Option<&str>) -> neomantle_core::ResourceSpec {
    let mut spec = secret(domain);
    spec.inputs["valueHash"] = json!(null);
    spec
}

/// Regression: a secret whose variable is unset on this machine used to fail the deploy. On
/// update it is left alone: nothing is fetched, nothing is written.
#[tokio::test]
async fn an_update_without_the_value_leaves_the_secret_alone() {
    // The provider's environment is empty, as the config's was when it hashed `null`.
    let h = Harness::new(Creds::Key).await;
    for domain in [None, Some("api.example.com")] {
        let prev = state(
            kinds::SECRET,
            "MATCHMAKER_TOKEN",
            secret(domain).inputs,
            json!({ "kept": true }),
        );
        let outputs = h
            .provider
            .update(&secret_without_a_value(domain), &prev, &deps())
            .await
            .expect("update");
        // The outputs come back unchanged.
        assert_eq!(outputs, json!({ "kept": true }));
    }
    assert!(h.calls().await.is_empty());
}

#[tokio::test]
async fn a_domain_change_without_the_value_names_the_variable() {
    let h = Harness::new(Creds::Key).await;
    let prev = state(
        kinds::SECRET,
        "MATCHMAKER_TOKEN",
        secret(Some("api.example.com")).inputs,
        json!({}),
    );
    // Roblox only takes a new domain together with the value, so this cannot be applied.
    let message = invalid_inputs(
        h.provider
            .update(
                &secret_without_a_value(Some("*.example.com")),
                &prev,
                &deps(),
            )
            .await,
    );
    assert!(message.contains("MATCHMAKER_TOKEN_VALUE"), "{message}");
    assert!(message.contains("domain"), "{message}");
    assert!(h.calls().await.is_empty());
}

#[tokio::test]
async fn a_create_without_the_value_is_still_an_error() {
    let h = Harness::new(Creds::Key).await;
    let message = invalid_inputs(
        h.provider
            .create(&secret_without_a_value(None), &deps())
            .await,
    );
    assert!(message.contains("MATCHMAKER_TOKEN_VALUE"), "{message}");
    assert!(h.calls().await.is_empty());
}

/// `refresh` notices a secret that was deleted on Roblox: it reads back with no known value,
/// which differs from any declared value, so the next deploy that has the value writes it
/// (and that write creates the secret again, see `secret_update_recreates_a_secret_that_is_gone`).
#[tokio::test]
async fn a_secret_that_is_gone_reads_back_without_a_value() {
    let h = Harness::new(Creds::Key).await;
    h.on_json(
        "GET",
        &secrets_path(),
        json!({ "secrets": [{ "id": "OTHER", "key_id": "key-1" }] }),
    )
    .await;
    let declared = secret(Some("*.example.com"));
    let saved = state(
        kinds::SECRET,
        "MATCHMAKER_TOKEN",
        declared.inputs.clone(),
        json!({}),
    );
    let read = h
        .provider
        .read(&saved, &deps())
        .await
        .expect("read")
        .expect("reported, not kept as it was");
    assert_eq!(
        read.inputs,
        json!({
            "name": "MATCHMAKER_TOKEN",
            "env": "MATCHMAKER_TOKEN_VALUE",
            "valueHash": null,
        })
    );
    assert_ne!(read.inputs, declared.inputs);
}

#[tokio::test]
async fn secret_delete_deletes_and_tolerates_a_missing_secret() {
    let h = Harness::new(Creds::Key).await;
    let delete_path = format!("{}/MATCHMAKER_TOKEN", secrets_path());
    h.on_json("DELETE", &delete_path, json!({})).await;
    let prev = state(
        kinds::SECRET,
        "MATCHMAKER_TOKEN",
        secret(None).inputs,
        json!({}),
    );

    assert_eq!(
        h.provider.delete(&prev, &deps()).await.expect("delete"),
        DeleteOutcome::Deleted
    );
    assert_eq!(h.calls().await, vec![format!("DELETE {delete_path}")]);
    assert!(with_api_key(&h.request("DELETE", &delete_path).await));

    // Already gone on Roblox: still deleted, not an error.
    let gone = Harness::new(Creds::Key).await;
    gone.on(
        "DELETE",
        &delete_path,
        ResponseTemplate::new(404).set_body_json(json!({ "code": "NOT_FOUND", "message": "x" })),
    )
    .await;
    assert_eq!(
        gone.provider.delete(&prev, &deps()).await.expect("delete"),
        DeleteOutcome::Deleted
    );
}

#[tokio::test]
async fn secret_discover_and_read() {
    let h = Harness::new(Creds::Key).await;
    h.on_json(
        "GET",
        &secrets_path(),
        json!({ "secrets": [
            { "id": "OTHER", "key_id": "key-1" },
            { "id": "MATCHMAKER_TOKEN", "key_id": "key-1", "domain": "*.example.com" },
        ]}),
    )
    .await;
    let declared = secret(Some("*.example.com"));

    // The value is assumed current: adopted with inputs equal to the config.
    let found = h
        .provider
        .discover(&declared, &deps(), &hints(true))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs, declared.inputs);
    assert_eq!(found.outputs, json!({}));
    assert!(with_api_key(&h.requests().await[0]));

    // Otherwise the hash is null and the first deploy writes the value.
    let found = h
        .provider
        .discover(&declared, &deps(), &hints(false))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs["valueHash"], json!(null));
    assert_eq!(found.inputs["env"], json!("MATCHMAKER_TOKEN_VALUE"));

    // A domain the config does not declare is not reported.
    let found = h
        .provider
        .discover(&secret(None), &deps(), &hints(true))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs, secret(None).inputs);

    // A different declared domain shows as a difference.
    let found = h
        .provider
        .discover(&secret(Some("api.example.com")), &deps(), &hints(true))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs["domain"], json!("*.example.com"));

    let mut unknown = secret(None);
    unknown.inputs["name"] = json!("NOPE");
    assert_eq!(
        h.provider
            .discover(&unknown, &deps(), &hints(true))
            .await
            .expect("discover"),
        None
    );

    // Refresh keeps the saved hash.
    let saved = state(
        kinds::SECRET,
        "MATCHMAKER_TOKEN",
        declared.inputs.clone(),
        json!({}),
    );
    let read = h
        .provider
        .read(&saved, &deps())
        .await
        .expect("read")
        .expect("some");
    assert_eq!(read.inputs, declared.inputs);
}
