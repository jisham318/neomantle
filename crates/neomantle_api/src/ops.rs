//! Auth requirements of every operation this crate implements (DESIGN §4).
//!
//! Each endpoint function selects its route with the descriptor listed here, so higher layers
//! can ask [`crate::RobloxClient::route_for`] what a planned operation needs without calling
//! the endpoint.

use crate::auth::{OperationAuth, ScopeTarget};

const fn universe(id: u64) -> ScopeTarget {
    ScopeTarget::Universe(id)
}

// ------------------------------------------------------------------ identity

/// `GET users.roblox.com/v1/users/authenticated` — cookie only.
pub const AUTHENTICATED_USER: OperationAuth =
    OperationAuth::cookie_only("reading the logged-in user");

// ------------------------------------------------------------------ universes

/// `GET /cloud/v2/universes/{u}` — API key, no scope.
pub const fn get_universe(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key("reading the experience", &[], universe(universe_id))
}

/// `PATCH /cloud/v2/universes/{u}` — `universe:write`.
pub const fn update_universe(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key(
        "updating experience settings (devices, private servers, voice chat, social links)",
        &["universe:write"],
        universe(universe_id),
    )
}

/// `GET develop.roblox.com/v1/universes/{u}` — public.
pub const GET_UNIVERSE_PUBLIC: OperationAuth =
    OperationAuth::public("reading public experience details");

/// `POST /legacy-develop/v1/universes/{u}/activate|deactivate` — `legacy-universe:manage`, or
/// the cookie on `develop.roblox.com`.
pub const fn set_universe_active(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key_or_cookie(
        "activating or deactivating the experience",
        &["legacy-universe:manage"],
        universe(universe_id),
    )
}

/// `POST /cloud/v2/universes/{u}:restartServers` — `universe:write`.
pub const fn restart_servers(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key(
        "restarting servers",
        &["universe:write"],
        universe(universe_id),
    )
}

/// `GET develop.roblox.com/v1/universes/{u}/configuration` — cookie only.
pub const GET_UNIVERSE_CONFIGURATION: OperationAuth =
    OperationAuth::cookie_only("reading legacy experience settings");

/// `PATCH develop.roblox.com/v2/universes/{u}/configuration` — cookie only.
pub const UPDATE_UNIVERSE_CONFIGURATION: OperationAuth = OperationAuth::cookie_only(
    "updating genre, avatar, paid access, Studio API access or third-party settings",
);

/// `GET develop.roblox.com/v1/universes/{u}/configuration/vip-servers` — cookie only.
pub const GET_VIP_SERVERS: OperationAuth =
    OperationAuth::cookie_only("reading legacy private server settings");

/// `POST apis.roblox.com/universes/v1/universes/create` — cookie only.
pub const CREATE_UNIVERSE: OperationAuth = OperationAuth::cookie_only("creating an experience");

// ------------------------------------------------------------------ places

/// `GET /cloud/v2/universes/{u}/places/{p}` — API key, no scope.
pub const fn get_place(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key("reading a place", &[], universe(universe_id))
}

/// `PATCH /cloud/v2/universes/{u}/places/{p}` — `universe.place:write`.
pub const fn update_place(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key(
        "updating a place's name, description or server size",
        &["universe.place:write"],
        universe(universe_id),
    )
}

/// `GET develop.roblox.com/v1/universes/{u}/places` — public.
pub const LIST_PLACES: OperationAuth = OperationAuth::public("listing places");

/// `GET develop.roblox.com/v2/places/{p}` — cookie only.
pub const GET_PLACE_LEGACY: OperationAuth =
    OperationAuth::cookie_only("reading legacy place settings");

/// `PATCH develop.roblox.com/v2/places/{p}` — cookie only.
pub const UPDATE_PLACE_LEGACY: OperationAuth =
    OperationAuth::cookie_only("updating allow-copying or server-fill settings");

/// `POST apis.roblox.com/universes/v1/user/universes/{u}/places` — cookie only.
pub const CREATE_PLACE: OperationAuth = OperationAuth::cookie_only("creating a place");

/// `POST apis.roblox.com/universes/v1/universes/{u}/places/{p}/remove-place` — cookie only.
pub const REMOVE_PLACE: OperationAuth =
    OperationAuth::cookie_only("removing a place from the experience");

/// `POST /universes/v1/{u}/places/{p}/versions` — `universe-places:write`.
pub const fn publish_place(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key(
        "publishing a place file",
        &["universe-places:write"],
        universe(universe_id),
    )
}

// ------------------------------------------------------------------ assets

/// `POST /assets/v1/assets` (+ operation polling) — `asset:read`, `asset:write` for the
/// creator (`ScopeTarget::User` or `ScopeTarget::Group`).
pub const fn create_asset(creator: ScopeTarget) -> OperationAuth {
    OperationAuth::api_key(
        "uploading an asset",
        &["asset:read", "asset:write"],
        creator,
    )
}

/// `GET /assets/v1/assets/{id}` — `asset:read`.
pub const fn get_asset(owner: ScopeTarget) -> OperationAuth {
    OperationAuth::api_key("reading an asset", &["asset:read"], owner)
}

/// `PATCH /assets/v1/assets/{id}` — `asset:read`, `asset:write`.
pub const fn update_asset(owner: ScopeTarget) -> OperationAuth {
    OperationAuth::api_key("updating an asset", &["asset:read", "asset:write"], owner)
}

/// `POST /assets/v1/assets/{id}:archive|:restore` — `asset:write`.
pub const fn archive_asset(owner: ScopeTarget) -> OperationAuth {
    OperationAuth::api_key("archiving or restoring an asset", &["asset:write"], owner)
}

/// `PATCH /asset-permissions-api/v1/assets/permissions` — `asset-permissions:write`, or the
/// cookie on the same URL.
pub const GRANT_ASSET_PERMISSIONS: OperationAuth = OperationAuth::api_key_or_cookie(
    "granting the experience permission to use assets",
    &["asset-permissions:write"],
    ScopeTarget::Any,
);

/// Setting the experience icon: Assets API upload + `PATCH …?updateMask=icon` with
/// `asset:read`, `asset:write` for the owner, or the cookie on `publish.roblox.com`.
pub const fn experience_icon(owner: ScopeTarget) -> OperationAuth {
    OperationAuth::api_key_or_cookie(
        "setting the experience icon",
        &["asset:read", "asset:write"],
        owner,
    )
}

/// Setting the experience thumbnails: Assets API uploads + `PATCH …?updateMask=previews` with
/// `asset:read`, `asset:write` for the owner, or the cookie on `publish.roblox.com` /
/// `develop.roblox.com`.
pub const fn experience_thumbnails(owner: ScopeTarget) -> OperationAuth {
    OperationAuth::api_key_or_cookie(
        "setting the experience thumbnails",
        &["asset:read", "asset:write"],
        owner,
    )
}

/// `POST publish.roblox.com/v1/games/{u}/icon`, `POST www.roblox.com/places/icons/remove-icon`
/// — cookie only.
pub const LEGACY_EXPERIENCE_ICON: OperationAuth =
    OperationAuth::cookie_only("setting the experience icon through the legacy API");

/// `POST publish.roblox.com/v1/games/{u}/thumbnail/image`,
/// `POST develop.roblox.com/v1/universes/{u}/thumbnails/order`,
/// `DELETE develop.roblox.com/v1/universes/{u}/thumbnails/{id}` — cookie only.
pub const LEGACY_EXPERIENCE_THUMBNAILS: OperationAuth =
    OperationAuth::cookie_only("setting the experience thumbnails through the legacy API");

/// `GET games.roblox.com/v1/games/{u}/media` — public.
pub const LIST_EXPERIENCE_MEDIA: OperationAuth = OperationAuth::public("listing experience media");

// ------------------------------------------------------------------ game passes

/// `GET /game-passes/v1/universes/{u}/game-passes…` — `game-pass:read`, or the cookie.
pub const fn read_game_passes(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key_or_cookie(
        "reading game passes",
        &["game-pass:read"],
        universe(universe_id),
    )
}

/// `POST|PATCH /game-passes/v1/universes/{u}/game-passes…` — `game-pass:write`, or the cookie.
pub const fn write_game_passes(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key_or_cookie(
        "creating or updating a game pass",
        &["game-pass:write"],
        universe(universe_id),
    )
}

// ------------------------------------------------------------------ developer products

/// `GET /developer-products/v2/universes/{u}/developer-products…` — `developer-product:read`,
/// or the cookie.
pub const fn read_developer_products(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key_or_cookie(
        "reading developer products",
        &["developer-product:read"],
        universe(universe_id),
    )
}

/// `POST|PATCH /developer-products/v2/universes/{u}/developer-products…` —
/// `developer-product:write`, or the cookie.
pub const fn write_developer_products(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key_or_cookie(
        "creating or updating a developer product",
        &["developer-product:write"],
        universe(universe_id),
    )
}

// ------------------------------------------------------------------ badges

/// `GET badges.roblox.com/v1/…` (metadata, free quota, list, get) — public.
pub const READ_BADGES: OperationAuth = OperationAuth::public("reading badges");

/// `POST /legacy-badges/v1/universes/{u}/badges` —
/// `legacy-universe.badge:manage-and-spend-robux`, or the cookie on `badges.roblox.com`.
pub const fn create_badge(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key_or_cookie(
        "creating a badge",
        &["legacy-universe.badge:manage-and-spend-robux"],
        universe(universe_id),
    )
}

/// `PATCH /legacy-badges/v1/badges/{id}` — `legacy-universe.badge:write`, or the cookie on
/// `badges.roblox.com`.
pub const fn update_badge(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key_or_cookie(
        "updating a badge",
        &["legacy-universe.badge:write"],
        universe(universe_id),
    )
}

/// `POST /legacy-publish/v1/badges/{id}/icon` — `legacy-badge:manage`, or the cookie on
/// `publish.roblox.com`.
pub const fn update_badge_icon(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key_or_cookie(
        "updating a badge icon",
        &["legacy-badge:manage"],
        universe(universe_id),
    )
}

// ------------------------------------------------------------------ notifications

/// `GET /notifications/v1/developer-configuration/…` — `universe.notification-string:read`, or
/// the cookie.
pub const fn read_notifications(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key_or_cookie(
        "reading notification strings",
        &["universe.notification-string:read"],
        universe(universe_id),
    )
}

/// `POST /notifications/v1/developer-configuration/…` — `universe.notification-string:write`,
/// or the cookie.
pub const fn write_notifications(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key_or_cookie(
        "creating, updating or archiving a notification string",
        &["universe.notification-string:write"],
        universe(universe_id),
    )
}

// ------------------------------------------------------------------ asset aliases

/// `apis.roblox.com/content-aliases-api/v1/universes/*-alias` — cookie only.
pub const ASSET_ALIASES: OperationAuth = OperationAuth::cookie_only("managing asset aliases");

// ------------------------------------------------------------------ creator configs

/// `GET /creator-configs-public-api/v1/configs/universes/{u}/repositories/{repo}…` —
/// `universe:read`.
pub const fn read_configs(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key(
        "reading creator configs",
        &["universe:read"],
        universe(universe_id),
    )
}

/// `PATCH|PUT|DELETE|POST /creator-configs-public-api/v1/configs/universes/{u}/repositories/{repo}/…`
/// — `universe:write`.
pub const fn write_configs(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key(
        "updating creator configs",
        &["universe:write"],
        universe(universe_id),
    )
}

// ------------------------------------------------------------------ secrets

/// `GET /cloud/v2/universes/{u}/secrets…` — `universe.secret:read`.
pub const fn read_secrets(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key(
        "reading experience secrets",
        &["universe.secret:read"],
        universe(universe_id),
    )
}

/// `POST|PATCH|DELETE /cloud/v2/universes/{u}/secrets…` — `universe.secret:write`.
pub const fn write_secrets(universe_id: u64) -> OperationAuth {
    OperationAuth::api_key(
        "creating, updating or deleting an experience secret",
        &["universe.secret:write"],
        universe(universe_id),
    )
}
