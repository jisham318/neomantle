//! `neomantle refresh`: re-read the resources in the state from Roblox and save what differs.

use neomantle_engine::{refresh, ApplyReport};

use super::{engine_outcome, finish_session, Outcome};
use crate::cli::RefreshArgs;
use crate::context::{self, count};
use crate::interrupt;
use crate::progress::Progress;
use crate::term::{self, Style};

/// `Refreshed 8 resources: 1 updated in the state, 7 unchanged.` Resources that were not read
/// (a run that was stopped) are not counted as refreshed.
pub fn summary_line(report: &ApplyReport) -> String {
    let counts = report.counts();
    let mut summary = format!(
        "Refreshed {}: {} updated in the state, {} unchanged",
        count(report.results.len() - counts.skipped, "resource"),
        counts.updated,
        counts.unchanged
    );
    if counts.failed > 0 {
        summary.push_str(&format!(
            ", {} could not be read (their state is kept as it was)",
            counts.failed
        ));
    }
    if counts.skipped > 0 {
        summary.push_str(&format!(
            ", {} not read (their state is kept as it was)",
            counts.skipped
        ));
    }
    summary.push('.');
    summary
}

pub async fn run(args: &RefreshArgs) -> anyhow::Result<Outcome> {
    let Some(project) = context::load(&args.project)? else {
        return Ok(Outcome::Success);
    };
    let label = &project.environment_label;
    let roblox = context::connect(&project, false)?;
    let mut session = context::open_session(&project).await?;
    let mut resources = session.resources();
    if resources.is_empty() {
        term::note(&format!(
            "Environment `{label}` has no state in {}; nothing to refresh.",
            session.backend().location()
        ));
        return Ok(Outcome::Success);
    }

    term::blank();
    let mut progress = Progress::new();
    // Ctrl-C from here on lets the read in flight finish and be saved (see `crate::interrupt`).
    let armed = interrupt::signal().arm();
    let report = refresh(
        &mut resources,
        &roblox.provider,
        &mut session.observe(&mut progress),
    )
    .await;
    let saved = finish_session(&mut session).await;
    drop(armed);

    let style = Style::current();
    term::blank();
    for (resource, error) in report.failures() {
        term::eprint(&style.red(&format!("{} could not be read: {error}", resource.id)));
    }
    term::eprint(&style.bold(&summary_line(&report)));
    Ok(engine_outcome(
        report.succeeded(),
        saved,
        &report,
        "neomantle refresh",
    ))
}

#[cfg(test)]
mod tests {
    use neomantle_engine::{Operation, ResourceReport, ResourceResult};

    use super::*;

    fn report(results: Vec<ResourceResult>) -> ApplyReport {
        ApplyReport {
            results: results
                .into_iter()
                .enumerate()
                .map(|(i, result)| ResourceReport {
                    id: format!("thing_{i}"),
                    kind: "thing".to_owned(),
                    operation: Operation::Refresh,
                    result,
                })
                .collect(),
            ..ApplyReport::default()
        }
    }

    #[test]
    fn the_summary_counts_only_what_was_read() {
        assert_eq!(
            summary_line(&report(vec![
                ResourceResult::Updated,
                ResourceResult::Unchanged,
                ResourceResult::Unchanged,
            ])),
            "Refreshed 3 resources: 1 updated in the state, 2 unchanged."
        );
        assert_eq!(
            summary_line(&report(vec![
                ResourceResult::Unchanged,
                ResourceResult::Failed("HTTP 500".to_owned()),
                ResourceResult::Skipped(interrupt::STOP_REASON.to_owned()),
                ResourceResult::Skipped(interrupt::STOP_REASON.to_owned()),
            ])),
            "Refreshed 2 resources: 0 updated in the state, 1 unchanged, 1 could not be read \
             (their state is kept as it was), 2 not read (their state is kept as it was)."
        );
    }
}
