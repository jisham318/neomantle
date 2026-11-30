//! `neomantle schema`.

use super::Outcome;
use crate::term;

pub fn run() -> anyhow::Result<Outcome> {
    let mut schema = neomantle_config::json_schema();
    if !schema.ends_with('\n') {
        schema.push('\n');
    }
    term::write_output(&schema, None)?;
    Ok(Outcome::Success)
}
