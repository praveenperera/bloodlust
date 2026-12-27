//! Find unreviewed calls in the actual exports of the pinned standard library

use super::super::{caller::Context, walk::Walker};
use super::{ExpansionLimits, NodeBody, Source, UnknownReason, Workspace};
use rustc_hir::def::DefKind;
use rustc_middle::ty::{self, Instance, Ty, TyCtxt};
use rustc_span::def_id::DefId;
use std::collections::{BTreeSet, HashSet};

fn exports(tcx: TyCtxt<'_>, module: DefId) -> impl Iterator<Item = DefId> {
    tcx.module_children(module)
        .iter()
        .filter(|child| child.vis.is_public())
        .filter_map(|child| child.res.opt_def_id())
}

fn public_api(tcx: TyCtxt<'_>) -> HashSet<Instance<'_>> {
    let std = tcx
        .crates(())
        .iter()
        .find(|&&c| tcx.crate_name(c).as_str() == "std")
        .unwrap()
        .as_def_id();
    let mut pending: Vec<_> = exports(tcx, std)
        .filter(|&id| {
            matches!(
                tcx.item_name(id).as_str(),
                "fs" | "net" | "process" | "time" | "env"
            )
        })
        .collect();
    let mut methods = HashSet::new();
    let mut types = HashSet::new();
    let mut traits = HashSet::new();
    let mut seen = HashSet::new();
    for id in exports(tcx, std) {
        match tcx.item_name(id).as_str() {
            "os" => {
                pending.extend(exports(tcx, id).filter(|&it| tcx.item_name(it).as_str() == "unix"))
            }
            "path" => pending.extend(
                exports(tcx, id)
                    .filter(|&it| matches!(tcx.item_name(it).as_str(), "Path" | "absolute")),
            ),
            // include new stream exports by default. The excluded types describe errors,
            // positions or borrowed buffers. They are not stream entry points
            "io" => pending.extend(exports(tcx, id).filter(|&it| {
                !matches!(
                    tcx.item_name(it).as_str(),
                    "Error"
                        | "ErrorKind"
                        | "IntoInnerError"
                        | "WriterPanicked"
                        | "RawOsError"
                        | "SimpleMessage"
                        | "SeekFrom"
                        | "BorrowedBuf"
                        | "BorrowedCursor"
                        | "IoSlice"
                        | "IoSliceMut"
                )
            })),
            _ => {}
        }
    }
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        match tcx.def_kind(id) {
            DefKind::Mod => pending.extend(exports(tcx, id)),
            DefKind::Fn => {
                methods.insert(sample(tcx, id, None));
            }
            DefKind::Struct | DefKind::Enum => {
                types.insert(id);
                for &implementation in tcx.inherent_impls(id) {
                    methods.extend(
                        tcx.associated_items(implementation)
                            .in_definition_order()
                            .map(|item| item.def_id)
                            .filter(|&id| {
                                tcx.def_kind(id) == DefKind::AssocFn
                                    && tcx.visibility(id).is_public()
                            })
                            .map(|id| sample(tcx, id, None)),
                    );
                }
            }
            DefKind::Trait => {
                traits.insert(id);
            }
            _ => {}
        }
    }
    traits.insert(tcx.lang_items().iterator_trait().unwrap());
    for id in traits {
        for implementation in tcx.all_impls(id) {
            let ty = tcx.type_of(implementation).skip_binder().peel_refs();
            let name = tcx.item_name(id);
            if !ty
                .ty_adt_def()
                .is_some_and(|adt| types.contains(&adt.did()))
                && !matches!(
                    name.as_str(),
                    "ToSocketAddrs" | "JoinHandleExt" | "OsStrExt" | "OsStringExt"
                )
            {
                continue;
            }
            methods.extend(
                tcx.associated_items(implementation)
                    .in_definition_order()
                    .map(|item| item.def_id)
                    .filter(|&it| {
                        tcx.def_kind(it) == DefKind::AssocFn
                            && (name.as_str() != "Iterator" || tcx.item_name(it).as_str() == "next")
                    })
                    .map(|id| sample(tcx, id, None)),
            );
            // include inherited stream operations, such as read_exact on a socket
            if matches!(
                name.as_str(),
                "Read" | "Write" | "BufRead" | "Seek" | "FileExt" | "CommandExt"
            ) {
                let overrides: HashSet<_> = tcx
                    .associated_items(implementation)
                    .in_definition_order()
                    .filter_map(|item| tcx.trait_item_of(item.def_id))
                    .collect();
                let receiver = tcx.normalize_erasing_regions(
                    ty::TypingEnv::fully_monomorphized(),
                    tcx.type_of(implementation)
                        .instantiate(tcx, sample_args(tcx, implementation, None)),
                );
                for item in tcx.associated_items(id).in_definition_order() {
                    if item.is_fn() && !overrides.contains(&item.def_id) {
                        methods.insert(sample(tcx, item.def_id, Some(receiver)));
                    }
                }
            }
        }
    }
    methods
}

/// Supply real types for every generic entry point. New parameter shapes need a new sample
fn sample<'tcx>(tcx: TyCtxt<'tcx>, id: DefId, receiver: Option<Ty<'tcx>>) -> Instance<'tcx> {
    Instance::new_raw(id, sample_args(tcx, id, receiver))
}

fn sample_args<'tcx>(
    tcx: TyCtxt<'tcx>,
    id: DefId,
    receiver: Option<Ty<'tcx>>,
) -> ty::GenericArgs<'tcx> {
    let text = Ty::new_imm_ref(tcx, tcx.lifetimes.re_erased, tcx.types.str_);
    let alias = |name: &str| {
        let id = tcx
            .iter_local_def_id()
            .find(|&id| tcx.def_kind(id) == DefKind::TyAlias && tcx.item_name(id).as_str() == name)
            .unwrap();
        tcx.normalize_erasing_regions(
            ty::TypingEnv::fully_monomorphized(),
            tcx.type_of(id).instantiate_identity(),
        )
    };
    let name = tcx.opt_item_name(id);
    let name = name.as_ref().map_or("", |name| name.as_str());
    let owner = tcx.impl_of_assoc(id).unwrap_or(id);
    let stream = if matches!(tcx.def_kind(owner), DefKind::Impl { .. }) {
        tcx.type_of(owner)
            .skip_binder()
            .peel_refs()
            .ty_adt_def()
            .map(|adt| tcx.item_name(adt.did()))
    } else {
        None
    };
    ty::GenericArgs::for_item(tcx, id, |param, _| match param.kind {
        ty::GenericParamDefKind::Lifetime => tcx.lifetimes.re_erased.into(),
        ty::GenericParamDefKind::Const { .. } if param.name.as_str() == "N" => {
            ty::Const::from_target_usize(tcx, 4).into()
        }
        ty::GenericParamDefKind::Type { .. } => match (name, param.name.as_str()) {
            (_, "Self") => receiver.unwrap(),
            ("read_be" | "read_le", "T") => tcx.types.u32,
            ("try_new_with", argument) if argument.starts_with("impl FnOnce") => alias("OpenFile"),
            ("take" | "chain", "T" | "U") => alias("Reader"),
            (_, "T" | "W") if stream.is_some_and(|s| s.as_str() == "Cursor") => alias("Buffer"),
            (_, "T" | "U" | "B")
                if stream.is_some_and(|s| {
                    matches!(s.as_str(), "Take" | "Chain" | "Lines" | "Split")
                }) =>
            {
                alias("Reader")
            }
            (_, "R" | "W") => alias("File"),
            ("stdin" | "stdout" | "stderr", "T") => alias("Stdio"),
            ("to_view" | "set_fd" | "replace_fd", "T") | ("fchown", "F") => alias("File"),
            ("pre_exec" | "before_exec", "F") => alias("BeforeExec"),
            ("args" | "join_paths", "I") => Ty::new_array(tcx, text, 1),
            ("envs", "I") => Ty::new_array(tcx, Ty::new_tup(tcx, &[text, text]), 1),
            (_, "P" | "Q" | "K" | "V" | "S" | "A" | "C" | "T") => text,
            _ => panic!("missing sample for {id:?} {param:?}"),
        }
        .into(),
        _ => panic!("missing sample for {id:?} {param:?}"),
    })
}

fn gaps(tcx: TyCtxt<'_>, removed: Option<&str>) -> Vec<String> {
    let mut walker = Walker::new(tcx, ExpansionLimits::DEFAULT);
    if let Some(path) = removed {
        walker.rules.remove_for_test(path);
    }
    let api = public_api(tcx);
    assert_eq!(api.len(), 1352);
    for &instance in &api {
        walker
            .connect(Context::Concrete, instance, Default::default())
            .ok()
            .unwrap();
    }
    let graph = walker.walk(vec![]).unwrap().graph;
    let mut missing = BTreeSet::new();
    for node in graph.nodes() {
        if let NodeBody::Opaque { missing: gap, .. } = &node.body {
            assert_ne!(gap.reason, UnknownReason::ExpansionCap);
            if gap.reason == UnknownReason::OpaqueDependency {
                missing.insert(node.label.clone());
            }
        }
    }
    missing.into_iter().collect()
}

fn check_public_api(removed: Option<&'static str>) {
    // into_pthread_t drops the result packet. Its optional scope can wake the
    // parent thread, outside the reviewed file, socket and stream operations
    const ACCEPTED: &[(&str, &str)] = &[(
        "std::thread::scoped::ScopeData::decrement_num_running_threads",
        "thread completion can unpark another thread, outside the service inventory",
    )];
    let expected: Vec<_> = ACCEPTED
        .iter()
        .map(|(name, reason)| {
            assert!(!reason.is_empty());
            *name
        })
        .collect();
    let source = Source {
        name: "sample",
        package: "sample",
        text: "
            type File = std::fs::File;
            type OpenFile = fn() -> std::io::Result<File>;
            type Reader = std::io::BufReader<File>;
            type Buffer = Vec<u8>;
            type Stdio = std::process::Stdio;
            type BeforeExec = fn() -> std::io::Result<()>;
        ",
        dependencies: &[],
        is_inlined: false,
    };
    let actual = Workspace::new().compile(&source, |tcx| gaps(tcx, removed));
    assert_eq!(actual, expected, "unreviewed or stale public API gaps");
}

#[test]
fn public_service_api_has_no_unreviewed_gaps() {
    check_public_api(None);
}

#[test]
#[should_panic(expected = "std::sys::fs::exists")]
fn public_service_api_detects_a_missing_rule() {
    check_public_api(Some("std::sys::fs::exists"));
}
