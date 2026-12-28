//! The value goes where nobody ends it any more

use super::*;

pub fn forget() {
    mem::forget(thread::spawn(|| 1))
}

pub fn boxed(f: File) -> Box<dyn Write> {
    Box::new(BufWriter::new(f))
}
