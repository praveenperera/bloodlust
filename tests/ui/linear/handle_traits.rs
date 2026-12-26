//! Handles have no copy, default or conversion that could supply a second receipt

mod support;

use bloodlust::linear::{Abort, Outcome};
#[cfg(feature = "broken")]
use bloodlust::linear::{Closed, Open};
use support::EncodeError;
#[cfg(feature = "broken")]
use support::Encoder;

fn clone<T: Clone>() {}
fn copy<T: Copy>() {}
fn default<T: Default>() {}
fn convert<T: From<U>, U>() {}

fn main() {
    clone::<Outcome<usize, EncodeError>>();
    copy::<usize>();
    default::<usize>();
    convert::<Option<Abort<EncodeError>>, Abort<EncodeError>>();

    #[cfg(feature = "broken")]
    {
        clone::<Open<'_, Encoder>>(); //~ `Open<'_, Encoder>: Clone` is not satisfied
        copy::<Open<'_, Encoder>>(); //~ `Open<'_, Encoder>: Copy` is not satisfied
        default::<Open<'_, Encoder>>(); //~ `Open<'_, Encoder>: Default` is not satisfied
        convert::<Open<'_, Encoder>, Encoder>(); //~ `Open<'_, Encoder>: From<Encoder>` is not satisfied
        clone::<Closed<'_, Encoder>>(); //~ `Closed<'_, Encoder>: Clone` is not satisfied
        copy::<Closed<'_, Encoder>>(); //~ `Closed<'_, Encoder>: Copy` is not satisfied
        default::<Closed<'_, Encoder>>(); //~ `Closed<'_, Encoder>: Default` is not satisfied
        convert::<Closed<'_, Encoder>, Outcome<usize, EncodeError>>(); //~ `Closed<'_, Encoder>: From<Outcome<usize, EncodeError>>` is not satisfied
    }
}
