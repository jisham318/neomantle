//! Builds the desired resource graph for a resolved project (docs/DESIGN.md section 6).

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};

use neomantle_core::{kinds, resource_id, ResourceId, ResourceSpec, SINGLETON};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::config::{
    ConfigsConfig, ExperienceConfigurationConfig, ExperienceTargetConfig, PaidAccessConfig,
    PlaceTargetConfig, PlayabilityConfig, PlayableDevice, PrivateServersConfig, ServerFillConfig,
    TargetSection, START_PLACE_LABEL,
};
use crate::error::ConfigError;
use crate::project::ResolvedProject;
use crate::types::{
    AssetAliasInputs, AssetInputs, BadgeInputs, ConfigInputs, DeveloperProductInputs,
    ExperienceActivationInputs, ExperienceIconInputs, ExperienceInputs,
    ExperienceLegacySettingsInputs, ExperienceSettingsInputs, ExperienceThumbnailsInputs,
    GamePassInputs, NotificationInputs, PlaceFileInputs, PlaceInputs, PlaceLegacySettingsInputs,
    PlaceSettingsInputs, PriceSetting, ResourceData, SecretInputs, SocialLink, SocialLinkType,
    SocialSlotType, ThumbnailInput, CONFIG_REPOSITORY,
};
use crate::validate::{check_target, normalize_path};

/// Looks an environment variable up in the process environment. Pass `&process_env` to
/// [`build_desired`] outside of tests.
pub fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Lowercase hex SHA-256 of a byte string.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Lowercase hex SHA-256 of a file's bytes.
pub fn file_hash(path: &Path) -> Result<String, ConfigError> {
    let read_error = |source| ConfigError::Read {
        path: path.to_path_buf(),
        source,
    };
    let mut file = std::fs::File::open(path).map_err(read_error)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(read_error)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Builds the list of resources the project's merged target asks for.
///
/// `env` looks up environment variables; it is only used to hash secret values (the values
/// themselves never enter the result). Files referenced by the target are read and hashed.
///
/// The list is deterministic and already in a valid apply order: the experience first, every
/// resource after the resources it depends on or is ordered after, and the experience
/// activation last so an experience only goes live once everything else is in place. An
/// activation that makes the experience playable is also ordered after every place file, so a
/// failed publish keeps it from going live.
pub fn build_desired(
    project: &ResolvedProject,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Vec<ResourceSpec>, ConfigError> {
    build_desired_filtered(project, env, None)
}

/// Like [`build_desired`], but only builds specs for the sections listed in `only` (so files
/// referenced by other sections are neither validated nor hashed).
///
/// Dependencies on resources in unselected sections (such as `experience_singleton` or
/// `place_start`) are still listed in `depends_on`, so the engine resolves them from the saved
/// state.
pub fn build_desired_filtered(
    project: &ResolvedProject,
    env: &dyn Fn(&str) -> Option<String>,
    only: Option<&[TargetSection]>,
) -> Result<Vec<ResourceSpec>, ConfigError> {
    let target = &project.target;
    let includes = |section: TargetSection| only.is_none_or(|sections| sections.contains(&section));
    let (checked, problems) = check_target(target, &project.project_dir, only);
    if !problems.is_empty() {
        return Err(ConfigError::Invalid {
            path: project.config_path.clone(),
            problems,
        });
    }

    let mut builder = Builder {
        project_dir: &project.project_dir,
        specs: Vec::new(),
        hashes: HashMap::new(),
    };

    let experience = resource_id(kinds::EXPERIENCE, SINGLETON);
    let on_experience = || vec![experience.clone()];

    if includes(TargetSection::Experience) {
        builder.push(
            SINGLETON,
            &ExperienceInputs {
                group_id: project.owner.group_id(),
            },
            Vec::new(),
        );

        // Experience settings: one Open Cloud resource, one cookie resource.
        let settings = experience_settings(target, checked.social_links);
        if settings != ExperienceSettingsInputs::default() {
            builder.push(SINGLETON, &settings, on_experience());
        }
        let legacy_settings = experience_legacy_settings(target.configuration.as_ref());
        if legacy_settings != ExperienceLegacySettingsInputs::default() {
            builder.push(SINGLETON, &legacy_settings, on_experience());
        }
    }

    // Places: the start place first, the others by label.
    let no_places = BTreeMap::new();
    let places = target.places.as_ref().unwrap_or(&no_places);
    let mut place_ids: BTreeMap<&str, ResourceId> = BTreeMap::new();
    let mut place_files: Vec<ResourceId> = Vec::new();

    if includes(TargetSection::Places) {
        type Places<'a> = Vec<(&'a String, &'a PlaceTargetConfig)>;
        let (start_place, other_places): (Places, Places) = places
            .iter()
            .partition(|(label, _)| label.as_str() == START_PLACE_LABEL);

        for (label, place) in start_place.iter().chain(&other_places) {
            let place_id = builder.push(
                label,
                &PlaceInputs {
                    is_start: label.as_str() == START_PLACE_LABEL,
                },
                on_experience(),
            );
            let on_place = || vec![experience.clone(), place_id.clone()];

            if let Some(configuration) = &place.configuration {
                let settings = PlaceSettingsInputs {
                    name: configuration.name.clone(),
                    description: configuration.description.clone(),
                    max_player_count: configuration.max_player_count,
                };
                if settings != PlaceSettingsInputs::default() {
                    builder.push(label, &settings, on_place());
                }

                let (social_slot_type, custom_social_slots_count) = match configuration.server_fill
                {
                    None => (None, None),
                    Some(ServerFillConfig::RobloxOptimized) => {
                        (Some(SocialSlotType::Automatic), None)
                    }
                    Some(ServerFillConfig::Maximum) => (Some(SocialSlotType::Empty), None),
                    Some(ServerFillConfig::ReservedSlots(count)) => {
                        (Some(SocialSlotType::Custom), Some(count))
                    }
                };
                let legacy_settings = PlaceLegacySettingsInputs {
                    allow_copying: configuration.allow_copying,
                    social_slot_type,
                    custom_social_slots_count,
                };
                if legacy_settings != PlaceLegacySettingsInputs::default() {
                    builder.push(label, &legacy_settings, on_place());
                }
            }
            place_ids.insert(label.as_str(), place_id);
        }

        // Place files: the start place is published after every other place, so players are never
        // teleported from a new start place into an older build of another place.
        let mut other_place_files: Vec<ResourceId> = Vec::new();
        for (label, place) in other_places.iter().chain(&start_place) {
            let (Some(file), Some(place_id)) = (&place.file, place_ids.get(label.as_str())) else {
                continue;
            };
            let (file_path, file_hash) = builder.hashed_file(file)?;
            let is_start = label.as_str() == START_PLACE_LABEL;
            let id = builder.push_ordered(
                label,
                &PlaceFileInputs {
                    file_path,
                    file_hash: Some(file_hash),
                    version_type: place.version_type.unwrap_or_default(),
                },
                vec![experience.clone(), place_id.clone()],
                if is_start {
                    other_place_files.clone()
                } else {
                    Vec::new()
                },
            );
            if !is_start {
                other_place_files.push(id.clone());
            }
            place_files.push(id);
        }
    }

    // Icon and thumbnails are metadata of the start place's asset.
    if includes(TargetSection::Experience) {
        let on_start_place = || {
            let mut ids = vec![experience.clone()];
            if let Some(id) = place_ids.get(START_PLACE_LABEL) {
                ids.push(id.clone());
            } else if places.contains_key(START_PLACE_LABEL) {
                ids.push(resource_id(kinds::PLACE, START_PLACE_LABEL));
            }
            ids
        };
        if let Some(icon) = &target.icon {
            let (file_path, file_hash) = builder.hashed_file(icon)?;
            builder.push(
                SINGLETON,
                &ExperienceIconInputs {
                    file_path,
                    file_hash: Some(file_hash),
                },
                on_start_place(),
            );
        }
        if let Some(thumbnails) = &target.thumbnails {
            let mut inputs = ExperienceThumbnailsInputs::default();
            for thumbnail in thumbnails {
                let (file_path, file_hash) = builder.hashed_file(thumbnail.file())?;
                inputs.thumbnails.push(ThumbnailInput {
                    file_path,
                    file_hash: Some(file_hash),
                    alt_text: thumbnail.alt_text().map(str::to_owned),
                });
            }
            builder.push(SINGLETON, &inputs, on_start_place());
        }
    }

    // Monetization and badges.
    if includes(TargetSection::Passes) {
        for (label, pass) in target.passes.iter().flatten() {
            let (icon_file_path, icon_file_hash) =
                builder.optional_hashed_file(pass.icon.as_ref())?;
            builder.push(
                label,
                &GamePassInputs {
                    name: pass.name.clone(),
                    description: pass.description.clone(),
                    price: pass.price,
                    managed_pricing: pass.managed_pricing,
                    icon_file_path,
                    icon_file_hash,
                },
                on_experience(),
            );
        }
    }
    if includes(TargetSection::Products) {
        for (label, product) in target.products.iter().flatten() {
            let (icon_file_path, icon_file_hash) =
                builder.optional_hashed_file(product.icon.as_ref())?;
            builder.push(
                label,
                &DeveloperProductInputs {
                    name: product.name.clone(),
                    description: product.description.clone(),
                    price: product.price,
                    managed_pricing: product.managed_pricing,
                    icon_file_path,
                    icon_file_hash,
                },
                on_experience(),
            );
        }
    }
    if includes(TargetSection::Badges) {
        for (label, badge) in target.badges.iter().flatten() {
            let (icon_file_path, icon_file_hash) = builder.hashed_file(&badge.icon)?;
            builder.push(
                label,
                &BadgeInputs {
                    name: badge.name.clone(),
                    description: badge.description.clone(),
                    enabled: badge.enabled,
                    icon_file_path: Some(icon_file_path),
                    icon_file_hash: Some(icon_file_hash),
                },
                on_experience(),
            );
        }
    }

    // Assets belong to the creator, not the experience, so they have no dependencies. Aliases
    // live in the experience.
    if includes(TargetSection::Assets) {
        for asset in &checked.assets {
            let (file_path, file_hash) = builder.hashed_file(&asset.file_path)?;
            let asset_id = builder.push(
                &asset.file_path,
                &AssetInputs {
                    file_path,
                    file_hash: Some(file_hash),
                    asset_type: asset.asset_type,
                    name: asset.name.clone(),
                },
                Vec::new(),
            );
            if let Some(alias) = &asset.alias {
                builder.push(
                    &asset.file_path,
                    &AssetAliasInputs {
                        name: alias.clone(),
                    },
                    vec![experience.clone(), asset_id],
                );
            }
        }
    }

    if includes(TargetSection::Notifications) {
        for (label, notification) in target.notifications.iter().flatten() {
            builder.push(
                label,
                &NotificationInputs {
                    name: notification.name.clone().unwrap_or_else(|| label.clone()),
                    content: notification.content.clone(),
                },
                on_experience(),
            );
        }
    }

    if includes(TargetSection::Configs) {
        if let Some(configs) = &target.configs {
            let inputs = ConfigInputs {
                repository: CONFIG_REPOSITORY.to_owned(),
                mode: configs.mode.unwrap_or_default(),
                strategy: configs.strategy.unwrap_or_default(),
                entries: config_entries(configs, &project.project_dir)?,
            };
            builder.push(SINGLETON, &inputs, on_experience());
        }
    }

    if includes(TargetSection::Secrets) {
        for (name, secret) in target.secrets.iter().flatten() {
            let env_name = secret.env.clone().unwrap_or_else(|| name.clone());
            // Only the hash of the value ever leaves this function.
            let value_hash = env(&env_name)
                .filter(|value| !value.is_empty())
                .map(|value| sha256_hex(value.as_bytes()));
            builder.push(
                name,
                &SecretInputs {
                    name: name.clone(),
                    env: env_name,
                    value_hash,
                    domain: secret.domain.clone(),
                },
                on_experience(),
            );
        }
    }

    // Last: by now the place files, settings and everything else are in place.
    // Playability also carries the friends-only intent: the activation provider can read the
    // current privacy without a cookie, so a public experience stays cookie-free.
    if includes(TargetSection::Experience) {
        let playability = target.configuration.as_ref().and_then(|c| c.playability);
        if let Some(playability) = playability {
            let inputs = match playability {
                PlayabilityConfig::Public => ExperienceActivationInputs {
                    is_active: true,
                    friends_only: Some(false),
                },
                PlayabilityConfig::Friends => ExperienceActivationInputs {
                    is_active: true,
                    friends_only: Some(true),
                },
                PlayabilityConfig::Private => ExperienceActivationInputs {
                    is_active: false,
                    friends_only: None,
                },
            };
            // Going live waits for every place file: when a publish fails the engine skips what is
            // ordered after it, so an experience never opens to players with the previous build.
            // Taking an experience offline must not wait for (or be skipped with) a publish.
            let after_place_files = if inputs.is_active {
                place_files
            } else {
                Vec::new()
            };
            builder.push_ordered(SINGLETON, &inputs, on_experience(), after_place_files);
        }
    }

    Ok(builder.specs)
}

struct Builder<'a> {
    project_dir: &'a Path,
    specs: Vec<ResourceSpec>,
    /// A file referenced several times (one place file for two places) is hashed once.
    hashes: HashMap<PathBuf, String>,
}

impl Builder<'_> {
    fn push<T: ResourceData>(
        &mut self,
        label: &str,
        inputs: &T,
        depends_on: Vec<ResourceId>,
    ) -> ResourceId {
        self.push_ordered(label, inputs, depends_on, Vec::new())
    }

    fn push_ordered<T: ResourceData>(
        &mut self,
        label: &str,
        inputs: &T,
        depends_on: Vec<ResourceId>,
        order_after: Vec<ResourceId>,
    ) -> ResourceId {
        let id = resource_id(T::KIND, label);
        self.specs.push(ResourceSpec {
            id: id.clone(),
            kind: T::KIND.to_owned(),
            inputs: inputs.to_value(),
            depends_on,
            order_after,
        });
        id
    }

    /// The normalized form of a config path and the hash of the file it names.
    fn hashed_file(&mut self, config_path: &str) -> Result<(String, String), ConfigError> {
        let full_path = self.project_dir.join(config_path);
        let hash = match self.hashes.get(&full_path) {
            Some(hash) => hash.clone(),
            None => {
                let hash = file_hash(&full_path)?;
                self.hashes.insert(full_path, hash.clone());
                hash
            }
        };
        Ok((normalize_path(Path::new(config_path)), hash))
    }

    fn optional_hashed_file(
        &mut self,
        config_path: Option<&String>,
    ) -> Result<(Option<String>, Option<String>), ConfigError> {
        match config_path {
            Some(config_path) => {
                let (path, hash) = self.hashed_file(config_path)?;
                Ok((Some(path), Some(hash)))
            }
            None => Ok((None, None)),
        }
    }
}

/// The Open Cloud universe settings the target sets.
fn experience_settings(
    target: &ExperienceTargetConfig,
    social_links: Option<BTreeMap<SocialLinkType, SocialLink>>,
) -> ExperienceSettingsInputs {
    let configuration = target.configuration.as_ref();
    let mut inputs = ExperienceSettingsInputs {
        social_links,
        voice_chat_enabled: target.spatial_voice.map(|voice| voice.enabled),
        ..Default::default()
    };

    // The list is the complete set: devices that are not listed are switched off.
    if let Some(devices) = configuration.and_then(|c| c.playable_devices.as_ref()) {
        let enabled = |device: PlayableDevice| Some(devices.contains(&device));
        inputs.desktop_enabled = enabled(PlayableDevice::Computer);
        inputs.mobile_enabled = enabled(PlayableDevice::Phone);
        inputs.tablet_enabled = enabled(PlayableDevice::Tablet);
        inputs.console_enabled = enabled(PlayableDevice::Console);
        inputs.vr_enabled = enabled(PlayableDevice::Vr);
    }

    inputs.private_servers = configuration
        .and_then(|c| c.private_servers)
        .map(|private_servers| match private_servers {
            PrivateServersConfig::Disabled => PriceSetting::Disabled,
            PrivateServersConfig::Free => PriceSetting::Price(0),
            PrivateServersConfig::Price(price) => PriceSetting::Price(price),
        });

    inputs
}

/// The cookie-only universe settings the target sets.
fn experience_legacy_settings(
    configuration: Option<&ExperienceConfigurationConfig>,
) -> ExperienceLegacySettingsInputs {
    let Some(configuration) = configuration else {
        return ExperienceLegacySettingsInputs::default();
    };
    ExperienceLegacySettingsInputs {
        genre: configuration.genre,
        paid_access: configuration
            .paid_access
            .map(|paid_access| match paid_access {
                PaidAccessConfig::Disabled => PriceSetting::Disabled,
                PaidAccessConfig::Price(price) => PriceSetting::Price(price),
            }),
        studio_access_to_apis_allowed: configuration.enable_studio_access_to_apis,
        allow_third_party_sales: configuration.allow_third_party_sales,
        allow_third_party_teleports: configuration.allow_third_party_teleports,
        avatar_type: configuration.avatar_type,
        avatar_animation_type: configuration.avatar_animation_type,
        avatar_collision_type: configuration.avatar_collision_type,
        // An empty block sets nothing, so it is the same as no block.
        avatar_scale_constraints: configuration
            .avatar_scale_constraints
            .filter(|constraints| *constraints != Default::default()),
        avatar_asset_overrides: configuration
            .avatar_asset_overrides
            .filter(|overrides| *overrides != Default::default()),
    }
}

/// The config entries: the object in `configs.file`, with the inline `entries` on top.
fn config_entries(
    configs: &ConfigsConfig,
    project_dir: &Path,
) -> Result<BTreeMap<String, Value>, ConfigError> {
    let mut entries = match &configs.file {
        Some(file) => load_configs_file(&project_dir.join(file))?,
        None => BTreeMap::new(),
    };
    for (key, value) in configs.entries.iter().flatten() {
        entries.insert(key.clone(), value.clone());
    }
    Ok(entries)
}

fn load_configs_file(path: &Path) -> Result<BTreeMap<String, Value>, ConfigError> {
    let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let invalid = |message: String| ConfigError::ConfigsFile {
        path: path.to_path_buf(),
        message,
    };

    let is_json = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("json"));
    let value: Value = if is_json {
        serde_json::from_str(text).map_err(|error| invalid(error.to_string()))?
    } else {
        serde_yaml::from_str(text).map_err(|error| invalid(error.to_string()))?
    };

    match value {
        Value::Object(map) => Ok(map.into_iter().collect()),
        other => Err(invalid(format!(
            "expected an object of config entries at the top level, found {}",
            json_type_name(&other)
        ))),
    }
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "nothing",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}
