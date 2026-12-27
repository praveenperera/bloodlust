//! Groups of operations with the same boundary on the pinned Linux target

use super::{
    Coverage::Complete,
    Rule,
    inventory::{NONE, rule},
};

// expand to exact paths so the binding test checks each spelling against the sysroot
macro_rules! families {
    ($($id:literal, $services:expr, $allocate:literal, $coverage:expr => {
        $($owner:literal: $($name:ident),+;)+
    })+) => {
        &[$($($(rule(concat!($owner, "::", stringify!($name)), $id, $services, $allocate, $coverage),)+)+)+]
    }
}

pub(super) const SERVICES: &[Rule] = families! {
    "support::once", NONE, false, super::Coverage::InvokeOnce(super::Callback::Once) => {
        "std::sync::once::Once": call_once, call_once_force;
    }
    "support::lock", NONE, false, Complete => {
        "std::sync::once::Once": wait, wait_force;
        "std::sys::sync::once::futex::Once": wait;
    }
    "support::catch-unwind", NONE, false, super::Coverage::InvokeOnce(super::Callback::Catch) => {
        "std::panic": catch_unwind;
    }
    "support::lazy", NONE, false, super::Coverage::LazyFunction => {
        "std::sync::lazy_lock::LazyLock": force;
        "<std::sync::lazy_lock::LazyLock as core::ops::deref::Deref>": deref;
    }
    "tls::local-key", NONE, false, super::Coverage::PartialThreadLocal => {
        "std::thread::local::LocalKey": with, try_with, initialize_with, set, get, take, replace, update, with_borrow, with_borrow_mut;
    }
    "tls::register", NONE, false, super::Coverage::InvokeOnce(super::Callback::Local) => {
        "std::sys::thread_local::native::lazy::Storage": get_or_init_slow;
    }
    "tls::register", NONE, true, Complete => {
        "std::sys::thread_local::destructors::linux_like": register;
    }
    "support::panic-machinery", NONE, false, Complete => {
        "std::thread::local": panic_access_error;
        "std::sync::lazy_lock": panic_poisoned;
    }
};
