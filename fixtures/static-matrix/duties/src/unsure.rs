//! Nobody can say what happens to the value

use super::*;

pub fn map_forget(v: Option<Up>) {
    v.map(mem::forget);
}

pub fn for_each_forget(v: Vec<Up>) {
    v.into_iter().for_each(mem::forget)
}

pub fn drain_forget(v: Vec<Up>) {
    drain(v, mem::forget)
}

pub fn dyn_dep() {
    let _ = matrix_helper::erase(up());
}

pub fn maybe() {
    let _ = MaybeUninit::new(up());
}

pub fn maybe_write(m: &mut MaybeUninit<Up>) {
    m.write(up());
}

pub fn ptr_method(p: *mut Up) {
    unsafe { p.write(up()) }
}

pub fn rc_from(b: Box<Up>) -> Rc<Up> {
    Rc::from(b)
}

pub fn arc_into(u: Up) -> Arc<Up> {
    u.into()
}

pub fn rc_cyclic() -> Rc<Up> {
    Rc::new_cyclic(|_| up())
}

pub fn slot_dep(s: &matrix_helper::Slot<Up>) {
    s.put(up())
}

pub async fn async_value() {
    let u = up();
    std::future::ready(()).await;
    u.abort()
}

pub fn future() {
    let f = async {
        let u = up();
        std::future::ready(()).await;
        u.abort()
    };
}

pub async fn arg(u: Up) {
    u.abort()
}

pub fn dep_forget() {
    matrix_helper::forget(up())
}

pub fn dep_leak() {
    matrix_helper::leak(up())
}

pub fn dep_raw() {
    matrix_helper::raw(up())
}

pub fn panic_any() {
    std::panic::panic_any(up())
}

pub fn error() -> Result<(), Box<dyn std::error::Error>> {
    struct E(Up);
    impl std::fmt::Debug for E {
        fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            Ok(())
        }
    }
    impl std::fmt::Display for E {
        fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            Ok(())
        }
    }
    impl std::error::Error for E {}
    Err(E(up()))?
}

pub fn ffi_decl() {
    unsafe extern "C" {
        fn give(u: Box<Up>);
    }
    unsafe { give(Box::new(up())) }
}

pub fn volatile(p: *mut Up) {
    unsafe { ptr::write_volatile(p, up()) }
}

pub fn arc_from(b: Box<Up>) -> Arc<Up> {
    Arc::from(b)
}

pub fn object_for_dependency() {
    // the library could call any object there, also one of its own
    matrix_helper::give_object(&End)
}

pub fn copy_duty(duty: &Duty) -> Duty {
    // SAFETY: both types are Duty, whose only field is a shared reference
    unsafe { mem::transmute_copy(duty) }
}

pub fn transmute_copy(u: &Up) -> [mem::MaybeUninit<u8>; mem::size_of::<Up>()] {
    // SAFETY: the destination has the same size and admits uninitialized padding
    unsafe { mem::transmute_copy(u) }
}

pub fn copy_nonoverlapping(p: &mut Up) {
    let u = up();
    // SAFETY: the exclusive reference and the local value are disjoint
    unsafe { ptr::copy_nonoverlapping(&u, p, 1) };
    u.abort()
}

pub fn read_duty(duty: &Duty) -> Duty {
    // SAFETY: the reference is valid and Duty contains only a shared reference
    unsafe { ptr::read(duty) }
}

pub async fn finished_before_await() {
    Duty::new().fulfil();
    std::future::pending::<()>().await;
}
