//! `neomantle import`: adopt an existing experience into the state without changing it.

use std::collections::{BTreeMap, HashSet};

use anyhow::bail;
use neomantle_core::{ImportHints, ResourceId, ResourceSpec, ResourceState};
use neomantle_engine::import;

use super::Outcome;
use crate::cli::ImportArgs;
use crate::context::{self, count};
use crate::progress::Progress;
use crate::term::{self, Style};

/// What a forced re-import makes of the state that is already there.
#[derive(Debug, Clone, PartialEq)]
pub struct Reimport {
    /// The environment's new state.
    pub resources: Vec<ResourceState>,
    /// `Some((old, new))` when the old state was of another experience (or of none): nothing
    /// in it describes the experience being imported, so all of it was replaced.
    pub other_experience: Option<(Option<u64>, Option<u64>)>,
    /// Entries kept from the old state: resources the config still has and the lookup did not
    /// find. In the order of the config.
    pub carried_over: Vec<ResourceId>,
    /// Entries of the old state that are gone: neither in the config nor found. In the order of
    /// the old state.
    pub dropped: Vec<ResourceId>,
}

/// Combines what a forced import found with the state it replaces.
///
/// `import` cannot find everything: Roblox has no way to look up an uploaded asset, a place
/// file's version, the icon or the thumbnails by what the config says about them. Their ids and
/// file hashes exist only in the state, so replacing the state with just what was found would
/// make the next deploy upload every asset again under a new id and republish every place. When
/// the old state is of the same experience (the same `universeId`), the old entry is therefore
/// kept for every desired resource that was not found. Old entries of resources the config no
/// longer has are dropped, as before. When the experience differs, nothing is carried over.
pub fn reimport(
    existing: &[ResourceState],
    found: Vec<ResourceState>,
    desired: &[ResourceSpec],
) -> Reimport {
    let old_universe = context::universe_id(existing);
    let new_universe = context::universe_id(&found);
    let same_experience = old_universe.is_some() && old_universe == new_universe;

    let mut resources = found;
    let mut carried_over = Vec::new();
    if same_experience {
        let found_ids: HashSet<ResourceId> = resources.iter().map(|r| r.id.clone()).collect();
        for spec in desired {
            if found_ids.contains(&spec.id) || carried_over.contains(&spec.id) {
                continue;
            }
            if let Some(entry) = existing.iter().find(|entry| entry.id == spec.id) {
                resources.push(entry.clone());
                carried_over.push(spec.id.clone());
            }
        }
    }
    let kept: HashSet<&str> = resources.iter().map(|r| r.id.as_str()).collect();
    let mut dropped: Vec<ResourceId> = Vec::new();
    for entry in existing {
        if !kept.contains(entry.id.as_str()) && !dropped.contains(&entry.id) {
            dropped.push(entry.id.clone());
        }
    }
    Reimport {
        resources,
        other_experience: (!same_experience && !existing.is_empty())
            .then_some((old_universe, new_universe)),
        carried_over,
        dropped,
    }
}

/// What to tell the user about a forced re-import, one entry per line to print. Empty when
/// there was no state to replace.
pub fn reimport_notes(outcome: &Reimport, replaced: usize) -> Vec<String> {
    let mut notes = Vec::new();
    if replaced == 0 {
        return notes;
    }
    let universe = |id: Option<u64>| id.map_or("no experience".to_owned(), |id| id.to_string());
    if let Some((old, new)) = outcome.other_experience {
        notes.push(format!(
            "The previous state was of another experience ({}, now {}): everything in it ({}) \
             was replaced, nothing was carried over.",
            universe(old),
            universe(new),
            count(replaced, "resource")
        ));
        return notes;
    }
    if !outcome.carried_over.is_empty() {
        notes.push(format!(
            "Kept from the previous state ({}; the lookup cannot find these on Roblox, or did \
             not, and the next deploy does not create them again):",
            outcome.carried_over.len()
        ));
        notes.extend(outcome.carried_over.iter().map(|id| format!("  = {id}")));
    }
    if !outcome.dropped.is_empty() {
        notes.push(format!(
            "Dropped from the state ({}; no longer in the config and not found, so neomantle no \
             longer tracks them; they stay on Roblox):",
            outcome.dropped.len()
        ));
        notes.extend(outcome.dropped.iter().map(|id| format!("  - {id}")));
    }
    notes
}

/// The `--place` pairs as a map, checked against the place labels of the config.
pub fn place_hints<'a>(
    pairs: &[(String, u64)],
    known_labels: impl IntoIterator<Item = &'a String>,
) -> anyhow::Result<BTreeMap<String, u64>> {
    let known: Vec<&String> = known_labels.into_iter().collect();
    let mut hints = BTreeMap::new();
    for (label, id) in pairs {
        if !known.contains(&label) {
            bail!(
                "--place {label}={id}: the config has no place labelled `{label}` (places: {})",
                if known.is_empty() {
                    "none".to_owned()
                } else {
                    known
                        .iter()
                        .map(|l| l.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            );
        }
        if let Some(previous) = hints.insert(label.clone(), *id) {
            if previous != *id {
                bail!("--place {label} was given twice with different ids ({previous} and {id})");
            }
        }
    }
    Ok(hints)
}

pub async fn run(args: &ImportArgs) -> anyhow::Result<Outcome> {
    let Some(project) = context::load(&args.project)? else {
        return Ok(Outcome::Success);
    };
    let label = &project.environment_label;
    let desired = context::desired(&project)?;
    let place_ids = place_hints(
        &args.places,
        project.target.places.iter().flat_map(|p| p.keys()),
    )?;
    let roblox = context::connect(&project, false)?;

    let mut session = context::open_session(&project).await?;
    let location = session.backend().location();
    let existing = session.resources();
    if !existing.is_empty() && !args.force {
        bail!(
            "environment `{label}` already has state ({} in {location}). An import replaces it; \
             pass --force if that is what you want",
            count(existing.len(), "resource")
        );
    }

    let hints = ImportHints {
        experience_id: args.experience_id,
        place_ids,
        assume_files_current: args.assume_files_current,
    };
    term::blank();
    term::note(&format!(
        "Looking up {} of experience {} on Roblox (nothing is changed there):",
        count(desired.len(), "resource"),
        args.experience_id
    ));
    let mut progress = Progress::new();
    let found = match import(&desired, &roblox.provider, &hints, &mut progress).await {
        Ok(found) => found,
        Err(error) => {
            term::blank();
            term::error(&error.to_string());
            term::note(
                "The import was abandoned and the state was not changed: recording a resource as \
                 missing when it only could not be looked up would make the next deploy create a \
                 duplicate.",
            );
            return Ok(Outcome::Failure);
        }
    };
    term::blank();
    if found.is_empty() {
        term::error(&format!(
            "nothing was found, not even experience {}. The state was not changed.",
            args.experience_id
        ));
        return Ok(Outcome::Failure);
    }

    let found_count = found.len();
    let outcome = reimport(&existing, found, &desired);
    session.save(&outcome.resources).await?;
    if !project.codegen.is_empty() && !outcome.resources.is_empty() {
        crate::codegen::run_configured(&project, &outcome.resources)?;
    }
    term::eprint(&Style::current().bold(&format!(
        "Imported {found_count} of {} into environment `{label}` ({location}).",
        count(desired.len(), "resource")
    )));
    for note in reimport_notes(&outcome, existing.len()) {
        term::note(&note);
    }
    // What the next deploy creates: desired, and neither found nor kept from the old state.
    let missing = desired
        .iter()
        .filter(|spec| !outcome.resources.iter().any(|entry| entry.id == spec.id))
        .count();
    if missing > 0 {
        term::note(&if missing == 1 {
            "1 resource was not found on Roblox; the next deploy creates it.".to_owned()
        } else {
            format!("{missing} resources were not found on Roblox; the next deploy creates them.")
        });
    }
    term::note(&format!(
        "Run `neomantle plan -e {label}` to see what the first deploy would change."
    ));
    Ok(Outcome::Success)
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;
    use crate::context::test_support::state;

    fn spec(id: &str, kind: &str) -> ResourceSpec {
        serde_json::from_value(json!({"id": id, "kind": kind, "inputs": {}})).unwrap()
    }

    fn experience(universe_id: u64) -> ResourceState {
        state(
            "experience_singleton",
            "experience",
            json!({}),
            json!({"universeId": universe_id, "startPlaceId": 2}),
        )
    }

    fn entry(id: &str, kind: &str, outputs: Value) -> ResourceState {
        state(id, kind, json!({"fileHash": "00ff"}), outputs)
    }

    fn ids(resources: &[ResourceState]) -> Vec<&str> {
        let mut ids: Vec<&str> = resources.iter().map(|r| r.id.as_str()).collect();
        ids.sort_unstable();
        ids
    }

    /// The config: an experience with a start place, its file, an icon, an asset and a pass.
    fn desired() -> Vec<ResourceSpec> {
        vec![
            spec("experience_singleton", "experience"),
            spec("place_start", "place"),
            spec("placeFile_start", "placeFile"),
            spec("experienceIcon_singleton", "experienceIcon"),
            spec("asset_logo.png", "asset"),
            spec("gamePass_vip", "gamePass"),
            spec("gamePass_new", "gamePass"),
        ]
    }

    /// The state a deploy left behind, including a pass that has since left the config.
    fn old_state(universe_id: u64) -> Vec<ResourceState> {
        vec![
            experience(universe_id),
            entry("place_start", "place", json!({"placeId": 2})),
            entry("placeFile_start", "placeFile", json!({"version": 7})),
            entry(
                "experienceIcon_singleton",
                "experienceIcon",
                json!({"iconAssetId": 40}),
            ),
            entry("asset_logo.png", "asset", json!({"assetId": 6})),
            entry("gamePass_vip", "gamePass", json!({"gamePassId": 3})),
            entry("gamePass_retired", "gamePass", json!({"gamePassId": 9})),
        ]
    }

    /// What `discover` can find: the experience, the place and the pass. Never the place
    /// file, the icon or the asset.
    fn found(universe_id: u64) -> Vec<ResourceState> {
        vec![
            experience(universe_id),
            entry("place_start", "place", json!({"placeId": 2})),
            entry(
                "gamePass_vip",
                "gamePass",
                json!({"gamePassId": 3, "fresh": true}),
            ),
        ]
    }

    #[test]
    fn a_forced_reimport_of_the_same_experience_keeps_what_cannot_be_rediscovered() {
        let old = old_state(4000000001);
        let outcome = reimport(&old, found(4000000001), &desired());

        assert_eq!(outcome.other_experience, None);
        assert_eq!(
            outcome.carried_over,
            vec![
                "placeFile_start",
                "experienceIcon_singleton",
                "asset_logo.png"
            ]
        );
        assert_eq!(outcome.dropped, vec!["gamePass_retired"]);
        assert_eq!(
            ids(&outcome.resources),
            vec![
                "asset_logo.png",
                "experienceIcon_singleton",
                "experience_singleton",
                "gamePass_vip",
                "placeFile_start",
                "place_start",
            ]
        );
        // The carried-over entries are the old ones, ids and hashes included: the next deploy
        // has nothing to upload again.
        let get = |id: &str| outcome.resources.iter().find(|r| r.id == id).unwrap();
        assert_eq!(get("asset_logo.png"), &old[4]);
        assert_eq!(get("placeFile_start"), &old[2]);
        assert_eq!(get("experienceIcon_singleton"), &old[3]);
        // What was found wins over the old entry of the same id.
        assert_eq!(get("gamePass_vip").outputs["fresh"], json!(true));
        // Desired, not found and never in the state: left for the next deploy to create.
        assert!(!ids(&outcome.resources).contains(&"gamePass_new"));

        let notes = reimport_notes(&outcome, old.len()).join("\n");
        for id in [
            "  = placeFile_start",
            "  = experienceIcon_singleton",
            "  = asset_logo.png",
        ] {
            assert!(notes.contains(id), "{notes}");
        }
        assert!(
            notes.contains("Kept from the previous state (3;"),
            "{notes}"
        );
        assert!(notes.contains("Dropped from the state (1;"), "{notes}");
        assert!(notes.contains("  - gamePass_retired"), "{notes}");
        assert!(!notes.contains("gamePass_vip"), "{notes}");
    }

    #[test]
    fn a_forced_reimport_of_another_experience_replaces_everything() {
        let old = old_state(111);
        let outcome = reimport(&old, found(222), &desired());
        assert_eq!(outcome.other_experience, Some((Some(111), Some(222))));
        assert!(outcome.carried_over.is_empty());
        assert_eq!(outcome.resources, found(222));
        // Everything that is not in the new state is gone, found ids aside.
        assert_eq!(
            outcome.dropped,
            vec![
                "placeFile_start",
                "experienceIcon_singleton",
                "asset_logo.png",
                "gamePass_retired"
            ]
        );
        let notes = reimport_notes(&outcome, old.len());
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].contains("another experience (111, now 222)"),
            "{notes:?}"
        );
        assert!(notes[0].contains("7 resources"), "{notes:?}");
        assert!(notes[0].contains("nothing was carried over"), "{notes:?}");

        // An old state without an experience entry cannot be matched to anything either.
        let headless: Vec<ResourceState> = old_state(111).into_iter().skip(1).collect();
        let outcome = reimport(&headless, found(111), &desired());
        assert_eq!(outcome.other_experience, Some((None, Some(111))));
        assert!(outcome.carried_over.is_empty());
    }

    #[test]
    fn a_first_import_has_nothing_to_say_about_an_old_state() {
        let outcome = reimport(&[], found(111), &desired());
        assert_eq!(outcome.resources, found(111));
        assert_eq!(outcome.other_experience, None);
        assert!(outcome.carried_over.is_empty());
        assert!(outcome.dropped.is_empty());
        assert!(reimport_notes(&outcome, 0).is_empty());
    }

    fn labels(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    fn pairs(items: &[(&str, u64)]) -> Vec<(String, u64)> {
        items.iter().map(|(l, id)| ((*l).to_owned(), *id)).collect()
    }

    #[test]
    fn place_hints_must_name_places_of_the_config() {
        let known = labels(&["start", "lobby", "arena"]);
        let hints = place_hints(&pairs(&[("lobby", 7), ("arena", 8)]), &known).unwrap();
        assert_eq!(hints.get("lobby"), Some(&7));
        assert_eq!(hints.get("arena"), Some(&8));
        assert_eq!(hints.len(), 2);
        assert!(place_hints(&[], &known).unwrap().is_empty());

        let error = place_hints(&pairs(&[("loby", 7)]), &known)
            .unwrap_err()
            .to_string();
        assert!(error.contains("`loby`"), "{error}");
        assert!(error.contains("start, lobby, arena"), "{error}");

        let error = place_hints(&pairs(&[("lobby", 7)]), &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("places: none"), "{error}");
    }

    #[test]
    fn a_place_given_twice_must_agree() {
        let known = labels(&["start", "lobby"]);
        assert_eq!(
            place_hints(&pairs(&[("lobby", 7), ("lobby", 7)]), &known)
                .unwrap()
                .len(),
            1
        );
        let error = place_hints(&pairs(&[("lobby", 7), ("lobby", 8)]), &known)
            .unwrap_err()
            .to_string();
        assert!(error.contains("twice"), "{error}");
    }
}
