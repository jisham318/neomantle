//! Text rendering of plans and credential summaries. Pure: everything returns a `String`.

use neomantle_core::{kinds, AuthRequirement};
use neomantle_engine::{ActionKind, FieldChange, Plan, PlannedAction};
use serde_json::Value;

use crate::auth::{ActionAuth, AuthPart, Via};
use crate::context::count;
use crate::term::Style;

/// Longer values are cut off: a plan is for reading, the full values are in the config.
const MAX_VALUE_CHARS: usize = 60;
/// Hashes are shown by their first characters, like git does.
const SHORT_HASH_CHARS: usize = 8;
/// How many resource ids one line of the credential summary lists before "and N more".
const MAX_IDS_PER_LINE: usize = 6;

pub fn sign(action: ActionKind) -> &'static str {
    match action {
        ActionKind::Create => "+",
        ActionKind::Update => "~",
        ActionKind::Replace => "-/+",
        ActionKind::Delete => "-",
        ActionKind::Noop => "=",
    }
}

pub fn paint(style: Style, action: ActionKind, text: &str) -> String {
    match action {
        ActionKind::Create => style.green(text),
        ActionKind::Update => style.yellow(text),
        ActionKind::Replace => style.magenta(text),
        ActionKind::Delete => style.red(text),
        ActionKind::Noop => style.dim(text),
    }
}

/// True for the fields that hold a content hash (`fileHash`, `iconFileHash`, `valueHash`, also
/// inside lists: `thumbnails[1].fileHash`).
fn is_hash_path(path: &str) -> bool {
    let field = path.rsplit('.').next().unwrap_or(path);
    let field = field.split('[').next().unwrap_or(field);
    field == "hash" || field.ends_with("Hash")
}

/// One value of a field change: compact JSON, hashes shortened, long values cut off.
pub fn format_value(path: &str, value: &Value) -> String {
    if let Value::String(text) = value {
        if is_hash_path(path)
            && text.len() > SHORT_HASH_CHARS
            && text.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return text[..SHORT_HASH_CHARS].to_owned();
        }
    }
    let text = serde_json::to_string(value).unwrap_or_else(|_| "?".to_owned());
    if text.chars().count() > MAX_VALUE_CHARS {
        let mut cut: String = text.chars().take(MAX_VALUE_CHARS - 1).collect();
        cut.push('…');
        cut
    } else {
        text
    }
}

/// The line for one field change; `None` when there is nothing worth a line (a resource with
/// no inputs at all is reported as one change of the whole, empty, inputs object).
fn field_line(action: ActionKind, change: &FieldChange) -> Option<String> {
    let is_empty = |value: &Option<Value>| match value {
        None | Some(Value::Null) => true,
        Some(Value::Object(map)) => map.is_empty(),
        Some(Value::Array(items)) => items.is_empty(),
        Some(_) => false,
    };
    if change.path.is_empty() && is_empty(&change.before) && is_empty(&change.after) {
        return None;
    }
    let path = if change.path.is_empty() {
        "(inputs)"
    } else {
        change.path.as_str()
    };
    let show = |value: &Value| format_value(path, value);
    Some(match (&change.before, &change.after) {
        // Everything about a new resource is new; an arrow would only add noise.
        (None, Some(after)) if action == ActionKind::Create => format!("{path}: {}", show(after)),
        (None, Some(after)) => format!("{path}: (unset) → {}", show(after)),
        (Some(before), None) => format!("{path}: {} → (unset)", show(before)),
        (Some(before), Some(after)) => format!("{path}: {} → {}", show(before), show(after)),
        (None, None) => format!("{path}: (unset)"),
    })
}

/// What deleting a resource of this kind does on Roblox (docs/DESIGN.md section 6.1). Roblox
/// cannot delete most things, so "delete" usually means retire or just forget.
pub fn delete_effect(action: &PlannedAction) -> Option<&'static str> {
    let was_start_place = || {
        action
            .changes
            .iter()
            .any(|change| change.path == "isStart" && change.before == Some(Value::Bool(true)))
    };
    Some(match action.kind.as_str() {
        kinds::EXPERIENCE => {
            "deactivated if a credential allows it; an experience cannot be deleted"
        }
        // Forgotten, not deactivated: dropping `playability` stops managing it. (Destroying an
        // environment deactivates through the `experience` entry.)
        kinds::EXPERIENCE_ACTIVATION => "stays active or inactive as it is",
        kinds::EXPERIENCE_SETTINGS
        | kinds::EXPERIENCE_LEGACY_SETTINGS
        | kinds::PLACE_SETTINGS
        | kinds::PLACE_LEGACY_SETTINGS => "settings stay as they are",
        kinds::EXPERIENCE_ICON => "the icon stays as it is",
        // Forgotten: only `thumbnails: []` removes thumbnails.
        kinds::EXPERIENCE_THUMBNAILS => "thumbnails stay as they are",
        kinds::PLACE if was_start_place() => "stays: the start place cannot be removed",
        kinds::PLACE => "removed from the experience",
        kinds::PLACE_FILE => "the published version stays",
        kinds::GAME_PASS => "taken off sale",
        kinds::DEVELOPER_PRODUCT => "taken off sale and renamed",
        kinds::BADGE => "disabled",
        kinds::ASSET => "stays on Roblox, only forgotten",
        kinds::ASSET_ALIAS => "deleted",
        kinds::NOTIFICATION => "archived",
        kinds::CONFIG => "entries stay as they are",
        kinds::SECRET => "deleted",
        _ => return None,
    })
}

/// The plan as text: one line per action that changes something, its field changes indented
/// below, and a summary line. Ends with a newline.
pub fn render_plan(plan: &Plan, style: Style) -> String {
    let counts = plan.counts();
    if plan.is_empty() {
        return match counts.noop {
            0 => "No changes.\n".to_owned(),
            n => format!(
                "No changes. {} up to date.\n",
                if n == 1 {
                    "1 resource is".to_owned()
                } else {
                    format!("{n} resources are")
                }
            ),
        };
    }

    let mut out = String::new();
    for action in plan.changes() {
        let head = format!("{} {}", sign(action.action), action.id);
        out.push_str(&paint(style, action.action, &head));
        if !action.because_of.is_empty() {
            out.push_str(&style.dim(&format!(" (because of {})", action.because_of.join(", "))));
        }
        if action.action == ActionKind::Delete {
            if let Some(effect) = delete_effect(action) {
                out.push_str(&style.dim(&format!(" ({effect})")));
            }
        } else {
            // A deleted resource's inputs are all "removed"; listing them says nothing.
            for line in action
                .changes
                .iter()
                .filter_map(|change| field_line(action.action, change))
            {
                out.push_str("\n    ");
                out.push_str(&line);
            }
        }
        out.push('\n');
    }
    out.push('\n');
    out.push_str(&style.bold(&format!(
        "Plan: {} to create, {} to update, {} to replace, {} to delete, {} unchanged.",
        counts.create, counts.update, counts.replace, counts.delete, counts.noop
    )));
    out.push('\n');
    out
}

/// Why an action that could have used the API key uses the cookie instead.
fn cookie_reason(requirement: &AuthRequirement) -> String {
    match requirement {
        AuthRequirement::Cookie { reason } => reason.clone(),
        AuthRequirement::ApiKey { scopes, .. } if !scopes.is_empty() => format!(
            "no API key that grants {} for this experience",
            scopes.join(", ")
        ),
        _ => "no usable API key".to_owned(),
    }
}

/// `a, b, c`, or the first few and `and N more`.
fn id_list(ids: &[String]) -> String {
    if ids.len() <= MAX_IDS_PER_LINE {
        ids.join(", ")
    } else {
        format!(
            "{} and {} more",
            ids[..MAX_IDS_PER_LINE].join(", "),
            ids.len() - MAX_IDS_PER_LINE
        )
    }
}

/// Groups ids by explanation, keeping the order in which each explanation first appears.
fn by_reason(items: impl Iterator<Item = (String, String)>) -> Vec<(String, Vec<String>)> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for (id, reason) in items {
        match groups.iter_mut().find(|(known, _)| *known == reason) {
            Some((_, ids)) => ids.push(id),
            None => groups.push((reason, vec![id])),
        }
    }
    groups
}

fn push_group(out: &mut String, heading: &str, groups: &[(String, Vec<String>)]) {
    out.push_str(heading);
    out.push('\n');
    for (reason, ids) in groups {
        out.push_str(&format!("    {}: {reason}\n", id_list(ids)));
    }
}

/// Which credential the planned actions will use, and which cannot run. Empty when there are
/// no actions. Ends with a newline otherwise.
///
/// A delete is checked against what deleting needs and is listed as `<id> (delete)`; a replace
/// that needs a credential to delete the old resource is checked for both halves, and appears
/// under each credential one of its halves uses.
pub fn render_auth_summary(results: &[ActionAuth], style: Style) -> String {
    if results.is_empty() {
        return String::new();
    }
    let parts: Vec<AuthPart<'_>> = results.iter().flat_map(ActionAuth::parts).collect();
    let with = |via: Via| parts.iter().filter(move |part| part.via == via);
    // An action counts once per credential, also when both halves of a replace use it.
    let actions = |via: Via| {
        results
            .iter()
            .filter(|result| result.parts().iter().any(|part| part.via == via))
            .count()
    };
    let mut out = String::from("Credentials:\n");

    let api_key = actions(Via::ApiKey);
    if api_key > 0 {
        out.push_str(&format!("  API key: {}\n", count(api_key, "action")));
    }

    let cookie = by_reason(
        with(Via::Cookie).map(|part| (part.label.clone(), cookie_reason(part.requirement))),
    );
    if !cookie.is_empty() {
        let heading = format!("  Cookie: {}", count(actions(Via::Cookie), "action"));
        push_group(&mut out, &heading, &cookie);
    }

    let none = actions(Via::None);
    if none > 0 {
        out.push_str(&format!("  Nothing needed: {}\n", count(none, "action")));
    }

    let missing = by_reason(with(Via::Missing).map(|part| {
        (
            part.label.clone(),
            part.message.unwrap_or("no usable credential").to_owned(),
        )
    }));
    if !missing.is_empty() {
        let heading = style.red(&format!(
            "  Cannot run: {}",
            count(actions(Via::Missing), "action")
        ));
        push_group(&mut out, &heading, &missing);
    }
    out
}

#[cfg(test)]
mod tests {
    use neomantle_roblox::{AuthCheck, AuthVia};
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    const HASH_A: &str = "3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855a";
    const HASH_B: &str = "9f2a11c0d1e7f0a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f7081920";

    fn change(path: &str, before: Option<Value>, after: Option<Value>) -> FieldChange {
        FieldChange {
            path: path.to_owned(),
            before,
            after,
        }
    }

    fn action(
        id: &str,
        kind: &str,
        action: ActionKind,
        changes: Vec<FieldChange>,
        because_of: &[&str],
    ) -> PlannedAction {
        PlannedAction {
            id: id.to_owned(),
            kind: kind.to_owned(),
            action,
            changes,
            because_of: because_of.iter().map(|id| (*id).to_owned()).collect(),
            auth: AuthRequirement::None,
            delete_auth: None,
        }
    }

    fn sample_plan() -> Plan {
        Plan {
            actions: vec![
                action(
                    "experience_singleton",
                    "experience",
                    ActionKind::Noop,
                    vec![],
                    &[],
                ),
                action(
                    "place_lobby",
                    "place",
                    ActionKind::Create,
                    vec![change("isStart", None, Some(json!(false)))],
                    &[],
                ),
                action(
                    "placeFile_start",
                    "placeFile",
                    ActionKind::Update,
                    vec![change("fileHash", Some(json!(HASH_A)), Some(json!(HASH_B)))],
                    &[],
                ),
                action(
                    "placeSettings_start",
                    "placeSettings",
                    ActionKind::Update,
                    vec![
                        change("description", None, Some(json!("Made with neomantle"))),
                        change("maxPlayerCount", Some(json!(20)), None),
                        change("name", Some(json!("Old")), Some(json!("[STAGING] My Game"))),
                    ],
                    &[],
                ),
                action(
                    "gamePass_vip",
                    "gamePass",
                    ActionKind::Update,
                    vec![],
                    &["experience_singleton"],
                ),
                action(
                    "asset_marketing/logo.png",
                    "asset",
                    ActionKind::Replace,
                    vec![change("fileHash", Some(Value::Null), Some(json!(HASH_B)))],
                    &["experience_singleton", "place_start"],
                ),
                action(
                    "developerProduct_old",
                    "developerProduct",
                    ActionKind::Delete,
                    vec![change("name", Some(json!("Old product")), None)],
                    &[],
                ),
                action(
                    "place_old",
                    "place",
                    ActionKind::Delete,
                    vec![change("isStart", Some(json!(false)), None)],
                    &[],
                ),
            ],
        }
    }

    #[test]
    fn plan_text_without_colour() {
        let expected = "\
+ place_lobby
    isStart: false
~ placeFile_start
    fileHash: 3b0c4429 → 9f2a11c0
~ placeSettings_start
    description: (unset) → \"Made with neomantle\"
    maxPlayerCount: 20 → (unset)
    name: \"Old\" → \"[STAGING] My Game\"
~ gamePass_vip (because of experience_singleton)
-/+ asset_marketing/logo.png (because of experience_singleton, place_start)
    fileHash: null → 9f2a11c0
- developerProduct_old (taken off sale and renamed)
- place_old (removed from the experience)

Plan: 1 to create, 3 to update, 1 to replace, 2 to delete, 1 unchanged.
";
        assert_eq!(render_plan(&sample_plan(), Style::PLAIN), expected);
    }

    #[test]
    fn plan_text_with_colour_paints_each_action() {
        let text = render_plan(&sample_plan(), Style { color: true });
        assert!(
            text.contains("\u{1b}[32m+ place_lobby\u{1b}[0m"),
            "{text:?}"
        );
        assert!(
            text.contains("\u{1b}[33m~ placeFile_start\u{1b}[0m"),
            "{text:?}"
        );
        assert!(
            text.contains("\u{1b}[35m-/+ asset_marketing/logo.png\u{1b}[0m"),
            "{text:?}"
        );
        assert!(text.contains("\u{1b}[31m- place_old\u{1b}[0m"), "{text:?}");
    }

    #[test]
    fn a_resource_without_inputs_gets_no_field_lines() {
        let plan = Plan {
            actions: vec![
                action(
                    "experience_singleton",
                    "experience",
                    ActionKind::Create,
                    vec![change("", None, Some(json!({})))],
                    &[],
                ),
                action(
                    "thing_odd",
                    "thing",
                    ActionKind::Update,
                    vec![change("", Some(json!({})), Some(json!("scalar inputs")))],
                    &[],
                ),
            ],
        };
        let expected = [
            "+ experience_singleton",
            "~ thing_odd",
            "    (inputs): {} → \"scalar inputs\"",
            "",
            "Plan: 1 to create, 1 to update, 0 to replace, 0 to delete, 0 unchanged.",
            "",
        ]
        .join("\n");
        assert_eq!(render_plan(&plan, Style::PLAIN), expected);
    }

    #[test]
    fn an_empty_plan_says_no_changes() {
        assert_eq!(
            render_plan(&Plan { actions: vec![] }, Style::PLAIN),
            "No changes.\n"
        );
        let noops = Plan {
            actions: vec![
                action(
                    "experience_singleton",
                    "experience",
                    ActionKind::Noop,
                    vec![],
                    &[],
                ),
                action("place_start", "place", ActionKind::Noop, vec![], &[]),
            ],
        };
        assert_eq!(
            render_plan(&noops, Style::PLAIN),
            "No changes. 2 resources are up to date.\n"
        );
        assert_eq!(
            render_plan(
                &Plan {
                    actions: noops.actions[..1].to_vec()
                },
                Style::PLAIN
            ),
            "No changes. 1 resource is up to date.\n"
        );
    }

    #[test]
    fn values_are_compact_shortened_and_cut_off() {
        assert_eq!(format_value("name", &json!("VIP")), "\"VIP\"");
        assert_eq!(format_value("price", &json!(499)), "499");
        assert_eq!(format_value("price", &Value::Null), "null");
        assert_eq!(
            format_value("socialLinks.discord", &json!({"title": "D", "uri": "u"})),
            "{\"title\":\"D\",\"uri\":\"u\"}"
        );
        // Hashes: only in hash fields, only when they look like one.
        assert_eq!(format_value("fileHash", &json!(HASH_A)), "3b0c4429");
        assert_eq!(format_value("iconFileHash", &json!(HASH_A)), "3b0c4429");
        assert_eq!(format_value("valueHash", &json!(HASH_A)), "3b0c4429");
        assert_eq!(
            format_value("thumbnails[1].fileHash", &json!(HASH_A)),
            "3b0c4429"
        );
        assert_eq!(format_value("fileHash", &json!("abc")), "\"abc\"");
        assert_eq!(
            format_value("fileHash", &json!("not a hash at all")),
            "\"not a hash at all\""
        );
        assert!(format_value("description", &json!(HASH_A)).starts_with("\"3b0c44298fc1"));
        // Long values are cut at 60 characters, counting characters, not bytes.
        let long = format_value("description", &json!("é".repeat(200)));
        assert_eq!(long.chars().count(), 60);
        assert!(long.ends_with('…'));
        let exactly = "x".repeat(58);
        assert_eq!(
            format_value("description", &json!(exactly)),
            format!("\"{exactly}\"")
        );
    }

    #[test]
    fn deleting_the_start_place_is_described_as_kept() {
        let start = action(
            "place_start",
            "place",
            ActionKind::Delete,
            vec![change("isStart", Some(json!(true)), None)],
            &[],
        );
        assert_eq!(
            delete_effect(&start),
            Some("stays: the start place cannot be removed")
        );
        let unknown = action("thing_x", "thing", ActionKind::Delete, vec![], &[]);
        assert_eq!(delete_effect(&unknown), None);
        // What the provider's delete does, not more (docs/DESIGN.md section 6.1): neither of
        // these touches Roblox, so the plan must not announce that it does.
        let effect = |kind: &str| {
            delete_effect(&action("x", kind, ActionKind::Delete, vec![], &[])).unwrap_or_default()
        };
        assert_eq!(
            effect(kinds::EXPERIENCE_ACTIVATION),
            "stays active or inactive as it is"
        );
        assert_eq!(
            effect(kinds::EXPERIENCE_THUMBNAILS),
            "thumbnails stay as they are"
        );
        for kind in kinds::ALL {
            let any = action("x", kind, ActionKind::Delete, vec![], &[]);
            assert!(delete_effect(&any).is_some(), "{kind} has no delete effect");
        }
    }

    fn auth(
        id: &str,
        action: ActionKind,
        requirement: AuthRequirement,
        check: AuthCheck,
    ) -> ActionAuth {
        ActionAuth::new(id, "kind", action, &requirement, &check)
    }

    fn key(scopes: &[&str], cookie_fallback: bool) -> AuthRequirement {
        AuthRequirement::ApiKey {
            scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
            cookie_fallback,
        }
    }

    fn cookie(reason: &str) -> AuthRequirement {
        AuthRequirement::Cookie {
            reason: reason.to_owned(),
        }
    }

    fn missing(scopes: &[&str], message: &str) -> AuthCheck {
        AuthCheck::Missing {
            missing_scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
            message: message.to_owned(),
        }
    }

    #[test]
    fn auth_summary_groups_by_credential_and_reason() {
        let no_place_api = "Roblox has no API-key route for creating places";
        let results = vec![
            auth(
                "placeFile_start",
                ActionKind::Update,
                key(&["universe-places:write"], false),
                AuthCheck::Ok(AuthVia::ApiKey),
            ),
            auth(
                "placeSettings_start",
                ActionKind::Update,
                key(&["universe.place:write"], false),
                AuthCheck::Ok(AuthVia::ApiKey),
            ),
            auth(
                "place_lobby",
                ActionKind::Create,
                cookie(no_place_api),
                AuthCheck::Ok(AuthVia::Cookie),
            ),
            auth(
                "place_arena",
                ActionKind::Create,
                cookie(no_place_api),
                AuthCheck::Ok(AuthVia::Cookie),
            ),
            auth(
                "gamePass_vip",
                ActionKind::Create,
                key(&["game-pass:read", "game-pass:write"], true),
                AuthCheck::Ok(AuthVia::Cookie),
            ),
            auth(
                "experience_singleton",
                ActionKind::Update,
                AuthRequirement::None,
                AuthCheck::Ok(AuthVia::None),
            ),
            auth(
                "badge_welcome",
                ActionKind::Create,
                key(&["legacy-universe.badge:manage-and-spend-robux"], true),
                missing(
                    &["legacy-universe.badge:manage-and-spend-robux"],
                    "add the scope legacy-universe.badge:manage-and-spend-robux to the API key, or set ROBLOSECURITY",
                ),
            ),
            // Deletes are checked like everything else, and say that they are deletes.
            auth(
                "place_old",
                ActionKind::Delete,
                cookie("removing a place from the experience has no Open Cloud API"),
                AuthCheck::Ok(AuthVia::Cookie),
            ),
            auth(
                "experienceSettings_singleton",
                ActionKind::Delete,
                AuthRequirement::None,
                AuthCheck::Ok(AuthVia::None),
            ),
            auth(
                "assetAlias_logo.png",
                ActionKind::Delete,
                cookie("managing asset aliases has no Open Cloud API"),
                missing(&[], "set ROBLOSECURITY"),
            ),
            // A replace whose create half can run and whose delete half cannot.
            auth(
                "widget_x",
                ActionKind::Replace,
                key(&["widget:write"], false),
                AuthCheck::Ok(AuthVia::ApiKey),
            )
            .with_delete(
                &cookie("removing a widget has no Open Cloud API"),
                &missing(&[], "set ROBLOSECURITY"),
            ),
        ];
        let expected = "\
Credentials:
  API key: 3 actions
  Cookie: 4 actions
    place_lobby, place_arena: Roblox has no API-key route for creating places
    gamePass_vip: no API key that grants game-pass:read, game-pass:write for this experience
    place_old (delete): removing a place from the experience has no Open Cloud API
  Nothing needed: 2 actions
  Cannot run: 3 actions
    badge_welcome: add the scope legacy-universe.badge:manage-and-spend-robux to the API key, or set ROBLOSECURITY
    assetAlias_logo.png (delete), widget_x (delete, as part of the replace): set ROBLOSECURITY
";
        assert_eq!(render_auth_summary(&results, Style::PLAIN), expected);
    }

    #[test]
    fn a_replace_that_uses_one_credential_for_both_halves_counts_once() {
        let results = vec![auth(
            "gamePass_vip",
            ActionKind::Replace,
            key(&["game-pass:write"], true),
            AuthCheck::Ok(AuthVia::ApiKey),
        )
        .with_delete(
            &key(&["game-pass:write"], true),
            &AuthCheck::Ok(AuthVia::ApiKey),
        )];
        assert_eq!(
            render_auth_summary(&results, Style::PLAIN),
            "Credentials:\n  API key: 1 action\n"
        );
    }

    #[test]
    fn auth_summary_is_empty_without_actions_and_caps_long_id_lists() {
        assert_eq!(render_auth_summary(&[], Style::PLAIN), "");
        let results: Vec<ActionAuth> = (0..9)
            .map(|i| {
                auth(
                    &format!("asset_{i}.png"),
                    ActionKind::Create,
                    key(&["asset:write"], false),
                    missing(&["asset:write"], "add asset:write"),
                )
            })
            .collect();
        let text = render_auth_summary(&results, Style::PLAIN);
        assert_eq!(
            text,
            "Credentials:\n  Cannot run: 9 actions\n    asset_0.png, asset_1.png, asset_2.png, \
             asset_3.png, asset_4.png, asset_5.png and 3 more: add asset:write\n"
        );
    }
}
