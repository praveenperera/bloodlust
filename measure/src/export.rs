//! Exporter workload: 256 exports of 16 records into memory, each eighth one cancelled halfway
//!
//! Both variants use the same encoder. The direct one calls its consuming methods, and the scoped
//! one goes through [`bloodlust::linear::run`]. Memory instead of files keeps the cost of the
//! protocol visible

use std::{hint::black_box, marker::PhantomData, mem};

use bloodlust::linear::{Abort, Outcome, Resource, run};
use color_eyre::eyre::{Result, ensure};

use crate::{noise, worker::Workload};

/// Exports in one pass
pub const EXPORTS: usize = 256;

const RECORDS: usize = 16;
const CANCELLED_AFTER: usize = 8;
const MAX_RECORD: usize = 64;

/// Proof of a finished export
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    records: u32,
}

/// Record that does not fit the format
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TooLong;

/// How one export ended
pub type Terminal = Outcome<Receipt, TooLong>;

/// Open export behind length-prefixed records
pub struct Encoder<'a> {
    output: &'a mut Vec<u8>,
    start: usize,
    records: u32,
}

impl<'a> Encoder<'a> {
    fn new(output: &'a mut Vec<u8>) -> Self {
        Self {
            start: output.len(),
            output,
            records: 0,
        }
    }

    #[inline(always)]
    fn write(&mut self, record: &[u8]) -> Result<(), TooLong> {
        if record.len() > MAX_RECORD {
            return Err(TooLong);
        }
        self.output.push(record.len() as u8);
        self.output.extend_from_slice(record);
        self.records += 1;

        Ok(())
    }

    #[inline(always)]
    fn finish(self) -> Result<Receipt, TooLong> {
        self.output.extend_from_slice(&self.records.to_le_bytes());

        Ok(Receipt {
            records: self.records,
        })
    }

    #[inline(always)]
    fn abort(self) -> Result<(), TooLong> {
        self.output.truncate(self.start);

        Ok(())
    }
}

/// The only access that a scope gets
pub struct Sink<'a, 'b>(&'a mut Encoder<'b>);

impl Sink<'_, '_> {
    #[inline(always)]
    fn write(&mut self, record: &[u8]) -> Result<(), TooLong> {
        self.0.write(record)
    }
}

impl<'b> Resource for Encoder<'b> {
    type Output = Receipt;
    type Error = TooLong;
    type View<'a>
        = Sink<'a, 'b>
    where
        Self: 'a;

    fn view(&mut self) -> Sink<'_, 'b> {
        Sink(self)
    }

    fn finish(self) -> Result<Receipt, TooLong> {
        Encoder::finish(self)
    }

    fn abort(self) -> Result<(), TooLong> {
        Encoder::abort(self)
    }
}

/// Way of closing an export
pub trait Protocol {
    /// Writes all records or stops after `cancel_after`, never inlined
    fn export(output: &mut Vec<u8>, records: &[Vec<u8>], cancel_after: Option<usize>) -> Terminal;
}

/// Calls the consuming methods of the encoder directly
pub struct Direct;

impl Protocol for Direct {
    #[inline(never)]
    fn export(output: &mut Vec<u8>, records: &[Vec<u8>], cancel_after: Option<usize>) -> Terminal {
        let mut encoder = Encoder::new(output);
        for (index, record) in records.iter().enumerate() {
            if cancel_after == Some(index) {
                return Outcome::Aborted {
                    cause: Abort::Cancelled,
                    cleanup: encoder.abort(),
                };
            }
            if let Err(error) = encoder.write(record) {
                return Outcome::Aborted {
                    cause: Abort::Failed(error),
                    cleanup: encoder.abort(),
                };
            }
        }

        Outcome::Finished(encoder.finish())
    }
}

/// Goes through the scoped protocol
pub struct Scoped;

impl Protocol for Scoped {
    #[inline(never)]
    fn export(output: &mut Vec<u8>, records: &[Vec<u8>], cancel_after: Option<usize>) -> Terminal {
        run(Encoder::new(output), |mut open| {
            for (index, record) in records.iter().enumerate() {
                if cancel_after == Some(index) {
                    return open.abort(Abort::Cancelled);
                }
                if let Err(error) = open.view().write(record) {
                    return open.abort(Abort::Failed(error));
                }
            }

            open.finish()
        })
    }
}

fn record(export: usize, index: usize) -> Vec<u8> {
    let position = (export * RECORDS + index) as u64;
    let length = 8 + noise(6, position) % (MAX_RECORD as u64 - 7);

    (0..length)
        .map(|byte| noise(7, position * MAX_RECORD as u64 + byte) as u8)
        .collect()
}

const fn cancel_after(export: usize) -> Option<usize> {
    if export % 8 == 7 {
        Some(CANCELLED_AFTER)
    } else {
        None
    }
}

/// Builds the bytes and outcomes of a pass without the encoder
fn reference() -> (Vec<u8>, Vec<Terminal>) {
    let finished = |export: &usize| export % 8 != 7;
    let bytes = (0..EXPORTS)
        .filter(finished)
        .flat_map(|export| {
            (0..RECORDS)
                .flat_map(move |index| {
                    let record = record(export, index);
                    [vec![record.len() as u8], record].concat()
                })
                .chain([RECORDS as u8, 0, 0, 0])
        })
        .collect();
    let outcomes = (0..EXPORTS)
        .map(|export| {
            if finished(&export) {
                Outcome::Finished(Ok(Receipt {
                    records: RECORDS as u32,
                }))
            } else {
                Outcome::Aborted {
                    cause: Abort::Cancelled,
                    cleanup: Ok(()),
                }
            }
        })
        .collect();

    (bytes, outcomes)
}

/// Exporter workload of one protocol
pub struct ExportWorkload<P>(PhantomData<P>);

/// Input and output storage of one worker
pub struct ExportState {
    exports: Vec<Vec<Vec<u8>>>,
    output: Vec<u8>,
    outcomes: Vec<Terminal>,
    reference: (Vec<u8>, Vec<Terminal>),
}

impl ExportState {
    fn verify(&self) -> Result<()> {
        let (bytes, outcomes) = &self.reference;
        ensure!(
            self.output == *bytes,
            "the exported bytes differ from the reference"
        );
        ensure!(
            self.outcomes == *outcomes,
            "an export ended in another way than the reference"
        );

        Ok(())
    }
}

impl<P: Protocol> Workload for ExportWorkload<P> {
    const OPERATIONS: u64 = EXPORTS as u64;
    type State = ExportState;

    fn state() -> ExportState {
        let reference = reference();
        let exports = (0..EXPORTS)
            .map(|export| (0..RECORDS).map(|index| record(export, index)).collect())
            .collect();

        ExportState {
            exports,
            // room for the largest partial export, so that no pass ever allocates
            output: Vec::with_capacity(reference.0.len() + RECORDS * (MAX_RECORD + 1)),
            outcomes: Vec::with_capacity(EXPORTS),
            reference,
        }
    }

    fn once(state: &mut ExportState) {
        state.output.clear();
        // only guards are probed this way, and an export has none
        let _ = black_box(P::export(&mut state.output, &state.exports[0], None));
    }

    fn pass(state: &mut ExportState) -> u64 {
        state.output.clear();
        state.outcomes.clear();
        for (export, records) in state.exports.iter().enumerate() {
            state.outcomes.push(P::export(
                &mut state.output,
                black_box(records),
                black_box(cancel_after(export)),
            ));
        }
        black_box(&mut state.output);

        black_box(&mut state.outcomes).len() as u64
    }

    fn verify(state: &mut ExportState) -> Result<()> {
        Self::pass(state);
        state.verify()?;

        // the comparisons themselves must notice one wrong byte and one wrong outcome
        let middle = state.output.len() / 2;
        state.output[middle] ^= 1;
        ensure!(state.verify().is_err(), "a changed byte went unnoticed");
        state.output[middle] ^= 1;
        let last = mem::replace(
            &mut state.outcomes[EXPORTS - 1],
            Outcome::Finished(Ok(Receipt { records: 8 })),
        );
        ensure!(state.verify().is_err(), "a changed outcome went unnoticed");
        state.outcomes[EXPORTS - 1] = last;

        state.verify()
    }

    fn verify_last(state: &ExportState) -> Result<()> {
        state.verify()
    }
}
