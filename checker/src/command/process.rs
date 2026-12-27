//! Child processes that share one deadline and never outlive it

use std::{
    fs::{self, File},
    io::{self, Read},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use thiserror::Error;

const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Keeps messages close to the lines that Cargo itself writes to a terminal
const SHOW_INTERVAL: Duration = Duration::from_millis(1);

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
    supervise(
        program,
        command,
        stdout,
        deadline,
        POLL_INTERVAL,
        |_| Ok(()),
    )
}

/// Files that hold the output of a program while it is shown
pub(super) struct Transcript<'a> {
    pub(super) stdout: &'a Path,
    /// Unset when the program writes straight to the terminal, which it needs for a progress bar
    pub(super) stderr: Option<&'a Path>,
}

/// Complete new lines of a program
///
/// Standard output has everything that the program wrote there before the lines of standard error
pub(super) struct Shown {
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
}

/// Does the same as [`run`] and passes on complete lines as they appear
///
/// `show` gets each line once, including those written just before the end or a timeout
pub(super) fn run_shown(
    program: &'static str,
    command: &mut Command,
    transcript: &Transcript<'_>,
    deadline: Deadline,
    mut show: impl FnMut(&Shown),
) -> Result<(), ProcessError> {
    let follow = |source| ProcessError::Follow { program, source };
    let mut stderr = None;
    if let Some(path) = transcript.stderr {
        command.stderr(File::create(path).map_err(follow)?);
        stderr = Some(Lines::open(path).map_err(follow)?);
    }
    let mut stdout = None;
    let observe = |step| {
        let stdout = match &mut stdout {
            Some(lines) => lines,
            None => stdout.insert(Lines::open(transcript.stdout)?),
        };
        // this order keeps a compiler error above the line of Cargo that refers to it
        let stderr = match &mut stderr {
            Some(lines) => lines.advance(step)?,
            None => Vec::new(),
        };
        let stdout = stdout.advance(step)?;
        show(&Shown { stdout, stderr });

        Ok(())
    };

    supervise(
        program,
        command,
        transcript.stdout,
        deadline,
        SHOW_INTERVAL,
        observe,
    )
}

/// What the output of a program can still become
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Running,
    Ended,
}

/// Part of a growing file that nobody has seen yet
struct Lines {
    file: File,
    unseen: Vec<u8>,
}

impl Lines {
    fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            file: File::open(path)?,
            unseen: Vec::new(),
        })
    }

    /// Returns the complete lines that were added, and at the end also an incomplete one
    fn advance(&mut self, step: Step) -> io::Result<Vec<u8>> {
        let start = self.unseen.len();
        self.file.read_to_end(&mut self.unseen)?;
        let end = match step {
            Step::Ended => self.unseen.len(),
            // the program may be in the middle of its last line
            Step::Running => self.unseen[start..]
                .iter()
                .rposition(|&byte| byte == b'\n')
                .map_or(0, |newline| start + newline + 1),
        };

        Ok(self.unseen.drain(..end).collect())
    }
}

/// Waits for a program and calls `observe` after each look at it, for the last time when it ended
fn supervise(
    program: &'static str,
    command: &mut Command,
    stdout: &Path,
    deadline: Deadline,
    longest_pause: Duration,
    mut observe: impl FnMut(Step) -> io::Result<()>,
) -> Result<(), ProcessError> {
    let follow = |source| ProcessError::Follow { program, source };
    let output = File::create(stdout).map_err(follow)?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(output)
        .spawn()
        .map_err(|source| ProcessError::Start { program, source })?;

    // fast version probes should not each cost a full polling interval
    let mut pause = Duration::from_millis(1);
    let status = loop {
        if let Some(status) = child.try_wait().map_err(follow)? {
            break status;
        }
        if deadline.has_passed() {
            stop_tree(&mut child).map_err(follow)?;
            observe(Step::Ended).map_err(follow)?;
            return Err(ProcessError::Timeout {
                program,
                limit: deadline.limit,
            });
        }
        if let Err(error) = observe(Step::Running) {
            stop_tree(&mut child).map_err(follow)?;
            return Err(follow(error));
        }
        thread::sleep(pause);
        pause = (pause * 2).min(longest_pause);
    };
    observe(Step::Ended).map_err(follow)?;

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
