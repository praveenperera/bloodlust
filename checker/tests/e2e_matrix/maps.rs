//! Each operation runs with both hashers, with and without the required permission

use super::{Area, Finding, Root, breaks, clock, finding, holds, storage};

const MAPS: &str = "static-matrix/maps/src/lib.rs";
const OTHER: &str = "static-matrix/hashbrown/src/lib.rs";

const fn heap(line: &'static str) -> Finding {
    finding(
        "BL102",
        "allocation",
        &["hashbrown::raw::RawTable"],
        "alloc::alloc::Global::alloc_impl",
        (MAPS, line),
    )
}

const fn seed(line: &'static str) -> Finding {
    finding(
        "BL101",
        "fs",
        &["RandomState"],
        "std::sys::random::linux::hashmap_random_keys",
        (MAPS, line),
    )
}

const REHASH: Finding = clock(
    &[
        "grow::<matrix_maps::Timed>",
        "rehash_in_place",
        "Drop>::drop",
    ],
    MAPS,
    "Instant::now()",
);

macro_rules! controls {
    ($(($operation:literal, $request:literal, $builder:literal)),* $(,)?) => {
        &[
            $(
                storage(holds(concat!("crate::", $operation, "::fixed"), Area::Maps), true),
                storage(breaks(concat!("crate::", $operation, "::heap"), Area::Maps, &[heap($request)]), true),
                storage(breaks(concat!("crate::", $operation, "::seed"), Area::Maps, &[seed($builder)]), true),
                storage(holds(concat!("crate::", $operation, "::declared"), Area::Maps), true),
            )*
            storage(breaks("crate::new_map", Area::Maps, &[seed("HashMap::new()")]), false),
            storage(breaks("crate::try_map", Area::Maps, &[heap("map.try_reserve")]), false),
            storage(breaks("crate::try_set", Area::Maps, &[heap("set.try_reserve")]), false),
            holds("crate::plain", Area::Maps),
            breaks("crate::timed", Area::Maps, &[REHASH]),
            breaks("crate::both", Area::Maps, &[REHASH]),
            breaks("crate::replace", Area::Maps, &[clock(&["insert", "Drop>::drop"], MAPS, "Instant::now()")]),
            breaks("crate::hash", Area::Maps, &[clock(&["reserve", "rehash_in_place", "Hash>::hash"], MAPS, "Instant::now()")]),
            breaks("crate::lookalike", Area::Maps, &[
                clock(&["hashbrown::raw::Fallibility::capacity_overflow"], OTHER, "Instant::now()"),
                finding("BL102", "allocation", &["hashbrown::raw::Fallibility::alloc_err"], "alloc::boxed::Box::new", (OTHER, "Box::new(1u8)")),
            ]),
        ]
    };
}

pub(super) const ROOTS: &[Root] = controls!(
    ("map_insert", "map.insert(", "S::default()"),
    ("set_insert", "set.insert(", "S::default()"),
    ("map_entry", "map.entry(", "S::default()"),
    ("map_reserve", "map.reserve(", "S::default()"),
    ("set_reserve", "set.reserve(", "S::default()"),
    ("map_extend", "map.extend(", "S::default()"),
    ("set_extend", "set.extend(", "S::default()"),
    ("map_collect", "collect()", "collect()"),
    ("set_collect", "collect()", "collect()"),
    (
        "map_capacity",
        "with_capacity_and_hasher",
        "with_capacity(3)"
    ),
    (
        "set_capacity",
        "with_capacity_and_hasher",
        "with_capacity(3)"
    ),
);
