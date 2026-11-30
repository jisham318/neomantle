//! Badges: public reads on `badges.roblox.com`, writes through the `legacy-*` API-key proxies
//! with the cookie hosts as fallback.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::assets::image_media_type;
use crate::auth::Route;
use crate::client::{
    next_token, to_json, CursorPage, FileContent, Part, RequestSpec, RobloxClient, MAX_PAGES,
};
use crate::error::{ApiError, ApiResult};
use crate::ops;
use crate::serde_util;

/// How the multipart parts of a badge create are named.
///
/// The OpenAPI spec documents un-prefixed names (`name`, `files`, …) and an integer
/// `paymentSourceType`; Mantle's long-working cookie call to `badges.roblox.com` sends
/// `request.`-prefixed names and the strings `User` / `Group`. Which form each host really
/// honours has not been confirmed against the live API, so the choice is isolated here: flip
/// one of the two constants below after testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BadgePartStyle {
    /// `name`, `description`, `paymentSourceType=1|2`, `expectedCost`, `isActive`, `files`.
    Plain,
    /// `request.name`, …, `request.paymentSourceType=User|Group`, `request.files`.
    RequestPrefixed,
}

/// Part style for `POST {apis}/legacy-badges/v1/universes/{u}/badges` (what the spec says).
const API_KEY_CREATE_STYLE: BadgePartStyle = BadgePartStyle::Plain;
/// Part style for `POST {badges}/v1/universes/{u}/badges` (what Mantle sends).
const COOKIE_CREATE_STYLE: BadgePartStyle = BadgePartStyle::RequestPrefixed;

/// Whose Robux pay for a badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PaymentSource {
    /// The user's funds.
    User,
    /// The group's funds.
    Group,
}

/// A badge to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateBadgeRequest {
    /// Name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Who pays if the free quota is used up.
    pub payment_source: PaymentSource,
    /// The cost the caller accepts, in Robux: 0 while free badges remain today, otherwise
    /// `BadgeMetadata::badge_creation_price`. Roblox rejects the request (400, code 18) when
    /// this differs from the actual cost, so a badge is never bought by surprise.
    pub expected_cost: u64,
    /// Create the badge enabled or disabled; Roblox's default when `None`.
    pub enabled: Option<bool>,
    /// Icon; Roblox uses a default icon when `None`.
    pub icon: Option<FileContent>,
}

impl CreateBadgeRequest {
    fn parts(&self, style: BadgePartStyle) -> Vec<Part> {
        let name = |plain: &str| match style {
            BadgePartStyle::Plain => plain.to_owned(),
            BadgePartStyle::RequestPrefixed => format!("request.{plain}"),
        };
        let payment = match (style, self.payment_source) {
            (BadgePartStyle::Plain, PaymentSource::User) => "1",
            (BadgePartStyle::Plain, PaymentSource::Group) => "2",
            (BadgePartStyle::RequestPrefixed, PaymentSource::User) => "User",
            (BadgePartStyle::RequestPrefixed, PaymentSource::Group) => "Group",
        };
        let mut parts = vec![
            Part::text(name("name"), self.name.clone()),
            Part::text(name("description"), self.description.clone()),
            Part::text(name("paymentSourceType"), payment),
            Part::text(name("expectedCost"), self.expected_cost.to_string()),
        ];
        if let Some(enabled) = self.enabled {
            parts.push(Part::text(name("isActive"), enabled.to_string()));
        }
        if let Some(file) = &self.icon {
            parts.push(Part::file(name("files"), file, image_media_type(file)));
        }
        parts
    }
}

/// Fields of a badge update; `None` fields are not sent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateBadgeRequest {
    /// New name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// New description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Enable or disable (badges cannot be deleted).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// A badge, as returned by the public read endpoints and by create.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Badge {
    /// Badge id.
    #[serde(deserialize_with = "serde_util::u64_or_zero")]
    pub id: u64,
    /// Name.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub name: String,
    /// Description.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub description: String,
    /// Localized name.
    pub display_name: Option<String>,
    /// Localized description.
    pub display_description: Option<String>,
    /// Whether the badge can be awarded.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub enabled: bool,
    /// Icon image asset id.
    #[serde(deserialize_with = "serde_util::opt_u64")]
    pub icon_image_id: Option<u64>,
    /// Localized icon image asset id.
    #[serde(deserialize_with = "serde_util::opt_u64")]
    pub display_icon_image_id: Option<u64>,
    /// Creation time.
    pub created: Option<String>,
    /// Update time.
    pub updated: Option<String>,
    /// Award statistics (shape varies; kept raw).
    pub statistics: Option<Value>,
    /// `{id, name, rootPlaceId}` of the awarding universe (reads only).
    pub awarding_universe: Option<Value>,
}

/// `GET badges.roblox.com/v1/badges/metadata`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BadgeMetadata {
    /// Price of a badge once the daily free quota is used up, in Robux.
    #[serde(deserialize_with = "serde_util::u64_or_zero")]
    pub badge_creation_price: u64,
    /// Maximum name length.
    pub max_badge_name_length: Option<u32>,
    /// Maximum description length.
    pub max_badge_description_length: Option<u32>,
    /// Asset id of the default icon.
    #[serde(deserialize_with = "serde_util::opt_u64")]
    pub default_badge_icon_image_id: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct IconResponse {
    #[serde(deserialize_with = "serde_util::opt_u64")]
    target_id: Option<u64>,
}

impl RobloxClient {
    /// Reads the badge creation price and limits.
    ///
    /// `GET {badges}/v1/badges/metadata` — public.
    pub async fn get_badge_metadata(&self) -> ApiResult<BadgeMetadata> {
        let url = format!("{}/v1/badges/metadata", self.hosts().badges);
        self.execute(&ops::READ_BADGES, |_| RequestSpec::get(url.clone()))
            .await?
            .json()
    }

    /// Reads how many free badges the experience can still create today (UTC).
    ///
    /// `GET {badges}/v1/universes/{universeId}/free-badges-quota` — public.
    pub async fn get_free_badge_quota(&self, universe_id: u64) -> ApiResult<u64> {
        let url = format!(
            "{}/v1/universes/{universe_id}/free-badges-quota",
            self.hosts().badges
        );
        let response = self
            .execute(&ops::READ_BADGES, |_| RequestSpec::get(url.clone()))
            .await?;
        let value: Value = response.json()?;
        value
            .as_u64()
            .or_else(|| value.as_str().and_then(|s| s.trim().parse().ok()))
            .or_else(|| value.as_i64().map(|_| 0))
            .ok_or_else(|| ApiError::Decode {
                method: response.method.clone(),
                url: response.url.clone(),
                message: "expected a bare integer".to_owned(),
            })
    }

    /// Lists every badge of an experience (all pages).
    ///
    /// `GET {badges}/v1/universes/{universeId}/badges?limit=100&sortOrder=Asc&cursor=` —
    /// public.
    pub async fn list_badges(&self, universe_id: u64) -> ApiResult<Vec<Badge>> {
        let url = format!("{}/v1/universes/{universe_id}/badges", self.hosts().badges);
        let mut badges = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let page: CursorPage<Badge> = self
                .execute(&ops::READ_BADGES, |_| {
                    RequestSpec::get(url.clone())
                        .query("limit", 100)
                        .query("sortOrder", "Asc")
                        .query_opt("cursor", cursor.as_deref())
                })
                .await?
                .json()?;
            badges.extend(page.data);
            cursor = next_token(page.next_page_cursor);
            if cursor.is_none() {
                break;
            }
        }
        Ok(badges)
    }

    /// Reads one badge.
    ///
    /// `GET {badges}/v1/badges/{badgeId}` — public.
    pub async fn get_badge(&self, badge_id: u64) -> ApiResult<Badge> {
        let url = format!("{}/v1/badges/{badge_id}", self.hosts().badges);
        self.execute(&ops::READ_BADGES, |_| RequestSpec::get(url.clone()))
            .await?
            .json()
    }

    /// Creates a badge. **May cost Robux** (see [`CreateBadgeRequest::expected_cost`]); never
    /// retried after the request was sent, except on 429.
    ///
    /// The route is fixed before the request is sent (the cookie when the key lacks the
    /// scope). A key request that Roblox refuses is **not** repeated with the cookie, whatever
    /// the reason: the cookie's user may be somebody else, paying from other funds.
    ///
    /// API key: `POST {apis}/legacy-badges/v1/universes/{universeId}/badges` (multipart:
    /// `name`, `description`, `paymentSourceType`, `expectedCost`, `isActive`, `files`) —
    /// scope `legacy-universe.badge:manage-and-spend-robux`.
    /// Cookie: `POST {badges}/v1/universes/{universeId}/badges` (multipart with
    /// `request.`-prefixed names).
    pub async fn create_badge(
        &self,
        universe_id: u64,
        request: &CreateBadgeRequest,
    ) -> ApiResult<Badge> {
        let hosts = self.hosts();
        self.execute_without_fallback(&ops::create_badge(universe_id), |route| {
            let (url, style) = match route {
                Route::Cookie => (
                    format!("{}/v1/universes/{universe_id}/badges", hosts.badges),
                    COOKIE_CREATE_STYLE,
                ),
                _ => (
                    format!(
                        "{}/legacy-badges/v1/universes/{universe_id}/badges",
                        hosts.apis
                    ),
                    API_KEY_CREATE_STYLE,
                ),
            };
            RequestSpec::post(url)
                .multipart(request.parts(style))
                .non_idempotent()
        })
        .await?
        .json()
    }

    /// Updates a badge's name, description and/or enabled flag. `universe_id` is the badge's
    /// experience, used for the scope check.
    ///
    /// API key: `PATCH {apis}/legacy-badges/v1/badges/{badgeId}` — scope
    /// `legacy-universe.badge:write`.
    /// Cookie: `PATCH {badges}/v1/badges/{badgeId}`.
    pub async fn update_badge(
        &self,
        universe_id: u64,
        badge_id: u64,
        update: &UpdateBadgeRequest,
    ) -> ApiResult<()> {
        let body = to_json(update)?;
        let hosts = self.hosts();
        self.execute(&ops::update_badge(universe_id), |route| {
            RequestSpec::patch(match route {
                Route::Cookie => format!("{}/v1/badges/{badge_id}", hosts.badges),
                _ => format!("{}/legacy-badges/v1/badges/{badge_id}", hosts.apis),
            })
            .json(body.clone())
        })
        .await?;
        Ok(())
    }

    /// Replaces a badge's icon and returns the new icon asset id. `universe_id` is the badge's
    /// experience, used for the scope check. Every accepted upload creates an image asset, so
    /// it is never repeated after the request was sent, except on 429.
    ///
    /// API key: `POST {apis}/legacy-publish/v1/badges/{badgeId}/icon` (multipart part `Files`)
    /// — scope `legacy-badge:manage`.
    /// Cookie: `POST {publish}/v1/badges/{badgeId}/icon` (multipart part `request.files`).
    pub async fn update_badge_icon(
        &self,
        universe_id: u64,
        badge_id: u64,
        icon: &FileContent,
    ) -> ApiResult<u64> {
        let hosts = self.hosts();
        let media_type = image_media_type(icon);
        let response = self
            .execute(&ops::update_badge_icon(universe_id), |route| {
                match route {
                    Route::Cookie => {
                        RequestSpec::post(format!("{}/v1/badges/{badge_id}/icon", hosts.publish))
                            .multipart(vec![Part::file("request.files", icon, media_type)])
                    }
                    _ => RequestSpec::post(format!(
                        "{}/legacy-publish/v1/badges/{badge_id}/icon",
                        hosts.apis
                    ))
                    .multipart(vec![Part::file("Files", icon, media_type)]),
                }
                .non_idempotent()
            })
            .await?;
        let parsed: IconResponse = response.json_or_default()?;
        parsed.target_id.ok_or_else(|| ApiError::Decode {
            method: response.method.clone(),
            url: response.url.clone(),
            message: "the response has no targetId".to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part_names(parts: &[Part]) -> Vec<(String, Option<String>)> {
        parts
            .iter()
            .map(|p| match p {
                Part::Text { name, value } => (name.clone(), Some(value.clone())),
                Part::Json { name, .. } | Part::File { name, .. } => (name.clone(), None),
            })
            .collect()
    }

    fn request() -> CreateBadgeRequest {
        CreateBadgeRequest {
            name: "Welcome".to_owned(),
            description: "Joined".to_owned(),
            payment_source: PaymentSource::Group,
            expected_cost: 100,
            enabled: Some(true),
            icon: Some(FileContent::new("badge.png", vec![1u8])),
        }
    }

    #[test]
    fn plain_part_names_follow_the_spec() {
        let parts = part_names(&request().parts(BadgePartStyle::Plain));
        assert_eq!(
            parts,
            vec![
                ("name".to_owned(), Some("Welcome".to_owned())),
                ("description".to_owned(), Some("Joined".to_owned())),
                ("paymentSourceType".to_owned(), Some("2".to_owned())),
                ("expectedCost".to_owned(), Some("100".to_owned())),
                ("isActive".to_owned(), Some("true".to_owned())),
                ("files".to_owned(), None),
            ]
        );
    }

    #[test]
    fn prefixed_part_names_follow_mantle() {
        let mut request = request();
        request.payment_source = PaymentSource::User;
        request.enabled = None;
        request.icon = None;
        let parts = part_names(&request.parts(BadgePartStyle::RequestPrefixed));
        assert_eq!(
            parts,
            vec![
                ("request.name".to_owned(), Some("Welcome".to_owned())),
                ("request.description".to_owned(), Some("Joined".to_owned())),
                (
                    "request.paymentSourceType".to_owned(),
                    Some("User".to_owned())
                ),
                ("request.expectedCost".to_owned(), Some("100".to_owned())),
            ]
        );
    }

    #[test]
    fn badge_parses_public_shape() {
        let b: Badge = serde_json::from_str(
            r#"{"id":9,"name":"Welcome","description":null,"displayName":"Welcome",
                "enabled":true,"iconImageId":77,"displayIconImageId":77,"created":"t","updated":"t",
                "statistics":{"pastDayAwardedCount":0,"awardedCount":1,"winRatePercentage":0.0},
                "awardingUniverse":{"id":1,"name":"Game","rootPlaceId":2}}"#,
        )
        .expect("badge");
        assert_eq!(b.id, 9);
        assert_eq!(b.description, "");
        assert_eq!(b.icon_image_id, Some(77));
    }
}
