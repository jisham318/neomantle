//! Places: Open Cloud v2 read/update, public listing, place file publishing, and the
//! cookie-only legacy settings / create / remove endpoints.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::client::{
    next_token, to_json, CursorPage, FileContent, RequestSpec, RobloxClient, MAX_PAGES,
};
use crate::error::{ApiError, ApiResult};
use crate::ops;
use crate::serde_util::{self, api_enum};
use crate::universes::BASEPLATE_TEMPLATE_PLACE_ID;

/// `Place` as returned by `GET /cloud/v2/universes/{u}/places/{p}`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Place {
    /// `universes/{u}/places/{p}`.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub path: String,
    /// RFC 3339 creation time.
    pub create_time: Option<String>,
    /// RFC 3339 update time.
    pub update_time: Option<String>,
    /// Place name. For the root place this is also the experience name.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub display_name: String,
    /// Place description.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub description: String,
    /// Maximum players per server.
    pub server_size: Option<u32>,
    /// Whether this is the universe's root (start) place.
    pub root: Option<bool>,
    /// Whether the place was created at runtime.
    pub universe_runtime_creation: Option<bool>,
}

impl Place {
    /// The place id parsed from `path`.
    pub fn id(&self) -> Option<u64> {
        serde_util::trailing_id(&self.path)
    }
}

/// A partial update of a place; only fields that are set are named in the field mask.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlaceUpdate {
    /// New name.
    pub display_name: Option<String>,
    /// New description.
    pub description: Option<String>,
    /// New maximum players per server.
    pub server_size: Option<u32>,
}

impl PlaceUpdate {
    /// The `updateMask` field names.
    pub fn field_mask(&self) -> Vec<&'static str> {
        let mut mask = Vec::new();
        if self.display_name.is_some() {
            mask.push("displayName");
        }
        if self.description.is_some() {
            mask.push("description");
        }
        if self.server_size.is_some() {
            mask.push("serverSize");
        }
        mask
    }

    /// The JSON body.
    pub fn body(&self) -> Value {
        let mut body = Map::new();
        if let Some(v) = &self.display_name {
            body.insert("displayName".to_owned(), json!(v));
        }
        if let Some(v) = &self.description {
            body.insert("description".to_owned(), json!(v));
        }
        if let Some(v) = self.server_size {
            body.insert("serverSize".to_owned(), json!(v));
        }
        Value::Object(body)
    }
}

/// One entry of `GET develop.roblox.com/v1/universes/{u}/places`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DevelopPlace {
    /// Place id.
    #[serde(deserialize_with = "serde_util::u64_or_zero")]
    pub id: u64,
    /// Universe id.
    #[serde(deserialize_with = "serde_util::opt_u64")]
    pub universe_id: Option<u64>,
    /// Place name.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub name: String,
    /// Place description.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub description: String,
}

api_enum! {
    /// Server fill: how many slots are reserved for friends.
    pub enum SocialSlotType {
        Automatic = ("Automatic", 1), Empty = ("Empty", 2), Custom = ("Custom", 3),
    }
}

/// Legacy place model (`GET develop.roblox.com/v2/places/{p}`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LegacyPlace {
    /// Place id.
    #[serde(deserialize_with = "serde_util::u64_or_zero")]
    pub id: u64,
    /// Universe id.
    #[serde(deserialize_with = "serde_util::opt_u64")]
    pub universe_id: Option<u64>,
    /// Name.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub name: String,
    /// Description.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub description: String,
    /// Maximum players per server.
    pub max_player_count: Option<u32>,
    /// Server fill mode.
    pub social_slot_type: Option<SocialSlotType>,
    /// Reserved slots when the mode is `Custom`.
    pub custom_social_slots_count: Option<u32>,
    /// Whether others may copy the place.
    pub allow_copying: Option<bool>,
    /// Latest saved version number.
    pub current_saved_version: Option<u64>,
    /// Whether this is the root place.
    pub is_root_place: Option<bool>,
}

/// Body of `PATCH develop.roblox.com/v2/places/{p}`; `None` fields are not sent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LegacyPlaceUpdate {
    /// Name (prefer Open Cloud `displayName`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Description (prefer Open Cloud).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Maximum players (prefer Open Cloud `serverSize`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_player_count: Option<u32>,
    /// Server fill mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub social_slot_type: Option<SocialSlotType>,
    /// Reserved slots; only meaningful with `Custom`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_social_slots_count: Option<u32>,
    /// Whether others may copy the place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_copying: Option<bool>,
}

/// Whether a published place file becomes the live version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlaceVersionType {
    /// Saved but not published.
    Saved,
    /// Saved and published.
    Published,
}

impl PlaceVersionType {
    /// The `versionType` query value.
    pub const fn as_str(&self) -> &'static str {
        match self {
            PlaceVersionType::Saved => "Saved",
            PlaceVersionType::Published => "Published",
        }
    }
}

/// The request content type for a place file, from its extension: `.rbxl` →
/// `application/octet-stream`, `.rbxlx` → `application/xml`.
pub fn place_file_content_type(file_name: &str) -> Option<&'static str> {
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".rbxlx") {
        Some("application/xml")
    } else if lower.ends_with(".rbxl") {
        Some("application/octet-stream")
    } else {
        None
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct PublishResponse {
    #[serde(deserialize_with = "serde_util::opt_u64")]
    version_number: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct CreatePlaceResponse {
    #[serde(deserialize_with = "serde_util::opt_u64")]
    place_id: Option<u64>,
}

impl RobloxClient {
    /// Reads a place.
    ///
    /// `GET {apis}/cloud/v2/universes/{universeId}/places/{placeId}` — API key; no scope listed.
    pub async fn get_place(&self, universe_id: u64, place_id: u64) -> ApiResult<Place> {
        let url = format!(
            "{}/cloud/v2/universes/{universe_id}/places/{place_id}",
            self.hosts().apis
        );
        self.execute(&ops::get_place(universe_id), |_| {
            RequestSpec::get(url.clone())
        })
        .await?
        .json()
    }

    /// Updates a place's name, description and/or server size. Updating the root place's name
    /// and description updates the experience's. An empty update just reads the place.
    /// Roblox answers 409 while the place is open in a Team Create session.
    ///
    /// `PATCH {apis}/cloud/v2/universes/{universeId}/places/{placeId}?updateMask=…` — scope
    /// `universe.place:write`.
    pub async fn update_place(
        &self,
        universe_id: u64,
        place_id: u64,
        update: &PlaceUpdate,
    ) -> ApiResult<Place> {
        let mask = update.field_mask();
        if mask.is_empty() {
            return self.get_place(universe_id, place_id).await;
        }
        let url = format!(
            "{}/cloud/v2/universes/{universe_id}/places/{place_id}",
            self.hosts().apis
        );
        let mask = mask.join(",");
        let body = update.body();
        self.execute(&ops::update_place(universe_id), |_| {
            RequestSpec::patch(url.clone())
                .query("updateMask", &mask)
                .json(body.clone())
        })
        .await?
        .json_or_default()
    }

    /// Lists every place of an experience (all pages).
    ///
    /// `GET {develop}/v1/universes/{universeId}/places?limit=100&cursor=` — public.
    pub async fn list_places(&self, universe_id: u64) -> ApiResult<Vec<DevelopPlace>> {
        let url = format!("{}/v1/universes/{universe_id}/places", self.hosts().develop);
        let mut places = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let page: CursorPage<DevelopPlace> = self
                .execute(&ops::LIST_PLACES, |_| {
                    RequestSpec::get(url.clone())
                        .query("limit", 100)
                        .query_opt("cursor", cursor.as_deref())
                })
                .await?
                .json()?;
            places.extend(page.data);
            cursor = next_token(page.next_page_cursor);
            if cursor.is_none() {
                break;
            }
        }
        Ok(places)
    }

    /// Reads the legacy place model (allow copying, server fill, saved version).
    ///
    /// `GET {develop}/v2/places/{placeId}` — cookie only.
    pub async fn get_place_legacy(&self, place_id: u64) -> ApiResult<LegacyPlace> {
        let url = format!("{}/v2/places/{place_id}", self.hosts().develop);
        self.execute(&ops::GET_PLACE_LEGACY, |_| RequestSpec::get(url.clone()))
            .await?
            .json()
    }

    /// Patches the legacy place settings; only the fields set in `update` are sent.
    ///
    /// `PATCH {develop}/v2/places/{placeId}` — cookie only.
    pub async fn update_place_legacy(
        &self,
        place_id: u64,
        update: &LegacyPlaceUpdate,
    ) -> ApiResult<LegacyPlace> {
        let url = format!("{}/v2/places/{place_id}", self.hosts().develop);
        let body = to_json(update)?;
        self.execute(&ops::UPDATE_PLACE_LEGACY, |_| {
            RequestSpec::patch(url.clone()).json(body.clone())
        })
        .await?
        .json_or_default()
    }

    /// Adds a new place (from the baseplate template) to an experience and returns its id.
    /// Never retried after the request was sent.
    ///
    /// `POST {apis}/universes/v1/user/universes/{universeId}/places` — cookie only.
    pub async fn create_place(&self, universe_id: u64) -> ApiResult<u64> {
        let url = format!(
            "{}/universes/v1/user/universes/{universe_id}/places",
            self.hosts().apis
        );
        let response = self
            .execute(&ops::CREATE_PLACE, |_| {
                RequestSpec::post(url.clone())
                    .json(json!({ "templatePlaceId": BASEPLATE_TEMPLATE_PLACE_ID }))
                    .non_idempotent()
            })
            .await?;
        let parsed: CreatePlaceResponse = response.json()?;
        parsed.place_id.ok_or_else(|| ApiError::Decode {
            method: response.method.clone(),
            url: response.url.clone(),
            message: "the response has no placeId".to_owned(),
        })
    }

    /// Detaches a place from an experience (the place asset keeps existing).
    ///
    /// `POST {apis}/universes/v1/universes/{universeId}/places/{placeId}/remove-place` — cookie
    /// only.
    pub async fn remove_place(&self, universe_id: u64, place_id: u64) -> ApiResult<()> {
        let url = format!(
            "{}/universes/v1/universes/{universe_id}/places/{place_id}/remove-place",
            self.hosts().apis
        );
        self.execute(&ops::REMOVE_PLACE, |_| RequestSpec::post(url.clone()))
            .await?;
        Ok(())
    }

    /// Publishes (or saves) a place file and returns the new version number.
    ///
    /// The content type follows the extension (`.rbxl` → `application/octet-stream`, `.rbxlx`
    /// → `application/xml`) and the request uses the 600 s upload timeout.
    ///
    /// Every accepted request creates a place version, so the upload is never repeated after
    /// it may have reached Roblox: a 5xx answer or a broken connection is reported, not
    /// retried (only 429 and a failed connect are).
    ///
    /// Roblox intermittently rejects valid uploads with HTTP 400, so a 400 is retried up to
    /// [`crate::ClientOptions::place_publish_attempts`] times (default 3, waiting 5 s then
    /// 10 s) before it is reported. That retry runs in the transport's single retry loop, so
    /// it does not multiply with the 429 retries.
    ///
    /// `POST {apis}/universes/v1/{universeId}/places/{placeId}/versions?versionType=Saved|Published`
    /// — scope `universe-places:write`. API key only.
    pub async fn publish_place(
        &self,
        universe_id: u64,
        place_id: u64,
        file: &FileContent,
        version_type: PlaceVersionType,
    ) -> ApiResult<u64> {
        let content_type = place_file_content_type(&file.file_name).ok_or_else(|| {
            ApiError::InvalidInput(format!(
                "{} is not a place file: expected a .rbxl or .rbxlx extension",
                file.file_name
            ))
        })?;
        let url = format!(
            "{}/universes/v1/{universe_id}/places/{place_id}/versions",
            self.hosts().apis
        );
        let options = self.options();
        let response = self
            .execute(&ops::publish_place(universe_id), |_| {
                RequestSpec::post(url.clone())
                    .query("versionType", version_type.as_str())
                    .raw(content_type, file.bytes.clone())
                    .timeout(options.upload_timeout)
                    .non_idempotent()
                    .retry_bad_request(
                        options.place_publish_attempts.max(1),
                        options.place_publish_backoff,
                    )
            })
            .await?;
        let parsed: PublishResponse = response.json()?;
        parsed.version_number.ok_or_else(|| ApiError::Decode {
            method: response.method.clone(),
            url: response.url.clone(),
            message: "the response has no versionNumber".to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn content_types() {
        assert_eq!(
            place_file_content_type("game.rbxl"),
            Some("application/octet-stream")
        );
        assert_eq!(
            place_file_content_type("Game.RBXLX"),
            Some("application/xml")
        );
        assert_eq!(place_file_content_type("model.rbxm"), None);
        assert_eq!(place_file_content_type("rbxl"), None);
    }

    #[test]
    fn place_update_mask_and_body() {
        let update = PlaceUpdate {
            display_name: Some("Lobby".to_owned()),
            server_size: Some(20),
            ..PlaceUpdate::default()
        };
        assert_eq!(update.field_mask(), vec!["displayName", "serverSize"]);
        assert_eq!(
            update.body(),
            json!({"displayName": "Lobby", "serverSize": 20})
        );
        assert!(PlaceUpdate::default().field_mask().is_empty());
    }

    #[test]
    fn legacy_update_skips_unset_fields() {
        let update = LegacyPlaceUpdate {
            allow_copying: Some(false),
            social_slot_type: Some(SocialSlotType::Custom),
            custom_social_slots_count: Some(3),
            ..LegacyPlaceUpdate::default()
        };
        assert_eq!(
            serde_json::to_value(&update).expect("json"),
            json!({"allowCopying": false, "socialSlotType": "Custom", "customSocialSlotsCount": 3})
        );
    }

    #[test]
    fn place_parses_live_shape() {
        let p: Place = serde_json::from_str(
            r#"{"path":"universes/1/places/2","createTime":"a","updateTime":"b","displayName":"n",
                "description":"d","serverSize":16,"root":true,"universeRuntimeCreation":false,
                "templatePlace":""}"#,
        )
        .expect("place");
        assert_eq!(p.id(), Some(2));
        assert_eq!(p.server_size, Some(16));
        assert_eq!(p.root, Some(true));
    }
}
