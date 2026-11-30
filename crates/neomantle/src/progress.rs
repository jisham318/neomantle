//! Progress lines for `deploy`, `destroy`, `import` and `refresh`: one when a resource
//! operation starts, one when it ends. The same observer carries the Ctrl-C stop request to the
//! engine (see [`crate::interrupt`]).

use async_trait::async_trait;
use neomantle_core::DeleteOutcome;
use neomantle_engine::{ActionKind, ApplyObserver, Operation, OperationEvent, ResourceResult};

use crate::interrupt::{self, StopSignal};
use crate::render::{paint, sign};
use crate::term::{self, Style};

/// Prints progress to stderr.
pub struct Progress {
    style: Style,
    /// Also print resources that turned out unchanged.
    show_unchanged: bool,
    /// Set by the first Ctrl-C of an armed run.
    stop: StopSignal,
}

impl Progress {
    /// Reports to stderr and stops when this process is interrupted.
    pub fn new() -> Self {
        Self::with_stop(interrupt::signal())
    }

    pub fn with_stop(stop: StopSignal) -> Self {
        Progress {
            style: Style::current(),
            show_unchanged: term::verbose(),
            stop,
        }
    }
}

impl Default for Progress {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ApplyObserver for Progress {
    fn started(&mut self, event: &OperationEvent<'_>) {
        if let Some(line) = started_line(event, self.style) {
            term::eprint(&line);
        }
    }

    fn finished(&mut self, event: &OperationEvent<'_>, result: &ResourceResult) {
        if let Some(line) = finished_line(event, result, self.style, self.show_unchanged) {
            term::eprint(&line);
        }
    }

    /// Asked by the engine before each resource operation: after an interrupt, the operation
    /// that was in flight has finished and been checkpointed, and nothing new is started.
    fn stop_requested(&mut self) -> Option<String> {
        self.stop.stop_reason()
    }
}

pub fn started_line(event: &OperationEvent<'_>, style: Style) -> Option<String> {
    let verb = match event.operation {
        Operation::Create => "creating",
        Operation::Update => "updating",
        Operation::Replace => "replacing",
        Operation::Delete => "deleting",
        Operation::Import => "looking up",
        Operation::Refresh => "reading",
        Operation::Noop => return None,
    };
    Some(style.dim(&format!("  {}: {verb}...", event.id)))
}

pub fn finished_line(
    event: &OperationEvent<'_>,
    result: &ResourceResult,
    style: Style,
    show_unchanged: bool,
) -> Option<String> {
    let id = event.id;
    let line = |action: ActionKind, text: &str| {
        Some(paint(
            style,
            action,
            &format!("{} {id}: {text}", sign(action)),
        ))
    };
    match result {
        ResourceResult::Created => line(ActionKind::Create, "created"),
        ResourceResult::Updated if event.operation == Operation::Refresh => line(
            ActionKind::Update,
            "differs on Roblox; the state now records what Roblox has",
        ),
        ResourceResult::Updated => line(ActionKind::Update, "updated"),
        ResourceResult::Replaced => line(ActionKind::Replace, "replaced"),
        ResourceResult::Deleted(DeleteOutcome::Deleted) => line(ActionKind::Delete, "deleted"),
        ResourceResult::Deleted(DeleteOutcome::Retired(what)) => {
            line(ActionKind::Delete, &format!("retired ({what})"))
        }
        ResourceResult::Deleted(DeleteOutcome::Forgotten(why)) => {
            line(ActionKind::Delete, &format!("forgotten ({why})"))
        }
        ResourceResult::Imported => line(ActionKind::Create, "found"),
        ResourceResult::NotFound => Some(style.yellow(&format!(
            "? {id}: not found on Roblox; the next deploy creates it"
        ))),
        ResourceResult::Unchanged => {
            show_unchanged.then(|| style.dim(&format!("= {id}: unchanged")))
        }
        ResourceResult::Failed(error) => {
            Some(style.red(&format!("! {id}: {} failed: {error}", event.operation)))
        }
        ResourceResult::Skipped(reason) => Some(style.dim(&format!("· {id}: skipped ({reason})"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: &str, operation: Operation) -> OperationEvent<'_> {
        OperationEvent {
            id,
            kind: "kind",
            operation,
        }
    }

    fn finished(id: &str, operation: Operation, result: ResourceResult) -> Option<String> {
        finished_line(&event(id, operation), &result, Style::PLAIN, false)
    }

    #[test]
    fn the_stop_request_reaches_the_engine_through_the_observer() {
        let stop = StopSignal::new();
        let mut progress = Progress::with_stop(stop.clone());
        assert_eq!(progress.stop_requested(), None);
        stop.request();
        assert_eq!(
            progress.stop_requested().as_deref(),
            Some(interrupt::STOP_REASON)
        );
        // It stays requested: every later operation is skipped too.
        assert_eq!(progress.stop_requested().as_deref(), Some("interrupted"));
    }

    #[test]
    fn start_lines_name_the_operation() {
        let line = |operation| started_line(&event("place_start", operation), Style::PLAIN);
        assert_eq!(
            line(Operation::Create).as_deref(),
            Some("  place_start: creating...")
        );
        assert_eq!(
            line(Operation::Import).as_deref(),
            Some("  place_start: looking up...")
        );
        assert_eq!(line(Operation::Noop), None);
    }

    #[test]
    fn finish_lines_cover_every_result() {
        use Operation::*;
        let cases = [
            (
                finished("a", Create, ResourceResult::Created),
                Some("+ a: created"),
            ),
            (
                finished("a", Update, ResourceResult::Updated),
                Some("~ a: updated"),
            ),
            (
                finished("a", Replace, ResourceResult::Replaced),
                Some("-/+ a: replaced"),
            ),
            (
                finished("a", Delete, ResourceResult::Deleted(DeleteOutcome::Deleted)),
                Some("- a: deleted"),
            ),
            (
                finished(
                    "a",
                    Delete,
                    ResourceResult::Deleted(DeleteOutcome::Retired("taken off sale".to_owned())),
                ),
                Some("- a: retired (taken off sale)"),
            ),
            (
                finished(
                    "a",
                    Delete,
                    ResourceResult::Deleted(DeleteOutcome::Forgotten(
                        "Roblox cannot delete an asset".to_owned(),
                    )),
                ),
                Some("- a: forgotten (Roblox cannot delete an asset)"),
            ),
            (
                finished(
                    "a",
                    Create,
                    ResourceResult::Failed("HTTP 403: nope".to_owned()),
                ),
                Some("! a: create failed: HTTP 403: nope"),
            ),
            (
                finished(
                    "a",
                    Update,
                    ResourceResult::Skipped("dependency failed".to_owned()),
                ),
                Some("· a: skipped (dependency failed)"),
            ),
            (
                finished("a", Import, ResourceResult::Imported),
                Some("+ a: found"),
            ),
            (
                finished("a", Import, ResourceResult::NotFound),
                Some("? a: not found on Roblox; the next deploy creates it"),
            ),
            (
                finished("a", Refresh, ResourceResult::Updated),
                Some("~ a: differs on Roblox; the state now records what Roblox has"),
            ),
            (finished("a", Noop, ResourceResult::Unchanged), None),
        ];
        for (actual, expected) in cases {
            assert_eq!(actual.as_deref(), expected);
        }
        assert_eq!(
            finished_line(
                &event("a", Noop),
                &ResourceResult::Unchanged,
                Style::PLAIN,
                true
            )
            .as_deref(),
            Some("= a: unchanged")
        );
    }
}
