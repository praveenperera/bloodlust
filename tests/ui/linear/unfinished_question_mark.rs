//! A bare `?` cannot turn an error with an open value into an error without one

use std::{error::Error, io};

use bloodlust::linear::{Duty, Unfinished, drain, try_drain};

fn main() {}

fn finish(duty: Duty) -> Result<(), Unfinished<Duty, io::Error>> {
    duty.fulfil();
    Ok(())
}

fn into_its_error(duty: Duty) -> io::Result<()> {
    #[cfg(not(feature = "broken"))]
    finish(duty).map_err(|Unfinished { value, error }| {
        value.fulfil();
        error
    })?;
    #[cfg(feature = "broken")]
    finish(duty)?; //~ `?` couldn't convert the error to `std::io::Error`
    Ok(())
}

fn into_a_boxed_error(duties: Vec<Duty>) -> Result<(), Box<dyn Error>> {
    #[cfg(not(feature = "broken"))]
    try_drain(duties, |duty| {
        finish(duty).map_err(|failed| {
            failed.value.fulfil();
            failed.error
        })
    })
    .map_err(|Unfinished { value, error }| {
        drain(value, Duty::fulfil);
        error
    })?;
    #[cfg(feature = "broken")]
    try_drain(duties, |duty| {
        duty.fulfil();
        Err(io::Error::other("full"))
    })?; //~ `?` couldn't convert the error
    Ok(())
}
