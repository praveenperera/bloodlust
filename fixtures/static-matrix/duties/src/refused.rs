//! Correct programs that the check cannot prove, some with a rewritten version in `everyday`
//!
//! The library code behind them can drop a value on a path that these programs never take. The
//! guide names each one. If one of them starts to pass, move it and correct the guide

use super::*;

pub struct Session {
    upload: Option<Up>,
    count: u32,
}

pub fn field_take(mut session: Session) -> u32 {
    if let Some(u) = session.upload.take() {
        u.abort()
    }
    session.count
}

pub fn for_loop(uploads: Vec<Up>) {
    for u in uploads {
        u.abort()
    }
}

pub fn worker(u: Up) {
    thread::scope(|s| {
        s.spawn(move || u.abort());
    })
}

pub fn channel(uploads: Vec<Up>) {
    let (tx, rx) = mpsc::channel();
    thread::scope(|s| {
        s.spawn(move || {
            for u in rx {
                Up::abort(u)
            }
        });
        for u in uploads {
            if let Err(e) = tx.send(u) {
                e.0.abort()
            }
        }
    })
}

pub fn sorted(uploads: &mut Vec<Up>) {
    uploads.sort_by_key(|u| u.rows.len())
}

pub fn array_map() {
    let [a, b] = [1, 2].map(|_| up());
    a.abort();
    b.abort()
}

pub fn array_from_fn() {
    let [a, b]: [Up; 2] = std::array::from_fn(|_| up());
    a.abort();
    b.abort()
}

pub fn guard_ends() {
    let g = matrix_helper::Guard(Some(up()), Up::abort);
}

pub fn drop_code_ends() {
    struct Field(Up);
    struct Owner {
        f: Option<Field>,
    }
    impl Drop for Owner {
        fn drop(&mut self) {
            if let Some(Field(u)) = self.f.take() {
                u.abort()
            }
        }
    }
    let o = Owner {
        f: Some(Field(up())),
    };
}

pub fn list_of_closures() {
    let u = up();
    let v = vec![move || u.abort()];
    for f in v {
        f()
    }
}

pub fn flattened(v: Vec<Option<Up>>) {
    v.into_iter().flatten().for_each(Up::abort)
}
