//! `--env-file`: `KEY=VALUE` files loaded into the process environment.
//!
//! Precedence, lowest to highest: earlier files, later files, the real environment. A variable
//! that already has a value when neomantle starts is never changed. One that is set but empty
//! (as CI systems export secrets that are not available to a job) counts as not set: everything
//! that reads it afterwards treats it as absent, so it must not shadow the file's value either.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::PathBuf;

use anyhow::Context;

/// A line that could not be read. The line's content is deliberately not part of the message:
/// env files hold secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvFileError {
    /// 1-based.
    pub line: usize,
    pub message: &'static str,
}

impl std::fmt::Display for EnvFileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for EnvFileError {}

/// Parses env-file text into its assignments, in file order.
///
/// * blank lines and lines starting with `#` are skipped;
/// * an optional leading `export ` is ignored;
/// * a value may be double-quoted (with `\n`, `\r`, `\t`, `\\`, `\"` and `\$` escapes),
///   single-quoted (taken literally) or bare (trimmed; ` #` starts a comment);
/// * a value does not continue on the next line.
pub fn parse(text: &str) -> Result<Vec<(String, String)>, EnvFileError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut assignments = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let error = |message| EnvFileError {
            line: index + 1,
            message,
        };
        let mut line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("export") {
            if rest.starts_with([' ', '\t']) {
                line = rest.trim_start();
            }
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| error("expected KEY=VALUE"))?;
        let key = key.trim_end();
        if !is_valid_key(key) {
            return Err(error(
                "the name before `=` must be letters, digits, `_` or `.`, and not start with a digit",
            ));
        }
        let value = parse_value(value).map_err(error)?;
        assignments.push((key.to_owned(), value));
    }
    Ok(assignments)
}

fn is_valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}

/// Only whitespace or a comment may follow a closing quote.
fn check_after_quote(rest: &str) -> Result<(), &'static str> {
    let rest = rest.trim_start();
    if rest.is_empty() || rest.starts_with('#') {
        Ok(())
    } else {
        Err("unexpected text after the closing quote")
    }
}

/// `raw` is everything after the `=`.
fn parse_value(raw: &str) -> Result<String, &'static str> {
    let value = raw.trim_start();
    if let Some(quoted) = value.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = quoted.char_indices();
        while let Some((index, c)) = chars.next() {
            match c {
                '"' => {
                    check_after_quote(&quoted[index + 1..])?;
                    return Ok(out);
                }
                '\\' => match chars.next() {
                    Some((_, 'n')) => out.push('\n'),
                    Some((_, 'r')) => out.push('\r'),
                    Some((_, 't')) => out.push('\t'),
                    Some((_, escaped @ ('\\' | '"' | '$'))) => out.push(escaped),
                    Some((_, other)) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => return Err("the value's closing `\"` is missing"),
                },
                other => out.push(other),
            }
        }
        return Err("the value's closing `\"` is missing");
    }
    if let Some(quoted) = value.strip_prefix('\'') {
        let end = quoted
            .find('\'')
            .ok_or("the value's closing `'` is missing")?;
        check_after_quote(&quoted[end + 1..])?;
        return Ok(quoted[..end].to_owned());
    }
    // Bare value: a `#` only starts a comment after whitespace, so `a#b` stays whole. The
    // whitespace may be the one right after the `=` (`KEY= # nothing`).
    let end = raw
        .char_indices()
        .zip(raw.chars().skip(1))
        .find(|((_, c), next)| c.is_whitespace() && *next == '#')
        .map_or(raw.len(), |((index, _), _)| index);
    Ok(raw[..end].trim().to_owned())
}

/// Combines the assignments of several files, given in command-line order: a later file (and a
/// later line of the same file) wins.
pub fn merge(files: impl IntoIterator<Item = Vec<(String, String)>>) -> BTreeMap<String, String> {
    let mut merged = BTreeMap::new();
    for assignments in files {
        merged.extend(assignments);
    }
    merged
}

/// Whether a variable of the real environment wins over the env files: only when it holds
/// something. `value` is what the environment has for it, `None` when it is not there at all.
pub fn already_set(value: Option<&OsStr>) -> bool {
    value.is_some_and(|value| !value.is_empty())
}

/// The assignments that may be applied: those whose variable is not already set.
pub fn not_already_set(
    merged: BTreeMap<String, String>,
    is_set: &dyn Fn(&str) -> bool,
) -> Vec<(String, String)> {
    merged.into_iter().filter(|(key, _)| !is_set(key)).collect()
}

/// Reads the files and sets their variables in the process environment. Returns how many
/// variables were set.
///
/// Must run before any other thread exists (it changes the process environment).
pub fn load(paths: &[PathBuf]) -> anyhow::Result<usize> {
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read the env file {}", path.display()))?;
        let assignments =
            parse(&text).with_context(|| format!("cannot read the env file {}", path.display()))?;
        files.push(assignments);
    }
    let to_set = not_already_set(merge(files), &|key| {
        already_set(std::env::var_os(key).as_deref())
    });
    for (key, value) in &to_set {
        std::env::set_var(key, value);
    }
    Ok(to_set.len())
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn parses_the_usual_forms() {
        let text = "\u{feff}# credentials\n\
                    \n\
                    PLAIN=value\n\
                    export EXPORTED=yes\n\
                    \texport\tTABBED = spaced out  \n\
                    DOUBLE=\"two words\"\n\
                    SINGLE='lit $eral \\n'\n\
                    EMPTY=\n\
                    EMPTY_QUOTED=\"\"\n\
                    EQUALS=a=b=c\n\
                    dotted.name=1\n";
        assert_eq!(
            parse(text).unwrap(),
            pairs(&[
                ("PLAIN", "value"),
                ("EXPORTED", "yes"),
                ("TABBED", "spaced out"),
                ("DOUBLE", "two words"),
                ("SINGLE", "lit $eral \\n"),
                ("EMPTY", ""),
                ("EMPTY_QUOTED", ""),
                ("EQUALS", "a=b=c"),
                ("dotted.name", "1"),
            ])
        );
    }

    #[test]
    fn comments_and_escapes() {
        let text = "A=bare # trailing comment\n\
                    B=has#hash\n\
                    C=\"quoted # not a comment\" # comment\n\
                    D='single' # comment\n\
                    E=\"line\\nbreak \\\"q\\\" back\\\\slash \\$HOME \\x\"\n\
                    exporter=not an export line\n\
                    F= # only a comment\n\
                    G=#not-a-comment\n";
        assert_eq!(
            parse(text).unwrap(),
            pairs(&[
                ("A", "bare"),
                ("B", "has#hash"),
                ("C", "quoted # not a comment"),
                ("D", "single"),
                ("E", "line\nbreak \"q\" back\\slash $HOME \\x"),
                ("exporter", "not an export line"),
                ("F", ""),
                ("G", "#not-a-comment"),
            ])
        );
    }

    #[test]
    fn a_cookie_value_survives_untouched() {
        let cookie = "_|WARNING:-DO-NOT-SHARE-THIS.--Sharing-this-will-allow-someone-to-log-in-as-you-and-to-steal-your-ROBUX-and-items.|_ABC123==";
        let parsed = parse(&format!("ROBLOSECURITY={cookie}\n")).unwrap();
        assert_eq!(parsed, pairs(&[("ROBLOSECURITY", cookie)]));
    }

    #[test]
    fn errors_name_the_line_and_never_the_content() {
        let cases = [
            ("OK=1\njust some secret text\n", 2, "KEY=VALUE"),
            ("1BAD=x\n", 1, "name before"),
            ("=x\n", 1, "name before"),
            ("BAD KEY=x\n", 1, "name before"),
            ("A=\"unterminated\n", 1, "closing `\"`"),
            ("A='unterminated\n", 1, "closing `'`"),
            ("A=\"done\" trailing\n", 1, "after the closing quote"),
            ("A=\"ends with backslash\\", 1, "closing `\"`"),
        ];
        for (text, line, expected) in cases {
            let error = parse(text).unwrap_err();
            assert_eq!(error.line, line, "{text:?}");
            let message = error.to_string();
            assert!(message.contains(expected), "{text:?} gave `{message}`");
            assert!(!message.contains("secret"), "{message}");
        }
    }

    #[test]
    fn later_files_win_over_earlier_files() {
        let first = pairs(&[("A", "first"), ("B", "first"), ("A", "first-again")]);
        let second = pairs(&[("B", "second"), ("C", "second")]);
        let merged = merge([first, second]);
        assert_eq!(
            merged.into_iter().collect::<Vec<_>>(),
            pairs(&[("A", "first-again"), ("B", "second"), ("C", "second")])
        );
    }

    #[test]
    fn the_real_environment_wins_over_every_file() {
        let merged = merge([
            pairs(&[("FROM_FILE", "file"), ("ALREADY_SET", "file")]),
            pairs(&[("ALREADY_SET", "later file"), ("SET_BUT_EMPTY", "file")]),
        ]);
        let environment = |key: &str| match key {
            "ALREADY_SET" => Some("from the environment"),
            "SET_BUT_EMPTY" => Some(""),
            _ => None,
        };
        let is_set = |key: &str| already_set(environment(key).map(OsStr::new));
        // The empty variable does not block the file; the one with a value does.
        assert_eq!(
            not_already_set(merged, &is_set),
            pairs(&[("FROM_FILE", "file"), ("SET_BUT_EMPTY", "file")])
        );
    }

    #[test]
    fn an_empty_variable_counts_as_unset() {
        assert!(!already_set(None));
        assert!(!already_set(Some(OsStr::new(""))));
        assert!(already_set(Some(OsStr::new("value"))));
        // Only empty is "unset": whitespace is a value somebody chose.
        assert!(already_set(Some(OsStr::new(" "))));
    }

    #[test]
    fn load_fills_in_a_variable_that_is_set_but_empty() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("keys.env");
        std::fs::write(
            &file,
            "NEOMANTLE_ENVFILE_TEST_EMPTY=from-file\nNEOMANTLE_ENVFILE_TEST_FULL=from-file\n",
        )
        .unwrap();
        // Unique names: the process environment is shared by every test in this binary.
        std::env::set_var("NEOMANTLE_ENVFILE_TEST_EMPTY", "");
        std::env::set_var("NEOMANTLE_ENVFILE_TEST_FULL", "from-the-environment");

        assert_eq!(load(&[file]).unwrap(), 1);
        assert_eq!(
            std::env::var("NEOMANTLE_ENVFILE_TEST_EMPTY").as_deref(),
            Ok("from-file")
        );
        assert_eq!(
            std::env::var("NEOMANTLE_ENVFILE_TEST_FULL").as_deref(),
            Ok("from-the-environment")
        );
    }

    #[test]
    fn load_reads_files_in_order_and_reports_the_file_on_errors() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("good.env");
        let bad = dir.path().join("bad.env");
        // Unique names: the process environment is shared by every test in this binary.
        std::fs::write(
            &good,
            "NEOMANTLE_ENVFILE_TEST_A=from-file\nPATH=must-not-replace-the-real-one\n",
        )
        .unwrap();
        std::fs::write(&bad, "no equals sign here\n").unwrap();

        let path_before = std::env::var_os("PATH");
        assert_eq!(load(std::slice::from_ref(&good)).unwrap(), 1);
        assert_eq!(
            std::env::var("NEOMANTLE_ENVFILE_TEST_A").as_deref(),
            Ok("from-file")
        );
        assert_eq!(std::env::var_os("PATH"), path_before);

        let error = format!("{:#}", load(&[good, bad.clone()]).unwrap_err());
        assert!(error.contains("bad.env"), "{error}");
        assert!(error.contains("line 1"), "{error}");
        assert!(!error.contains("no equals sign"), "{error}");

        let missing = dir.path().join("missing.env");
        let error = format!("{:#}", load(&[missing]).unwrap_err());
        assert!(error.contains("missing.env"), "{error}");
    }
}
