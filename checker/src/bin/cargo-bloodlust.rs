//! Entry point of `cargo bloodlust`

use std::{env, panic, process::ExitCode};

use bloodlust_checker::command::{self, CheckStatus};
use color_eyre::{
    config::{HookBuilder, Theme},
    eyre::Report,
};

// use the system allocator because a huge-page arena adds startup time to every compiler call
fn main() -> ExitCode {
    // a panic would otherwise end with status 101, which is not part of the command's contract
    let status = panic::catch_unwind(run).unwrap_or(CheckStatus::ToolFailure);

    ExitCode::from(status.code())
}

fn run() -> CheckStatus {
    HookBuilder::default()
        // the text must read the same in a log file and a terminal
        .theme(Theme::new())
        .display_env_section(false)
        .display_location_section(false)
        .install()
        .and_then(|()| command::run(env::args_os().skip(1)).map_err(Report::from))
        .unwrap_or_else(|error| {
            eprintln!("error: {error:?}");
            CheckStatus::ToolFailure
        })
}
