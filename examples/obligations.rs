//! Fills reports in one place and finishes them in another, without losing one or its error
//!
//! Run it with `cargo run --example obligations`

use std::{env, error::Error, fs, io, path::Path, process, thread};

use bloodlust::linear::{Queue, Unfinished, drain};

use crate::report::Report;

/// Owns the file and the duty, so nothing outside this module can end a report in another way
mod report {
    use std::{
        fs::{self, File},
        io::{self, BufWriter, Write},
        path::{Path, PathBuf},
    };

    use bloodlust::linear::{Duty, Unfinished};

    /// Writes to a partial file until it is finished or aborted
    pub struct Report {
        writer: BufWriter<File>,
        partial: Partial,
        destination: PathBuf,
        duty: Duty,
    }

    /// Removes the partial file, also when a panic drops the report
    ///
    /// The cleanup belongs to this field, because a struct with its own `Drop` cannot be taken apart
    struct Partial(PathBuf);

    impl Report {
        /// A duty that is dropped names the caller of this function
        #[track_caller]
        pub fn create(destination: &Path) -> io::Result<Self> {
            let partial = destination.with_added_extension("partial");
            let file = File::create_new(&partial)?;

            Ok(Self {
                writer: BufWriter::new(file),
                partial: Partial(partial),
                destination: destination.to_owned(),
                duty: Duty::new(),
            })
        }

        pub fn row(&mut self, row: &str) -> io::Result<()> {
            if row.is_empty() {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty row"));
            }
            writeln!(self.writer, "{row}")
        }

        /// Publishes the report, or gives it back when that fails
        pub fn finish(mut self) -> Result<PathBuf, Unfinished<Self, io::Error>> {
            if let Err(error) = self.publish() {
                return Err(Unfinished { value: self, error });
            }

            let Self {
                destination, duty, ..
            } = self;
            duty.fulfil();
            Ok(destination)
        }

        /// Discards the report
        pub fn abort(self) {
            let Self { writer, duty, .. } = self;
            duty.fulfil();
            // dropping the writer would still write its buffer
            let _ = writer.into_parts();
        }

        pub fn move_to(&mut self, destination: &Path) {
            destination.clone_into(&mut self.destination);
        }

        fn publish(&mut self) -> io::Result<()> {
            self.writer.flush()?;
            self.writer.get_ref().sync_all()?;
            // unlike a rename, this never replaces a file
            fs::hard_link(&self.partial.0, &self.destination)
        }
    }

    impl Drop for Partial {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
}

/// Returns a report that still has to be finished, or aborts it at the first bad row
fn fill(destination: &Path, rows: &[&str]) -> io::Result<Report> {
    fn write(report: &mut Report, rows: &[&str]) -> io::Result<()> {
        for row in rows {
            report.row(row)?;
        }
        Ok(())
    }

    let mut report = Report::create(destination)?;
    // a `?` here would drop the report, and its panic would hide the error
    match write(&mut report, rows) {
        Ok(()) => Ok(report),
        Err(error) => {
            report.abort();
            Err(error)
        }
    }
}

/// Finishes under another name when the first one is taken
fn finish(report: Report, spare: &Path) -> io::Result<String> {
    let path = match report.finish() {
        Ok(path) => path,
        Err(Unfinished { mut value, error }) if error.kind() == io::ErrorKind::AlreadyExists => {
            value.move_to(spare);
            value.finish().map_err(|Unfinished { value, error }| {
                value.abort();
                error
            })?
        }
        Err(Unfinished { value, error }) => {
            value.abort();
            return Err(error);
        }
    };

    let name = path.file_name().unwrap_or_default();
    Ok(name.to_string_lossy().into_owned())
}

fn main() -> Result<(), Box<dyn Error>> {
    let directory = env::temp_dir().join(format!("bloodlust-obligations-{}", process::id()));
    fs::create_dir(&directory)?;

    let result = show(&directory);
    fs::remove_dir_all(&directory)?;
    result
}

fn show(directory: &Path) -> Result<(), Box<dyn Error>> {
    fs::write(directory.join("taken.txt"), "of somebody else")?;

    let mut queue = Queue::new();
    let finished = thread::scope(|scope| {
        let (sender, receiver) = queue.split();
        let worker = scope.spawn(move || {
            let mut names = Vec::new();
            while let Some(report) = receiver.receive() {
                names.push(finish(report, &directory.join("spare.txt"))?);
            }
            io::Result::Ok(names)
        });

        for (name, rows) in [
            ("a.txt", ["one", "two"]),
            ("b.txt", ["three", ""]),
            ("taken.txt", ["four", "five"]),
        ] {
            match fill(&directory.join(name), &rows) {
                Ok(report) => {
                    if let Err(refused) = sender.send(report) {
                        refused.value.abort();
                    }
                }
                Err(error) => println!("{name}: {error}"),
            }
        }

        drop(sender);
        worker.join().expect("the worker does not panic")
    });

    // the worker stops at its first error, and what it did not receive is still here
    drain(queue.into_rest(), Report::abort);
    println!("finished: {:?}", finished?);

    let mut left: Vec<_> = fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<_, _>>()?;
    left.sort();
    println!("files: {left:?}");
    Ok(())
}
