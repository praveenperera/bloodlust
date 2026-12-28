//! Everyday programs that finish every value, most of them the way people first write them

use std::{
    fs::File,
    io::{self, BufWriter, Write},
    thread,
};

use bl::linear::{Disconnected, Duty, Queue, Sender, Unfinished, drain, finish_writer, try_drain};

pub struct Upload {
    rows: Vec<String>,
    duty: Duty,
}

impl Upload {
    pub fn open() -> Self {
        Self {
            rows: Vec::new(),
            duty: Duty::new(),
        }
    }

    pub fn send(&mut self, row: &str) -> Result<(), u8> {
        if row.is_empty() {
            return Err(1);
        }
        self.rows.push(row.to_owned());
        Ok(())
    }

    pub fn finish(self) -> Result<usize, u8> {
        let Self { rows, duty } = self;
        duty.fulfil();
        if rows.is_empty() {
            Err(2)
        } else {
            Ok(rows.len())
        }
    }

    pub fn abort(self) {
        self.duty.fulfil()
    }

    /// Gives the value back when it cannot be finished yet
    pub fn close(self) -> Result<(), Unfinished<Self, u8>> {
        if self.rows.is_empty() {
            return Err(Unfinished {
                value: self,
                error: 1,
            });
        }
        self.duty.fulfil();
        Ok(())
    }
}

pub fn returned(name: &str) -> Upload {
    let mut upload = Upload::open();
    let _ = upload.send(name);
    upload
}

pub struct Job {
    name: String,
    upload: Upload,
}

pub fn in_struct(job: Job) -> (String, usize) {
    let count = job.upload.finish().unwrap_or(0);
    (job.name, count)
}

pub enum Slot {
    Idle,
    Busy(Upload),
}

pub fn in_enum(slot: Slot) {
    match slot {
        Slot::Idle => {}
        Slot::Busy(upload) => upload.abort(),
    }
}

pub fn early_error(rows: &[&str]) -> Result<usize, u8> {
    let mut upload = Upload::open();
    for row in rows {
        if let Err(error) = upload.send(row) {
            upload.abort();
            return Err(error);
        }
    }
    upload.finish()
}

pub fn retry(mut upload: Upload) -> Result<(), u8> {
    let mut tries = 0;
    loop {
        match upload.close() {
            Ok(()) => return Ok(()),
            Err(Unfinished { value, error }) => {
                tries += 1;
                if tries == 3 {
                    value.abort();
                    return Err(error);
                }
                upload = value
            }
        }
    }
}

pub struct Builder {
    name: Option<String>,
    upload: Upload,
}

impl Builder {
    pub fn new() -> Self {
        Self {
            name: None,
            upload: Upload::open(),
        }
    }

    pub fn name(mut self, name: &str) -> Self {
        self.name = Some(name.to_owned());
        self
    }

    pub fn build(self) -> Upload {
        self.upload
    }
}

pub fn builder() -> Result<usize, u8> {
    Builder::new().name("a").build().finish()
}

fn timed<T, R>(value: T, work: impl FnOnce(T) -> R) -> R {
    work(value)
}

pub fn generic_helper(upload: Upload) -> usize {
    timed(upload, |upload| upload.finish().unwrap_or(0))
}

pub fn both_arms(upload: Upload, keep: bool) -> Result<usize, u8> {
    match keep {
        true => upload.finish(),
        false => {
            upload.abort();
            Ok(0)
        }
    }
}

pub fn let_else(upload: Option<Upload>) -> usize {
    let Some(upload) = upload else { return 0 };
    upload.finish().unwrap_or(0)
}

pub struct Rotating {
    current: Upload,
}

pub fn rotate(all: &mut Rotating) -> Result<usize, u8> {
    std::mem::replace(&mut all.current, Upload::open()).finish()
}

pub fn map(upload: Option<Upload>) -> Option<usize> {
    upload.map(|upload| upload.finish().unwrap_or(0))
}

pub fn swap(a: &mut Upload, b: &mut Upload) {
    std::mem::swap(a, b)
}

pub fn collect(n: usize) -> Vec<Upload> {
    let mut all = Vec::new();
    for _ in 0..n {
        all.push(Upload::open())
    }
    all
}

/// The manifest of this package does not ask for buffered writers
pub fn writer(file: File) -> io::Result<()> {
    let mut writer = BufWriter::new(file);
    writer.write_all(b"x")?;
    writer.flush()
}

// rewritten versions of the programs in `refused`

pub struct Session {
    upload: Option<Upload>,
    count: u32,
}

pub fn field_take_rewritten(session: Session) -> u32 {
    let Session { upload, count } = session;
    if let Some(upload) = upload {
        upload.abort()
    }
    count
}

pub fn for_loop_rewritten(uploads: Vec<Upload>) {
    drain(uploads, Upload::abort)
}

pub fn fallible_loop(uploads: Vec<Upload>) -> Result<(), u8> {
    try_drain(uploads, |upload| upload.finish().map(|_| ())).map_err(
        |Unfinished { value, error }| {
            drain(value, Upload::abort);
            error
        },
    )
}

fn give(sender: &Sender<'_, Upload>, upload: Upload) -> Result<(), Disconnected> {
    sender.send(upload).map_err(|Unfinished { value, error }| {
        value.abort();
        error
    })
}

pub fn worker_rewritten(upload: Upload) {
    let mut queue = Queue::<Upload>::new();
    thread::scope(|scope| {
        let (sender, receiver) = queue.split();
        scope.spawn(move || {
            while let Some(upload) = receiver.receive() {
                upload.abort()
            }
        });
        let _ = give(&sender, upload);
    });
    drain(queue.into_rest(), Upload::abort)
}

pub fn channel_rewritten(uploads: Vec<Upload>) {
    let mut queue = Queue::<Upload>::new();
    thread::scope(|scope| {
        let (sender, receiver) = queue.split();
        scope.spawn(move || {
            while let Some(upload) = receiver.receive() {
                upload.abort()
            }
        });
        drain(uploads, |upload| {
            let _ = give(&sender, upload);
        });
    });
    drain(queue.into_rest(), Upload::abort)
}

pub fn array_map_rewritten() {
    let [a, b] = [Upload::open(), Upload::open()];
    a.abort();
    b.abort()
}

pub fn borrowed_take(slot: &mut Option<Upload>) {
    if let Some(u) = slot.take() {
        u.abort()
    }
}
