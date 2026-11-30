//! Integration tests of the public API. Nothing here touches the network or the real git state:
//! projects live in temp dirs and the branch lookup is injected.

mod desired;
mod environments;
mod examples;
mod loading;
mod parsing;
mod schema;
mod types;

use std::path::Path;

use neomantle_config::{
    build_desired, load_config, resolve_project, Config, ConfigError, ConfigProblem, GitBranch,
    LoadedConfig, Resolution, ResolvedProject,
};
use neomantle_core::ResourceSpec;
use tempfile::TempDir;

/// Environments block used by tests that do not care about environments.
pub const ENVIRONMENTS: &str = "environments:\n  - label: dev\n    branches: [dev]\n";

/// A project in a temp dir.
pub struct TestProject {
    pub dir: TempDir,
}

impl TestProject {
    /// A project whose `neomantle.yml` is `yaml`.
    pub fn new(yaml: &str) -> Self {
        let project = TestProject {
            dir: tempfile::tempdir().expect("create temp dir"),
        };
        project.file("neomantle.yml", yaml.as_bytes())
    }

    /// A project whose config is the standard `dev` environment plus `target:\n  experience:`
    /// followed by `experience` (which must be indented by four spaces).
    pub fn with_experience(experience: &str) -> Self {
        Self::new(&format!(
            "{ENVIRONMENTS}target:\n  experience:\n{experience}"
        ))
    }

    /// Adds a file (creating parent directories).
    pub fn file(self, path: &str, content: &[u8]) -> Self {
        let full = self.dir.path().join(path);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("create parent dirs");
        }
        std::fs::write(full, content).expect("write file");
        self
    }

    /// Adds several files whose content is their own path (so every file hashes differently).
    pub fn files(mut self, paths: &[&str]) -> Self {
        for path in paths {
            self = self.file(path, path.as_bytes());
        }
        self
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn load(&self) -> Result<LoadedConfig, ConfigError> {
        load_config(self.path())
    }

    pub fn try_resolve(&self, environment: &str) -> Result<ResolvedProject, ConfigError> {
        let loaded = self.load()?;
        match resolve_project(&loaded, Some(environment), &no_git)? {
            Resolution::Resolved(project) => Ok(*project),
            Resolution::NoEnvironment { .. } => panic!("an environment label always resolves"),
        }
    }

    pub fn resolve(&self, environment: &str) -> ResolvedProject {
        self.try_resolve(environment)
            .unwrap_or_else(|error| panic!("project should resolve: {error}"))
    }

    /// The desired graph of the `dev` environment with no environment variables set.
    pub fn desired(&self) -> Vec<ResourceSpec> {
        self.desired_with_env(&no_env)
    }

    pub fn desired_with_env(&self, env: &dyn Fn(&str) -> Option<String>) -> Vec<ResourceSpec> {
        build_desired(&self.resolve("dev"), env)
            .unwrap_or_else(|error| panic!("desired graph should build: {error}"))
    }

    /// The validation problems reported when resolving the `dev` environment.
    pub fn problems(&self) -> Vec<ConfigProblem> {
        match self.try_resolve("dev") {
            Err(ConfigError::Invalid { problems, .. }) => problems,
            Err(other) => panic!("expected validation problems, got error: {other}"),
            Ok(_) => Vec::new(),
        }
    }
}

/// A branch lookup for tests where git must not be consulted.
pub fn no_git(_: &Path) -> Result<GitBranch, ConfigError> {
    panic!("git must not be consulted")
}

/// An environment with no variables.
pub fn no_env(_: &str) -> Option<String> {
    None
}

/// Parses config text.
pub fn parse(yaml: &str) -> Result<Config, ConfigError> {
    neomantle_config::parse_config(yaml, Path::new("neomantle.yml"))
}

/// Parses config text that is expected to be valid.
pub fn parse_ok(yaml: &str) -> Config {
    parse(yaml).unwrap_or_else(|error| panic!("config should parse: {error}"))
}

/// Parses a config made of the standard environments and the given experience body (indented by
/// four spaces).
pub fn parse_experience(experience: &str) -> Result<Config, ConfigError> {
    parse(&format!(
        "{ENVIRONMENTS}target:\n  experience:\n{experience}"
    ))
}

/// The spec with the given id.
pub fn spec<'a>(specs: &'a [ResourceSpec], id: &str) -> &'a ResourceSpec {
    specs.iter().find(|spec| spec.id == id).unwrap_or_else(|| {
        panic!(
            "no resource `{id}` in {:?}",
            specs.iter().map(|spec| &spec.id).collect::<Vec<_>>()
        )
    })
}

/// The ids of the specs, in order.
pub fn ids(specs: &[ResourceSpec]) -> Vec<&str> {
    specs.iter().map(|spec| spec.id.as_str()).collect()
}

/// An empty problem list, typed so it can be compared with `assert_eq!`.
pub fn no_problems() -> Vec<ConfigProblem> {
    Vec::new()
}
