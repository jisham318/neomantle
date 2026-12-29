//! Command-line definition (docs/DESIGN.md section 8).

use std::path::PathBuf;

use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
#[command(
    name = "neomantle",
    version,
    about = "Open Cloud-first infrastructure-as-code for Roblox experiences",
    arg_required_else_help = true,
    propagate_version = true
)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Args)]
pub struct GlobalArgs {
    /// Load KEY=VALUE lines from this file into the environment before anything else. May be
    /// given several times; later files win over earlier ones, and variables that already have
    /// a value in the environment are never overridden (one that is set but empty counts as
    /// not set)
    #[arg(long = "env-file", value_name = "PATH", global = true)]
    pub env_file: Vec<PathBuf>,

    /// Print debug output, including every HTTP request (never credentials). Twice for more
    #[arg(short, long, global = true, action = ArgAction::Count)]
    pub verbose: u8,

    /// Do not colour the output (also: the NO_COLOR environment variable)
    #[arg(long, global = true)]
    pub no_color: bool,
}

/// The project and environment a command works on.
#[derive(Debug, Clone, Args)]
pub struct ProjectArgs {
    /// Project directory or config file
    #[arg(value_name = "PROJECT", default_value = ".")]
    pub project: PathBuf,

    /// Environment label. Without it, the environment whose `branches` match the current git
    /// branch is used
    #[arg(short, long, value_name = "ENV")]
    pub environment: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Make Roblox match the config
    Deploy(DeployArgs),
    /// Show what a deploy would change, and which credentials it needs
    #[command(visible_alias = "diff")]
    Plan(PlanArgs),
    /// Delete or retire everything the environment's state records
    Destroy(DestroyArgs),
    /// Adopt an existing experience into the state without changing it
    Import(ImportArgs),
    /// Re-read the resources in the state from Roblox
    Refresh(RefreshArgs),
    /// Print the ids of the deployed resources
    Outputs(OutputsArgs),
    /// Generate Luau (with optional `.d.ts`) or JSON mappings of resource labels to Roblox IDs
    Codegen(CodegenArgs),
    /// Check the credentials and what the config needs from them
    Doctor(DoctorArgs),
    /// Restart the experience's servers
    Restart(RestartArgs),
    /// Copy a remote state file to or from the project directory
    State(StateArgs),
    /// Print the JSON schema of neomantle.yml
    Schema,
}

/// Resource sections accepted by `--only` on `deploy` and `plan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TargetSectionArg {
    Experience,
    Places,
    Passes,
    Products,
    Badges,
    Assets,
    Notifications,
    Configs,
    Secrets,
}

impl From<TargetSectionArg> for neomantle_config::TargetSection {
    fn from(value: TargetSectionArg) -> Self {
        match value {
            TargetSectionArg::Experience => neomantle_config::TargetSection::Experience,
            TargetSectionArg::Places => neomantle_config::TargetSection::Places,
            TargetSectionArg::Passes => neomantle_config::TargetSection::Passes,
            TargetSectionArg::Products => neomantle_config::TargetSection::Products,
            TargetSectionArg::Badges => neomantle_config::TargetSection::Badges,
            TargetSectionArg::Assets => neomantle_config::TargetSection::Assets,
            TargetSectionArg::Notifications => neomantle_config::TargetSection::Notifications,
            TargetSectionArg::Configs => neomantle_config::TargetSection::Configs,
            TargetSectionArg::Secrets => neomantle_config::TargetSection::Secrets,
        }
    }
}

#[derive(Debug, Args)]
pub struct DeployArgs {
    #[command(flatten)]
    pub project: ProjectArgs,

    /// Limit the deploy to these resource sections (repeatable, or comma-separated). Other
    /// sections are left untouched and their files (such as place `.rbxl` files) do not need
    /// to exist on disk
    #[arg(long, value_enum, value_delimiter = ',')]
    pub only: Vec<TargetSectionArg>,

    /// Allow operations that cost Robux
    #[arg(long)]
    pub allow_purchases: bool,

    /// Allow this deploy to create a brand-new experience on Roblox. Without it, a deploy that
    /// would create one (because the state has no experience) is refused; an experience that
    /// already exists is adopted with `neomantle import` instead
    #[arg(long)]
    pub create_experience: bool,

    /// Print the plan and the credential summary, then stop
    #[arg(long)]
    pub dry_run: bool,

    /// Restart servers after a successful deploy, whatever `restartServers.when` says
    #[arg(long, conflicts_with = "no_restart")]
    pub restart: bool,

    /// Never restart servers, whatever `restartServers.when` says
    #[arg(long)]
    pub no_restart: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PlanFormat {
    Text,
    Json,
    Yaml,
}

#[derive(Debug, Args)]
pub struct PlanArgs {
    #[command(flatten)]
    pub project: ProjectArgs,

    /// Limit the plan to these resource sections (repeatable, or comma-separated). Other
    /// sections are left untouched and their files (such as place `.rbxl` files) do not need
    /// to exist on disk
    #[arg(long, value_enum, value_delimiter = ',')]
    pub only: Vec<TargetSectionArg>,

    /// Re-read the state from Roblox first (in memory only; the state file is not changed)
    #[arg(long)]
    pub refresh: bool,

    /// `text` goes to stderr; `json` and `yaml` go to stdout
    #[arg(long, short, value_enum, default_value_t = PlanFormat::Text)]
    pub format: PlanFormat,

    /// Write the plan to this file instead
    #[arg(short, long, value_name = "FILE")]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct DestroyArgs {
    #[command(flatten)]
    pub project: ProjectArgs,

    /// Do not ask for confirmation
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Debug, Args)]
pub struct ImportArgs {
    #[command(flatten)]
    pub project: ProjectArgs,

    /// Id of the experience (universe) to adopt
    #[arg(long, value_name = "ID")]
    pub experience_id: u64,

    /// Id of a place other than the start place, as `<label>=<place id>`. Repeatable
    #[arg(long = "place", value_name = "LABEL=ID", value_parser = parse_place)]
    pub places: Vec<(String, u64)>,

    /// Assume icons whose content Roblox cannot report match the local files, so the first
    /// deploy does not upload them again
    #[arg(long)]
    pub assume_files_current: bool,

    /// Replace the environment's existing state. When it is the state of the same experience,
    /// entries the import cannot find on Roblox (assets, place files, icon, thumbnails) are kept
    /// for the resources the config still has
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct RefreshArgs {
    #[command(flatten)]
    pub project: ProjectArgs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputsFormat {
    /// Grouped by config section, as JSON
    Json,
    /// Grouped by config section, as YAML
    Yaml,
    /// `{ "<resource id>": { "kind": ..., "outputs": ... } }` as JSON
    Raw,
}

#[derive(Debug, Args)]
pub struct OutputsArgs {
    #[command(flatten)]
    pub project: ProjectArgs,

    #[arg(long, short, value_enum, default_value_t = OutputsFormat::Json)]
    pub format: OutputsFormat,

    /// Write the outputs to this file instead of stdout
    #[arg(short, long, value_name = "FILE")]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CodegenFormatArg {
    /// `--!strict` Luau module returning frozen tables of Roblox IDs
    Luau,
    /// JSON object mapping resource labels to Roblox IDs
    Json,
}

impl From<CodegenFormatArg> for neomantle_config::CodegenFormat {
    fn from(value: CodegenFormatArg) -> Self {
        match value {
            CodegenFormatArg::Luau => neomantle_config::CodegenFormat::Luau,
            CodegenFormatArg::Json => neomantle_config::CodegenFormat::Json,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CodegenSectionArg {
    Experience,
    Places,
    Passes,
    Products,
    Badges,
    Assets,
    Notifications,
}

impl From<CodegenSectionArg> for neomantle_config::CodegenSection {
    fn from(value: CodegenSectionArg) -> Self {
        match value {
            CodegenSectionArg::Experience => neomantle_config::CodegenSection::Experience,
            CodegenSectionArg::Places => neomantle_config::CodegenSection::Places,
            CodegenSectionArg::Passes => neomantle_config::CodegenSection::Passes,
            CodegenSectionArg::Products => neomantle_config::CodegenSection::Products,
            CodegenSectionArg::Badges => neomantle_config::CodegenSection::Badges,
            CodegenSectionArg::Assets => neomantle_config::CodegenSection::Assets,
            CodegenSectionArg::Notifications => neomantle_config::CodegenSection::Notifications,
        }
    }
}

#[derive(Debug, Args)]
pub struct CodegenArgs {
    #[command(flatten)]
    pub project: ProjectArgs,

    /// Output format (`luau` or `json`). With `--output`, inferred from the file extension
    /// when omitted; without `--output`, defaults to `luau`. When no flags are given and
    /// `codegen` is configured in `neomantle.yml`, all configured targets are generated instead
    #[arg(long, short, value_enum)]
    pub format: Option<CodegenFormatArg>,

    /// Also write a sibling `.d.ts` declaration file for roblox-ts alongside the `.luau` file
    /// (requires `--output` and `luau` format)
    #[arg(long)]
    pub dts: bool,

    /// Limit output to these resource sections (repeatable, or comma-separated). Defaults to all
    #[arg(long, value_enum, value_delimiter = ',')]
    pub include: Vec<CodegenSectionArg>,

    /// Write the generated code to this file instead of stdout
    #[arg(short, long, value_name = "FILE")]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct DoctorArgs {
    #[command(flatten)]
    pub project: ProjectArgs,

    /// Also look for a Roblox Studio login when no cookie is set in the environment
    #[arg(long)]
    pub check_cookie: bool,
}

#[derive(Debug, Args)]
pub struct RestartArgs {
    #[command(flatten)]
    pub project: ProjectArgs,

    /// Let old servers drain for this many minutes (1-60) instead of shutting them down
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=60))]
    pub bleed_off_minutes: Option<u32>,
}

#[derive(Debug, Args)]
pub struct StateArgs {
    #[command(subcommand)]
    pub command: StateCommand,
}

#[derive(Debug, Subcommand)]
pub enum StateCommand {
    /// Write the remote state to the local state file. Refused when the local file exists and
    /// differs, unless --force
    Download(StateTransferArgs),
    /// Replace the remote state with the local state file. Refused when the remote state exists
    /// and differs, unless --force
    Upload(StateTransferArgs),
}

#[derive(Debug, Args)]
pub struct StateTransferArgs {
    /// Project directory or config file
    #[arg(value_name = "PROJECT", default_value = ".")]
    pub project: PathBuf,

    /// The local file is `<KEY>.neomantle-state.yml` instead of `.neomantle-state.yml`
    #[arg(long, value_name = "KEY")]
    pub key: Option<String>,

    /// Overwrite a destination that already holds a different state. Every environment in it
    /// is replaced by what the source has
    #[arg(long)]
    pub force: bool,
}

/// Parses `--place <label>=<id>`.
pub fn parse_place(value: &str) -> Result<(String, u64), String> {
    let (label, id) = value
        .split_once('=')
        .ok_or_else(|| "expected <label>=<place id>, for example lobby=123456789".to_owned())?;
    let label = label.trim();
    if label.is_empty() {
        return Err("the place label before `=` is empty".to_owned());
    }
    let id: u64 = id.trim().parse().map_err(|_| {
        format!(
            "`{}` is not a place id (a positive whole number)",
            id.trim()
        )
    })?;
    if id == 0 {
        return Err("the place id must not be 0".to_owned());
    }
    Ok((label.to_owned(), id))
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_place_pairs() {
        assert_eq!(parse_place("lobby=123"), Ok(("lobby".to_owned(), 123)));
        assert_eq!(
            parse_place(" arena = 50000000000001 "),
            Ok(("arena".to_owned(), 50000000000001))
        );
        // Only the first `=` separates; a label never contains one, an id never parses with one.
        assert!(parse_place("a=b=3").is_err());
    }

    #[test]
    fn rejects_malformed_place_pairs() {
        for bad in [
            "lobby",
            "=123",
            "lobby=",
            "lobby=abc",
            "lobby=-4",
            "lobby=0",
            "",
        ] {
            assert!(parse_place(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn import_collects_places_and_requires_the_experience_id() {
        let cli = Cli::try_parse_from([
            "neomantle",
            "import",
            "proj",
            "-e",
            "staging",
            "--experience-id",
            "42",
            "--place",
            "lobby=7",
            "--place",
            "arena=8",
        ])
        .unwrap();
        let Command::Import(args) = cli.command else {
            panic!("expected import");
        };
        assert_eq!(args.experience_id, 42);
        assert_eq!(
            args.places,
            vec![("lobby".to_owned(), 7), ("arena".to_owned(), 8)]
        );
        assert_eq!(args.project.environment.as_deref(), Some("staging"));
        assert!(Cli::try_parse_from(["neomantle", "import"]).is_err());
    }

    #[test]
    fn diff_is_an_alias_of_plan_and_global_flags_go_anywhere() {
        let cli = Cli::try_parse_from([
            "neomantle",
            "diff",
            "--env-file",
            "a.env",
            "--format",
            "json",
            "--env-file",
            "b.env",
            "-v",
            "--no-color",
        ])
        .unwrap();
        assert_eq!(
            cli.global.env_file,
            vec![PathBuf::from("a.env"), PathBuf::from("b.env")]
        );
        assert_eq!(cli.global.verbose, 1);
        assert!(cli.global.no_color);
        let Command::Plan(args) = cli.command else {
            panic!("expected plan");
        };
        assert_eq!(args.format, PlanFormat::Json);
        assert_eq!(args.project.project, PathBuf::from("."));
    }

    #[test]
    fn creating_an_experience_has_to_be_asked_for() {
        let deploy = |args: &[&str]| {
            let cli = Cli::try_parse_from([&["neomantle", "deploy"], args].concat()).unwrap();
            let Command::Deploy(args) = cli.command else {
                panic!("expected deploy");
            };
            args
        };
        assert!(!deploy(&[]).create_experience);
        assert!(!deploy(&["--dry-run", "--allow-purchases"]).create_experience);
        assert!(deploy(&["--create-experience"]).create_experience);
        // Only deploy creates anything.
        assert!(Cli::try_parse_from(["neomantle", "plan", "--create-experience"]).is_err());
    }

    #[test]
    fn restart_flags_conflict_and_bleed_off_is_bounded() {
        assert!(Cli::try_parse_from(["neomantle", "deploy", "--restart", "--no-restart"]).is_err());
        assert!(Cli::try_parse_from(["neomantle", "restart", "--bleed-off-minutes", "0"]).is_err());
        assert!(
            Cli::try_parse_from(["neomantle", "restart", "--bleed-off-minutes", "61"]).is_err()
        );
        assert!(Cli::try_parse_from(["neomantle", "restart", "--bleed-off-minutes", "5"]).is_ok());
    }

    #[test]
    fn codegen_parses_format_dts_include_and_output() {
        let cli = Cli::try_parse_from([
            "neomantle",
            "codegen",
            "proj",
            "-e",
            "production",
            "--format",
            "luau",
            "--dts",
            "--include",
            "products,passes",
            "--include",
            "badges",
            "-o",
            "src/ids.luau",
        ])
        .unwrap();
        let Command::Codegen(args) = cli.command else {
            panic!("expected codegen");
        };
        assert_eq!(args.project.environment.as_deref(), Some("production"));
        assert_eq!(args.format, Some(CodegenFormatArg::Luau));
        assert!(args.dts);
        assert_eq!(
            args.include,
            vec![
                CodegenSectionArg::Products,
                CodegenSectionArg::Passes,
                CodegenSectionArg::Badges,
            ]
        );
        assert_eq!(args.output, Some(PathBuf::from("src/ids.luau")));
    }

    #[test]
    fn deploy_and_plan_parse_only_sections() {
        let cli = Cli::try_parse_from([
            "neomantle",
            "deploy",
            "-e",
            "production",
            "--only",
            "products,passes",
            "--only",
            "configs",
        ])
        .unwrap();
        let Command::Deploy(args) = cli.command else {
            panic!("expected deploy");
        };
        assert_eq!(
            args.only,
            vec![
                TargetSectionArg::Products,
                TargetSectionArg::Passes,
                TargetSectionArg::Configs,
            ]
        );

        let cli = Cli::try_parse_from(["neomantle", "plan", "--only", "products"]).unwrap();
        let Command::Plan(args) = cli.command else {
            panic!("expected plan");
        };
        assert_eq!(args.only, vec![TargetSectionArg::Products]);
    }
}
