//! Terminal output: colour decisions, stderr/stdout writing, and the `log` logger.
//!
//! Everything a person reads goes to stderr; stdout carries only machine output.

use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use anyhow::Context;

static COLOR: AtomicBool = AtomicBool::new(false);
static VERBOSITY: AtomicU8 = AtomicU8::new(0);

/// Whether to emit ANSI colours. Rendering functions take one so they can be tested (and
/// written to files) without colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub color: bool,
}

impl Style {
    /// No colour.
    pub const PLAIN: Style = Style { color: false };

    /// The style chosen at startup for stderr.
    pub fn current() -> Style {
        Style {
            color: COLOR.load(Ordering::Relaxed),
        }
    }

    fn paint(self, code: &str, text: &str) -> String {
        if self.color && !text.is_empty() {
            format!("\u{1b}[{code}m{text}\u{1b}[0m")
        } else {
            text.to_owned()
        }
    }

    pub fn green(self, text: &str) -> String {
        self.paint("32", text)
    }

    pub fn yellow(self, text: &str) -> String {
        self.paint("33", text)
    }

    pub fn red(self, text: &str) -> String {
        self.paint("31", text)
    }

    pub fn magenta(self, text: &str) -> String {
        self.paint("35", text)
    }

    pub fn bold(self, text: &str) -> String {
        self.paint("1", text)
    }

    pub fn dim(self, text: &str) -> String {
        self.paint("2", text)
    }
}

/// Colour is used only when nothing turns it off: not `--no-color`, not a non-empty `NO_COLOR`,
/// and stderr is a terminal.
pub fn decide_color(no_color_flag: bool, no_color_env: Option<&str>, stderr_is_tty: bool) -> bool {
    !no_color_flag && no_color_env.is_none_or(str::is_empty) && stderr_is_tty
}

/// Sets the colour choice and installs the logger. Call once, before anything is printed.
pub fn init(color: bool, verbosity: u8) {
    COLOR.store(color, Ordering::Relaxed);
    VERBOSITY.store(verbosity, Ordering::Relaxed);
    // Only fails when a logger is already installed, which leaves that one in place.
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(match verbosity {
            0 => log::LevelFilter::Info,
            1 => log::LevelFilter::Debug,
            _ => log::LevelFilter::Trace,
        });
    }
}

/// True with `-v`.
pub fn verbose() -> bool {
    VERBOSITY.load(Ordering::Relaxed) > 0
}

/// Writes text to stderr, adding a newline when it does not end with one. Write errors (a
/// closed pipe) are ignored: there is nowhere left to report them.
pub fn eprint(text: &str) {
    let stderr = io::stderr().lock();
    // `anstream` turns the escape codes into console calls on Windows terminals that need
    // it, and strips them when colour is off.
    let mut stream = if Style::current().color {
        anstream::AutoStream::always(stderr)
    } else {
        anstream::AutoStream::never(stderr)
    };
    let _ = stream.write_all(text.as_bytes());
    if !text.ends_with('\n') {
        let _ = stream.write_all(b"\n");
    }
    let _ = stream.flush();
}

/// Writes a question to stderr without a newline, for an answer typed on the same line.
pub fn prompt(text: &str) {
    let mut stderr = io::stderr().lock();
    let _ = stderr.write_all(text.as_bytes());
    let _ = stderr.flush();
}

/// A plain progress or information line.
pub fn note(text: &str) {
    eprint(text);
}

/// A blank line between sections.
pub fn blank() {
    eprint("");
}

pub fn warn(text: &str) {
    let style = Style::current();
    eprint(&format!("{} {text}", style.yellow("warning:")));
}

pub fn error(text: &str) {
    let style = Style::current();
    eprint(&format!("{} {text}", style.red("error:")));
}

/// Prints an error with its causes. A cause whose text the message above it already contains
/// (as `thiserror` messages that embed their source do) is not repeated.
pub fn error_chain(error: &anyhow::Error) {
    let mut printed = error.to_string();
    self::error(&printed);
    for cause in error.chain().skip(1) {
        let text = cause.to_string();
        if !printed.contains(&text) {
            eprint(&format!("  caused by: {text}"));
            printed = text;
        }
    }
}

/// Writes machine output to `file`, or to stdout when there is none.
pub fn write_output(text: &str, file: Option<&Path>) -> anyhow::Result<()> {
    match file {
        Some(path) => {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("cannot create the directory {}", parent.display()))?;
            }
            std::fs::write(path, text)
                .with_context(|| format!("cannot write {}", path.display()))?;
            note(&format!("Wrote {}", path.display()));
            Ok(())
        }
        None => {
            let mut stdout = io::stdout().lock();
            match stdout
                .write_all(text.as_bytes())
                .and_then(|()| stdout.flush())
            {
                // The reader went away (`| head`); that is not our failure.
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
                other => other.context("cannot write to stdout"),
            }
        }
    }
}

struct StderrLogger;

static LOGGER: StderrLogger = StderrLogger;

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        if metadata.level() > log::max_level() {
            return false;
        }
        // Below `-vv` only neomantle's own crates may be chatty; dependencies get to warn.
        metadata.level() <= log::Level::Warn
            || metadata.target().starts_with("neomantle")
            || VERBOSITY.load(Ordering::Relaxed) >= 2
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let style = Style::current();
        let message = record.args().to_string();
        let line = match record.level() {
            log::Level::Error => format!("{} {message}", style.red("error:")),
            log::Level::Warn => format!("{} {message}", style.yellow("warning:")),
            log::Level::Info => message,
            log::Level::Debug => style.dim(&format!("debug: {message}")),
            log::Level::Trace => style.dim(&format!("trace: [{}] {message}", record.target())),
        };
        eprint(&line);
    }

    fn flush(&self) {
        let _ = io::stderr().flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_needs_a_terminal_and_no_opt_out() {
        assert!(decide_color(false, None, true));
        assert!(decide_color(false, Some(""), true));
        assert!(!decide_color(true, None, true));
        assert!(!decide_color(false, Some("1"), true));
        assert!(!decide_color(false, None, false));
    }

    #[test]
    fn plain_style_adds_nothing() {
        assert_eq!(Style::PLAIN.red("x"), "x");
        assert_eq!(Style { color: true }.red("x"), "\u{1b}[31mx\u{1b}[0m");
        assert_eq!(Style { color: true }.red(""), "");
    }

    #[test]
    fn error_chain_text_is_not_duplicated() {
        // Exercised through the same rule `error_chain` uses.
        let inner = std::io::Error::other("disk on fire");
        let error = anyhow::Error::new(inner).context("cannot write state: disk on fire");
        let top = error.to_string();
        let repeated: Vec<String> = error
            .chain()
            .skip(1)
            .map(ToString::to_string)
            .filter(|cause| !top.contains(cause))
            .collect();
        assert!(repeated.is_empty());
    }
}
