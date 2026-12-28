//! Ends a buffered writer without losing its error

#![forbid(unsafe_code)]

use std::io::{self, BufWriter, Write};

/// Writes out the buffer and returns the inner writer, or the error
///
/// It writes the same bytes as [`BufWriter::into_inner`]. The difference is what follows a failure.
/// The error of `into_inner` contains the writer, and dropping it with
/// [`into_error`](std::io::IntoInnerError::into_error) or `?` writes the buffer a second time and
/// hides that result. This function discards the rest of the buffer and drops the inner writer
///
/// ```
/// use std::io::{self, BufWriter, Write};
///
/// use bloodlust::linear::finish_writer;
///
/// fn export(rows: &[&str]) -> io::Result<Vec<u8>> {
///     let mut writer = BufWriter::new(Vec::new());
///     for row in rows {
///         writeln!(writer, "{row}")?;
///     }
///     finish_writer(writer)
/// }
///
/// assert_eq!(export(&["a", "b"]).unwrap(), b"a\nb\n");
/// ```
///
/// To try again, call `into_inner` and take its error apart with
/// [`into_parts`](std::io::IntoInnerError::into_parts), which gives the writer back
///
/// # Errors
///
/// Returns the error of the failed write. Some of the buffer can have been written before it
pub fn finish_writer<W: Write>(writer: BufWriter<W>) -> io::Result<W> {
    writer.into_inner().map_err(|failed| {
        let (error, writer) = failed.into_parts();
        // taking the writer apart is the only way to end it without another write
        let (_inner, _unwritten) = writer.into_parts();
        error
    })
}
