# Values that must be finished

An upload has to be completed or cancelled. A `linear::Duty` in the struct makes sure that a forgotten one is noticed, wherever the struct went in the meantime.

| Use | When | A value that nobody ends |
|---|---|---|
| `linear::run` | One function opens the resource and ends it | **Does not compile.** This is a type guarantee |
| `linear::Duty` | The value is stored in a struct, returned, or sent to another thread | **Fails `cargo bloodlust check`**, also on a path that never runs. Without the checker it panics where it is dropped, on paths that do run |

Choose `run` when both fit.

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
| A `Vec` | `drain(uploads, Upload::abort)` | A `for` loop drops the rest at a `break`, a `return` or a `?`. The checker also reports the empty vector |
| A `Vec`, and ending one can fail | `try_drain(uploads, Upload::finish)` | It stops at the first error and returns the values it has not seen in an `Unfinished` |
| An `Option` field | `let Self { upload, .. } = self;`, then `if let Some(upload) = upload` | The field is gone for the compiler too. After `self.upload.take()` on a value you own, only you know that it is empty. On a borrowed `&mut Option`, `take` is fine |
| An array | `[Upload::open(), Upload::open()]` | `map` on an array and `array::from_fn` keep the finished part in a guard that could drop it |
| A `Vec` in some order | Sort the keys first, or use `swap` | Sorting moves the values through raw memory. `sort_by_key` gives `BL103` and `BL202`. `sort_unstable_by_key` gives `BL202` |
| A type whose `Drop` ends the value | A method that takes `self` | Rust drops the fields after your `drop`, and the checker does not know that they are empty |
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

## Find lost values before the program runs

`cargo bloodlust check` follows every duty through the whole crate. You add nothing to your code, and no function needs a contract. The check runs as soon as a crate handles a `Duty`.

```rust,ignore
fn upload(rows: &[&str]) -> Result<usize, UploadError> {
    let mut upload = Upload::open();
    send_all(&mut upload, rows)?;
    upload.finish()
}
```

```text
FAIL whole crate, must finish: bloodlust::linear::Duty
  BL103: courier::upload can drop an unfinished value (drop of bloodlust::linear::duty::Duty) at src/main.rs:30:1
    created or received at src/main.rs:27:22
    lost inside
      drop of courier::Upload
    help: finish the value on every path, also before `?`, or return it to the caller together with the error
```

The `?` leaves the function while `upload` is open, so the value is dropped at the closing brace.

A pass means that no function of the crate has a normal path that drops an open duty, or that puts it where nobody ends it. That includes functions that nothing calls, methods, closures, constants and generic functions for each type they are used with. The panic stays in place for code that was not checked.

| Code | Meaning |
|---|---|
| `BL103` | A normal path drops the value, or gives it away to one of the places below |
| `BL201`, `BL202` | The checker cannot follow the value from here. It fails as well, and proves neither a pass nor a loss |

**Paths count, not values.** The checker does not know that an `Option` is empty after `take()`, or that a vector is empty after a loop. It sees a value of a type that can hold a duty, and reports where that value is dropped. The forms in [Keep several of them](#keep-several-of-them) leave no such path.

### Places that are never accepted

| Operation | Use instead |
|---|---|
| `mem::forget`, `ManuallyDrop`, `MaybeUninit`, `Box::leak`, `Box::into_raw`, `ptr::write`, `transmute` to a different type | Move the value itself |
| `transmute_copy`, `ptr::copy_nonoverlapping`, `ptr::replace` or a raw pointer read of the value | Move it. The checker cannot follow ownership through the raw access (`BL202`) |
| A raw read, copy or write through storage such as `MaybeUninit<Upload>` or `ManuallyDrop<Upload>` | Keep the owned type. Raw access can copy or overwrite an open value even when the storage has no destructor (`BL201` or `BL202`) |
| A write through a raw pointer to a field of a union that can store a value | Use an enum. All fields of a union share storage. Even writing a number or an assembly output can overwrite the value (`BL202`) |
| An unreviewed unsafe standard library function or intrinsic with a type argument that can store the value | Use a safe operation. The checker treats `transmute` separately. It checks the owner itself, but can miss a change to storage such as `MaybeUninit<Upload>`. Use `swap_with_slice` on two slices. A raw `ptr::swap_nonoverlapping` gives `BL202`, even through a function pointer or a dependency |
| `Rc::new`, `Arc::new` | One owner, for example a `Queue` between scoped threads. A cycle would keep the value forever |
| `Box<dyn Trait>` around a value or around a closure that holds one | A generic parameter or an enum |
| `thread::spawn` with a closure that holds one | `Queue`. A thread that cannot start drops its closure |
| A constant that keeps a value behind a reference or pointer | Return the owned value or finish it in the initializer. A short borrow there is fine. Returning another value in a second field does not release the first one |
| A `static` or thread-local value that can hold one | A value in the function that ends it |
| A future that holds one | Create and finish the value in a function that is not async. An `async fn` or async block that holds it gets `BL202`, even if it ends the value before the first `await` |

### Generic functions

A function such as `fn close<T, R>(value: T, end: impl FnOnce(T) -> R) -> R` is judged for each type that the crate uses it with, also when that type has nothing to do with a duty. Below, `send_one` creates the duty itself, and only the type of `target` decides whether it ends.

```rust,should_panic
use bloodlust::linear::Duty;

trait Target<T> {
    fn take(&self, value: T);
}

struct Discard;

impl<T> Target<T> for Discard {
    fn take(&self, _: T) {}
}

fn send_one(target: &impl Target<Duty>) {
    target.take(Duty::new());
}

fn main() {
    // `BL103` in `take` of `Discard`
    send_one(&Discard);
}
```

The same holds for trait objects, destructors, constants and functions of a dependency. When code reads a generic constant, the checker follows its initializer with the types known at that use. For a dependency, the checker follows generic constants and constants whose type names a value that must be finished. Check the dependency itself to find what it does with duties of its own.

In each initializer the checker follows, every conversion to a function pointer counts, even in a branch that the compiler does not select. Only for a standard library constant can the checker use the result to narrow the choice. It checks calls and drops in trait defaults and inline `const` blocks too, even when the code ignores the result. If the crate never uses a generic function, the result names it with the calls, drops, raw writes and `transmute` operations that depend on its caller. A crate that calls it is judged there.

### Threads to join and writers to flush

Two types of the standard library can be followed in the same way. Ask for them in the manifest of the package.

```toml
[package.metadata.bloodlust]
must-finish = ["std::thread::JoinHandle", "std::io::BufWriter"]
```

- A `JoinHandle` that is dropped leaves its thread running, and nobody sees its panic. Call `join`. Giving the thread away with `into_pthread_t` loses the handle (`BL103`). Use `as_pthread_t` to borrow its ID
- A `BufWriter` that is dropped hides the error of its last write. Use `linear::finish_writer`. The error of `into_inner` still owns the writer, so it has to be taken apart as well

A standard library function that takes one of these types by value needs a review if it can take the value apart. Without one, the result is unknown. Generic moves still follow the value.

Any other name or key is an error. If the crate has no function that holds such a value, the result says `NOT JUDGED` instead of `pass`.

### Notice when the check disappears

An [expectation file](cli.md#expectation-file) lists the followed types in `must_finish`. A build that follows others gives `BL304`, for example after the last duty or the line in the manifest was removed. A crate with this list needs no contract.

The list uses `bloodlust::linear::Duty` once for all runtime versions. The checker follows each definition once, even if another version exports the same type. A version that it cannot verify gives `BL201` if the crate can hold or receive its duty. Each finding in the result file names the type under `subject`. An unknown names the type whose check could not finish. A gap that affects several checks can appear for each type.

[`cargo bloodlust build`](cli.md#build) runs the same check for the crates of a program with stack limits and reports a lost value there too.

## What is not noticed

By the check:

- A process exit and an endless loop
- The initializer of a generic constant used only in a pattern, such as a match arm or a range bound. The compiler has already replaced the constant with its value
- A function named only by `sym` in `global_asm!`. The check follows function symbols in `asm!` inside a function
- A raw read, copy or write uses the type at that operation. A cast or `transmute` of a pointer or reference can hide the value behind bytes or a struct with the same layout that does not contain the value. A separate pointer or reference to one union field can also hide the other fields. The checker trusts the type of a reference made from a cast pointer. It can miss a loss through assignment, `mem::replace` or `mem::swap` on that reference
- A drop while the thread unwinds from a panic
- A module that fulfils its duty without doing the work
- What a dependency, or for a binary the library of its package, does with duties of its own, unless it hands them to code or types that your crate chooses. Then the check also runs in a crate that never names a duty, and shows a result only if one can be lost

At run time also `mem::forget`, `ManuallyDrop`, `Box::leak`, a reference cycle of `Rc` or `Arc`, and a value in a `static`. While a thread unwinds, a second panic would abort the process, so the duty stays silent.

## What a panic can do

- **Cancelled futures.** Dropping a future that holds an open value panics, as any other drop does
- **Threads.** The standard library aborts the process if a destructor panics in a thread local, or in the result of a thread that nobody joined. The message of the duty is printed first
- **`panic = "abort"`.** The first dropped duty ends the process

## Cost

A duty is one pointer to the place that created it. Fulfilling it is no work at run time. Dropping an open one is the only path with code.

A contract with `effects(), no_alloc` can use `Duty`, `drain` and `try_drain`. `cargo bloodlust check` reports `Queue` and `finish_writer` as unknown (`BL201`), because it has no rules for the condition variable and the buffered writer behind them.
