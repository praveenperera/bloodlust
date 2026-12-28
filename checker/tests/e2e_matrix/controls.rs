//! Contracts of the fixtures with the exact judgment that each must get

#[path = "maps.rs"]
mod maps;
#[path = "variation.rs"]
mod variation;
#[path = "waiting.rs"]
mod waiting;

use std::{collections::BTreeSet, fs, path};

use serde_json::{Value, json};

use crate::{
    Control,
    harness::{
        Checked, Consumer, Profile, Selection,
        Target::{self, Bin, Lib},
        check_fixture, fixtures,
    },
};

/// Part of the acceptance plan that a control belongs to
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Area {
    /// The consumer exercises and the small demos
    Downstream,
    /// Neighbors of broken contracts that hold
    Positive,
    /// One operation of every service, and a second form where the plan asks for it
    ServiceFamily,
    /// Ways to reach an operation through a call
    CallForm,
    /// Contracts on methods and on functions checked without concrete types
    Generic,
    /// Ways to reach an operation through a destructor
    Destructor,
    /// Cycles
    Recursion,
    /// Contracts that call other contracts
    Composition,
    /// Names that imitate something else, and callbacks inside known operations
    Deception,
    /// Forms that cannot be judged completely
    Incomplete,
    /// Vectors and boxes on fixed storage, and allocators that only look like it
    Allocator,
    /// A program that keeps its working data in `Scratch`, and the mistakes that undo it
    Scratch,
    /// Sequences of builds and runs
    Integration,
    /// A library with only some of its features
    Features,
    /// Call shims, attributes and library operations stabilized in Rust 1.101
    Rust101,
    /// Construction, allocation failure and user callbacks in hash tables
    Maps,
    /// Values that must be finished, lost and kept in every way
    Duties,
    /// Operations with a listed source of variation, their neighbors without, and those that nobody
    /// reviewed
    Variation,
    /// Operations that can wait, their neighbors that cannot, and those that nobody reviewed
    Waiting,
    /// Stack limits in finished executables
    Stack,
}

/// One check and the judgment of every contract in its target
pub struct Case {
    pub selection: Selection,
    roots: &'static [Root],
}

/// Contract with everything that must be wrong with it, which is nothing for a positive control
pub struct Root {
    path: &'static str,
    area: Area,
    findings: &'static [Finding],
    /// What the result says about running out of storage, where a control states it
    shortage: Option<Shortage>,
    caller: Option<&'static [Operation]>,
    runs: Option<Runs>,
}

/// Each invocation makes one logical copy and one heap request
#[derive(Clone, Copy)]
enum Runs {
    Caller,
    Never,
    Once,
    Twice,
}

const fn runs(root: Root, runs: Runs) -> Root {
    Root {
        runs: Some(runs),
        ..root
    }
}

enum Operation {
    Call(&'static str),
    Drop(&'static str),
}

const fn generic(root: Root, operations: &'static [Operation]) -> Root {
    Root {
        caller: Some(operations),
        ..root
    }
}

/// Whether a contract can abort when its storage runs out
enum Shortage {
    Handled,
    Aborts,
    /// Aborts, with the shortest path to the call that does
    AbortsAt(Path),
}

/// Problem that must be reported, with its shortest path
pub struct Finding {
    code: &'static str,
    /// Service, unknown reason, `allocation`, `waiting` or `variation`
    subject: &'static str,
    path: Path,
}

/// Shortest path to an operation
pub struct Path {
    /// Parts of the called functions, in calling order
    via: &'static [&'static str],
    /// Start of the operation at the end of the path
    operation: &'static str,
    /// File below `fixtures/` and text on the last line of the path that is in the fixtures
    source: Option<(&'static str, &'static str)>,
}

const fn case(
    package: &'static str,
    target: Target,
    features: &'static str,
    expect: &'static str,
    roots: &'static [Root],
) -> Case {
    Case {
        selection: Selection {
            package,
            target,
            features,
            expect,
        },
        roots,
    }
}

const fn holds(path: &'static str, area: Area) -> Root {
    Root {
        path,
        area,
        findings: &[],
        runs: None,
        caller: None,
        shortage: None,
    }
}

const fn breaks(path: &'static str, area: Area, findings: &'static [Finding]) -> Root {
    Root {
        path,
        area,
        findings,
        runs: None,
        caller: None,
        shortage: None,
    }
}

/// States whether a contract can abort when its storage runs out
const fn storage(root: Root, can_abort: bool) -> Root {
    let shortage = if can_abort {
        Shortage::Aborts
    } else {
        Shortage::Handled
    };
    Root {
        shortage: Some(shortage),
        ..root
    }
}

/// States which call of a contract is the first to abort when its storage runs out
const fn aborts_at(
    root: Root,
    via: &'static [&'static str],
    source: (&'static str, &'static str),
) -> Root {
    Root {
        shortage: Some(Shortage::AbortsAt(Path {
            via,
            operation: "alloc::raw_vec::handle_error",
            source: Some(source),
        })),
        ..root
    }
}

const fn finding(
    code: &'static str,
    subject: &'static str,
    via: &'static [&'static str],
    operation: &'static str,
    source: (&'static str, &'static str),
) -> Finding {
    Finding {
        code,
        subject,
        path: Path {
            via,
            operation,
            source: Some(source),
        },
    }
}

const NOW: &str = "std::time::Instant::now";
const PALETTE: &str = "palette/src/lib.rs";
const EFFECTS: &str = "static-matrix/effects/src/lib.rs";
const SUPPORT: &str = "static-matrix/support/src/lib.rs";
const LOOKALIKE: &str = "fixed-storage/src/main.rs";
const CACHE_KEY: &str = "cache-key/src/main.rs";
const INCOMPLETE: &str = "static-matrix/incomplete/src/lib.rs";
const CLOCK: &str = "clock-control/src/lib.rs";
const DISPATCH: &str = "clock-control/src/dispatch.rs";
const TICK: &[Operation] = &[Operation::Call("<C as Clock>::tick")];
const FOR_EACH: &[Operation] = &[
    Operation::Call("<I as std::iter::Iterator>::for_each"),
    Operation::Drop("I"),
];
const DROP_TIMER: &[&str] = &[
    "dispatch::discard",
    "drop of clock_control::dispatch::Timer",
    "Drop>::drop",
];
const SELECTION: &str = "feature-selection/src/lib.rs";

/// Clock read in the fixtures at the line with `text`
const fn clock(via: &'static [&'static str], file: &'static str, text: &'static str) -> Finding {
    finding("BL101", "clock", via, NOW, (file, text))
}

const THROUGH_BOTH: &[&str] = &["scene::paint", "palette::shade"];
const THROUGH_DRAW: &[&str] = &["frame_renderer::draw", "scene::paint", "palette::shade"];

const fn hidden_fs(via: &'static [&'static str]) -> [Finding; 3] {
    let source = (PALETTE, "std::fs::read(\"palette.bin\")");
    [
        finding("BL101", "fs", via, "std::fs::read", source),
        finding("BL102", "allocation", via, "std::fs::read", source),
        // the discarded error can hold a boxed `dyn Error` with any destructor
        finding(
            "BL201",
            "dynamic-dispatch",
            via,
            "<core::io::error::CustomOwner as core::ops::drop::Drop>::drop",
            source,
        ),
    ]
}

const fn hidden_clock(via: &'static [&'static str]) -> [Finding; 1] {
    [finding(
        "BL101",
        "clock",
        via,
        "std::time::SystemTime::now",
        (PALETTE, "std::time::SystemTime::now()"),
    )]
}

const fn hidden_allocation(via: &'static [&'static str]) -> [Finding; 1] {
    [finding(
        "BL102",
        "allocation",
        via,
        "alloc::raw_vec::RawVecInner::try_allocate_in",
        (PALETTE, "vec![sample; 64]"),
    )]
}

const DRAW_FS: &[Finding] = &hidden_fs(THROUGH_BOTH);
const DRAW_AT_FS: &[Finding] = &hidden_fs(THROUGH_DRAW);
const DRAW_CLOCK: &[Finding] = &hidden_clock(THROUGH_BOTH);
const DRAW_AT_CLOCK: &[Finding] = &hidden_clock(THROUGH_DRAW);
const DRAW_ALLOCATION: &[Finding] = &hidden_allocation(THROUGH_BOTH);
const DRAW_AT_ALLOCATION: &[Finding] = &hidden_allocation(THROUGH_DRAW);

/// Unchanged renderer, which must pass without any unknown operation
pub const RENDERER: Case = case(
    "frame-renderer",
    Bin,
    "",
    "frame-renderer/expect.json",
    &[
        holds("crate::load_texture", Area::Downstream),
        holds("crate::draw", Area::Downstream),
        holds("crate::draw_at", Area::Downstream),
    ],
);

/// Renderer after an edit of its palette, which no feature or expectation file announces
pub const RENDERER_WITH_CLOCK: Case = case(
    "frame-renderer",
    Bin,
    "",
    "frame-renderer/expect.json",
    &[
        holds("crate::load_texture", Area::Integration),
        breaks(
            "crate::draw",
            Area::Integration,
            &[clock(THROUGH_BOTH, PALETTE, "Instant::now()")],
        ),
        breaks(
            "crate::draw_at",
            Area::Integration,
            &[clock(THROUGH_DRAW, PALETTE, "Instant::now()")],
        ),
    ],
);

/// Public example after an edit of its helper
pub const DEMO_WITH_CLOCK: Case = case(
    "frame-demo",
    Bin,
    "",
    "frame-demo/expect.json",
    &[
        breaks(
            "crate::draw",
            Area::Integration,
            &[clock(
                &["frame_demo::shade"],
                "frame-demo/src/main.rs",
                "Instant::now()",
            )],
        ),
        holds("crate::host_time", Area::Integration),
        holds("crate::copy_frame", Area::Integration),
    ],
);

/// Contracts that need nothing but the attribute
const SELECTED_CONTRACT: [Root; 5] = [
    holds("crate::doubled", Area::Features),
    holds("crate::fill_static", Area::Features),
    breaks(
        "crate::copy_static",
        Area::Features,
        &[finding(
            "BL102",
            "allocation",
            &[],
            "alloc::slice::[]::to_vec",
            (SELECTION, "input.to_vec()"),
        )],
    ),
    breaks(
        "crate::indirect",
        Area::Features,
        &[finding(
            "BL201",
            "function-pointer",
            &[],
            "call through fn(u32) -> u32",
            (SELECTION, "shade(value)"),
        )],
    ),
    breaks(
        "crate::stamped",
        Area::Features,
        &[clock(
            &["feature_selection::jitter"],
            SELECTION,
            "Instant::now()",
        )],
    ),
];

/// Two guarded functions and a checker-only caller
const SELECTED_BUDGET: [Root; 8] = {
    let [doubled, fill_static, copy_static, indirect, stamped] = SELECTED_CONTRACT;
    [
        doubled,
        fill_static,
        copy_static,
        indirect,
        stamped,
        holds("crate::outer", Area::Features),
        holds("crate::filled", Area::Features),
        breaks(
            "crate::copied",
            Area::Features,
            &[finding(
                "BL102",
                "allocation",
                &[],
                "alloc::slice::[]::to_vec",
                (SELECTION, "pixels.to_vec()"),
            )],
        ),
    ]
};

const SELECTED_EVERYTHING: &[Root] = {
    let [
        doubled,
        fill_static,
        copy_static,
        indirect,
        stamped,
        outer,
        filled,
        copied,
    ] = SELECTED_BUDGET;
    &[
        doubled,
        fill_static,
        copy_static,
        indirect,
        stamped,
        outer,
        filled,
        copied,
        storage(holds("crate::buffered", Area::Features), true),
    ]
};

/// Limit on a library that has no guard for it, which no expectation file announces
pub const UNGUARDED: Selection = Selection {
    package: "feature-selection",
    target: Lib,
    features: "unguarded",
    expect: "feature-selection/expect.json",
};

/// Clean build and one intentional violation with the third-party dependency graph
pub const DEPENDENCY_MIX: Case = case(
    "dependency-mix",
    Lib,
    "",
    "dependency-mix/expect.json",
    &[
        holds("crate::check_size", Area::Downstream),
        breaks(
            "crate::received_at",
            Area::Downstream,
            &[clock(&[], "dependency-mix/src/lib.rs", "Instant::now()")],
        ),
    ],
);

const RUST_101: &str = "static-matrix/rust-101/src/lib.rs";
const RUST_101_ROOTS: &[Root] = &[
    holds("crate::pass_direct", Area::Rust101),
    holds("crate::pass_generic", Area::Rust101),
    holds("crate::pass_iterator", Area::Rust101),
    holds("crate::pass_declared", Area::Rust101),
    breaks(
        "crate::bad_direct",
        Area::Rust101,
        &[clock(
            &["matrix_rust_101::clock"],
            RUST_101,
            "Instant::now()",
        )],
    ),
    breaks(
        "crate::bad_generic",
        Area::Rust101,
        &[clock(
            &["matrix_rust_101::apply", "Fn<", "matrix_rust_101::clock"],
            RUST_101,
            "Instant::now()",
        )],
    ),
    breaks(
        "crate::bad_once",
        Area::Rust101,
        &[clock(
            &[
                "matrix_rust_101::apply_once",
                "FnOnce<",
                "matrix_rust_101::clock_system",
            ],
            RUST_101,
            "Instant::now()",
        )],
    ),
    breaks(
        "crate::bad_iterator",
        Area::Rust101,
        &[finding(
            "BL102",
            "allocation",
            &["FnMut<", "matrix_rust_101::heap"],
            "alloc::boxed::Box::new",
            (RUST_101, "Box::new(x)"),
        )],
    ),
    breaks(
        "crate::bad_option",
        Area::Rust101,
        &[finding(
            "BL102",
            "allocation",
            &["FnOnce<", "matrix_rust_101::heap_unwind"],
            "alloc::boxed::Box::new",
            (RUST_101, "Box::new(x)"),
        )],
    ),
    breaks(
        "crate::unknown_pointer",
        Area::Rust101,
        &[finding(
            "BL201",
            "function-pointer",
            &["matrix_rust_101::apply"],
            "call through extern \"C\" fn",
            (RUST_101, "f(x)"),
        )],
    ),
    breaks(
        "crate::unknown_dyn",
        Area::Rust101,
        &[finding(
            "BL201",
            "dynamic-dispatch",
            &["matrix_rust_101::dynamic"],
            "dynamic call",
            (RUST_101, "f(x)"),
        )],
    ),
    breaks(
        "crate::unknown_foreign",
        Area::Rust101,
        &[finding(
            "BL201",
            "raw-ffi",
            &["FnOnce<"],
            "matrix_rust_101::abs",
            (RUST_101, "x.map(abs)"),
        )],
    ),
    holds("crate::pass_below", Area::Rust101),
    holds("crate::pass_above", Area::Rust101),
    holds("crate::pass_budget", Area::Rust101),
    breaks(
        "crate::bad_speed",
        Area::Rust101,
        &[clock(
            &["matrix_rust_101::clock_speed"],
            RUST_101,
            "Instant::now()",
        )],
    ),
    breaks(
        "crate::bad_none",
        Area::Rust101,
        &[finding(
            "BL102",
            "allocation",
            &["matrix_rust_101::heap_none"],
            "alloc::boxed::Box::new",
            (RUST_101, "Box::new(x)"),
        )],
    ),
    holds("crate::pass_into_chars", Area::Rust101),
    holds("crate::pass_try_remove", Area::Rust101),
    holds("crate::pass_split", Area::Rust101),
    breaks(
        "crate::bad_split",
        Area::Rust101,
        &[finding(
            "BL102",
            "allocation",
            &["split_once", "bad_split::{closure"],
            "alloc::boxed::Box::new",
            (RUST_101, "Box::new(1u8)"),
        )],
    ),
    holds("crate::pass_funnel", Area::Rust101),
    holds("crate::pass_pointers", Area::Rust101),
    holds("crate::pass_nonzero", Area::Rust101),
    holds("crate::pass_sync_view", Area::Rust101),
    breaks(
        "crate::bad_boxed_exact",
        Area::Rust101,
        &[finding(
            "BL102",
            "allocation",
            &["into_boxed_slice"],
            "alloc::alloc::Global::shrink_impl",
            (RUST_101, "x.into_boxed_slice()"),
        )],
    ),
    breaks(
        "crate::bad_boxed",
        Area::Rust101,
        &[finding(
            "BL102",
            "allocation",
            &["into_boxed_slice"],
            "alloc::alloc::Global::shrink_impl",
            (RUST_101, "x.into_boxed_slice()"),
        )],
    ),
    holds("crate::pass_into_iter", Area::Rust101),
    holds("crate::pass_lookup", Area::Rust101),
    breaks(
        "crate::bad_lookup",
        Area::Rust101,
        &[
            clock(&["HashMap", "PartialEq>::eq"], RUST_101, "Instant::now()"),
            finding(
                "BL102",
                "allocation",
                &["HashMap", "Hash>::hash"],
                "alloc::boxed::Box::new",
                (RUST_101, "Box::new(self.0)"),
            ),
        ],
    ),
    holds("crate::pass_dyn", Area::Rust101),
    breaks(
        "crate::bad_dyn",
        Area::Rust101,
        &[clock(
            &["matrix_rust_101::dynamic", "matrix_rust_101::clock"],
            RUST_101,
            "Instant::now()",
        )],
    ),
    breaks(
        "crate::either_dyn",
        Area::Rust101,
        &[finding(
            "BL201",
            "dynamic-dispatch",
            &["matrix_rust_101::dynamic"],
            "dynamic call",
            (RUST_101, "f(x)"),
        )],
    ),
];

/// Contracts that forbid waiting
pub const WAITING: Case = case(
    "matrix-waiting",
    Lib,
    "",
    "static-matrix/waiting/expect.json",
    waiting::ROOTS,
);

/// Contracts that forbid listed sources of variation
pub const VARIATION: Case = case(
    "matrix-variation",
    Lib,
    "",
    "static-matrix/variation/expect.json",
    variation::ROOTS,
);

/// Every check of the static matrix
pub const CASES: &[Case] = &[
    case(
        "matrix-maps",
        Lib,
        "",
        "static-matrix/maps/expect.json",
        maps::ROOTS,
    ),
    WAITING,
    VARIATION,
    case(
        "matrix-rust-101",
        Lib,
        "",
        "static-matrix/rust-101/expect.json",
        RUST_101_ROOTS,
    ),
    case(
        "frame-demo",
        Bin,
        "",
        "frame-demo/expect.json",
        &[
            holds("crate::draw", Area::Downstream),
            holds("crate::host_time", Area::Downstream),
            holds("crate::copy_frame", Area::Downstream),
        ],
    ),
    case(
        "system-demo",
        Bin,
        "",
        "system-demo/expect.json",
        &[holds("crate::copy", Area::Downstream)],
    ),
    RENDERER,
    case(
        "frame-renderer",
        Bin,
        "inject-fs",
        "frame-renderer/expect-inject-fs.json",
        &[
            holds("crate::load_texture", Area::Downstream),
            breaks("crate::draw", Area::Downstream, DRAW_FS),
            breaks("crate::draw_at", Area::Downstream, DRAW_AT_FS),
        ],
    ),
    case(
        "frame-renderer",
        Bin,
        "inject-clock",
        "frame-renderer/expect-inject-clock.json",
        &[
            holds("crate::load_texture", Area::Downstream),
            breaks("crate::draw", Area::Downstream, DRAW_CLOCK),
            breaks("crate::draw_at", Area::Downstream, DRAW_AT_CLOCK),
        ],
    ),
    case(
        "frame-renderer",
        Bin,
        "inject-alloc",
        "frame-renderer/expect-inject-alloc.json",
        &[
            holds("crate::load_texture", Area::Downstream),
            breaks("crate::draw", Area::Downstream, DRAW_ALLOCATION),
            breaks("crate::draw_at", Area::Downstream, DRAW_AT_ALLOCATION),
        ],
    ),
    case(
        "clock-control",
        Lib,
        "",
        "clock-control/expect.json",
        &[
            generic(holds("crate::sample<C>", Area::Generic), TICK),
            runs(
                generic(
                    holds("crate::limits::through<R>", Area::Generic),
                    &[Operation::Call("<R as limits::Run>::run")],
                ),
                Runs::Caller,
            ),
            runs(
                generic(holds("crate::limits::borrow<R>", Area::Generic), &[]),
                Runs::Never,
            ),
            runs(holds("crate::limits::once", Area::Generic), Runs::Once),
            runs(holds("crate::limits::twice", Area::Generic), Runs::Twice),
            generic(holds("crate::dispatch::sum<I>", Area::Generic), FOR_EACH),
            generic(
                breaks(
                    "crate::dispatch::stamp_all<I>",
                    Area::Generic,
                    &[clock(
                        &["stamp_all::<I>::{closure"],
                        DISPATCH,
                        "Instant::now()",
                    )],
                ),
                FOR_EACH,
            ),
            generic(
                holds(
                    "crate::dispatch::{impl#0 dispatch::Offset<C, N>}::tick",
                    Area::Generic,
                ),
                TICK,
            ),
            generic(
                holds(
                    "crate::dispatch::{impl#0 dispatch::Offset<C, N>}::new",
                    Area::Generic,
                ),
                &[],
            ),
            generic(
                holds(
                    "crate::dispatch::{impl#1 <dispatch::Offset<C, N> as Clock>}::tick",
                    Area::Generic,
                ),
                TICK,
            ),
            generic(
                holds("crate::dispatch::borrowed<impl#0>", Area::Generic),
                &[Operation::Call("<impl#0 as Clock>::tick")],
            ),
            generic(
                holds(
                    "crate::dispatch::nested::borrowed<C, const N>",
                    Area::Generic,
                ),
                TICK,
            ),
            generic(
                holds("crate::dispatch::invoke<F>", Area::Generic),
                &[
                    Operation::Call("<F as std::ops::FnOnce<()>>::call_once"),
                    Operation::Drop("F"),
                ],
            ),
            breaks(
                "crate::dispatch::allocating",
                Area::Generic,
                &[finding(
                    "BL102",
                    "allocation",
                    &["dispatch::invoke", "allocating::{closure"],
                    "alloc::boxed::Box::new",
                    (DISPATCH, "Box::new(7)"),
                )],
            ),
            breaks(
                "crate::dispatch::callback",
                Area::Generic,
                &[clock(
                    &["dispatch::invoke", "callback::{closure"],
                    DISPATCH,
                    "Instant::now()",
                )],
            ),
            generic(
                holds("crate::dispatch::associated<P>", Area::Generic),
                &[
                    Operation::Call("<<P as dispatch::Provider>::Source as Clock>::tick"),
                    Operation::Call("<P as dispatch::Provider>::clock"),
                ],
            ),
            generic(
                holds("crate::dispatch::implicit<P>", Area::Generic),
                &[
                    Operation::Call("<<P as dispatch::Provider>::Source as Clock>::tick"),
                    Operation::Call("<P as dispatch::Provider>::clock"),
                ],
            ),
            generic(
                holds("crate::dispatch::elapsed<M>", Area::Generic),
                &[
                    Operation::Call("<<M as dispatch::Measure>::Reading as std::ops::Sub>::sub"),
                    Operation::Call("<M as dispatch::Measure>::now"),
                ],
            ),
            generic(
                holds("crate::dispatch::read<I>", Area::Generic),
                &[
                    Operation::Call("<I as dispatch::Input>::open"),
                    Operation::Call("<impl std::io::Read as std::io::Read>::read"),
                    Operation::Drop("impl std::io::Read"),
                ],
            ),
            generic(holds("crate::dispatch::inherited<C>", Area::Generic), TICK),
            generic(
                breaks(
                    "crate::dispatch::default_method<T>",
                    Area::Generic,
                    &[clock(&["Stamp>::stamp"], DISPATCH, "Instant::now()")],
                ),
                &[],
            ),
            generic(
                holds("crate::dispatch::discard<T>", Area::Generic),
                &[Operation::Drop("T")],
            ),
            generic(
                breaks(
                    "crate::dispatch::wrapped<T>",
                    Area::Generic,
                    &[clock(DROP_TIMER, DISPATCH, "Instant::now()")],
                ),
                &[Operation::Drop("T")],
            ),
            breaks(
                "crate::dispatch::destroy",
                Area::Generic,
                &[clock(DROP_TIMER, DISPATCH, "Instant::now()")],
            ),
            generic(
                breaks(
                    "crate::dispatch::bypass<C>",
                    Area::Generic,
                    &[clock(&[], DISPATCH, "clock.tick(), Instant::now()")],
                ),
                TICK,
            ),
            generic(
                breaks(
                    "crate::dispatch::indirect<C>",
                    Area::Generic,
                    &[clock(&["dispatch::hidden"], DISPATCH, "Instant::now()")],
                ),
                TICK,
            ),
            generic(
                holds("crate::dispatch::order<T>", Area::Generic),
                &[Operation::Call("<T as std::cmp::PartialOrd>::lt")],
            ),
            holds("crate::fixed", Area::Downstream),
            holds("crate::permitted", Area::Downstream),
            breaks(
                "crate::forbidden",
                Area::Downstream,
                &[finding(
                    "BL101",
                    "clock",
                    &[
                        "clock_control::sample::<clock_control::host::HostClock>",
                        "<clock_control::host::HostClock as clock_control::Clock>::tick",
                    ],
                    "std::time::Instant::elapsed",
                    (CLOCK, "self.0.elapsed()"),
                )],
            ),
            breaks(
                "crate::ambient",
                Area::Downstream,
                &[clock(&[], CLOCK, "Instant::now()")],
            ),
        ],
    ),
    case(
        "feature-selection",
        Lib,
        "",
        "feature-selection/expect.json",
        &SELECTED_CONTRACT,
    ),
    case(
        "feature-selection",
        Lib,
        "budget",
        "feature-selection/expect-budget.json",
        &SELECTED_BUDGET,
    ),
    // more features change nothing about contracts that do not need them
    case(
        "feature-selection",
        Lib,
        "everything",
        "feature-selection/expect-everything.json",
        SELECTED_EVERYTHING,
    ),
    case(
        "bounded-transform",
        Lib,
        "",
        "bounded-transform/expect.json",
        &[
            holds("crate::copy_bytes", Area::Downstream),
            holds("crate::invert_into", Area::Downstream),
        ],
    ),
    case(
        "scratch-memory",
        Lib,
        "",
        "scratch-memory/expect.json",
        &[holds("crate::count_matches", Area::Downstream)],
    ),
    case(
        "scratch-memory",
        Bin,
        "",
        "scratch-memory/expect-heap.json",
        &[breaks(
            "crate::count_with_heap",
            Area::Downstream,
            &[finding(
                "BL102",
                "allocation",
                &[],
                "alloc::raw_vec::RawVecInner::try_allocate_in",
                ("scratch-memory/src/main.rs", "vec![0; 6]"),
            )],
        )],
    ),
    case(
        "fixed-storage",
        Lib,
        "",
        "fixed-storage/expect.json",
        FIXED_ROOTS,
    ),
    case(
        "fixed-storage",
        Bin,
        "",
        "fixed-storage/expect-controls.json",
        LOOKALIKE_ROOTS,
    ),
    case(
        "cache-key",
        Lib,
        "",
        "cache-key/expect.json",
        &[
            storage(holds("crate::cache_key", Area::Scratch), false),
            storage(holds("crate::batch_keys", Area::Scratch), false),
        ],
    ),
    case(
        "cache-key",
        Bin,
        "",
        "cache-key/expect-controls.json",
        SCRATCH_ROOTS,
    ),
    case(
        "stable-only-violation",
        Bin,
        "",
        "stable-only-violation/expect.json",
        &[breaks(
            "crate::load",
            Area::Downstream,
            &[finding(
                "BL101",
                "fs",
                &[],
                "std::fs::read",
                ("stable-only-violation/src/main.rs", "fs::read(path)"),
            )],
        )],
    ),
    case(
        "conditional-growth",
        Bin,
        "",
        "conditional-growth/expect.json",
        &[breaks(
            "crate::append",
            Area::Downstream,
            &[finding(
                "BL102",
                "allocation",
                &[],
                "alloc::vec::Vec::push",
                ("conditional-growth/src/main.rs", "output.push(*byte)"),
            )],
        )],
    ),
    case(
        "matrix-clean",
        Lib,
        "",
        "static-matrix/clean/expect.json",
        &[
            holds("crate::overridden_method", Area::Positive),
            holds("crate::invoked_closure", Area::Positive),
            holds("crate::operator_and_conversion", Area::Positive),
            holds("crate::recursion_without_sink", Area::Positive),
            holds("crate::permitted_clock", Area::Positive),
            holds("crate::closed_file", Area::Positive),
            holds("crate::harmless_names", Area::Positive),
            holds("crate::borrowed_parameter", Area::Positive),
            holds("crate::shared_dependency", Area::Positive),
            holds("crate::first_use", Area::Positive),
            holds("crate::caught_sum", Area::Positive),
            holds("crate::no_storage", Area::Positive),
            holds("crate::rotate_sum", Area::Positive),
        ],
    ),
    case(
        "matrix-effects",
        Lib,
        "",
        "static-matrix/effects/expect.json",
        EFFECT_ROOTS,
    ),
    case(
        "matrix-incomplete",
        Lib,
        "",
        "static-matrix/incomplete/expect.json",
        INCOMPLETE_ROOTS,
    ),
];

const FIXED_ROOTS: &[Root] = &[
    storage(holds("crate::grow", Area::Allocator), true),
    storage(holds("crate::rearrange", Area::Allocator), false),
    storage(holds("crate::consume", Area::Allocator), false),
    storage(holds("crate::boxed", Area::Allocator), true),
    storage(holds("crate::try_append", Area::Allocator), false),
    storage(holds("crate::through_handle", Area::Allocator), true),
    storage(holds("crate::through_reference", Area::Allocator), true),
    storage(holds("crate::named_like_the_heap", Area::Allocator), true),
];

/// Every operation is one inside of an allocator or an element, never the call on the vector
const LOOKALIKE_ROOTS: &[Root] = &[
    breaks(
        "crate::continues_on_global",
        Area::Allocator,
        &[finding(
            "BL102",
            "allocation",
            &[
                "extend_from_slice",
                "<fixed_storage::OrGlobal<'_> as core::alloc::Allocator>::allocate",
            ],
            "alloc::alloc::Global::alloc_impl",
            (LOOKALIKE, "Global.allocate(layout)"),
        )],
    ),
    breaks(
        "crate::continues_on_system",
        Area::Allocator,
        &[finding(
            "BL102",
            "allocation",
            &[
                "extend_from_slice",
                "<fixed_storage::OrSystem<'_> as core::alloc::Allocator>::allocate",
            ],
            "std::alloc::System::alloc_impl",
            (LOOKALIKE, "System.allocate(layout)"),
        )],
    ),
    breaks(
        "crate::continues_behind_a_reference",
        Area::Allocator,
        &[finding(
            "BL102",
            "allocation",
            &[
                "<&fixed_storage::OrGlobal<'_> as core::alloc::Allocator>::allocate",
                "<fixed_storage::OrGlobal<'_> as core::alloc::Allocator>::allocate",
            ],
            "alloc::alloc::Global::alloc_impl",
            (LOOKALIKE, "Global.allocate(layout)"),
        )],
    ),
    breaks(
        "crate::reads_the_clock",
        Area::Allocator,
        &[clock(
            &["<fixed_storage::Timed<'_> as core::alloc::Allocator>::allocate"],
            LOOKALIKE,
            "Instant::now()",
        )],
    ),
    breaks(
        "crate::any_allocator",
        Area::Allocator,
        &[finding(
            "BL201",
            "dynamic-dispatch",
            &["<&dyn core::alloc::Allocator as core::alloc::Allocator>::deallocate"],
            "dynamic call of <dyn core::alloc::Allocator",
            // the vector returns its storage at the end of the function
            (LOOKALIKE, "}"),
        )],
    ),
    breaks(
        "crate::foreign_code",
        Area::Allocator,
        &[finding(
            "BL201",
            "raw-ffi",
            &["<fixed_storage::Foreign as core::alloc::Allocator>::deallocate"],
            "fixed_storage::free",
            (LOOKALIKE, "free(block.as_ptr().cast())"),
        )],
    ),
    breaks(
        "crate::drops_elements",
        Area::Allocator,
        &[clock(
            &["<fixed_storage::Sample as core::ops::drop::Drop>::drop"],
            LOOKALIKE,
            "Instant::now()",
        )],
    ),
    breaks(
        "crate::renamed_heap",
        Area::Allocator,
        &[finding(
            "BL102",
            "allocation",
            &[],
            "alloc::vec::Vec::push",
            (LOOKALIKE, "values.push(13)"),
        )],
    ),
    breaks(
        "crate::stable_sort",
        Area::Allocator,
        &[finding(
            "BL102",
            "allocation",
            &["alloc::slice::<impl [u32]>::sort"],
            "alloc::vec::Vec::with_capacity",
            (LOOKALIKE, "values.sort()"),
        )],
    ),
];

/// Every operation is one inside of an element or behind a full buffer, never one of `Scratch`
const SCRATCH_ROOTS: &[Root] = &[
    breaks(
        "crate::stores_a_clock",
        Area::Scratch,
        &[clock(
            &["<cache_key::Dated<'_> as core::ops::drop::Drop>::drop"],
            CACHE_KEY,
            "Instant::now()",
        )],
    ),
    breaks(
        "crate::stores_a_file",
        Area::Scratch,
        &[finding(
            "BL101",
            "fs",
            &[],
            "drop of std::fs::File",
            // the box closes the file at the end of the function
            (CACHE_KEY, "}"),
        )],
    ),
    breaks(
        "crate::spills_in_the_allocator",
        Area::Scratch,
        &[finding(
            "BL102",
            "allocation",
            &[
                "extend_from_slice",
                "<cache_key::Spill<'_> as core::alloc::Allocator>::allocate",
            ],
            "alloc::alloc::Global::alloc_impl",
            (CACHE_KEY, "Global.allocate(layout)"),
        )],
    ),
    storage(
        breaks(
            "crate::spills_in_the_program",
            Area::Scratch,
            &[finding(
                "BL102",
                "allocation",
                &[],
                "alloc::slice::[]::to_vec",
                (CACHE_KEY, "host.as_bytes().to_vec()"),
            )],
        ),
        true,
    ),
    aborts_at(
        holds("crate::aborts_when_full", Area::Scratch),
        &["with_capacity_in"],
        (CACHE_KEY, "Vec::with_capacity_in(host.len(), space)"),
    ),
];

const EFFECT_ROOTS: &[Root] = &[
    breaks(
        "crate::guarded_sum",
        Area::CallForm,
        &[finding(
            "BL102",
            "allocation",
            &[],
            "std::panic::catch_unwind",
            (EFFECTS, "catch_unwind(|| a.checked_add(b).unwrap())"),
        )],
    ),
    breaks(
        "crate::file_exists",
        Area::ServiceFamily,
        &[finding(
            "BL101",
            "fs",
            &[],
            "std::fs::exists",
            (EFFECTS, "fs::exists(path)"),
        )],
    ),
    breaks(
        "crate::first_clock",
        Area::CallForm,
        &[clock(&["get_or_init"], EFFECTS, "START.get_or_init")],
    ),
    breaks(
        "crate::lazy_clock",
        Area::CallForm,
        &[clock(&[], EFFECTS, "*START")],
    ),
    breaks(
        "crate::local_clock",
        Area::CallForm,
        &[clock(&[], EFFECTS, "Instant::now()")],
    ),
    breaks(
        "crate::guarded_clock",
        Area::CallForm,
        &[clock(
            &["catch_unwind"],
            EFFECTS,
            "catch_unwind(Instant::now)",
        )],
    ),
    breaks(
        "crate::direct_fs",
        Area::ServiceFamily,
        &[finding(
            "BL101",
            "fs",
            &[],
            "std::fs::read",
            (EFFECTS, "fs::read(path)"),
        )],
    ),
    breaks(
        "crate::direct_clock",
        Area::ServiceFamily,
        &[clock(&[], EFFECTS, "Instant::now()")],
    ),
    breaks(
        "crate::net_tcp",
        Area::ServiceFamily,
        &[finding(
            "BL101",
            "net",
            &["matrix_effects::net_tcp::{closure#0}"],
            "std::net::tcp::TcpStream::connect",
            (EFFECTS, "TcpStream::connect("),
        )],
    ),
    breaks(
        "crate::net_udp",
        Area::ServiceFamily,
        &[finding(
            "BL101",
            "net",
            &["matrix_effects::net_udp::{closure#0}"],
            "std::net::udp::UdpSocket::bind",
            (EFFECTS, "UdpSocket::bind("),
        )],
    ),
    breaks(
        "crate::stdio_print",
        Area::ServiceFamily,
        &[finding(
            "BL101",
            "stdio",
            &[],
            "std::io::stdio::_print",
            (EFFECTS, "println!("),
        )],
    ),
    breaks(
        "crate::env_var",
        Area::ServiceFamily,
        &[finding(
            "BL101",
            "env",
            &[],
            "std::env::var",
            (EFFECTS, "env::var("),
        )],
    ),
    breaks(
        "crate::process_spawn",
        Area::ServiceFamily,
        &[finding(
            "BL101",
            "process",
            &[],
            "std::process::Command::spawn",
            (EFFECTS, "command.spawn()"),
        )],
    ),
    breaks(
        "crate::two_hop_fs",
        Area::CallForm,
        &[finding(
            "BL101",
            "fs",
            &["matrix_support::settings", "matrix_support::load"],
            "std::fs::read",
            (SUPPORT, "std::fs::read(path)"),
        )],
    ),
    breaks(
        "crate::two_hop_clock",
        Area::CallForm,
        &[clock(
            &["matrix_support::phase", "matrix_support::current"],
            SUPPORT,
            "Instant::now()",
        )],
    ),
    // the real name is shown, never the alias
    breaks(
        "crate::function_alias",
        Area::CallForm,
        &[clock(
            &["matrix_support::phase", "matrix_support::current"],
            SUPPORT,
            "Instant::now()",
        )],
    ),
    breaks(
        "crate::reexport",
        Area::CallForm,
        &[clock(
            &["matrix_support::phase", "matrix_support::current"],
            SUPPORT,
            "Instant::now()",
        )],
    ),
    // a macro is reported where it is used
    breaks(
        "crate::macro_expansion",
        Area::CallForm,
        &[clock(&[], EFFECTS, "matrix_support::stamp!()")],
    ),
    breaks(
        "crate::trait_default",
        Area::CallForm,
        &[clock(
            &["<matrix_effects::Idle as matrix_support::Animate>::start"],
            SUPPORT,
            "Instant::now()",
        )],
    ),
    breaks(
        "crate::trait_override",
        Area::CallForm,
        &[clock(
            &[
                "<matrix_effects::Looping as matrix_support::Animate>::start",
                "matrix_effects::restart",
            ],
            EFFECTS,
            "Instant::now()",
        )],
    ),
    holds("crate::generic_fixed", Area::CallForm),
    breaks(
        "crate::generic_host",
        Area::CallForm,
        &[finding(
            "BL101",
            "clock",
            &[
                "matrix_effects::sample::<matrix_effects::HostClock>",
                "<matrix_effects::HostClock as matrix_effects::Clock>::tick",
            ],
            "std::time::Instant::elapsed",
            (EFFECTS, "self.0.elapsed()"),
        )],
    ),
    breaks(
        "crate::invoked_closure",
        Area::CallForm,
        &[clock(
            &[
                "matrix_effects::apply",
                "matrix_effects::invoked_closure::{closure#0}",
            ],
            EFFECTS,
            "Instant::now()",
        )],
    ),
    breaks(
        "crate::overloaded_operator",
        Area::CallForm,
        &[clock(
            &["<matrix_effects::Moment as core::ops::arith::Add<u32>>::add"],
            EFFECTS,
            "Instant::now()",
        )],
    ),
    breaks(
        "crate::from_conversion",
        Area::CallForm,
        &[clock(
            &[
                "<u32 as core::convert::Into<matrix_effects::Moment>>::into",
                "<matrix_effects::Moment as core::convert::From<u32>>::from",
            ],
            EFFECTS,
            "Self(Instant::now())",
        )],
    ),
    breaks(
        "crate::nested_drop",
        Area::Destructor,
        &[clock(
            &[
                "drop of matrix_effects::Layer",
                "drop of (u8, [matrix_effects::Timed; 2])",
                "drop of matrix_effects::Timed",
                "<matrix_effects::Timed as core::ops::drop::Drop>::drop",
            ],
            EFFECTS,
            "Instant::now()",
        )],
    ),
    breaks(
        "crate::allocating_parameter",
        Area::Destructor,
        &[finding(
            "BL102",
            "allocation",
            &[
                "drop of matrix_effects::Allocating",
                "<matrix_effects::Allocating as core::ops::drop::Drop>::drop",
            ],
            "alloc::boxed::Box::new",
            (EFFECTS, "Box::new(7_u64)"),
        )],
    ),
    breaks(
        "crate::recursion_with_sink",
        Area::Recursion,
        &[clock(
            &["matrix_effects::descend"],
            EFFECTS,
            "Instant::now()",
        )],
    ),
    holds("crate::declared_leaf", Area::Composition),
    breaks(
        "crate::stricter_parent",
        Area::Composition,
        &[clock(
            &["matrix_effects::declared_leaf"],
            EFFECTS,
            "Instant::now()",
        )],
    ),
    breaks(
        "crate::deceptive_now",
        Area::Deception,
        &[clock(&["matrix_effects::now"], EFFECTS, "Instant::now()")],
    ),
    breaks(
        "crate::deceptive_read",
        Area::Deception,
        &[finding(
            "BL101",
            "fs",
            &["matrix_effects::read"],
            "std::fs::read",
            (EFFECTS, "fs::read(path)"),
        )],
    ),
    breaks(
        "crate::deceptive_bloodlust",
        Area::Deception,
        &[clock(
            &["matrix_effects::bloodlust::meter::enter_budget"],
            EFFECTS,
            "Instant::now()",
        )],
    ),
    breaks(
        "crate::callback_in_allocation",
        Area::Deception,
        &[clock(
            &[
                "to_vec",
                "<matrix_effects::Copied as core::clone::Clone>::clone",
            ],
            EFFECTS,
            "Instant::now()",
        )],
    ),
    // the file read itself is declared, so only the clock is wrong
    breaks(
        "crate::callback_in_conversion",
        Area::Deception,
        &[clock(
            &[
                "std::fs::read",
                "<matrix_effects::Located<'_> as core::convert::AsRef<std::path::Path>>::as_ref",
            ],
            EFFECTS,
            "Instant::now()",
        )],
    ),
];

const INCOMPLETE_ROOTS: &[Root] = &[
    breaks(
        "crate::cycles",
        Area::Incomplete,
        &[finding(
            "BL201",
            "unmodeled-intrinsic",
            &["_rdtsc"],
            "core::core_arch::x86::rdtsc::rdtsc",
            (INCOMPLETE, "_rdtsc()"),
        )],
    ),
    breaks(
        "crate::dynamic_dispatch",
        Area::Incomplete,
        &[finding(
            "BL201",
            "dynamic-dispatch",
            &[],
            "dynamic call of <dyn matrix_incomplete::Shade",
            (INCOMPLETE, "shader.shade()"),
        )],
    ),
    breaks(
        "crate::function_pointer",
        Area::Incomplete,
        &[finding(
            "BL201",
            "function-pointer",
            &[],
            "call through fn(u32) -> u32",
            (INCOMPLETE, "shade(value)"),
        )],
    ),
    breaks(
        "crate::foreign_function",
        Area::Incomplete,
        &[finding(
            "BL201",
            "raw-ffi",
            &[],
            "matrix_incomplete::abs",
            (INCOMPLETE, "abs(value)"),
        )],
    ),
    breaks(
        "crate::opaque_dependency",
        Area::Incomplete,
        &[finding(
            "BL201",
            "opaque-dependency",
            &[],
            "std::thread::functions::yield_now",
            (INCOMPLETE, "thread::yield_now()"),
        )],
    ),
    breaks(
        "crate::bare_descriptor",
        Area::Incomplete,
        &[finding(
            "BL201",
            "raw-ffi",
            &["drop of std::os::fd::owned::OwnedFd"],
            "<std::os::fd::owned::OwnedFd as core::ops::drop::Drop>::drop",
            (INCOMPLETE, "drop(OwnedFd::from(file))"),
        )],
    ),
    breaks(
        "crate::task_spawn",
        Area::Incomplete,
        &[finding(
            "BL202",
            "task-spawn",
            &[],
            "std::thread::functions::spawn",
            (INCOMPLETE, "thread::spawn("),
        )],
    ),
    breaks(
        "crate::inline_assembly",
        Area::Incomplete,
        &[finding(
            "BL202",
            "inline-assembly",
            &[],
            "inline assembly",
            (INCOMPLETE, "asm!(\"nop\""),
        )],
    ),
    breaks(
        "crate::polled_future",
        Area::Incomplete,
        &[finding(
            "BL202",
            "coroutine",
            &[],
            "matrix_incomplete::ready::{closure#0}",
            (INCOMPLETE, "ready()).poll("),
        )],
    ),
    breaks(
        "crate::Scene::unsupported_root",
        Area::Incomplete,
        &[Finding {
            code: "BL202",
            subject: "unsupported-root",
            path: Path {
                via: &[],
                operation: "crate::Scene::unsupported_root (contract on trait declaration, put the contract on the implementation)",
                source: None,
            },
        }],
    ),
    // a known violation never hides a missing fact, or the other way around
    breaks(
        "crate::forbidden_and_unknown",
        Area::Incomplete,
        &[
            clock(&[], INCOMPLETE, "Instant::now()"),
            finding(
                "BL201",
                "function-pointer",
                &[],
                "call through fn(u32) -> u32",
                (INCOMPLETE, "shade(1)"),
            ),
        ],
    ),
];

impl Case {
    pub fn name(&self) -> String {
        format!("{} [{}]", self.selection.package, self.selection.features)
    }

    /// Runs the check and compares every contract with its control
    pub fn run(&self, profile: Profile) -> Vec<Control> {
        let checked = check_fixture(self.selection, profile);
        self.controls(profile, &checked)
    }

    /// Requires the expected verdicts before counting any root
    pub fn controls(&self, profile: Profile, checked: &Checked) -> Vec<Control> {
        self.assert(checked, &fixtures());

        self.roots
            .iter()
            .map(|root| Control {
                profile,
                area: root.area,
                name: format!("{} {}", self.name(), root.path),
            })
            .collect()
    }

    /// Runs the check on a copy, from an unrelated directory, and compares it like [`Self::run`]
    pub fn run_copy(&self, consumer: &Consumer, profile: Profile) -> Checked {
        let checked = consumer.check(self.selection, profile);
        self.assert(&checked, &consumer.fixtures());

        checked
    }

    /// Compares a finished check, whose sources are in `fixtures`
    fn assert(&self, checked: &Checked, fixtures: &path::Path) {
        let Checked {
            status,
            result,
            stderr,
        } = checked;
        let name = self.name();
        let broken = self.roots.iter().filter(|root| root.fails());
        let broken = broken.count();
        assert_eq!(*status, Some(i32::from(broken > 0)), "{name}\n{stderr}");
        assert_eq!(result["result"], "complete", "{name}\n{stderr}");
        assert_eq!(result["report"]["stats"]["failed_roots"], broken, "{name}");

        let reports = result["report"]["roots"].as_array().unwrap();
        let reported = reports
            .iter()
            .map(|report| report["path"].as_str().unwrap())
            .collect::<BTreeSet<_>>();
        let controlled = self
            .roots
            .iter()
            .map(|root| root.path)
            .collect::<BTreeSet<_>>();
        assert_eq!(controlled.len(), self.roots.len(), "{name} repeats a root");
        assert_eq!(reports.len(), self.roots.len(), "{name}");
        assert_eq!(reported, controlled, "{name}");

        for root in self.roots {
            let report = reports
                .iter()
                .find(|report| report["path"] == root.path)
                .unwrap();
            root.assert(report, fixtures);
            if matches!(root.runs, Some(Runs::Caller)) {
                assert!(
                    stderr.contains("The caller can repeat a callback"),
                    "{stderr}"
                );
                assert!(
                    stderr.contains("the limit of 2 requests still needs the runtime check"),
                    "{stderr}"
                );
            }
            if root.caller.is_some() && declares_zero_with_guard(report) {
                assert!(
                    stderr.contains("The run-time budget counts all work"),
                    "{stderr}"
                );
            }
        }
    }
}

impl Root {
    fn fails(&self) -> bool {
        !self.findings.is_empty() || matches!(self.runs, Some(Runs::Caller | Runs::Twice))
    }

    fn assert(&self, report: &Value, fixtures: &path::Path) {
        let path = self.path;
        let scope = match self.caller {
            Some(operations) => {
                let expected = operations
                    .iter()
                    .map(|operation| match operation {
                        Operation::Call(name) => json!({"call": name}),
                        Operation::Drop(name) => json!({"drop": name}),
                    })
                    .collect::<Vec<_>>();
                json!({"kind": "generic", "through_caller": expected})
            }
            None => json!({"kind": "concrete"}),
        };
        assert_eq!(report["scope"], scope, "{path}");
        let (found, limits): (Vec<_>, Vec<_>) = report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .partition(|finding| !LIMITS.contains(&finding["violation"]["kind"].as_str().unwrap()));
        let describe = |finding: &Value| (text(&finding["code"]), subject(finding));
        let actual = found.iter().copied().map(describe).collect::<BTreeSet<_>>();
        let expected = self
            .findings
            .iter()
            .map(|finding| (finding.code.to_owned(), finding.subject.to_owned()))
            .collect::<BTreeSet<_>>();
        assert_eq!(actual, expected, "{path}\n{report:#}");
        assert_eq!(found.len(), self.findings.len(), "{path}");

        match self.runs {
            Some(runs) => runs.assert(report, &limits, fixtures),
            None => assert!(limits.is_empty(), "{path}: {limits:#?}"),
        }
        // a script can rely on the checks alone, so they never look better than the verdict
        let is_open = report["checks"].as_array().unwrap().iter().any(|check| {
            check["evidence"] == "source"
                && !["pass", "conditional"].contains(&check["outcome"].as_str().unwrap())
        });
        assert_eq!(is_open, self.fails(), "{path}\n{:#}", report["checks"]);
        if !self.fails() {
            assert_eq!(report["verdict"], "pass", "{path}");
            // only a question that the contract does not ask can stay open
            let clauses = report["declared"]["clauses"].as_array().unwrap();
            let is_open = |dimension: &Value| match dimension.as_str() {
                Some("waiting") => !clauses.contains(&json!({"kind": "no-block"})),
                Some("variation") => !clauses.contains(&json!({"kind": "deterministic"})),
                _ => false,
            };
            let unknowns = report["inferred"]["unknowns"].as_array().unwrap();
            let mut dimensions = unknowns.iter().map(|unknown| &unknown["dimension"]);
            assert!(dimensions.all(is_open), "{path}: {unknowns:?}");
        } else {
            assert_eq!(report["verdict"], "fail", "{path}");
        }
        for finding in self.findings {
            let report = found
                .iter()
                .find(|report| describe(report) == (finding.code.into(), finding.subject.into()))
                .unwrap();
            finding.path.assert_witness(path, report, fixtures);
        }
        let exhaustion = &report["exhaustion"];
        match &self.shortage {
            None => {}
            Some(Shortage::Handled) => assert!(exhaustion.is_null(), "{path}: {exhaustion:#}"),
            Some(Shortage::Aborts) => assert!(!exhaustion.is_null(), "{path}"),
            Some(Shortage::AbortsAt(abort)) => {
                abort.assert_witness(path, exhaustion, fixtures);
            }
        }
    }
}

/// Findings that come from the control flow
const LIMITS: [&str; 5] = [
    "copy-limit",
    "unknown-copies",
    "unmetered-cycle",
    "unknown-steps",
    "fresh-budget",
];

impl Runs {
    fn assert(self, report: &Value, limits: &[&Value], fixtures: &path::Path) {
        let bounds = &report["bounds"];
        let coverage = &bounds["steps"]["coverage"];
        if let Self::Twice = self {
            // the callback runs twice, but there is one place to change
            let finding = limits[0];
            assert_eq!(finding["sources"], 1, "{finding:#}");
            let copy = Path {
                via: &["limits::through", "Run>::run", "{closure#0}"],
                operation: "core::slice::[]::copy_from_slice",
                source: Some((
                    "clock-control/src/limits.rs",
                    "output.copy_from_slice(input)",
                )),
            };
            copy.assert_witness("crate::limits::twice", finding, fixtures);
        }
        let limits = limits
            .iter()
            .map(|finding| {
                let violation = &finding["violation"];
                (text(&finding["code"]), text(&violation["kind"]))
            })
            .collect::<Vec<_>>();
        let limit = |code: &str, kind: &str| (code.to_owned(), kind.to_owned());
        let maximum = match self {
            Self::Caller => {
                assert_eq!(
                    limits,
                    [
                        limit("BL201", "unknown-copies"),
                        limit("BL201", "unknown-steps")
                    ]
                );
                assert_eq!(coverage["kind"], "unknown");
                let file = "clock-control/src/limits.rs";
                let source = fs::read_to_string(fixtures.join(file)).unwrap();
                let line = source
                    .lines()
                    .position(|line| line.contains("r.run(||"))
                    .unwrap()
                    + 1;
                assert_eq!(coverage["at"]["site"]["file"], file);
                assert_eq!(coverage["at"]["site"]["line"], line);
                assert_eq!(coverage["reason"], "handed-over");
                for path in ["returns", "prefixes"] {
                    for metric in ["allocations", "copies", "relocations"] {
                        let count = &bounds[path][metric];
                        assert_eq!(count["kind"], "unknown");
                        assert_eq!(count["reason"], "handed-over");
                        assert_eq!(count["at"], coverage["at"]);
                    }
                }
                assert_eq!(
                    bounds["operations"][0]["name"],
                    "core::slice::[]::copy_from_slice"
                );
                return;
            }
            Self::Never => 0,
            Self::Once => 1,
            Self::Twice => 2,
        };
        assert_eq!(coverage["kind"], "acyclic");
        assert_eq!(
            limits,
            if maximum == 2 {
                vec![limit("BL104", "copy-limit")]
            } else {
                vec![]
            }
        );
        for path in ["returns", "prefixes"] {
            for metric in ["allocations", "copies"] {
                assert_eq!(
                    bounds[path][metric],
                    json!({"kind":"finite", "maximum":maximum})
                );
            }
        }
    }
}

impl Path {
    /// An earlier call can now appear before the destructor that the control checks
    fn assert_witness(&self, root: &str, evidence: &Value, fixtures: &path::Path) {
        let witnesses = evidence["witnesses"].as_array().unwrap();
        assert!(
            witnesses.iter().any(|w| self.matches(w, fixtures)),
            "{root}: missing path via {:?} to {} at {:?}\n{evidence:#}",
            self.via,
            self.operation,
            self.source
        );
    }

    fn matches(&self, witness: &Value, fixtures: &path::Path) -> bool {
        let steps = witness["steps"].as_array().unwrap();
        let mut callees = steps.iter().map(|step| text(&step["callee"]));
        for part in self.via {
            if !callees.any(|callee| callee.contains(part)) {
                return false;
            }
        }
        if !text(&witness["operation"]).starts_with(self.operation) {
            return false;
        }

        // library positions are absolute, those of a consumer are relative to its workspace
        let sites = steps.iter().map(|step| &step["site"]);
        let last = sites
            .chain([&witness["site"]])
            .rfind(|site| !site.is_null() && !text(&site["file"]).starts_with('/'));
        match (self.source, last) {
            (None, None) => true,
            (Some((file, expected)), Some(site)) if site["file"] == file => {
                let number = usize::try_from(site["line"].as_u64().unwrap()).unwrap();
                let source = fs::read_to_string(fixtures.join(file)).unwrap();
                let line = source.lines().nth(number - 1).unwrap();
                line.contains(expected)
            }
            _ => false,
        }
    }
}

/// Tells whether both the checker and the program hold the root to zero requests
fn declares_zero_with_guard(report: &Value) -> bool {
    let evidence = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|check| check["clause"] == "allocation")
        .map(|check| text(&check["evidence"]))
        .collect::<Vec<_>>();

    evidence == ["source", "run-time"]
}

/// Names what a finding is about
fn subject(finding: &Value) -> String {
    let violation = &finding["violation"];
    match violation["kind"].as_str().unwrap() {
        "forbidden-service" => text(&violation["service"]),
        "potential-allocation" => "allocation".to_owned(),
        "potential-wait" => "waiting".to_owned(),
        "potential-variation" => "variation".to_owned(),
        "unknown" => {
            let unknown = &violation["unknown"];
            let reason = text(&unknown["reason"]);
            // the same reason can hide everything in one place and only one question in another
            match unknown["dimension"].as_str() {
                Some(dimension @ ("waiting" | "variation")) => format!("{reason} ({dimension})"),
                _ => reason,
            }
        }
        kind => panic!("violation {kind}"),
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}
