//! Every normal path ends the value or hands it on

use super::*;

pub fn shadow() {
    let u = up();
    let v = up();
    u.abort();
    v.abort()
}

pub fn replace(slot: &mut Up) {
    mem::replace(slot, up()).abort()
}

pub fn partial(pair: (Up, Up)) {
    let (a, b) = pair;
    a.abort();
    b.abort()
}

pub fn every_turn(n: u8) {
    for i in 0..n {
        let u = up();
        if i == 3 {
            u.abort();
            continue;
        }
        u.abort()
    }
}

pub fn array() {
    let [a, b] = [up(), up()];
    a.abort();
    b.abort()
}

pub fn called() {
    let u = up();
    let f = move || u.abort();
    f()
}

pub fn union(m: ManuallyDrop<Up>) {
    union U {
        a: ManuallyDrop<Up>,
        b: u8,
    }
    let u = U { a: m };
}

pub fn catch_captured() {
    let u = up();
    let _ = catch_unwind(AssertUnwindSafe(move || u.abort()));
}

pub fn panic() {
    let u = up();
    if cond() {
        panic!("x")
    }
    u.abort()
}

pub fn method() {
    struct Holds;
    impl Holds {
        fn end(self, u: Up) {
            u.abort()
        }
    }
}

pub fn dep_keep() {
    matrix_helper::keep(up()).abort()
}

pub fn dep_call() {
    matrix_helper::call(up(), Up::abort)
}

pub fn assoc() {
    struct M;
    impl matrix_helper::Make for M {
        type Out = Up;
        fn make() -> Up {
            up()
        }
    }
    matrix_helper::make_and_give::<M>().abort()
}

pub fn box_value(b: Box<Up>) {
    b.abort()
}

pub fn once_map() {
    let u = up();
    let v = u;
    v.abort()
}

pub fn unwrap_or_else(u: Option<Up>) {
    u.unwrap_or_else(up).abort()
}

pub fn get_or_insert_with(u: &mut Option<Up>) {
    u.get_or_insert_with(up);
}

pub fn dyn_callback(f: &mut dyn FnMut(Up)) {
    f(up())
}

pub fn passes_callback() {
    dyn_callback(&mut |u| u.abort())
}

pub fn with_try_drain(v: Vec<Up>) {
    if let Err(rest) = try_drain(v, |u| u.finish().map(drop)) {
        drain(rest.value, Up::abort)
    }
}

pub fn push(v: &mut Vec<Up>) {
    v.push(up())
}

pub fn pop(v: &mut Vec<Up>) {
    while let Some(u) = v.pop() {
        u.abort()
    }
}

pub fn collect(n: u8) {
    let v: Vec<Up> = (0..n).map(|_| up()).collect();
    drain(v, Up::abort)
}

pub fn vec_macro() {
    drain(vec![up(), up()], Up::abort)
}

pub fn swap(a: &mut Up, b: &mut Up) {
    mem::swap(a, b)
}

pub fn result_map(u: Result<Up, u8>) -> Result<(), u8> {
    u.map(Up::abort)
}

pub fn boxed_field(b: Box<Up>) {
    let u = *b;
    u.abort()
}

pub fn const_value() {
    const S: Up = made();
    let u = S;
    u.abort()
}

pub fn collect_option(n: u8) -> Vec<Up> {
    (0..n).filter(|n| n % 2 == 0).map(|_| up()).collect()
}

pub fn assoc_constant() {
    trait Table4: Sized {
        const END: fn(Self);
    }
    impl Table4 for Up {
        const END: fn(Self) = Up::abort;
    }
    <Up as Table4>::END(up())
}

pub fn into_vec(b: Box<[Up]>) -> Vec<Up> {
    b.into_vec()
}

pub fn deref_box(b: Box<Up>) -> Up {
    *b
}

pub fn boxed_slice(v: Vec<Up>) -> Box<[Up]> {
    v.into_boxed_slice()
}

pub fn option_insert(o: &mut Option<Up>) -> Option<Up> {
    o.replace(up())
}

pub fn insert_remove(v: &mut Vec<Up>, u: Up) {
    v.insert(0, u);
    let u = v.remove(0);
    u.abort()
}

pub fn result_or(r: Result<Up, Up>) {
    match r {
        Ok(u) | Err(u) => u.abort(),
    }
}

pub fn zip_options(a: Option<Up>, b: Option<Up>) {
    if let Some(a) = a {
        a.abort()
    }
    if let Some(b) = b {
        b.abort()
    }
}

pub fn ok_or(o: Option<Up>) -> Result<Up, u8> {
    o.ok_or(3)
}

pub fn swap_items(v: &mut Vec<Up>) {
    v.swap(0, 1);
    v.reverse()
}

pub fn dep_ends_duty() {
    matrix_helper::end_duty(Duty::new())
}

pub fn dep_token() {
    matrix_helper::Token::start().end()
}

pub fn labeled_value(n: u8) {
    let u = 'a: {
        if n == 1 {
            break 'a up();
        }
        up()
    };
    u.abort()
}

pub fn loop_value() {
    let u = loop {
        let u = up();
        if cond() {
            break u;
        }
        u.abort()
    };
    u.abort()
}

pub fn while_let(o: Option<Up>) {
    let mut next = o;
    while let Some(u) = next {
        u.abort();
        next = if cond() { Some(up()) } else { None };
    }
}

pub fn nested(r: Result<Option<Up>, u8>) -> u8 {
    match r {
        Ok(Some(u)) => {
            u.abort();
            1
        }
        Ok(None) => 2,
        Err(e) => e,
    }
}

pub fn block_result() -> Result<Up, u8> {
    let mut u = up();
    match u.send() {
        Ok(()) => Ok(u),
        Err(e) => {
            u.abort();
            Err(e)
        }
    }
}

pub fn shared<T: Clone>(t: &[T]) -> usize {
    t.len()
}
