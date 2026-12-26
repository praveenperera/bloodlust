//! Runs the scoped resource protocol through both terminal operations and through unwinding

#![cfg(feature = "linear")]

use std::{
    cell::RefCell,
    panic::{AssertUnwindSafe, catch_unwind},
    rc::Rc,
};

use bloodlust::linear::{Abort, Closed, Open, Outcome, Resource, run};
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: MiMalloc = MiMalloc;

/// Everything that can happen to a [`Tape`], tagged with its name
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    Write(&'static str, u8),
    Finish(&'static str),
    Abort(&'static str),
    Drop(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TapeError {
    Write(u8),
    Finish,
    Abort,
}

/// The one operation that fails, if any
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    Finish,
    Abort,
    FinishPanics,
}

/// Outlives the tapes, so it also shows what happened to a tape that is gone
#[derive(Clone, Default)]
struct Log(Rc<RefCell<Vec<Event>>>);

impl Log {
    fn push(&self, event: Event) {
        self.0.borrow_mut().push(event);
    }

    fn events(&self) -> Vec<Event> {
        self.0.borrow().clone()
    }

    fn tape(&self, name: &'static str, fault: Fault) -> Tape {
        Tape {
            name,
            fault,
            written: Vec::new(),
            log: self.clone(),
        }
    }
}

struct Tape {
    name: &'static str,
    fault: Fault,
    written: Vec<u8>,
    log: Log,
}

struct Head<'a>(&'a mut Tape);

impl Head<'_> {
    /// Accepts any byte except zero
    fn write(&mut self, byte: u8) -> Result<(), TapeError> {
        if byte == 0 {
            return Err(TapeError::Write(byte));
        }

        self.0.written.push(byte);
        self.0.log.push(Event::Write(self.0.name, byte));
        Ok(())
    }
}

impl Resource for Tape {
    type Output = Vec<u8>;
    type Error = TapeError;
    type View<'a> = Head<'a>;

    fn view(&mut self) -> Self::View<'_> {
        Head(self)
    }

    fn finish(mut self) -> Result<Self::Output, Self::Error> {
        self.log.push(Event::Finish(self.name));

        match self.fault {
            Fault::Finish => Err(TapeError::Finish),
            Fault::FinishPanics => panic!("finish panicked"),
            Fault::None | Fault::Abort => Ok(std::mem::take(&mut self.written)),
        }
    }

    fn abort(self) -> Result<(), Self::Error> {
        self.log.push(Event::Abort(self.name));

        match self.fault {
            Fault::Abort => Err(TapeError::Abort),
            Fault::None | Fault::Finish | Fault::FinishPanics => Ok(()),
        }
    }
}

impl Drop for Tape {
    fn drop(&mut self) {
        self.log.push(Event::Drop(self.name));
    }
}

/// Terminal operation picked by a test, with the results it must lead to
#[derive(Clone, Copy)]
enum End {
    Finish,
    Abort,
}

impl End {
    fn close(self, open: Open<'_, Tape>) -> Closed<'_, Tape> {
        match self {
            Self::Finish => open.finish(),
            Self::Abort => open.abort(Abort::Cancelled),
        }
    }

    fn event(self, name: &'static str) -> Event {
        match self {
            Self::Finish => Event::Finish(name),
            Self::Abort => Event::Abort(name),
        }
    }

    fn outcome(self, written: &[u8]) -> Outcome<Vec<u8>, TapeError> {
        match self {
            Self::Finish => Outcome::Finished(Ok(written.to_vec())),
            Self::Abort => Outcome::Aborted {
                cause: Abort::Cancelled,
                cleanup: Ok(()),
            },
        }
    }
}

#[test]
fn finish_returns_the_output() {
    let log = Log::default();

    let outcome = run(log.tape("a", Fault::None), |mut open| {
        open.view().write(7).unwrap();
        open.finish()
    });

    assert_eq!(outcome, Outcome::Finished(Ok(vec![7])));
    assert_eq!(
        log.events(),
        [Event::Write("a", 7), Event::Finish("a"), Event::Drop("a")]
    );
}

#[test]
fn failed_finish_stays_visible_and_is_not_followed_by_an_abort() {
    let log = Log::default();

    let outcome = run(log.tape("a", Fault::Finish), |open| open.finish());

    assert_eq!(outcome, Outcome::Finished(Err(TapeError::Finish)));
    assert_eq!(log.events(), [Event::Finish("a"), Event::Drop("a")]);
}

#[test]
fn cancellation_aborts_without_an_error() {
    let log = Log::default();

    let outcome = run(log.tape("a", Fault::None), |open| {
        open.abort(Abort::Cancelled)
    });

    assert_eq!(
        outcome,
        Outcome::Aborted {
            cause: Abort::Cancelled,
            cleanup: Ok(()),
        }
    );
    assert_eq!(log.events(), [Event::Abort("a"), Event::Drop("a")]);
}

#[test]
fn failed_abort_keeps_the_write_error_too() {
    let log = Log::default();

    let outcome = run(log.tape("a", Fault::Abort), |mut open| {
        match open.view().write(0) {
            Ok(()) => open.finish(),
            Err(error) => open.abort(Abort::Failed(error)),
        }
    });

    assert_eq!(
        outcome,
        Outcome::Aborted {
            cause: Abort::Failed(TapeError::Write(0)),
            cleanup: Err(TapeError::Abort),
        }
    );
    assert_eq!(log.events(), [Event::Abort("a"), Event::Drop("a")]);
}

#[test]
fn terminal_operation_runs_before_the_receipt_exists() {
    let log = Log::default();

    let outcome = run(log.tape("a", Fault::None), |open| {
        let closed = open.finish();
        assert_eq!(log.events(), [Event::Finish("a"), Event::Drop("a")]);
        closed
    });

    assert_eq!(outcome, Outcome::Finished(Ok(Vec::new())));
}

#[test]
fn helper_propagates_errors_that_the_scope_matches() {
    fn write_all(head: &mut Head<'_>, bytes: &[u8]) -> Result<usize, TapeError> {
        for byte in bytes {
            head.write(*byte)?;
        }
        Ok(bytes.len())
    }

    let export = |bytes: &[u8]| {
        run(
            Log::default().tape("a", Fault::None),
            |mut open| match write_all(&mut open.view(), bytes) {
                Ok(count) => {
                    assert_eq!(count, bytes.len());
                    open.finish()
                }
                Err(error) => open.abort(Abort::Failed(error)),
            },
        )
    };

    assert_eq!(export(&[1, 2]), Outcome::Finished(Ok(vec![1, 2])));
    assert_eq!(
        export(&[1, 0, 2]),
        Outcome::Aborted {
            cause: Abort::Failed(TapeError::Write(0)),
            cleanup: Ok(()),
        }
    );
}

#[test]
fn views_borrow_one_after_another() {
    let outcome = run(Log::default().tape("a", Fault::None), |mut open| {
        let mut head = open.view();
        head.write(1).unwrap();
        head.write(2).unwrap();
        open.view().write(3).unwrap();
        open.finish()
    });

    assert_eq!(outcome, Outcome::Finished(Ok(vec![1, 2, 3])));
}

#[test]
fn helpers_take_and_return_the_handle_or_its_receipt() {
    fn header<'id>(mut open: Open<'id, Tape>) -> Open<'id, Tape> {
        open.view().write(9).unwrap();
        open
    }

    let export = |end: End| {
        run(Log::default().tape("a", Fault::None), |open| {
            end.close(header(open))
        })
    };

    assert_eq!(export(End::Finish), End::Finish.outcome(&[9]));
    assert_eq!(export(End::Abort), End::Abort.outcome(&[9]));
}

#[test]
fn handle_survives_a_trip_through_containers() {
    let log = Log::default();

    let outcome = run(log.tape("a", Fault::None), |open| {
        let mut slot = Some(open);
        let mut queue = vec![slot.take().unwrap()];
        assert!(slot.is_none());

        let mut open = queue.pop().unwrap();
        open.view().write(4).unwrap();
        open.finish()
    });

    assert_eq!(outcome, Outcome::Finished(Ok(vec![4])));
    assert_eq!(
        log.events(),
        [Event::Write("a", 4), Event::Finish("a"), Event::Drop("a")]
    );
}

#[test]
fn loops_leave_with_the_handle_or_its_receipt() {
    let export = |bytes: &[u8]| {
        run(Log::default().tape("a", Fault::None), |mut open| {
            let mut rest = bytes.iter();
            let open = loop {
                match rest.next() {
                    None => break open,
                    Some(byte) => {
                        if let Err(error) = open.view().write(*byte) {
                            return open.abort(Abort::Failed(error));
                        }
                    }
                }
            };
            open.finish()
        })
    };

    assert_eq!(export(&[5, 6]), Outcome::Finished(Ok(vec![5, 6])));
    assert_eq!(
        export(&[5, 0]),
        Outcome::Aborted {
            cause: Abort::Failed(TapeError::Write(0)),
            cleanup: Ok(()),
        }
    );
}

#[test]
fn nested_scopes_of_one_type_end_independently() {
    for (outer_end, inner_end) in [
        (End::Finish, End::Finish),
        (End::Finish, End::Abort),
        (End::Abort, End::Finish),
        (End::Abort, End::Abort),
    ] {
        let log = Log::default();
        let mut inner_outcome = None;

        let outer_outcome = run(log.tape("outer", Fault::None), |mut outer| {
            outer.view().write(1).unwrap();
            inner_outcome = Some(run(log.tape("inner", Fault::None), |mut inner| {
                inner.view().write(2).unwrap();
                outer.view().write(3).unwrap();
                inner_end.close(inner)
            }));
            outer_end.close(outer)
        });

        assert_eq!(outer_outcome, outer_end.outcome(&[1, 3]));
        assert_eq!(inner_outcome, Some(inner_end.outcome(&[2])));
        assert_eq!(
            log.events(),
            [
                Event::Write("outer", 1),
                Event::Write("inner", 2),
                Event::Write("outer", 3),
                inner_end.event("inner"),
                Event::Drop("inner"),
                outer_end.event("outer"),
                Event::Drop("outer"),
            ]
        );
    }
}

#[test]
fn unwinding_drops_the_resource_without_an_outcome() {
    let log = Log::default();

    let caught = catch_unwind(AssertUnwindSafe(|| {
        run(log.tape("a", Fault::None), |mut open| {
            open.view().write(1).unwrap();
            panic!("scope panicked")
        })
    }));

    let payload = caught.expect_err("a panic is not a normal return");
    assert_eq!(payload.downcast_ref(), Some(&"scope panicked"));
    assert_eq!(log.events(), [Event::Write("a", 1), Event::Drop("a")]);
}

#[test]
fn panic_inside_finish_yields_no_outcome() {
    let log = Log::default();

    let caught = catch_unwind(AssertUnwindSafe(|| {
        run(log.tape("a", Fault::FinishPanics), |open| open.finish())
    }));

    let payload = caught.expect_err("a panic is not a normal return");
    assert_eq!(payload.downcast_ref(), Some(&"finish panicked"));
    assert_eq!(log.events(), [Event::Finish("a"), Event::Drop("a")]);
}
