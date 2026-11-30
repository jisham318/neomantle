//! Asset aliases ("universe asset names", `rbxgameasset://Images/name`). Cookie only: Roblox
//! publishes no API-key route for `content-aliases-api`.

use serde::{Deserialize, Serialize};

use crate::client::{RequestSpec, RobloxClient, MAX_PAGES};
use crate::error::ApiResult;
use crate::ops;
use crate::serde_util;

/// The `type` value Mantle always sends for an alias that targets an asset.
const ALIAS_TYPE_ASSET: &str = "1";

/// One alias of an experience.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AssetAlias {
    /// Alias name, e.g. `Images/logo`.
    #[serde(
        rename = "Name",
        alias = "name",
        deserialize_with = "serde_util::null_as_default"
    )]
    pub name: String,
    /// The asset the alias points at.
    #[serde(
        rename = "TargetId",
        alias = "targetId",
        deserialize_with = "serde_util::opt_u64"
    )]
    pub target_id: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AliasPage {
    #[serde(
        rename = "Aliases",
        alias = "aliases",
        deserialize_with = "serde_util::null_as_default"
    )]
    aliases: Vec<AssetAlias>,
    #[serde(rename = "FinalPage", alias = "finalPage")]
    final_page: Option<bool>,
}

impl RobloxClient {
    fn alias_url(&self, action: &str) -> String {
        format!(
            "{}/content-aliases-api/v1/universes/{action}",
            self.hosts().apis
        )
    }

    /// Creates an alias `name` → `asset_id`.
    ///
    /// `POST {apis}/content-aliases-api/v1/universes/create-alias?universeId=&name=&type=1&targetId=`
    /// (empty body) — cookie only.
    pub async fn create_asset_alias(
        &self,
        universe_id: u64,
        asset_id: u64,
        name: &str,
    ) -> ApiResult<()> {
        let url = self.alias_url("create-alias");
        self.execute(&ops::ASSET_ALIASES, |_| {
            RequestSpec::post(url.clone())
                .query("universeId", universe_id)
                .query("name", name)
                .query("type", ALIAS_TYPE_ASSET)
                .query("targetId", asset_id)
                .non_idempotent()
        })
        .await?;
        Ok(())
    }

    /// Renames an alias and/or points it at another asset.
    ///
    /// `POST {apis}/content-aliases-api/v1/universes/update-alias?universeId=&oldName=&name=&type=1&targetId=`
    /// — cookie only.
    pub async fn update_asset_alias(
        &self,
        universe_id: u64,
        asset_id: u64,
        previous_name: &str,
        name: &str,
    ) -> ApiResult<()> {
        let url = self.alias_url("update-alias");
        self.execute(&ops::ASSET_ALIASES, |_| {
            RequestSpec::post(url.clone())
                .query("universeId", universe_id)
                .query("oldName", previous_name)
                .query("name", name)
                .query("type", ALIAS_TYPE_ASSET)
                .query("targetId", asset_id)
        })
        .await?;
        Ok(())
    }

    /// Deletes an alias.
    ///
    /// `POST {apis}/content-aliases-api/v1/universes/delete-alias?universeId=&name=` — cookie
    /// only.
    pub async fn delete_asset_alias(&self, universe_id: u64, name: &str) -> ApiResult<()> {
        let url = self.alias_url("delete-alias");
        self.execute(&ops::ASSET_ALIASES, |_| {
            RequestSpec::post(url.clone())
                .query("universeId", universe_id)
                .query("name", name)
        })
        .await?;
        Ok(())
    }

    /// Lists every alias of an experience (all pages; pages are 1-based and end at
    /// `FinalPage`).
    ///
    /// `GET {apis}/content-aliases-api/v1/universes/get-aliases?universeId=&page=` — cookie
    /// only.
    pub async fn list_asset_aliases(&self, universe_id: u64) -> ApiResult<Vec<AssetAlias>> {
        let url = self.alias_url("get-aliases");
        let mut all = Vec::new();
        for page_number in 1..=MAX_PAGES {
            let page: AliasPage = self
                .execute(&ops::ASSET_ALIASES, |_| {
                    RequestSpec::get(url.clone())
                        .query("universeId", universe_id)
                        .query("page", page_number)
                })
                .await?
                .json_or_default()?;
            let empty = page.aliases.is_empty();
            all.extend(page.aliases);
            // A missing FinalPage is treated as the end once a page comes back empty.
            if page.final_page.unwrap_or(empty) {
                break;
            }
        }
        Ok(all)
    }
}
