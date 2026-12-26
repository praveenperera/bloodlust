//! Calls a function with a contract while the package is built, which no check judges

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rustc-env=BUILD_PHASE={}", clock_control::fixed());
}
