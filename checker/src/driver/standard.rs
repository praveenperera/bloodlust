//! Strict version hashes of the host libraries reviewed with each compiler

use rustc_middle::ty::TyCtxt;

use super::{DriverError, from_sysroot};

// rustc records a strict version hash in each compiled crate, independent of its installation path
#[cfg(version("1.101"))]
const REVIEWED: &[(&str, u128)] = &[
    ("core", 0xe15ab4cf4810217bb740857248240f0c),
    ("alloc", 0x0834d2637a74be899a3f057046cfc3ed),
    ("std", 0xdad256a08f5c63645b6825040ad609df),
];

#[cfg(not(version("1.101")))]
const REVIEWED: &[(&str, u128)] = &[
    ("core", 0xefcc98541f9577acbc170bd5d0d3a7d4),
    ("alloc", 0xe04b5e635baa88355f37be07f2b8cbd3),
    ("std", 0xc97f66d927c494c29fea4ccc38c9be3c),
];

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
        let name = tcx.crate_name(krate);
        if let Some(&(_, expected)) = REVIEWED.iter().find(|&&(key, _)| key == name.as_str())
            && from_sysroot(tcx, krate)
            && tcx.crate_hash(krate).as_u128() != expected
        {
            return Err(DriverError::StandardLibrary {
                name: name.to_string(),
                version: tcx.sess.cfg_version,
                hash: tcx.crate_hash(krate).to_string(),
            });
        }
    }
    Ok(())
}
