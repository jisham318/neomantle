//! `neomantle destroy`: delete or retire everything the environment's state records.

use std::io::{BufRead, IsTerminal};

use neomantle_engine::destroy;

use super::deploy::report_outcome;
use super::plan::plan_text;
use super::{engine_outcome, finish_session, Outcome};
use crate::auth;
use crate::cli::DestroyArgs;
use crate::context::{self, count};
use crate::interrupt;
use crate::progress::Progress;
use crate::term::{self, Style};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirmation {
    Confirmed,
    Declined,
    /// No `--yes` and nobody to ask.
    NoTerminal,
}

/// Only an explicit yes counts; anything else, including just pressing Enter, declines.
pub fn is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// `ask` is only called when there is a terminal and `--yes` was not given. It returns the
/// line that was typed, or `None` when stdin ended.
pub fn confirm(
    yes: bool,
    stdin_is_tty: bool,
    ask: impl FnOnce() -> Option<String>,
) -> Confirmation {
    if yes {
        Confirmation::Confirmed
    } else if !stdin_is_tty {
        Confirmation::NoTerminal
    } else if ask().is_some_and(|answer| is_yes(&answer)) {
        Confirmation::Confirmed
    } else {
        Confirmation::Declined
    }
}

fn ask_on_terminal(question: &str) -> Option<String> {
    term::prompt(question);
    let mut answer = String::new();
    match std::io::stdin().lock().read_line(&mut answer) {
        Ok(read) if read > 0 => Some(answer),
        _ => None,
    }
}

/// [`confirm`] on the real terminal. Waiting for the answer blocks a thread for as long as the
/// person takes, so it is done on the blocking pool, not on a runtime worker: the interrupt
/// handler and everything else keep running meanwhile.
async fn confirm_on_terminal(yes: bool, question: String) -> Confirmation {
    let stdin_is_tty = std::io::stdin().is_terminal();
    if yes || !stdin_is_tty {
        return confirm(yes, stdin_is_tty, || None);
    }
    let answer = tokio::task::spawn_blocking(move || ask_on_terminal(&question))
        .await
        .unwrap_or(None);
    confirm(false, true, || answer)
}

pub async fn run(args: &DestroyArgs) -> anyhow::Result<Outcome> {
    let Some(project) = context::load(&args.project)? else {
        return Ok(Outcome::Success);
    };
    let label = &project.environment_label;
    let roblox = context::connect(&project, false)?;

    // Lock and load first: what is previewed and confirmed below is then exactly what gets
    // destroyed. (Previewing an unlocked read and locking only after the answer would let a
    // deploy finish in between, and its new resources would be destroyed unseen.) The lock is
    // held while the question is open; another run for this state is refused meanwhile.
    let mut session = context::open_session(&project).await?;
    let mut resources = session.resources();
    if resources.is_empty() {
        term::note(&format!(
            "Environment `{label}` has no state in {}; nothing to destroy.",
            session.backend().location()
        ));
        return Ok(Outcome::Success);
    }
    let plan = neomantle_engine::plan(&[], &resources, &roblox.provider)?;
    let auth = auth::check_plan(
        &roblox.client,
        &plan,
        context::universe_id(&resources),
        project.owner.group_id(),
    )
    .await;
    let style = Style::current();
    term::blank();
    term::eprint(&style.bold(&format!(
        "Destroying environment `{label}` deletes or retires {}:",
        count(resources.len(), "resource")
    )));
    term::eprint(&plan_text(&plan, &auth, style));
    term::blank();

    let question = format!(
        "Destroy {} of environment `{label}`? This cannot be undone. [y/N] ",
        count(resources.len(), "resource")
    );
    match confirm_on_terminal(args.yes, question).await {
        Confirmation::Confirmed => {}
        Confirmation::Declined => {
            term::note("Not confirmed; nothing was changed.");
            return Ok(Outcome::Failure);
        }
        Confirmation::NoTerminal => {
            term::error(&format!(
                "destroying environment `{label}` needs confirmation, and there is no terminal to \
                 ask on. Pass --yes to confirm. Nothing was changed."
            ));
            return Ok(Outcome::Failure);
        }
    }

    let universe_id = context::universe_id(&resources);
    let mut progress = Progress::new();
    // Ctrl-C from here on finishes the delete in flight and records it (see `crate::interrupt`).
    let armed = interrupt::signal().arm();
    let report = destroy(
        &mut resources,
        &roblox.provider,
        &mut session.observe(&mut progress),
    )
    .await;
    let saved = finish_session(&mut session).await;
    drop(armed);

    let succeeded = report_outcome(
        "Destroyed",
        "Destroy failed",
        "Destroy interrupted",
        &report,
    );
    if !resources.is_empty() {
        term::note(&format!(
            "{} {} in the state{}",
            count(resources.len(), "resource"),
            if resources.len() == 1 {
                "was not removed and stays"
            } else {
                "were not removed and stay"
            },
            // An interrupted run says how to continue itself (see `engine_outcome`).
            if report.failures().next().is_some() {
                "; fix the cause and run destroy again."
            } else {
                "."
            }
        ));
    } else if let Some(universe_id) = universe_id {
        term::note(&format!(
            "The experience itself (universe {universe_id}) still exists on Roblox, which has no \
             way to delete one; neomantle no longer tracks it."
        ));
    }
    Ok(engine_outcome(
        succeeded,
        saved,
        &report,
        "neomantle destroy",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_explicit_yes_confirms() {
        for yes in ["y", "Y", "yes", "YES", "  yes \r\n", "y\n"] {
            assert!(is_yes(yes), "{yes:?}");
        }
        for no in ["", "\n", "n", "no", "yep", "staging", "y es", "true", "1"] {
            assert!(!is_yes(no), "{no:?}");
        }
    }

    #[test]
    fn confirmation_rules() {
        let never = || -> Option<String> { panic!("must not ask") };
        // --yes never asks, terminal or not.
        assert_eq!(confirm(true, false, never), Confirmation::Confirmed);
        assert_eq!(confirm(true, true, never), Confirmation::Confirmed);
        // Without a terminal there is nobody to ask.
        assert_eq!(confirm(false, false, never), Confirmation::NoTerminal);
        // On a terminal the answer decides; end of input declines.
        assert_eq!(
            confirm(false, true, || Some("y\n".to_owned())),
            Confirmation::Confirmed
        );
        assert_eq!(
            confirm(false, true, || Some("\n".to_owned())),
            Confirmation::Declined
        );
        assert_eq!(confirm(false, true, || None), Confirmation::Declined);
    }
}
