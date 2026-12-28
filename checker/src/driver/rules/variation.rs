//! Reviews of the compiler operations for the sources of variation

use bloodlust_checker::graph::Variation;
use rustc_middle::ty::{self, GenericArgs, TyCtxt};

/// Lanes of the vectors that a vector operation works on
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lanes {
    Integers,
    /// At least one vector holds floating point numbers, and none holds pointers
    Floats,
    /// At least one vector holds something else, or is not known here
    Other,
}

/// Returns the review of one intrinsic of the inventory
///
/// Rust leaves the bits of a NaN open that arithmetic returns, so every operation that can return
/// a new one is a source, even though most calls have no NaN
pub(super) fn intrinsic<'tcx>(tcx: TyCtxt<'tcx>, name: &str, args: GenericArgs<'tcx>) -> Variation {
    if name.starts_with("simd_") {
        return vector(name, lanes(tcx, args));
    }
    if name.starts_with("atomic_") || name.contains("volatile") {
        return Variation::Possible;
    }
    match name {
        // the result depends on the address of the pointer
        "ptr_mask" | "ptr_guaranteed_cmp" => Variation::Possible,
        "ceil" | "cos" | "exp" | "exp2" | "fadd_algebraic" | "fadd_fast" | "fdiv_algebraic"
        | "fdiv_fast" | "floor" | "fma" | "fmul_algebraic" | "fmul_fast" | "fmuladd"
        | "frem_algebraic" | "frem_fast" | "fsub_algebraic" | "fsub_fast" | "log" | "log10"
        | "log2" | "powf" | "powi" | "round" | "round_ties_even" | "sin" | "sqrt" | "trunc" => {
            Variation::Possible
        }
        name if name.starts_with("maximum") || name.starts_with("minimum") => Variation::Possible,
        // the sign of these moves without a look at the number
        "copysignf128" | "copysignf16" | "copysignf32" | "copysignf64" | "fabs" => Variation::Never,
        // a NaN is undefined behavior here
        "float_to_int_unchecked" => Variation::Never,
        "add_with_overflow"
        | "bitreverse"
        | "bswap"
        | "carrying_mul_add"
        | "carryless_mul"
        | "ctlz"
        | "ctlz_nonzero"
        | "ctpop"
        | "cttz"
        | "cttz_nonzero"
        | "disjoint_bitor"
        | "exact_div"
        | "integer_max"
        | "integer_min"
        | "mul_with_overflow"
        | "rotate_left"
        | "rotate_right"
        | "saturating_add"
        | "saturating_sub"
        | "sub_with_overflow"
        | "three_way_compare"
        | "unchecked_add"
        | "unchecked_div"
        | "unchecked_funnel_shl"
        | "unchecked_funnel_shr"
        | "unchecked_mul"
        | "unchecked_rem"
        | "unchecked_shl"
        | "unchecked_shr"
        | "unchecked_sub"
        | "wrapping_add"
        | "wrapping_mul"
        | "wrapping_sub" => Variation::Never,
        // the call boundary checks for a hidden argument from outside the contract
        "caller_location" => Variation::Never,
        // facts of the build and of a type
        "align_of" | "align_of_val" | "field_offset" | "needs_drop" | "offset_of"
        | "overflow_checks" | "size_of" | "size_of_val" | "type_id" | "type_id_eq"
        | "type_name" | "ub_checks" | "variant_count" | "vtable_align" | "vtable_size" => {
            Variation::Never
        }
        // checks that panic on a type, hints, and the end of a path
        "assert_inhabited"
        | "assert_mem_uninitialized_valid"
        | "assert_zero_valid"
        | "assume"
        | "black_box"
        | "cold_path"
        | "likely"
        | "prefetch_read_data"
        | "prefetch_read_instruction"
        | "prefetch_write_data"
        | "prefetch_write_instruction"
        | "select_unpredictable"
        | "unlikely"
        | "unreachable" => Variation::Never,
        // values and storage that move under their own type, and positions inside one object. The
        // visitor judges a cast to another type where it is written
        "aggregate_raw_ptr"
        | "copy"
        | "copy_nonoverlapping"
        | "discriminant_value"
        | "forget"
        | "nontemporal_store"
        | "offset"
        | "ptr_metadata"
        | "ptr_offset_from"
        | "ptr_offset_from_unsigned"
        | "read_via_copy"
        | "slice_get_unchecked"
        | "typed_swap_nonoverlapping"
        | "write_bytes"
        | "write_via_move" => Variation::Never,
        // `arith_offset` can move a pointer to the address zero, which a check for null shows.
        // `compare_bytes` promises only the sign of its result, `is_val_statically_known` can
        // answer differently in two copies of one function, and `raw_eq` and the transmutes
        // compare or show the bytes of any type
        _ => Variation::Unreviewed,
    }
}

fn vector(name: &str, lanes: Lanes) -> Variation {
    match (name, lanes) {
        ("simd_expose_provenance", _) => Variation::Possible,
        (_, Lanes::Other) => Variation::Unreviewed,
        // lanes that move or compare, without a new number
        (
            "simd_bitmask"
            | "simd_eq"
            | "simd_extract"
            | "simd_extract_dyn"
            | "simd_fabs"
            | "simd_ge"
            | "simd_gt"
            | "simd_insert"
            | "simd_insert_dyn"
            | "simd_le"
            | "simd_lt"
            | "simd_ne"
            | "simd_neg"
            | "simd_select"
            | "simd_select_bitmask"
            | "simd_shuffle"
            | "simd_splat",
            Lanes::Integers | Lanes::Floats,
        ) => Variation::Never,
        (
            "simd_add"
            | "simd_and"
            | "simd_as"
            | "simd_bitreverse"
            | "simd_bswap"
            | "simd_carryless_mul"
            | "simd_cast"
            | "simd_ctlz"
            | "simd_ctpop"
            | "simd_cttz"
            | "simd_div"
            | "simd_funnel_shl"
            | "simd_funnel_shr"
            | "simd_mul"
            | "simd_or"
            | "simd_reduce_add_ordered"
            | "simd_reduce_add_unordered"
            | "simd_reduce_all"
            | "simd_reduce_and"
            | "simd_reduce_any"
            | "simd_reduce_max"
            | "simd_reduce_min"
            | "simd_reduce_mul_ordered"
            | "simd_reduce_mul_unordered"
            | "simd_reduce_or"
            | "simd_reduce_xor"
            | "simd_rem"
            | "simd_saturating_add"
            | "simd_saturating_sub"
            | "simd_shl"
            | "simd_shr"
            | "simd_sub"
            | "simd_xor",
            Lanes::Integers,
        ) => Variation::Never,
        // loads and stores through vectors of pointers, and whatever a later compiler adds
        (_, Lanes::Integers) => Variation::Unreviewed,
        (_, Lanes::Floats) => Variation::Possible,
    }
}

fn lanes<'tcx>(tcx: TyCtxt<'tcx>, args: GenericArgs<'tcx>) -> Lanes {
    let mut found = Lanes::Integers;
    for ty in args.types() {
        let lane = match ty.kind() {
            ty::Adt(adt, _) if adt.repr().simd() => ty.simd_size_and_type(tcx).1,
            _ => ty,
        };
        match lane.kind() {
            ty::Int(_) | ty::Uint(_) | ty::Bool => {}
            ty::Float(_) => found = Lanes::Floats,
            // the constant table of lane numbers
            ty::Adt(..) | ty::Array(..) if is_index_table(tcx, lane) => {}
            _ => return Lanes::Other,
        }
    }
    found
}

/// Returns whether a type only holds the lane numbers of a shuffle
fn is_index_table<'tcx>(tcx: TyCtxt<'tcx>, ty: ty::Ty<'tcx>) -> bool {
    match *ty.kind() {
        ty::Array(item, _) => item.is_integral(),
        ty::Adt(adt, args) if adt.is_struct() => {
            let mut fields = adt.all_fields();
            let (Some(field), None) = (fields.next(), fields.next()) else {
                return false;
            };
            is_index_table(tcx, field.ty(tcx, args).skip_norm_wip())
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{Lanes, Variation, vector};

    #[test]
    fn a_vector_operation_is_judged_by_its_lanes() {
        assert_eq!(vector("simd_add", Lanes::Integers), Variation::Never);
        assert_eq!(vector("simd_add", Lanes::Floats), Variation::Possible);
        assert_eq!(vector("simd_eq", Lanes::Floats), Variation::Never);
        assert_eq!(vector("simd_eq", Lanes::Other), Variation::Unreviewed);
        assert_eq!(
            vector("simd_gather", Lanes::Integers),
            Variation::Unreviewed
        );
        let expose = vector("simd_expose_provenance", Lanes::Other);
        assert_eq!(expose, Variation::Possible);
    }
}
