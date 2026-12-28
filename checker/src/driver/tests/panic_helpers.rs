//! Functions of `core` that end the search for a call back into a checked entry

use rustc_span::def_id::{DefId, DefIndex};

use super::{Source, Workspace};
use crate::driver::input::is_core_panic_helper;

// read each new one in the source of `core`: it must not run code from its arguments before a
// panic starts. Most start one. `unreachable`, `abort` and functions with a `!` argument run
// no further code. `do_panic` stands for the two functions that `const_panic!` selects from
const REVIEWED: &[&str] = &[
    "<! as std::ops::Not>::not",
    "core::f128::<impl f128>::clamp::do_panic",
    "core::f16::<impl f16>::clamp::do_panic",
    "core::f32::<impl f32>::clamp::do_panic",
    "core::f64::<impl f64>::clamp::do_panic",
    "core::num::from_ascii_bytes_radix_panic",
    "core::num::from_ascii_bytes_radix_panic::do_panic",
    "core::num::imp::int_log10::panic_for_nonpositive_argument",
    "core::num::imp::int_sqrt::panic_for_negative_argument",
    "core::num::imp::overflow_panic::add",
    "core::num::imp::overflow_panic::cast_integer",
    "core::num::imp::overflow_panic::mul",
    "core::num::imp::overflow_panic::neg",
    "core::num::imp::overflow_panic::pow",
    "core::num::imp::overflow_panic::rem",
    "core::num::imp::overflow_panic::shl",
    "core::num::imp::overflow_panic::shr",
    "core::num::imp::overflow_panic::sub",
    "core::panicking::assert_failed_inner",
    "core::panicking::const_panic_fmt",
    "core::panicking::panic",
    "core::panicking::panic_bounds_check",
    "core::panicking::panic_cannot_unwind",
    "core::panicking::panic_const::panic_const_add_overflow",
    "core::panicking::panic_const::panic_const_async_fn_resumed",
    "core::panicking::panic_const::panic_const_async_fn_resumed_drop",
    "core::panicking::panic_const::panic_const_async_fn_resumed_panic",
    "core::panicking::panic_const::panic_const_async_gen_fn_resumed",
    "core::panicking::panic_const::panic_const_async_gen_fn_resumed_drop",
    "core::panicking::panic_const::panic_const_async_gen_fn_resumed_panic",
    "core::panicking::panic_const::panic_const_coroutine_resumed",
    "core::panicking::panic_const::panic_const_coroutine_resumed_drop",
    "core::panicking::panic_const::panic_const_coroutine_resumed_panic",
    "core::panicking::panic_const::panic_const_div_by_zero",
    "core::panicking::panic_const::panic_const_div_overflow",
    "core::panicking::panic_const::panic_const_gen_fn_none",
    "core::panicking::panic_const::panic_const_gen_fn_none_drop",
    "core::panicking::panic_const::panic_const_gen_fn_none_panic",
    "core::panicking::panic_const::panic_const_mul_overflow",
    "core::panicking::panic_const::panic_const_neg_overflow",
    "core::panicking::panic_const::panic_const_rem_by_zero",
    "core::panicking::panic_const::panic_const_rem_overflow",
    "core::panicking::panic_const::panic_const_shl_overflow",
    "core::panicking::panic_const::panic_const_shr_overflow",
    "core::panicking::panic_const::panic_const_sub_overflow",
    "core::panicking::panic_default_msg",
    "core::panicking::panic_in_cleanup",
    "core::panicking::panic_invalid_enum_construction",
    "core::panicking::panic_misaligned_pointer_dereference",
    "core::panicking::panic_nounwind",
    "core::panicking::panic_nounwind_fmt",
    "core::panicking::panic_nounwind_fmt::compiletime",
    "core::panicking::panic_nounwind_fmt::runtime",
    "core::panicking::panic_nounwind_nobacktrace",
    "core::panicking::panic_null_pointer_dereference",
    "core::panicking::panic_null_reference_constructed",
    "core::panicking::panic_str_2015",
    "core::panicking::todo_default_msg",
    "core::panicking::unimplemented_default_msg",
    "core::panicking::unreachable_default_msg",
    "core::random::empty_range",
    "core::slice::copy_from_slice_impl::len_mismatch_fail",
    "core::slice::copy_from_slice_impl::len_mismatch_fail::do_panic",
    "core::slice::index::RangeError::report",
    "core::slice::index::slice_index_fail",
    "core::slice::index::slice_index_fail::do_panic",
    "core::slice::sort::shared::smallsort::panic_on_ord_violation",
    "core::str::slice_error_fail",
    "core::str::slice_error_fail_ct",
    "core::str::slice_error_fail_rt",
    "core::wtf8::slice_error_fail",
    "std::cell::lazy::panic_poisoned",
    "std::cell::panic_already_borrowed",
    "std::cell::panic_already_borrowed::do_panic",
    "std::cell::panic_already_mutably_borrowed",
    "std::cell::panic_already_mutably_borrowed::do_panic",
    "std::char::encode_utf16_raw::do_panic",
    "std::char::encode_utf8_raw::do_panic",
    "std::clone::impls::<impl std::clone::Clone for !>::clone",
    "std::cmp::impls::<impl std::cmp::Ord for char>::clamp::do_panic",
    "std::cmp::impls::<impl std::cmp::Ord for i128>::clamp::do_panic",
    "std::cmp::impls::<impl std::cmp::Ord for i16>::clamp::do_panic",
    "std::cmp::impls::<impl std::cmp::Ord for i32>::clamp::do_panic",
    "std::cmp::impls::<impl std::cmp::Ord for i64>::clamp::do_panic",
    "std::cmp::impls::<impl std::cmp::Ord for i8>::clamp::do_panic",
    "std::cmp::impls::<impl std::cmp::Ord for isize>::clamp::do_panic",
    "std::cmp::impls::<impl std::cmp::Ord for u128>::clamp::do_panic",
    "std::cmp::impls::<impl std::cmp::Ord for u16>::clamp::do_panic",
    "std::cmp::impls::<impl std::cmp::Ord for u32>::clamp::do_panic",
    "std::cmp::impls::<impl std::cmp::Ord for u64>::clamp::do_panic",
    "std::cmp::impls::<impl std::cmp::Ord for u8>::clamp::do_panic",
    "std::cmp::impls::<impl std::cmp::Ord for usize>::clamp::do_panic",
    "std::hint::unreachable_unchecked",
    "std::intrinsics::abort_immediate",
    "std::intrinsics::unreachable",
    "std::mem::conjure_zst::do_panic",
    "std::option::expect_failed",
    "std::option::unwrap_failed",
    "std::process::crash",
    "std::result::unwrap_failed::unwrap_failed_inner",
    "std::rt::panic_fmt",
];

#[test]
fn diverging_functions_of_core_are_reviewed() {
    let source = Source {
        name: "sample",
        package: "sample",
        text: "",
        dependencies: &[],
        is_inlined: false,
    };
    Workspace::new().compile(&source, |tcx| {
        let mut found: Vec<_> = tcx
            .crates(())
            .iter()
            .flat_map(|&krate| {
                (0..tcx.num_extern_def_ids(krate)).map(move |index| DefId {
                    krate,
                    index: DefIndex::from_usize(index),
                })
            })
            .filter(|&id| is_core_panic_helper(tcx, id))
            .map(|id| {
                let name = tcx.def_path_str(id);
                match name.split_once("::do_panic") {
                    Some((owner, "" | "::compiletime" | "::runtime")) => {
                        format!("{owner}::do_panic")
                    }
                    _ => name,
                }
            })
            .collect();
        found.sort();
        found.dedup();
        assert_eq!(found, REVIEWED);
    });
}
