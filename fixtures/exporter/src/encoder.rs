//! Scoped encoder that must be finished or aborted

use std::{
    error::Error,
    fmt::{self, Display, Formatter},
    io,
    path::Path,
};

use bl::linear::{Closed, Open, Outcome, Resource, run};

use crate::store::{PartialFile, Store};

/// Open export with a terminating newline after each record
pub struct Encoder<S> {
    store: S,
    records: usize,
}

/// The only access that a scope gets
pub struct RecordSink<'a, S> {
    encoder: &'a mut Encoder<S>,
}

/// Proof of a finished export
#[derive(Debug, PartialEq, Eq)]
pub struct Receipt {
    /// Number of exported records
    pub records: usize,
}

/// Failed step of an export
#[derive(Debug)]
pub enum ExportError {
    /// A record could not be written
    Write {
        /// Index of the record
        record: usize,
        /// What the storage reported
        source: io::Error,
    },
    /// The export could not be moved to its destination
    Finish(io::Error),
    /// The partial output could not be removed
    Abort(io::Error),
}

impl Display for ExportError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Write { record, .. } => write!(f, "cannot write record {record}"),
            Self::Finish(_) => f.write_str("cannot finish the export"),
            Self::Abort(_) => f.write_str("cannot remove the partial output"),
        }
    }
}

impl Error for ExportError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Write { source, .. } | Self::Finish(source) | Self::Abort(source) => Some(source),
        }
    }
}

impl<S: Store> RecordSink<'_, S> {
    /// Writes one record
    ///
    /// # Errors
    ///
    /// Fails when the storage does. The scope decides whether to abort
    pub fn write(&mut self, record: &[u8]) -> Result<(), ExportError> {
        let Encoder { store, records } = &mut *self.encoder;
        let failed = |source| ExportError::Write {
            record: *records,
            source,
        };
        store.append(record).map_err(failed)?;
        store.append(b"\n").map_err(failed)?;
        *records += 1;

        Ok(())
    }
}

impl<S: Store> Resource for Encoder<S> {
    type Output = Receipt;
    type Error = ExportError;
    type View<'a>
        = RecordSink<'a, S>
    where
        S: 'a;

    fn view(&mut self) -> Self::View<'_> {
        RecordSink { encoder: self }
    }

    fn finish(self) -> Result<Receipt, ExportError> {
        self.store.commit().map_err(ExportError::Finish)?;

        Ok(Receipt {
            records: self.records,
        })
    }

    fn abort(self) -> Result<(), ExportError> {
        self.store.discard().map_err(ExportError::Abort)
    }
}

/// Creates the partial file of `destination` and enters the scope of its encoder at once
///
/// # Errors
///
/// Fails when the partial file cannot be created. Nothing was opened, so nothing is left behind
pub fn export_file(
    destination: &Path,
    body: impl for<'id> FnOnce(Open<'id, Encoder<PartialFile>>) -> Closed<'id, Encoder<PartialFile>>,
) -> io::Result<Outcome<Receipt, ExportError>> {
    let store = PartialFile::create(destination)?;

    Ok(run(Encoder { store, records: 0 }, body))
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, io, rc::Rc};

    use bl::linear::{Abort, Outcome, run};

    use super::{Encoder, ExportError, Receipt};
    use crate::store::Store;

    /// Everything that reached the storage, in order
    #[derive(Debug, PartialEq, Eq)]
    enum Call {
        Append(Vec<u8>),
        Commit,
        Discard,
    }

    #[derive(Default, Clone, Copy)]
    struct Failures {
        /// Index of the append that fails
        append: Option<usize>,
        commit: bool,
        discard: bool,
    }

    struct FakeStore {
        calls: Rc<RefCell<Vec<Call>>>,
        failures: Failures,
        appends: usize,
    }

    impl FakeStore {
        fn call(&self, call: Call, fails: bool, message: &'static str) -> io::Result<()> {
            self.calls.borrow_mut().push(call);
            if fails {
                Err(io::Error::other(message))
            } else {
                Ok(())
            }
        }
    }

    impl Store for FakeStore {
        fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
            let fails = self.failures.append == Some(self.appends);
            self.appends += 1;
            self.call(Call::Append(bytes.to_vec()), fails, "disk full")
        }

        fn commit(self) -> io::Result<()> {
            self.call(Call::Commit, self.failures.commit, "rename refused")
        }

        fn discard(self) -> io::Result<()> {
            self.call(Call::Discard, self.failures.discard, "file busy")
        }
    }

    /// Exports `one` and `two`, and aborts at the first failed write
    fn export(failures: Failures) -> (Outcome<Receipt, ExportError>, Vec<Call>) {
        let calls = Rc::new(RefCell::default());
        let store = FakeStore {
            calls: Rc::clone(&calls),
            failures,
            appends: 0,
        };
        let outcome = run(Encoder { store, records: 0 }, |mut open| {
            for record in ["one", "two"] {
                if let Err(error) = open.view().write(record.as_bytes()) {
                    return open.abort(Abort::Failed(error));
                }
            }
            open.finish()
        });

        (outcome, Rc::into_inner(calls).unwrap().into_inner())
    }

    fn append(text: &str) -> Call {
        Call::Append(text.as_bytes().to_vec())
    }

    #[test]
    fn success_commits_once() {
        let (outcome, calls) = export(Failures::default());
        assert!(matches!(
            outcome,
            Outcome::Finished(Ok(Receipt { records: 2 }))
        ));
        assert_eq!(
            calls,
            [
                append("one"),
                append("\n"),
                append("two"),
                append("\n"),
                Call::Commit
            ]
        );
    }

    #[test]
    fn a_failed_write_on_the_second_record_discards_once() {
        let (outcome, calls) = export(Failures {
            append: Some(2),
            ..Failures::default()
        });
        let Outcome::Aborted {
            cause: Abort::Failed(ExportError::Write { record: 1, source }),
            cleanup: Ok(()),
        } = outcome
        else {
            panic!("{outcome:?}");
        };
        assert_eq!(source.to_string(), "disk full");
        assert_eq!(
            calls,
            [append("one"), append("\n"), append("two"), Call::Discard]
        );
    }

    #[test]
    fn a_failed_finish_stays_visible_and_is_not_retried() {
        let (outcome, calls) = export(Failures {
            commit: true,
            ..Failures::default()
        });
        let Outcome::Finished(Err(ExportError::Finish(source))) = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(source.to_string(), "rename refused");
        assert_eq!(calls[4..], [Call::Commit]);
    }

    #[test]
    fn a_failed_abort_keeps_the_write_error_too() {
        let (outcome, calls) = export(Failures {
            append: Some(2),
            discard: true,
            ..Failures::default()
        });
        let Outcome::Aborted {
            cause: Abort::Failed(ExportError::Write { record: 1, source }),
            cleanup: Err(ExportError::Abort(cleanup)),
        } = outcome
        else {
            panic!("{outcome:?}");
        };
        assert_eq!(source.to_string(), "disk full");
        assert_eq!(cleanup.to_string(), "file busy");
        assert_eq!(calls[3..], [Call::Discard]);
    }
}
