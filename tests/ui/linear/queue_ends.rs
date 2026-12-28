//! The owner of a queue cannot take it apart while an end is in use, and no end outlives it

use std::thread;

use bloodlust::linear::{Duty, Queue, drain};

fn main() {}

fn taken_while_lent() {
    let mut queue: Queue<Duty> = Queue::new();
    let (sender, _) = queue.split();
    #[cfg(not(feature = "broken"))]
    drop(sender);
    #[cfg(feature = "broken")]
    let rest = queue.into_rest(); //~ cannot move out of `queue` because it is borrowed
    #[cfg(feature = "broken")]
    drop(sender);
    #[cfg(not(feature = "broken"))]
    let rest = queue.into_rest();
    drain(rest, Duty::fulfil);
}

fn split_twice() {
    let mut queue: Queue<Duty> = Queue::new();
    let first = queue.split();
    #[cfg(not(feature = "broken"))]
    drop(first);
    let second = queue.split(); //~ cannot borrow `queue` as mutable more than once at a time
    #[cfg(feature = "broken")]
    drop(first);
    drop(second);
    drain(queue.into_rest(), Duty::fulfil);
}

fn detached() {
    let mut queue: Queue<Duty> = Queue::new();
    let (sender, _) = queue.split(); //~ `queue` does not live long enough
    #[cfg(not(feature = "broken"))]
    thread::scope(|scope| {
        scope.spawn(move || drop(sender));
    });
    #[cfg(feature = "broken")]
    thread::spawn(move || drop(sender));
}
