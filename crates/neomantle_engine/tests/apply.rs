//! `apply` and `destroy` (docs/DESIGN.md section 7.2).

mod common;

use common::{
    after, applied, applied_against, created, dep_ids, entry, record_of, recorded_against, sorted,
    spec, DependencyQuestion, FakeProvider, Op, StopAfter,
};
use neomantle_core::{DeleteOutcome, DependencyOutput, ResourceSpec, ResourceState};
use neomantle_engine::{
    apply, destroy, plan, ActionKind, NoopObserver, Operation, RecordedEvent, RecordingObserver,
    ReportCounts, ResourceResult,
};
use pretty_assertions::assert_eq;
use serde_json::{json, Value};

fn experience() -> ResourceSpec {
    spec("experience_singleton", json!({"groupId": null}), &[])
}

fn place() -> ResourceSpec {
    spec(
        "place_start",
        json!({"isStart": true}),
        &["experience_singleton"],
    )
}

fn place_file(hash: &str) -> ResourceSpec {
    spec(
        "placeFile_start",
        json!({"fileHash": hash}),
        &["place_start"],
    )
}

fn results(report: &neomantle_engine::ApplyReport) -> Vec<(&str, &ResourceResult)> {
    report
        .results
        .iter()
        .map(|r| (r.id.as_str(), &r.result))
        .collect()
}

fn dependency(kind: &str, outputs: Value) -> DependencyOutput {
    DependencyOutput {
        kind: kind.to_owned(),
        outputs,
    }
}

const NOTHING: &[ResourceState] = &[];

fn failed(message: &str) -> ResourceResult {
    ResourceResult::Failed(message.to_owned())
}

fn skipped(reason: &str) -> ResourceResult {
    ResourceResult::Skipped(reason.to_owned())
}

#[tokio::test]
async fn a_first_apply_creates_everything_in_dependency_order() {
    let universe = json!({"universeId": 1, "startPlaceId": 2});
    let provider = FakeProvider::new().output(Op::Create, "experience_singleton", universe.clone());
    // Listed backwards on purpose.
    let desired = [place_file("h"), place(), experience()];
    let mut state = Vec::new();
    let mut observer = RecordingObserver::new();

    let report = apply(&desired, &mut state, &provider, &mut observer).await;

    assert!(report.succeeded());
    assert_eq!(
        provider.log(),
        vec![
            "create experience_singleton",
            "create place_start",
            "create placeFile_start",
        ]
    );
    // Each call sees the outputs of its hard dependencies, as produced in this run.
    assert!(provider
        .call(Op::Create, "experience_singleton")
        .deps
        .0
        .is_empty());
    let place_call = provider.call(Op::Create, "place_start");
    assert_eq!(dep_ids(&place_call), vec!["experience_singleton"]);
    assert_eq!(
        place_call.deps.get("experience_singleton"),
        Some(&dependency("experience", universe.clone()))
    );
    assert_eq!(place_call.inputs, Some(json!({"isStart": true})));
    let file_call = provider.call(Op::Create, "placeFile_start");
    assert_eq!(
        file_call.deps.0.into_iter().collect::<Vec<_>>(),
        vec![(
            "place_start".to_owned(),
            dependency("place", created("place_start", 1))
        )]
    );

    // Each entry records which dependency outputs it was applied against.
    let expected = vec![
        applied(&experience(), universe.clone()),
        applied_against(
            &place(),
            created("place_start", 1),
            &[("experience_singleton", universe)],
        ),
        applied_against(
            &place_file("h"),
            created("placeFile_start", 1),
            &[("place_start", created("place_start", 1))],
        ),
    ];
    assert_eq!(state, expected);

    // One checkpoint per success, each with the complete list so far.
    let checkpoints = observer.checkpoints();
    assert_eq!(checkpoints.len(), 3);
    assert_eq!(checkpoints[0], &expected[..1]);
    assert_eq!(checkpoints[1], &expected[..2]);
    assert_eq!(checkpoints[2], &expected[..]);

    assert_eq!(
        results(&report),
        vec![
            ("experience_singleton", &ResourceResult::Created),
            ("place_start", &ResourceResult::Created),
            ("placeFile_start", &ResourceResult::Created),
        ]
    );
    assert_eq!(
        report.counts(),
        ReportCounts {
            created: 3,
            ..ReportCounts::default()
        }
    );
    assert_eq!(
        report.changed_ids(),
        vec!["experience_singleton", "place_start", "placeFile_start"]
    );
    assert!(report.changed_kind("placeFile"));
    assert!(!report.changed_kind("badge"));

    // started -> checkpoint -> finished, for each resource.
    assert_eq!(
        observer.events[..3],
        [
            RecordedEvent::Started {
                id: "experience_singleton".to_owned(),
                kind: "experience".to_owned(),
                operation: Operation::Create,
            },
            RecordedEvent::Checkpoint(expected[..1].to_vec()),
            RecordedEvent::Finished {
                id: "experience_singleton".to_owned(),
                kind: "experience".to_owned(),
                operation: Operation::Create,
                result: ResourceResult::Created,
            },
        ]
    );
    assert_eq!(observer.events.len(), 9);
}

#[tokio::test]
async fn applying_again_does_nothing() {
    let provider = FakeProvider::new();
    let desired = [experience(), place(), place_file("h")];
    let mut state = Vec::new();
    apply(&desired, &mut state, &provider, &mut NoopObserver).await;
    let before = state.clone();

    let provider = FakeProvider::new();
    let mut observer = RecordingObserver::new();
    let report = apply(&desired, &mut state, &provider, &mut observer).await;

    assert!(report.succeeded());
    assert!(provider.calls().is_empty());
    assert_eq!(state, before);
    assert!(observer.checkpoints().is_empty());
    assert!(observer.started().is_empty());
    assert_eq!(
        observer.finished(),
        vec![
            ("experience_singleton", &ResourceResult::Unchanged),
            ("place_start", &ResourceResult::Unchanged),
            ("placeFile_start", &ResourceResult::Unchanged),
        ]
    );
    assert!(report
        .results
        .iter()
        .all(|r| r.operation == Operation::Noop));
    assert!(report.changed_ids().is_empty());
    assert_eq!(report.counts().unchanged, 3);
}

/// `a_1` has changed inputs; `b_1` depends on it and is itself unchanged.
fn pair() -> ([ResourceSpec; 2], Vec<ResourceState>) {
    let desired = [
        spec("a_1", json!({"name": "new"}), &[]),
        spec("b_1", json!({"x": 1}), &["a_1"]),
    ];
    let state = vec![
        entry("a_1", json!({"name": "old"}), json!({"v": 1}), &[]),
        entry("b_1", json!({"x": 1}), json!({"b": true}), &["a_1"]),
    ];
    (desired, state)
}

#[tokio::test]
async fn a_dependency_whose_outputs_change_updates_its_dependents() {
    let provider = FakeProvider::new().output(Op::Update, "a_1", json!({"v": 2}));
    let (desired, mut state) = pair();
    // Offline, nobody can know that the update of a_1 changes its outputs.
    let planned = plan(&desired, &state, &provider).unwrap();
    assert_eq!(planned.get("b_1").unwrap().action, ActionKind::Noop);

    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;

    assert_eq!(provider.log(), vec!["update a_1", "update b_1"]);
    assert_eq!(
        results(&report),
        vec![
            ("a_1", &ResourceResult::Updated),
            ("b_1", &ResourceResult::Updated),
        ]
    );
    let b = provider.call(Op::Update, "b_1");
    assert_eq!(b.deps.get("a_1"), Some(&dependency("a", json!({"v": 2}))));
    // Its entry had no record of what it was applied against. It was taken to be current
    // against the outputs a_1 had when the run started, and by now says so.
    assert_eq!(
        b.prev,
        Some(recorded_against(
            entry("b_1", json!({"x": 1}), json!({"b": true}), &["a_1"]),
            &[("a_1", json!({"v": 1}))]
        ))
    );
    assert_eq!(
        state,
        vec![
            entry("a_1", json!({"name": "new"}), json!({"v": 2}), &[]),
            recorded_against(
                entry("b_1", json!({"x": 1}), json!({"b": true}), &["a_1"]),
                &[("a_1", json!({"v": 2}))]
            ),
        ]
    );
}

#[tokio::test]
async fn a_dependency_whose_outputs_change_replaces_dependents_when_the_provider_says_so() {
    let provider = FakeProvider::new()
        .output(Op::Update, "a_1", json!({"v": 2}))
        .replace_on_dependency("b", "a");
    let (desired, mut state) = pair();

    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;

    assert_eq!(
        provider.log(),
        vec!["update a_1", "delete b_1", "create b_1"]
    );
    assert_eq!(report.get("b_1").unwrap().result, ResourceResult::Replaced);
    assert_eq!(report.get("b_1").unwrap().operation, Operation::Replace);
    // The old resource is deleted against what it was created under, the new one is created
    // under the new parent.
    assert_eq!(
        provider.call(Op::Delete, "b_1").deps.get("a_1"),
        Some(&dependency("a", json!({"v": 1})))
    );
    assert_eq!(
        provider.call(Op::Create, "b_1").deps.get("a_1"),
        Some(&dependency("a", json!({"v": 2})))
    );
    assert_eq!(state[1].outputs, created("b_1", 1));
}

#[tokio::test]
async fn a_dependency_whose_outputs_come_back_identical_changes_nothing_downstream() {
    // The update of a_1 returns its previous outputs (the fake's default).
    let provider = FakeProvider::new().replace_on_dependency("b", "a");
    let (desired, mut state) = pair();

    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;

    assert_eq!(provider.log(), vec!["update a_1"]);
    assert_eq!(
        results(&report),
        vec![
            ("a_1", &ResourceResult::Updated),
            ("b_1", &ResourceResult::Unchanged),
        ]
    );
    assert_eq!(report.changed_ids(), vec!["a_1"]);
}

#[tokio::test]
async fn a_planned_replace_of_a_dependency_that_yields_the_same_outputs_forces_nothing() {
    let provider = FakeProvider::new()
        .replace_when_changed("a", "name")
        .replace_on_dependency("b", "a")
        .output(Op::Create, "a_1", json!({"v": 1}));
    let (desired, mut state) = pair();
    // The plan has to assume the worst.
    let planned = plan(&desired, &state, &provider).unwrap();
    assert_eq!(planned.get("a_1").unwrap().action, ActionKind::Replace);
    assert_eq!(planned.get("b_1").unwrap().action, ActionKind::Replace);

    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;

    assert_eq!(provider.log(), vec!["delete a_1", "create a_1"]);
    assert_eq!(
        results(&report),
        vec![
            ("a_1", &ResourceResult::Replaced),
            ("b_1", &ResourceResult::Unchanged),
        ]
    );
}

fn asset(hash: &str) -> ResourceSpec {
    spec("asset_logo.png", json!({"fileHash": hash}), &[])
}

fn asset_state() -> ResourceState {
    entry(
        "asset_logo.png",
        json!({"fileHash": "old"}),
        json!({"assetId": 1}),
        &[],
    )
}

#[tokio::test]
async fn replace_deletes_then_creates() {
    let provider = FakeProvider::new().replace_when_changed("asset", "fileHash");
    let mut state = vec![asset_state()];
    let mut observer = RecordingObserver::new();

    let report = apply(&[asset("new")], &mut state, &provider, &mut observer).await;

    assert_eq!(
        provider.log(),
        vec!["delete asset_logo.png", "create asset_logo.png"]
    );
    assert_eq!(
        provider.call(Op::Delete, "asset_logo.png").prev,
        Some(asset_state())
    );
    assert_eq!(
        results(&report),
        vec![("asset_logo.png", &ResourceResult::Replaced)]
    );
    let replacement = applied(&asset("new"), created("asset_logo.png", 1));
    assert_eq!(state, vec![replacement.clone()]);
    // Saved once with the old resource gone, once with the new one in place.
    assert_eq!(observer.checkpoints(), vec![NOTHING, &[replacement][..]]);
    assert_eq!(
        observer.started(),
        vec![("asset_logo.png", Operation::Replace)]
    );
}

#[tokio::test]
async fn replace_still_creates_when_the_delete_fails() {
    let provider = FakeProvider::new()
        .replace_when_changed("asset", "fileHash")
        .fail(Op::Delete, "asset_logo.png", "cannot archive");
    let mut state = vec![asset_state()];
    let mut observer = RecordingObserver::new();

    let report = apply(&[asset("new")], &mut state, &provider, &mut observer).await;

    assert_eq!(
        provider.log(),
        vec!["delete asset_logo.png", "create asset_logo.png"]
    );
    assert!(report.succeeded());
    assert_eq!(
        results(&report),
        vec![("asset_logo.png", &ResourceResult::Replaced)]
    );
    assert_eq!(
        state,
        vec![applied(&asset("new"), created("asset_logo.png", 1))]
    );
    assert_eq!(observer.checkpoints().len(), 1);
}

#[tokio::test]
async fn replace_whose_create_fails_drops_the_entry_only_if_the_old_resource_is_really_gone() {
    // The old resource was retired: the entry would describe something that no longer works.
    let provider = FakeProvider::new()
        .replace_when_changed("asset", "fileHash")
        .delete_outcome(
            "asset_logo.png",
            DeleteOutcome::Retired("archived".to_owned()),
        )
        .fail(Op::Create, "asset_logo.png", "upload rejected");
    let mut state = vec![asset_state()];
    let mut observer = RecordingObserver::new();
    let report = apply(&[asset("new")], &mut state, &provider, &mut observer).await;

    assert!(!report.succeeded());
    assert_eq!(
        results(&report),
        vec![(
            "asset_logo.png",
            &failed(
                "the old resource was deleted, but creating its replacement failed: \
                 upload rejected: root cause"
            )
        )]
    );
    assert!(state.is_empty());
    assert_eq!(observer.last_checkpoint(), Some(NOTHING));

    // Nothing happened remotely: the entry still describes a live resource and must stay.
    let provider = FakeProvider::new()
        .replace_when_changed("asset", "fileHash")
        .delete_outcome(
            "asset_logo.png",
            DeleteOutcome::Forgotten("assets cannot be deleted".to_owned()),
        )
        .fail(Op::Create, "asset_logo.png", "upload rejected");
    let mut state = vec![asset_state()];
    let mut observer = RecordingObserver::new();
    let report = apply(&[asset("new")], &mut state, &provider, &mut observer).await;

    assert_eq!(
        results(&report),
        vec![("asset_logo.png", &failed("upload rejected: root cause"))]
    );
    assert_eq!(state, vec![asset_state()]);
    assert!(observer.checkpoints().is_empty());

    // Neither happened: a failed delete followed by a failed create keeps the entry as well.
    let provider = FakeProvider::new()
        .replace_when_changed("asset", "fileHash")
        .fail(Op::Delete, "asset_logo.png", "cannot archive")
        .fail(Op::Create, "asset_logo.png", "upload rejected");
    let mut state = vec![asset_state()];
    apply(&[asset("new")], &mut state, &provider, &mut NoopObserver).await;
    assert_eq!(state, vec![asset_state()]);
}

#[tokio::test]
async fn a_failure_skips_dependents_and_leaves_everything_else_alone() {
    let pass_old = entry(
        "gamePass_vip",
        json!({"name": "VIP"}),
        json!({"gamePassId": 5}),
        &["experience_singleton"],
    );
    let product_old = entry(
        "developerProduct_gems",
        json!({"price": 1}),
        json!({"productId": 6}),
        &["experience_singleton"],
    );
    let experience_state = applied(&experience(), json!({"universeId": 1}));
    let previous = vec![
        product_old.clone(),
        experience_state.clone(),
        pass_old.clone(),
    ];

    let product = spec(
        "developerProduct_gems",
        json!({"price": 2}),
        &["experience_singleton"],
    );
    let badge = spec(
        "badge_welcome",
        json!({"name": "Welcome"}),
        &["experience_singleton"],
    );
    let desired = [
        experience(),
        spec(
            "place_arena",
            json!({"isStart": false}),
            &["experience_singleton"],
        ),
        spec(
            "placeFile_arena",
            json!({"fileHash": "h"}),
            &["place_arena"],
        ),
        // Ordered after the arena's file, without depending on it.
        after(
            spec("placeFile_start", json!({"fileHash": "s"}), &[]),
            &["placeFile_arena"],
        ),
        badge.clone(),
        spec(
            "gamePass_vip",
            json!({"name": "VIP+"}),
            &["experience_singleton"],
        ),
        product.clone(),
    ];
    let provider = FakeProvider::new()
        .fail(Op::Create, "place_arena", "a cookie is required")
        .fail(Op::Update, "gamePass_vip", "HTTP 500");
    let mut state = previous.clone();
    let mut observer = RecordingObserver::new();

    let report = apply(&desired, &mut state, &provider, &mut observer).await;

    assert!(!report.succeeded());
    assert_eq!(
        results(&report),
        vec![
            ("experience_singleton", &ResourceResult::Unchanged),
            ("place_arena", &failed("a cookie is required: root cause")),
            (
                "placeFile_arena",
                &skipped("dependency failed: place_arena")
            ),
            (
                "placeFile_start",
                &skipped("dependency failed: placeFile_arena")
            ),
            ("badge_welcome", &ResourceResult::Created),
            ("gamePass_vip", &failed("HTTP 500: root cause")),
            ("developerProduct_gems", &ResourceResult::Updated),
        ]
    );
    // Skipped resources are never attempted, and report what was intended for them.
    assert_eq!(
        provider.log(),
        vec![
            "create place_arena",
            "create badge_welcome",
            "update gamePass_vip",
            "update developerProduct_gems",
        ]
    );
    assert_eq!(
        report.get("placeFile_arena").unwrap().operation,
        Operation::Create
    );
    assert_eq!(
        report.counts(),
        ReportCounts {
            created: 1,
            updated: 1,
            unchanged: 1,
            failed: 2,
            skipped: 2,
            ..ReportCounts::default()
        }
    );
    assert_eq!(
        report.changed_ids(),
        vec!["badge_welcome", "developerProduct_gems"]
    );
    assert_eq!(
        report
            .failures()
            .map(|(r, error)| (r.id.as_str(), error))
            .collect::<Vec<_>>(),
        vec![
            ("place_arena", "a cookie is required: root cause"),
            ("gamePass_vip", "HTTP 500: root cause"),
        ]
    );

    // The state is exactly the previous state plus the successes: the failed update kept its
    // old entry (inputs and outputs), the failed create and the skipped resources have none.
    // The entries that had no record of the experience outputs they are current against have
    // one now, taken from the state the run started with.
    let universe = [("experience_singleton", json!({"universeId": 1}))];
    let new_badge = applied_against(&badge, created("badge_welcome", 1), &universe);
    let expected = sorted(vec![
        new_badge.clone(),
        applied_against(&product, json!({"productId": 6}), &universe),
        experience_state,
        recorded_against(pass_old, &universe),
    ]);
    assert_eq!(sorted(state.clone()), expected);
    // ... and that is also what the last checkpoint handed out for saving.
    assert_eq!(observer.checkpoints().len(), 2);
    assert_eq!(observer.last_checkpoint(), Some(&state[..]));
    // The first checkpoint was already complete: previous state plus the one success so far.
    assert_eq!(
        sorted(observer.checkpoints()[0].to_vec()),
        sorted(vec![
            new_badge,
            recorded_against(previous[0].clone(), &universe),
            previous[1].clone(),
            recorded_against(previous[2].clone(), &universe),
        ])
    );
}

#[tokio::test]
async fn order_after_orders_and_skips_but_never_propagates_change() {
    let lobby = spec("placeFile_lobby", json!({"fileHash": "new"}), &[]);
    let start = after(
        spec("placeFile_start", json!({"fileHash": "s"}), &[]),
        &["placeFile_lobby"],
    );
    let previous = vec![
        entry(
            "placeFile_lobby",
            json!({"fileHash": "old"}),
            json!({"version": 1}),
            &[],
        ),
        entry(
            "placeFile_start",
            json!({"fileHash": "s"}),
            json!({"version": 9}),
            &[],
        ),
    ];

    // The lobby's outputs change; the start place is ordered after it and stays untouched.
    let provider = FakeProvider::new()
        .output(Op::Update, "placeFile_lobby", json!({"version": 2}))
        .replace_on_dependency("placeFile", "placeFile");
    let mut state = previous.clone();
    let desired = [start.clone(), lobby.clone()];
    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;
    assert_eq!(provider.log(), vec!["update placeFile_lobby"]);
    assert_eq!(
        results(&report),
        vec![
            ("placeFile_lobby", &ResourceResult::Updated),
            ("placeFile_start", &ResourceResult::Unchanged),
        ]
    );

    // When both change, the start place goes last and does not get the lobby's outputs.
    let provider = FakeProvider::new();
    let mut state = previous.clone();
    let start_changed = after(
        spec("placeFile_start", json!({"fileHash": "s2"}), &[]),
        &["placeFile_lobby"],
    );
    apply(
        &[start_changed.clone(), lobby.clone()],
        &mut state,
        &provider,
        &mut NoopObserver,
    )
    .await;
    assert_eq!(
        provider.log(),
        vec!["update placeFile_lobby", "update placeFile_start"]
    );
    assert!(provider
        .call(Op::Update, "placeFile_start")
        .deps
        .0
        .is_empty());

    // When the lobby fails, the start place is not published.
    let provider = FakeProvider::new().fail(Op::Update, "placeFile_lobby", "too big");
    let mut state = previous.clone();
    let report = apply(
        &[start_changed, lobby],
        &mut state,
        &provider,
        &mut NoopObserver,
    )
    .await;
    assert_eq!(provider.log(), vec!["update placeFile_lobby"]);
    assert_eq!(
        report.get("placeFile_start").unwrap().result,
        skipped("dependency failed: placeFile_lobby")
    );
    assert_eq!(
        report.get("placeFile_start").unwrap().operation,
        Operation::Update
    );
    assert_eq!(state, previous);
}

#[tokio::test]
async fn removed_resources_are_deleted_last_dependents_first_with_their_old_dependencies() {
    let experience_state = applied(&experience(), json!({"universeId": 1}));
    let place_old = entry(
        "place_old",
        json!({"isStart": false}),
        json!({"placeId": 3}),
        &["experience_singleton"],
    );
    let file_old = entry(
        "placeFile_old",
        json!({"fileHash": "x"}),
        json!({"version": 4}),
        &["place_old"],
    );
    let badge = spec("badge_new", json!({}), &["experience_singleton"]);
    let provider = FakeProvider::new()
        .delete_outcome(
            "placeFile_old",
            DeleteOutcome::Forgotten("place versions cannot be removed".to_owned()),
        )
        .delete_outcome(
            "place_old",
            DeleteOutcome::Retired("removed from the universe".to_owned()),
        );
    let mut state = vec![
        experience_state.clone(),
        place_old.clone(),
        file_old.clone(),
    ];
    let mut observer = RecordingObserver::new();

    let report = apply(
        &[experience(), badge.clone()],
        &mut state,
        &provider,
        &mut observer,
    )
    .await;

    assert!(report.succeeded());
    assert_eq!(
        provider.log(),
        vec![
            "create badge_new",
            "delete placeFile_old",
            "delete place_old"
        ]
    );
    let file_call = provider.call(Op::Delete, "placeFile_old");
    assert_eq!(file_call.prev, Some(file_old.clone()));
    assert_eq!(
        file_call.deps.get("place_old"),
        Some(&dependency("place", json!({"placeId": 3})))
    );
    assert_eq!(
        provider
            .call(Op::Delete, "place_old")
            .deps
            .get("experience_singleton"),
        Some(&dependency("experience", json!({"universeId": 1})))
    );

    let forgotten = ResourceResult::Deleted(DeleteOutcome::Forgotten(
        "place versions cannot be removed".to_owned(),
    ));
    let retired = ResourceResult::Deleted(DeleteOutcome::Retired(
        "removed from the universe".to_owned(),
    ));
    assert_eq!(
        results(&report),
        vec![
            ("experience_singleton", &ResourceResult::Unchanged),
            ("badge_new", &ResourceResult::Created),
            ("placeFile_old", &forgotten),
            ("place_old", &retired),
        ]
    );
    // The outcome text reaches the observer, and reads well.
    assert_eq!(observer.finished()[2], ("placeFile_old", &forgotten));
    assert_eq!(
        forgotten.to_string(),
        "forgotten: place versions cannot be removed"
    );
    assert_eq!(retired.to_string(), "retired: removed from the universe");
    assert_eq!(report.counts().deleted, 2);
    assert_eq!(
        report.changed_ids(),
        vec!["badge_new", "placeFile_old", "place_old"]
    );

    // Every delete is checkpointed with the entry gone.
    let new_badge = applied_against(
        &badge,
        created("badge_new", 1),
        &[("experience_singleton", json!({"universeId": 1}))],
    );
    assert_eq!(state, vec![experience_state.clone(), new_badge.clone()]);
    assert_eq!(
        observer.checkpoints(),
        vec![
            &[
                experience_state.clone(),
                place_old.clone(),
                file_old,
                new_badge.clone()
            ][..],
            &[experience_state.clone(), place_old, new_badge.clone()][..],
            &[experience_state, new_badge][..],
        ]
    );
}

#[tokio::test]
async fn a_failed_delete_keeps_its_entry_and_blocks_what_it_depends_on() {
    let previous = vec![
        entry("asset_gone", json!({}), json!({"assetId": 9}), &[]),
        entry(
            "place_old",
            json!({}),
            json!({"placeId": 3}),
            &["universe_x"],
        ),
        entry(
            "placeFile_old",
            json!({}),
            json!({"version": 4}),
            &["place_old"],
        ),
        entry("universe_x", json!({}), json!({"universeId": 1}), &[]),
    ];
    let provider = FakeProvider::new().fail(Op::Delete, "placeFile_old", "HTTP 503");
    let mut state = previous.clone();
    let mut observer = RecordingObserver::new();

    let report = apply(&[], &mut state, &provider, &mut observer).await;

    assert!(!report.succeeded());
    assert_eq!(
        provider.log(),
        vec!["delete placeFile_old", "delete asset_gone"]
    );
    assert_eq!(
        results(&report),
        vec![
            ("placeFile_old", &failed("HTTP 503: root cause")),
            (
                "place_old",
                &skipped("a resource that depends on it failed: placeFile_old")
            ),
            (
                "universe_x",
                &skipped("a resource that depends on it failed: place_old")
            ),
            (
                "asset_gone",
                &ResourceResult::Deleted(DeleteOutcome::Deleted)
            ),
        ]
    );
    assert_eq!(state, previous[1..].to_vec());
    assert_eq!(observer.checkpoints(), vec![&previous[1..]]);
}

#[tokio::test]
async fn nothing_is_deleted_while_a_failed_resource_still_depends_on_it() {
    let previous = vec![
        entry("image_a", json!({}), json!({"assetId": 1}), &[]),
        entry("image_b", json!({}), json!({"assetId": 2}), &[]),
        entry(
            "thumbnails_singleton",
            json!({"order": ["a", "b"]}),
            json!({}),
            &["image_a", "image_b"],
        ),
    ];
    let thumbnails = spec(
        "thumbnails_singleton",
        json!({"order": ["a"]}),
        &["image_a"],
    );
    let desired = [spec("image_a", json!({}), &[]), thumbnails.clone()];

    // The update that would stop using image_b fails, so image_b must stay.
    let provider = FakeProvider::new().fail(Op::Update, "thumbnails_singleton", "HTTP 500");
    let mut state = previous.clone();
    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;
    assert_eq!(provider.log(), vec!["update thumbnails_singleton"]);
    assert_eq!(
        report.get("image_b").unwrap().result,
        skipped("a resource that depends on it failed: thumbnails_singleton")
    );
    // Nothing changed, except that the failed entry now records what it is current against.
    assert_eq!(
        state,
        vec![
            previous[0].clone(),
            previous[1].clone(),
            recorded_against(previous[2].clone(), &[("image_a", json!({"assetId": 1}))]),
        ]
    );

    // Next run the update goes through, and image_b can go.
    let provider = FakeProvider::new();
    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;
    assert!(report.succeeded());
    assert_eq!(
        provider.log(),
        vec!["update thumbnails_singleton", "delete image_b"]
    );
    assert_eq!(
        state,
        vec![
            previous[0].clone(),
            applied_against(
                &thumbnails,
                json!({}),
                &[("image_a", json!({"assetId": 1}))]
            )
        ]
    );
}

#[tokio::test]
async fn a_replaced_parent_cascades_and_deletes_run_against_the_old_parent() {
    let old_universe = json!({"universeId": 1});
    let new_universe = json!({"universeId": 2});
    let provider = FakeProvider::new()
        .replace_when_changed("experience", "groupId")
        .replace_on_dependency("gamePass", "experience")
        .output(Op::Create, "experience_singleton", new_universe.clone())
        .delete_outcome(
            "experience_singleton",
            DeleteOutcome::Forgotten("experiences cannot be deleted".to_owned()),
        );
    let moved = spec("experience_singleton", json!({"groupId": 7}), &[]);
    let pass = spec(
        "gamePass_vip",
        json!({"name": "VIP"}),
        &["experience_singleton"],
    );
    let badge = spec("badge_b", json!({"name": "B"}), &["experience_singleton"]);
    let desired = [moved.clone(), pass.clone(), badge.clone()];
    let mut state = vec![
        applied(&experience(), old_universe.clone()),
        applied(&pass, json!({"gamePassId": 5})),
        applied(&badge, json!({"badgeId": 6})),
        entry(
            "gamePass_old",
            json!({"name": "Old"}),
            json!({"gamePassId": 4}),
            &["experience_singleton"],
        ),
    ];

    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;

    assert!(report.succeeded());
    assert_eq!(
        provider.log(),
        vec![
            "delete experience_singleton",
            "create experience_singleton",
            "delete gamePass_vip",
            "create gamePass_vip",
            "update badge_b",
            "delete gamePass_old",
        ]
    );
    assert_eq!(
        results(&report),
        vec![
            ("experience_singleton", &ResourceResult::Replaced),
            ("gamePass_vip", &ResourceResult::Replaced),
            ("badge_b", &ResourceResult::Updated),
            (
                "gamePass_old",
                &ResourceResult::Deleted(DeleteOutcome::Deleted)
            ),
        ]
    );
    let old = Some(dependency("experience", old_universe));
    let new = Some(dependency("experience", new_universe.clone()));
    let parent = |op, id| {
        provider
            .call(op, id)
            .deps
            .get("experience_singleton")
            .cloned()
    };
    assert_eq!(parent(Op::Delete, "gamePass_vip"), old);
    assert_eq!(parent(Op::Create, "gamePass_vip"), new);
    assert_eq!(parent(Op::Update, "badge_b"), new);
    assert_eq!(parent(Op::Delete, "gamePass_old"), old);
    let parent = [("experience_singleton", new_universe.clone())];
    assert_eq!(
        sorted(state),
        vec![
            applied_against(&badge, json!({"badgeId": 6}), &parent),
            applied(&moved, new_universe),
            applied_against(&pass, created("gamePass_vip", 1), &parent),
        ]
    );
}

#[tokio::test]
async fn after_an_interrupted_run_old_resources_are_deleted_against_the_parent_they_lived_under() {
    let old_universe = json!({"universeId": 1});
    let new_universe = json!({"universeId": 2});
    let provider = || {
        FakeProvider::new()
            .replace_when_changed("experience", "groupId")
            .replace_when_dependency_output_differs("gamePass", "experience", "universeId")
            .output(Op::Create, "experience_singleton", new_universe.clone())
    };
    let moved = spec("experience_singleton", json!({"groupId": 7}), &[]);
    let pass = spec(
        "gamePass_vip",
        json!({"name": "VIP"}),
        &["experience_singleton"],
    );
    let desired = [moved, pass.clone()];
    let parent = [("experience_singleton", old_universe.clone())];
    let mut state = vec![
        applied(&experience(), old_universe.clone()),
        applied_against(&pass, json!({"gamePassId": 5}), &parent),
        recorded_against(
            entry(
                "gamePass_old",
                json!({"name": "Old"}),
                json!({"gamePassId": 4}),
                &["experience_singleton"],
            ),
            &parent,
        ),
    ];

    // Run 1 replaces the experience and is stopped right after (Ctrl-C).
    let first = provider();
    let mut interrupt = StopAfter::finished(1);
    let report = apply(&desired, &mut state, &first, &mut interrupt).await;
    assert_eq!(
        first.log(),
        vec!["delete experience_singleton", "create experience_singleton"]
    );
    assert_eq!(report.counts().skipped, 2);

    // Run 2 starts from a state in which the experience is already the new one. The passes
    // still live in the old universe, and that is where they are retired.
    let second = provider();
    let report = apply(&desired, &mut state, &second, &mut NoopObserver).await;
    assert!(report.succeeded());
    assert_eq!(
        second.log(),
        vec![
            "delete gamePass_vip",
            "create gamePass_vip",
            "delete gamePass_old"
        ]
    );
    let old = Some(dependency("experience", old_universe));
    let new = Some(dependency("experience", new_universe));
    let parent = |op, id| {
        second
            .call(op, id)
            .deps
            .get("experience_singleton")
            .cloned()
    };
    assert_eq!(parent(Op::Delete, "gamePass_vip"), old);
    assert_eq!(parent(Op::Create, "gamePass_vip"), new);
    assert_eq!(parent(Op::Delete, "gamePass_old"), old);
}

#[tokio::test]
async fn state_with_a_missing_dependency_gets_that_dependency_back() {
    // The pass is in state, its experience is not (lost in an earlier, failed run).
    let pass = spec(
        "gamePass_vip",
        json!({"name": "VIP"}),
        &["experience_singleton"],
    );
    let pass_state = applied(&pass, json!({"gamePassId": 5}));
    let provider = FakeProvider::new();
    let mut state = vec![pass_state.clone()];

    let report = apply(
        &[pass.clone(), experience()],
        &mut state,
        &provider,
        &mut NoopObserver,
    )
    .await;

    assert!(report.succeeded());
    assert_eq!(
        provider.log(),
        vec!["create experience_singleton", "update gamePass_vip"]
    );
    assert_eq!(
        provider
            .call(Op::Update, "gamePass_vip")
            .deps
            .get("experience_singleton"),
        Some(&dependency(
            "experience",
            created("experience_singleton", 1)
        ))
    );
    assert_eq!(
        sorted(state),
        vec![
            applied(&experience(), created("experience_singleton", 1)),
            recorded_against(
                pass_state,
                &[("experience_singleton", created("experience_singleton", 1))]
            ),
        ]
    );
}

#[tokio::test]
async fn deleting_state_with_dangling_or_circular_dependencies_does_not_panic() {
    let previous = vec![
        entry(
            "badge_orphan",
            json!({}),
            json!({}),
            &["experience_gone", "experience_gone"],
        ),
        entry("loop_a", json!({}), json!({"n": 1}), &["loop_b"]),
        entry("loop_b", json!({}), json!({"n": 2}), &["loop_a", "loop_b"]),
    ];
    let provider = FakeProvider::new();
    let mut state = previous.clone();

    let report = apply(&[], &mut state, &provider, &mut NoopObserver).await;

    assert!(report.succeeded());
    assert_eq!(
        provider.log(),
        vec!["delete loop_b", "delete loop_a", "delete badge_orphan"]
    );
    // What is known is passed on; what is missing is simply absent.
    assert!(provider.call(Op::Delete, "badge_orphan").deps.0.is_empty());
    assert_eq!(
        dep_ids(&provider.call(Op::Delete, "loop_a")),
        vec!["loop_b"]
    );
    assert!(state.is_empty());

    // The provider may well refuse without the dependency; then the entry stays.
    let provider = FakeProvider::new().fail(Op::Delete, "badge_orphan", "no universe id");
    let mut state = previous[..1].to_vec();
    let report = apply(&[], &mut state, &provider, &mut NoopObserver).await;
    assert_eq!(
        results(&report),
        vec![("badge_orphan", &failed("no universe id: root cause"))]
    );
    assert_eq!(state, previous[..1].to_vec());
}

#[tokio::test]
async fn an_invalid_graph_stops_the_run_before_anything_happens() {
    let provider = FakeProvider::new();
    let desired = [
        spec("a_1", json!({}), &["b_1"]),
        spec("b_1", json!({}), &["a_1"]),
    ];
    let previous = vec![entry("old_1", json!({}), json!({}), &[])];
    let mut state = previous.clone();
    let mut observer = RecordingObserver::new();

    let report = apply(&desired, &mut state, &provider, &mut observer).await;

    assert!(!report.succeeded());
    assert_eq!(
        report.error.as_deref(),
        Some("dependency cycle between resources: a_1 -> b_1 -> a_1")
    );
    assert!(report.results.is_empty());
    assert!(provider.calls().is_empty());
    assert!(observer.events.is_empty());
    assert_eq!(state, previous);
}

#[tokio::test]
async fn an_unchanged_resource_still_records_its_new_dependency_list() {
    let previous = vec![
        entry("a_1", json!({}), json!({"v": 1}), &[]),
        entry("b_1", json!({"x": 1}), json!({}), &["old_1"]),
        entry("old_1", json!({}), json!({"v": 0}), &[]),
    ];
    let b = spec("b_1", json!({"x": 1}), &["a_1"]);
    let desired = [spec("a_1", json!({}), &[]), b.clone()];
    let provider = FakeProvider::new();
    let mut state = previous.clone();
    let mut observer = RecordingObserver::new();

    let report = apply(&desired, &mut state, &provider, &mut observer).await;

    assert!(report.succeeded());
    // b is not touched remotely, and its former dependency is free to go.
    assert_eq!(provider.log(), vec!["delete old_1"]);
    assert_eq!(report.get("b_1").unwrap().result, ResourceResult::Unchanged);
    // The record goes with the dependency list: a_1 is in it, old_1 is not.
    assert_eq!(
        state,
        vec![
            previous[0].clone(),
            applied_against(&b, json!({}), &[("a_1", json!({"v": 1}))])
        ]
    );
    assert_eq!(observer.checkpoints().len(), 2);
}

#[tokio::test]
async fn a_changed_kind_is_deleted_as_the_old_kind_and_created_as_the_new() {
    let mut old = entry("thing_x", json!({"a": 1}), json!({"id": 1}), &[]);
    old.kind = "formerKind".to_owned();
    let provider = FakeProvider::new();
    let mut state = vec![old.clone()];
    let desired = [spec("thing_x", json!({"a": 1}), &[])];

    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;

    assert_eq!(provider.log(), vec!["delete thing_x", "create thing_x"]);
    assert_eq!(provider.call(Op::Delete, "thing_x").prev, Some(old));
    assert_eq!(
        report.get("thing_x").unwrap().result,
        ResourceResult::Replaced
    );
    assert_eq!(state[0].kind, "thing");
}

#[tokio::test]
async fn duplicate_ids_in_state_do_not_panic_or_multiply_calls() {
    let twice = vec![
        entry("a_1", json!({"n": 1}), json!({"v": 1}), &[]),
        entry("a_1", json!({"n": 2}), json!({"v": 2}), &[]),
    ];
    let provider = FakeProvider::new();
    let mut state = twice.clone();
    let report = apply(
        &[spec("a_1", json!({"n": 3}), &[])],
        &mut state,
        &provider,
        &mut NoopObserver,
    )
    .await;
    assert!(report.succeeded());
    assert_eq!(provider.log(), vec!["update a_1"]);
    assert_eq!(state.len(), 2);

    let provider = FakeProvider::new();
    let mut state = twice;
    let report = destroy(&mut state, &provider, &mut NoopObserver).await;
    assert!(report.succeeded());
    assert_eq!(provider.log(), vec!["delete a_1"]);
    // The second entry is never dropped without a delete of its own; the next run gets to it.
    assert_eq!(state.len(), 1);
}

fn deployed() -> Vec<ResourceState> {
    // Sorted by id, as loaded from a state file.
    vec![
        entry(
            "badge_a",
            json!({}),
            json!({"badgeId": 1}),
            &["experience_singleton"],
        ),
        entry(
            "experience_singleton",
            json!({}),
            json!({"universeId": 2}),
            &[],
        ),
        entry(
            "placeFile_start",
            json!({}),
            json!({"version": 3}),
            &["place_start"],
        ),
        entry(
            "place_start",
            json!({}),
            json!({"placeId": 4}),
            &["experience_singleton"],
        ),
    ]
}

#[tokio::test]
async fn destroy_deletes_everything_dependents_first() {
    let provider = FakeProvider::new().delete_outcome(
        "experience_singleton",
        DeleteOutcome::Forgotten("experiences cannot be deleted".to_owned()),
    );
    let mut state = deployed();
    let mut observer = RecordingObserver::new();

    let report = destroy(&mut state, &provider, &mut observer).await;

    assert!(report.succeeded());
    // The reverse of "dependencies first, then file order".
    assert_eq!(
        provider.log(),
        vec![
            "delete placeFile_start",
            "delete place_start",
            "delete badge_a",
            "delete experience_singleton",
        ]
    );

    assert_eq!(
        provider
            .call(Op::Delete, "placeFile_start")
            .deps
            .get("place_start"),
        Some(&dependency("place", json!({"placeId": 4})))
    );
    assert!(state.is_empty());
    assert_eq!(report.counts().deleted, 4);
    assert!(report
        .results
        .iter()
        .all(|r| r.operation == Operation::Delete));
    let sizes: Vec<usize> = observer.checkpoints().iter().map(|c| c.len()).collect();
    assert_eq!(sizes, vec![3, 2, 1, 0]);
    assert_eq!(
        report.get("experience_singleton").unwrap().result,
        ResourceResult::Deleted(DeleteOutcome::Forgotten(
            "experiences cannot be deleted".to_owned()
        ))
    );
}

#[tokio::test]
async fn destroy_keeps_what_could_not_be_deleted_and_everything_under_it() {
    let provider = FakeProvider::new().fail(Op::Delete, "place_start", "a cookie is required");
    let mut state = deployed();
    let mut observer = RecordingObserver::new();

    let report = destroy(&mut state, &provider, &mut observer).await;

    assert!(!report.succeeded());
    assert_eq!(
        report.get("place_start").unwrap().result,
        failed("a cookie is required: root cause")
    );
    assert_eq!(
        report.get("experience_singleton").unwrap().result,
        skipped("a resource that depends on it failed: place_start")
    );
    assert_eq!(
        report.get("badge_a").unwrap().result,
        ResourceResult::Deleted(DeleteOutcome::Deleted)
    );
    assert_eq!(
        report.get("placeFile_start").unwrap().result,
        ResourceResult::Deleted(DeleteOutcome::Deleted)
    );
    let remaining = vec![deployed()[1].clone(), deployed()[3].clone()];
    assert_eq!(state, remaining);
    assert_eq!(observer.last_checkpoint(), Some(&remaining[..]));
    assert!(!provider
        .log()
        .contains(&"delete experience_singleton".to_owned()));
}

/// `a_1` and `b_1` (which depends on it) as an earlier apply left them, the record of what
/// `b_1` was applied against included, and a desired `a_1` whose inputs changed.
fn applied_pair() -> ([ResourceSpec; 2], Vec<ResourceState>) {
    let (desired, state) = pair();
    let b = recorded_against(state[1].clone(), &[("a_1", json!({"v": 1}))]);
    (desired, vec![state[0].clone(), b])
}

#[tokio::test]
async fn a_dependent_that_failed_after_its_dependency_changed_is_applied_on_the_next_run() {
    let (desired, mut state) = applied_pair();
    let b_before = state[1].clone();

    // Run 1: a_1 succeeds with new outputs, b_1 fails.
    let provider = FakeProvider::new()
        .output(Op::Update, "a_1", json!({"v": 2}))
        .fail(Op::Update, "b_1", "HTTP 500");
    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;
    assert_eq!(
        results(&report),
        vec![
            ("a_1", &ResourceResult::Updated),
            ("b_1", &failed("HTTP 500: root cause")),
        ]
    );
    // b_1 keeps its entry, which still says "applied against v 1".
    assert_eq!(
        state,
        vec![
            entry("a_1", json!({"name": "new"}), json!({"v": 2}), &[]),
            b_before
        ]
    );

    // Run 2: a_1 is unchanged and b_1's inputs are equal, yet b_1 is not a no-op.
    let provider = FakeProvider::new();
    let planned = plan(&desired, &state, &provider).unwrap();
    assert_eq!(planned.get("a_1").unwrap().action, ActionKind::Noop);
    let b = planned.get("b_1").unwrap();
    assert_eq!(b.action, ActionKind::Update);
    assert!(b.changes.is_empty());
    assert_eq!(b.because_of, vec!["a_1"]);
    let mut observer = RecordingObserver::new();
    let report = apply(&desired, &mut state, &provider, &mut observer).await;
    assert!(report.succeeded());
    assert_eq!(provider.log(), vec!["update b_1"]);
    assert_eq!(
        provider.call(Op::Update, "b_1").deps.get("a_1"),
        Some(&dependency("a", json!({"v": 2})))
    );
    assert_eq!(
        results(&report),
        vec![
            ("a_1", &ResourceResult::Unchanged),
            ("b_1", &ResourceResult::Updated),
        ]
    );
    assert_eq!(
        state[1].applied_dependencies,
        record_of(&[("a_1", json!({"v": 2}))])
    );
    assert_eq!(observer.checkpoints().len(), 1);

    // Run 3: converged.
    let provider = FakeProvider::new();
    assert!(plan(&desired, &state, &provider).unwrap().is_empty());
    let before = state.clone();
    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;
    assert!(report.succeeded());
    assert!(provider.calls().is_empty());
    assert_eq!(report.counts().unchanged, 2);
    assert_eq!(state, before);
}

#[tokio::test]
async fn a_dependent_that_was_skipped_after_a_dependency_changed_is_applied_on_the_next_run() {
    let desired = [
        spec("a_1", json!({"name": "new"}), &[]),
        spec("c_1", json!({"name": "new"}), &[]),
        spec("b_1", json!({"x": 1}), &["a_1", "c_1"]),
    ];
    let mut state = vec![
        entry("a_1", json!({"name": "old"}), json!({"v": 1}), &[]),
        entry("c_1", json!({"name": "old"}), json!({"w": 1}), &[]),
        recorded_against(
            entry("b_1", json!({"x": 1}), json!({"b": true}), &["a_1", "c_1"]),
            &[("a_1", json!({"v": 1})), ("c_1", json!({"w": 1}))],
        ),
    ];

    // Run 1: a_1 succeeds with new outputs, c_1 fails, so b_1 is not attempted.
    let provider = FakeProvider::new()
        .output(Op::Update, "a_1", json!({"v": 2}))
        .fail(Op::Update, "c_1", "HTTP 500");
    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;
    assert_eq!(provider.log(), vec!["update a_1", "update c_1"]);
    assert_eq!(
        report.get("b_1").unwrap().result,
        skipped("dependency failed: c_1")
    );

    // Run 2: c_1 goes through without changing its outputs. Nothing in this run tells b_1
    // apart from an up-to-date resource, except its record of what it was applied against.
    let provider = FakeProvider::new();
    let planned = plan(&desired, &state, &provider).unwrap();
    let b = planned.get("b_1").unwrap();
    assert_eq!(b.action, ActionKind::Update);
    // The record is per dependency, so only the one that moved on is named.
    assert_eq!(b.because_of, vec!["a_1"]);
    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;
    assert!(report.succeeded());
    assert_eq!(provider.log(), vec!["update c_1", "update b_1"]);
    let call = provider.call(Op::Update, "b_1");
    assert_eq!(
        call.deps.get("a_1"),
        Some(&dependency("a", json!({"v": 2})))
    );
    assert_eq!(
        call.deps.get("c_1"),
        Some(&dependency("c", json!({"w": 1})))
    );

    // Run 3: converged.
    let provider = FakeProvider::new();
    assert!(plan(&desired, &state, &provider).unwrap().is_empty());
    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;
    assert!(provider.calls().is_empty());
    assert_eq!(report.counts().unchanged, 3);
}

#[tokio::test]
async fn a_stale_record_replaces_when_the_provider_says_so() {
    let (desired, mut state) = applied_pair();
    // a_1 was applied in an earlier run that never got to b_1.
    state[0] = entry("a_1", json!({"name": "new"}), json!({"v": 2}), &[]);
    let provider = FakeProvider::new().replace_on_dependency("b", "a");

    let planned = plan(&desired, &state, &provider).unwrap();
    let b = planned.get("b_1").unwrap();
    assert_eq!(b.action, ActionKind::Replace);
    assert_eq!(b.because_of, vec!["a_1"]);

    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;

    assert!(report.succeeded());
    assert_eq!(provider.log(), vec!["delete b_1", "create b_1"]);
    assert_eq!(report.get("b_1").unwrap().result, ResourceResult::Replaced);
    assert_eq!(
        provider.call(Op::Create, "b_1").deps.get("a_1"),
        Some(&dependency("a", json!({"v": 2})))
    );
    assert_eq!(
        state[1],
        applied_against(&desired[1], created("b_1", 1), &[("a_1", json!({"v": 2}))])
    );
    assert!(plan(&desired, &state, &provider).unwrap().is_empty());
}

#[tokio::test]
async fn an_entry_without_a_record_is_taken_as_current_and_gets_one_when_found_unchanged() {
    // As left by `import`, or by a run of an engine that did not keep the record.
    let desired = [
        spec("a_1", json!({"name": "new"}), &[]),
        spec("b_1", json!({"x": 1}), &["a_1"]),
    ];
    let previous = vec![
        entry("a_1", json!({"name": "new"}), json!({"v": 2}), &[]),
        entry("b_1", json!({"x": 1}), json!({"b": true}), &["a_1"]),
    ];
    let provider = FakeProvider::new().replace_on_dependency("b", "a");
    let mut state = previous.clone();
    let mut observer = RecordingObserver::new();

    assert!(plan(&desired, &state, &provider).unwrap().is_empty());
    let report = apply(&desired, &mut state, &provider, &mut observer).await;

    // Missing information changes nothing remotely, and the provider is not even asked.
    assert!(report.succeeded());
    assert!(provider.calls().is_empty());
    assert!(provider.dependency_questions().is_empty());
    assert_eq!(report.counts().unchanged, 2);
    // The record is filled in with the outputs b_1 is current against, and saved, so that a
    // later change of a_1 cannot go unnoticed.
    let expected = vec![
        previous[0].clone(),
        recorded_against(previous[1].clone(), &[("a_1", json!({"v": 2}))]),
    ];
    assert_eq!(state, expected);
    assert_eq!(observer.checkpoints(), vec![&expected[..]]);

    // Once it is there, nothing more is saved.
    let mut observer = RecordingObserver::new();
    apply(&desired, &mut state, &provider, &mut observer).await;
    assert_eq!(state, expected);
    assert!(observer.checkpoints().is_empty());
}

#[tokio::test]
async fn an_entry_that_records_only_some_of_its_dependencies_gets_the_rest_filled_in() {
    let desired = [
        spec("a_1", json!({}), &[]),
        spec("p_1", json!({}), &[]),
        spec("b_1", json!({"x": 1}), &["a_1", "p_1"]),
    ];
    let mut state = vec![
        entry("a_1", json!({}), json!({"v": 1}), &[]),
        entry("p_1", json!({}), json!({"id": 7}), &[]),
        recorded_against(
            entry("b_1", json!({"x": 1}), json!({}), &["a_1", "p_1"]),
            &[("a_1", json!({"v": 1}))],
        ),
    ];
    let provider = FakeProvider::new().replace_on_dependency("b", "p");
    let mut observer = RecordingObserver::new();

    assert!(plan(&desired, &state, &provider).unwrap().is_empty());
    let report = apply(&desired, &mut state, &provider, &mut observer).await;

    assert!(provider.calls().is_empty());
    assert_eq!(report.counts().unchanged, 3);
    assert_eq!(
        state[2].applied_dependencies,
        record_of(&[("a_1", json!({"v": 1})), ("p_1", json!({"id": 7}))])
    );
    assert_eq!(observer.checkpoints().len(), 1);
}

#[tokio::test]
async fn an_entry_without_a_record_that_fails_after_its_dependency_changed_is_retried() {
    // The reviewer's case: imported state (no records), then the first deploy replaces the
    // asset and the alias that points at it fails.
    let desired = [
        spec("asset_logo", json!({"fileHash": "b"}), &[]),
        spec(
            "assetAlias_logo",
            json!({"name": "Images/logo"}),
            &["asset_logo"],
        ),
    ];
    let mut state = vec![
        entry(
            "asset_logo",
            json!({"fileHash": "a"}),
            json!({"assetId": 1}),
            &[],
        ),
        entry(
            "assetAlias_logo",
            json!({"name": "Images/logo"}),
            json!({}),
            &["asset_logo"],
        ),
    ];
    let alias_before = state[1].clone();

    let provider = FakeProvider::new()
        .replace_when_changed("asset", "fileHash")
        .output(Op::Create, "asset_logo", json!({"assetId": 2}))
        .fail(Op::Update, "assetAlias_logo", "cookie expired");
    let mut observer = RecordingObserver::new();
    let report = apply(&desired, &mut state, &provider, &mut observer).await;
    assert_eq!(
        provider.log(),
        vec![
            "delete asset_logo",
            "create asset_logo",
            "update assetAlias_logo"
        ]
    );
    assert!(!report.succeeded());
    // The alias keeps its entry, which now says that it is current against asset 1 only. That
    // went out with the checkpoints of the asset, before the alias was even tried.
    let alias_stale = recorded_against(alias_before, &[("asset_logo", json!({"assetId": 1}))]);
    let alias = |state: &[ResourceState]| {
        let entry = state.iter().find(|e| e.id == "assetAlias_logo");
        entry.cloned().unwrap()
    };
    assert_eq!(alias(&state), alias_stale);
    assert_eq!(alias(observer.last_checkpoint().unwrap()), alias_stale);

    // Next run: the asset is unchanged, the alias is not a no-op.
    let provider = FakeProvider::new().replace_when_changed("asset", "fileHash");
    let planned = plan(&desired, &state, &provider).unwrap();
    let planned_alias = planned.get("assetAlias_logo").unwrap();
    assert_eq!(planned_alias.action, ActionKind::Update);
    assert_eq!(planned_alias.because_of, vec!["asset_logo"]);
    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;
    assert!(report.succeeded());
    assert_eq!(provider.log(), vec!["update assetAlias_logo"]);
    assert_eq!(
        alias(&state).applied_dependencies,
        record_of(&[("asset_logo", json!({"assetId": 2}))])
    );
    assert!(plan(&desired, &state, &provider).unwrap().is_empty());
}

/// `b_1` depends on `a_1` (a change of which it can absorb in place) and on `p_1` (a change of
/// which means it has to be replaced).
fn two_parents() -> ([ResourceSpec; 3], Vec<ResourceState>, FakeProvider) {
    let desired = [
        spec("a_1", json!({"name": "new"}), &[]),
        spec("p_1", json!({}), &[]),
        spec("b_1", json!({"x": 1}), &["a_1", "p_1"]),
    ];
    let state = vec![
        entry("a_1", json!({"name": "old"}), json!({"v": 1}), &[]),
        entry("p_1", json!({}), json!({"id": 7}), &[]),
        recorded_against(
            entry("b_1", json!({"x": 1}), json!({"b": true}), &["a_1", "p_1"]),
            &[("a_1", json!({"v": 1})), ("p_1", json!({"id": 7}))],
        ),
    ];
    let provider = FakeProvider::new().replace_on_dependency("b", "p");
    (desired, state, provider)
}

#[tokio::test]
async fn a_change_made_in_this_run_is_attributed_to_the_dependency_that_changed() {
    let (desired, mut state, provider) = two_parents();
    let provider = provider.output(Op::Update, "a_1", json!({"v": 2}));

    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;

    // Only a_1 changed: the provider is asked about a_1 alone, with what b_1 was applied
    // against and what a_1 is now, and b_1 is not replaced on account of p_1.
    assert!(report.succeeded());
    assert_eq!(provider.log(), vec!["update a_1", "update b_1"]);
    assert_eq!(
        provider.dependency_questions(),
        vec![DependencyQuestion {
            kind: "b".to_owned(),
            dependency_kind: "a".to_owned(),
            prev: Some(json!({"v": 1})),
            next: Some(json!({"v": 2})),
        }]
    );
    assert_eq!(
        state[2].applied_dependencies,
        record_of(&[("a_1", json!({"v": 2})), ("p_1", json!({"id": 7}))])
    );
}

#[tokio::test]
async fn a_stale_record_names_the_dependency_that_changed_and_no_other() {
    let (desired, mut state, provider) = two_parents();
    // An earlier run changed a_1 and never got to b_1. b_1 would have to be replaced if p_1
    // had changed, but p_1 is exactly what b_1 was applied against.
    state[0] = entry("a_1", json!({"name": "new"}), json!({"v": 2}), &[]);

    let planned = plan(&desired, &state, &provider).unwrap();
    let b = planned.get("b_1").unwrap();
    assert_eq!(b.action, ActionKind::Update);
    assert_eq!(b.because_of, vec!["a_1"]);

    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;
    assert!(report.succeeded());
    assert_eq!(provider.log(), vec!["update b_1"]);
    // Every time it was asked (by the plan above, and by the apply), it was asked about a_1.
    let questions = provider.dependency_questions();
    assert!(!questions.is_empty());
    for question in questions {
        assert_eq!(
            question,
            DependencyQuestion {
                kind: "b".to_owned(),
                dependency_kind: "a".to_owned(),
                prev: Some(json!({"v": 1})),
                next: Some(json!({"v": 2})),
            }
        );
    }
    assert!(plan(&desired, &state, &provider).unwrap().is_empty());
}

#[tokio::test]
async fn a_stale_record_of_the_dependency_that_forces_a_replace_replaces() {
    let (desired, mut state, provider) = two_parents();
    // This time it is p_1 that moved on without b_1.
    state[0] = entry("a_1", json!({"name": "new"}), json!({"v": 1}), &[]);
    state[1] = entry("p_1", json!({}), json!({"id": 8}), &[]);

    let planned = plan(&desired, &state, &provider).unwrap();
    let b = planned.get("b_1").unwrap();
    assert_eq!(b.action, ActionKind::Replace);
    assert_eq!(b.because_of, vec!["p_1"]);

    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;
    assert!(report.succeeded());
    assert_eq!(provider.log(), vec!["delete b_1", "create b_1"]);
    assert!(plan(&desired, &state, &provider).unwrap().is_empty());
}

#[tokio::test]
async fn a_dependency_updated_with_identical_outputs_leaves_a_recorded_dependent_alone() {
    // The update of a_1 returns its previous outputs (the fake's default).
    let (desired, mut state, provider) = two_parents();
    let b_before = state[2].clone();

    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;

    assert_eq!(provider.log(), vec!["update a_1"]);
    assert_eq!(report.get("b_1").unwrap().result, ResourceResult::Unchanged);
    assert_eq!(state[2], b_before);
}

#[tokio::test]
async fn the_record_is_compared_ignoring_key_order_and_integer_float_spelling() {
    let outputs = json!({"v": 1, "nested": {"x": 2, "list": [3, 4]}});
    let reread: Value =
        serde_json::from_str(r#"{"nested": {"list": [3.0, 4], "x": 2.0}, "v": 1.0}"#).unwrap();
    let desired = [
        spec("a_1", json!({}), &[]),
        spec("b_1", json!({"x": 1}), &["a_1"]),
    ];
    let provider = FakeProvider::new().output(Op::Create, "a_1", outputs.clone());
    let mut state = Vec::new();
    apply(&desired, &mut state, &provider, &mut NoopObserver).await;
    assert_eq!(
        state[1].applied_dependencies,
        record_of(&[("a_1", outputs)])
    );

    // The same outputs after a trip through a file that reordered keys and floated integers.
    state[0].outputs = reread;
    let provider = FakeProvider::new();
    assert!(plan(&desired, &state, &provider).unwrap().is_empty());
    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;
    assert!(provider.calls().is_empty());
    assert_eq!(report.counts().unchanged, 2);

    // A real difference is still seen.
    state[0].outputs = json!({"v": 1, "nested": {"x": 2, "list": [4, 3]}});
    let planned = plan(&desired, &state, &provider).unwrap();
    assert_eq!(planned.get("b_1").unwrap().action, ActionKind::Update);
}

#[tokio::test]
async fn order_after_relations_are_not_part_of_the_record() {
    let desired = [
        spec("a_1", json!({}), &[]),
        spec("c_1", json!({"n": 1}), &[]),
        // The same hard dependency, without and with an ordering-only relation.
        spec("b_1", json!({}), &["a_1"]),
        after(spec("b_2", json!({}), &["a_1"]), &["c_1"]),
        // Ordering only: nothing to record.
        after(spec("b_3", json!({}), &[]), &["c_1"]),
    ];
    let provider = FakeProvider::new();
    let mut state = Vec::new();
    apply(&desired, &mut state, &provider, &mut NoopObserver).await;

    let record = |state: &[ResourceState], id: &str| {
        let entry = state.iter().find(|e| e.id == id).unwrap();
        entry.applied_dependencies.clone()
    };
    let expected = record_of(&[("a_1", created("a_1", 1))]);
    assert!(expected.is_some());
    assert_eq!(record(&state, "b_1"), expected);
    assert_eq!(record(&state, "b_2"), expected);
    assert_eq!(record(&state, "b_3"), None);
    assert_eq!(record(&state, "a_1"), None);

    // c_1 changes its outputs: neither this run nor the next plan holds that against the
    // resources that are merely ordered after it.
    let mut changed = desired.clone();
    changed[1] = spec("c_1", json!({"n": 2}), &[]);
    let provider = FakeProvider::new().output(Op::Update, "c_1", json!({"remoteId": "other"}));
    let report = apply(&changed, &mut state, &provider, &mut NoopObserver).await;
    assert_eq!(provider.log(), vec!["update c_1"]);
    assert_eq!(report.counts().unchanged, 4);
    assert!(plan(&changed, &state, &provider).unwrap().is_empty());
    assert_eq!(record(&state, "b_2"), expected);
    assert_eq!(record(&state, "b_3"), None);
}

#[tokio::test]
async fn a_stale_entry_whose_dependency_list_changed_suspects_only_what_it_still_depends_on() {
    // b_1 was applied against a_1 (v 1) and old_1; a_1 has moved on to v 2 since. It now
    // depends on a_1 and new_1.
    let desired = [
        spec("a_1", json!({}), &[]),
        spec("new_1", json!({}), &[]),
        spec("b_1", json!({"x": 1}), &["a_1", "new_1"]),
    ];
    let mut state = vec![
        entry("a_1", json!({}), json!({"v": 2}), &[]),
        entry("new_1", json!({}), json!({"n": 1}), &[]),
        entry("old_1", json!({}), json!({"o": 1}), &[]),
        recorded_against(
            entry("b_1", json!({"x": 1}), json!({}), &["a_1", "old_1"]),
            &[("a_1", json!({"v": 1})), ("old_1", json!({"o": 1}))],
        ),
    ];
    let provider = FakeProvider::new().replace_on_dependency("b", "new");

    let planned = plan(&desired, &state, &provider).unwrap();
    let b = planned.get("b_1").unwrap();
    assert_eq!(b.action, ActionKind::Update);
    assert_eq!(b.because_of, vec!["a_1"]);

    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;
    assert!(report.succeeded());
    assert_eq!(provider.log(), vec!["update b_1", "delete old_1"]);
    let b = state.iter().find(|e| e.id == "b_1").unwrap();
    assert_eq!(
        b.applied_dependencies,
        record_of(&[("a_1", json!({"v": 2})), ("new_1", json!({"n": 1}))])
    );
    assert!(plan(&desired, &state, &provider).unwrap().is_empty());
}

#[tokio::test]
async fn a_current_entry_whose_dependency_list_changed_gets_a_record_for_the_new_list() {
    let desired = [
        spec("a_1", json!({}), &[]),
        spec("new_1", json!({}), &[]),
        spec("b_1", json!({"x": 1}), &["a_1", "new_1"]),
    ];
    let mut state = vec![
        entry("a_1", json!({}), json!({"v": 1}), &[]),
        entry("new_1", json!({}), json!({"n": 1}), &[]),
        recorded_against(
            entry("b_1", json!({"x": 1}), json!({}), &["a_1"]),
            &[("a_1", json!({"v": 1}))],
        ),
    ];
    let provider = FakeProvider::new();

    assert!(plan(&desired, &state, &provider).unwrap().is_empty());
    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;

    // No provider call: only the bookkeeping is brought up to date.
    assert!(provider.calls().is_empty());
    assert_eq!(report.counts().unchanged, 3);
    assert_eq!(
        state[2],
        applied_against(
            &desired[2],
            json!({}),
            &[("a_1", json!({"v": 1})), ("new_1", json!({"n": 1}))]
        )
    );
    assert!(plan(&desired, &state, &provider).unwrap().is_empty());
    let before = state.clone();
    apply(&desired, &mut state, &provider, &mut NoopObserver).await;
    assert_eq!(state, before);
}

/// The CLI may run the engine on a spawned task, and wraps its errors in `anyhow`.
/// Three independent creates, one dependent, and an entry that is no longer wanted.
fn work_to_stop() -> ([ResourceSpec; 4], Vec<ResourceState>) {
    let desired = [
        spec("a_1", json!({}), &[]),
        spec("b_1", json!({}), &["a_1"]),
        spec("c_1", json!({"n": 1}), &[]),
        spec("d_1", json!({}), &[]),
    ];
    let state = vec![
        entry("c_1", json!({"n": 1}), json!({"c": true}), &[]),
        entry("old_1", json!({}), json!({"o": 1}), &[]),
    ];
    (desired, state)
}

#[tokio::test]
async fn apply_starts_nothing_more_once_the_observer_asks_it_to_stop() {
    let (desired, mut state) = work_to_stop();
    let provider = FakeProvider::new();
    let mut observer = StopAfter::finished(1);

    let report = apply(&desired, &mut state, &provider, &mut observer).await;

    // a_1 was created and checkpointed; then the stop.
    assert_eq!(provider.log(), vec!["create a_1"]);
    assert!(!report.succeeded());
    assert_eq!(report.error.as_deref(), Some("interrupted"));
    assert_eq!(report.failures().count(), 0);
    let stopped = skipped("interrupted");
    assert_eq!(
        report
            .results
            .iter()
            .map(|r| (r.id.as_str(), r.operation, &r.result))
            .collect::<Vec<_>>(),
        vec![
            ("a_1", Operation::Create, &ResourceResult::Created),
            // What the plan intended for each of them, the unchanged one included.
            ("b_1", Operation::Create, &stopped),
            ("c_1", Operation::Noop, &stopped),
            ("d_1", Operation::Create, &stopped),
            ("old_1", Operation::Delete, &stopped),
        ]
    );
    assert_eq!(
        report.counts(),
        ReportCounts {
            created: 1,
            skipped: 4,
            ..ReportCounts::default()
        }
    );
    // The state is what it was plus the one completed operation, and that was handed out.
    assert_eq!(
        sorted(state.clone()),
        vec![
            applied(&desired[0], created("a_1", 1)),
            entry("c_1", json!({"n": 1}), json!({"c": true}), &[]),
            entry("old_1", json!({}), json!({"o": 1}), &[]),
        ]
    );
    assert_eq!(observer.seen.checkpoints(), vec![&state[..]]);
    assert_eq!(observer.seen.started().len(), 1);
    // Asked before a_1 and before b_1, and not again after it said stop.
    assert_eq!(observer.asked, 2);

    // The next run picks up where this one stopped.
    let provider = FakeProvider::new();
    let report = apply(&desired, &mut state, &provider, &mut NoopObserver).await;
    assert!(report.succeeded());
    assert_eq!(
        provider.log(),
        vec!["create b_1", "create d_1", "delete old_1"]
    );
}

#[tokio::test]
async fn a_stop_requested_before_anything_started_changes_nothing() {
    let (desired, mut state) = work_to_stop();
    let previous = state.clone();
    let provider = FakeProvider::new();
    let mut observer = StopAfter::finished(0);

    let report = apply(&desired, &mut state, &provider, &mut observer).await;

    assert!(provider.calls().is_empty());
    assert_eq!(state, previous);
    assert!(observer.seen.checkpoints().is_empty());
    assert_eq!(report.error.as_deref(), Some("interrupted"));
    assert_eq!(report.counts().skipped, 5);
    assert!(!report.succeeded());
}

#[tokio::test]
async fn a_stop_requested_during_a_replace_lets_the_replace_finish() {
    let desired = [asset("new"), spec("z_1", json!({}), &[])];
    let mut state = vec![asset_state()];
    let provider = FakeProvider::new().replace_when_changed("asset", "fileHash");
    // The stop arrives with the first checkpoint, which is the one after the delete.
    let mut observer = StopAfter::checkpoints(1);

    let report = apply(&desired, &mut state, &provider, &mut observer).await;

    // The old asset is gone, so the new one is still created (and checkpointed) before the
    // run stops: an operation in flight is never left half done.
    assert_eq!(
        provider.log(),
        vec!["delete asset_logo.png", "create asset_logo.png"]
    );
    assert_eq!(
        results(&report),
        vec![
            ("asset_logo.png", &ResourceResult::Replaced),
            ("z_1", &skipped("interrupted")),
        ]
    );
    assert_eq!(observer.seen.checkpoints().len(), 2);
    assert_eq!(observer.seen.last_checkpoint(), Some(&state[..]));
    assert_eq!(state.len(), 1);
    assert_eq!(state[0].outputs, created("asset_logo.png", 1));
}

#[tokio::test]
async fn destroy_stops_between_deletes_when_asked() {
    let mut state = deployed();
    let total = state.len();
    let provider = FakeProvider::new();
    let mut observer = StopAfter::finished(2);

    let report = destroy(&mut state, &provider, &mut observer).await;

    assert_eq!(provider.calls().len(), 2);
    assert!(provider.calls().iter().all(|call| call.op == Op::Delete));
    assert!(!report.succeeded());
    assert_eq!(report.error.as_deref(), Some("interrupted"));
    assert_eq!(report.counts().deleted, 2);
    assert_eq!(report.counts().skipped, total - 2);
    assert!(report.results[2..]
        .iter()
        .all(|r| r.operation == Operation::Delete && r.result == skipped("interrupted")));
    // Exactly the two deleted entries are gone, and the rest was checkpointed as it is.
    assert_eq!(state.len(), total - 2);
    assert_eq!(observer.seen.checkpoints().len(), 2);
    assert_eq!(observer.seen.last_checkpoint(), Some(&state[..]));
    assert_eq!(observer.asked, 3);
}

#[test]
fn engine_futures_are_send_and_errors_are_send_sync() {
    fn assert_send<T: Send>(_: &T) {}
    fn assert_error<T: std::error::Error + Send + Sync + 'static>() {}

    let provider = FakeProvider::new();
    let desired = [experience()];
    let mut state = Vec::new();
    let mut observer = NoopObserver;
    let hints = neomantle_core::ImportHints::default();
    assert_send(&apply(&desired, &mut state, &provider, &mut observer));
    assert_send(&destroy(&mut state, &provider, &mut observer));
    assert_send(&neomantle_engine::refresh(
        &mut state,
        &provider,
        &mut observer,
    ));
    assert_send(&neomantle_engine::import(
        &desired,
        &provider,
        &hints,
        &mut observer,
    ));
    assert_error::<neomantle_engine::EngineError>();
    assert_error::<neomantle_engine::StateError>();
}
