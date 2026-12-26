//! Exports frames through an encoder that must be finished or aborted
//!
//! Run it with `cargo run --example scoped_encoder`

use std::{env, error::Error, fs, io, path::Path, process};

use bloodlust::linear::{Abort, Outcome};
use mimalloc::MiMalloc;

use crate::encoder::{EncodeError, Receipt, encode};

#[global_allocator]
static HEAP: MiMalloc = MiMalloc;

/// Owns the raw encoder, which nothing outside this module can create or finish directly
mod encoder {
    use std::{
        fmt,
        fs::{self, File},
        io::{self, Write},
        path::{Path, PathBuf},
    };

    use bloodlust::linear::{Closed, Open, Outcome, Resource, run};

    /// Writes to a partial file until the export is finished
    pub struct Encoder {
        file: File,
        partial: Partial,
        destination: PathBuf,
        frames: usize,
    }

    /// Removes the partial file on every path without a successful finish or abort
    struct Partial(PathBuf);

    /// The only access that a scope gets
    pub struct FrameSink<'a> {
        encoder: &'a mut Encoder,
    }

    /// Proof of a finished export
    #[derive(Debug)]
    pub struct Receipt {
        pub frames: usize,
        pub destination: PathBuf,
    }

    #[derive(Debug)]
    pub enum EncodeError {
        EmptyFrame { index: usize },
        Io(io::Error),
    }

    /// Opens an encoder and enters its scope at once
    ///
    /// The outer error means that nothing was opened, so there was nothing to finish or abort
    pub fn encode(
        destination: &Path,
        body: impl for<'id> FnOnce(Open<'id, Encoder>) -> Closed<'id, Encoder>,
    ) -> io::Result<Outcome<Receipt, EncodeError>> {
        let partial = destination.with_added_extension("partial");
        let encoder = Encoder {
            file: File::create_new(&partial)?,
            partial: Partial(partial),
            destination: destination.to_owned(),
            frames: 0,
        };

        Ok(run(encoder, body))
    }

    impl FrameSink<'_> {
        pub fn write(&mut self, frame: &[u8]) -> Result<(), EncodeError> {
            if frame.is_empty() {
                return Err(EncodeError::EmptyFrame {
                    index: self.encoder.frames,
                });
            }

            self.encoder.file.write_all(frame)?;
            self.encoder.frames += 1;
            Ok(())
        }
    }

    impl Resource for Encoder {
        type Output = Receipt;
        type Error = EncodeError;
        type View<'a> = FrameSink<'a>;

        fn view(&mut self) -> Self::View<'_> {
            FrameSink { encoder: self }
        }

        fn finish(self) -> Result<Self::Output, Self::Error> {
            self.file.sync_all()?;
            fs::rename(&self.partial.0, &self.destination)?;

            Ok(Receipt {
                frames: self.frames,
                destination: self.destination,
            })
        }

        fn abort(self) -> Result<(), Self::Error> {
            fs::remove_file(&self.partial.0)?;
            Ok(())
        }
    }

    impl Drop for Partial {
        fn drop(&mut self) {
            // finish and abort report their own errors, this covers a panic or a failed finish
            let _ = fs::remove_file(&self.0);
        }
    }

    impl From<io::Error> for EncodeError {
        fn from(error: io::Error) -> Self {
            Self::Io(error)
        }
    }

    impl fmt::Display for EncodeError {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                Self::EmptyFrame { index } => write!(formatter, "frame {index} is empty"),
                Self::Io(error) => write!(formatter, "file error: {error}"),
            }
        }
    }
}

/// Finishes when every frame was written, and aborts at the first one that fails
fn export(destination: &Path, frames: &[&[u8]]) -> io::Result<Outcome<Receipt, EncodeError>> {
    encode(destination, |mut open| {
        for frame in frames {
            if let Err(error) = open.view().write(frame) {
                return open.abort(Abort::Failed(error));
            }
        }
        open.finish()
    })
}

fn describe(outcome: &Outcome<Receipt, EncodeError>) -> String {
    match outcome {
        Outcome::Finished(Ok(receipt)) => format!("finished with {} frames", receipt.frames),
        Outcome::Finished(Err(error)) => format!("could not finish, {error}"),
        Outcome::Aborted { cause, cleanup } => {
            let cause = match cause {
                Abort::Cancelled => "cancelled".to_owned(),
                Abort::Failed(error) => error.to_string(),
            };
            let cleanup = match cleanup {
                Ok(()) => "partial file removed".to_owned(),
                Err(error) => format!("cleanup also failed, {error}"),
            };
            format!("aborted, {cause}, {cleanup}")
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let directory = env::temp_dir().join(format!("bloodlust-scoped-encoder-{}", process::id()));
    fs::create_dir(&directory)?;

    let result = show(&directory);
    fs::remove_dir_all(&directory)?;
    result
}

fn show(directory: &Path) -> Result<(), Box<dyn Error>> {
    let good = export(&directory.join("good.video"), &[b"one ", b"two ", b"three"])?;
    println!("good.video: {}", describe(&good));
    if let Outcome::Finished(Ok(receipt)) = &good {
        println!("  content: {:?}", fs::read_to_string(&receipt.destination)?);
    }

    let bad = export(&directory.join("bad.video"), &[b"one ", b""])?;
    println!("bad.video: {}", describe(&bad));

    let cancelled = encode(&directory.join("cancelled.video"), |open| {
        open.abort(Abort::Cancelled)
    })?;
    println!("cancelled.video: {}", describe(&cancelled));

    let mut left: Vec<_> = fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<_, _>>()?;
    left.sort();
    println!("files left: {left:?}");
    Ok(())
}
