//! Holds the public signatures in place while their implementations change

// names items of every feature
#![cfg(feature = "default")]

use std::{
    array::IntoIter,
    fs::File,
    io::{self, BufWriter},
    mem::MaybeUninit,
};

use bloodlust::{
    __private::{BudgetGuard, enter_budget},
    CollectResult, Counting, Excess, Limits, Rejected, Run, Scratch, ScratchFull, ScratchVecExt,
    SetupError, Steps, StepsExhausted, check,
    linear::{self, Abort, Closed, Disconnected, Duty, Open, Outcome, Queue, Resource, Unfinished},
    prepare_counting,
};
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

type Checker = fn(Limits, fn() -> u8) -> Result<Run<u8>, SetupError>;

struct Buffer(Vec<u8>);

impl Resource for Buffer {
    type Output = Vec<u8>;
    type Error = &'static str;
    type View<'a> = &'a mut Vec<u8>;

    fn view(&mut self) -> Self::View<'_> {
        &mut self.0
    }

    fn finish(self) -> Result<Self::Output, Self::Error> {
        Ok(self.0)
    }

    fn abort(self) -> Result<(), Self::Error> {
        Err("cleanup failed")
    }
}

fn close<'id>(open: Open<'id, Buffer>, cause: Option<&'static str>) -> Closed<'id, Buffer> {
    match cause {
        Some(error) => open.abort(Abort::Failed(error)),
        None => open.finish(),
    }
}

#[test]
fn limits_report_only_the_dimensions_they_bound() {
    let bounds = |limits: Limits| (limits.max_requests(), limits.max_bytes());

    assert_eq!(bounds(Limits::NONE), (Some(0), Some(0)));
    assert_eq!(bounds(Limits::requests(4)), (Some(4), None));
    assert_eq!(bounds(Limits::bytes(4096)), (None, Some(4096)));
    assert_eq!(bounds(Limits::both(4, 4096)), (Some(4), Some(4096)));
}

#[test]
fn scopes_keep_both_abort_errors() {
    let finished = linear::run(Buffer(vec![1]), |mut open| {
        open.view().push(2);
        close(open, None)
    });
    assert_eq!(finished, Outcome::Finished(Ok(vec![1, 2])));

    let aborted = linear::run(Buffer(Vec::new()), |open| close(open, Some("write failed")));
    assert_eq!(
        aborted,
        Outcome::Aborted {
            cause: Abort::Failed("write failed"),
            cleanup: Err("cleanup failed"),
        }
    );
}

#[test]
fn obligation_signatures_are_stable() {
    type Refused = Unfinished<Duty, Disconnected>;
    type End = fn(Duty) -> Result<(), u8>;
    type Stopped = Unfinished<Vec<Duty>, u8>;

    let _: fn(Vec<Duty>, fn(Duty)) = linear::drain;
    let _: fn(Vec<Duty>, End) -> Result<(), Stopped> = linear::try_drain;
    let _: fn(BufWriter<File>) -> io::Result<File> = linear::finish_writer;
    let _: fn(&linear::Sender<'static, Duty>, Duty) -> Result<(), Refused> = linear::Sender::send;
    let _: fn(&linear::Receiver<'static, Duty>) -> Option<Duty> = linear::Receiver::receive;
    let _: fn(Queue<Duty>) -> Vec<Duty> = Queue::into_rest;

    // a constant context has to accept the whole life of a duty
    const { Duty::new().fulfil() }
}

#[test]
fn meter_signatures_are_stable() {
    // naming the types is the check, because calling them needs a working meter
    let _: fn() -> Result<(), SetupError> = prepare_counting;
    let _: Checker = check;
    let _: fn(Limits, &'static str) -> BudgetGuard = enter_budget;

    let value = |run: Run<u8>| match run {
        Run::Within { value, usage: _ } | Run::Incomplete { value, reason: _ } => (value, None),
        Run::Exceeded {
            value,
            usage: _,
            excess,
        } => (value, Some(excess)),
    };
    let _: fn(Run<u8>) -> (u8, Option<Excess>) = value;
}

#[test]
fn the_same_helper_accepts_a_budget_or_a_loan() {
    fn spend(steps: &mut Steps<'_>) -> Result<(), StepsExhausted> {
        steps.tick()?;
        steps.tick_n(2)
    }

    let mut steps: Steps<'static> = Steps::new(5_u64);
    assert_eq!(steps.lend(2_u64, spend), Err(StepsExhausted));
    assert_eq!(spend(&mut steps), Ok(()));
    assert_eq!((steps.used(), steps.remaining()), (4_u64, 1_u64));
}

#[test]
fn scratch_signatures_preserve_the_input_on_exhaustion() {
    let mut storage = [MaybeUninit::uninit(); 8];
    let mut scratch: Scratch<'_, 4> = Scratch::new(&mut storage);
    {
        let scope: Result<Scratch<'_>, ScratchFull> = scratch.scope_with_limit(5);
        let child = scope.unwrap();
        let boxed: Result<Box<u8, &Scratch<'_>>, Rejected<u8>> = child.try_box(7);
        let result: CollectResult<u8, IntoIter<u8, 2>, &Scratch<'_>> = child.try_collect([1, 2]);
        let mut numbers = result.unwrap();
        let pushed: Result<(), Rejected<u8>> = numbers.try_push(*boxed.unwrap());
        pushed.unwrap();
        let extended: Result<(), Rejected<u8, IntoIter<u8, 3>>> = numbers.try_extend([3, 4, 5]);
        let Rejected {
            value,
            rest,
            prefix: (),
        } = extended.unwrap_err();
        let copied: Result<(), ScratchFull> = numbers.try_extend_from_slice(&[4]);
        assert_eq!(
            (numbers.as_slice(), copied),
            (&[1, 2, 7, 3][..], Err(ScratchFull))
        );
        assert_eq!((value, rest.as_slice()), (4, &[5][..]));
        assert_eq!((child.used(), scratch.peak()), (5, 5));
    }
    scratch.reset();
    assert_eq!((scratch.remaining(), scratch.peak()), (8, 0));
}
