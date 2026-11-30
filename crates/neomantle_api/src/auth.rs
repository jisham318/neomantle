//! API-key introspection, scope matching, and the description of what each operation needs.

use serde::{Deserialize, Serialize};
use std::fmt;

use crate::serde_util;

/// The resource a scope check is about. Introspected scopes may be restricted to specific
/// experiences, groups or users (DESIGN §3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScopeTarget {
    /// The target is unknown or irrelevant: any entry granting the scope is enough.
    Any,
    /// An experience (universe) id.
    Universe(u64),
    /// A group id.
    Group(u64),
    /// A user id.
    User(u64),
}

impl ScopeTarget {
    /// `" for experience 123"`, `" for group 5"`, … or `""` for [`ScopeTarget::Any`].
    pub(crate) fn describe(&self) -> String {
        match self {
            ScopeTarget::Any => String::new(),
            ScopeTarget::Universe(id) => format!(" for experience {id}"),
            ScopeTarget::Group(id) => format!(" for group {id}"),
            ScopeTarget::User(id) => format!(" for user {id}"),
        }
    }
}

impl fmt::Display for ScopeTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScopeTarget::Any => f.write_str("any resource"),
            ScopeTarget::Universe(id) => write!(f, "experience {id}"),
            ScopeTarget::Group(id) => write!(f, "group {id}"),
            ScopeTarget::User(id) => write!(f, "user {id}"),
        }
    }
}

/// One entry of the `scopes` array returned by key introspection (split form: the scope
/// string `asset:write` is `name: "asset"` + `operations: ["write"]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ApiKeyScope {
    /// Scope name without the operation (`"universe-places"`).
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub name: String,
    /// Operations granted (`["read", "write"]`).
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub operations: Vec<String>,
    /// Experiences the entry is restricted to; `"*"` means all. Absent = no restriction of
    /// this kind.
    #[serde(
        deserialize_with = "serde_util::opt_string_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub universe_ids: Option<Vec<String>>,
    /// Groups the entry is restricted to.
    #[serde(
        deserialize_with = "serde_util::opt_string_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub group_ids: Option<Vec<String>>,
    /// Users the entry is restricted to.
    #[serde(
        deserialize_with = "serde_util::opt_string_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub user_ids: Option<Vec<String>>,
}

impl ApiKeyScope {
    fn has_id_list(&self) -> bool {
        self.universe_ids.is_some() || self.group_ids.is_some() || self.user_ids.is_some()
    }

    fn list_allows(list: &Option<Vec<String>>, id: u64) -> bool {
        let id = id.to_string();
        list.as_ref()
            .is_some_and(|ids| ids.iter().any(|i| i.trim() == "*" || i.trim() == id))
    }

    /// Whether this entry covers `target`. An entry with no id list applies to everything; an
    /// entry with id lists applies only when the list of the target's kind contains the id or
    /// `"*"`.
    pub fn applies_to(&self, target: ScopeTarget) -> bool {
        if !self.has_id_list() {
            return true;
        }
        match target {
            ScopeTarget::Any => true,
            ScopeTarget::Universe(id) => Self::list_allows(&self.universe_ids, id),
            ScopeTarget::Group(id) => Self::list_allows(&self.group_ids, id),
            ScopeTarget::User(id) => Self::list_allows(&self.user_ids, id),
        }
    }
}

/// Result of `POST /api-keys/v1/introspect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ApiKeyInfo {
    /// The key's display name in Creator Hub.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub name: String,
    /// The user the key acts as.
    #[serde(deserialize_with = "serde_util::opt_u64")]
    pub authorized_user_id: Option<u64>,
    /// False when the key was disabled.
    pub enabled: bool,
    /// True when the key has expired.
    pub expired: bool,
    /// Granted scopes in split form.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub scopes: Vec<ApiKeyScope>,
}

impl Default for ApiKeyInfo {
    /// An enabled, unexpired key with no scopes (fields Roblox omits are read as these).
    fn default() -> Self {
        ApiKeyInfo {
            name: String::new(),
            authorized_user_id: None,
            enabled: true,
            expired: false,
            scopes: Vec::new(),
        }
    }
}

impl ApiKeyInfo {
    /// Reads the body of a successful introspection response. The body must be a JSON object
    /// with a `scopes` array; anything else (an error envelope answered with 200, a moved
    /// endpoint, `"scopes": null`) is `Err` with the reason, so that the caller treats the
    /// key's scopes as unknown instead of as "none" (DESIGN §3.2).
    pub(crate) fn from_introspection(body: &[u8]) -> Result<ApiKeyInfo, String> {
        let value: serde_json::Value = serde_json::from_slice(body).map_err(|e| e.to_string())?;
        let has_scopes = value
            .as_object()
            .and_then(|object| object.get("scopes"))
            .is_some_and(serde_json::Value::is_array);
        if !has_scopes {
            return Err("the introspection response has no scopes array".to_owned());
        }
        serde_json::from_value(value).map_err(|e| e.to_string())
    }

    /// False when the key is disabled or expired; such a key grants nothing.
    pub fn is_usable(&self) -> bool {
        self.enabled && !self.expired
    }

    /// Whether the key grants `scope` (`"name:operation"`, e.g. `"universe-places:write"`) for
    /// `target`, by the rules of DESIGN §3.2:
    ///
    /// * the scope matches an entry whose `name` equals the part before the colon and whose
    ///   `operations` contains the part after it;
    /// * an entry with `universeIds` / `groupIds` / `userIds` only applies if the list for the
    ///   target's kind contains the target id or `"*"`;
    /// * an entry with no id list applies to everything;
    /// * a disabled or expired key grants nothing.
    pub fn grants(&self, scope: &str, target: ScopeTarget) -> bool {
        if !self.is_usable() {
            return false;
        }
        let Some((name, operation)) = scope.split_once(':') else {
            return false;
        };
        self.scopes.iter().any(|entry| {
            entry.name == name
                && entry.operations.iter().any(|op| op == operation)
                && entry.applies_to(target)
        })
    }

    /// The subset of `scopes` the key does not grant for `target`.
    pub fn missing_scopes(&self, scopes: &[&str], target: ScopeTarget) -> Vec<String> {
        scopes
            .iter()
            .filter(|s| !self.grants(s, target))
            .map(|s| (*s).to_owned())
            .collect()
    }
}

/// What the client knows about the configured API key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiKeyStatus {
    /// No API key was configured.
    NotConfigured,
    /// Introspection failed; scopes are unknown, API-key routes are attempted optimistically.
    Unknown {
        /// Why introspection failed.
        reason: String,
    },
    /// Introspection succeeded.
    Known(std::sync::Arc<ApiKeyInfo>),
}

/// A way of authenticating one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Route {
    /// No credentials are sent (public endpoints).
    Public,
    /// `x-api-key` header.
    ApiKey,
    /// `.ROBLOSECURITY` cookie + `X-CSRF-TOKEN`.
    Cookie,
}

impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Route::Public => "public",
            Route::ApiKey => "api-key",
            Route::Cookie => "cookie",
        })
    }
}

/// What one operation needs: which routes exist, and which scopes the API-key route requires.
///
/// Every endpoint function has a descriptor in [`crate::ops`], so higher layers can report
/// requirements (plan output, `doctor`) without calling the endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperationAuth {
    /// What the operation does, phrased to start a sentence ("updating universe settings").
    pub name: &'static str,
    /// API-key scopes the operation needs, as `name:operation`. May be empty: some endpoints
    /// need a key but no particular scope.
    pub scopes: &'static [&'static str],
    /// The resource the scopes must cover.
    pub target: ScopeTarget,
    /// Whether an API-key route exists.
    pub api_key_route: bool,
    /// Whether a cookie route exists (as a fallback, or as the only route).
    pub cookie_route: bool,
}

impl OperationAuth {
    /// An endpoint that needs no credentials.
    pub const fn public(name: &'static str) -> Self {
        OperationAuth {
            name,
            scopes: &[],
            target: ScopeTarget::Any,
            api_key_route: false,
            cookie_route: false,
        }
    }

    /// An endpoint with an API-key route only.
    pub const fn api_key(
        name: &'static str,
        scopes: &'static [&'static str],
        target: ScopeTarget,
    ) -> Self {
        OperationAuth {
            name,
            scopes,
            target,
            api_key_route: true,
            cookie_route: false,
        }
    }

    /// An endpoint with an API-key route and a cookie fallback.
    pub const fn api_key_or_cookie(
        name: &'static str,
        scopes: &'static [&'static str],
        target: ScopeTarget,
    ) -> Self {
        OperationAuth {
            name,
            scopes,
            target,
            api_key_route: true,
            cookie_route: true,
        }
    }

    /// An endpoint Roblox only offers with a cookie.
    pub const fn cookie_only(name: &'static str) -> Self {
        OperationAuth {
            name,
            scopes: &[],
            target: ScopeTarget::Any,
            api_key_route: false,
            cookie_route: true,
        }
    }

    /// True when no credentials are needed.
    pub const fn is_public(&self) -> bool {
        !self.api_key_route && !self.cookie_route
    }

    /// True when only a cookie can perform the operation.
    pub const fn is_cookie_only(&self) -> bool {
        !self.api_key_route && self.cookie_route
    }

    /// True when a cookie can stand in for a missing API-key scope.
    pub const fn has_cookie_fallback(&self) -> bool {
        self.api_key_route && self.cookie_route
    }
}

/// Which route an operation would take with the client's credentials, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteDecision {
    /// The endpoint is public; no credentials are sent.
    Public,
    /// The API key will be used.
    ApiKey {
        /// False when introspection failed and the scopes could not be checked up front.
        verified: bool,
    },
    /// The cookie will be used.
    Cookie {
        /// Why the API key is not used ("Roblox has no API-key route for this operation",
        /// "the current key \"Publish Key\" lacks universe:write", …).
        reason: String,
    },
    /// Neither credential can do it.
    Unavailable {
        /// The full, user-facing explanation (same text as `ApiError::MissingAuth`).
        reason: String,
        /// The API-key scopes to add.
        missing_scopes: Vec<String>,
    },
}

impl RouteDecision {
    /// The transport route, or `None` when unavailable.
    pub fn route(&self) -> Option<Route> {
        match self {
            RouteDecision::Public => Some(Route::Public),
            RouteDecision::ApiKey { .. } => Some(Route::ApiKey),
            RouteDecision::Cookie { .. } => Some(Route::Cookie),
            RouteDecision::Unavailable { .. } => None,
        }
    }

    /// True unless the operation is unavailable.
    pub fn is_available(&self) -> bool {
        !matches!(self, RouteDecision::Unavailable { .. })
    }
}

const NO_COOKIE_HINT: &str =
    "none was found: set the ROBLOSECURITY environment variable or log in to Roblox Studio";

fn join_scopes(scopes: &[String]) -> String {
    match scopes {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// Pure route selection (DESIGN §3.3). `cookie_available` is only evaluated when the cookie
/// route is the one that would be used, which keeps a lazy cookie source lazy.
pub(crate) fn decide_route(
    op: &OperationAuth,
    key: &ApiKeyStatus,
    cookie_available: impl FnOnce() -> bool,
) -> RouteDecision {
    if op.is_public() {
        return RouteDecision::Public;
    }

    let all_scopes: Vec<String> = op.scopes.iter().map(|s| (*s).to_owned()).collect();
    // (reason the key cannot be used, scopes the user should add)
    let (why_not_key, missing): (String, Vec<String>) = if !op.api_key_route {
        (
            "Roblox has no API-key route for this operation".to_owned(),
            Vec::new(),
        )
    } else {
        match key {
            ApiKeyStatus::NotConfigured => ("no API key is configured".to_owned(), all_scopes),
            ApiKeyStatus::Unknown { .. } => return RouteDecision::ApiKey { verified: false },
            ApiKeyStatus::Known(info) => {
                if !info.enabled {
                    (
                        format!("the current key \"{}\" is disabled", info.name),
                        all_scopes,
                    )
                } else if info.expired {
                    (
                        format!("the current key \"{}\" has expired", info.name),
                        all_scopes,
                    )
                } else {
                    let missing = info.missing_scopes(op.scopes, op.target);
                    if missing.is_empty() {
                        return RouteDecision::ApiKey { verified: true };
                    }
                    let what = if missing.len() == op.scopes.len() && missing.len() == 1 {
                        "it".to_owned()
                    } else {
                        join_scopes(&missing)
                    };
                    (
                        format!("the current key \"{}\" lacks {what}", info.name),
                        missing,
                    )
                }
            }
        }
    };

    if op.cookie_route && cookie_available() {
        // Spell the scope out for the cookie case, where "it" has no antecedent.
        let reason = if why_not_key.ends_with(" lacks it") {
            format!(
                "{}{}",
                why_not_key.trim_end_matches("it"),
                join_scopes(&missing)
            )
        } else {
            why_not_key
        };
        return RouteDecision::Cookie { reason };
    }

    let reason = if op.api_key_route {
        let scope_text = match op.scopes {
            [] => String::new(),
            [one] => format!(" with scope {one}"),
            many => format!(
                " with scopes {}",
                join_scopes(&many.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
            ),
        };
        let tail = if op.cookie_route {
            format!(", or a .ROBLOSECURITY cookie ({NO_COOKIE_HINT})")
        } else {
            "; this operation has no cookie fallback".to_owned()
        };
        format!(
            "{} needs an API key{scope_text}{} ({why_not_key}){tail}",
            op.name,
            if op.scopes.is_empty() {
                String::new()
            } else {
                op.target.describe()
            },
        )
    } else {
        format!(
            "{} needs a .ROBLOSECURITY cookie because {why_not_key} ({NO_COOKIE_HINT})",
            op.name
        )
    };

    RouteDecision::Unavailable {
        reason,
        missing_scopes: missing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::sync::Arc;

    fn key(json: &str) -> ApiKeyInfo {
        serde_json::from_str(json).expect("introspection json")
    }

    fn live_sample() -> ApiKeyInfo {
        key(
            r#"{"name":"Publish Key","authorizedUserId":123,"enabled":true,"expired":false,
            "scopes":[{"name":"universe-places","operations":["write"],"universeIds":["111","222"]},
                      {"name":"asset","operations":["read","write"],"groupIds":["7000001"]},
                      {"name":"asset-permissions","operations":["write"]}]}"#,
        )
    }

    #[test]
    fn parses_live_shape() {
        let k = live_sample();
        assert_eq!(k.name, "Publish Key");
        assert_eq!(k.authorized_user_id, Some(123));
        assert!(k.enabled && !k.expired);
        assert_eq!(k.scopes.len(), 3);
        assert_eq!(
            k.scopes[0].universe_ids,
            Some(vec!["111".to_owned(), "222".to_owned()])
        );
        assert_eq!(k.scopes[2].universe_ids, None);
    }

    #[test]
    fn parses_tolerantly() {
        let k = key(
            r#"{"authorizedUserId":"77","scopes":[{"name":"asset","operations":["write"],
            "userIds":[77],"universeDatastores":[{"universeId":"1"}],"future":true}],
            "expirationTimeUtc":"2026-01-01T12:00:00.000Z"}"#,
        );
        assert_eq!(k.authorized_user_id, Some(77));
        assert!(k.enabled, "enabled defaults to true");
        assert!(k.grants("asset:write", ScopeTarget::User(77)));
        let empty = key(r#"{"name":null,"scopes":null}"#);
        assert_eq!(empty.name, "");
        assert!(empty.scopes.is_empty());
    }

    #[test]
    fn introspection_bodies_without_a_scopes_array_are_rejected() {
        let ok = ApiKeyInfo::from_introspection(br#"{"name":"K","scopes":[]}"#).expect("known");
        assert_eq!(ok.name, "K");
        assert!(ok.scopes.is_empty());
        for body in [
            r#"{"message":"introspection moved"}"#,
            r#"{"name":"K","scopes":null}"#,
            r#"{"name":"K","scopes":{"asset":["read"]}}"#,
            r#"{}"#,
            r#"[]"#,
            "not json",
        ] {
            assert!(
                ApiKeyInfo::from_introspection(body.as_bytes()).is_err(),
                "{body}"
            );
        }
    }

    #[test]
    fn scope_name_and_operation_must_both_match() {
        let k = live_sample();
        assert!(k.grants("universe-places:write", ScopeTarget::Universe(111)));
        assert!(!k.grants("universe-places:read", ScopeTarget::Universe(111)));
        assert!(!k.grants("universe:write", ScopeTarget::Universe(111)));
        assert!(!k.grants("universe-places", ScopeTarget::Universe(111)));
        assert!(!k.grants("", ScopeTarget::Any));
        // No prefix matching on names.
        assert!(!k.grants("universe:write", ScopeTarget::Any));
        assert!(!k.grants("asset-permissions:read", ScopeTarget::Any));
    }

    #[test]
    fn id_lists_restrict_targets() {
        let k = live_sample();
        assert!(k.grants("universe-places:write", ScopeTarget::Universe(222)));
        assert!(!k.grants("universe-places:write", ScopeTarget::Universe(333)));
        assert!(k.grants("asset:read", ScopeTarget::Group(7000001)));
        assert!(k.grants("asset:write", ScopeTarget::Group(7000001)));
        assert!(!k.grants("asset:write", ScopeTarget::Group(5)));
        // The entry lists groups only, so it does not cover a user-owned upload.
        assert!(!k.grants("asset:write", ScopeTarget::User(123)));
        // Unknown target: any matching entry will do.
        assert!(k.grants("asset:write", ScopeTarget::Any));
        assert!(k.grants("universe-places:write", ScopeTarget::Any));
    }

    #[test]
    fn entries_without_id_lists_apply_to_everything() {
        let k = live_sample();
        assert!(k.grants("asset-permissions:write", ScopeTarget::Any));
        assert!(k.grants("asset-permissions:write", ScopeTarget::Universe(9)));
        assert!(k.grants("asset-permissions:write", ScopeTarget::Group(9)));
        assert!(k.grants("asset-permissions:write", ScopeTarget::User(9)));
    }

    #[test]
    fn star_matches_every_id() {
        let k = key(
            r#"{"name":"k","scopes":[{"name":"asset","operations":["write"],"groupIds":["*"],"userIds":["*"]},
                {"name":"universe","operations":["write"],"universeIds":["*"]}]}"#,
        );
        assert!(k.grants("asset:write", ScopeTarget::Group(1)));
        assert!(k.grants("asset:write", ScopeTarget::User(2)));
        assert!(k.grants("universe:write", ScopeTarget::Universe(3)));
        // "*" for groups and users says nothing about experiences.
        assert!(!k.grants("asset:write", ScopeTarget::Universe(3)));
    }

    #[test]
    fn several_entries_with_the_same_name_are_combined() {
        let k = key(
            r#"{"name":"k","scopes":[{"name":"universe","operations":["read"],"universeIds":["1"]},
                {"name":"universe","operations":["write"],"universeIds":["2"]},
                {"name":"universe","operations":["write"],"universeIds":[]}]}"#,
        );
        assert!(k.grants("universe:read", ScopeTarget::Universe(1)));
        assert!(!k.grants("universe:write", ScopeTarget::Universe(1)));
        assert!(k.grants("universe:write", ScopeTarget::Universe(2)));
        // An empty list is still a list: it allows nothing.
        assert!(!k.grants("universe:write", ScopeTarget::Universe(3)));
    }

    #[test]
    fn disabled_or_expired_keys_grant_nothing() {
        let mut k = live_sample();
        k.enabled = false;
        assert!(!k.grants("asset-permissions:write", ScopeTarget::Any));
        let mut k = live_sample();
        k.expired = true;
        assert!(!k.grants("asset-permissions:write", ScopeTarget::Any));
        assert!(!k.is_usable());
    }

    #[test]
    fn missing_scopes_lists_only_what_is_absent() {
        let k = key(r#"{"name":"k","scopes":[{"name":"asset","operations":["read"]}]}"#);
        assert_eq!(
            k.missing_scopes(&["asset:read", "asset:write"], ScopeTarget::Any),
            vec!["asset:write".to_owned()]
        );
    }

    const UPDATE: OperationAuth = OperationAuth::api_key(
        "updating universe settings",
        &["universe:write"],
        ScopeTarget::Universe(123),
    );
    const ACTIVATE: OperationAuth = OperationAuth::api_key_or_cookie(
        "activating the experience",
        &["legacy-universe:manage"],
        ScopeTarget::Universe(123),
    );
    const UPLOAD: OperationAuth = OperationAuth::api_key(
        "uploading an asset",
        &["asset:read", "asset:write"],
        ScopeTarget::Group(5),
    );
    const CREATE: OperationAuth = OperationAuth::cookie_only("creating an experience");

    fn known(json: &str) -> ApiKeyStatus {
        ApiKeyStatus::Known(Arc::new(key(json)))
    }

    fn unavailable(d: RouteDecision) -> (String, Vec<String>) {
        match d {
            RouteDecision::Unavailable {
                reason,
                missing_scopes,
            } => (reason, missing_scopes),
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }

    #[test]
    fn key_with_scope_uses_key_and_never_touches_the_cookie() {
        let k = known(
            r#"{"name":"Publish Key","scopes":[{"name":"universe","operations":["write"],"universeIds":["123"]}]}"#,
        );
        let d = decide_route(&UPDATE, &k, || panic!("cookie must stay lazy"));
        assert_eq!(d, RouteDecision::ApiKey { verified: true });
        assert_eq!(d.route(), Some(Route::ApiKey));
    }

    #[test]
    fn key_without_scope_and_no_cookie_route_explains_exactly() {
        let k = known(
            r#"{"name":"Publish Key","scopes":[{"name":"universe","operations":["write"],"universeIds":["9"]}]}"#,
        );
        let (reason, missing) = unavailable(decide_route(&UPDATE, &k, || true));
        assert_eq!(
            reason,
            "updating universe settings needs an API key with scope universe:write for experience 123 \
             (the current key \"Publish Key\" lacks it); this operation has no cookie fallback"
        );
        assert_eq!(missing, vec!["universe:write".to_owned()]);
    }

    #[test]
    fn key_without_scope_falls_to_cookie_when_available() {
        let k = known(r#"{"name":"Publish Key","scopes":[]}"#);
        assert_eq!(
            decide_route(&ACTIVATE, &k, || true),
            RouteDecision::Cookie {
                reason: "the current key \"Publish Key\" lacks legacy-universe:manage".to_owned()
            }
        );
        let (reason, _) = unavailable(decide_route(&ACTIVATE, &k, || false));
        assert_eq!(
            reason,
            "activating the experience needs an API key with scope legacy-universe:manage for experience 123 \
             (the current key \"Publish Key\" lacks it), or a .ROBLOSECURITY cookie (none was found: set the \
             ROBLOSECURITY environment variable or log in to Roblox Studio)"
        );
    }

    #[test]
    fn no_credentials_at_all() {
        let (reason, missing) =
            unavailable(decide_route(&UPLOAD, &ApiKeyStatus::NotConfigured, || {
                false
            }));
        assert_eq!(
            reason,
            "uploading an asset needs an API key with scopes asset:read and asset:write for group 5 \
             (no API key is configured); this operation has no cookie fallback"
        );
        assert_eq!(
            missing,
            vec!["asset:read".to_owned(), "asset:write".to_owned()]
        );
    }

    #[test]
    fn partially_missing_scopes_are_named() {
        let k = known(r#"{"name":"K","scopes":[{"name":"asset","operations":["read"]}]}"#);
        let (reason, missing) = unavailable(decide_route(&UPLOAD, &k, || false));
        assert!(
            reason.contains("(the current key \"K\" lacks asset:write)"),
            "{reason}"
        );
        assert_eq!(missing, vec!["asset:write".to_owned()]);
    }

    #[test]
    fn cookie_only_operations() {
        assert_eq!(
            decide_route(&CREATE, &ApiKeyStatus::NotConfigured, || true),
            RouteDecision::Cookie {
                reason: "Roblox has no API-key route for this operation".to_owned()
            }
        );
        let k = known(r#"{"name":"K","scopes":[]}"#);
        let (reason, missing) = unavailable(decide_route(&CREATE, &k, || false));
        assert_eq!(
            reason,
            "creating an experience needs a .ROBLOSECURITY cookie because Roblox has no API-key route \
             for this operation (none was found: set the ROBLOSECURITY environment variable or log in \
             to Roblox Studio)"
        );
        assert!(missing.is_empty());
    }

    #[test]
    fn unknown_scopes_are_attempted_optimistically() {
        let unknown = ApiKeyStatus::Unknown {
            reason: "network".to_owned(),
        };
        assert_eq!(
            decide_route(&UPDATE, &unknown, || panic!("lazy")),
            RouteDecision::ApiKey { verified: false }
        );
    }

    #[test]
    fn disabled_and_expired_keys() {
        let k = known(
            r#"{"name":"Old","enabled":false,"scopes":[{"name":"universe","operations":["write"]}]}"#,
        );
        let (reason, _) = unavailable(decide_route(&UPDATE, &k, || false));
        assert!(
            reason.contains("(the current key \"Old\" is disabled)"),
            "{reason}"
        );
        let k = known(
            r#"{"name":"Old","expired":true,"scopes":[{"name":"universe","operations":["write"]}]}"#,
        );
        assert_eq!(
            decide_route(&ACTIVATE, &k, || true),
            RouteDecision::Cookie {
                reason: "the current key \"Old\" has expired".to_owned()
            }
        );
    }

    #[test]
    fn public_and_scopeless_operations() {
        let public = OperationAuth::public("listing badges");
        assert_eq!(
            decide_route(&public, &ApiKeyStatus::NotConfigured, || panic!("lazy")),
            RouteDecision::Public
        );
        let read = OperationAuth::api_key("reading the experience", &[], ScopeTarget::Universe(1));
        let k = known(r#"{"name":"K","scopes":[]}"#);
        assert_eq!(
            decide_route(&read, &k, || false),
            RouteDecision::ApiKey { verified: true }
        );
        let (reason, _) = unavailable(decide_route(&read, &ApiKeyStatus::NotConfigured, || false));
        assert_eq!(
            reason,
            "reading the experience needs an API key (no API key is configured); this operation has no cookie fallback"
        );
    }
}
