//! Waits behind every kind of call, next to operations that must pass `no_block`

use super::{Area, Finding, Operation, Root, breaks, finding, generic, holds};

const WAITING: &str = "static-matrix/waiting/src/lib.rs";
const ENGINE: &str = "static-matrix/engine/src/lib.rs";

const fn wait(
    via: &'static [&'static str],
    operation: &'static str,
    line: &'static str,
) -> Finding {
    finding("BL107", "waiting", via, operation, (WAITING, line))
}

/// Operation without a body
const fn opaque(
    via: &'static [&'static str],
    operation: &'static str,
    line: &'static str,
) -> Finding {
    finding(
        "BL201",
        "opaque-dependency",
        via,
        operation,
        (WAITING, line),
    )
}

/// Operation whose services and requests are known, but whose waits nobody reviewed
const fn unreviewed(
    via: &'static [&'static str],
    operation: &'static str,
    line: &'static str,
) -> Finding {
    let subject = "opaque-dependency (waiting)";
    finding("BL201", subject, via, operation, (WAITING, line))
}

pub const ROOTS: &[Root] = &[
    // the three control roots without a wait
    holds("crate::atomic_add", Area::Waiting),
    holds("crate::try_lock", Area::Waiting),
    holds("crate::spin", Area::Waiting),
    // the twelve with one
    breaks(
        "crate::mutex",
        Area::Waiting,
        &[wait(
            &["Mutex::<u32>::lock"],
            "std::sys::sync::mutex::futex::Mutex::lock_contended",
            "value.lock()",
        )],
    ),
    breaks(
        "crate::rwlock",
        Area::Waiting,
        &[
            wait(
                &[],
                "std::sys::sync::rwlock::futex::RwLock::read_contended",
                "value.read()",
            ),
            opaque(
                &[],
                "std::sys::sync::rwlock::futex::RwLock::read_contended",
                "value.read()",
            ),
        ],
    ),
    breaks(
        "crate::rwlock_write",
        Area::Waiting,
        &[
            wait(
                &[],
                "std::sys::sync::rwlock::futex::RwLock::write_contended",
                "value.write()",
            ),
            opaque(
                &[],
                "std::sys::sync::rwlock::futex::RwLock::write_contended",
                "value.write()",
            ),
        ],
    ),
    breaks(
        "crate::condvar",
        Area::Waiting,
        &[
            wait(
                &[],
                "std::sys::sync::condvar::futex::Condvar::wait",
                "signal.wait(guard)",
            ),
            opaque(
                &[],
                "std::sys::sync::condvar::futex::Condvar::wait",
                "signal.wait(guard)",
            ),
        ],
    ),
    breaks(
        "crate::condvar_timeout",
        Area::Waiting,
        &[
            wait(
                &[],
                "std::sys::sync::condvar::futex::Condvar::wait_timeout",
                "signal",
            ),
            opaque(
                &[],
                "std::sys::sync::condvar::futex::Condvar::wait_timeout",
                "signal",
            ),
        ],
    ),
    breaks(
        "crate::sleep",
        Area::Waiting,
        &[
            wait(&[], "std::thread::functions::sleep", "thread::sleep("),
            opaque(&[], "std::thread::functions::sleep", "thread::sleep("),
        ],
    ),
    breaks(
        "crate::park",
        Area::Waiting,
        &[
            wait(&[], "std::thread::functions::park", "thread::park()"),
            opaque(&[], "std::thread::functions::park", "thread::park()"),
        ],
    ),
    breaks(
        "crate::park_timeout",
        Area::Waiting,
        &[
            wait(
                &[],
                "std::thread::functions::park_timeout",
                "thread::park_timeout(",
            ),
            opaque(
                &[],
                "std::thread::functions::park_timeout",
                "thread::park_timeout(",
            ),
        ],
    ),
    breaks(
        "crate::join",
        Area::Waiting,
        &[
            finding(
                "BL101",
                "stdio",
                &[],
                "<std::sys::stdio::unix::Stderr as core::io::write::Write>::write",
                (WAITING, "worker.join()"),
            ),
            wait(&[], "std::sys::thread::unix::Thread::join", "worker.join()"),
            opaque(&[], "std::sys::thread::unix::Thread::join", "worker.join()"),
            finding(
                "BL201",
                "dynamic-dispatch",
                &[],
                "dynamic drop of dyn core::any::Any",
                (WAITING, "worker.join()"),
            ),
        ],
    ),
    breaks(
        "crate::recv",
        Area::Waiting,
        &[
            finding(
                "BL101",
                "clock",
                &["mpsc::Receiver::<u32>::recv"],
                "std::time::Instant::now",
                (WAITING, "queue.recv()"),
            ),
            wait(
                &["mpsc::Receiver::<u32>::recv"],
                "std::sys::sync::mutex::futex::Mutex::lock_contended",
                "queue.recv()",
            ),
            opaque(
                &["mpsc::Receiver::<u32>::recv"],
                "std::thread::functions::yield_now",
                "queue.recv()",
            ),
            unreviewed(
                &["mpsc::Receiver::<u32>::recv"],
                "std::sys::thread_local::native::lazy::Storage::get_or_init_slow",
                "queue.recv()",
            ),
        ],
    ),
    // neither passes because of its name
    breaks(
        "crate::try_recv",
        Area::Waiting,
        &[
            wait(
                &["mpsc::Receiver::<u32>::try_recv"],
                "std::sys::sync::mutex::futex::Mutex::lock_contended",
                "queue.try_recv()",
            ),
            opaque(
                &["mpsc::Receiver::<u32>::try_recv"],
                "std::thread::functions::yield_now",
                "queue.try_recv()",
            ),
        ],
    ),
    breaks(
        "crate::send",
        Area::Waiting,
        &[
            finding(
                "BL101",
                "clock",
                &["mpsc::Sender::<u32>::send"],
                "std::time::Instant::now",
                (WAITING, "queue.send(1)"),
            ),
            wait(
                &["mpsc::Sender::<u32>::send"],
                "std::sys::sync::mutex::futex::Mutex::lock_contended",
                "queue.send(1)",
            ),
            opaque(
                &["mpsc::Sender::<u32>::send"],
                "std::thread::functions::yield_now",
                "queue.send(1)",
            ),
            unreviewed(
                &["mpsc::Sender::<u32>::send"],
                "std::sys::thread_local::native::lazy::Storage::get_or_init_slow",
                "queue.send(1)",
            ),
        ],
    ),
    breaks(
        "crate::sync_send",
        Area::Waiting,
        &[
            finding(
                "BL101",
                "clock",
                &["mpsc::SyncSender::<u32>::send"],
                "std::time::Instant::now",
                (WAITING, "queue.send(1)"),
            ),
            wait(
                &["mpsc::SyncSender::<u32>::send"],
                "std::sys::sync::mutex::futex::Mutex::lock_contended",
                "queue.send(1)",
            ),
            opaque(
                &["mpsc::SyncSender::<u32>::send"],
                "std::thread::functions::yield_now",
                "queue.send(1)",
            ),
            unreviewed(
                &["mpsc::SyncSender::<u32>::send"],
                "std::sys::thread_local::native::lazy::Storage::get_or_init_slow",
                "queue.send(1)",
            ),
        ],
    ),
    breaks(
        "crate::once_lock",
        Area::Waiting,
        &[wait(
            &["OnceLock::<u32>::get_or_init"],
            "std::sync::once::Once::call_once_force",
            "value.get_or_init",
        )],
    ),
    breaks(
        "crate::barrier",
        Area::Waiting,
        &[
            wait(&[], "std::sync::barrier::Barrier::wait", "gate.wait()"),
            opaque(&[], "std::sync::barrier::Barrier::wait", "gate.wait()"),
        ],
    ),
    // more operations that wait
    breaks(
        "crate::lazy_lock",
        Area::Waiting,
        &[wait(
            &[],
            "<std::sync::lazy_lock::LazyLock as core::ops::deref::Deref>::deref",
            "*TABLE",
        )],
    ),
    breaks(
        "crate::scope",
        Area::Waiting,
        &[
            wait(&[], "std::thread::scoped::scope", "thread::scope("),
            finding(
                "BL202",
                "task-spawn",
                &[],
                "std::thread::scoped::scope::<",
                (WAITING, "thread::scope("),
            ),
        ],
    ),
    // the service is declared, so only the wait is wrong
    breaks(
        "crate::hidden_file",
        Area::Waiting,
        &[finding(
            "BL107",
            "waiting",
            &["matrix_engine::preset", "matrix_engine::load"],
            "std::fs::read",
            (ENGINE, "std::fs::read(path)"),
        )],
    ),
    breaks(
        "crate::park_in_drop",
        Area::Waiting,
        &[
            finding(
                "BL107",
                "waiting",
                &["Tail as core::ops::drop::Drop>::drop"],
                "std::thread::functions::park",
                (ENGINE, "thread::park()"),
            ),
            finding(
                "BL201",
                "opaque-dependency",
                &["Tail as core::ops::drop::Drop>::drop"],
                "std::thread::functions::park",
                (ENGINE, "thread::park()"),
            ),
        ],
    ),
    breaks(
        "crate::park_in_cleanup",
        Area::Waiting,
        &[
            finding(
                "BL107",
                "waiting",
                &["Tail as core::ops::drop::Drop>::drop"],
                "std::thread::functions::park",
                (ENGINE, "thread::park()"),
            ),
            finding(
                "BL201",
                "opaque-dependency",
                &["Tail as core::ops::drop::Drop>::drop"],
                "std::thread::functions::park",
                (ENGINE, "thread::park()"),
            ),
        ],
    ),
    breaks(
        "crate::caught",
        Area::Waiting,
        &[wait(
            &["catch_unwind", "Mutex::<u32>::lock"],
            "std::sys::sync::mutex::futex::Mutex::lock_contended",
            "value.lock()",
        )],
    ),
    holds("crate::dependency", Area::Waiting),
    breaks(
        "crate::close_file",
        Area::Waiting,
        &[wait(&[], "drop of std::fs::File", "drop(file)")],
    ),
    breaks(
        "crate::print",
        Area::Waiting,
        &[wait(&[], "std::io::stdio::_print", "println!")],
    ),
    breaks(
        "crate::receive",
        Area::Waiting,
        &[wait(
            &[],
            "<&std::net::tcp::TcpStream as alloc::io::read::Read>::read",
            "peer.read(into)",
        )],
    ),
    breaks(
        "crate::exit",
        Area::Waiting,
        &[wait(&[], "std::process::exit", "process::exit(0)")],
    ),
    holds("crate::abort", Area::Waiting),
    breaks(
        "crate::variable",
        Area::Waiting,
        &[wait(&[], "std::env::var_os", "env::var_os(")],
    ),
    // nobody reviewed these waits, so they stay unknown and only matter with the clause
    breaks(
        "crate::arguments",
        Area::Waiting,
        &[unreviewed(&[], "std::env::args", "env::args()")],
    ),
    holds("crate::arguments_without_promise", Area::Waiting),
    breaks(
        "crate::foreign",
        Area::Waiting,
        &[finding(
            "BL201",
            "raw-ffi",
            &[],
            "matrix_waiting::getpid",
            (WAITING, "getpid()"),
        )],
    ),
    breaks(
        "crate::yield_now",
        Area::Waiting,
        &[opaque(
            &[],
            "std::thread::functions::yield_now",
            "thread::yield_now()",
        )],
    ),
    breaks(
        "crate::pure_assembly",
        Area::Waiting,
        &[finding(
            "BL202",
            "inline-assembly (waiting)",
            &["matrix_waiting::double"],
            "inline assembly",
            (WAITING, "asm!(\"lea"),
        )],
    ),
    holds("crate::pure_assembly_without_promise", Area::Waiting),
    breaks(
        "crate::pure_assembly_on_stack",
        Area::Waiting,
        &[finding(
            "BL202",
            "inline-assembly (waiting)",
            &["matrix_waiting::through_stack"],
            "inline assembly",
            (WAITING, "asm!(\"push"),
        )],
    ),
    breaks(
        "crate::dynamic",
        Area::Waiting,
        &[finding(
            "BL201",
            "dynamic-dispatch",
            &[],
            "dynamic call of <dyn matrix_waiting::Voice",
            (WAITING, "voice.next()"),
        )],
    ),
    generic(
        holds("crate::generic<V>", Area::Waiting),
        &[Operation::Call("<V as Voice>::next"), Operation::Drop("V")],
    ),
    breaks(
        "crate::generic_with_lock",
        Area::Waiting,
        &[wait(
            &[
                "matrix_waiting::generic",
                "matrix_waiting::Voice>::next",
                "Mutex::<f32>::lock",
            ],
            "std::sys::sync::mutex::futex::Mutex::lock_contended",
            "self.0.lock()",
        )],
    ),
    // the storage of a vector can take a lock too
    breaks(
        "crate::guarded_storage",
        Area::Waiting,
        &[wait(
            &[
                "Guarded>::push",
                "<matrix_waiting::Guarded as",
                "Mutex::<()>::lock",
            ],
            "std::sys::sync::mutex::futex::Mutex::lock_contended",
            "self.0.lock()",
        )],
    ),
    breaks(
        "crate::thread_local_with_destructor",
        Area::Waiting,
        &[unreviewed(
            &["HISTORY"],
            "std::sys::thread_local::native::eager::Storage",
            "thread_local! {",
        )],
    ),
    // the end of a wait is none
    holds("crate::notify", Area::Waiting),
    holds("crate::notify_all", Area::Waiting),
    holds("crate::unpark", Area::Waiting),
    holds("crate::unlock_shared", Area::Waiting),
    // ordinary operations, one contract each
    holds("crate::everyday::integers", Area::Waiting),
    holds("crate::everyday::floats", Area::Waiting),
    holds("crate::everyday::waves", Area::Waiting),
    holds("crate::everyday::slice_index", Area::Waiting),
    holds("crate::everyday::slice_sum", Area::Waiting),
    holds("crate::everyday::slice_chunks", Area::Waiting),
    holds("crate::everyday::slice_copy", Area::Waiting),
    holds("crate::everyday::slice_fill", Area::Waiting),
    holds("crate::everyday::slice_sort_unstable", Area::Waiting),
    holds("crate::everyday::slice_sort", Area::Waiting),
    holds("crate::everyday::slice_search", Area::Waiting),
    holds("crate::everyday::text_parse", Area::Waiting),
    holds("crate::everyday::text_format", Area::Waiting),
    holds("crate::everyday::text_push", Area::Waiting),
    holds("crate::everyday::vec_create", Area::Waiting),
    holds("crate::everyday::vec_push", Area::Waiting),
    holds("crate::everyday::vec_extend", Area::Waiting),
    holds("crate::everyday::vec_resize", Area::Waiting),
    holds("crate::everyday::vec_reserve", Area::Waiting),
    holds("crate::everyday::vec_shrink", Area::Waiting),
    holds("crate::everyday::vec_remove", Area::Waiting),
    holds("crate::everyday::vec_clone", Area::Waiting),
    holds("crate::everyday::vec_collect", Area::Waiting),
    holds("crate::everyday::vec_drop", Area::Waiting),
    holds("crate::everyday::deque", Area::Waiting),
    holds("crate::everyday::boxed", Area::Waiting),
    holds("crate::everyday::rc", Area::Waiting),
    holds("crate::everyday::arc", Area::Waiting),
    holds("crate::everyday::table_get", Area::Waiting),
    holds("crate::everyday::table_insert", Area::Waiting),
    holds("crate::everyday::tree", Area::Waiting),
    holds("crate::everyday::scratch", Area::Waiting),
    holds("crate::everyday::scratch_scope", Area::Waiting),
    holds("crate::everyday::steps", Area::Waiting),
    holds("crate::everyday::cells", Area::Waiting),
    holds("crate::everyday::atomic_load_store", Area::Waiting),
    holds("crate::everyday::atomic_exchange", Area::Waiting),
    holds("crate::everyday::atomic_update", Area::Waiting),
    holds("crate::everyday::try_lock_write", Area::Waiting),
    holds("crate::everyday::try_read", Area::Waiting),
    holds("crate::everyday::try_write", Area::Waiting),
    holds("crate::everyday::owned_lock", Area::Waiting),
    holds("crate::everyday::once_get", Area::Waiting),
    holds("crate::everyday::thread_local_cell", Area::Waiting),
    holds("crate::everyday::clock", Area::Waiting),
    holds("crate::everyday::catch", Area::Waiting),
];
