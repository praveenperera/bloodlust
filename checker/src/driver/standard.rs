//! Strict version hashes of the host libraries reviewed with each compiler

use rustc_middle::ty::TyCtxt;
use rustc_span::def_id::CrateNum;

use super::{DriverError, from_sysroot};

// rustc records a strict version hash in each compiled crate, independent of its installation path
const REVIEWED: &[(&str, u128)] = &[
    ("core", 0xe15ab4cf4810217bb740857248240f0c),
    ("alloc", 0x0834d2637a74be899a3f057046cfc3ed),
    ("std", 0xdad256a08f5c63645b6825040ad609df),
    ("std_detect", 0xeef40871281f59116e65d984261ac60f),
    ("hashbrown", 0x54b6e3567d67ae38688deec3b25b479c),
];

fn expected_hash(tcx: TyCtxt<'_>, krate: CrateNum) -> Option<u128> {
    let name = tcx.crate_name(krate);
    let &(_, expected) = REVIEWED.iter().find(|&&(key, _)| key == name.as_str())?;
    from_sysroot(tcx, krate).then_some(expected)
}

/// A package with the same name outside the sysroot gets no standard library rules
pub(super) fn reviewed(tcx: TyCtxt<'_>, krate: CrateNum) -> bool {
    expected_hash(tcx, krate).is_some_and(|hash| tcx.crate_hash(krate).as_u128() == hash)
}

/// Verify the libraries actually loaded before any rule can stop the walk
pub(super) fn verify(tcx: TyCtxt<'_>) -> Result<(), DriverError> {
    let sysroot = &tcx.sess.opts.sysroot;
    if let Some(path) = &sysroot.explicit
        && !matches!(
            (path.canonicalize(), sysroot.default.canonicalize()),
            (Ok(actual), Ok(default)) if actual == default
        )
    {
        return Err(DriverError::Sysroot(tcx.sess.cfg_version));
    }
    for &krate in tcx.crates(()) {
        if let Some(expected) = expected_hash(tcx, krate)
            && tcx.crate_hash(krate).as_u128() != expected
        {
            return Err(DriverError::StandardLibrary {
                name: tcx.crate_name(krate).to_string(),
                version: tcx.sess.cfg_version,
                hash: tcx.crate_hash(krate).to_string(),
            });
        }
    }
    Ok(())
}
