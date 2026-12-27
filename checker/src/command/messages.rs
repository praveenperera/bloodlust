//! Compiler messages, shown while Cargo runs the way Cargo itself would show them

use std::{
    env,
    ffi::OsStr,
    fs,
    io::{self, IsTerminal},
    process::Stdio,
};

use cargo_metadata::Message;

use super::{
    environment,
    process::{self, Deadline, Shown},
    run_directory::RunDirectory,
    toolchain::Toolchain,
};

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
    pub(super) fn detect(toolchain: &Toolchain, run: &RunDirectory, deadline: Deadline) -> Self {
        let term = env::var_os("TERM");
        let is_terminal = io::stderr().is_terminal() && term.as_deref() != Some(OsStr::new("dumb"));
        let choice = environment::var("CARGO_TERM_COLOR")
            .and_then(|choice| choice.into_string().ok())
            .or_else(|| configured_color(toolchain, run, deadline));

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

/// Asks Cargo for `term.color`, which any of several configuration files can set
fn configured_color(
    toolchain: &Toolchain,
    run: &RunDirectory,
    deadline: Deadline,
) -> Option<String> {
    let mut command = toolchain.cargo();
    command
        .args(["-Zunstable-options", "config", "get", "term.color"])
        .arg("--format=json-value")
        // an unset value is an error of this request only
        .stderr(Stdio::null());
    let output = run.path("color.json");
    process::run("cargo config", &mut command, &output, deadline).ok()?;

    serde_json::from_slice(&fs::read(output).ok()?).ok()
}
