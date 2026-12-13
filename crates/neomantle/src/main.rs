//! The `neomantle` command-line tool. See docs/DESIGN.md section 8.
//!
//! Exit codes: 0 success (including "no environment for this branch"), 1 failure, 2 usage
//! error (clap's), 130 interrupted (see [`interrupt`]).

use std::io::IsTerminal;
use std::process::ExitCode;

use clap::Parser;

mod auth;
mod cli;
mod codegen;
mod commands;
mod context;
mod credentials;
mod envfile;
mod interrupt;
mod outputs;
mod postdeploy;
mod progress;
mod render;
mod term;

use commands::Outcome;
use interrupt::Ended;

const EXIT_FAILURE: u8 = 1;
const EXIT_INTERRUPTED: u8 = 130;

/// What to say when a run is abandoned where it stands. Nothing here promises a recovery that
/// does not exist: `refresh` only re-reads resources that are already in the state, so it cannot
/// find one that Roblox created and the state never recorded.
fn abort_message(in_flight: bool) -> &'static str {
    if in_flight {
        "aborted. Operations that had finished are recorded in the state. The one that was in \
         flight may or may not have reached Roblox and is not recorded: if it was creating \
         something, check the experience before deploying again, because the next deploy would \
         create it a second time."
    } else {
        "interrupted."
    }
}

fn main() -> ExitCode {
    let cli = cli::Cli::parse();

    let no_color_env = std::env::var("NO_COLOR").ok();
    let color = term::decide_color(
        cli.global.no_color,
        no_color_env.as_deref(),
        std::io::stderr().is_terminal(),
    );
    term::init(color, cli.global.verbose);

    // Before the runtime starts its threads: this changes the process environment.
    match envfile::load(&cli.global.env_file) {
        Ok(set) => log::debug!("--env-file set {set} environment variable(s)"),
        Err(error) => {
            term::error_chain(&error);
            return ExitCode::from(EXIT_FAILURE);
        }
    }

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            term::error(&format!("cannot start the async runtime: {error}"));
            return ExitCode::from(EXIT_FAILURE);
        }
    };

    // Everything a command holds (notably the state lock) is dropped when its future is, so
    // an aborted run does not leave the state locked.
    let code = runtime.block_on(async {
        let signal = interrupt::signal();
        let mut interrupts = interrupt::listen();
        let ended = interrupt::drive(commands::run(&cli), &signal, &mut interrupts, || {
            term::note(interrupt::STOPPING_MESSAGE);
        })
        .await;
        match ended {
            Ended::Finished(Ok(Outcome::Success)) => 0,
            Ended::Finished(Ok(Outcome::Failure)) => EXIT_FAILURE,
            Ended::Finished(Ok(Outcome::Interrupted)) => EXIT_INTERRUPTED,
            Ended::Finished(Err(error)) => {
                term::error_chain(&error);
                EXIT_FAILURE
            }
            Ended::Aborted { in_flight } => {
                term::error(abort_message(in_flight));
                EXIT_INTERRUPTED
            }
        }
    });
    // Do not wait for anything still running on the runtime (a blocked read of stdin).
    runtime.shutdown_background();
    ExitCode::from(code)
}
