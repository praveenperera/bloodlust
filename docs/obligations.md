# Values that must be finished

An upload has to be completed or cancelled. A `linear::Duty` in the struct makes sure that a forgotten one is noticed, wherever the struct went in the meantime.

| Use | When | A value that nobody ends |
|---|---|---|
| `linear::run` | One function opens the resource and ends it | **Does not compile.** This is a type guarantee |
| `linear::Duty` | The value is stored in a struct, returned, or sent to another thread | **Panics** where it is dropped. This is a runtime result, so a path that never runs is not checked |

Choose `run` when both fit. Today `cargo bloodlust check` does not report a dropped duty.

## Add a duty

Keep the field private. The value then ends only in the functions of its own module.

```rust
use bloodlust::linear::Duty;

pub struct Upload {
    sent: Vec<String>,
    duty: Duty,
}

#[derive(Debug, PartialEq)]
pub enum UploadError {
    EmptyRow,
    NothingSent,
}

impl Upload {
    #[track_caller]
    pub fn open() -> Self {
        Self { sent: Vec::new(), duty: Duty::new() }
    }

    pub fn send(&mut self, row: &str) -> Result<(), UploadError> {
        if row.is_empty() {
            return Err(UploadError::EmptyRow);
        }
        self.sent.push(row.to_owned());
        Ok(())
    }

    pub fn finish(self) -> Result<usize, UploadError> {
        let Self { sent, duty } = self;
        duty.fulfil();
        if sent.is_empty() {
            return Err(UploadError::NothingSent);
        }
        Ok(sent.len())
    }

    pub fn abort(self) {
        self.duty.fulfil();
    }
}

fn send_all(upload: &mut Upload, rows: &[&str]) -> Result<(), UploadError> {
    for row in rows {
        upload.send(row)?;
    }
    Ok(())
}

fn upload(rows: &[&str]) -> Result<usize, UploadError> {
    let mut upload = Upload::open();
    match send_all(&mut upload, rows) {
        Ok(()) => upload.finish(),
        Err(error) => {
            upload.abort();
            Err(error)
        }
    }
}

fn main() {
    assert_eq!(upload(&["a", "b"]), Ok(2));
    assert_eq!(upload(&["a", ""]), Err(UploadError::EmptyRow));
    assert_eq!(upload(&[]), Err(UploadError::NothingSent));
}
```

- **Take the struct apart, fulfil the duty, then do the step that can fail.** That step can use `?`. Its error reaches the caller, and the upload is over either way
- **Keep `?` away from an open value.** In `upload`, a `?` after `send_all` would drop the upload, and the panic would hide the error. A helper that borrows the value can use `?` freely
- **`#[track_caller]` makes the panic name the caller of `open`.** Without it the panic names the line of `Duty::new()`

```text
bloodlust: dropped an unfulfilled duty: created at src/main.rs:55:22
```

A struct with its own `Drop` cannot be taken apart. Move that cleanup into the type of one field, as `Partial` does in the [example program](../examples/obligations.rs).

## Give the value back after an error

If a failed finish can be tried again, return the value with the error in `linear::Unfinished`. The caller must then decide what happens to it.

```rust
use bloodlust::linear::{Duty, Unfinished};

struct Upload {
    online: bool,
    duty: Duty,
}

#[derive(Debug, PartialEq)]
struct Offline;

impl Upload {
    fn finish(self) -> Result<(), Unfinished<Self, Offline>> {
        if !self.online {
            return Err(Unfinished { value: self, error: Offline });
        }
        self.duty.fulfil();
        Ok(())
    }

    fn abort(self) {
        self.duty.fulfil();
    }
}

fn finish_or_abort(upload: Upload) -> Result<(), Offline> {
    upload.finish().map_err(|Unfinished { value, error }| {
        value.abort();
        error
    })
}

fn main() {
    let upload = |online| Upload { online, duty: Duty::new() };
    assert_eq!(finish_or_abort(upload(true)), Ok(()));
    assert_eq!(finish_or_abort(upload(false)), Err(Offline));
}
```

`Unfinished` is not a standard `Error`, so a bare `?` cannot put the value into a boxed error where nobody finds it.

## Keep several of them

| You have | Write | Because |
|---|---|---|
| A `Vec` | `drain(uploads, Upload::abort)` | A `for` loop drops the rest at a `break`, a `return` or a `?` |
| A `Vec`, and ending one can fail | `try_drain(uploads, Upload::finish)` | It stops at the first error and returns the values it has not seen in an `Unfinished` |
| An `Option` field | `let Self { upload, .. } = self;`, then `if let Some(upload) = upload` | The field is gone for the compiler too. After `self.upload.take()`, only you know that it is empty |
| Worker threads | `linear::Queue` with `thread::scope` | A standard channel drops what nobody received. A queue returns it to its owner |
| A `BufWriter` | `linear::finish_writer(writer)?` | It reports the write error. After `into_inner()?`, dropping the error writes the buffer a second time |

If the closure of `drain` or `try_drain` panics, the remaining values are dropped while the thread unwinds. Their destructors run, and their duties stay silent.

```rust
use std::thread;
use bloodlust::linear::{Duty, Queue, drain};

fn main() {
    let mut queue = Queue::new();
    thread::scope(|scope| {
        let (sender, receiver) = queue.split();
        scope.spawn(move || {
            // this worker takes one value and stops
            if let Some(duty) = receiver.receive() {
                Duty::fulfil(duty);
            }
        });
        for _ in 0..3 {
            if let Err(refused) = sender.send(Duty::new()) {
                refused.value.fulfil();
            }
        }
    });
    drain(queue.into_rest(), Duty::fulfil);
}
```

`receive` returns `None` once every sender is gone, also after a panic. `send` returns the value once every receiver is gone. Both ends borrow the queue, so a detached thread cannot hold one.

## What is not noticed

- `mem::forget`, `ManuallyDrop` and `Box::leak`, and a reference cycle of `Rc` or `Arc`
- A value in a `static`, a process exit and an endless loop
- A drop while the thread unwinds from a panic. A second panic would abort the process, so the duty stays silent
- A module that fulfils its duty without doing the work

## What a panic can do

- **Cancelled futures.** Dropping a future that holds an open value panics, as any other drop does
- **Threads.** The standard library aborts the process if a destructor panics in a thread local, or in the result of a thread that nobody joined. The message of the duty is printed first
- **`panic = "abort"`.** The first dropped duty ends the process

## Cost

A duty is one pointer to the place that created it. Fulfilling it is no work at run time. Dropping an open one is the only path with code.

A contract with `effects(), no_alloc` can use `Duty`, `drain` and `try_drain`. `cargo bloodlust check` reports `Queue` and `finish_writer` as unknown (`BL201`), because it has no rules for the condition variable and the buffered writer behind them.
