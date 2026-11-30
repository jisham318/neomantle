//! Roblox API client for neomantle. See `docs/DESIGN.md` §3 (credentials and routing) and §4
//! (coverage map).
//!
//! # Shape
//!
//! * [`RobloxClient`] is built from [`Credentials`] (an optional Open Cloud API key and a
//!   [`CookieSource`]) and [`Hosts`]. It is cheap to clone and `Send + Sync`.
//! * Every endpoint is a method on [`RobloxClient`], defined in the module of its API family
//!   ([`universes`], [`places`], [`assets`], [`game_passes`], [`developer_products`],
//!   [`badges`], [`notifications`], [`asset_aliases`], [`configs`], [`secrets`]).
//! * Every endpoint has an [`OperationAuth`] descriptor in [`ops`]. The client picks the route
//!   from it: the API key when the introspected key grants the scopes, otherwise the cookie
//!   when the endpoint has a cookie route and a cookie can be resolved, otherwise
//!   [`ApiError::MissingAuth`] with instructions. [`RobloxClient::route_for`] answers the same
//!   question without calling the endpoint.
//!
//! ```no_run
//! # async fn demo() -> Result<(), neomantle_api::ApiError> {
//! use neomantle_api::{ops, CookieSource, Credentials, Hosts, RobloxClient, RouteDecision};
//!
//! let credentials = Credentials {
//!     api_key: std::env::var("NEOMANTLE_API_KEY").ok(),
//!     // Environment first, Roblox Studio login second; the Studio lookup only runs if an
//!     // operation really needs a cookie.
//!     cookie: CookieSource::value_or_studio(std::env::var("ROBLOSECURITY").ok()),
//! };
//! let client = RobloxClient::new(credentials, Hosts::default())?;
//!
//! // What would activating experience 123 need?
//! match client.route_for(&ops::set_universe_active(123)).await {
//!     RouteDecision::Unavailable { reason, .. } => eprintln!("{reason}"),
//!     _ => client.set_universe_active(123, true).await?,
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Testing
//!
//! Tests never touch the network: point the client at a `wiremock` server with
//! [`Hosts::all`] and remove every delay with [`ClientOptions::without_delays`].

#![warn(missing_docs)]

mod auth;
mod client;
mod credentials;
mod error;
mod hosts;
mod serde_util;

pub mod asset_aliases;
pub mod assets;
pub mod badges;
pub mod configs;
pub mod developer_products;
pub mod game_passes;
pub mod notifications;
pub mod ops;
pub mod places;
pub mod secrets;
pub mod universes;

pub use auth::{
    ApiKeyInfo, ApiKeyScope, ApiKeyStatus, OperationAuth, Route, RouteDecision, ScopeTarget,
};
pub use client::{AuthenticatedUser, ClientOptions, FileContent, RobloxClient};
pub use credentials::{normalize_cookie, studio_cookie, CookieSource, Credentials};
pub use error::{ApiError, ApiResult};
pub use hosts::Hosts;
pub use universes::{Creator, Patch};
