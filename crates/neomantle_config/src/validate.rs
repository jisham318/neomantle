//! Validation rules, plus the two pieces of target interpretation that validation and the desired
//! graph share: social link site inference and asset glob expansion.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use url::Url;

use crate::config::{
    AssetConfig, Config, ExperienceTargetConfig, OwnerConfig, PaymentsConfig, TargetSection,
    START_PLACE_LABEL,
};
use crate::error::ConfigProblem;
use crate::types::{AssetType, SocialLink, SocialLinkType};

/// Checks the rules that do not depend on the selected environment: unique environment labels,
/// valid branch globs, and `payments: group` only with a group owner.
pub fn validate_config(config: &Config) -> Vec<ConfigProblem> {
    let mut problems = Vec::new();

    let mut seen = BTreeSet::new();
    let mut reported = BTreeSet::new();
    for environment in &config.environments {
        if environment.label.trim().is_empty() {
            problems.push(ConfigProblem::EmptyEnvironmentLabel);
        } else if !seen.insert(environment.label.as_str())
            && reported.insert(environment.label.as_str())
        {
            problems.push(ConfigProblem::DuplicateEnvironment {
                label: environment.label.clone(),
            });
        }
        for pattern in &environment.branches {
            if let Err(error) = glob::Pattern::new(pattern) {
                problems.push(ConfigProblem::InvalidBranchPattern {
                    environment: environment.label.clone(),
                    pattern: pattern.clone(),
                    message: error.msg.to_owned(),
                });
            }
        }
    }

    if config.payments == PaymentsConfig::Group && config.owner == OwnerConfig::Personal {
        problems.push(ConfigProblem::PaymentsGroupRequiresGroupOwner);
    }

    problems
}

/// Checks a fully merged target: the `start` place exists, social links are valid and unique per
/// site, secret names are valid, `bleedOffMinutes` is in range, every referenced file exists
/// (all missing files are reported), and asset entries stay inside the project, match at least
/// one file and resolve to known asset types.
pub fn validate_target(target: &ExperienceTargetConfig, project_dir: &Path) -> Vec<ConfigProblem> {
    check_target(target, project_dir, None).1
}

/// Like [`validate_target`], but only validates the sections listed in `only` (plus `codegen`).
/// Passing `None` validates every section; passing `Some(&[])` validates only `codegen`.
pub fn validate_target_filtered(
    target: &ExperienceTargetConfig,
    project_dir: &Path,
    only: Option<&[TargetSection]>,
) -> Vec<ConfigProblem> {
    check_target(target, project_dir, only).1
}

/// The site a social link URL belongs to, from its host (a leading `www.` is ignored). `None`
/// when the URL does not parse or the host is not a supported site.
pub fn social_link_type(url: &str) -> Option<SocialLinkType> {
    let url = Url::parse(url.trim()).ok()?;
    social_link_type_of(&url)
}

fn social_link_type_of(url: &Url) -> Option<SocialLinkType> {
    let host = url.host_str()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    match host {
        "facebook.com" => Some(SocialLinkType::Facebook),
        "twitter.com" | "x.com" => Some(SocialLinkType::Twitter),
        "youtube.com" => Some(SocialLinkType::YouTube),
        "twitch.tv" => Some(SocialLinkType::Twitch),
        "discord.gg" | "discord.com" => Some(SocialLinkType::Discord),
        "roblox.com" => Some(SocialLinkType::RobloxGroup),
        "guilded.gg" => Some(SocialLinkType::Guilded),
        _ => None,
    }
}

/// True for names Roblox accepts as secret ids: `^[A-Za-z_][A-Za-z0-9_]{0,63}$`.
pub fn is_valid_secret_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A config path in the form used for `filePath` inputs and asset ids: components joined with
/// forward slashes, `.` removed and `..` resolved against the component before it. This is
/// lexical (the filesystem is not consulted), so one file has one spelling however the config
/// writes it. A `..` that would leave the starting directory is kept at the front (see
/// [`escapes_project`]); at the root of an absolute path it is dropped.
pub(crate) fn normalize_path(path: &Path) -> String {
    let mut anchor = String::new();
    let mut absolute = false;
    // Leading `..` components that could not be resolved, then the resolved names.
    let mut parents = 0usize;
    let mut names: Vec<String> = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                anchor.push_str(&prefix.as_os_str().to_string_lossy());
            }
            Component::RootDir => {
                anchor.push('/');
                absolute = true;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if names.pop().is_none() && !absolute {
                    parents += 1;
                }
            }
            Component::Normal(name) => names.push(name.to_string_lossy().into_owned()),
        }
    }
    let mut out = anchor;
    let parts = std::iter::repeat_n("..", parents).chain(names.iter().map(String::as_str));
    for (index, part) in parts.enumerate() {
        if index > 0 {
            out.push('/');
        }
        out.push_str(part);
    }
    out
}

/// Whether a path normalized by [`normalize_path`] points outside the directory it is relative
/// to: it is absolute (or has a drive prefix), or it starts with `..`.
pub(crate) fn escapes_project(normalized: &str) -> bool {
    matches!(
        Path::new(normalized).components().next(),
        Some(Component::Prefix(_) | Component::RootDir | Component::ParentDir)
    )
}

/// The key that identifies a file among the assets: its normalized path, without regard to
/// letter case on Windows, where `Assets/A.PNG` and `assets/a.png` are one file.
fn asset_identity(file_path: &str) -> String {
    if cfg!(windows) {
        file_path.to_lowercase()
    } else {
        file_path.to_owned()
    }
}

/// One file matched by `assets`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedAsset {
    /// Path relative to the project directory, forward slashes.
    pub file_path: String,
    pub asset_type: AssetType,
    pub name: String,
    /// The full alias name (`Images/<name>`), when an alias was asked for.
    pub alias: Option<String>,
}

/// The parts of a target that validation has to interpret anyway.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CheckedTarget {
    /// Sorted by path, one entry per file.
    pub assets: Vec<ResolvedAsset>,
    /// `Some` when `socialLinks` is present in the config (even if empty).
    pub social_links: Option<BTreeMap<SocialLinkType, SocialLink>>,
}

pub(crate) fn check_target(
    target: &ExperienceTargetConfig,
    project_dir: &Path,
    only: Option<&[TargetSection]>,
) -> (CheckedTarget, Vec<ConfigProblem>) {
    let mut problems = Vec::new();
    let includes = |section: TargetSection| only.is_none_or(|sections| sections.contains(&section));
    let check_file = |path: &str, setting: String, problems: &mut Vec<ConfigProblem>| {
        if !project_dir.join(path).is_file() {
            problems.push(ConfigProblem::MissingFile {
                path: path.to_owned(),
                setting,
            });
        }
    };

    // Places.
    if includes(TargetSection::Places) {
        let places = target.places.as_ref();
        if !places.is_some_and(|places| places.contains_key(START_PLACE_LABEL)) {
            problems.push(ConfigProblem::MissingStartPlace);
        }
        for (label, place) in places.into_iter().flatten() {
            if let Some(file) = &place.file {
                check_file(file, format!("places.{label}.file"), &mut problems);
            }
        }
    }

    // Icon and thumbnails.
    if includes(TargetSection::Experience) {
        if let Some(icon) = &target.icon {
            check_file(icon, "icon".to_owned(), &mut problems);
        }
        for (index, thumbnail) in target.thumbnails.iter().flatten().enumerate() {
            check_file(
                thumbnail.file(),
                format!("thumbnails[{index}]"),
                &mut problems,
            );
        }
    }

    // Social links.
    let social_links = if includes(TargetSection::Experience) {
        target.social_links.as_ref().map(|links| {
            let mut by_type: BTreeMap<SocialLinkType, SocialLink> = BTreeMap::new();
            for link in links {
                let url = link.url.trim();
                let parsed = match Url::parse(url) {
                    Ok(parsed) => parsed,
                    Err(error) => {
                        problems.push(ConfigProblem::InvalidSocialLinkUrl {
                            title: link.title.clone(),
                            url: link.url.clone(),
                            message: error.to_string(),
                        });
                        continue;
                    }
                };
                let Some(link_type) = social_link_type_of(&parsed) else {
                    problems.push(ConfigProblem::UnknownSocialLinkSite {
                        title: link.title.clone(),
                        url: link.url.clone(),
                    });
                    continue;
                };
                if let Some(existing) = by_type.get(&link_type) {
                    problems.push(ConfigProblem::DuplicateSocialLink {
                        site: link_type.as_str().to_owned(),
                        first_url: existing.uri.clone(),
                        second_url: url.to_owned(),
                    });
                    continue;
                }
                by_type.insert(
                    link_type,
                    SocialLink {
                        title: link.title.clone(),
                        uri: url.to_owned(),
                    },
                );
            }
            by_type
        })
    } else {
        None
    };

    // Products, passes, badges.
    if includes(TargetSection::Products) {
        for (label, product) in target.products.iter().flatten() {
            if let Some(icon) = &product.icon {
                check_file(icon, format!("products.{label}.icon"), &mut problems);
            }
        }
    }
    if includes(TargetSection::Passes) {
        for (label, pass) in target.passes.iter().flatten() {
            if let Some(icon) = &pass.icon {
                check_file(icon, format!("passes.{label}.icon"), &mut problems);
            }
        }
    }
    if includes(TargetSection::Badges) {
        for (label, badge) in target.badges.iter().flatten() {
            check_file(&badge.icon, format!("badges.{label}.icon"), &mut problems);
        }
    }

    // Assets.
    let assets = if includes(TargetSection::Assets) {
        expand_assets(
            target.assets.as_deref().unwrap_or_default(),
            project_dir,
            &mut problems,
        )
    } else {
        Vec::new()
    };

    // Configs, secrets, restart.
    if includes(TargetSection::Configs) {
        if let Some(file) = target.configs.as_ref().and_then(|c| c.file.as_ref()) {
            check_file(file, "configs.file".to_owned(), &mut problems);
        }
    }
    if includes(TargetSection::Secrets) {
        for name in target.secrets.iter().flatten().map(|(name, _)| name) {
            if !is_valid_secret_name(name) {
                problems.push(ConfigProblem::InvalidSecretName { name: name.clone() });
            }
        }
    }
    if includes(TargetSection::Experience) {
        if let Some(minutes) = target.restart_servers.and_then(|r| r.bleed_off_minutes) {
            if !(1..=60).contains(&minutes) {
                problems.push(ConfigProblem::InvalidBleedOffMinutes { value: minutes });
            }
        }
    }

    // Codegen.
    for entry in target.codegen.iter().flatten() {
        let trimmed = entry.path.trim();
        if trimmed.is_empty() {
            problems.push(ConfigProblem::EmptyCodegenPath);
            continue;
        }
        match entry.effective_format() {
            None => problems.push(ConfigProblem::UnknownCodegenFormat {
                path: entry.path.clone(),
            }),
            Some(crate::config::CodegenFormat::Json) if entry.effective_dts() => {
                problems.push(ConfigProblem::CodegenDtsRequiresLuau {
                    path: entry.path.clone(),
                });
            }
            Some(_) => {}
        }
        if entry.include.as_ref().is_some_and(Vec::is_empty) {
            problems.push(ConfigProblem::EmptyCodegenInclude {
                path: entry.path.clone(),
            });
        }
    }

    (
        CheckedTarget {
            assets,
            social_links,
        },
        problems,
    )
}

fn is_glob(pattern: &str) -> bool {
    pattern.contains(['*', '?', '['])
}

/// Expands the `assets` entries into files. Entries are globs relative to the project directory;
/// an entry without glob characters must name an existing file. The result is sorted by path and
/// holds each file once, however its path is spelled: an entry in the object form wins over a
/// plain pattern matching the same file, and otherwise the later entry wins.
///
/// An entry that yields no asset is a problem, not an empty result: dropping every asset from
/// the desired graph because a build step did not run would delete their aliases on Roblox.
fn expand_assets(
    entries: &[AssetConfig],
    project_dir: &Path,
    problems: &mut Vec<ConfigProblem>,
) -> Vec<ResolvedAsset> {
    struct Found {
        asset: ResolvedAsset,
        detailed: bool,
    }
    // Keyed by file identity, so `a.png`, `x/../a.png` and (on Windows) `A.PNG` are one asset.
    let mut found: BTreeMap<String, Found> = BTreeMap::new();

    for entry in entries {
        let pattern = entry.file();
        let (name, alias, detailed) = match entry {
            AssetConfig::Pattern(_) => (None, false, false),
            AssetConfig::Detailed(details) => (
                details.name.as_deref(),
                details.alias.unwrap_or(false),
                true,
            ),
        };

        let from_glob = is_glob(pattern);
        let matched: Vec<String> = if from_glob {
            match glob_files(pattern, project_dir) {
                Ok(files) => files,
                Err(message) => {
                    problems.push(ConfigProblem::InvalidAssetPattern {
                        pattern: pattern.to_owned(),
                        message,
                    });
                    continue;
                }
            }
        } else if project_dir.join(pattern).is_file() {
            vec![relative_to(&project_dir.join(pattern), project_dir)]
        } else {
            problems.push(ConfigProblem::MissingFile {
                path: pattern.to_owned(),
                setting: "assets".to_owned(),
            });
            continue;
        };

        if matched.iter().any(|file_path| escapes_project(file_path)) {
            problems.push(ConfigProblem::AssetOutsideProject {
                path: pattern.to_owned(),
            });
            continue;
        }

        // (path, type) of the files that are assets. A glob such as `assets/*` also matches
        // whatever else lies in the folder (`Thumbs.db`, `.DS_Store`): those are skipped. A
        // file that is listed by name was meant, so its unknown type is a problem.
        let mut files: Vec<(String, AssetType)> = Vec::new();
        let mut unknown_type = false;
        for file_path in matched {
            let extension = Path::new(&file_path)
                .extension()
                .map(|e| e.to_string_lossy().into_owned());
            match extension.and_then(|e| AssetType::from_extension(&e)) {
                Some(asset_type) => files.push((file_path, asset_type)),
                None if from_glob => log::warn!(
                    "Asset pattern `{pattern}`: skipping `{file_path}`, which is not a supported \
                     asset type"
                ),
                None => {
                    unknown_type = true;
                    problems.push(ConfigProblem::UnknownAssetType { file: file_path });
                }
            }
        }
        if unknown_type {
            continue;
        }

        if files.is_empty() {
            problems.push(ConfigProblem::AssetPatternMatchesNothing {
                pattern: pattern.to_owned(),
            });
            continue;
        }
        if let Some(name) = name {
            if files.len() > 1 {
                problems.push(ConfigProblem::AssetNameMatchesSeveralFiles {
                    pattern: pattern.to_owned(),
                    name: name.to_owned(),
                    count: files.len(),
                });
                continue;
            }
        }

        for (file_path, asset_type) in files {
            let name = match name {
                Some(name) => name.to_owned(),
                None => Path::new(&file_path)
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_else(|| file_path.clone()),
            };
            let alias = if alias {
                match asset_type.alias_folder() {
                    Some(folder) => Some(format!("{folder}/{name}")),
                    None => {
                        problems.push(ConfigProblem::AliasNotSupported {
                            file: file_path.clone(),
                            asset_type: asset_type.as_str().to_owned(),
                        });
                        continue;
                    }
                }
            } else {
                None
            };

            let identity = asset_identity(&file_path);
            let existing = found.get(&identity);
            if existing.is_some_and(|existing| existing.detailed && !detailed) {
                continue;
            }
            // The first spelling of a file stays its path (and so its resource id).
            let file_path = existing.map_or(file_path, |existing| existing.asset.file_path.clone());
            found.insert(
                identity,
                Found {
                    asset: ResolvedAsset {
                        file_path,
                        asset_type,
                        name,
                        alias,
                    },
                    detailed,
                },
            );
        }
    }

    // Sorted by path, so the order is the same on every platform whatever the identity key.
    let mut assets: Vec<ResolvedAsset> = found.into_values().map(|found| found.asset).collect();
    assets.sort_by(|a, b| a.file_path.cmp(&b.file_path));

    let mut aliases: BTreeMap<&str, &str> = BTreeMap::new();
    for asset in &assets {
        if let Some(alias) = &asset.alias {
            if let Some(first_file) = aliases.insert(alias, &asset.file_path) {
                problems.push(ConfigProblem::DuplicateAssetAlias {
                    alias: alias.clone(),
                    first_file: first_file.to_owned(),
                    second_file: asset.file_path.clone(),
                });
            }
        }
    }

    assets
}

/// Files (not directories) matching a glob relative to the project directory, as normalized
/// project-relative paths.
fn glob_files(pattern: &str, project_dir: &Path) -> Result<Vec<String>, String> {
    let full_pattern = if Path::new(pattern).is_absolute() {
        pattern.to_owned()
    } else {
        // The project directory is taken literally even if it contains glob characters.
        format!(
            "{}/{}",
            glob::Pattern::escape(&project_dir.to_string_lossy()),
            pattern
        )
    };
    let paths = glob::glob(&full_pattern).map_err(|error| error.msg.to_owned())?;

    let mut files = Vec::new();
    for entry in paths {
        match entry {
            Ok(path) if path.is_file() => files.push(relative_to(&path, project_dir)),
            Ok(_) => {}
            Err(error) => {
                log::warn!("Skipping unreadable path while expanding `{pattern}`: {error}")
            }
        }
    }
    Ok(files)
}

/// `path` relative to the project directory, normalized. A path that is not below the project
/// directory comes back absolute or starting with `..` (see [`escapes_project`]).
fn relative_to(path: &Path, project_dir: &Path) -> String {
    let relative: Option<PathBuf> = path
        .strip_prefix(project_dir)
        .map(Path::to_path_buf)
        .ok()
        .or_else(|| {
            let path = path.canonicalize().ok()?;
            let project_dir = project_dir.canonicalize().ok()?;
            path.strip_prefix(&project_dir).map(Path::to_path_buf).ok()
        });
    normalize_path(relative.as_deref().unwrap_or(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_normalized_lexically() {
        let normalized = |path: &str| normalize_path(Path::new(path));
        assert_eq!(normalized("assets/a.png"), "assets/a.png");
        assert_eq!(normalized("./assets/./a.png"), "assets/a.png");
        assert_eq!(normalized("assets/../assets/a.png"), "assets/a.png");
        assert_eq!(normalized("a/b/../../c/d.png"), "c/d.png");
        assert_eq!(normalized("a/.."), "");
        // What cannot be resolved stays in front, so it can be told to leave the directory.
        assert_eq!(normalized("../a.png"), "../a.png");
        assert_eq!(normalized("a/../../b/../../c.png"), "../../c.png");
        // Nothing lies above the root.
        assert_eq!(normalized("/../a.png"), "/a.png");
        if cfg!(windows) {
            assert_eq!(normalized(r"assets\sub\..\a.png"), "assets/a.png");
            assert_eq!(normalized(r"C:\x\..\a.png"), "C:/a.png");
        }
    }

    #[test]
    fn escaping_paths_are_recognized() {
        for inside in ["a.png", "assets/a.png", "..a/b.png", "a/..b.png"] {
            assert!(!escapes_project(inside), "{inside}");
        }
        for outside in ["../a.png", "..", "../../a/b.png", "/a.png"] {
            assert!(escapes_project(outside), "{outside}");
        }
        if cfg!(windows) {
            assert!(escapes_project("C:/a.png"));
            assert!(escapes_project("C:a.png"));
        }
    }

    #[test]
    fn asset_identity_folds_case_only_on_windows() {
        assert_eq!(asset_identity("assets/a.png"), "assets/a.png");
        assert_eq!(
            asset_identity("Assets/A.PNG") == "assets/a.png",
            cfg!(windows)
        );
    }
}
