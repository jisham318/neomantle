//! `import` and `refresh` (docs/DESIGN.md section 7.3).

mod common;

use std::collections::BTreeMap;

use common::{dep_ids, entry, recorded_against, spec, FakeProvider, Op, StopAfter};
use neomantle_core::{DependencyOutput, ImportHints, ResourceState};
use neomantle_engine::{
    apply, import, refresh, ActionKind, EngineError, NoopObserver, Operation, RecordingObserver,
    ReportCounts, ResourceResult,
};
use pretty_assertions::assert_eq;
use serde_json::json;

fn hints() -> ImportHints {
    ImportHints {
        experience_id: 111,
        place_ids: BTreeMap::from([("lobby".to_owned(), 222)]),
        assume_files_current: true,
    }
}

#[tokio::test]
async fn import_builds_state_from_what_exists_and_skips_under_missing_parents() {
    let desired = [
        // Listed before its dependency on purpose.
        spec(
            "placeFile_start",
            json!({"fileHash": "local"}),
            &["place_start"],
        ),
        spec("experience_singleton", json!({"groupId": 5}), &[]),
        spec(
            "place_start",
            json!({"isStart": true}),
            &["experience_singleton"],
        ),
        spec(
            "gamePass_vip",
            json!({"name": "VIP", "price": 10}),
            &["experience_singleton"],
        ),
        spec(
            "badge_welcome",
            json!({"name": "Welcome"}),
            &["experience_singleton"],
        ),
        spec(
            "place_lobby",
            json!({"isStart": false}),
            &["experience_singleton"],
        ),
        spec(
            "placeFile_lobby",
            json!({"fileHash": "x"}),
            &["place_lobby"],
        ),
        spec(
            "placeSettings_lobby",
            json!({"name": "Lobby"}),
            &["placeFile_lobby"],
        ),
    ];
    let provider = FakeProvider::new()
        .remote(
            "experience_singleton",
            json!({"groupId": null}),
            json!({"universeId": 111, "startPlaceId": 1}),
        )
        .remote(
            "place_start",
            json!({"isStart": true}),
            json!({"placeId": 1}),
        )
        .remote(
            "placeFile_start",
            json!({"fileHash": null}),
            json!({"version": 12}),
        )
        .remote(
            "gamePass_vip",
            json!({"name": "VIP", "price": 25}),
            json!({"gamePassId": 9}),
        )
        // Would be found, if its parent had been.
        .remote("placeFile_lobby", json!({}), json!({"version": 1}));
    let mut observer = RecordingObserver::new();

    let state = import(&desired, &provider, &hints(), &mut observer)
        .await
        .unwrap();

    // Found resources carry the inputs the remote side reports and the desired dependency list.
    assert_eq!(
        state,
        vec![
            entry(
                "experience_singleton",
                json!({"groupId": null}),
                json!({"universeId": 111, "startPlaceId": 1}),
                &[]
            ),
            entry(
                "place_start",
                json!({"isStart": true}),
                json!({"placeId": 1}),
                &["experience_singleton"]
            ),
            entry(
                "placeFile_start",
                json!({"fileHash": null}),
                json!({"version": 12}),
                &["place_start"]
            ),
            entry(
                "gamePass_vip",
                json!({"name": "VIP", "price": 25}),
                json!({"gamePassId": 9}),
                &["experience_singleton"]
            ),
        ]
    );

    // Nothing under the lobby place (not found) was looked up, however deep.
    assert_eq!(
        provider.log(),
        vec![
            "discover experience_singleton",
            "discover place_start",
            "discover placeFile_start",
            "discover gamePass_vip",
            "discover badge_welcome",
            "discover place_lobby",
        ]
    );
    // Lookups get the spec, the outputs of the dependencies found so far, and the hints.
    let place = provider.call(Op::Discover, "place_start");
    assert_eq!(place.inputs, Some(json!({"isStart": true})));
    assert_eq!(
        place.deps.get("experience_singleton"),
        Some(&DependencyOutput {
            kind: "experience".to_owned(),
            outputs: json!({"universeId": 111, "startPlaceId": 1}),
        })
    );
    assert_eq!(
        dep_ids(&provider.call(Op::Discover, "placeFile_start")),
        vec!["place_start"]
    );
    assert_eq!(provider.hints().len(), 6);
    assert!(provider.hints().iter().all(|h| *h == hints()));

    let skipped = |dep: &str| ResourceResult::Skipped(format!("dependency not found: {dep}"));
    assert_eq!(
        observer.finished(),
        vec![
            ("experience_singleton", &ResourceResult::Imported),
            ("place_start", &ResourceResult::Imported),
            ("placeFile_start", &ResourceResult::Imported),
            ("gamePass_vip", &ResourceResult::Imported),
            ("badge_welcome", &ResourceResult::NotFound),
            ("place_lobby", &ResourceResult::NotFound),
            ("placeFile_lobby", &skipped("place_lobby")),
            ("placeSettings_lobby", &skipped("placeFile_lobby")),
        ]
    );
    assert_eq!(observer.started().len(), 6);
    assert!(observer
        .started()
        .iter()
        .all(|(_, operation)| *operation == Operation::Import));
    // A partial import is never offered for saving.
    assert!(observer.checkpoints().is_empty());
}

#[tokio::test]
async fn import_stops_when_a_lookup_fails() {
    let desired = [
        spec("experience_singleton", json!({}), &[]),
        spec("gamePass_vip", json!({}), &["experience_singleton"]),
        spec("badge_welcome", json!({}), &["experience_singleton"]),
    ];
    let provider = FakeProvider::new()
        .remote("experience_singleton", json!({}), json!({"universeId": 1}))
        .fail(Op::Discover, "gamePass_vip", "HTTP 403");
    let mut observer = RecordingObserver::new();

    let error = import(&desired, &provider, &hints(), &mut observer)
        .await
        .unwrap_err();

    match &error {
        EngineError::Import { id, message, .. } => {
            assert_eq!(id, "gamePass_vip");
            assert_eq!(message, "HTTP 403: root cause");
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(
        error.to_string(),
        "could not look up gamePass_vip: HTTP 403: root cause"
    );
    assert_eq!(
        provider.log(),
        vec!["discover experience_singleton", "discover gamePass_vip"]
    );
    assert_eq!(
        observer.finished().last(),
        Some(&(
            "gamePass_vip",
            &ResourceResult::Failed("HTTP 403: root cause".to_owned())
        ))
    );
}

#[tokio::test]
async fn import_validates_the_graph_first() {
    let provider = FakeProvider::new();
    let desired = [spec("place_start", json!({}), &["experience_singleton"])];
    let error = import(&desired, &provider, &hints(), &mut NoopObserver)
        .await
        .unwrap_err();
    assert!(
        matches!(error, EngineError::MissingDependencies { .. }),
        "{error:?}"
    );
    assert!(provider.calls().is_empty());
}

fn deployed() -> Vec<ResourceState> {
    vec![
        entry(
            "badge_a",
            json!({"name": "A"}),
            json!({"badgeId": 1}),
            &["experience_singleton"],
        ),
        entry(
            "config_singleton",
            json!({"entries": {}}),
            json!({"configVersion": 3}),
            &["experience_singleton"],
        ),
        entry(
            "experience_singleton",
            json!({"groupId": null}),
            json!({"universeId": 2}),
            &[],
        ),
        entry(
            "placeFile_start",
            json!({"fileHash": "h"}),
            json!({"version": 3}),
            &["place_start"],
        ),
        entry(
            "place_start",
            json!({"isStart": true}),
            json!({"placeId": 4}),
            &["experience_singleton"],
        ),
    ]
}

#[tokio::test]
async fn refresh_replaces_what_can_be_read_and_keeps_everything_else() {
    let provider = FakeProvider::new()
        // Read back exactly as saved (with the keys in another order).
        .remote(
            "experience_singleton",
            serde_json::from_str(r#"{"groupId":null}"#).unwrap(),
            json!({"universeId": 2}),
        )
        // Drifted: renamed in the dashboard.
        .remote("badge_a", json!({"name": "Renamed"}), json!({"badgeId": 1}))
        // Drifted: a new version was published by hand.
        .remote(
            "placeFile_start",
            json!({"fileHash": null}),
            json!({"version": 5}),
        )
        // `place_start` cannot be read back (no remote entry: `None`).
        .fail(Op::Read, "config_singleton", "HTTP 500");
    let mut state = deployed();
    let mut observer = RecordingObserver::new();

    let report = refresh(&mut state, &provider, &mut observer).await;

    assert!(!report.succeeded());
    assert_eq!(report.results.len(), 5);
    let result = |id: &str| report.get(id).unwrap().result.clone();
    assert_eq!(result("experience_singleton"), ResourceResult::Unchanged);
    assert_eq!(result("badge_a"), ResourceResult::Updated);
    assert_eq!(result("placeFile_start"), ResourceResult::Updated);
    assert_eq!(result("place_start"), ResourceResult::Unchanged);
    assert_eq!(
        result("config_singleton"),
        ResourceResult::Failed("HTTP 500: root cause".to_owned())
    );
    assert!(report
        .results
        .iter()
        .all(|r| r.operation == Operation::Refresh));
    assert_eq!(
        report.counts(),
        ReportCounts {
            updated: 2,
            unchanged: 2,
            failed: 1,
            ..ReportCounts::default()
        }
    );
    assert_eq!(report.changed_ids().len(), 2);

    let mut expected = deployed();
    expected[0].inputs = json!({"name": "Renamed"});
    expected[3].inputs = json!({"fileHash": null});
    expected[3].outputs = json!({"version": 5});
    assert_eq!(state, expected);

    // Every entry is read once, dependencies first, with its dependencies' outputs.
    let log = provider.log();
    assert_eq!(log.len(), 5);
    let position = |id: &str| log.iter().position(|l| l == &format!("read {id}")).unwrap();
    assert!(position("experience_singleton") < position("place_start"));
    assert!(position("place_start") < position("placeFile_start"));
    let file = provider.call(Op::Read, "placeFile_start");
    assert_eq!(file.prev, Some(deployed()[3].clone()));
    assert_eq!(
        file.deps.get("place_start"),
        Some(&DependencyOutput {
            kind: "place".to_owned(),
            outputs: json!({"placeId": 4}),
        })
    );

    // One checkpoint per entry that changed, the last one being the final state.
    assert_eq!(observer.checkpoints().len(), 2);
    assert_eq!(observer.last_checkpoint(), Some(&state[..]));
}

#[tokio::test]
async fn refresh_reads_dependents_with_the_refreshed_outputs_of_their_dependencies() {
    let provider = FakeProvider::new().remote(
        "place_start",
        json!({"isStart": true}),
        json!({"placeId": 44}),
    );
    let mut state = deployed();
    refresh(&mut state, &provider, &mut NoopObserver).await;
    assert_eq!(
        provider
            .call(Op::Read, "placeFile_start")
            .deps
            .get("place_start"),
        Some(&DependencyOutput {
            kind: "place".to_owned(),
            outputs: json!({"placeId": 44}),
        })
    );
}

#[tokio::test]
async fn refresh_survives_malformed_state() {
    let previous = vec![
        entry("badge_orphan", json!({}), json!({}), &["experience_gone"]),
        entry("loop_a", json!({}), json!({}), &["loop_b"]),
        entry("loop_b", json!({}), json!({}), &["loop_a"]),
        entry("loop_b", json!({"second": true}), json!({}), &[]),
    ];
    let provider = FakeProvider::new();
    let mut state = previous.clone();

    let report = refresh(&mut state, &provider, &mut NoopObserver).await;

    assert!(report.succeeded());
    assert_eq!(state, previous);
    assert_eq!(report.counts().unchanged, 3);
    assert!(provider.call(Op::Read, "badge_orphan").deps.0.is_empty());
}

#[tokio::test]
async fn import_records_no_applied_dependencies() {
    let desired = [
        spec("experience_singleton", json!({}), &[]),
        spec("place_start", json!({}), &["experience_singleton"]),
    ];
    let provider = FakeProvider::new()
        .remote("experience_singleton", json!({}), json!({"universeId": 1}))
        .remote("place_start", json!({}), json!({"placeId": 2}));

    let state = import(&desired, &provider, &hints(), &mut NoopObserver)
        .await
        .unwrap();

    assert_eq!(state.len(), 2);
    assert_eq!(state[1].depends_on, vec!["experience_singleton"]);
    assert!(state.iter().all(|e| e.applied_dependencies.is_none()));
    // ... which a plan takes as "current": nothing to do after an import.
    let plan = neomantle_engine::plan(&desired, &state, &provider).unwrap();
    assert!(plan.is_empty());
}

#[tokio::test]
async fn refresh_keeps_the_record_of_what_each_entry_was_applied_against() {
    let universe = [("experience_singleton", json!({"universeId": 2}))];
    let place = [("place_start", json!({"placeId": 4}))];
    let mut previous = deployed();
    // badge_a, placeFile_start and place_start were all applied by the engine.
    previous[0] = recorded_against(previous[0].clone(), &universe);
    previous[3] = recorded_against(previous[3].clone(), &place);
    previous[4] = recorded_against(previous[4].clone(), &universe);
    let provider = FakeProvider::new()
        // Drifted: rewritten from what was read.
        .remote("badge_a", json!({"name": "Renamed"}), json!({"badgeId": 1}))
        // Read back exactly as saved: left alone.
        .remote(
            "place_start",
            previous[4].inputs.clone(),
            previous[4].outputs.clone(),
        );
    // `placeFile_start` cannot be read back: left alone.
    let mut state = previous.clone();

    let report = refresh(&mut state, &provider, &mut NoopObserver).await;

    assert!(report.succeeded());
    assert_eq!(report.changed_ids(), vec!["badge_a"]);
    // Reading a resource back does not apply it to anything: the rewritten entry still says
    // what it was applied against, and so do the others. An entry that had no record
    // (config_singleton) still has none.
    let mut expected = previous;
    expected[0].inputs = json!({"name": "Renamed"});
    assert!(expected[0].applied_dependencies.is_some());
    assert!(expected[1].applied_dependencies.is_none());
    assert!(expected[3].applied_dependencies.is_some());
    assert!(expected[4].applied_dependencies.is_some());
    assert_eq!(state, expected);
}

/// The reviewer's case, end to end: deploy, then `refresh` reads back another start place for
/// the same universe, then plan and deploy again.
#[tokio::test]
async fn a_refreshed_experience_updates_its_dependents_and_never_replaces_them_unasked() {
    let desired = [
        spec("experience_singleton", json!({}), &[]),
        spec(
            "gamePass_vip",
            json!({"name": "VIP"}),
            &["experience_singleton"],
        ),
        spec(
            "place_lobby",
            json!({"isStart": false}),
            &["experience_singleton"],
        ),
    ];
    let deployed_under = json!({"universeId": 1, "startPlaceId": 2});
    let read_back = json!({"universeId": 1, "startPlaceId": 3});
    // Dependents are replaced when the universe is another one, and only then.
    let provider = || {
        FakeProvider::new()
            .replace_when_dependency_output_differs("gamePass", "experience", "universeId")
            .replace_when_dependency_output_differs("place", "experience", "universeId")
    };

    let first = provider().output(Op::Create, "experience_singleton", deployed_under.clone());
    let mut state = Vec::new();
    assert!(apply(&desired, &mut state, &first, &mut NoopObserver)
        .await
        .succeeded());
    assert!(neomantle_engine::plan(&desired, &state, &first)
        .unwrap()
        .is_empty());

    // The other kinds cannot be read back.
    let reader = provider().remote("experience_singleton", json!({}), read_back.clone());
    let report = refresh(&mut state, &reader, &mut NoopObserver).await;
    assert!(report.succeeded());
    assert_eq!(report.changed_ids(), vec!["experience_singleton"]);

    let second = provider();
    let planned = neomantle_engine::plan(&desired, &state, &second).unwrap();
    assert_eq!(
        planned
            .actions
            .iter()
            .map(|a| (a.id.as_str(), a.action, a.because_of.clone()))
            .collect::<Vec<_>>(),
        vec![
            ("experience_singleton", ActionKind::Noop, vec![]),
            (
                "gamePass_vip",
                ActionKind::Update,
                vec!["experience_singleton".to_owned()]
            ),
            (
                "place_lobby",
                ActionKind::Update,
                vec!["experience_singleton".to_owned()]
            ),
        ]
    );
    for asked in second.dependency_questions() {
        assert_eq!(asked.dependency_kind, "experience");
        assert_eq!(asked.prev, Some(deployed_under.clone()));
        assert_eq!(asked.next, Some(read_back.clone()));
    }

    let report = apply(&desired, &mut state, &second, &mut NoopObserver).await;
    assert!(report.succeeded());
    // Nothing is retired and re-created.
    assert_eq!(
        second.log(),
        vec!["update gamePass_vip", "update place_lobby"]
    );
    assert!(neomantle_engine::plan(&desired, &state, &second)
        .unwrap()
        .is_empty());

    // Had the universe itself been another one, the provider would have said "replace".
    let reader = provider().remote(
        "experience_singleton",
        json!({}),
        json!({"universeId": 9, "startPlaceId": 3}),
    );
    refresh(&mut state, &reader, &mut NoopObserver).await;
    let planned = neomantle_engine::plan(&desired, &state, &provider()).unwrap();
    assert_eq!(planned.count(ActionKind::Replace), 2);
}

#[tokio::test]
async fn refresh_stops_between_resources_when_asked() {
    let previous = deployed();
    let provider = FakeProvider::new()
        .remote("experience_singleton", json!({}), json!({"universeId": 2}))
        .remote("badge_a", json!({"name": "Renamed"}), json!({"badgeId": 1}))
        .remote("place_start", json!({}), json!({"placeId": 5}));
    let mut state = previous.clone();
    let mut observer = StopAfter::finished(2);

    let report = refresh(&mut state, &provider, &mut observer).await;

    // Dependencies first: the experience, then the badge; then the stop.
    assert_eq!(
        provider.log(),
        vec!["read experience_singleton", "read badge_a"]
    );
    assert!(!report.succeeded());
    assert_eq!(report.error.as_deref(), Some("interrupted"));
    let skipped = ResourceResult::Skipped("interrupted".to_owned());
    assert_eq!(
        report
            .results
            .iter()
            .map(|r| (r.id.as_str(), r.operation, &r.result))
            .collect::<Vec<_>>(),
        vec![
            (
                "experience_singleton",
                Operation::Refresh,
                &ResourceResult::Updated
            ),
            ("badge_a", Operation::Refresh, &ResourceResult::Updated),
            ("config_singleton", Operation::Refresh, &skipped),
            ("place_start", Operation::Refresh, &skipped),
            ("placeFile_start", Operation::Refresh, &skipped),
        ]
    );
    // What was read before the stop is in the state and was checkpointed; the rest is as it
    // was.
    assert_eq!(observer.seen.checkpoints().len(), 2);
    assert_eq!(observer.seen.last_checkpoint(), Some(&state[..]));
    assert_eq!(state[0].inputs, json!({"name": "Renamed"}));
    assert_eq!(state[1], previous[1]);
    assert_eq!(state[3..], previous[3..]);
    // Once it has said stop, the observer is not asked again.
    assert_eq!(observer.asked, 3);
}
