//! `neomantle outputs`: the ids of the deployed resources, from the saved state. No Roblox
//! calls.

use anyhow::bail;

use super::Outcome;
use crate::cli::{OutputsArgs, OutputsFormat};
use crate::{context, outputs, term};

pub async fn run(args: &OutputsArgs) -> anyhow::Result<Outcome> {
    let Some(project) = context::load(&args.project)? else {
        return Ok(Outcome::Success);
    };
    let (resources, location) = context::read_state(&project).await?;
    if resources.is_empty() {
        bail!(
            "environment `{label}` has no state in {location}, so there are no outputs. Run \
             `neomantle deploy -e {label}` to create the experience, or `neomantle import -e \
             {label} --experience-id <ID>` to adopt an existing one",
            label = project.environment_label
        );
    }
    let text = match args.format {
        OutputsFormat::Json => outputs::to_json(&outputs::grouped(&resources))?,
        OutputsFormat::Yaml => outputs::to_yaml(&outputs::grouped(&resources))?,
        OutputsFormat::Raw => outputs::to_json(&outputs::raw(&resources))?,
    };
    term::write_output(&text, args.output.as_deref())?;
    Ok(Outcome::Success)
}
