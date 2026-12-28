//! Code of this crate drops a value that it cannot name

use super::*;

pub fn by_reference() {
    struct Null;
    impl<T> Takes<T> for Null {
        fn take(&self, value: T) {}
    }
    matrix_helper::give(&Null)
}

pub fn by_object() {
    struct Null;
    impl<T> Takes<T> for Null {
        fn take(&self, value: T) {}
    }
    matrix_helper::object(Null).run()
}

pub fn by_default_method() {
    struct Null;
    impl TakesAny for Null {}
    matrix_helper::give_any(&Null)
}
