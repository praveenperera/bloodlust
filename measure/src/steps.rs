//! The same ASCII word scan with three choices of work unit

use std::{hint::black_box, marker::PhantomData, sync::LazyLock};

use bloodlust::{Steps, StepsExhausted};
use color_eyre::eyre::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::worker::{Job, Task, Workload};

const WORDS: usize = 256;
static INPUT: LazyLock<String> = LazyLock::new(|| "a".repeat(16_383) + " ");

/// The unit charged by one scan
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Charge {
    /// No budget checks
    Plain,
    /// One tick per byte, including the separator
    Byte,
    /// One tick before the whole word
    Word,
}

/// Returns the three scans for the plain worker
pub fn tasks() -> [Task; 3] {
    [task::<Plain>(), task::<Byte>(), task::<Word>()]
}

fn task<C: Charging>() -> Task {
    Task::new::<Scan<C>>(Job::Steps(C::UNIT))
}

// specialize the loop so choosing the unit adds no branch to the measured code
trait Charging {
    const UNIT: Charge;
}

struct Plain;
struct Byte;
struct Word;

impl Charging for Plain {
    const UNIT: Charge = Charge::Plain;
}

impl Charging for Byte {
    const UNIT: Charge = Charge::Byte;
}

impl Charging for Word {
    const UNIT: Charge = Charge::Word;
}

#[inline(never)]
fn word<'a, C: Charging>(input: &'a str, steps: &mut Steps<'_>) -> Result<&'a str, StepsExhausted> {
    if C::UNIT == Charge::Word {
        steps.tick()?;
    }
    for (index, byte) in input.bytes().enumerate() {
        if C::UNIT == Charge::Byte {
            steps.tick()?;
        }
        if !byte.is_ascii_alphabetic() {
            return Ok(&input[..index]);
        }
    }
    Ok(input)
}

struct Scan<C>(PhantomData<C>);

struct State {
    input: &'static str,
    words: [&'static str; WORDS],
    spent: u64,
}

impl<C: Charging> Workload for Scan<C> {
    const OPERATIONS: u64 = WORDS as u64;
    type State = State;

    fn state() -> State {
        State {
            input: &INPUT,
            words: [""; WORDS],
            spent: 0,
        }
    }

    fn once(state: &mut State) {
        state.words[0] = word::<C>(state.input, &mut Steps::new(u64::MAX)).unwrap();
    }

    fn pass(state: &mut State) -> u64 {
        let mut steps = Steps::new(black_box(u64::MAX));
        for output in &mut state.words {
            *output = word::<C>(black_box(state.input), &mut steps).unwrap();
        }
        state.spent = black_box(steps.used());
        black_box(&state.words);
        Self::OPERATIONS
    }

    fn verify(state: &mut State) -> Result<()> {
        Self::pass(state);
        Self::verify_last(state)?;
        let first = state.words[0];
        state.words[0] = state.input;
        ensure!(Self::verify_last(state).is_err(), "accepted the separator");
        state.words[0] = first;
        state.spent += 1;
        ensure!(
            Self::verify_last(state).is_err(),
            "accepted an extra charge"
        );
        state.spent -= 1;
        Ok(())
    }

    fn verify_last(state: &State) -> Result<()> {
        let reference = state.input.strip_suffix(' ').unwrap();
        ensure!(
            state.words.iter().all(|word| *word == reference),
            "wrong word"
        );
        let expected = match C::UNIT {
            Charge::Plain => 0,
            Charge::Byte => (WORDS * state.input.len()) as u64,
            Charge::Word => WORDS as u64,
        };
        ensure!(
            state.spent == expected,
            "spent {} steps, expected {expected}",
            state.spent
        );
        Ok(())
    }
}
