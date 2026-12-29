//! Shows that a thread is only charged for its own requests

use std::{
    sync::{Arc, Barrier, mpsc::sync_channel},
    thread,
};

use bl::{Counting, Limits, Run, Usage, check, prepare_counting};
use bounded_transform::try_copy_bytes;
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

const INPUTS: [&[u8]; 3] = [&[1; 100], &[2; 200], &[3; 300]];

#[test]
fn a_parent_is_not_charged_for_its_workers() {
    prepare_counting().unwrap();

    // threads, channels and the barrier exist before anything is measured
    let is_done = Arc::new(Barrier::new(INPUTS.len() + 1));
    let workers = INPUTS.map(|_| {
        let (send_job, jobs) = sync_channel::<&'static [u8]>(1);
        let (send_result, results) = sync_channel(1);
        let is_done = Arc::clone(&is_done);
        let thread = thread::spawn(move || {
            prepare_counting().unwrap();
            let input = jobs.recv().unwrap();
            let run = try_copy_bytes(input).unwrap();
            send_result.send(run).unwrap();
            is_done.wait();
        });
        (thread, send_job, results)
    });

    // the parent never blocks on a channel, because the first wait on one allocates
    let run = check(Limits::NONE, || {
        for ((_, send_job, _), input) in workers.iter().zip(INPUTS) {
            send_job.try_send(input).unwrap();
        }
        is_done.wait();

        workers
            .each_ref()
            .map(|(_, _, results)| results.try_recv().unwrap())
    })
    .unwrap();

    let Run::Within { value: runs, usage } = run else {
        panic!("the parent only waited, got {run:?}");
    };
    assert_eq!(totals(usage), (0, 0));
    for (run, input) in runs.into_iter().zip(INPUTS) {
        let Run::Within { value, usage } = run else {
            panic!("each copy fits its budget, got {run:?}");
        };
        assert_eq!(value, input);
        assert_eq!(totals(usage), (1, input.len() as u64));
    }
    for (thread, ..) in workers {
        thread.join().unwrap();
    }
}

fn totals(usage: Usage) -> (u64, u64) {
    (usage.requests(), usage.bytes())
}
