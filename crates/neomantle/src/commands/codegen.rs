//! `neomantle codegen`: generate Luau (with optional `.d.ts`) or JSON mappings of resource
//! labels to Roblox IDs from the saved state. No Roblox calls.

use anyhow::bail;
use neomantle_config::{CodegenFormat, CodegenSection};

use super::Outcome;
use crate::cli::CodegenArgs;
use crate::{codegen, context};

pub async fn run(args: &CodegenArgs) -> anyhow::Result<Outcome> {
    let Some(project) = context::load_filtered(&args.project, Some(&[]))? else {
        return Ok(Outcome::Success);
    };
    let (resources, location) = context::read_state(&project).await?;
    if resources.is_empty() {
        bail!(
            "environment `{label}` has no state in {location}, so there are no IDs to generate. \
             Run `neomantle deploy -e {label}` to create the experience, or `neomantle import -e \
             {label} --experience-id <ID>` to adopt an existing one",
            label = project.environment_label
        );
    }

    let has_cli_overrides =
        args.format.is_some() || args.dts || !args.include.is_empty() || args.output.is_some();

    if !has_cli_overrides && !project.codegen.is_empty() {
        codegen::run_configured(&project, &resources)?;
        return Ok(Outcome::Success);
    }

    let format = args
        .format
        .map(CodegenFormat::from)
        .or_else(|| args.output.as_deref().and_then(CodegenFormat::from_path))
        .unwrap_or(CodegenFormat::Luau);

    let include: Vec<CodegenSection> = args.include.iter().copied().map(Into::into).collect();
    let sections = codegen::resolve_sections(if include.is_empty() {
        None
    } else {
        Some(&include)
    });

    let ids = codegen::ResourceIds::from_resources(&resources);
    codegen::generate_one(
        &ids,
        &project.environment_label,
        format,
        args.dts,
        &sections,
        args.output.as_deref(),
    )?;
    Ok(Outcome::Success)
}
