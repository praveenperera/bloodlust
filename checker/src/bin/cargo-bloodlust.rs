//! Entry point of `cargo bloodlust`

use std::{env, process::ExitCode};

use bloodlust_checker::command::{self, CheckStatus};
use color_eyre::eyre::Report;
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: MiMalloc = MiMalloc;

fn main() -> ExitCode {
    let status = color_eyre::install()
        .and_then(|()| command::run(env::args_os().skip(1)).map_err(Report::from))
        .unwrap_or_else(|error| {
            eprintln!("error: {error:?}");
            CheckStatus::ToolFailure
        });

    ExitCode::from(status.code())
}
