//! Library without a check of its own, which hides what happens to the values of its callers

use std::{any::Any, sync::Mutex};
pub fn eat<T>(_: T) {}
pub fn keep<T>(value: T) -> T {
    value
}
pub fn forget<T>(value: T) {
    std::mem::forget(value)
}
pub fn leak<T>(value: T) {
    Box::leak(Box::new(value));
}
pub fn raw<T>(value: T) {
    let _ = Box::into_raw(Box::new(value));
}
pub fn call<T>(value: T, f: impl FnOnce(T)) {
    f(value)
}
pub fn maybe_call<T>(value: T, on: bool, f: impl FnOnce(T)) {
    if on {
        f(value)
    }
}
pub fn erase<T: 'static>(value: T) -> Box<dyn Any> {
    Box::new(value)
}
pub trait Make {
    type Out;
    fn make() -> Self::Out;
}
pub fn make_and_drop<M: Make>() {
    let _ = M::make();
}
pub fn make_and_give<M: Make>() -> M::Out {
    M::make()
}
pub struct Slot<T>(pub Mutex<Option<T>>);
impl<T> Slot<T> {
    pub const fn empty() -> Self {
        Slot(Mutex::new(None))
    }
    pub fn put(&self, value: T) {
        let old = self.0.lock().unwrap().replace(value);
        std::mem::forget(old)
    }
}
#[inline]
pub fn inline_eat<T>(_: T) {}
#[macro_export]
macro_rules! lose {
    ($e:expr) => {
        let _ = $e;
    };
}
use bl::linear::Duty;
pub fn eat_duty(d: Duty) {
    drop(d)
}
pub fn end_duty(d: Duty) {
    d.fulfil()
}
pub struct Token {
    duty: Duty,
}
impl Token {
    pub fn start() -> Self {
        Token { duty: Duty::new() }
    }
    pub fn end(self) {
        self.duty.fulfil()
    }
}
pub static EATER: fn(Duty) = eat_duty;
pub fn eater<T: 'static>() -> Box<dyn Fn(T)> {
    Box::new(|_| {})
}
pub fn eater_fn<T>() -> fn(T) {
    |_| {}
}
pub struct Guard<T, F: FnMut(T)>(pub Option<T>, pub F);
impl<T, F: FnMut(T)> Drop for Guard<T, F> {
    fn drop(&mut self) {
        if let Some(t) = self.0.take() {
            (self.1)(t)
        }
    }
}
pub trait Job {
    type State;
    fn start(&self) -> Self::State;
    fn run(&self) {
        let _ = self.start();
    }
}
pub fn all<T>(v: Vec<T>) -> impl Iterator<Item = T> {
    v.into_iter()
}
pub fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut c = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(x) = f.as_mut().poll(&mut c) {
            return x;
        }
    }
}

/// Receives values that somebody else creates
pub trait Takes<T> {
    fn take(&self, value: T);
}
pub trait TakesAny {
    fn take_any<T>(&self, _value: T) {}
}
pub trait Run {
    fn run(&self);
}
/// Creates the value itself, and only the caller knows who receives it
pub fn give<S: Takes<Token>>(sink: &S) {
    sink.take(Token::start())
}
pub fn give_any<S: TakesAny>(sink: &S) {
    sink.take_any(Token::start())
}
pub fn give_object(sink: &dyn Takes<Token>) {
    sink.take(Token::start())
}
struct Giver<S>(S);
impl<S: Takes<Token>> Run for Giver<S> {
    fn run(&self) {
        give(&self.0)
    }
}
pub fn object<S: Takes<Token> + 'static>(sink: S) -> Box<dyn Run> {
    Box::new(Giver(sink))
}
/// Ends the values of this crate
pub struct Ends;
impl Takes<Token> for Ends {
    fn take(&self, value: Token) {
        value.end()
    }
}
