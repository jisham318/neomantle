//! Experience secrets (`/cloud/v2/universes/{u}/secrets`), read in game with
//! `HttpService:GetSecret`. Secret content is write-only: it is encrypted client-side with the
//! universe's public key (LibSodium sealed box) and never comes back from the API.

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::client::{next_token, RequestSpec, RobloxClient, MAX_PAGES};
use crate::error::{ApiError, ApiResult};
use crate::ops;
use crate::serde_util;

/// A secret's metadata (field names are snake_case on the wire, unlike the rest of v2).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Secret {
    /// The secret's name.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub id: String,
    /// Id of the key the content was encrypted with.
    pub key_id: Option<String>,
    /// Domain restriction (`api.example.com`, `*.example.org`, `*`); empty = private key.
    pub domain: Option<String>,
    /// RFC 3339 creation time.
    pub create_time: Option<String>,
    /// RFC 3339 update time.
    pub update_time: Option<String>,
}

/// The universe's public key for sealing secrets.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SecretPublicKey {
    /// Base64 of the 32-byte X25519 public key (Roblox returns it in the `secret` field).
    #[serde(rename = "secret", deserialize_with = "serde_util::null_as_default")]
    pub public_key: String,
    /// Key id to send back with every sealed value.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub key_id: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SecretPage {
    #[serde(deserialize_with = "serde_util::null_as_default")]
    secrets: Vec<Secret>,
    next_page_cursor: Option<String>,
}

/// Encrypts `plaintext` for the universe with a LibSodium sealed box (`crypto_box_seal`:
/// X25519 + XSalsa20-Poly1305 with an ephemeral key) and returns the base64 ciphertext to
/// send as `secret`.
///
/// `public_key_b64` is [`SecretPublicKey::public_key`].
pub fn seal(public_key_b64: &str, plaintext: &[u8]) -> ApiResult<String> {
    let engine = base64::engine::general_purpose::STANDARD;
    let key_bytes = engine
        .decode(public_key_b64.trim())
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(public_key_b64.trim()))
        .map_err(|_| {
            ApiError::InvalidInput("the secrets public key is not valid base64".to_owned())
        })?;
    let public_key = crypto_box::PublicKey::from_slice(&key_bytes).map_err(|_| {
        ApiError::InvalidInput(format!(
            "the secrets public key has {} bytes, expected 32",
            key_bytes.len()
        ))
    })?;
    let sealed = public_key
        .seal(&mut crypto_box::aead::OsRng, plaintext)
        .map_err(|_| ApiError::InvalidInput("could not encrypt the secret value".to_owned()))?;
    Ok(engine.encode(sealed))
}

fn secret_body(id: Option<&str>, sealed: &str, key_id: &str, domain: Option<&str>) -> Value {
    let mut body = Map::new();
    if let Some(id) = id {
        body.insert("id".to_owned(), json!(id));
    }
    body.insert("secret".to_owned(), json!(sealed));
    body.insert("key_id".to_owned(), json!(key_id));
    if let Some(domain) = domain {
        body.insert("domain".to_owned(), json!(domain));
    }
    Value::Object(body)
}

impl RobloxClient {
    fn secrets_url(&self, universe_id: u64) -> String {
        format!(
            "{}/cloud/v2/universes/{universe_id}/secrets",
            self.hosts().apis
        )
    }

    /// Reads the public key used to seal secret values.
    ///
    /// `GET {apis}/cloud/v2/universes/{universeId}/secrets/public-key` — scope
    /// `universe.secret:read`.
    pub async fn get_secrets_public_key(&self, universe_id: u64) -> ApiResult<SecretPublicKey> {
        let url = format!("{}/public-key", self.secrets_url(universe_id));
        self.execute(&ops::read_secrets(universe_id), |_| {
            RequestSpec::get(url.clone())
        })
        .await?
        .json()
    }

    /// Lists every secret of an experience (all pages; metadata only).
    ///
    /// `GET {apis}/cloud/v2/universes/{universeId}/secrets?limit=500&cursor=` — scope
    /// `universe.secret:read`.
    pub async fn list_secrets(&self, universe_id: u64) -> ApiResult<Vec<Secret>> {
        let url = self.secrets_url(universe_id);
        let op = ops::read_secrets(universe_id);
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let page: SecretPage = self
                .execute(&op, |_| {
                    RequestSpec::get(url.clone())
                        .query("limit", 500)
                        .query_opt("cursor", cursor.as_deref())
                })
                .await?
                .json_or_default()?;
            all.extend(page.secrets);
            cursor = next_token(page.next_page_cursor);
            if cursor.is_none() {
                break;
            }
        }
        Ok(all)
    }

    /// Creates a secret from an already sealed value (see [`seal`]). Roblox answers 409 if the
    /// id exists. Never retried after the request was sent, except on 429.
    ///
    /// `POST {apis}/cloud/v2/universes/{universeId}/secrets` — scope `universe.secret:write`.
    pub async fn create_secret(
        &self,
        universe_id: u64,
        id: &str,
        sealed_value: &str,
        key_id: &str,
        domain: Option<&str>,
    ) -> ApiResult<Secret> {
        let url = self.secrets_url(universe_id);
        let body = secret_body(Some(id), sealed_value, key_id, domain);
        let mut secret: Secret = self
            .execute(&ops::write_secrets(universe_id), |_| {
                RequestSpec::post(url.clone())
                    .json(body.clone())
                    .non_idempotent()
            })
            .await?
            .json_or_default()?;
        if secret.id.is_empty() {
            secret.id = id.to_owned();
        }
        Ok(secret)
    }

    /// Replaces a secret's content, key id and domain with an already sealed value.
    ///
    /// `PATCH {apis}/cloud/v2/universes/{universeId}/secrets/{secretId}` — scope
    /// `universe.secret:write`.
    pub async fn update_secret(
        &self,
        universe_id: u64,
        id: &str,
        sealed_value: &str,
        key_id: &str,
        domain: Option<&str>,
    ) -> ApiResult<Secret> {
        let url = format!("{}/{id}", self.secrets_url(universe_id));
        let body = secret_body(None, sealed_value, key_id, domain);
        let mut secret: Secret = self
            .execute(&ops::write_secrets(universe_id), |_| {
                RequestSpec::patch(url.clone()).json(body.clone())
            })
            .await?
            .json_or_default()?;
        if secret.id.is_empty() {
            secret.id = id.to_owned();
        }
        Ok(secret)
    }

    /// Deletes a secret.
    ///
    /// `DELETE {apis}/cloud/v2/universes/{universeId}/secrets/{secretId}` — scope
    /// `universe.secret:write`.
    pub async fn delete_secret(&self, universe_id: u64, id: &str) -> ApiResult<()> {
        let url = format!("{}/{id}", self.secrets_url(universe_id));
        self.execute(&ops::write_secrets(universe_id), |_| {
            RequestSpec::delete(url.clone())
        })
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_round_trips_with_a_local_keypair() {
        let secret_key = crypto_box::SecretKey::generate(&mut crypto_box::aead::OsRng);
        let engine = base64::engine::general_purpose::STANDARD;
        let public_b64 = engine.encode(secret_key.public_key().as_bytes());

        let plaintext = "s3cr3t tøken ✓".as_bytes();
        let sealed_b64 = seal(&public_b64, plaintext).expect("seal");
        let sealed = engine.decode(&sealed_b64).expect("base64 output");
        // crypto_box_seal overhead: 32-byte ephemeral public key + 16-byte MAC.
        assert_eq!(sealed.len(), plaintext.len() + 48);
        assert_eq!(secret_key.unseal(&sealed).expect("unseal"), plaintext);

        // Sealing is randomised: the same input never produces the same ciphertext.
        assert_ne!(
            seal(&public_b64, plaintext).expect("seal again"),
            sealed_b64
        );

        // Another key cannot open it.
        let other = crypto_box::SecretKey::generate(&mut crypto_box::aead::OsRng);
        assert!(other.unseal(&sealed).is_err());
    }

    #[test]
    fn seal_handles_empty_plaintext_and_padded_input() {
        let secret_key = crypto_box::SecretKey::generate(&mut crypto_box::aead::OsRng);
        let engine = base64::engine::general_purpose::STANDARD;
        let public_b64 = format!("  {}\n", engine.encode(secret_key.public_key().as_bytes()));
        let sealed = engine
            .decode(seal(&public_b64, b"").expect("seal"))
            .expect("base64");
        assert_eq!(secret_key.unseal(&sealed).expect("unseal"), b"");
    }

    #[test]
    fn seal_rejects_bad_keys() {
        assert!(matches!(
            seal("not base64!!!", b"x"),
            Err(ApiError::InvalidInput(_))
        ));
        let short = base64::engine::general_purpose::STANDARD.encode([1u8; 16]);
        let err = seal(&short, b"x").expect_err("short key");
        assert!(err.to_string().contains("16 bytes"), "{err}");
    }

    #[test]
    fn bodies_use_snake_case() {
        assert_eq!(
            secret_body(Some("TOKEN"), "c2VhbGVk", "key-1", Some("*.example.com")),
            json!({"id": "TOKEN", "secret": "c2VhbGVk", "key_id": "key-1", "domain": "*.example.com"})
        );
        assert_eq!(
            secret_body(None, "c2VhbGVk", "key-1", None),
            json!({"secret": "c2VhbGVk", "key_id": "key-1"})
        );
    }
}
