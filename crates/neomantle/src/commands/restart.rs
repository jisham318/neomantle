//! `neomantle restart`: restart the servers of the environment's experience.

use anyhow::{bail, Context};

use super::Outcome;
use crate::cli::RestartArgs;
use crate::context;
use crate::postdeploy::{describe_restart, restart_request};
use crate::term;

pub async fn run(args: &RestartArgs) -> anyhow::Result<Outcome> {
    let Some(project) = context::load(&args.project)? else {
        return Ok(Outcome::Success);
    };
    let label = &project.environment_label;
    let roblox = context::connect(&project, false)?;
    let (resources, location) = context::read_state(&project).await?;
    let Some(universe_id) = context::universe_id(&resources) else {
        bail!(
            "environment `{label}` has no experience in its state ({location}), so there is \
             nothing to restart. Deploy or import it first"
        );
    };

    // `closeAllVersions` and `bleedOffMinutes` come from the config's `restartServers` block;
    // the command line wins for the bleed-off time.
    let request = restart_request(project.restart_servers.as_ref(), args.bleed_off_minutes);
    term::note(&format!(
        "Restarting servers of experience {universe_id} ({})...",
        describe_restart(&request)
    ));
    roblox
        .client
        .restart_servers(universe_id, &request)
        .await
        .context("could not restart servers")?;
    term::note("Restart requested.");
    Ok(Outcome::Success)
}
