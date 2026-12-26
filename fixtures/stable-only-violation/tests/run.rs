//! Shows that an ordinary build runs the function despite its contract

use std::process::Command;

#[test]
fn the_undeclared_read_runs() {
    let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/five-bytes.txt");
    let output = Command::new(env!("CARGO_BIN_EXE_stable-only-violation"))
        .arg(manifest)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"5 bytes\n");
}
