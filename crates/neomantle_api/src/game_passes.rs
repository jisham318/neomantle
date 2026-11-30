//! Game passes (`/game-passes/v1`). API key or cookie on the same URLs.

use serde::{Deserialize, Serialize};

use crate::assets::image_media_type;
use crate::client::{next_token, FileContent, Part, RequestSpec, RobloxClient, MAX_PAGES};
use crate::error::{ApiError, ApiResult};
use crate::ops;
use crate::serde_util;

/// Price details shared by game passes and developer products.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PriceInformation {
    /// Default price in Robux; absent when the item has no price.
    pub default_price_in_robux: Option<u64>,
    /// `PriceOptimization` | `UserFixedPrice` | `RegionalPricing` | …
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub enabled_features: Vec<String>,
}

/// `GamePassConfigV2`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GamePass {
    /// Game pass id.
    #[serde(deserialize_with = "serde_util::u64_or_zero")]
    pub game_pass_id: u64,
    /// Name.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub name: String,
    /// Description.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub description: String,
    /// Whether the pass is on sale.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub is_for_sale: bool,
    /// Icon image asset id.
    #[serde(deserialize_with = "serde_util::opt_u64")]
    pub icon_asset_id: Option<u64>,
    /// Creation time.
    pub created_timestamp: Option<String>,
    /// Update time.
    pub updated_timestamp: Option<String>,
    /// Price details.
    pub price_information: Option<PriceInformation>,
    /// Managed pricing flag.
    pub is_managed_pricing_enabled: Option<bool>,
    /// Trial flag.
    pub is_trial_enabled: Option<bool>,
}

impl GamePass {
    /// The default price in Robux, if any.
    pub fn price(&self) -> Option<u64> {
        self.price_information
            .as_ref()
            .and_then(|p| p.default_price_in_robux)
    }
}

/// Fields to send when creating or updating a game pass. On update only the fields that are
/// set are changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GamePassWrite {
    /// Name (required on create).
    pub name: Option<String>,
    /// Description.
    pub description: Option<String>,
    /// On sale or not. There is no delete: take a pass off sale instead.
    pub is_for_sale: Option<bool>,
    /// Default price in Robux.
    pub price: Option<u64>,
    /// Icon image (≤ 5 MB).
    pub icon: Option<FileContent>,
    /// Managed pricing.
    pub is_managed_pricing_enabled: Option<bool>,
    /// Trial (requires the pass to be on sale).
    pub is_trial_enabled: Option<bool>,
}

impl GamePassWrite {
    fn parts(&self) -> Vec<Part> {
        let mut parts = Vec::new();
        if let Some(v) = &self.name {
            parts.push(Part::text("name", v.clone()));
        }
        if let Some(v) = &self.description {
            parts.push(Part::text("description", v.clone()));
        }
        if let Some(v) = self.is_for_sale {
            parts.push(Part::text("isForSale", v.to_string()));
        }
        if let Some(v) = self.price {
            parts.push(Part::text("price", v.to_string()));
        }
        if let Some(v) = self.is_managed_pricing_enabled {
            parts.push(Part::text("isManagedPricingEnabled", v.to_string()));
        }
        if let Some(v) = self.is_trial_enabled {
            parts.push(Part::text("isTrialEnabled", v.to_string()));
        }
        if let Some(file) = &self.icon {
            parts.push(Part::file("imageFile", file, image_media_type(file)));
        }
        parts
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct GamePassPage {
    #[serde(deserialize_with = "serde_util::null_as_default")]
    game_passes: Vec<GamePass>,
    next_page_token: Option<String>,
}

impl RobloxClient {
    fn game_passes_url(&self, universe_id: u64) -> String {
        format!(
            "{}/game-passes/v1/universes/{universe_id}/game-passes",
            self.hosts().apis
        )
    }

    /// Creates a game pass. Never retried after the request was sent, except on 429.
    ///
    /// `POST {apis}/game-passes/v1/universes/{universeId}/game-passes` (multipart: `name`,
    /// `description`, `isForSale`, `price`, `imageFile`, …) — scope `game-pass:write`, or the
    /// cookie.
    pub async fn create_game_pass(
        &self,
        universe_id: u64,
        pass: &GamePassWrite,
    ) -> ApiResult<GamePass> {
        if pass.name.as_deref().is_none_or(str::is_empty) {
            return Err(ApiError::InvalidInput(
                "a game pass needs a name".to_owned(),
            ));
        }
        let url = self.game_passes_url(universe_id);
        let parts = pass.parts();
        self.execute(&ops::write_game_passes(universe_id), |_| {
            RequestSpec::post(url.clone())
                .multipart(parts.clone())
                .non_idempotent()
        })
        .await?
        .json()
    }

    /// Updates a game pass; only the fields set in `pass` change. Roblox answers 204.
    ///
    /// An update that carries an icon uploads a new image asset each time it is accepted, so
    /// it is never repeated after the request was sent, except on 429.
    ///
    /// `PATCH {apis}/game-passes/v1/universes/{universeId}/game-passes/{gamePassId}`
    /// (multipart) — scope `game-pass:write`, or the cookie.
    pub async fn update_game_pass(
        &self,
        universe_id: u64,
        game_pass_id: u64,
        pass: &GamePassWrite,
    ) -> ApiResult<()> {
        let parts = pass.parts();
        if parts.is_empty() {
            return Ok(());
        }
        let url = format!("{}/{game_pass_id}", self.game_passes_url(universe_id));
        let uploads_icon = pass.icon.is_some();
        self.execute(&ops::write_game_passes(universe_id), |_| {
            let spec = RequestSpec::patch(url.clone()).multipart(parts.clone());
            if uploads_icon {
                spec.non_idempotent()
            } else {
                spec
            }
        })
        .await?;
        Ok(())
    }

    /// Reads one game pass with its creator-only details.
    ///
    /// `GET {apis}/game-passes/v1/universes/{universeId}/game-passes/{gamePassId}/creator` —
    /// scope `game-pass:read`, or the cookie.
    pub async fn get_game_pass(&self, universe_id: u64, game_pass_id: u64) -> ApiResult<GamePass> {
        let url = format!(
            "{}/{game_pass_id}/creator",
            self.game_passes_url(universe_id)
        );
        self.execute(&ops::read_game_passes(universe_id), |_| {
            RequestSpec::get(url.clone())
        })
        .await?
        .json()
    }

    /// Lists every game pass of an experience (all pages).
    ///
    /// `GET {apis}/game-passes/v1/universes/{universeId}/game-passes/creator?pageSize=&pageToken=`
    /// — scope `game-pass:read`, or the cookie.
    pub async fn list_game_passes(&self, universe_id: u64) -> ApiResult<Vec<GamePass>> {
        let url = format!("{}/creator", self.game_passes_url(universe_id));
        let op = ops::read_game_passes(universe_id);
        let mut passes = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let page: GamePassPage = self
                .execute(&op, |_| {
                    RequestSpec::get(url.clone())
                        .query("pageSize", 50)
                        .query_opt("pageToken", token.as_deref())
                })
                .await?
                .json_or_default()?;
            passes.extend(page.game_passes);
            token = next_token(page.next_page_token);
            if token.is_none() {
                break;
            }
        }
        Ok(passes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_spec_shape() {
        let p: GamePass = serde_json::from_str(
            r#"{"gamePassId":3,"name":"VIP","description":"d","isForSale":true,"iconAssetId":4,
                "createdTimestamp":"t","updatedTimestamp":"t",
                "priceInformation":{"defaultPriceInRobux":499,"enabledFeatures":["RegionalPricing"]},
                "isManagedPricingEnabled":false,"isTrialEnabled":false}"#,
        )
        .expect("game pass");
        assert_eq!(p.game_pass_id, 3);
        assert_eq!(p.price(), Some(499));
        let off_sale: GamePass = serde_json::from_str(
            r#"{"gamePassId":"3","name":"VIP","description":null,"isForSale":false,"priceInformation":null}"#,
        )
        .expect("off-sale game pass");
        assert_eq!(off_sale.game_pass_id, 3);
        assert_eq!(off_sale.price(), None);
    }
}
