//! Which credential each planned action will use (docs/DESIGN.md principle 4: say what is
//! needed before changing anything).

use neomantle_api::RobloxClient;
use neomantle_core::AuthRequirement;
use neomantle_engine::{ActionKind, Plan};
use neomantle_roblox::{check_auth, AuthCheck, AuthVia};
use serde::Serialize;

/// How a requirement is met.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Via {
    /// Nothing is needed.
    None,
    ApiKey,
    Cookie,
    /// No available credential can do it.
    Missing,
}

/// The credential check of one planned action.
///
/// `requirement` is what the action itself needs: creating or updating the resource, or, for
/// a `delete`, deleting it. A `replace` deletes the old resource first; when that delete needs
/// a credential of its own, its check is in `delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionAuth {
    pub id: String,
    pub kind: String,
    pub action: ActionKind,
    pub requirement: AuthRequirement,
    pub via: Via,
    /// Scopes to add to the API key (when `via` is `missing`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_scopes: Vec<String>,
    /// What to do about it (when `via` is `missing`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The delete half of a `replace`, when deleting the old resource needs a credential.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete: Option<DeleteAuth>,
}

/// The credential check of the delete half of a `replace`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteAuth {
    pub requirement: AuthRequirement,
    pub via: Via,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_scopes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// One credential check of an action, as the summary shows it. A `replace` whose delete needs
/// a credential has two; every other action has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthPart<'a> {
    /// The resource id, marked when the check is for deleting the resource:
    /// `gamePass_vip (delete)`.
    pub label: String,
    pub requirement: &'a AuthRequirement,
    pub via: Via,
    pub message: Option<&'a str>,
}

/// (how the requirement is met, scopes to add, what to do about it)
fn verdict(check: &AuthCheck) -> (Via, Vec<String>, Option<String>) {
    match check {
        AuthCheck::Ok(AuthVia::None) => (Via::None, Vec::new(), None),
        AuthCheck::Ok(AuthVia::ApiKey) => (Via::ApiKey, Vec::new(), None),
        AuthCheck::Ok(AuthVia::Cookie) => (Via::Cookie, Vec::new(), None),
        AuthCheck::Missing {
            missing_scopes,
            message,
        } => (Via::Missing, missing_scopes.clone(), Some(message.clone())),
    }
}

impl ActionAuth {
    pub fn new(
        id: &str,
        kind: &str,
        action: ActionKind,
        requirement: &AuthRequirement,
        check: &AuthCheck,
    ) -> Self {
        let (via, missing_scopes, message) = verdict(check);
        ActionAuth {
            id: id.to_owned(),
            kind: kind.to_owned(),
            action,
            requirement: requirement.clone(),
            via,
            missing_scopes,
            message,
            delete: None,
        }
    }

    /// Adds the check of the delete half of a `replace`.
    pub fn with_delete(mut self, requirement: &AuthRequirement, check: &AuthCheck) -> Self {
        let (via, missing_scopes, message) = verdict(check);
        self.delete = Some(DeleteAuth {
            requirement: requirement.clone(),
            via,
            missing_scopes,
            message,
        });
        self
    }

    /// True when the action cannot run with the available credentials, which stops a deploy
    /// before it starts. That holds for every kind of action alike: a delete that lacks its
    /// credential, or a replace that cannot delete what it replaces, is refused like a create.
    pub fn is_missing(&self) -> bool {
        self.via == Via::Missing
            || self
                .delete
                .as_ref()
                .is_some_and(|delete| delete.via == Via::Missing)
    }

    /// The checks the action consists of, the action's own first.
    pub fn parts(&self) -> Vec<AuthPart<'_>> {
        let mut parts = vec![AuthPart {
            label: if self.action == ActionKind::Delete {
                format!("{} (delete)", self.id)
            } else {
                self.id.clone()
            },
            requirement: &self.requirement,
            via: self.via,
            message: self.message.as_deref(),
        }];
        if let Some(delete) = &self.delete {
            parts.push(AuthPart {
                label: format!("{} (delete, as part of the replace)", self.id),
                requirement: &delete.requirement,
                via: delete.via,
                message: delete.message.as_deref(),
            });
        }
        parts
    }
}

/// Remembers the result per distinct requirement, so that a plan with fifty assets asks once.
#[derive(Default)]
pub struct AuthChecker {
    seen: Vec<(AuthRequirement, AuthCheck)>,
}

impl AuthChecker {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn check(
        &mut self,
        client: &RobloxClient,
        requirement: &AuthRequirement,
        universe_id: Option<u64>,
        owner_group_id: Option<u64>,
    ) -> AuthCheck {
        if let Some((_, known)) = self.seen.iter().find(|(seen, _)| seen == requirement) {
            return known.clone();
        }
        let check = check_auth(client, requirement, universe_id, owner_group_id).await;
        self.seen.push((requirement.clone(), check.clone()));
        check
    }
}

/// Checks the credential of every action that changes something, in plan order: what the
/// action itself needs and, for a replace, what deleting the old resource needs.
pub async fn check_plan(
    client: &RobloxClient,
    plan: &Plan,
    universe_id: Option<u64>,
    owner_group_id: Option<u64>,
) -> Vec<ActionAuth> {
    let mut checker = AuthChecker::new();
    let mut results = Vec::new();
    for action in plan.changes() {
        let check = checker
            .check(client, &action.auth, universe_id, owner_group_id)
            .await;
        let mut result = ActionAuth::new(
            &action.id,
            &action.kind,
            action.action,
            &action.auth,
            &check,
        );
        if let Some(requirement) = &action.delete_auth {
            let check = checker
                .check(client, requirement, universe_id, owner_group_id)
                .await;
            result = result.with_delete(requirement, &check);
        }
        results.push(result);
    }
    results
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn missing() -> AuthCheck {
        AuthCheck::Missing {
            missing_scopes: vec!["game-pass:write".to_owned()],
            message: "add game-pass:write to the API key".to_owned(),
        }
    }

    fn game_pass_write() -> AuthRequirement {
        AuthRequirement::ApiKey {
            scopes: vec!["game-pass:write".to_owned()],
            cookie_fallback: true,
        }
    }

    #[test]
    fn a_missing_credential_blocks_every_action_deletes_included() {
        let requirement = game_pass_write();
        for action in [
            ActionKind::Create,
            ActionKind::Update,
            ActionKind::Replace,
            ActionKind::Delete,
        ] {
            let auth =
                ActionAuth::new("gamePass_vip", "gamePass", action, &requirement, &missing());
            assert!(auth.is_missing(), "{action}");
        }
        let ok = ActionAuth::new(
            "gamePass_vip",
            "gamePass",
            ActionKind::Create,
            &requirement,
            &AuthCheck::Ok(AuthVia::Cookie),
        );
        assert!(!ok.is_missing());
        assert_eq!(ok.via, Via::Cookie);
    }

    #[test]
    fn the_delete_half_of_a_replace_blocks_like_any_other_check() {
        let requirement = game_pass_write();
        let replace = |delete: &AuthCheck| {
            ActionAuth::new(
                "gamePass_vip",
                "gamePass",
                ActionKind::Replace,
                &requirement,
                &AuthCheck::Ok(AuthVia::ApiKey),
            )
            .with_delete(&requirement, delete)
        };
        // The create half is fine; the delete half alone decides.
        assert!(replace(&missing()).is_missing());
        assert!(!replace(&AuthCheck::Ok(AuthVia::Cookie)).is_missing());

        let blocked = replace(&missing());
        let parts = blocked.parts();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].label, "gamePass_vip");
        assert_eq!(parts[0].via, Via::ApiKey);
        assert_eq!(parts[0].message, None);
        assert_eq!(
            parts[1].label,
            "gamePass_vip (delete, as part of the replace)"
        );
        assert_eq!(parts[1].via, Via::Missing);
        assert_eq!(parts[1].message, Some("add game-pass:write to the API key"));
    }

    #[test]
    fn a_delete_is_labelled_as_one() {
        let delete = ActionAuth::new(
            "gamePass_vip",
            "gamePass",
            ActionKind::Delete,
            &game_pass_write(),
            &missing(),
        );
        let parts = delete.parts();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].label, "gamePass_vip (delete)");
    }

    #[test]
    fn serialized_form_is_stable() {
        let requirement = AuthRequirement::ApiKey {
            scopes: vec!["game-pass:write".to_owned()],
            cookie_fallback: true,
        };
        let auth = ActionAuth::new(
            "gamePass_vip",
            "gamePass",
            ActionKind::Create,
            &requirement,
            &missing(),
        );
        assert_eq!(
            serde_json::to_value(&auth).unwrap(),
            json!({
                "id": "gamePass_vip",
                "kind": "gamePass",
                "action": "create",
                // Whatever form the plan's own `auth` field has.
                "requirement": serde_json::to_value(&requirement).unwrap(),
                "via": "missing",
                "missingScopes": ["game-pass:write"],
                "message": "add game-pass:write to the API key",
            })
        );
        let ok = ActionAuth::new(
            "place_start",
            "place",
            ActionKind::Update,
            &AuthRequirement::None,
            &AuthCheck::Ok(AuthVia::None),
        );
        assert_eq!(
            serde_json::to_value(&ok).unwrap(),
            json!({
                "id": "place_start",
                "kind": "place",
                "action": "update",
                "requirement": "none",
                "via": "none",
            })
        );

        // A replace whose delete needs a credential carries that check under `delete`.
        let replace = ActionAuth::new(
            "gamePass_vip",
            "gamePass",
            ActionKind::Replace,
            &requirement,
            &AuthCheck::Ok(AuthVia::ApiKey),
        )
        .with_delete(&requirement, &missing());
        let key = json!({"apiKey": {"scopes": ["game-pass:write"], "cookieFallback": true}});
        assert_eq!(
            serde_json::to_value(&replace).unwrap(),
            json!({
                "id": "gamePass_vip",
                "kind": "gamePass",
                "action": "replace",
                "requirement": key,
                "via": "apiKey",
                "delete": {
                    "requirement": key,
                    "via": "missing",
                    "missingScopes": ["game-pass:write"],
                    "message": "add game-pass:write to the API key",
                },
            })
        );
    }
}
