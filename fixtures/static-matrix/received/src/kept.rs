//! The value goes back to code that ends it

use super::*;

pub fn by_reference() {
    matrix_helper::give(&matrix_helper::Ends)
}

pub fn by_wrapper() {
    struct Counted<S>(S);
    impl<T, S: Takes<T>> Takes<T> for Counted<S> {
        fn take(&self, value: T) {
            self.0.take(value)
        }
    }
    matrix_helper::give(&Counted(matrix_helper::Ends))
}

pub fn by_object() {
    matrix_helper::object(matrix_helper::Ends).run()
}
