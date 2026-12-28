//! A normal path drops the value

use super::*;

pub fn detached() {
    thread::spawn(|| 1);
}

pub fn ignored() {
    let _ = thread::spawn(|| 1);
}

pub fn named() -> io::Result<()> {
    let h = thread::Builder::new().spawn(|| 1)?;
    Ok(())
}

pub fn early(b: bool) {
    let h = thread::spawn(|| 1);
    if b {
        return;
    }
    let _ = h.join();
}

pub fn vec(v: Vec<JoinHandle<u8>>) {
    for h in v {
        let _ = h.join();
    }
}

pub fn option_value(h: Option<JoinHandle<u8>>) {}

pub fn pool(p: Pool) {}

pub fn finished(h: JoinHandle<u8>) -> bool {
    h.is_finished()
}

pub fn no_flush(f: File) -> io::Result<()> {
    let mut w = BufWriter::new(f);
    w.write_all(b"x")
}

pub fn flush(f: File) -> io::Result<()> {
    let mut w = BufWriter::new(f);
    w.write_all(b"x")?;
    w.flush()
}

pub fn into_inner(f: File) -> io::Result<File> {
    let mut w = BufWriter::new(f);
    w.write_all(b"x")?;
    Ok(w.into_inner()?)
}

pub fn error_dropped(w: BufWriter<File>) -> Option<File> {
    w.into_inner().ok()
}

pub fn error_kept(w: BufWriter<File>) -> Option<File> {
    match w.into_inner() {
        Ok(f) => Some(f),
        Err(e) => {
            let k = e.error().kind();
            None
        }
    }
}

pub fn into_error(e: IntoInnerError<BufWriter<File>>) -> io::Error {
    e.into_error()
}

pub fn generic(f: File) -> io::Result<()> {
    fn to<W: Write>(mut w: W) -> io::Result<()> {
        w.write_all(b"x")
    }
    to(BufWriter::new(f))
}

pub fn line(f: File) -> io::Result<()> {
    let mut w = LineWriter::new(f);
    w.write_all(b"x")
}

pub fn started_in_generic() {
    struct Null;
    impl<T> Takes<T> for Null {
        fn take(&self, value: T) {}
    }
    start_for(&Null)
}
