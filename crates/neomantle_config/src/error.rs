//! Error types of the config crate.

use std::path::PathBuf;

/// Everything that can go wrong while locating, parsing, validating or resolving a project, or
/// while building its desired resource graph.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The project argument is neither a directory nor a file.
    #[error("project path `{}` does not exist", .0.display())]
    ProjectNotFound(PathBuf),

    /// The project directory holds none of the known config file names.
    #[error("no config file found in `{}` (looked for {tried})", .dir.display())]
    ConfigNotFound { dir: PathBuf, tried: String },

    /// A file could not be read (the config itself, a file being hashed, a configs file).
    #[error("unable to read `{}`: {source}", .path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    /// The config file is not valid YAML or does not match the schema. `message` already contains
    /// the key path and the line/column when the parser knows them.
    #[error("unable to parse config file `{}`: {message}", .path.display())]
    Parse {
        path: PathBuf,
        message: String,
        /// 1-based line of the problem, when known.
        line: Option<usize>,
        /// 1-based column of the problem, when known.
        column: Option<usize>,
    },

    /// The config parsed but breaks one or more rules. Every problem found is listed.
    #[error("{}", format_problems(.path, .problems))]
    Invalid {
        path: PathBuf,
        problems: Vec<ConfigProblem>,
    },

    /// `--environment <label>` names an environment the config does not define.
    #[error(
        "no environment with label `{label}` in `{}` (available: {})",
        .path.display(),
        format_list(.available)
    )]
    UnknownEnvironment {
        label: String,
        path: PathBuf,
        available: Vec<String>,
    },

    /// The current git branch could not be determined.
    #[error(
        "unable to determine the git branch in `{}`: {message}. \
         Run inside a git repository or pass --environment <label>",
        .dir.display()
    )]
    Git { dir: PathBuf, message: String },

    /// HEAD is detached, so there is no branch to match against `branches`.
    #[error(
        "HEAD is detached in `{}`, so there is no branch to match against the environments' \
         `branches`. Pass --environment <label>",
        .dir.display()
    )]
    DetachedHead { dir: PathBuf },

    /// The target with an environment's `targetOverrides` merged in is no longer a valid target.
    #[error("unable to apply targetOverrides of environment `{label}`: {message}")]
    Merge { label: String, message: String },

    /// The file named by `configs.file` is not a JSON or YAML object.
    #[error("unable to load configs file `{}`: {message}", .path.display())]
    ConfigsFile { path: PathBuf, message: String },

    /// A resource's `inputs` / `outputs` JSON does not match the typed struct of its kind.
    #[error("invalid {role} for resource kind `{kind}`: {message}")]
    ResourceData {
        kind: &'static str,
        /// `"inputs"` or `"outputs"`.
        role: &'static str,
        message: String,
    },
}

impl ConfigError {
    /// The validation problems, when this is [`ConfigError::Invalid`]; empty otherwise.
    pub fn problems(&self) -> &[ConfigProblem] {
        match self {
            ConfigError::Invalid { problems, .. } => problems,
            _ => &[],
        }
    }
}

/// One broken rule in an otherwise well-formed config.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigProblem {
    #[error("environment label `{label}` is used more than once; labels must be unique")]
    DuplicateEnvironment { label: String },

    #[error("an environment has an empty label")]
    EmptyEnvironmentLabel,

    #[error(
        "environment `{environment}`: branch pattern `{pattern}` is not a valid glob: {message}"
    )]
    InvalidBranchPattern {
        environment: String,
        pattern: String,
        message: String,
    },

    #[error("`payments: group` requires a group owner (`owner: {{ group: <id> }}`)")]
    PaymentsGroupRequiresGroupOwner,

    #[error("`target.experience.places` must contain a place labelled `start`")]
    MissingStartPlace,

    #[error("social link `{title}`: `{url}` is not a valid URL: {message}")]
    InvalidSocialLinkUrl {
        title: String,
        url: String,
        message: String,
    },

    #[error(
        "social link `{title}`: cannot tell which site `{url}` belongs to (supported: \
         facebook.com, twitter.com, x.com, youtube.com, twitch.tv, discord.gg, discord.com, \
         roblox.com, guilded.gg)"
    )]
    UnknownSocialLinkSite { title: String, url: String },

    #[error(
        "social links `{first_url}` and `{second_url}` are both {site} links; Roblox allows one \
         link per site"
    )]
    DuplicateSocialLink {
        /// Site type in its config spelling, e.g. `discord`.
        site: String,
        first_url: String,
        second_url: String,
    },

    #[error(
        "secret name `{name}` is invalid: use 1-64 letters, digits or underscores, not starting \
         with a digit"
    )]
    InvalidSecretName { name: String },

    #[error("`restartServers.bleedOffMinutes` must be between 1 and 60, got {value}")]
    InvalidBleedOffMinutes { value: u32 },

    #[error("file `{path}` (referenced by `{setting}`) does not exist")]
    MissingFile {
        /// The path as written in the config.
        path: String,
        /// Dotted config path of the setting that references the file.
        setting: String,
    },

    #[error(
        "asset `{file}`: unable to determine the asset type from its extension (images: bmp gif \
         jpeg jpg png tga; audio: mp3 ogg wav flac; models: fbx gltf glb rbxm rbxmx; video: mp4 mov)"
    )]
    UnknownAssetType { file: String },

    #[error("asset `{file}`: `alias: true` is only supported for image and audio assets, not {asset_type}")]
    AliasNotSupported { file: String, asset_type: String },

    #[error("asset pattern `{pattern}` is not a valid glob: {message}")]
    InvalidAssetPattern { pattern: String, message: String },

    #[error(
        "asset pattern `{pattern}` does not match any asset file (is the project directory \
         right, and did the step that produces these files run?); remove the entry if the \
         assets are gone on purpose"
    )]
    AssetPatternMatchesNothing { pattern: String },

    #[error(
        "asset entry `{path}` points outside the project directory; assets must be inside the \
         directory of the config file"
    )]
    AssetOutsideProject {
        /// The path or glob as written in the config.
        path: String,
    },

    #[error(
        "asset entry `{pattern}` sets `name: {name}` but matches {count} files; a name can only \
         be given to a single file"
    )]
    AssetNameMatchesSeveralFiles {
        pattern: String,
        name: String,
        count: usize,
    },

    #[error("assets `{first_file}` and `{second_file}` would both get the alias `{alias}`")]
    DuplicateAssetAlias {
        alias: String,
        first_file: String,
        second_file: String,
    },

    #[error("a `codegen` entry has an empty `path`")]
    EmptyCodegenPath,

    #[error(
        "codegen `{path}`: cannot infer `format` from the file extension (use `.luau`, `.lua` \
         or `.json`, or set `format: luau` or `format: json`)"
    )]
    UnknownCodegenFormat { path: String },

    #[error("codegen `{path}`: `dts: true` is only supported with `format: luau`")]
    CodegenDtsRequiresLuau { path: String },

    #[error(
        "codegen `{path}`: `include` must list at least one section (or omit `include` for all)"
    )]
    EmptyCodegenInclude { path: String },
}

fn format_list(items: &[String]) -> String {
    if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(", ")
    }
}

fn format_problems(path: &std::path::Path, problems: &[ConfigProblem]) -> String {
    let mut text = format!("invalid config `{}`:", path.display());
    for problem in problems {
        text.push_str("\n  - ");
        text.push_str(&problem.to_string());
    }
    text
}
