//! Runs obligations through every way to end one, and through every way to lose one
//!
//! ```text
//! cargo +nightly-2026-08-21 miri test --test linear_duty
//! ```

#![cfg(feature = "linear")]

use std::{
    any::Any,
    io::{self, BufWriter, Write},
    panic::{AssertUnwindSafe, Location, catch_unwind},
    sync::{Arc, Mutex},
    thread,
};

use bloodlust::linear::{Disconnected, Duty, Queue, Unfinished, drain, finish_writer, try_drain};

/// Everything that can happen to a [`Job`], tagged with its number
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    Finish(u32),
    Abort(u32),
    /// The part of a job that needs cleanup is gone, which follows every other event
    Release(u32),
}

/// Outlives the jobs, so it also shows what happened to one that is gone
#[derive(Debug, Clone, Default)]
struct Log(Arc<Mutex<Vec<Event>>>);

impl Log {
    fn push(&self, event: Event) {
        self.0.lock().unwrap().push(event);
    }

    fn events(&self) -> Vec<Event> {
        self.0.lock().unwrap().clone()
    }

    #[track_caller]
    fn job(&self, id: u32) -> Job {
        Job {
            storage: Storage {
                id,
                log: self.clone(),
            },
            duty: Duty::new(),
        }
    }

    #[track_caller]
    fn jobs(&self, ids: impl IntoIterator<Item = u32>) -> Vec<Job> {
        let mut jobs = Vec::new();
        for id in ids {
            jobs.push(self.job(id));
        }
        jobs
    }
}

/// Ordinary cleanup, which has to happen in every case
#[derive(Debug)]
struct Storage {
    id: u32,
    log: Log,
}

impl Drop for Storage {
    fn drop(&mut self) {
        self.log.push(Event::Release(self.id));
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Failed(u32);

#[derive(Debug)]
struct Job {
    storage: Storage,
    duty: Duty,
}

impl Job {
    /// Fails for number zero, and is over either way
    fn finish(self) -> Result<u32, Failed> {
        let Self { storage, duty } = self;
        duty.fulfil();
        storage.log.push(Event::Finish(storage.id));
        if storage.id == 0 {
            return Err(Failed(0));
        }
        Ok(storage.id)
    }

    /// Gives itself back for number zero
    fn try_finish(self) -> Result<u32, Unfinished<Self, Failed>> {
        if self.storage.id == 0 {
            return Err(Unfinished {
                value: self,
                error: Failed(0),
            });
        }
        Ok(self.finish().expect("only number zero fails"))
    }

    fn abort(self) {
        let Self { storage, duty } = self;
        duty.fulfil();
        storage.log.push(Event::Abort(storage.id));
    }
}

fn text(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .expect("the panic has a message")
}

fn message<T>(body: impl FnOnce() -> T) -> String {
    let Err(payload) = catch_unwind(AssertUnwindSafe(body)) else {
        panic!("the body returned");
    };
    text(&*payload).to_owned()
}

#[test]
fn a_duty_is_one_pointer_and_leaves_room_for_an_option() {
    assert_eq!(size_of::<Duty>(), size_of::<usize>());
    assert_eq!(size_of::<Option<Duty>>(), size_of::<usize>());
}

#[test]
fn a_dropped_duty_names_the_place_that_created_it() {
    let log = Log::default();
    let here = Location::caller();
    let job = log.job(7);

    assert_eq!(
        message(|| drop(job)),
        format!(
            "bloodlust: dropped an unfulfilled duty: created at {}:{}:19",
            here.file(),
            here.line() + 1
        )
    );
    assert_eq!(log.events(), [Event::Release(7)]);
}

#[test]
fn every_silent_discard_is_noticed() {
    fn sink<T>(_value: T) {}

    let log = Log::default();
    let mut slot = Some(log.job(1));
    let mut jobs = log.jobs(2..=4);

    let discards: [(&str, &mut dyn FnMut()); 7] = [
        ("wildcard", &mut || {
            let _ = log.job(10);
        }),
        ("binding", &mut || {
            let _job = log.job(11);
        }),
        ("generic", &mut || sink(log.job(12))),
        ("closure", &mut || {
            let job = log.job(13);
            drop(move || job.abort());
        }),
        ("overwrite", &mut || slot = None),
        ("clear", &mut || jobs.clear()),
        ("partial move", &mut || {
            let Job { storage, .. } = log.job(14);
            drop(storage);
        }),
    ];

    for (name, discard) in discards {
        let message = message(discard);
        assert!(
            message.starts_with("bloodlust: dropped an unfulfilled duty"),
            "{name}: {message}"
        );
    }

    // the first job of the vector panicked, the others were released while that unwound
    assert_eq!(
        log.events()
            .iter()
            .filter(|event| matches!(event, Event::Release(2..=4)))
            .count(),
        3
    );
}

#[test]
fn a_panic_with_open_duties_stays_that_panic() {
    let log = Log::default();

    let message = message(|| {
        let _one = log.job(1);
        let _more = log.jobs(2..=3);
        panic!("the real problem");
    });

    assert_eq!(message, "the real problem");
    assert_eq!(
        log.events(),
        [Event::Release(2), Event::Release(3), Event::Release(1)]
    );
}

#[test]
fn a_failed_finish_reaches_the_caller_and_ends_the_duty() {
    fn close(job: Job) -> Result<u32, Failed> {
        let id = job.finish()?;
        Ok(id + 1)
    }

    let log = Log::default();

    assert_eq!(close(log.job(0)), Err(Failed(0)));
    assert_eq!(close(log.job(4)), Ok(5));
    assert_eq!(
        log.events(),
        [
            Event::Finish(0),
            Event::Release(0),
            Event::Finish(4),
            Event::Release(4),
        ]
    );
}

#[test]
fn a_value_that_comes_back_is_still_an_obligation() {
    let log = Log::default();

    let Err(Unfinished { value, error }) = log.job(0).try_finish() else {
        panic!("number zero fails");
    };
    assert_eq!(error, Failed(0));
    assert_eq!(log.events(), []);
    value.abort();
    assert_eq!(log.events(), [Event::Abort(0), Event::Release(0)]);

    let ignored = message(|| {
        let _ = log.job(0).try_finish();
    });
    assert!(ignored.starts_with("bloodlust: dropped an unfulfilled duty"));
}

#[test]
fn drain_ends_every_value_in_order() {
    let log = Log::default();

    drain(log.jobs(1..=3), Job::abort);
    drain(Vec::new(), Job::abort);

    assert_eq!(
        log.events(),
        [1, 2, 3]
            .map(|id| [Event::Abort(id), Event::Release(id)])
            .concat()
    );
}

#[test]
fn drain_takes_vectors_without_storage_and_with_spare_capacity() {
    let mut spare = Vec::with_capacity(16);
    spare.push([1_u128; 4]);
    let mut seen = Vec::new();
    drain(spare, |value| seen.push(value));
    assert_eq!(seen, [[1; 4]]);

    let mut count = 0;
    drain(vec![(); 5], |()| count += 1);
    assert_eq!(count, 5);
}

#[test]
fn try_drain_gives_the_unseen_values_back() {
    let log = Log::default();

    let Err(Unfinished { value, error }) =
        try_drain(log.jobs([5, 0, 6, 7]), |job| job.finish().map(drop))
    else {
        panic!("number zero fails");
    };

    assert_eq!(error, Failed(0));
    assert_eq!(
        value.iter().map(|job| job.storage.id).collect::<Vec<_>>(),
        [6, 7]
    );
    drain(value, Job::abort);
    assert_eq!(
        log.events(),
        [
            Event::Finish(5),
            Event::Release(5),
            Event::Finish(0),
            Event::Release(0),
            Event::Abort(6),
            Event::Release(6),
            Event::Abort(7),
            Event::Release(7),
        ]
    );
}

#[test]
fn try_drain_returns_an_empty_rest_when_the_last_value_fails() {
    let log = Log::default();

    let Err(Unfinished { value, error }) =
        try_drain(log.jobs([1, 0]), |job| job.finish().map(drop))
    else {
        panic!("number zero fails");
    };
    assert_eq!((value.len(), error), (0, Failed(0)));

    assert!(matches!(
        try_drain(log.jobs([1, 2]), |job| job.finish().map(drop)),
        Ok(())
    ));
}

#[test]
fn a_panic_inside_drain_releases_the_rest_without_a_second_panic() {
    let log = Log::default();

    let first = message(|| {
        drain(log.jobs(1..=4), |job| {
            assert_ne!(job.storage.id, 2, "stopped at 2");
            job.abort();
        });
    });
    let second = message(|| {
        try_drain(log.jobs(5..=6), |job| -> Result<(), Failed> {
            panic!("stopped at {}", job.storage.id)
        })
    });

    assert!(first.contains("stopped at 2"), "{first}");
    assert_eq!(second, "stopped at 5");
    assert_eq!(
        log.events(),
        [
            Event::Abort(1),
            Event::Release(1),
            Event::Release(2),
            Event::Release(3),
            Event::Release(4),
            Event::Release(5),
            Event::Release(6),
        ]
    );
}

#[test]
fn a_struct_with_an_optional_obligation_is_taken_apart() {
    struct Session {
        current: Option<Job>,
        ended: u32,
    }

    impl Session {
        fn close(self) -> u32 {
            let Self { current, ended } = self;
            if let Some(job) = current {
                job.abort();
                return ended + 1;
            }
            ended
        }
    }

    let log = Log::default();
    let open = Session {
        current: Some(log.job(1)),
        ended: 2,
    };
    let idle = Session {
        current: None,
        ended: 2,
    };

    assert_eq!((open.close(), idle.close()), (3, 2));
    assert_eq!(log.events(), [Event::Abort(1), Event::Release(1)]);
}

#[test]
fn workers_receive_every_value_once() {
    let log = Log::default();
    let mut queue = Queue::new();

    let mut received = thread::scope(|scope| {
        let (sender, receiver) = queue.split();
        let workers = [receiver.clone(), receiver].map(|receiver| {
            scope.spawn(move || {
                let mut ids = Vec::new();
                while let Some(job) = receiver.receive() {
                    ids.push(Job::finish(job).unwrap());
                }
                ids
            })
        });

        let producers = [(1..=8, sender.clone()), (9..=16, sender)].map(|(ids, sender)| {
            let log = &log;
            scope.spawn(move || {
                for id in ids {
                    if let Err(refused) = sender.send(log.job(id)) {
                        refused.value.abort();
                    }
                }
            })
        });
        for producer in producers {
            producer.join().unwrap();
        }

        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>()
    });

    received.sort_unstable();
    assert_eq!(received, (1..=16).collect::<Vec<_>>());
    assert!(queue.into_rest().is_empty());
}

#[test]
fn values_that_nobody_received_go_back_to_the_owner() {
    let log = Log::default();
    let mut queue = Queue::new();

    let (sender, receiver) = queue.split();
    for job in log.jobs(1..=3) {
        assert!(sender.send(job).is_ok());
    }
    receiver.receive().unwrap().abort();
    drop(receiver);

    let Err(Unfinished { value, error }) = sender.send(log.job(4)) else {
        panic!("no receiver is left");
    };
    assert_eq!(error, Disconnected);
    value.abort();
    drop(sender);

    // a second pair of ends continues with the rest
    let (sender, receiver) = queue.split();
    receiver.receive().unwrap().abort();
    assert!(sender.send(log.job(5)).is_ok());
    drop((sender, receiver));

    let mut rest = Vec::new();
    drain(queue.into_rest(), |job| {
        rest.push(job.storage.id);
        job.abort();
    });
    assert_eq!(rest, [3, 5]);
}

#[test]
fn a_dropped_queue_reports_the_values_inside() {
    let log = Log::default();

    let message = message(|| {
        let mut queue = Queue::new();
        let (sender, _receiver) = queue.split();
        assert!(sender.send(log.job(1)).is_ok());
    });

    assert!(message.starts_with("bloodlust: dropped an unfulfilled duty"));
}

#[test]
fn a_panicking_end_never_blocks_or_loses_values() {
    let log = Log::default();
    let mut queue = Queue::new();

    thread::scope(|scope| {
        let (sender, receiver) = queue.split();
        let producer = scope.spawn({
            let log = &log;
            move || {
                assert!(sender.send(log.job(1)).is_ok());
                assert!(sender.send(log.job(2)).is_ok());
                panic!("the producer stopped");
            }
        });
        let payload = producer.join().expect_err("the producer panics");
        assert_eq!(text(&*payload), "the producer stopped");

        let worker = scope.spawn(move || {
            let job = receiver.receive().unwrap();
            panic!("job {} failed", job.storage.id);
        });
        let payload = worker.join().expect_err("the worker panics");
        assert_eq!(text(&*payload), "job 1 failed");
    });

    // the job in the hands of the worker was released by its panic, the other one is still there
    assert_eq!(log.events(), [Event::Release(1)]);
    drain(queue.into_rest(), Job::abort);
    assert_eq!(
        log.events(),
        [Event::Release(1), Event::Abort(2), Event::Release(2)]
    );
}

/// Accepts the first bytes up to a limit, and counts the attempts
#[derive(Clone, Default)]
struct Disk {
    written: Arc<Mutex<(usize, Vec<u8>)>>,
    full: bool,
}

impl Write for Disk {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut written = self.written.lock().unwrap();
        written.0 += 1;
        if self.full {
            return Err(io::ErrorKind::StorageFull.into());
        }
        written.1.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn finish_writer_reports_the_error_and_does_not_write_again() {
    let export = |full, end: fn(BufWriter<Disk>) -> io::Result<Disk>| {
        let disk = Disk {
            full,
            ..Disk::default()
        };
        let mut writer = BufWriter::new(disk.clone());
        writer.write_all(b"rows").unwrap();
        let result = end(writer).map(drop).map_err(|error| error.kind());
        let written = disk.written.lock().unwrap().clone();
        (result, written)
    };

    assert_eq!(
        export(false, finish_writer),
        (Ok(()), (1, b"rows".to_vec()))
    );
    assert_eq!(
        export(true, finish_writer),
        (Err(io::ErrorKind::StorageFull), (1, Vec::new()))
    );
    // the standard way tries again when the error is dropped
    assert_eq!(
        export(true, |writer| Ok(writer.into_inner()?)),
        (Err(io::ErrorKind::StorageFull), (2, Vec::new()))
    );
}
