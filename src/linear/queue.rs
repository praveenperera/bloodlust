//! A channel whose unreceived values go back to its owner

#![forbid(unsafe_code)]

use std::{
    collections::VecDeque,
    error::Error,
    fmt,
    sync::{Condvar, Mutex, MutexGuard, PoisonError},
};

use super::Unfinished;

/// Storage of a channel between scoped threads, which returns what nobody received
///
/// A standard channel owns the values that nobody received, and drops them with its receiver. This
/// one lends its two ends from storage that the caller keeps. A value that is sent goes to a
/// receiver, back to the sender, or to the owner through [`into_rest`](Self::into_rest)
///
/// ```
/// use std::thread;
///
/// use bloodlust::linear::{Duty, Queue, drain};
///
/// struct Job(u32, Duty);
///
/// impl Job {
///     fn finish(self) -> u32 {
///         let Self(id, duty) = self;
///         duty.fulfil();
///         id
///     }
/// }
///
/// let mut queue: Queue<Job> = Queue::new();
/// let sum = thread::scope(|scope| {
///     let (sender, receiver) = queue.split();
///     let worker = scope.spawn(move || {
///         let mut sum = 0;
///         while let Some(job) = receiver.receive() {
///             sum += job.finish();
///         }
///         sum
///     });
///
///     for id in 1..=3 {
///         if let Err(refused) = sender.send(Job(id, Duty::new())) {
///             refused.value.finish();
///         }
///     }
///     // the worker stops when the last sender is gone
///     drop(sender);
///     worker.join().unwrap()
/// });
///
/// // empty here, but a worker that stops early leaves its jobs to the owner
/// drain(queue.into_rest(), |job| {
///     job.finish();
/// });
/// assert_eq!(sum, 6);
/// ```
///
/// The queue has no maximum length. It is meant for [`std::thread::scope`], because both ends borrow
/// it. A detached thread cannot use it
#[derive(Debug)]
#[must_use = "values that nobody received stay in the queue"]
pub struct Queue<T> {
    state: Mutex<State<T>>,
    changed: Condvar,
}

#[derive(Debug)]
struct State<T> {
    waiting: VecDeque<T>,
    senders: usize,
    receivers: usize,
}

impl<T> Queue<T> {
    /// Creates an empty queue
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                waiting: VecDeque::new(),
                senders: 0,
                receivers: 0,
            }),
            changed: Condvar::new(),
        }
    }

    /// Lends the two ends, which can be cloned
    ///
    /// Values left over from an earlier pair of ends are received first
    pub fn split(&mut self) -> (Sender<'_, T>, Receiver<'_, T>) {
        let state = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        // both ends of an earlier split are gone, and a forgotten one must not count
        state.senders = 1;
        state.receivers = 1;

        (Sender { queue: self }, Receiver { queue: self })
    }

    /// Takes the queue apart and returns the values that nobody received, oldest first
    ///
    /// Pass them to [`drain`](super::drain)
    #[must_use = "values that nobody received still have to be finished"]
    pub fn into_rest(self) -> Vec<T> {
        let state = match self.state.into_inner() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };

        state.waiting.into()
    }

    /// Locks the state, which no panic can leave half changed
    fn state(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// Sending end of a [`Queue`]
#[derive(Debug)]
pub struct Sender<'a, T> {
    queue: &'a Queue<T>,
}

impl<T> Sender<'_, T> {
    /// Hands a value over, or gives it back when no receiver is left
    ///
    /// A value that was accepted and never received stays in the queue for its owner
    ///
    /// # Errors
    ///
    /// Returns the value with [`Disconnected`] when every receiver is gone
    pub fn send(&self, value: T) -> Result<(), Unfinished<T, Disconnected>> {
        let mut state = self.queue.state();
        if state.receivers == 0 {
            return Err(Unfinished {
                value,
                error: Disconnected,
            });
        }

        state.waiting.push_back(value);
        drop(state);
        self.queue.changed.notify_one();
        Ok(())
    }
}

impl<T> Clone for Sender<'_, T> {
    fn clone(&self) -> Self {
        self.queue.state().senders += 1;
        Self { queue: self.queue }
    }
}

impl<T> Drop for Sender<'_, T> {
    fn drop(&mut self) {
        let mut state = self.queue.state();
        state.senders -= 1;
        let last = state.senders == 0;
        drop(state);

        if last {
            self.queue.changed.notify_all();
        }
    }
}

/// Receiving end of a [`Queue`]
#[derive(Debug)]
pub struct Receiver<'a, T> {
    queue: &'a Queue<T>,
}

impl<T> Receiver<'_, T> {
    /// Waits for the next value
    ///
    /// Returns `None` once the queue is empty and every sender is gone. A thread that still holds a
    /// sender itself would wait forever
    pub fn receive(&self) -> Option<T> {
        let mut state = self.queue.state();
        loop {
            if let Some(value) = state.waiting.pop_front() {
                return Some(value);
            }
            if state.senders == 0 {
                return None;
            }

            state = self
                .queue
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl<T> Clone for Receiver<'_, T> {
    fn clone(&self) -> Self {
        self.queue.state().receivers += 1;
        Self { queue: self.queue }
    }
}

impl<T> Drop for Receiver<'_, T> {
    fn drop(&mut self) {
        self.queue.state().receivers -= 1;
    }
}

/// Every receiver of a [`Queue`] is gone
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disconnected;

impl fmt::Display for Disconnected {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("no receiver is left")
    }
}

impl Error for Disconnected {}
