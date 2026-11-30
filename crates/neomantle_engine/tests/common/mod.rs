//! A scripted provider and small builders shared by the integration tests.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use async_trait::async_trait;
use neomantle_core::{
    AuthRequirement, DeleteOutcome, DependencyOutputs, ImportHints, Provider, ProviderError,
    ProviderResult, RemoteResource, ResourceSpec, ResourceState,
};
use neomantle_engine::{ApplyObserver, OperationEvent, RecordingObserver, ResourceResult};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Op {
    Create,
    Update,
    Delete,
    Discover,
    Read,
}

/// One provider call as the provider saw it.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub op: Op,
    pub id: String,
    /// The dependency outputs handed to the call.
    pub deps: DependencyOutputs,
    /// The spec's inputs (create, update, discover).
    pub inputs: Option<Value>,
    /// The previous state (update, delete, read).
    pub prev: Option<ResourceState>,
}

/// One `replace_on_dependency_change` question as the provider was asked it.
#[derive(Debug, Clone, PartialEq)]
pub struct DependencyQuestion {
    pub kind: String,
    pub dependency_kind: String,
    pub prev: Option<Value>,
    pub next: Option<Value>,
}

/// When a change of a dependency needs the dependent to be replaced.
#[derive(Debug, Clone, PartialEq)]
enum DependencyRule {
    /// Whatever changed, and also when it is not known what changed.
    Always,
    /// Only when both sets of outputs are known and differ in this key.
    WhenOutputDiffers(String),
}

#[derive(Default)]
struct Script {
    calls: Vec<Call>,
    questions: Vec<DependencyQuestion>,
    failures: HashMap<(Op, String), String>,
    outputs: HashMap<(Op, String), Value>,
    delete_outcomes: HashMap<String, DeleteOutcome>,
    remote: HashMap<String, RemoteResource>,
    creations: HashMap<String, u32>,
    hints: Vec<ImportHints>,
}

/// A provider that does what the test scripted and records every call.
///
/// Unscripted behaviour: creating or updating a kind needs the scope `<kind>:write` and deleting
/// it `<kind>:delete`, `create` returns `{"remoteId": "<id>#<n>"}` where `n` counts the
/// creations of that id (so a re-created resource has new outputs), `update` returns the previous
/// outputs unchanged, `delete` returns `Deleted`, `discover` and `read` return `None`.
#[derive(Default)]
pub struct FakeProvider {
    /// kind -> input fields whose change needs a replace.
    replace_fields: HashMap<String, Vec<String>>,
    /// (kind, dependency kind) -> when a change of that dependency needs a replace.
    replace_on_dependency: HashMap<(String, String), DependencyRule>,
    auth: HashMap<String, AuthRequirement>,
    delete_auth: HashMap<String, AuthRequirement>,
    script: Mutex<Script>,
}

impl FakeProvider {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn replace_when_changed(mut self, kind: &str, field: &str) -> Self {
        self.replace_fields
            .entry(kind.to_owned())
            .or_default()
            .push(field.to_owned());
        self
    }

    /// Any change of a dependency of this kind replaces the dependent, known or not.
    pub fn replace_on_dependency(mut self, kind: &str, dependency_kind: &str) -> Self {
        self.replace_on_dependency.insert(
            (kind.to_owned(), dependency_kind.to_owned()),
            DependencyRule::Always,
        );
        self
    }

    /// A change of a dependency of this kind replaces the dependent only when the old and the
    /// new outputs are both known and differ in `key` (the way a real provider looks at the
    /// identity of the parent). Anything it cannot tell is an in-place update.
    pub fn replace_when_dependency_output_differs(
        mut self,
        kind: &str,
        dependency_kind: &str,
        key: &str,
    ) -> Self {
        self.replace_on_dependency.insert(
            (kind.to_owned(), dependency_kind.to_owned()),
            DependencyRule::WhenOutputDiffers(key.to_owned()),
        );
        self
    }

    pub fn auth(mut self, kind: &str, requirement: AuthRequirement) -> Self {
        self.auth.insert(kind.to_owned(), requirement);
        self
    }

    /// What deleting a resource of this kind needs (unscripted: `<kind>:delete`).
    pub fn delete_auth(mut self, kind: &str, requirement: AuthRequirement) -> Self {
        self.delete_auth.insert(kind.to_owned(), requirement);
        self
    }

    pub fn fail(self, op: Op, id: &str, message: &str) -> Self {
        self.script()
            .failures
            .insert((op, id.to_owned()), message.to_owned());
        self
    }

    /// Outputs `create` / `update` return for this id.
    pub fn output(self, op: Op, id: &str, outputs: Value) -> Self {
        self.script().outputs.insert((op, id.to_owned()), outputs);
        self
    }

    pub fn delete_outcome(self, id: &str, outcome: DeleteOutcome) -> Self {
        self.script().delete_outcomes.insert(id.to_owned(), outcome);
        self
    }

    /// What `discover` and `read` find for this id.
    pub fn remote(self, id: &str, inputs: Value, outputs: Value) -> Self {
        self.script()
            .remote
            .insert(id.to_owned(), RemoteResource { inputs, outputs });
        self
    }

    fn script(&self) -> std::sync::MutexGuard<'_, Script> {
        self.script.lock().unwrap()
    }

    pub fn calls(&self) -> Vec<Call> {
        self.script().calls.clone()
    }

    /// The call log as `"create place_start"` strings.
    pub fn log(&self) -> Vec<String> {
        self.script()
            .calls
            .iter()
            .map(|call| format!("{} {}", format!("{:?}", call.op).to_lowercase(), call.id))
            .collect()
    }

    pub fn call(&self, op: Op, id: &str) -> Call {
        self.script()
            .calls
            .iter()
            .find(|call| call.op == op && call.id == id)
            .cloned()
            .unwrap_or_else(|| panic!("no {op:?} call for {id}"))
    }

    pub fn hints(&self) -> Vec<ImportHints> {
        self.script().hints.clone()
    }

    /// Every `replace_on_dependency_change` question so far, in order.
    pub fn dependency_questions(&self) -> Vec<DependencyQuestion> {
        self.script().questions.clone()
    }

    fn record(&self, call: Call) -> ProviderResult<()> {
        let mut script = self.script();
        let failure = script.failures.get(&(call.op, call.id.clone())).cloned();
        script.calls.push(call);
        match failure {
            Some(message) => Err(ProviderError::Other(
                anyhow::anyhow!("root cause").context(message),
            )),
            None => Ok(()),
        }
    }
}

#[async_trait]
impl Provider for FakeProvider {
    fn requires_replace(&self, kind: &str, prev_inputs: &Value, next_inputs: &Value) -> bool {
        self.replace_fields.get(kind).is_some_and(|fields| {
            fields
                .iter()
                .any(|f| prev_inputs.get(f) != next_inputs.get(f))
        })
    }

    fn replace_on_dependency_change(
        &self,
        kind: &str,
        dependency_kind: &str,
        prev_outputs: Option<&Value>,
        next_outputs: Option<&Value>,
    ) -> bool {
        self.script().questions.push(DependencyQuestion {
            kind: kind.to_owned(),
            dependency_kind: dependency_kind.to_owned(),
            prev: prev_outputs.cloned(),
            next: next_outputs.cloned(),
        });
        match self
            .replace_on_dependency
            .get(&(kind.to_owned(), dependency_kind.to_owned()))
        {
            None => false,
            Some(DependencyRule::Always) => true,
            Some(DependencyRule::WhenOutputDiffers(key)) => match (prev_outputs, next_outputs) {
                (Some(prev), Some(next)) => prev.get(key) != next.get(key),
                _ => false,
            },
        }
    }

    fn auth_requirement(&self, spec: &ResourceSpec) -> AuthRequirement {
        self.auth
            .get(&spec.kind)
            .cloned()
            .unwrap_or(AuthRequirement::ApiKey {
                scopes: vec![format!("{}:write", spec.kind)],
                cookie_fallback: false,
            })
    }

    fn delete_auth_requirement(&self, state: &ResourceState) -> AuthRequirement {
        self.delete_auth
            .get(&state.kind)
            .cloned()
            .unwrap_or(AuthRequirement::ApiKey {
                scopes: vec![format!("{}:delete", state.kind)],
                cookie_fallback: false,
            })
    }

    async fn create(&self, spec: &ResourceSpec, deps: &DependencyOutputs) -> ProviderResult<Value> {
        self.record(Call {
            op: Op::Create,
            id: spec.id.clone(),
            deps: deps.clone(),
            inputs: Some(spec.inputs.clone()),
            prev: None,
        })?;
        let mut script = self.script();
        let count = script.creations.entry(spec.id.clone()).or_insert(0);
        *count += 1;
        let default = json!({"remoteId": format!("{}#{count}", spec.id)});
        Ok(script
            .outputs
            .get(&(Op::Create, spec.id.clone()))
            .cloned()
            .unwrap_or(default))
    }

    async fn update(
        &self,
        spec: &ResourceSpec,
        prev: &ResourceState,
        deps: &DependencyOutputs,
    ) -> ProviderResult<Value> {
        self.record(Call {
            op: Op::Update,
            id: spec.id.clone(),
            deps: deps.clone(),
            inputs: Some(spec.inputs.clone()),
            prev: Some(prev.clone()),
        })?;
        Ok(self
            .script()
            .outputs
            .get(&(Op::Update, spec.id.clone()))
            .cloned()
            .unwrap_or_else(|| prev.outputs.clone()))
    }

    async fn delete(
        &self,
        prev: &ResourceState,
        deps: &DependencyOutputs,
    ) -> ProviderResult<DeleteOutcome> {
        self.record(Call {
            op: Op::Delete,
            id: prev.id.clone(),
            deps: deps.clone(),
            inputs: None,
            prev: Some(prev.clone()),
        })?;
        Ok(self
            .script()
            .delete_outcomes
            .get(&prev.id)
            .cloned()
            .unwrap_or(DeleteOutcome::Deleted))
    }

    async fn discover(
        &self,
        spec: &ResourceSpec,
        deps: &DependencyOutputs,
        hints: &ImportHints,
    ) -> ProviderResult<Option<RemoteResource>> {
        self.script().hints.push(hints.clone());
        self.record(Call {
            op: Op::Discover,
            id: spec.id.clone(),
            deps: deps.clone(),
            inputs: Some(spec.inputs.clone()),
            prev: None,
        })?;
        Ok(self.script().remote.get(&spec.id).cloned())
    }

    async fn read(
        &self,
        state: &ResourceState,
        deps: &DependencyOutputs,
    ) -> ProviderResult<Option<RemoteResource>> {
        self.record(Call {
            op: Op::Read,
            id: state.id.clone(),
            deps: deps.clone(),
            inputs: None,
            prev: Some(state.clone()),
        })?;
        Ok(self.script().remote.get(&state.id).cloned())
    }
}

/// An observer that asks the run to stop: once `after` resources have finished, or (with
/// [`StopAfter::checkpoints`]) once that many checkpoints were made. Records everything else.
pub struct StopAfter {
    finished: Option<usize>,
    checkpoints: Option<usize>,
    /// How often the engine asked.
    pub asked: usize,
    pub seen: RecordingObserver,
}

impl StopAfter {
    pub fn finished(resources: usize) -> Self {
        StopAfter {
            finished: Some(resources),
            checkpoints: None,
            asked: 0,
            seen: RecordingObserver::new(),
        }
    }

    pub fn checkpoints(checkpoints: usize) -> Self {
        StopAfter {
            finished: None,
            checkpoints: Some(checkpoints),
            asked: 0,
            seen: RecordingObserver::new(),
        }
    }
}

#[async_trait]
impl ApplyObserver for StopAfter {
    fn started(&mut self, event: &OperationEvent<'_>) {
        ApplyObserver::started(&mut self.seen, event);
    }

    fn finished(&mut self, event: &OperationEvent<'_>, result: &ResourceResult) {
        ApplyObserver::finished(&mut self.seen, event, result);
    }

    async fn checkpoint(&mut self, resources: &[ResourceState]) {
        self.seen.checkpoint(resources).await;
    }

    fn stop_requested(&mut self) -> Option<String> {
        self.asked += 1;
        let finished = self.seen.finished().len();
        let checkpoints = self.seen.checkpoints().len();
        let stop = self.finished.is_some_and(|after| finished >= after)
            || self.checkpoints.is_some_and(|after| checkpoints >= after);
        stop.then(|| "interrupted".to_owned())
    }
}

fn kind_of(id: &str) -> String {
    id.split('_').next().unwrap_or(id).to_owned()
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|id| (*id).to_owned()).collect()
}

/// A spec whose kind is the part of the id before the first `_`.
pub fn spec(id: &str, inputs: Value, depends_on: &[&str]) -> ResourceSpec {
    ResourceSpec {
        id: id.to_owned(),
        kind: kind_of(id),
        inputs,
        depends_on: ids(depends_on),
        order_after: Vec::new(),
    }
}

pub fn after(mut spec: ResourceSpec, order_after: &[&str]) -> ResourceSpec {
    spec.order_after = ids(order_after);
    spec
}

/// A state entry whose kind is the part of the id before the first `_`, without a record of the
/// dependency outputs it was applied against (as `import` writes it, or an engine from before
/// the record existed).
pub fn entry(id: &str, inputs: Value, outputs: Value, depends_on: &[&str]) -> ResourceState {
    ResourceState {
        id: id.to_owned(),
        kind: kind_of(id),
        inputs,
        outputs,
        depends_on: ids(depends_on),
        applied_dependencies: None,
    }
}

/// The state entry for `spec` with these outputs, without a record of dependency outputs. This
/// is what a successful apply leaves behind for a resource that has no hard dependencies; for
/// one that has, see [`applied_against`].
pub fn applied(spec: &ResourceSpec, outputs: Value) -> ResourceState {
    ResourceState {
        id: spec.id.clone(),
        kind: spec.kind.clone(),
        inputs: spec.inputs.clone(),
        outputs,
        depends_on: spec.depends_on.clone(),
        applied_dependencies: None,
    }
}

/// The state entry a successful apply of `spec` leaves behind when its hard dependencies had
/// these outputs (`(dependency id, outputs)`).
pub fn applied_against(
    spec: &ResourceSpec,
    outputs: Value,
    dependencies: &[(&str, Value)],
) -> ResourceState {
    recorded_against(applied(spec, outputs), dependencies)
}

/// `entry`, recorded as applied against these dependency outputs.
pub fn recorded_against(mut entry: ResourceState, dependencies: &[(&str, Value)]) -> ResourceState {
    entry.applied_dependencies = record_of(dependencies);
    entry
}

/// The record the engine keeps for these dependency outputs (`(dependency id, outputs)`): the
/// outputs keyed by dependency id, and nothing at all when there are no dependencies.
pub fn record_of(dependencies: &[(&str, Value)]) -> Option<BTreeMap<String, Value>> {
    if dependencies.is_empty() {
        return None;
    }
    Some(
        dependencies
            .iter()
            .map(|(id, outputs)| ((*id).to_owned(), outputs.clone()))
            .collect(),
    )
}

/// The outputs the fake provider gives the `n`th creation of `id`.
pub fn created(id: &str, n: u32) -> Value {
    json!({"remoteId": format!("{id}#{n}")})
}

/// The dependency ids a call was given, sorted.
pub fn dep_ids(call: &Call) -> Vec<&str> {
    call.deps.iter().map(|(id, _)| id.as_str()).collect()
}

pub fn sorted(mut state: Vec<ResourceState>) -> Vec<ResourceState> {
    state.sort_by(|a, b| a.id.cmp(&b.id));
    state
}
