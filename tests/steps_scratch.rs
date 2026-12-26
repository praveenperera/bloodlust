//! Storage and work have independent limits and recovery paths

#![cfg(all(feature = "steps", feature = "scratch"))]
#![cfg_attr(miri, feature(allocator_api))]

use std::mem::MaybeUninit;

use bloodlust::{Scratch, ScratchVecExt, Steps};

#[derive(Debug, PartialEq)]
enum Full {
    Work,
    Storage(u8),
}

fn append(output: &mut Vec<u8, &Scratch<'_>>, byte: u8, steps: &mut Steps<'_>) -> Result<(), Full> {
    steps.tick().map_err(|_| Full::Work)?;
    output
        .try_push(byte)
        .map_err(|error| Full::Storage(error.value))
}

#[test]
fn storage_failure_keeps_the_charge_and_work_failure_keeps_the_buffer() {
    let mut bytes = [MaybeUninit::uninit(); 8];
    let scratch = Scratch::new(&mut bytes);
    let storage = scratch.scope_with_limit(1).unwrap();
    let mut output = Vec::new_in(&storage);
    let mut steps = Steps::new(3);

    let result = steps.lend(1, |part| {
        append(&mut output, 7, part)?;
        append(&mut output, 9, part)
    });
    assert_eq!(result, Err(Full::Work));
    assert_eq!(output, [7]);
    assert_eq!((steps.remaining(), storage.remaining()), (2, 0));

    assert_eq!(append(&mut output, 9, &mut steps), Err(Full::Storage(9)));
    assert_eq!(output, [7]);
    assert_eq!((steps.remaining(), storage.remaining()), (1, 0));

    output.clear();
    append(&mut output, 9, &mut steps).unwrap();
    assert_eq!(output, [9]);
    drop(output);
    assert_eq!((steps.remaining(), storage.remaining()), (0, 1));
    assert_eq!(scratch.remaining(), 7);
}
