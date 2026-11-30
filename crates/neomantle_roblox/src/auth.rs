//! What each resource kind needs to be created or updated (DESIGN §4) and to be deleted
//! (DESIGN §6.1), and checking such a requirement against the available credentials.

use neomantle_api::{ops, ApiKeyStatus, OperationAuth, RobloxClient, ScopeTarget};
use neomantle_config::types::{
    BadgeInputs, DeveloperProductInputs, ExperienceActivationInputs, GamePassInputs, PlaceInputs,
};
use neomantle_config::ResourceData;
use neomantle_core::{kinds, AuthRequirement, ResourceSpec, ResourceState};

use crate::experience::FRIENDS_ONLY_REASON;
use crate::{AuthCheck, AuthVia};

const NO_COOKIE_HINT: &str =
    "set the ROBLOSECURITY environment variable or log in to Roblox Studio";

/// The scopes of several operations, without duplicates, in order.
fn scopes_of(operations: &[OperationAuth]) -> Vec<String> {
    let mut scopes: Vec<String> = Vec::new();
    for operation in operations {
        for scope in operation.scopes {
            if !scopes.iter().any(|known| known == scope) {
                scopes.push((*scope).to_owned());
            }
        }
    }
    scopes
}

/// An API-key requirement made of the scopes of `operations`; a cookie can stand in when every
/// one of them has a cookie route.
fn api_key(operations: &[OperationAuth]) -> AuthRequirement {
    AuthRequirement::ApiKey {
        scopes: scopes_of(operations),
        cookie_fallback: operations.iter().all(|operation| operation.cookie_route),
    }
}

/// A cookie requirement for an operation Open Cloud does not cover.
fn cookie(operation: &OperationAuth) -> AuthRequirement {
    AuthRequirement::Cookie {
        reason: format!("{} has no Open Cloud API", operation.name),
    }
}

/// The credential needed to create or update `spec`. The ids in the operation descriptors are
/// placeholders: only the scope names are used here.
pub(crate) fn auth_requirement(spec: &ResourceSpec) -> AuthRequirement {
    let any = ScopeTarget::Any;
    match spec.kind.as_str() {
        kinds::EXPERIENCE => cookie(&ops::CREATE_UNIVERSE),
        kinds::EXPERIENCE_ACTIVATION => {
            let friends_only = ExperienceActivationInputs::from_value(&spec.inputs)
                .ok()
                .and_then(|inputs| inputs.friends_only);
            if friends_only == Some(true) {
                AuthRequirement::Cookie {
                    reason: FRIENDS_ONLY_REASON.to_owned(),
                }
            } else {
                // `friendsOnly: false` needs the cookie too when the experience is friends-only
                // right now. That cannot be known without the network, so it is not asked for
                // here: the provider reads the privacy before it activates and, when the cookie
                // is needed and missing, fails before changing anything.
                api_key(&[ops::set_universe_active(0)])
            }
        }
        kinds::EXPERIENCE_SETTINGS => api_key(&[ops::update_universe(0)]),
        kinds::EXPERIENCE_LEGACY_SETTINGS => cookie(&ops::UPDATE_UNIVERSE_CONFIGURATION),
        kinds::EXPERIENCE_ICON => api_key(&[ops::experience_icon(any)]),
        kinds::EXPERIENCE_THUMBNAILS => api_key(&[ops::experience_thumbnails(any)]),
        kinds::PLACE => {
            let is_start = PlaceInputs::from_value(&spec.inputs)
                .map(|inputs| inputs.is_start)
                .unwrap_or(false);
            if is_start {
                // The start place comes with the experience.
                AuthRequirement::None
            } else {
                cookie(&ops::CREATE_PLACE)
            }
        }
        kinds::PLACE_FILE => api_key(&[ops::publish_place(0)]),
        kinds::PLACE_SETTINGS => api_key(&[ops::update_place(0)]),
        kinds::PLACE_LEGACY_SETTINGS => cookie(&ops::UPDATE_PLACE_LEGACY),
        kinds::GAME_PASS => {
            // A changed icon's asset id has to be read back after the update.
            let has_icon = GamePassInputs::from_value(&spec.inputs)
                .is_ok_and(|inputs| inputs.icon_file_path.is_some());
            if has_icon {
                api_key(&[ops::write_game_passes(0), ops::read_game_passes(0)])
            } else {
                api_key(&[ops::write_game_passes(0)])
            }
        }
        kinds::DEVELOPER_PRODUCT => {
            let has_icon = DeveloperProductInputs::from_value(&spec.inputs)
                .is_ok_and(|inputs| inputs.icon_file_path.is_some());
            if has_icon {
                api_key(&[
                    ops::write_developer_products(0),
                    ops::read_developer_products(0),
                ])
            } else {
                api_key(&[ops::write_developer_products(0)])
            }
        }
        kinds::BADGE => {
            let has_icon = BadgeInputs::from_value(&spec.inputs)
                .is_ok_and(|inputs| inputs.icon_file_path.is_some());
            if has_icon {
                api_key(&[
                    ops::create_badge(0),
                    ops::update_badge(0),
                    ops::update_badge_icon(0),
                ])
            } else {
                api_key(&[ops::create_badge(0), ops::update_badge(0)])
            }
        }
        kinds::ASSET => api_key(&[ops::create_asset(any), ops::update_asset(any)]),
        kinds::ASSET_ALIAS => cookie(&ops::ASSET_ALIASES),
        kinds::NOTIFICATION => api_key(&[ops::write_notifications(0)]),
        kinds::CONFIG => api_key(&[ops::read_configs(0), ops::write_configs(0)]),
        kinds::SECRET => api_key(&[ops::read_secrets(0), ops::write_secrets(0)]),
        _ => AuthRequirement::None,
    }
}

/// The credential needed to delete or retire `state`: what the kind's `delete` in this crate
/// calls (DESIGN §6.1). Kinds that are only forgotten call nothing and need nothing.
pub(crate) fn delete_auth_requirement(state: &ResourceState) -> AuthRequirement {
    match state.kind.as_str() {
        // Deactivating the experience on the way out is best effort: without a credential for
        // it the experience is left as it is, so this must not hold anything up.
        kinds::EXPERIENCE => AuthRequirement::None,
        kinds::PLACE => {
            let is_start = PlaceInputs::from_value(&state.inputs)
                .map(|inputs| inputs.is_start)
                .unwrap_or(false);
            if is_start {
                // The start place cannot be removed from its experience.
                AuthRequirement::None
            } else {
                cookie(&ops::REMOVE_PLACE)
            }
        }
        // Taken off sale (and renamed, for a product); nothing is read back.
        kinds::GAME_PASS => api_key(&[ops::write_game_passes(0)]),
        kinds::DEVELOPER_PRODUCT => api_key(&[ops::write_developer_products(0)]),
        // Disabled.
        kinds::BADGE => api_key(&[ops::update_badge(0)]),
        kinds::ASSET_ALIAS => cookie(&ops::ASSET_ALIASES),
        // Archived.
        kinds::NOTIFICATION => api_key(&[ops::write_notifications(0)]),
        kinds::SECRET => api_key(&[ops::write_secrets(0)]),
        // Forgotten: nothing is called on Roblox. A key removed from the config is no longer
        // managed; it is not reset (the activation and the thumbnails included).
        kinds::EXPERIENCE_ACTIVATION
        | kinds::EXPERIENCE_SETTINGS
        | kinds::EXPERIENCE_LEGACY_SETTINGS
        | kinds::EXPERIENCE_ICON
        | kinds::EXPERIENCE_THUMBNAILS
        | kinds::PLACE_FILE
        | kinds::PLACE_SETTINGS
        | kinds::PLACE_LEGACY_SETTINGS
        | kinds::ASSET
        | kinds::CONFIG => AuthRequirement::None,
        // A kind this version does not know: its delete fails whatever the credentials are.
        _ => AuthRequirement::None,
    }
}

fn join(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

fn plural(count: usize) -> &'static str {
    if count == 1 {
        ""
    } else {
        "s"
    }
}

/// See [`crate::check_auth`].
pub(crate) async fn check_auth(
    client: &RobloxClient,
    requirement: &AuthRequirement,
    universe_id: Option<u64>,
    owner_group_id: Option<u64>,
) -> AuthCheck {
    match requirement {
        AuthRequirement::None => AuthCheck::Ok(AuthVia::None),
        AuthRequirement::Cookie { reason } => {
            if client.has_cookie() {
                AuthCheck::Ok(AuthVia::Cookie)
            } else {
                AuthCheck::Missing {
                    missing_scopes: Vec::new(),
                    message: format!(
                        "a .ROBLOSECURITY cookie is required because {reason}, and none was \
                         found: {NO_COOKIE_HINT}"
                    ),
                }
            }
        }
        AuthRequirement::ApiKey {
            scopes,
            cookie_fallback,
        } => {
            // With the preflight switched off the key's scopes count as unknown, exactly as
            // the client treats them when it picks a route.
            let status = if client.has_api_key() && !client.options().preflight_scopes {
                ApiKeyStatus::Unknown {
                    reason: "scope preflight is disabled".to_owned(),
                }
            } else {
                client.api_key_status().await
            };
            // (scopes to add, why the key cannot be used)
            let (missing, why): (Vec<String>, String) = match status {
                ApiKeyStatus::Unknown { .. } => return AuthCheck::Ok(AuthVia::ApiKey),
                ApiKeyStatus::NotConfigured => {
                    (scopes.clone(), "no API key is configured".to_owned())
                }
                ApiKeyStatus::Known(info) if !info.is_usable() => (
                    scopes.clone(),
                    format!(
                        "the API key \"{}\" is {}",
                        info.name,
                        if info.enabled { "expired" } else { "disabled" }
                    ),
                ),
                ApiKeyStatus::Known(info) => {
                    let universe = universe_id.map_or(ScopeTarget::Any, ScopeTarget::Universe);
                    let owner = match (owner_group_id, info.authorized_user_id) {
                        (Some(group_id), _) => ScopeTarget::Group(group_id),
                        (None, Some(user_id)) => ScopeTarget::User(user_id),
                        (None, None) => ScopeTarget::Any,
                    };
                    let target_of = |scope: &str| {
                        if scope.starts_with("asset") {
                            owner
                        } else {
                            universe
                        }
                    };
                    let missing: Vec<String> = scopes
                        .iter()
                        .filter(|scope| !info.grants(scope, target_of(scope)))
                        .cloned()
                        .collect();
                    if missing.is_empty() {
                        return AuthCheck::Ok(AuthVia::ApiKey);
                    }
                    let mut targets: Vec<String> = Vec::new();
                    for scope in &missing {
                        let target = target_of(scope);
                        if target != ScopeTarget::Any {
                            let text = target.to_string();
                            if !targets.contains(&text) {
                                targets.push(text);
                            }
                        }
                    }
                    let why = format!(
                        "the API key \"{}\" lacks {}{}",
                        info.name,
                        join(&missing),
                        if targets.is_empty() {
                            String::new()
                        } else {
                            format!(" for {}", join(&targets))
                        }
                    );
                    (missing, why)
                }
            };

            if *cookie_fallback && client.has_cookie() {
                return AuthCheck::Ok(AuthVia::Cookie);
            }
            let wanted = if scopes.is_empty() {
                "an API key".to_owned()
            } else {
                format!(
                    "an API key with scope{} {}",
                    plural(scopes.len()),
                    join(scopes)
                )
            };
            let fix = if missing.is_empty() {
                "configure a usable API key".to_owned()
            } else {
                format!(
                    "add scope{} {} to the API key",
                    plural(missing.len()),
                    join(&missing)
                )
            };
            let message = if *cookie_fallback {
                format!(
                    "needs {wanted}, or a .ROBLOSECURITY cookie ({why}; no cookie was found): \
                     {fix}, or {NO_COOKIE_HINT}"
                )
            } else {
                format!("needs {wanted} ({why}; a cookie cannot be used for this): {fix}")
            };
            AuthCheck::Missing {
                missing_scopes: missing,
                message,
            }
        }
    }
}
