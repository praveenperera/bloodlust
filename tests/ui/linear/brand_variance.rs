//! Brands neither shrink nor grow, even when one scope is known to outlive the other

mod support;

use bloodlust::linear::{Closed, Open};
use support::Encoder;

fn main() {}

#[cfg(not(feature = "broken"))]
mod same_scope {
    use super::{Closed, Encoder, Open};

    fn keep_receipt<'id>(receipt: Closed<'id, Encoder>) -> Closed<'id, Encoder> {
        receipt
    }

    fn keep_open<'id>(open: Open<'id, Encoder>) -> Open<'id, Encoder> {
        open
    }
}

#[cfg(feature = "broken")]
mod other_scope {
    use super::{Closed, Encoder, Open};

    fn shrink_receipt<'short, 'long: 'short>(
        receipt: Closed<'long, Encoder>,
    ) -> Closed<'short, Encoder> {
        receipt //~ lifetime may not live long enough
    }

    fn grow_receipt<'short, 'long: 'short>(
        receipt: Closed<'short, Encoder>,
    ) -> Closed<'long, Encoder> {
        receipt //~ lifetime may not live long enough
    }

    fn shrink_open<'short, 'long: 'short>(open: Open<'long, Encoder>) -> Open<'short, Encoder> {
        open //~ lifetime may not live long enough
    }

    fn grow_open<'short, 'long: 'short>(open: Open<'short, Encoder>) -> Open<'long, Encoder> {
        open //~ lifetime may not live long enough
    }
}
