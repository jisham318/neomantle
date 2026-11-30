//! Experience notification strings (`/notifications/v1/developer-configuration`). API key or
//! cookie on the same URLs.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::client::{next_token, RequestSpec, RobloxClient, MAX_PAGES};
use crate::error::{ApiError, ApiResult};
use crate::ops;
use crate::serde_util;

/// A notification string configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationString {
    /// Id (used as `payload.message_id` when sending a notification).
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub id: String,
    /// Name.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub name: String,
    /// Template content.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub content: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct NotificationPage {
    #[serde(deserialize_with = "serde_util::null_as_default")]
    notification_string_configs: Vec<NotificationString>,
    next_page_cursor: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct CreatedNotification {
    id: Option<Value>,
}

impl RobloxClient {
    fn notifications_url(&self, action: &str) -> String {
        format!(
            "{}/notifications/v1/developer-configuration/{action}",
            self.hosts().apis
        )
    }

    /// Creates a notification string and returns its id. Never retried after the request was
    /// sent, except on 429.
    ///
    /// `POST {apis}/notifications/v1/developer-configuration/create-notification` — scope
    /// `universe.notification-string:write`, or the cookie.
    pub async fn create_notification(
        &self,
        universe_id: u64,
        name: &str,
        content: &str,
    ) -> ApiResult<String> {
        let url = self.notifications_url("create-notification");
        let body = json!({ "universeId": universe_id, "name": name, "content": content });
        let response = self
            .execute(&ops::write_notifications(universe_id), |_| {
                RequestSpec::post(url.clone())
                    .json(body.clone())
                    .non_idempotent()
            })
            .await?;
        let created: CreatedNotification = response.json()?;
        match created.id {
            Some(Value::String(id)) if !id.is_empty() => Ok(id),
            Some(Value::Number(id)) => Ok(id.to_string()),
            _ => Err(ApiError::Decode {
                method: response.method.clone(),
                url: response.url.clone(),
                message: "the response has no id".to_owned(),
            }),
        }
    }

    /// Updates a notification string's name and/or content. `universe_id` is used for the
    /// scope check.
    ///
    /// `POST {apis}/notifications/v1/developer-configuration/update-notification` — scope
    /// `universe.notification-string:write`, or the cookie.
    pub async fn update_notification(
        &self,
        universe_id: u64,
        id: &str,
        name: Option<&str>,
        content: Option<&str>,
    ) -> ApiResult<()> {
        let url = self.notifications_url("update-notification");
        let mut body = Map::new();
        body.insert("id".to_owned(), json!(id));
        if let Some(name) = name {
            body.insert("name".to_owned(), json!(name));
        }
        if let Some(content) = content {
            body.insert("content".to_owned(), json!(content));
        }
        let body = Value::Object(body);
        self.execute(&ops::write_notifications(universe_id), |_| {
            RequestSpec::post(url.clone()).json(body.clone())
        })
        .await?;
        Ok(())
    }

    /// Archives a notification string (there is no delete). `universe_id` is used for the
    /// scope check.
    ///
    /// `POST {apis}/notifications/v1/developer-configuration/archive-notification` — scope
    /// `universe.notification-string:write`, or the cookie.
    pub async fn archive_notification(&self, universe_id: u64, id: &str) -> ApiResult<()> {
        let url = self.notifications_url("archive-notification");
        let body = json!({ "id": id });
        self.execute(&ops::write_notifications(universe_id), |_| {
            RequestSpec::post(url.clone()).json(body.clone())
        })
        .await?;
        Ok(())
    }

    /// Reads one notification string. `universe_id` is used for the scope check.
    ///
    /// `GET {apis}/notifications/v1/developer-configuration/experience-notification?Id=` —
    /// scope `universe.notification-string:read`, or the cookie.
    pub async fn get_notification(
        &self,
        universe_id: u64,
        id: &str,
    ) -> ApiResult<NotificationString> {
        let url = self.notifications_url("experience-notification");
        self.execute(&ops::read_notifications(universe_id), |_| {
            RequestSpec::get(url.clone()).query("Id", id)
        })
        .await?
        .json()
    }

    /// Lists every notification string of an experience (all pages).
    ///
    /// `GET {apis}/notifications/v1/developer-configuration/experience-notifications-list?UniverseId=&Count=100&Cursor=`
    /// — scope `universe.notification-string:read`, or the cookie.
    pub async fn list_notifications(&self, universe_id: u64) -> ApiResult<Vec<NotificationString>> {
        let url = self.notifications_url("experience-notifications-list");
        let op = ops::read_notifications(universe_id);
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let page: NotificationPage = self
                .execute(&op, |_| {
                    RequestSpec::get(url.clone())
                        .query("UniverseId", universe_id)
                        .query("Count", 100)
                        .query_opt("Cursor", cursor.as_deref())
                })
                .await?
                .json_or_default()?;
            all.extend(page.notification_string_configs);
            cursor = next_token(page.next_page_cursor);
            if cursor.is_none() {
                break;
            }
        }
        Ok(all)
    }
}
