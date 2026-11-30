//! Developer products (`/developer-products/v2`). API key or cookie on the same URLs.

use serde::{Deserialize, Serialize};

use crate::assets::image_media_type;
use crate::client::{next_token, FileContent, Part, RequestSpec, RobloxClient, MAX_PAGES};
use crate::error::{ApiError, ApiResult};
use crate::game_passes::PriceInformation;
use crate::ops;
use crate::serde_util;

/// `DeveloperProductConfigV2`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DeveloperProduct {
    /// Product id (the id `MarketplaceService:PromptProductPurchase` takes).
    #[serde(deserialize_with = "serde_util::u64_or_zero")]
    pub product_id: u64,
    /// Name (unique per experience).
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub name: String,
    /// Description.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub description: String,
    /// Icon image asset id.
    #[serde(deserialize_with = "serde_util::opt_u64")]
    pub icon_image_asset_id: Option<u64>,
    /// Owning universe.
    #[serde(deserialize_with = "serde_util::opt_u64")]
    pub universe_id: Option<u64>,
    /// Whether the product is on sale.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub is_for_sale: bool,
    /// Price details.
    pub price_information: Option<PriceInformation>,
    /// True when the product cannot be modified (e.g. created as a commerce product).
    pub is_immutable: Option<bool>,
    /// Creation time.
    pub created_timestamp: Option<String>,
    /// Update time.
    pub updated_timestamp: Option<String>,
    /// Managed pricing flag.
    pub is_managed_pricing_enabled: Option<bool>,
}

impl DeveloperProduct {
    /// The default price in Robux, if any.
    pub fn price(&self) -> Option<u64> {
        self.price_information
            .as_ref()
            .and_then(|p| p.default_price_in_robux)
    }
}

/// Fields to send when creating or updating a developer product. On update only the fields
/// that are set are changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeveloperProductWrite {
    /// Name (required on create).
    pub name: Option<String>,
    /// Description.
    pub description: Option<String>,
    /// On sale or not. There is no delete: take a product off sale instead.
    pub is_for_sale: Option<bool>,
    /// Default price in Robux.
    pub price: Option<u64>,
    /// Icon image (≤ 5 MB).
    pub icon: Option<FileContent>,
    /// Managed pricing.
    pub is_managed_pricing_enabled: Option<bool>,
}

impl DeveloperProductWrite {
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
        if let Some(file) = &self.icon {
            parts.push(Part::file("imageFile", file, image_media_type(file)));
        }
        parts
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct DeveloperProductPage {
    #[serde(deserialize_with = "serde_util::null_as_default")]
    developer_products: Vec<DeveloperProduct>,
    next_page_token: Option<String>,
}

impl RobloxClient {
    fn developer_products_url(&self, universe_id: u64) -> String {
        format!(
            "{}/developer-products/v2/universes/{universe_id}/developer-products",
            self.hosts().apis
        )
    }

    /// Creates a developer product. Never retried after the request was sent, except on 429.
    ///
    /// `POST {apis}/developer-products/v2/universes/{universeId}/developer-products`
    /// (multipart: `name`, `description`, `isForSale`, `price`, `imageFile`, …) — scope
    /// `developer-product:write`, or the cookie.
    pub async fn create_developer_product(
        &self,
        universe_id: u64,
        product: &DeveloperProductWrite,
    ) -> ApiResult<DeveloperProduct> {
        if product.name.as_deref().is_none_or(str::is_empty) {
            return Err(ApiError::InvalidInput(
                "a developer product needs a name".to_owned(),
            ));
        }
        let url = self.developer_products_url(universe_id);
        let parts = product.parts();
        self.execute(&ops::write_developer_products(universe_id), |_| {
            RequestSpec::post(url.clone())
                .multipart(parts.clone())
                .non_idempotent()
        })
        .await?
        .json()
    }

    /// Updates a developer product; only the fields set in `product` change. Roblox answers
    /// 204.
    ///
    /// An update that carries an icon uploads a new image asset each time it is accepted, so
    /// it is never repeated after the request was sent, except on 429.
    ///
    /// `PATCH {apis}/developer-products/v2/universes/{universeId}/developer-products/{productId}`
    /// (multipart) — scope `developer-product:write`, or the cookie.
    pub async fn update_developer_product(
        &self,
        universe_id: u64,
        product_id: u64,
        product: &DeveloperProductWrite,
    ) -> ApiResult<()> {
        let parts = product.parts();
        if parts.is_empty() {
            return Ok(());
        }
        let url = format!("{}/{product_id}", self.developer_products_url(universe_id));
        let uploads_icon = product.icon.is_some();
        self.execute(&ops::write_developer_products(universe_id), |_| {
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

    /// Reads one developer product with its creator-only details.
    ///
    /// `GET {apis}/developer-products/v2/universes/{universeId}/developer-products/{productId}/creator`
    /// — scope `developer-product:read`, or the cookie.
    pub async fn get_developer_product(
        &self,
        universe_id: u64,
        product_id: u64,
    ) -> ApiResult<DeveloperProduct> {
        let url = format!(
            "{}/{product_id}/creator",
            self.developer_products_url(universe_id)
        );
        self.execute(&ops::read_developer_products(universe_id), |_| {
            RequestSpec::get(url.clone())
        })
        .await?
        .json()
    }

    /// Lists every developer product of an experience (all pages).
    ///
    /// `GET {apis}/developer-products/v2/universes/{universeId}/developer-products/creator?pageSize=&pageToken=`
    /// — scope `developer-product:read`, or the cookie.
    pub async fn list_developer_products(
        &self,
        universe_id: u64,
    ) -> ApiResult<Vec<DeveloperProduct>> {
        let url = format!("{}/creator", self.developer_products_url(universe_id));
        let op = ops::read_developer_products(universe_id);
        let mut products = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let page: DeveloperProductPage = self
                .execute(&op, |_| {
                    RequestSpec::get(url.clone())
                        .query("pageSize", 50)
                        .query_opt("pageToken", token.as_deref())
                })
                .await?
                .json_or_default()?;
            products.extend(page.developer_products);
            token = next_token(page.next_page_token);
            if token.is_none() {
                break;
            }
        }
        Ok(products)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_spec_shape() {
        let p: DeveloperProduct = serde_json::from_str(
            r#"{"productId":5,"name":"100 Gems","description":"d","iconImageAssetId":null,
                "universeId":1,"isForSale":true,
                "priceInformation":{"defaultPriceInRobux":99,"enabledFeatures":[]},
                "isImmutable":false,"createdTimestamp":"t","updatedTimestamp":"t",
                "isManagedPricingEnabled":false}"#,
        )
        .expect("developer product");
        assert_eq!(p.product_id, 5);
        assert_eq!(p.price(), Some(99));
        assert_eq!(p.icon_image_asset_id, None);
    }
}
