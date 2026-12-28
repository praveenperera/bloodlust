//! The value goes where nobody ends it any more

use super::*;

pub fn forget() {
    mem::forget(thread::spawn(|| 1))
}

pub fn boxed(f: File) -> Box<dyn Write> {
    Box::new(BufWriter::new(f))
}

pub fn raw_thread() {
    use std::os::unix::thread::JoinHandleExt;
    let _ = thread::spawn(|| panic!("unseen")).into_pthread_t();
}
