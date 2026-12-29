//! Protocol and timed loop of one worker process
//!
//! A worker proves its setup and checks every output before the timer starts, then repeats whole
//! passes in chunks. One process gives one sample, whatever its number of chunks

use std::{
    env, panic,
    sync::Barrier,
    thread,
    time::{Duration, Instant},
};

use bloodlust::{SetupError, prepare_counting};
use color_eyre::eyre::{OptionExt, Result, bail, ensure, eyre};
use rustix::{
    thread::{CpuSet, sched_getaffinity, sched_setaffinity},
    time::{ClockId, clock_gettime},
};
use serde::{Deserialize, Serialize};

use crate::{
    steps::Charge,
    storage::{Kind, Load},
};

/// What a program does with the allocation requests of its measured functions
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accounting {
    /// The global allocator has no wrapper
    Absent,
    /// The wrapper is installed, but no measured call ever starts
    Idle,
    /// The wrapper is installed and every operation runs under a guard
    Guarded,
}

/// Work with a fixed input and a reference for its whole output
pub trait Workload {
    /// Operations in one pass
    const OPERATIONS: u64;

    /// Input and output storage of one worker
    type State;

    /// Loads the input and reserves the output
    fn state() -> Self::State;

    /// Runs a single operation
    fn once(state: &mut Self::State);

    /// Runs one pass and counts its completed operations
    fn pass(state: &mut Self::State) -> u64;

    /// Compares the full output of a pass with the reference, then proves that a wrong output fails
    ///
    /// # Errors
    ///
    /// Fails when the output is wrong or when a wrong output passes
    fn verify(state: &mut Self::State) -> Result<()>;

    /// Checks the allocation totals of a pass, for workloads that allocate
    ///
    /// # Errors
    ///
    /// Fails when the totals are not exact
    fn verify_accounting(_: &mut Self::State, _: Accounting) -> Result<()> {
        Ok(())
    }

    /// Checks what the timed passes left behind
    ///
    /// # Errors
    ///
    /// Fails when the output is wrong
    fn verify_last(state: &Self::State) -> Result<()>;
}

/// Kind of work that the harness can ask for
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Job {
    /// Frames of 64 by 64 pixels, with the pixel loop in one shared function
    Frame,
    /// The same frames, with the pixel loop inlined into the function of each variant
    FrameInline,
    /// Copies into new allocations
    Copy,
    /// Exports through the consuming methods
    ExportDirect,
    /// Exports through the scoped protocol
    ExportScoped,
    /// Calls that do nothing, for diagnosis only
    Empty,
    /// Lists of unknown length in one kind of storage
    Storage(Load, Kind),
    /// ASCII word scan with explicit work charges
    Steps(Charge),
}

/// Amount of work for one process
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// Threads that each run the full plan
    pub workers: u32,
    /// Chunks that run before the timer starts
    pub warmup: u32,
    /// Timed chunks
    pub chunks: u32,
    /// Passes in one chunk
    pub passes: u32,
}

/// What a worker process should do
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum Request {
    /// Prepare the main thread when the variant needs it, then exit
    Startup,
    /// Time the first preparation of fresh threads
    Prepare {
        /// Number of threads, one after another
        threads: u32,
    },
    /// Run a workload
    Measure {
        /// Workload to run
        job: Job,
        /// Amount of work
        plan: Plan,
    },
    /// Run a workload without a clock, for a tool that counts instructions
    Repeat {
        /// Workload to run
        job: Job,
        /// Passes after the checks
        passes: u32,
    },
}

/// Times of every chunk of one worker thread
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkTimes {
    /// CPU time of the thread in nanoseconds
    pub cpu_ns: Vec<u64>,
    /// Elapsed time in nanoseconds
    pub wall_ns: Vec<u64>,
}

/// Verified result of a workload
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Measured {
    /// Operations counted inside the timed section, over all threads
    pub completed: u64,
    /// Operations in one chunk of one thread
    pub operations_per_chunk: u64,
    /// Time from the first start to the last end
    pub elapsed_ns: u64,
    /// One entry for each thread
    pub workers: Vec<ChunkTimes>,
}

/// Workload that one program supports
pub struct Task {
    job: Job,
    run: fn(Plan, Accounting) -> Result<Measured>,
    repeat: fn(u32, Accounting) -> Result<u64>,
}

impl Task {
    /// Offers `W` under the name `job`
    pub const fn new<W: Workload>(job: Job) -> Self {
        Self {
            job,
            run: measure::<W>,
            repeat: repeat::<W>,
        }
    }
}

/// Answers the request in the first argument with one line of JSON
///
/// # Errors
///
/// Fails when the request is malformed, the program does not match `accounting` or an output is
/// wrong
pub fn serve(accounting: Accounting, tasks: &[Task]) -> Result<()> {
    let argument = env::args().nth(1).ok_or_eyre("missing request")?;
    let find = |job| {
        tasks
            .iter()
            .find(|task| task.job == job)
            .ok_or_else(|| eyre!("this variant has no {job:?} workload"))
    };
    match serde_json::from_str(&argument)? {
        Request::Startup => {
            if accounting == Accounting::Guarded {
                prepare_counting()?;
            }
        }
        Request::Prepare { threads } => {
            let times = (0..threads)
                .map(|_| on_new_thread(time_preparation)?)
                .collect::<Result<Vec<_>>>()?;
            println!("{}", serde_json::to_string(&times)?);
        }
        Request::Measure { job, plan } => {
            let measured = (find(job)?.run)(plan, accounting)?;
            println!("{}", serde_json::to_string(&measured)?);
        }
        Request::Repeat { job, passes } => {
            println!("{}", (find(job)?.repeat)(passes, accounting)?);
        }
    }

    Ok(())
}

fn time_preparation() -> Result<u64> {
    let start = Instant::now();
    let prepared = prepare_counting();
    let elapsed = start.elapsed();
    prepared?;

    nanoseconds(elapsed)
}

/// Runs `body` on a thread that has never been prepared
fn on_new_thread<T: Send>(body: impl FnOnce() -> T + Send) -> Result<T> {
    thread::scope(|scope| scope.spawn(body).join()).map_err(|_| eyre!("a thread panicked"))
}

/// Fails unless the allocator and the guards are what the variant claims
fn verify_setup<W: Workload>(accounting: Accounting) -> Result<()> {
    let probe = on_new_thread(prepare_counting)?;
    let expected = match accounting {
        Accounting::Absent => Err(SetupError::ProbeFailed),
        Accounting::Idle | Accounting::Guarded => Ok(()),
    };
    ensure!(
        probe == expected,
        "{accounting:?} but the probe gave {probe:?}"
    );

    // a guard refuses to run on an unprepared thread, so a removed guard cannot go unnoticed
    let hook = panic::take_hook();
    panic::set_hook(Box::new(|_| {}));
    let refused = on_new_thread(|| W::once(&mut W::state())).is_err();
    panic::set_hook(hook);
    ensure!(
        refused == (accounting == Accounting::Guarded),
        "{accounting:?} but an unprepared call was refused: {refused}"
    );

    Ok(())
}

/// Result of one thread, with instants that are comparable between threads
struct Finished {
    start: Instant,
    end: Instant,
    completed: u64,
    times: ChunkTimes,
}

fn measure<W: Workload>(plan: Plan, accounting: Accounting) -> Result<Measured> {
    ensure!(
        plan.workers > 0 && plan.chunks > 0 && plan.passes > 0,
        "{plan:?} measures nothing"
    );
    verify_setup::<W>(accounting)?;

    let barrier = Barrier::new(plan.workers as usize);
    let finished = thread::scope(|scope| {
        let threads = (0..plan.workers)
            .map(|worker| {
                let barrier = &barrier;
                scope.spawn(move || {
                    // a failure must not leave the other workers waiting, so it is reported later
                    let pinned = pin_to(worker);
                    let finished = work::<W>(plan, accounting, barrier);
                    pinned.and(finished)
                })
            })
            .collect::<Vec<_>>();

        threads
            .into_iter()
            .map(|thread| match thread.join() {
                Ok(result) => result,
                Err(_) => bail!("a worker panicked"),
            })
            .collect::<Result<Vec<_>>>()
    })?;

    let start = finished.iter().map(|thread| thread.start).min();
    let end = finished.iter().map(|thread| thread.end).max();
    let elapsed = start.zip(end).ok_or_eyre("no worker ran")?;
    let operations_per_chunk = W::OPERATIONS * u64::from(plan.passes);
    let completed = finished.iter().map(|thread| thread.completed).sum();
    ensure!(
        completed == operations_per_chunk * u64::from(plan.chunks) * u64::from(plan.workers),
        "only {completed} operations completed"
    );

    Ok(Measured {
        completed,
        operations_per_chunk,
        elapsed_ns: nanoseconds(elapsed.1 - elapsed.0)?,
        workers: finished.into_iter().map(|thread| thread.times).collect(),
    })
}

fn work<W: Workload>(plan: Plan, accounting: Accounting, barrier: &Barrier) -> Result<Finished> {
    let ready = panic::catch_unwind(|| warm_state::<W>(plan, accounting));
    // a failed worker still arrives, because the others would wait for it forever
    barrier.wait();
    let mut state = ready.map_err(|_| eyre!("a worker panicked before its timer started"))??;

    let mut completed = 0;
    let mut times = ChunkTimes {
        cpu_ns: Vec::with_capacity(plan.chunks as usize),
        wall_ns: Vec::with_capacity(plan.chunks as usize),
    };
    let start = Instant::now();
    for _ in 0..plan.chunks {
        let wall = Instant::now();
        let cpu = cpu_time()?;
        for _ in 0..plan.passes {
            completed += W::pass(&mut state);
        }
        times.cpu_ns.push(nanoseconds(cpu_time()? - cpu)?);
        times.wall_ns.push(nanoseconds(wall.elapsed())?);
    }
    let end = Instant::now();
    W::verify_last(&state)?;

    Ok(Finished {
        start,
        end,
        completed,
        times,
    })
}

/// Runs the checks and then a number of passes, and returns the completed operations
fn repeat<W: Workload>(passes: u32, accounting: Accounting) -> Result<u64> {
    let plan = Plan {
        workers: 1,
        warmup: 0,
        chunks: 1,
        passes,
    };
    verify_setup::<W>(accounting)?;
    let mut state = warm_state::<W>(plan, accounting)?;

    Ok((0..passes).map(|_| W::pass(&mut state)).sum())
}

/// Loads the input, checks every output and total, then runs the untimed passes
fn warm_state<W: Workload>(plan: Plan, accounting: Accounting) -> Result<W::State> {
    // the timed thread of an idle variant stays unprepared, as in a program without guards
    if accounting == Accounting::Guarded {
        prepare_counting()?;
    }
    let mut state = W::state();
    W::verify(&mut state)?;
    on_new_thread(|| {
        if accounting != Accounting::Absent {
            prepare_counting()?;
        }
        W::verify_accounting(&mut W::state(), accounting)
    })??;
    for _ in 0..plan.warmup * plan.passes {
        W::pass(&mut state);
    }

    Ok(state)
}

/// Moves this thread to one CPU of the process, so that two workers never share one
fn pin_to(worker: u32) -> Result<()> {
    let allowed = sched_getaffinity(None)?;
    let cpu = (0..CpuSet::MAX_CPU)
        .filter(|cpu| allowed.is_set(*cpu))
        .cycle()
        .nth(worker as usize)
        .ok_or_eyre("the process may not use any CPU")?;
    let mut only = CpuSet::new();
    only.set(cpu);

    Ok(sched_setaffinity(None, &only)?)
}

/// Reads the CPU time of this thread, which excludes time spent waiting for a busy CPU
fn cpu_time() -> Result<Duration> {
    Ok(clock_gettime(ClockId::ThreadCPUTime).try_into()?)
}

fn nanoseconds(duration: Duration) -> Result<u64> {
    Ok(duration.as_nanos().try_into()?)
}
