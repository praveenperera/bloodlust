//! Draws frames under contracts and measures calls that may go over a limit
//!
//! Run it with `cargo run --example frame_budget`. The services of the three contracts are only
//! checked by `cargo bloodlust check`, the budgets also hold here

use std::{error::Error, thread, time::Instant};

use bloodlust::{Counting, Excess, Limits, Run, SetupError, check, contract, prepare_counting};
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

type Pixel = [u8; 4];

/// Fills one pixel from its sample, without any service or heap storage
#[contract(effects(), no_alloc(runtime))]
fn draw(sample: u8, pixels: &mut Pixel) {
    *pixels = [shade(sample), 7, 3, 255];
}

fn shade(sample: u8) -> u8 {
    sample ^ 0x55
}

/// Reads the clock for the caller, so that `draw` never has to
#[contract(effects(clock))]
fn host_time() -> Instant {
    Instant::now()
}

/// Copies a frame, and panics after the copy when it took more than the budget
#[contract(effects(), budget(allocations = 4, bytes = 4096, runtime))]
fn copy_frame(input: &[u8]) -> Vec<u8> {
    input.to_vec()
}

fn main() -> Result<(), Box<dyn Error>> {
    prepare_counting()?;

    let started = host_time();
    let mut pixels = [0; 4];
    draw(2, &mut pixels);
    assert_eq!(pixels, [87, 7, 3, 255]);
    assert_eq!(copy_frame(&pixels), pixels);
    println!("drew and copied {pixels:?}");

    measure_copy(&[7; 6000])?;
    draw_on_worker()?;

    println!("finished after {:?}", started.elapsed());
    Ok(())
}

/// Keeps the copy although it takes more bytes than allowed, where a contract would panic
fn measure_copy(frame: &[u8]) -> Result<(), SetupError> {
    match check(Limits::both(4, 4096), || frame.to_vec())? {
        Run::Exceeded {
            value,
            usage,
            excess,
        } => {
            assert_eq!(value, frame);
            assert_eq!(excess, Excess::Bytes);
            assert_eq!((usage.requests(), usage.bytes()), (1, 6000));
            println!(
                "a copy of {} bytes went over the limit of 4096",
                usage.bytes()
            );
        }
        other => panic!("6000 bytes must exceed a limit of 4096, got {other:?}"),
    }

    Ok(())
}

/// Draws on another thread, which has to prepare itself
fn draw_on_worker() -> Result<(), SetupError> {
    let pixels = thread::scope(|scope| {
        let worker = scope.spawn(|| {
            // a prepared parent does not prepare its children
            assert_eq!(check(Limits::NONE, || ()), Err(SetupError::Unprepared));
            prepare_counting()?;

            let mut pixels = [0; 4];
            draw(255, &mut pixels);
            Ok(pixels)
        });
        worker.join().expect("the worker must not panic")
    })?;

    assert_eq!(pixels, [170, 7, 3, 255]);
    println!("a worker drew {pixels:?}");
    Ok(())
}
