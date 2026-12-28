//! The value goes where nobody ends it any more

use super::*;

pub fn boxed() {
    let u = up();
    let f: Box<dyn FnOnce()> = Box::new(move || u.abort());
}

pub fn boxed_called() {
    let u = up();
    let f: Box<dyn FnOnce() + Send> = Box::new(move || u.abort());
    f()
}

pub fn fn_pointer_forget() {
    let f: fn(Up) = mem::forget;
    f(up())
}

pub fn erased() {
    trait Closer {
        fn close(self: Box<Self>);
    }
    impl Closer for Up {
        fn close(self: Box<Self>) {
            (*self).abort()
        }
    }
    let b: Box<dyn Closer> = Box::new(up());
}

pub fn any() -> Box<dyn Any> {
    Box::new(up())
}

pub fn forget() {
    mem::forget(up())
}

pub fn manually() {
    let _ = ManuallyDrop::new(up());
}

pub fn box_leak() {
    Box::leak(Box::new(up()));
}

pub fn into_raw() {
    let _ = Box::into_raw(Box::new(up()));
}

pub fn vec_leak() {
    vec![up()].leak();
}

pub fn arc() -> Arc<Up> {
    Arc::new(up())
}

pub fn ptr_write(p: *mut Up) {
    unsafe { ptr::write(p, up()) }
}

pub fn transmute() -> [u8; mem::size_of::<Up>()] {
    unsafe { mem::transmute::<Up, [u8; mem::size_of::<Up>()]>(up()) }
}

pub fn set_len(v: &mut Vec<Up>) {
    unsafe { v.set_len(0) }
}

pub fn non_null() {
    let _ = ptr::NonNull::from(Box::leak(Box::new(up())));
}

pub fn raw_parts(v: Vec<Up>) {
    let _ = v.into_raw_parts();
}

pub fn transmute_copy(u: Up) {
    let c: [u8; mem::size_of::<Up>()] = unsafe { mem::transmute_copy(&u) };
    mem::forget(u)
}

pub fn resume(u: Up) {
    std::panic::resume_unwind(Box::new(up()))
}

pub fn copy_nonoverlapping(p: *mut Up) {
    let u = up();
    unsafe { ptr::copy_nonoverlapping(&u, p, 1) };
    mem::forget(u)
}

pub fn hidden_static() {
    struct Kept(Up);
    impl Sink for Kept {
        fn take(&self, u: Up) {
            u.abort()
        }
    }
    static S: &(dyn Sink + Sync) = &Kept(made());
    S.take(up())
}

pub fn hidden_const() {
    struct Kept(Up);
    impl Sink for Kept {
        fn take(&self, u: Up) {
            u.abort()
        }
    }
    const S: &dyn Sink = &Kept(made());
    S.take(up())
}

pub fn hook() {
    let u = up();
    std::panic::set_hook(Box::new(move |_| {
        let _ = &u;
    }))
}

pub fn mutex_static() {
    static KEPT: Mutex<Option<Up>> = Mutex::new(None);
}

pub fn once_static() {
    static ONCE: OnceLock<Up> = OnceLock::new();
}

pub fn thread_local_static() {
    thread_local! { static LOCAL: RefCell<Option<Up>> = const { RefCell::new(None) }; }
}

pub fn transmute_with_spare() {
    #[repr(C)]
    struct Open(Option<Duty>, Duty);
    #[repr(C)]
    struct Hidden(Option<Duty>, ManuallyDrop<Duty>);
    let open = Open(None, Duty::new());
    // SAFETY: ManuallyDrop preserves the layout and validity of the second field
    let Hidden(spare, _) = unsafe { mem::transmute::<Open, Hidden>(open) };
    if let Some(duty) = spare {
        duty.fulfil()
    }
}

pub fn erase_tail() -> Box<Pair<dyn Any>> {
    Box::new(Pair(None, up()))
}

struct Pair<T: ?Sized>(Option<Up>, T);

pub fn mixed_constant() -> &'static Up {
    const START: (&Up, Option<Up>) = (&made(), None);
    let (example, current) = START;
    if let Some(upload) = current {
        upload.abort()
    }
    example
}

pub fn mixed_pointer() -> (*const (), Option<Up>) {
    const START: (*const (), Option<Up>) = (&made() as *const Up as *const (), None);
    START
}

pub fn mixed_object() -> (&'static dyn Any, Up) {
    const START: (&dyn Any, Up) = (&made(), made());
    START
}
