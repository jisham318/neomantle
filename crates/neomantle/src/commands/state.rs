//! `neomantle state download|upload`: copy the whole state file between the remote store and
//! the project directory. No environment is selected; every environment is in the one file.
//!
//! A copy replaces the destination as a whole, so it is refused when the destination already
//! holds a different state, unless `--force` is given: uploading a week-old local file would
//! otherwise silently roll every environment back.

use std::collections::BTreeSet;

use anyhow::{bail, Context};
use neomantle_config::{load_config, StateConfig};
use neomantle_engine::{LocalBackend, S3Backend, StateBackend, StateFile};

use super::Outcome;
use crate::cli::{StateArgs, StateCommand, StateTransferArgs};
use crate::context::{count, s3_config};
use crate::term::{self, Style};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Download,
    Upload,
}

impl Direction {
    fn verb(self) -> &'static str {
        match self {
            Direction::Download => "download",
            Direction::Upload => "upload",
        }
    }

    fn done(self) -> &'static str {
        match self {
            Direction::Download => "Downloaded",
            Direction::Upload => "Uploaded",
        }
    }
}

pub async fn run(args: &StateArgs) -> anyhow::Result<Outcome> {
    match &args.command {
        StateCommand::Download(args) => transfer(args, Direction::Download).await,
        StateCommand::Upload(args) => transfer(args, Direction::Upload).await,
    }
}

/// Whether two state files record the same thing, however their resources are ordered.
pub fn same_state(a: &StateFile, b: &StateFile) -> bool {
    match (a.to_yaml(), b.to_yaml()) {
        // The serialized form is the normal form: resources sorted by id.
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// What a transfer decided to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// The destination has no state yet.
    Create,
    /// The destination already holds exactly this state; nothing is written.
    Identical,
    /// The destination differs and `--force` was given.
    Overwrite,
    /// The destination differs; refused.
    Refuse,
}

pub fn decide(source: &StateFile, destination: Option<&StateFile>, force: bool) -> Decision {
    match destination {
        None => Decision::Create,
        Some(destination) if same_state(source, destination) => Decision::Identical,
        Some(_) if force => Decision::Overwrite,
        Some(_) => Decision::Refuse,
    }
}

/// One line per environment of either file: how many resources the source and the destination
/// record for it. `source_name` / `destination_name` are short labels (`local`, `remote`).
pub fn summary_lines(
    source: &StateFile,
    source_name: &str,
    destination: Option<&StateFile>,
    destination_name: &str,
) -> Vec<String> {
    let mut labels: BTreeSet<&str> = source.environments.keys().map(String::as_str).collect();
    if let Some(destination) = destination {
        labels.extend(destination.environments.keys().map(String::as_str));
    }
    let side = |file: Option<&StateFile>, label: &str| match file {
        None => "no state".to_owned(),
        Some(file) if !file.environments.contains_key(label) => "not there".to_owned(),
        Some(file) => count(file.resources(label).len(), "resource"),
    };
    let mut lines: Vec<String> = labels
        .into_iter()
        .map(|label| {
            let from = side(Some(source), label);
            let to = side(destination, label);
            let differs = match destination {
                Some(destination) => {
                    let sorted = |file: &StateFile| {
                        let mut resources = file.resources(label).to_vec();
                        resources.sort_by(|a, b| a.id.cmp(&b.id));
                        resources
                    };
                    source.environments.contains_key(label)
                        != destination.environments.contains_key(label)
                        || sorted(source) != sorted(destination)
                }
                None => true,
            };
            format!(
                "  {label}: {source_name} {from}, {destination_name} {to}{}",
                if differs { "" } else { " (identical)" }
            )
        })
        .collect();
    if lines.is_empty() {
        lines.push(format!("  (no environments in the {source_name} state)"));
    }
    lines
}

async fn transfer(args: &StateTransferArgs, direction: Direction) -> anyhow::Result<Outcome> {
    let loaded = load_config(&args.project)?;
    let StateConfig::Remote(remote) = &loaded.config.state else {
        term::note(&format!(
            "{} keeps its state in a local file, so there is nothing to {}. This command is for \
             projects with `state: {{ remote: ... }}`.",
            loaded.config_path.display(),
            direction.verb()
        ));
        return Ok(Outcome::Success);
    };
    let remote = S3Backend::new(s3_config(remote)).context("cannot use the remote state")?;
    let local = LocalBackend::new(&loaded.project_dir, args.key.as_deref());

    let (source, source_name, destination, destination_name): (
        &dyn StateBackend,
        &str,
        &dyn StateBackend,
        &str,
    ) = match direction {
        Direction::Download => (&remote, "remote", &local, "local"),
        Direction::Upload => (&local, "local", &remote, "remote"),
    };

    let Some(file) = source.load().await? else {
        match direction {
            Direction::Download => bail!("there is no state at {} yet", source.location()),
            Direction::Upload => bail!(
                "there is no local state file at {} to upload",
                source.location()
            ),
        }
    };
    // Held from the comparison to the write, where the destination can be locked at all.
    destination.lock().await?;
    let existing = match destination.load().await {
        Ok(existing) => existing,
        // A destination that cannot even be read (a damaged file) is what --force is for.
        Err(error) if args.force => {
            term::warn(&format!(
                "the {destination_name} state cannot be read and is replaced (--force): {error}"
            ));
            None
        }
        Err(error) => {
            return Err(anyhow::Error::new(error).context(format!(
                "cannot compare with the {destination_name} state (pass --force to replace it \
                 without looking)"
            )))
        }
    };
    let decision = decide(&file, existing.as_ref(), args.force);

    term::note(&format!(
        "Environments ({source_name}: {}, {destination_name}: {}):",
        source.location(),
        destination.location()
    ));
    for line in summary_lines(&file, source_name, existing.as_ref(), destination_name) {
        term::note(&line);
    }

    match decision {
        Decision::Refuse => {
            term::error(&format!(
                "{} already holds a different state, and a {} replaces all of it with what {} \
                 has (see above). Nothing was changed. Pass --force to overwrite it.",
                destination.location(),
                direction.verb(),
                source.location()
            ));
            return Ok(Outcome::Failure);
        }
        Decision::Identical => {
            term::note(&format!(
                "{} already holds the same state as {}; nothing to {}.",
                destination.location(),
                source.location(),
                direction.verb()
            ));
            return Ok(Outcome::Success);
        }
        Decision::Create | Decision::Overwrite => {}
    }

    destination.save(&file).await?;
    term::eprint(&Style::current().bold(&format!(
        "{} {} ({}) to {}{}",
        direction.done(),
        source.location(),
        count(file.environments.len(), "environment"),
        destination.location(),
        if decision == Decision::Overwrite {
            ", replacing the different state that was there (--force)"
        } else {
            ""
        }
    )));
    Ok(Outcome::Success)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;
    use crate::context::test_support::state;

    /// A state file with `n` resources in each named environment.
    fn file(environments: &[(&str, usize)]) -> StateFile {
        let mut file = StateFile::new();
        for (label, n) in environments {
            let resources = (0..*n)
                .map(|i| {
                    state(
                        &format!("thing_{i}"),
                        "thing",
                        json!({}),
                        json!({"remoteId": i}),
                    )
                })
                .collect();
            file.set_resources(label, resources);
        }
        file
    }

    #[test]
    fn a_different_destination_is_only_overwritten_with_force() {
        let week_old = file(&[("staging", 3), ("production", 2)]);
        let current = file(&[("staging", 8), ("production", 2)]);

        assert_eq!(decide(&week_old, None, false), Decision::Create);
        assert_eq!(decide(&week_old, None, true), Decision::Create);
        assert_eq!(decide(&week_old, Some(&current), false), Decision::Refuse);
        assert_eq!(decide(&week_old, Some(&current), true), Decision::Overwrite);
        // The same state is never a conflict, and --force does not make it a write.
        assert_eq!(
            decide(&current, Some(&current.clone()), false),
            Decision::Identical
        );
        assert_eq!(
            decide(&current, Some(&current.clone()), true),
            Decision::Identical
        );
    }

    #[test]
    fn the_same_resources_in_another_order_are_the_same_state() {
        let a = file(&[("staging", 3)]);
        let mut b = a.clone();
        b.environments
            .get_mut("staging")
            .unwrap()
            .resources
            .reverse();
        assert!(same_state(&a, &b));
        assert_eq!(decide(&a, Some(&b), false), Decision::Identical);

        // One changed output is a different state, with the same counts.
        let mut c = a.clone();
        c.environments.get_mut("staging").unwrap().resources[0].outputs = json!({"remoteId": 99});
        assert!(!same_state(&a, &c));
        assert_eq!(decide(&a, Some(&c), false), Decision::Refuse);
    }

    #[test]
    fn the_summary_has_a_line_per_environment_of_either_side() {
        let local = file(&[("staging", 3), ("production", 2), ("preview", 1)]);
        let remote = file(&[("staging", 8), ("production", 2), ("old", 4)]);
        assert_eq!(
            summary_lines(&local, "local", Some(&remote), "remote"),
            vec![
                "  old: local not there, remote 4 resources",
                "  preview: local 1 resource, remote not there",
                "  production: local 2 resources, remote 2 resources (identical)",
                "  staging: local 3 resources, remote 8 resources",
            ]
        );
        assert_eq!(
            summary_lines(&remote, "remote", None, "local"),
            vec![
                "  old: remote 4 resources, local no state",
                "  production: remote 2 resources, local no state",
                "  staging: remote 8 resources, local no state",
            ]
        );
        assert_eq!(
            summary_lines(&StateFile::new(), "local", None, "remote"),
            vec!["  (no environments in the local state)"]
        );
    }
}
