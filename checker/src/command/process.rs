//! Child processes that share one deadline and never outlive it

use std::{
    fs::{self, File},
    io,
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use thiserror::Error;

const POLL_INTERVAL: Duration = Duration::from_millis(20);

const SIGKILL: i32 = 9;
const SIGSTOP: i32 = 19;

// SAFETY: this is the signature of `kill` in the C library that std already links on Linux
unsafe extern "C" {
    /// Sends a signal, which cannot affect the memory of this process
    safe fn kill(pid: i32, signal: i32) -> i32;
}

/// Program that did not finish successfully
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ProcessError {
    /// The program did not start
    #[error("cannot start {program}")]
    Start {
        /// What was started
        program: &'static str,
        /// Cause
        source: io::Error,
    },
    /// The program could not be observed
    #[error("cannot follow {program}")]
    Follow {
        /// What was running
        program: &'static str,
        /// Cause
        source: io::Error,
    },
    /// The program ran past the deadline and was killed
    #[error("{program} did not finish within {} seconds and was stopped. Raise `--timeout` for a large build", limit.as_secs())]
    Timeout {
        /// What was running
        program: &'static str,
        /// Limit of the whole run
        limit: Duration,
    },
    /// The program reported a failure or was killed
    #[error("{program} failed with {status}")]
    Failed {
        /// What was running
        program: &'static str,
        /// Exit code or signal
        status: ExitStatus,
    },
}

/// End of a whole run
#[derive(Debug, Clone, Copy)]
pub(super) struct Deadline {
    started: Instant,
    limit: Duration,
}

impl Deadline {
    pub(super) fn after(limit: Duration) -> Self {
        Self {
            started: Instant::now(),
            limit,
        }
    }

    pub(super) fn has_passed(self) -> bool {
        self.started.elapsed() >= self.limit
    }
}

/// Runs a program to success and leaves its standard output in the file `stdout`
///
/// Standard error goes to the user. A file cannot fill up or stay open like a pipe, so a stray
/// grandchild never blocks the command
pub(super) fn run(
    program: &'static str,
    command: &mut Command,
    stdout: &Path,
    deadline: Deadline,
) -> Result<(), ProcessError> {
    let follow = |source| ProcessError::Follow { program, source };
    let output = File::create(stdout).map_err(follow)?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(output)
        .spawn()
        .map_err(|source| ProcessError::Start { program, source })?;

    // fast version probes should not each cost a full polling interval
    let mut interval = Duration::from_millis(1);
    let status = loop {
        if let Some(status) = child.try_wait().map_err(follow)? {
            break status;
        }
        if deadline.has_passed() {
            stop_tree(&mut child).map_err(follow)?;
            return Err(ProcessError::Timeout {
                program,
                limit: deadline.limit,
            });
        }
        thread::sleep(interval);
        interval = (interval * 2).min(POLL_INTERVAL);
    };

    if status.success() {
        Ok(())
    } else {
        Err(ProcessError::Failed { program, status })
    }
}

/// Kills a child with everything it started
///
/// Cargo leaves its compilers running when it dies. A process group of its own would also cover
/// them, but then Ctrl-C in a terminal would no longer reach Cargo
fn stop_tree(child: &mut Child) -> io::Result<()> {
    // each process is stopped before its children are listed, so none can appear afterwards
    let mut processes = vec![child.id()];
    let mut next = 0;
    while let Some(pid) = processes.get(next).copied() {
        signal(pid, SIGSTOP);
        processes.extend(children(pid));
        next += 1;
    }
    for pid in processes {
        signal(pid, SIGKILL);
    }

    child.wait().map(drop)
}

fn signal(pid: u32, signal: i32) {
    // a process that already ended needs no signal, so a failure is fine
    if let Ok(pid) = i32::try_from(pid) {
        kill(pid, signal);
    }
}

fn children(pid: u32) -> Vec<u32> {
    let Ok(threads) = fs::read_dir(format!("/proc/{pid}/task")) else {
        return Vec::new();
    };

    threads
        .flatten()
        .filter_map(|thread| fs::read_to_string(thread.path().join("children")).ok())
        .flat_map(|list| {
            list.split_ascii_whitespace()
                .filter_map(|pid| pid.parse().ok())
                .collect::<Vec<_>>()
        })
        .collect()
}
