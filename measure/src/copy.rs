//! Allocation-heavy workload: 4,096 copies of fixed sizes, in batches of 64

use std::{hint::black_box, marker::PhantomData};

use bloodlust::{Limits, Run, check};
use color_eyre::eyre::{Result, bail, ensure};

use crate::{
    noise,
    worker::{Accounting, Workload},
};

/// Copies in one pass
pub const REQUESTS: usize = 4096;

/// Copies in one batch
pub const BATCH: usize = 64;

/// Largest copy in bytes
pub const MAX_BYTES: usize = 1024;

/// Sum of all copy sizes, written down so that a changed sequence cannot pass
pub const TOTAL_BYTES: u64 = 2_161_092;

const MIN_BYTES: usize = 16;
const INPUT_BYTES: usize = 64 * 1024;

/// One copy out of the input
#[derive(Debug, Clone, Copy)]
pub struct Request {
    offset: usize,
    length: usize,
}

fn request(index: usize) -> Request {
    let length = MIN_BYTES + noise(3, index as u64) as usize % (MAX_BYTES - MIN_BYTES + 1);
    let offset = noise(4, index as u64) as usize % (INPUT_BYTES - length);

    Request { offset, length }
}

fn input_byte(index: usize) -> u8 {
    noise(5, index as u64) as u8
}

/// Functions that copy under the contracts of one variant
pub trait Copies {
    /// Copies one slice into a new allocation, through a free function that is never inlined
    fn copy(input: &[u8]) -> Vec<u8>;

    /// Copies one batch into slots whose earlier copies are freed, also never inlined
    fn copy_batch(input: &[u8], requests: &[Request], outputs: &mut Vec<Vec<u8>>);
}

/// Shared body of every [`Copies::copy_batch`]
#[inline(always)]
pub fn fill_batch<V: Copies>(input: &[u8], requests: &[Request], outputs: &mut Vec<Vec<u8>>) {
    outputs.clear();
    for request in requests {
        outputs.push(V::copy(&input[request.offset..][..request.length]));
    }
}

/// Copy workload of one variant
pub struct CopyWorkload<V>(PhantomData<V>);

/// Input and output storage of one worker
pub struct CopyState {
    input: Vec<u8>,
    requests: Vec<Request>,
    outputs: Vec<Vec<u8>>,
}

impl CopyState {
    /// Compares the outputs of the batch that starts at request `first`
    fn verify_batch(&self, first: usize) -> Result<()> {
        ensure!(
            self.outputs.len() == BATCH,
            "a batch has {} copies",
            self.outputs.len()
        );
        for (slot, output) in self.outputs.iter().enumerate() {
            let Request { offset, length } = request(first + slot);
            let expected = (offset..offset + length).map(input_byte);
            ensure!(
                output.len() == length && output.iter().copied().eq(expected),
                "copy {} differs from its input",
                first + slot
            );
        }

        Ok(())
    }
}

/// Counts one pass, and rejects limits that are one lower than its exact totals
fn verify_totals(mut pass: impl FnMut()) -> Result<()> {
    let requests = REQUESTS as u64;
    let Run::Within { usage, .. } = check(Limits::both(requests, TOTAL_BYTES), &mut pass)? else {
        bail!("a pass goes over its exact totals");
    };
    ensure!(
        (usage.requests(), usage.bytes()) == (requests, TOTAL_BYTES),
        "a pass used {usage:?}"
    );
    for limits in [
        Limits::both(requests - 1, TOTAL_BYTES),
        Limits::both(requests, TOTAL_BYTES - 1),
    ] {
        ensure!(
            matches!(check(limits, &mut pass)?, Run::Exceeded { .. }),
            "{limits:?} should be too low"
        );
    }

    Ok(())
}

impl<V: Copies> Workload for CopyWorkload<V> {
    const OPERATIONS: u64 = REQUESTS as u64;
    type State = CopyState;

    fn state() -> CopyState {
        CopyState {
            input: (0..INPUT_BYTES).map(input_byte).collect(),
            requests: (0..REQUESTS).map(request).collect(),
            outputs: Vec::with_capacity(BATCH),
        }
    }

    fn once(state: &mut CopyState) {
        black_box(V::copy(&state.input[..MIN_BYTES]));
    }

    fn pass(state: &mut CopyState) -> u64 {
        let mut completed = 0;
        for requests in state.requests.as_chunks::<BATCH>().0 {
            V::copy_batch(
                black_box(&state.input),
                black_box(requests),
                &mut state.outputs,
            );
            completed += black_box(&mut state.outputs).len() as u64;
        }

        completed
    }

    fn verify(state: &mut CopyState) -> Result<()> {
        let total = state.requests.iter().map(|request| request.length as u64);
        ensure!(
            total.sum::<u64>() == TOTAL_BYTES,
            "the request sequence changed"
        );
        for first in (0..REQUESTS).step_by(BATCH) {
            let requests = &state.requests[first..][..BATCH];
            V::copy_batch(&state.input, requests, &mut state.outputs);
            state.verify_batch(first)?;
        }

        // the comparison itself must notice a single wrong byte
        state.outputs[BATCH / 2][3] ^= 1;
        ensure!(
            state.verify_batch(REQUESTS - BATCH).is_err(),
            "a changed byte went unnoticed"
        );

        Ok(())
    }

    fn verify_accounting(state: &mut CopyState, accounting: Accounting) -> Result<()> {
        match accounting {
            // nothing counts in this process
            Accounting::Absent => Ok(()),
            Accounting::Idle | Accounting::Guarded => verify_totals(|| {
                Self::pass(state);
            }),
        }
    }

    fn verify_last(state: &CopyState) -> Result<()> {
        state.verify_batch(REQUESTS - BATCH)
    }
}
