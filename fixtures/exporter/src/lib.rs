//! Writes records to a partial file that only becomes the destination on finish
//!
//! Clients get a [`RecordSink`] inside a scope. They can name [`Encoder`], but cannot construct,
//! finish or abort one themselves

mod encoder;
mod store;

use std::{io, path::Path};

use bl::linear::{Abort, Outcome};

pub use crate::encoder::{Encoder, ExportError, Receipt, RecordSink, export_file};
pub use crate::store::PartialFile;

/// Exports `records`, and cancels once `cancel_after` of them were written
///
/// # Errors
///
/// Fails when the partial file cannot be created. Nothing was opened, so nothing is left behind
pub fn export_records(
    destination: &Path,
    records: &[&[u8]],
    cancel_after: Option<usize>,
) -> io::Result<Outcome<Receipt, ExportError>> {
    export_file(destination, |mut open| {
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
