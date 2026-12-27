//! Compiler messages, shown while Cargo runs the way Cargo itself would show them

use std::{
    env,
    ffi::OsStr,
    io::{self, IsTerminal},
};

use cargo_metadata::Message;

use super::{config, environment, process::Shown};

/// Erases the progress bar that Cargo leaves on the current line of a terminal
const ERASE_LINE: &str = "\r\x1b[K";

/// How messages look on the standard error of this process
#[derive(Debug, Clone, Copy)]
pub(super) struct Style {
    is_colored: bool,
    has_progress: bool,
}

impl Style {
    /// Follows the settings of Cargo, in its order
    pub(super) fn detect() -> Self {
        let term = env::var_os("TERM");
        let is_terminal = io::stderr().is_terminal() && term.as_deref() != Some(OsStr::new("dumb"));
        let choice = environment::var("CARGO_TERM_COLOR")
            .and_then(|choice| choice.into_string().ok())
            .or_else(configured_color);

        Self {
            is_colored: match choice.as_deref() {
                Some("always") => true,
                Some("never") => false,
                // Cargo itself refuses anything but `auto`
                _ => is_terminal && term.is_some() && environment::var("NO_COLOR").is_none(),
            },
            has_progress: is_terminal,
        }
    }

    /// Returns the option that makes Cargo report each message with its rendered text
    pub(super) fn message_format(self) -> &'static OsStr {
        OsStr::new(if self.is_colored {
            "--message-format=json-diagnostic-rendered-ansi"
        } else {
            "--message-format=json"
        })
    }

    /// Tells whether Cargo draws a progress bar, which works on the terminal itself only
    pub(super) const fn has_progress(self) -> bool {
        self.has_progress
    }

    /// Prints compiler messages, then the lines that Cargo wrote for people
    pub(super) fn show(self, shown: &Shown) {
        for message in Message::parse_stream(shown.stdout.as_slice()).flatten() {
            if let Message::CompilerMessage(event) = message
                && let Some(text) = event.message.rendered
            {
                let erase = if self.has_progress { ERASE_LINE } else { "" };
                super::print_error(&format!("{erase}{text}"));
            }
        }
        if !shown.stderr.is_empty() {
            super::print_error(&String::from_utf8_lossy(&shown.stderr));
        }
    }
}

// Cargo's config subcommand is unstable. Follow the nearest explicit term.color
// for display only. Cargo itself still parses the full build configuration
fn configured_color() -> Option<String> {
    let root = env::current_dir().ok()?;
    config::paths(&root).find_map(|path| {
        let doc = config::document(&path).ok()?;
        Some(doc.get("term")?.get("color")?.as_str()?.to_owned())
    })
}
