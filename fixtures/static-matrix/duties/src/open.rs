//! Generic functions that nothing here uses, so only a caller can say what they do to a value

use super::*;

pub fn holds<T>(t: T, u: &Up) {}

pub fn hands_on<T>(t: T) {
    matrix_helper::eat(Some(t))
}

pub fn forgets<T>(t: T) {
    mem::forget(t)
}

pub fn makes<T: Default>() {
    fn make<T: Default>() {
        T::default();
    }
    make::<T>()
}

pub fn clears<T>(all: &mut Vec<T>) {
    all.clear()
}

pub fn calls<T, F: FnOnce(T)>(t: T, end: F) {
    end(t)
}
