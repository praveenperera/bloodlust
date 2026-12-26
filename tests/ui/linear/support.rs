//! Encoder adapter that every control uses the way an ordinary client would

use bloodlust::linear::{Closed, Open, Outcome, Resource, run};

/// Public so that helpers can name it, but only this module can construct one
pub struct Encoder {
    written: Vec<u8>,
}

/// Restricted access lent by [`Encoder`]
pub struct Sink<'a> {
    written: &'a mut Vec<u8>,
}

/// Only failure of [`Encoder`]
#[derive(Debug, Clone)]
pub struct EncodeError;

impl Sink<'_> {
    pub fn write(&mut self, frame: &[u8]) -> Result<(), EncodeError> {
        if frame.is_empty() {
            return Err(EncodeError);
        }

        self.written.extend_from_slice(frame);
        Ok(())
    }
}

impl Resource for Encoder {
    type Output = usize;
    type Error = EncodeError;
    type View<'a> = Sink<'a>;

    fn view(&mut self) -> Self::View<'_> {
        Sink {
            written: &mut self.written,
        }
    }

    fn finish(self) -> Result<Self::Output, Self::Error> {
        Ok(self.written.len())
    }

    fn abort(self) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// Hands out the raw owner, which a real adapter must never do
///
/// Controls about two scopes need it to call `run` directly. Through [`encode`] they would only
/// test the signature that `encode` repeats
pub fn encoder() -> Encoder {
    Encoder {
        written: Vec::new(),
    }
}

/// Creates an encoder and immediately enters its scope
pub fn encode(
    body: impl for<'id> FnOnce(Open<'id, Encoder>) -> Closed<'id, Encoder>,
) -> Outcome<usize, EncodeError> {
    run(encoder(), body)
}
