//! Nobody can say what happens to the value

use super::*;

pub fn foreign(h: JoinHandle<u8>) {
    unsafe extern "C" {
        fn give(h: Box<JoinHandle<u8>>);
    }
    unsafe { give(Box::new(h)) }
}

pub fn rc(h: JoinHandle<u8>) -> Rc<JoinHandle<u8>> {
    Rc::from(Box::new(h))
}
