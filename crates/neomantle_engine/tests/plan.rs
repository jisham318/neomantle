//! The offline plan (docs/DESIGN.md section 7.1).

mod common;

use common::{after, entry, recorded_against, spec, DependencyQuestion, FakeProvider};
use neomantle_core::{AuthRequirement, ResourceSpec, ResourceState};
use neomantle_engine::{plan, ActionKind, EngineError, FieldChange, Plan, PlanCounts};
use pretty_assertions::assert_eq;
use serde_json::{json, Value};

fn summary(plan: &Plan) -> Vec<(&str, ActionKind)> {
    plan.actions
        .iter()
        .map(|a| (a.id.as_str(), a.action))
        .collect()
}

fn experience() -> ResourceSpec {
    spec("experience_singleton", json!({"groupId": null}), &[])
}

fn experience_state() -> ResourceState {
    entry(
        "experience_singleton",
        json!({"groupId": null}),
        json!({"universeId": 1}),
        &[],
    )
}

fn pass(name: &str) -> ResourceSpec {
    spec(
        "gamePass_vip",
        json!({"name": name, "price": 10}),
        &["experience_singleton"],
    )
}

fn pass_state(name: &str) -> ResourceState {
    entry(
        "gamePass_vip",
        json!({"name": name, "price": 10}),
        json!({"gamePassId": 5}),
        &["experience_singleton"],
    )
}

#[test]
fn a_resource_that_is_not_in_state_is_created() {
    let provider = FakeProvider::new();
    let plan = plan(&[experience(), pass("VIP")], &[], &provider).unwrap();

    assert_eq!(
        summary(&plan),
        vec![
            ("experience_singleton", ActionKind::Create),
            ("gamePass_vip", ActionKind::Create),
        ]
    );
    let pass = plan.get("gamePass_vip").unwrap();
    assert_eq!(pass.kind, "gamePass");
    // A create lists every input as added, and is not "because of" its dependencies.
    assert_eq!(
        pass.changes,
        vec![
            FieldChange {
                path: "name".to_owned(),
                before: None,
                after: Some(json!("VIP")),
            },
            FieldChange {
                path: "price".to_owned(),
                before: None,
                after: Some(json!(10)),
            },
        ]
    );
    assert!(pass.because_of.is_empty());
}

#[test]
fn a_recreated_dependency_replaces_dependents_when_the_provider_says_so() {
    let provider = FakeProvider::new()
        .replace_when_changed("experience", "groupId")
        .replace_on_dependency("gamePass", "experience");
    let desired = [
        spec("experience_singleton", json!({"groupId": 7}), &[]),
        pass("VIP"),
    ];
    let state = [experience_state(), pass_state("VIP")];
    let plan = plan(&desired, &state, &provider).unwrap();

    assert_eq!(
        summary(&plan),
        vec![
            ("experience_singleton", ActionKind::Replace),
            ("gamePass_vip", ActionKind::Replace),
        ]
    );
    let pass = plan.get("gamePass_vip").unwrap();
    assert_eq!(pass.because_of, vec!["experience_singleton"]);
    assert!(pass.changes.is_empty());
}

#[test]
fn a_dependency_that_is_created_counts_like_one_that_is_replaced() {
    // The experience is missing from state (so it will be created) while its pass is there.
    let provider = FakeProvider::new().replace_on_dependency("gamePass", "experience");
    let plan = plan(
        &[experience(), pass("VIP")],
        &[pass_state("VIP")],
        &provider,
    )
    .unwrap();
    assert_eq!(
        summary(&plan),
        vec![
            ("experience_singleton", ActionKind::Create),
            ("gamePass_vip", ActionKind::Replace),
        ]
    );
}

#[test]
fn changed_inputs_replace_when_the_provider_requires_it() {
    let provider = FakeProvider::new().replace_when_changed("asset", "fileHash");
    let desired = [spec(
        "asset_logo.png",
        json!({"fileHash": "new", "name": "logo"}),
        &[],
    )];
    let state = [entry(
        "asset_logo.png",
        json!({"fileHash": "old", "name": "logo"}),
        json!({"assetId": 1}),
        &[],
    )];
    let plan = plan(&desired, &state, &provider).unwrap();

    assert_eq!(
        summary(&plan),
        vec![("asset_logo.png", ActionKind::Replace)]
    );
    assert_eq!(
        plan.actions[0].changes,
        vec![FieldChange {
            path: "fileHash".to_owned(),
            before: Some(json!("old")),
            after: Some(json!("new")),
        }]
    );
    assert!(plan.actions[0].because_of.is_empty());
}

#[test]
fn changed_inputs_update_in_place_otherwise() {
    let provider = FakeProvider::new().replace_when_changed("gamePass", "somethingElse");
    let plan = plan(
        &[experience(), pass("VIP+")],
        &[experience_state(), pass_state("VIP")],
        &provider,
    )
    .unwrap();

    assert_eq!(
        summary(&plan),
        vec![
            ("experience_singleton", ActionKind::Noop),
            ("gamePass_vip", ActionKind::Update),
        ]
    );
    assert_eq!(
        plan.get("gamePass_vip").unwrap().changes,
        vec![FieldChange {
            path: "name".to_owned(),
            before: Some(json!("VIP")),
            after: Some(json!("VIP+")),
        }]
    );
}

#[test]
fn a_recreated_dependency_updates_dependents_when_no_replace_is_needed() {
    // No `replace_on_dependency` rule: the default answer is "update in place".
    let provider = FakeProvider::new().replace_when_changed("experience", "groupId");
    let desired = [
        spec("experience_singleton", json!({"groupId": 7}), &[]),
        pass("VIP"),
    ];
    let plan = plan(
        &desired,
        &[experience_state(), pass_state("VIP")],
        &provider,
    )
    .unwrap();

    assert_eq!(
        summary(&plan),
        vec![
            ("experience_singleton", ActionKind::Replace),
            ("gamePass_vip", ActionKind::Update),
        ]
    );
    let pass = plan.get("gamePass_vip").unwrap();
    assert!(pass.changes.is_empty());
    assert_eq!(pass.because_of, vec!["experience_singleton"]);
}

#[test]
fn a_dependency_that_is_only_updated_does_not_touch_dependents_in_the_plan() {
    let provider = FakeProvider::new();
    let desired = [
        spec("experience_singleton", json!({"groupId": 7}), &[]),
        pass("VIP"),
    ];
    let plan = plan(
        &desired,
        &[experience_state(), pass_state("VIP")],
        &provider,
    )
    .unwrap();
    assert_eq!(
        summary(&plan),
        vec![
            ("experience_singleton", ActionKind::Update),
            ("gamePass_vip", ActionKind::Noop),
        ]
    );
}

#[test]
fn nothing_to_do_is_a_noop_without_auth() {
    let provider = FakeProvider::new();
    // Same inputs with the keys in another order.
    let reordered: serde_json::Value =
        serde_json::from_str(r#"{"price":10,"name":"VIP"}"#).unwrap();
    let desired = [
        experience(),
        spec("gamePass_vip", reordered, &["experience_singleton"]),
    ];
    let plan = plan(
        &desired,
        &[experience_state(), pass_state("VIP")],
        &provider,
    )
    .unwrap();

    assert_eq!(
        summary(&plan),
        vec![
            ("experience_singleton", ActionKind::Noop),
            ("gamePass_vip", ActionKind::Noop),
        ]
    );
    assert!(plan.is_empty());
    assert_eq!(plan.changes().count(), 0);
    for action in &plan.actions {
        assert_eq!(action.auth, AuthRequirement::None);
        assert!(action.changes.is_empty());
        assert!(action.because_of.is_empty());
    }
}

#[test]
fn auth_comes_from_the_provider_for_everything_that_acts() {
    let cookie = AuthRequirement::Cookie {
        reason: "no Open Cloud route".to_owned(),
    };
    let removal = AuthRequirement::Cookie {
        reason: "no Open Cloud route for removing either".to_owned(),
    };
    let provider = FakeProvider::new()
        .auth("place", cookie.clone())
        .delete_auth("place", removal.clone());
    let desired = [experience(), spec("place_start", json!({}), &[])];
    let state = [entry("place_old", json!({}), json!({}), &[])];
    let plan = plan(&desired, &state, &provider).unwrap();

    let create = plan.get("experience_singleton").unwrap();
    assert_eq!(
        create.auth,
        AuthRequirement::ApiKey {
            scopes: vec!["experience:write".to_owned()],
            cookie_fallback: false,
        }
    );
    assert_eq!(create.delete_auth, None);
    assert_eq!(plan.get("place_start").unwrap().auth, cookie);
    // A delete needs what deleting needs, not what creating the resource needed.
    let delete = plan.get("place_old").unwrap();
    assert_eq!(delete.action, ActionKind::Delete);
    assert_eq!(delete.auth, removal);
    assert_eq!(delete.delete_auth, None);
}

#[test]
fn a_delete_that_only_forgets_needs_nothing() {
    let provider = FakeProvider::new().delete_auth("placeFile", AuthRequirement::None);
    let state = [entry("placeFile_old", json!({}), json!({}), &[])];
    let plan = plan(&[], &state, &provider).unwrap();

    let delete = plan.get("placeFile_old").unwrap();
    assert_eq!(delete.action, ActionKind::Delete);
    assert_eq!(delete.auth, AuthRequirement::None);
    assert_eq!(delete.delete_auth, None);
}

#[test]
fn a_replace_needs_the_create_credential_and_the_delete_credential() {
    let desired = [spec("asset_logo", json!({"fileHash": "bb"}), &[])];
    let state = [entry(
        "asset_logo",
        json!({"fileHash": "aa"}),
        json!({"assetId": 6}),
        &[],
    )];
    let create = AuthRequirement::ApiKey {
        scopes: vec!["asset:write".to_owned()],
        cookie_fallback: false,
    };

    // Unscripted, the fake needs `<kind>:delete` to delete.
    let provider = FakeProvider::new().replace_when_changed("asset", "fileHash");
    let replace = plan(&desired, &state, &provider).unwrap();
    let action = replace.get("asset_logo").unwrap();
    assert_eq!(action.action, ActionKind::Replace);
    assert_eq!(action.auth, create);
    assert_eq!(
        action.delete_auth,
        Some(AuthRequirement::ApiKey {
            scopes: vec!["asset:delete".to_owned()],
            cookie_fallback: false,
        })
    );

    // A delete that needs nothing leaves the second requirement out altogether.
    let provider = FakeProvider::new()
        .replace_when_changed("asset", "fileHash")
        .delete_auth("asset", AuthRequirement::None);
    let replace = plan(&desired, &state, &provider).unwrap();
    let action = replace.get("asset_logo").unwrap();
    assert_eq!(action.action, ActionKind::Replace);
    assert_eq!(action.auth, create);
    assert_eq!(action.delete_auth, None);
    let value = serde_json::to_value(action).unwrap();
    assert!(value.get("deleteAuth").is_none(), "{value}");

    // An update in place deletes nothing.
    let provider = FakeProvider::new();
    let update = plan(&desired, &state, &provider).unwrap();
    let action = update.get("asset_logo").unwrap();
    assert_eq!(action.action, ActionKind::Update);
    assert_eq!(action.delete_auth, None);
}

#[test]
fn removed_resources_are_deleted_last_and_dependents_first() {
    let provider = FakeProvider::new();
    let desired = [
        experience(),
        spec("badge_new", json!({}), &["experience_singleton"]),
    ];
    // Stored sorted by id, as the state file is: the dependency comes before its dependents.
    let state = [
        entry("asset_a", json!({"name": "a"}), json!({}), &[]),
        entry("assetAlias_a", json!({}), json!({}), &["asset_a"]),
        experience_state(),
        entry("place_x", json!({}), json!({}), &["experience_singleton"]),
        entry("placeFile_x", json!({}), json!({}), &["place_x"]),
    ];
    let plan = plan(&desired, &state, &provider).unwrap();

    assert_eq!(
        summary(&plan),
        vec![
            ("experience_singleton", ActionKind::Noop),
            ("badge_new", ActionKind::Create),
            ("placeFile_x", ActionKind::Delete),
            ("place_x", ActionKind::Delete),
            ("assetAlias_a", ActionKind::Delete),
            ("asset_a", ActionKind::Delete),
        ]
    );
    // A delete lists every input as removed.
    assert_eq!(
        plan.get("asset_a").unwrap().changes,
        vec![FieldChange {
            path: "name".to_owned(),
            before: Some(json!("a")),
            after: None,
        }]
    );
    assert!(!plan.is_empty());
    assert_eq!(
        plan.counts(),
        PlanCounts {
            create: 1,
            update: 0,
            replace: 0,
            delete: 4,
            noop: 1,
        }
    );
    assert_eq!(plan.count(ActionKind::Delete), 4);
}

#[test]
fn execution_order_follows_dependencies_then_the_order_given() {
    let provider = FakeProvider::new();
    let desired = [
        spec("d_1", json!({}), &["c_1"]),
        spec("b_1", json!({}), &[]),
        spec("c_1", json!({}), &["a_1"]),
        spec("e_1", json!({}), &[]),
        spec("a_1", json!({}), &[]),
    ];
    let plan = plan(&desired, &[], &provider).unwrap();
    let order: Vec<&str> = plan.actions.iter().map(|a| a.id.as_str()).collect();
    // b and e keep their places; a moves ahead of c, c ahead of d.
    assert_eq!(order, vec!["b_1", "e_1", "a_1", "c_1", "d_1"]);
}

#[test]
fn order_after_orders_without_propagating_change() {
    let provider = FakeProvider::new().replace_on_dependency("placeFile", "placeFile");
    let desired = [
        after(
            spec("placeFile_start", json!({"fileHash": "s"}), &[]),
            &["placeFile_lobby", "placeFile_arena"],
        ),
        spec("placeFile_lobby", json!({"fileHash": "l"}), &[]),
        spec("placeFile_arena", json!({"fileHash": "a"}), &[]),
    ];
    // The start place file is up to date; the others are new.
    let state = [entry(
        "placeFile_start",
        json!({"fileHash": "s"}),
        json!({"version": 3}),
        &[],
    )];
    let plan = plan(&desired, &state, &provider).unwrap();

    assert_eq!(
        summary(&plan),
        vec![
            ("placeFile_lobby", ActionKind::Create),
            ("placeFile_arena", ActionKind::Create),
            ("placeFile_start", ActionKind::Noop),
        ]
    );
    assert!(plan.get("placeFile_start").unwrap().because_of.is_empty());
}

#[test]
fn field_changes_use_dotted_paths_and_array_indexes() {
    let provider = FakeProvider::new();
    let desired = [spec(
        "experienceThumbnails_singleton",
        json!({
            "thumbnails": [
                {"filePath": "a.png", "fileHash": "1"},
                {"filePath": "b.png", "fileHash": "3", "altText": "new"},
                {"filePath": "c.png", "fileHash": "4"}
            ],
            "options": {"nested": {"flag": true}}
        }),
        &[],
    )];
    let state = [entry(
        "experienceThumbnails_singleton",
        json!({
            "thumbnails": [
                {"filePath": "a.png", "fileHash": "1"},
                {"filePath": "b.png", "fileHash": "2"}
            ],
            "options": {"nested": {"flag": false, "gone": 1}}
        }),
        json!({}),
        &[],
    )];
    let plan = plan(&desired, &state, &provider).unwrap();

    let changes: Vec<(&str, Option<serde_json::Value>, Option<serde_json::Value>)> = plan.actions
        [0]
    .changes
    .iter()
    .map(|c| (c.path.as_str(), c.before.clone(), c.after.clone()))
    .collect();
    assert_eq!(
        changes,
        vec![
            ("options.nested.flag", Some(json!(false)), Some(json!(true))),
            ("options.nested.gone", Some(json!(1)), None),
            ("thumbnails[1].altText", None, Some(json!("new"))),
            ("thumbnails[1].fileHash", Some(json!("2")), Some(json!("3"))),
            ("thumbnails[2].fileHash", None, Some(json!("4"))),
            ("thumbnails[2].filePath", None, Some(json!("c.png"))),
        ]
    );
}

#[test]
fn duplicate_ids_are_rejected_by_name() {
    let provider = FakeProvider::new();
    let desired = [
        spec("asset_a", json!({}), &[]),
        spec("asset_b", json!({}), &[]),
        spec("asset_a", json!({}), &[]),
        spec("asset_b", json!({}), &[]),
        spec("asset_a", json!({}), &[]),
    ];
    let error = plan(&desired, &[], &provider).unwrap_err();
    match &error {
        EngineError::DuplicateIds { ids } => assert_eq!(ids, &["asset_a", "asset_b"]),
        other => panic!("unexpected {other:?}"),
    }
    assert!(error.to_string().contains("asset_a, asset_b"), "{error}");
}

#[test]
fn references_to_resources_that_do_not_exist_are_rejected_by_name() {
    let provider = FakeProvider::new();
    let desired = [
        spec("place_start", json!({}), &["experience_singleton"]),
        after(
            spec("placeFile_start", json!({}), &["place_start"]),
            &["placeFile_gone"],
        ),
    ];
    let error = plan(&desired, &[], &provider).unwrap_err();
    match &error {
        EngineError::MissingDependencies { missing } => {
            let found: Vec<(&str, &str, &str)> = missing
                .iter()
                .map(|m| (m.id.as_str(), m.relation, m.missing.as_str()))
                .collect();
            assert_eq!(
                found,
                vec![
                    ("place_start", "dependsOn", "experience_singleton"),
                    ("placeFile_start", "orderAfter", "placeFile_gone"),
                ]
            );
        }
        other => panic!("unexpected {other:?}"),
    }
    let text = error.to_string();
    assert!(
        text.contains("place_start (dependsOn experience_singleton)"),
        "{text}"
    );
    assert!(
        text.contains("placeFile_start (orderAfter placeFile_gone)"),
        "{text}"
    );
}

#[test]
fn a_dependency_that_exists_only_in_state_is_still_dangling() {
    let provider = FakeProvider::new();
    let desired = [pass("VIP")];
    let error = plan(&desired, &[experience_state()], &provider).unwrap_err();
    assert!(
        matches!(error, EngineError::MissingDependencies { .. }),
        "{error:?}"
    );
}

#[test]
fn cycles_are_rejected_by_name() {
    let provider = FakeProvider::new();
    let desired = [
        spec("free_1", json!({}), &[]),
        spec("a_1", json!({}), &["c_1"]),
        after(spec("b_1", json!({}), &[]), &["a_1"]),
        spec("c_1", json!({}), &["b_1"]),
        spec("tail_1", json!({}), &["a_1"]),
    ];
    let error = plan(&desired, &[], &provider).unwrap_err();
    match &error {
        // Each depends on (or is ordered after) the next; the tail is not part of the cycle.
        EngineError::Cycle { ids } => assert_eq!(ids, &["a_1", "c_1", "b_1", "a_1"]),
        other => panic!("unexpected {other:?}"),
    }
    assert!(
        error.to_string().contains("a_1 -> c_1 -> b_1 -> a_1"),
        "{error}"
    );

    let own_tail = [spec("a_1", json!({}), &["a_1"])];
    match plan(&own_tail, &[], &provider).unwrap_err() {
        EngineError::Cycle { ids } => assert_eq!(ids, &["a_1", "a_1"]),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn state_that_points_at_missing_dependencies_or_itself_still_plans() {
    let provider = FakeProvider::new();
    let desired = [experience(), pass("VIP")];
    let state = [
        // Its dependency was lost: the experience has to be created, and the pass follows.
        pass_state("VIP"),
        // Leftovers that are not desired any more, with a dangling reference and a cycle.
        entry("badge_orphan", json!({}), json!({}), &["badge_nowhere"]),
        entry("loop_a", json!({}), json!({}), &["loop_b"]),
        entry("loop_b", json!({}), json!({}), &["loop_a", "loop_b"]),
    ];
    let plan = plan(&desired, &state, &provider).unwrap();
    assert_eq!(
        summary(&plan),
        vec![
            ("experience_singleton", ActionKind::Create),
            ("gamePass_vip", ActionKind::Update),
            ("loop_b", ActionKind::Delete),
            ("loop_a", ActionKind::Delete),
            ("badge_orphan", ActionKind::Delete),
        ]
    );
    assert_eq!(
        plan.get("gamePass_vip").unwrap().because_of,
        vec!["experience_singleton"]
    );
}

#[test]
fn a_changed_kind_under_the_same_id_is_a_replace() {
    let provider = FakeProvider::new();
    let desired = [spec("thing_x", json!({"a": 1}), &[])];
    let mut old = entry("thing_x", json!({"a": 1}), json!({}), &[]);
    old.kind = "otherThing".to_owned();
    let plan = plan(&desired, &[old], &provider).unwrap();
    assert_eq!(summary(&plan), vec![("thing_x", ActionKind::Replace)]);
}

#[test]
fn the_plan_serializes_with_camel_case_keys() {
    let provider = FakeProvider::new().replace_when_changed("experience", "groupId");
    let desired = [
        spec(
            "experience_singleton",
            json!({"groupId": 7, "extra": true}),
            &[],
        ),
        pass("VIP"),
    ];
    let plan = plan(
        &desired,
        &[experience_state(), pass_state("VIP")],
        &provider,
    )
    .unwrap();
    // Variant fields are camelCase like every other key of the plan.
    let auth = |scope: &str| json!({"apiKey": {"scopes": [scope], "cookieFallback": false}});

    let value = serde_json::to_value(&plan).unwrap();
    assert_eq!(
        value,
        json!({
            "actions": [
                {
                    "id": "experience_singleton",
                    "kind": "experience",
                    "action": "replace",
                    // `before: null` is a real null; an added field has no `before` at all.
                    "changes": [
                        {"path": "extra", "after": true},
                        {"path": "groupId", "before": null, "after": 7}
                    ],
                    "becauseOf": [],
                    "auth": auth("experience:write"),
                    "deleteAuth": auth("experience:delete")
                },
                {
                    "id": "gamePass_vip",
                    "kind": "gamePass",
                    "action": "update",
                    "changes": [],
                    "becauseOf": ["experience_singleton"],
                    // Not a replace: there is no `deleteAuth` key at all.
                    "auth": auth("gamePass:write")
                }
            ]
        })
    );
    // YAML works too, and the plan reads back exactly.
    let yaml = serde_yaml::to_string(&plan).unwrap();
    assert!(yaml.contains("becauseOf:"), "{yaml}");
    assert!(yaml.contains("action: replace"), "{yaml}");
    assert_eq!(serde_json::from_value::<Plan>(value).unwrap(), plan);
    assert_eq!(serde_yaml::from_str::<Plan>(&yaml).unwrap(), plan);
}

/// The pass as an apply left it when the experience's outputs were `universe`.
fn pass_applied_under(universe: Value) -> ResourceState {
    recorded_against(pass_state("VIP"), &[("experience_singleton", universe)])
}

#[test]
fn a_matching_dependency_record_is_a_noop() {
    let provider = FakeProvider::new().replace_on_dependency("gamePass", "experience");
    let desired = [experience(), pass("VIP")];
    let state = [
        experience_state(),
        pass_applied_under(json!({"universeId": 1})),
    ];

    let plan = plan(&desired, &state, &provider).unwrap();

    assert!(plan.is_empty());
    assert!(plan.get("gamePass_vip").unwrap().because_of.is_empty());
}

#[test]
fn a_stale_dependency_record_updates_the_resource() {
    let provider = FakeProvider::new();
    let desired = [experience(), pass("VIP")];
    // The pass was last applied when the experience still had other outputs.
    let state = [
        experience_state(),
        pass_applied_under(json!({"universeId": 99})),
    ];

    let plan = plan(&desired, &state, &provider).unwrap();

    assert_eq!(
        summary(&plan),
        vec![
            ("experience_singleton", ActionKind::Noop),
            ("gamePass_vip", ActionKind::Update),
        ]
    );
    let pass_action = plan.get("gamePass_vip").unwrap();
    assert!(pass_action.changes.is_empty());
    assert_eq!(pass_action.because_of, vec!["experience_singleton"]);
    assert_eq!(
        pass_action.auth,
        AuthRequirement::ApiKey {
            scopes: vec!["gamePass:write".to_owned()],
            cookie_fallback: false,
        }
    );
}

#[test]
fn a_stale_dependency_record_replaces_when_the_provider_says_so() {
    let provider = FakeProvider::new().replace_on_dependency("gamePass", "experience");
    let state = [
        experience_state(),
        pass_applied_under(json!({"universeId": 99})),
    ];

    // With equal inputs ...
    let plan_equal = plan(&[experience(), pass("VIP")], &state, &provider).unwrap();
    let action = plan_equal.get("gamePass_vip").unwrap();
    assert_eq!(action.action, ActionKind::Replace);
    assert_eq!(action.because_of, vec!["experience_singleton"]);

    // ... and with changed ones, which do not make the parent any less different.
    let plan_changed = plan(&[experience(), pass("VIP+")], &state, &provider).unwrap();
    let action = plan_changed.get("gamePass_vip").unwrap();
    assert_eq!(action.action, ActionKind::Replace);
    assert_eq!(action.because_of, vec!["experience_singleton"]);
    assert_eq!(action.changes.len(), 1);
}

#[test]
fn an_entry_without_a_dependency_record_is_assumed_current() {
    let provider = FakeProvider::new().replace_on_dependency("gamePass", "experience");
    let desired = [experience(), pass("VIP")];
    // Whatever the experience's outputs are: nothing says what the pass was applied against.
    let mut moved = experience_state();
    moved.outputs = json!({"universeId": 99});

    let plan = plan(&desired, &[moved, pass_state("VIP")], &provider).unwrap();

    assert!(plan.is_empty());
    // Missing information is not even a question for the provider.
    assert!(provider.dependency_questions().is_empty());
}

fn question(
    kind: &str,
    dependency_kind: &str,
    prev: Option<Value>,
    next: Option<Value>,
) -> DependencyQuestion {
    DependencyQuestion {
        kind: kind.to_owned(),
        dependency_kind: dependency_kind.to_owned(),
        prev,
        next,
    }
}

#[test]
fn a_dependency_whose_outputs_changed_but_not_its_identity_updates_and_never_replaces() {
    // What `refresh` leaves behind when Roblox reports another start place for the same
    // universe: the experience entry has new outputs, the pass still records the old ones.
    let desired = [experience(), pass("VIP")];
    let before = json!({"universeId": 1, "startPlaceId": 2});
    let after = json!({"universeId": 1, "startPlaceId": 3});
    let mut refreshed = experience_state();
    refreshed.outputs = after.clone();
    let state = [refreshed, pass_applied_under(before.clone())];

    // A provider that looks at the identity of the parent, as the real one does.
    let provider = FakeProvider::new().replace_when_dependency_output_differs(
        "gamePass",
        "experience",
        "universeId",
    );
    let planned = plan(&desired, &state, &provider).unwrap();
    assert_eq!(
        summary(&planned),
        vec![
            ("experience_singleton", ActionKind::Noop),
            ("gamePass_vip", ActionKind::Update),
        ]
    );
    assert_eq!(
        planned.get("gamePass_vip").unwrap().because_of,
        vec!["experience_singleton"]
    );
    // It was shown both sets of outputs to decide from.
    assert_eq!(
        provider.dependency_questions(),
        vec![question(
            "gamePass",
            "experience",
            Some(before),
            Some(after)
        )]
    );

    // The same state under a provider for which this very difference means "another parent".
    let provider = FakeProvider::new().replace_when_dependency_output_differs(
        "gamePass",
        "experience",
        "startPlaceId",
    );
    let planned = plan(&desired, &state, &provider).unwrap();
    assert_eq!(
        planned.get("gamePass_vip").unwrap().action,
        ActionKind::Replace
    );
}

#[test]
fn only_the_dependency_that_changed_is_asked_about_and_named() {
    let alias = spec(
        "assetAlias_logo",
        json!({"name": "Images/logo"}),
        &["experience_singleton", "asset_logo"],
    );
    let desired = [experience(), spec("asset_logo", json!({}), &[]), alias];
    let alias_state = recorded_against(
        entry(
            "assetAlias_logo",
            json!({"name": "Images/logo"}),
            json!({}),
            &["experience_singleton", "asset_logo"],
        ),
        &[
            ("experience_singleton", json!({"universeId": 1})),
            ("asset_logo", json!({"assetId": 111})),
        ],
    );
    // The asset moved on (an earlier run replaced it and the alias then failed); the
    // experience, a change of which would replace the alias, is what it always was.
    let state = [
        experience_state(),
        entry("asset_logo", json!({}), json!({"assetId": 222}), &[]),
        alias_state,
    ];
    let provider = FakeProvider::new().replace_on_dependency("assetAlias", "experience");

    let planned = plan(&desired, &state, &provider).unwrap();

    let action = planned.get("assetAlias_logo").unwrap();
    assert_eq!(action.action, ActionKind::Update);
    assert_eq!(action.because_of, vec!["asset_logo"]);
    assert_eq!(
        provider.dependency_questions(),
        vec![question(
            "assetAlias",
            "asset",
            Some(json!({"assetId": 111})),
            Some(json!({"assetId": 222}))
        )]
    );
}

#[test]
fn a_dependency_without_a_record_is_current_even_when_another_one_is_recorded() {
    let alias = spec(
        "assetAlias_logo",
        json!({}),
        &["experience_singleton", "asset_logo"],
    );
    let desired = [experience(), spec("asset_logo", json!({}), &[]), alias];
    let mut moved = experience_state();
    moved.outputs = json!({"universeId": 99});
    let state = [
        moved,
        entry("asset_logo", json!({}), json!({"assetId": 1}), &[]),
        // Records the asset only.
        recorded_against(
            entry(
                "assetAlias_logo",
                json!({}),
                json!({}),
                &["experience_singleton", "asset_logo"],
            ),
            &[("asset_logo", json!({"assetId": 1}))],
        ),
    ];
    let provider = FakeProvider::new().replace_on_dependency("assetAlias", "experience");

    let planned = plan(&desired, &state, &provider).unwrap();

    assert!(planned.is_empty());
    assert!(provider.dependency_questions().is_empty());
}

#[test]
fn a_dependency_about_to_be_recreated_is_asked_about_with_unknown_new_outputs() {
    let provider = FakeProvider::new()
        .replace_when_changed("experience", "groupId")
        .replace_on_dependency("gamePass", "experience");
    let desired = [
        spec("experience_singleton", json!({"groupId": 7}), &[]),
        pass("VIP"),
    ];

    // With a record: that is what the pass was applied against.
    let state = [
        experience_state(),
        pass_applied_under(json!({"universeId": 1, "startPlaceId": 2})),
    ];
    let planned = plan(&desired, &state, &provider).unwrap();
    assert_eq!(
        planned.get("gamePass_vip").unwrap().action,
        ActionKind::Replace
    );
    assert_eq!(
        provider.dependency_questions(),
        vec![question(
            "gamePass",
            "experience",
            Some(json!({"universeId": 1, "startPlaceId": 2})),
            None
        )]
    );

    // Without one: the outputs the dependency has in the state.
    let provider = FakeProvider::new()
        .replace_when_changed("experience", "groupId")
        .replace_on_dependency("gamePass", "experience");
    let state = [experience_state(), pass_state("VIP")];
    plan(&desired, &state, &provider).unwrap();
    assert_eq!(
        provider.dependency_questions(),
        vec![question(
            "gamePass",
            "experience",
            Some(experience_state().outputs),
            None
        )]
    );

    // Neither: the dependency is not in the state at all, and is created.
    let provider = FakeProvider::new().replace_on_dependency("gamePass", "experience");
    plan(
        &[experience(), pass("VIP")],
        &[pass_state("VIP")],
        &provider,
    )
    .unwrap();
    assert_eq!(
        provider.dependency_questions(),
        vec![question("gamePass", "experience", None, None)]
    );

    // A provider that cannot tell from unknown outputs answers "update", and the plan follows.
    let provider = FakeProvider::new()
        .replace_when_changed("experience", "groupId")
        .replace_when_dependency_output_differs("gamePass", "experience", "universeId");
    let state = [experience_state(), pass_state("VIP")];
    let planned = plan(&desired, &state, &provider).unwrap();
    let action = planned.get("gamePass_vip").unwrap();
    assert_eq!(action.action, ActionKind::Update);
    assert_eq!(action.because_of, vec!["experience_singleton"]);
}

#[test]
fn the_record_is_compared_with_the_state_outputs_whatever_their_spelling() {
    let provider = FakeProvider::new();
    let desired = [experience(), pass("VIP")];
    let recorded = pass_applied_under(json!({"universeId": 1, "startPlaceId": 2}));
    let mut reordered = experience_state();
    reordered.outputs = serde_json::from_str(r#"{"startPlaceId":2.0,"universeId":1.0}"#).unwrap();

    assert!(plan(&desired, &[reordered, recorded.clone()], &provider)
        .unwrap()
        .is_empty());

    let mut different = experience_state();
    different.outputs = json!({"universeId": 1, "startPlaceId": 3});
    let plan = plan(&desired, &[different, recorded], &provider).unwrap();
    assert_eq!(plan.get("gamePass_vip").unwrap().action, ActionKind::Update);
}

#[test]
fn order_after_relations_never_make_a_record_stale() {
    let provider = FakeProvider::new().replace_on_dependency("placeFile", "placeFile");
    let lobby = spec("placeFile_lobby", json!({"fileHash": "l"}), &[]);
    let start = after(
        spec(
            "placeFile_start",
            json!({"fileHash": "s"}),
            &["place_start"],
        ),
        &["placeFile_lobby"],
    );
    let place = spec("place_start", json!({}), &[]);
    let state = [
        // Its outputs are not what they were when the start file was applied; no matter.
        entry(
            "placeFile_lobby",
            json!({"fileHash": "l"}),
            json!({"version": 8}),
            &[],
        ),
        entry("place_start", json!({}), json!({"placeId": 4}), &[]),
        recorded_against(
            entry(
                "placeFile_start",
                json!({"fileHash": "s"}),
                json!({"version": 9}),
                &["place_start"],
            ),
            &[("place_start", json!({"placeId": 4}))],
        ),
    ];

    let plan = plan(&[start, lobby, place], &state, &provider).unwrap();

    assert!(plan.is_empty());
}
