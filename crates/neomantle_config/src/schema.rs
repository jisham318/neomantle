//! JSON schema of `neomantle.yml`, for editor completion and validation.

use crate::config::Config;

/// The JSON Schema (draft-07) of the config file, pretty-printed. Field descriptions come from
/// the doc comments in [`crate::config`].
pub fn json_schema() -> String {
    let mut schema = schemars::schema_for!(Config);
    let metadata = schema.schema.metadata();
    metadata.title = Some("neomantle.yml".to_owned());
    serde_json::to_string_pretty(&schema).unwrap_or_else(|_| "{}".to_owned())
}
