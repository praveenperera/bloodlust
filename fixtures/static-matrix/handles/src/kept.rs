//! Every normal path ends the value or hands it on

use super::*;

pub fn join() -> thread::Result<u8> {
    thread::spawn(|| 1).join()
}

pub fn returned() -> JoinHandle<u8> {
    thread::spawn(|| 1)
}

pub fn store(p: &mut Pool) {
    p.threads.push(thread::spawn(|| ()))
}

pub fn scope() {
    thread::scope(|s| {
        s.spawn(|| 1);
    })
}

pub fn both(b: bool, h: JoinHandle<u8>) -> u8 {
    if b {
        h.join().unwrap_or(1)
    } else {
        h.join().unwrap_or(2)
    }
}

pub fn with_finish_writer(w: BufWriter<File>) -> io::Result<File> {
    finish_writer(w)
}

pub fn parts(w: BufWriter<File>) -> File {
    w.into_parts().0
}

pub fn borrowed(w: &mut BufWriter<File>) -> io::Result<()> {
    w.write_all(b"x")?;
    w.flush()
}

pub fn error_parts(w: BufWriter<File>) -> io::Result<File> {
    w.into_inner().map_err(|e| {
        let (error, w) = e.into_parts();
        let _ = w.into_parts();
        error
    })
}

pub fn return_error(w: BufWriter<File>) -> Result<File, IntoInnerError<BufWriter<File>>> {
    w.into_inner()
}

pub fn write_all(f: File) -> io::Result<()> {
    let mut w = BufWriter::new(f);
    match w.write_all(b"x") {
        Ok(()) => finish_writer(w)?.sync_all(),
        Err(e) => {
            let _ = w.into_parts();
            Err(e)
        }
    }
}

pub fn plain_file(mut f: File) -> io::Result<()> {
    f.write_all(b"x")
}

pub fn stdout() {
    println!("x")
}

pub fn started_in_generic() {
    struct Join;
    impl Takes<JoinHandle<()>> for Join {
        fn take(&self, value: JoinHandle<()>) {
            value.join().unwrap()
        }
    }
    start_for(&Join)
}

pub fn borrowed_thread(h: JoinHandle<u8>) -> thread::Result<u8> {
    use std::os::unix::thread::JoinHandleExt;
    let _ = h.as_pthread_t();
    std::convert::identity(h).join()
}
