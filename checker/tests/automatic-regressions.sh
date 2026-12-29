#!/usr/bin/env bash
# exercise the wrapper from a clean consumer without global Cargo configuration
set -euo pipefail
repo=$PWD
tools=${1:?supply the directory of the command and driver}
sysroot=${2:?supply a reviewed Rust sysroot}
work=$(mktemp -d /tmp/bloodlust-check-XXXXXXXX)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work"/{cargo,src,.cargo,helper/src,other/src,middle/src}
ln -s "${CARGO_HOME:-$HOME/.cargo}/registry" "$work/cargo/registry"
export CARGO_HOME=$work/cargo BLOODLUST_CACHE_DIR=$work/cache PATH="$tools:$sysroot/bin:/usr/bin:/bin"
# the checks below read the output, which CI colors
export CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=2 CARGO_TERM_COLOR=never
unset RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER RUSTC_BOOTSTRAP RUSTC CARGO_TARGET_DIR CARGO_BUILD_BUILD_DIR
unset BLOODLUST_PIN_HOME BLOODLUST_DRIVER BLOODLUST_PIN_RUSTC BLOODLUST_PIN_CARGO CARGO_BUILD_PROFILE
cd "$work"
cp "$repo/Cargo.lock" .
cat >Cargo.toml <<TOML
[workspace]
members = ["other"]
default-members = [".", "other"]
[package]
name = "probe"
version = "0.2.0"
edition = "2024"
[dependencies]
bloodlust = { path = "$repo" }
helper = { path = "helper" }
TOML
for name in helper other middle; do
    printf '[package]\nname="%s"\nversion="0.1.0"\nedition="2024"\n' "$name" >"$name/Cargo.toml"
done
printf '[features]\nclock=[]\n' >>helper/Cargo.toml
echo 'pub fn work() { #[cfg(feature="clock")] let _ = std::time::Instant::now(); }' >helper/src/lib.rs
printf '[dependencies]\nhelper={path="../helper",features=["clock"]}\n' >>other/Cargo.toml
echo 'pub fn other() { helper::work(); }' >other/src/lib.rs
printf '[dependencies]\nhelper={path="../helper"}\n' >>middle/Cargo.toml
echo 'pub fn work() { helper::work(); }' >middle/src/lib.rs
echo '{"schema":2,"package":"probe","target":{"kind":"lib","name":"probe"},"features":[],"roots":[{"path":"crate::run","effects":[],"allocation":{"kind":"unlimited"},"clauses":[]}]}' >expect.json
source_file() {
    printf '#[bloodlust::contract(effects())]\npub fn run() { %s }\n' "$1" >src/lib.rs
}
check=(cargo bloodlust check --manifest-path Cargo.toml -p probe --lib --expect expect.json --json result.json)
reject() {
    local label=$1 expected=$2 code=0
    shift 2
    "$@" >out 2>err || code=$?
    if [[ $code == 0 ]] || ! grep -Eq "$expected" err; then
        echo "$label failed, exit $code, expected $expected" >&2
        tail -16 err >&2
        return 1
    fi
    echo "$label rejected with $expected"
}
source_file 'let _ = std::time::Instant::now();'
cargo check -q -p probe
# separate projects keep the script fingerprints of one case out of the next
new_project() {
    unset MODE OUT_DIR CARGO_BIN_NAME
    mkdir -p "$work/$1"/{.cargo,app/{.cargo,src},sub/.cargo,client/src,helper/src}
    cp "$work"/{Cargo.lock,expect.json} "$work/$1"/
    cp "$work/helper/Cargo.toml" "$work/$1"/helper/
    cd "$work/$1"
    printf '[workspace]\nmembers=["app"]\nresolver="3"\n' >Cargo.toml
    printf '[package]\nname="probe"\nedition="2024"\n[dependencies]\nbloodlust={path="%s"}\nhelper={path="../helper"}\n' "$repo" >app/Cargo.toml
    printf '[package]\nname="client"\nedition="2024"\n[dependencies]\nprobe={path="../app"}\n' >client/Cargo.toml
    echo 'pub fn call() { probe::run(); }' >client/src/lib.rs
    printf '#[bloodlust::contract(effects())]\npub fn run() { helper::work(); }\n' >app/src/lib.rs
    echo 'pub fn work() {}' >helper/src/lib.rs
    cargo metadata --format-version 1 >/dev/null
}
clock_if_bad() {
    cat >helper/src/lib.rs <<RS
struct Pick<const BAD: bool>;
trait Run { fn run(); }
impl Run for Pick<false> { fn run() {} }
impl Run for Pick<true> { fn run() { let _ = std::time::Instant::now(); } }
const BAD: bool = match option_env!("$1") {
    Some(value) => matches!(value.as_bytes(), b"/bad"),
    None => false,
};
pub fn work() { <Pick<BAD> as Run>::run() }
RS
}
stamp_script() {
    cat >"$1/build.rs" <<'RS'
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    println!("cargo::rustc-env=BUILD_TIME={stamp}");
}
RS
}
case ${3:-all} in
all|stamps|unread)
    for kind in tracked timestamp; do
        (
            new_project "unread-$kind"
            stamp_script app
            if [[ $kind == timestamp ]]; then sed -i '/rerun-if-changed/d' app/build.rs; fi
            cargo bloodlust enable
            cargo check -p probe || { echo "unread-$kind failed"; exit 1; }
            cargo check -p probe
            sed -i 's/helper::work();/let _ = std::time::Instant::now();/' app/src/lib.rs
            reject "unread-$kind-clock" BL101 cargo check -p probe
            cargo bloodlust disable
        )
    done
    (
        new_project binary-path
        mkdir app/src/bin
        echo 'fn main() { println!("cargo:rustc-env=GENERATED={}/x.rs", std::env::var("OUT_DIR").unwrap()); }' >app/build.rs
        echo 'fn main() { println!("{}", env!("GENERATED")); }' >app/src/bin/tool.rs
        cargo bloodlust enable
        cargo check -p probe
        cargo bloodlust disable
    )
    ;;
esac
case ${3:-all} in
all|stamps|stamp-read)
    for package in app helper; do
        (
            new_project "read-$package"
            stamp_script "$package"
            echo 'pub const T: &str = env!("BUILD_TIME");' >>"$package/src/lib.rs"
            cargo bloodlust enable
            reject "read-$package" 'environment variable BUILD_TIME differs.*each build.*workspace root configuration or environment.*cargo bloodlust check' cargo check -p probe
            cargo bloodlust disable
        )
    done
    ;;
esac
case ${3:-all} in
all|stamps|one-sided)
    (
        new_project one-sided
        cat >app/build.rs <<'RS'
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var_os("BLOODLUST_DRIVER_REQUEST").is_some() {
        println!("cargo::rustc-env=ONLY_INNER=yes");
    }
}
RS
        cargo bloodlust enable
        reject one-sided 'environment variable ONLY_INNER differs' cargo check -p probe
        cargo bloodlust disable
    )
    (
        new_project stamp-config
        stamp_script app
        cat >helper/build.rs <<'RS'
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rustc-check-cfg=cfg(bad)");
    if std::env::var_os("MODE").is_some() {
        println!("cargo::rustc-cfg=bad");
    }
}
RS
        echo 'pub fn work() { #[cfg(bad)] let _ = std::time::Instant::now(); }' >helper/src/lib.rs
        cargo bloodlust enable
        reject stamp-config 'environment variable MODE differs' cargo check -p probe --config 'env.MODE="/bad"'
        cargo bloodlust disable
    )
    ;;
esac
case ${3:-all} in
all|stale-script)
    (
        new_project stale
        echo 'fn main() { println!("cargo::rerun-if-changed=build.rs"); }' >helper/build.rs
        cargo bloodlust enable
        # only the outer build has seen the previous directive
        cargo check -p helper
        echo 'fn main() {}' >helper/build.rs
        reject stale 'dependency helper.*Run the same command again' cargo check -p probe
        cargo check -p probe
        cargo bloodlust disable
    )
    ;;
esac
case ${3:-all} in
all|configuration)
    (
        new_project configured
        clock_if_bad MODE
        cargo bloodlust enable
        cargo check -p probe
        reject exported BL101 env MODE=/bad cargo check -p probe
        cp .cargo/config.toml enabled
        printf '\n[env]\nMODE="/bad"\n' >>.cargo/config.toml
        reject shared BL101 cargo check -p probe
        mv enabled .cargo/config.toml
        # no crate needs to read this name for the difference to matter
        reject unknown 'environment variable UNLISTED differs' cargo check -p probe --config 'env.UNLISTED="/private-value"'
        if grep -F /private-value err; then exit 1; fi
        for kind in dependency script hidden; do
            case $kind in
                script)
                    cargo bloodlust disable
                    new_project scripted
                    cargo bloodlust enable
                    clock_if_bad SWITCH
                    cat >helper/build.rs <<'RS'
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rustc-env=SWITCH={}", std::env::var("MODE").unwrap_or_default());
}
RS
                    ;;
                hidden)
                    cargo bloodlust disable
                    new_project hidden
                    cargo bloodlust enable
                    clock_if_bad MODE
                    echo 'fn main() { println!("cargo::rustc-env=MODE=/own"); }' >app/build.rs
                    echo 'const _: () = assert!(matches!(env!("MODE").as_bytes(), b"/own"));' >>app/src/lib.rs
                    ;;
            esac
            reject "$kind-option" 'environment variable MODE differs' cargo check -p probe --config 'env.MODE="/bad"'
            for dir in sub app; do
                (
                    cd "$dir"
                    printf '[env]\nMODE="/bad"\n' >.cargo/config.toml
                    reject "$kind-$dir" 'environment variable MODE differs' cargo check -p probe
                    rm .cargo/config.toml
                )
            done
        done
        reject hidden-empty 'environment variable MODE differs' cargo check -p probe --config 'env.MODE=""'
        clock_if_bad OUT_DIR
        reject configured-output 'environment variable OUT_DIR differs' cargo check -p probe --config 'env.OUT_DIR="/bad"'
        cargo bloodlust disable
    )
    ;;
esac
case ${3:-all} in
all|binary-config)
    (
        new_project binary
        rm app/src/lib.rs
        clock_if_bad CARGO_BIN_NAME
        printf '#[bloodlust::contract(effects())]\npub fn run() { helper::work(); }\nfn main() { run(); }\n' >app/src/main.rs
        sed -i 's/"kind":"lib"/"kind":"bin"/' expect.json
        cargo bloodlust enable
        reject configured-binary 'environment variable CARGO_BIN_NAME differs' cargo check -p probe --config 'env.CARGO_BIN_NAME="/bad"'
        cargo bloodlust disable
    )
    ;;
esac
case ${3:-all} in
all|unpaired)
    (
        new_project unpaired
        cargo bloodlust enable
        # a compiler output directory has a fingerprint too, but is not a script run
        cat >helper/build.rs <<'RS'
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let compiler = std::env::current_exe().unwrap();
    println!("cargo::rustc-env=GENERATED={}/file", compiler.parent().unwrap().display());
}
RS
        echo 'pub fn work() { let _ = env!("GENERATED"); }' >helper/src/lib.rs
        reject unpaired 'GENERATED.*matching build scripts' cargo check -p probe
        cargo bloodlust disable
    )
    ;;
esac
case ${3:-all} in
all|generated)
    (
        new_project generated
        sed -i 's/\["app"\]/["app","client"]/' Cargo.toml
        echo 'mimalloc="0.1"' >>app/Cargo.toml
        echo '#[global_allocator] static HEAP: bloodlust::Counting<mimalloc::MiMalloc> = bloodlust::Counting::new(mimalloc::MiMalloc);' >>app/src/lib.rs
        cp "$repo/Cargo.lock" .
        cargo metadata --format-version 1 >/dev/null
        cargo bloodlust enable
        cat >helper/build.rs <<'RS'
fn main() {
    let out = std::env::var("OUT_DIR").unwrap();
    std::fs::write(format!("{out}/file.rs"), "fn generated() {}").unwrap();
    std::fs::write(format!("{out}/second.rs"), "fn second() {}").unwrap();
    println!("cargo::rustc-env=GENERATED={out}/second.rs");
    println!("cargo::rustc-link-search=native={out}");
}
RS
        cat >helper/src/lib.rs <<'RS'
include!(concat!(env!("OUT_DIR"), "/file.rs"));
include!(env!("GENERATED"));
pub fn work() { generated(); second(); }
RS
        cargo check -p probe
        cargo check -p client
        printf 'check:\n\t+cargo check -p probe\n' | make -j2 -f - check
        sed -i 's/helper::work();/helper::work(); let _ = std::time::Instant::now();/' app/src/lib.rs
        reject generated BL101 cargo check -p client
        cargo bloodlust disable
    )
    ;;
esac
case ${3:-all} in
all|environment)
    (
        unset MODE
        export LD_LIBRARY_PATH=/caller/lib
        cp helper/src/lib.rs original
        cp src/lib.rs original-probe
        source_file 'helper::work();'
        clock_unless_script() {
            cat >helper/src/lib.rs <<RS
struct Pick<const SCRIPT: bool>;
trait Run { fn run(); }
impl Run for Pick<true> { fn run() {} }
impl Run for Pick<false> { fn run() { let _ = std::time::Instant::now(); } }
const SCRIPT: bool = match option_env!("$1") {
    Some(value) => matches!(value.as_bytes(), b"/script"),
    None => false,
};
pub fn work() { <Pick<SCRIPT> as Run>::run() }
RS
        }
        clock_unless_script MODE
        cargo bloodlust enable
        reject no-script BL101 cargo check -p probe
        # the same compiler arguments do not establish that Cargo started the wrapper
        wrapper=$(jq -r .wrapper .cargo/bloodlust.json)
        reject parent 'direct child of Cargo' env CARGO_PKG_NAME=probe CARGO_CRATE_NAME=probe \
            "$wrapper" "$sysroot/bin/rustc" --crate-name probe --crate-type lib --emit metadata \
            --edition 2024 --out-dir "$work/target/debug/deps" src/lib.rs
        for input in LD_LIBRARY_PATH unset caller config; do
            name=MODE
            case $input in
                LD_LIBRARY_PATH) name=LD_LIBRARY_PATH ;;
                unset) unset MODE ;;
                caller) export MODE=/caller ;;
                config) unset MODE; printf '\n[env]\nMODE = "/config"\n' >>.cargo/config.toml ;;
            esac
            clock_unless_script "$name"
            cat >build.rs <<RS
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rustc-env=$name=/script");
    println!("cargo::rustc-env=BLOODLUST_DRIVER=/no/such/driver");
    println!("cargo::rustc-env=BLOODLUST_CACHE_DIR=/dev/null/cache");
    println!("cargo::rustc-env=CARGO_HOME=/no/such/home");
    println!("cargo::rustc-env=PATH=/no/such/path");
}
RS
            source_file 'helper::work();'
            echo "const _: () = assert!(matches!(env!(\"$name\").as_bytes(), b\"/script\"));" >>src/lib.rs
            reject "$input-explicit" BL101 "${check[@]}"
            reject "$input-automatic" BL101 cargo check -p probe
        done
        # Cargo must also apply [env] to a dependency's build script and track the same value
        cat >helper/build.rs <<'RS'
use std::{env, ffi::OsStr, os::unix::ffi::OsStrExt};
fn main() {
    println!("cargo::rerun-if-env-changed=MODE");
    assert_eq!(env::var("MODE").unwrap(), "/config");
    assert_eq!(env::var_os(OsStr::from_bytes(b"RAW_\xff")).unwrap().as_bytes(), b"\xfe=x");
}
RS
        echo 'pub fn work() { const { assert!(matches!(env!("MODE").as_bytes(), b"/config")); } }' >helper/src/lib.rs
        env $'RAW_\xff=\xfe=x' "${check[@]}"
        jq -e '.report.verdict=="pass"' result.json
        env $'RAW_\xff=\xfe=x' cargo check -p probe
        cargo bloodlust disable
        mv original helper/src/lib.rs
        mv original-probe src/lib.rs
        rm build.rs helper/build.rs .cargo/config.toml
    )
    ;;
esac
case ${3:-all} in
all|types)
    cp Cargo.toml base
    for types in '"cdylib","rlib"' '"rlib","cdylib"' '"lib"' '"staticlib","rlib"'; do
        cp base Cargo.toml
        printf '\n[lib]\ncrate-type=[%s]\n' "$types" >>Cargo.toml
        cargo bloodlust enable
        reject "$types" BL101 cargo check -p probe
        cargo bloodlust disable
    done
    cp base Cargo.toml
    ;;
esac
case ${3:-all} in
all|trim)
    cp Cargo.toml base
    printf '\n[profile.dev]\ntrim-paths="all"\n' >>Cargo.toml
    sed -i 's/"unlimited"/"none"/' expect.json
    printf '#[bloodlust::contract(effects(), no_alloc)]\npub fn run() { helper::work(); }\n' >src/lib.rs
    "${check[@]}" 2>cold || { cat cold; exit 1; }
    grep 'Checking helper ' cold
    "${check[@]}" 2>warm || { cat warm; exit 1; }
    if grep 'Checking helper ' warm; then exit 1; fi
    jq -e '.report.roots[0].rule_hits | .["meter::enter-budget"] > 0 and .["meter::budget-guard-drop"] > 0' result.json
    cargo bloodlust enable
    cargo check -p probe
    cp helper/src/lib.rs original
    echo 'pub fn work() { let _ = std::time::Instant::now(); }' >helper/src/lib.rs
    if cargo check -p probe --message-format=json >out 2>err; then cat err; exit 1; fi
    jq -es 'any(.[]; .message.level=="error" and (.message.message|contains("BL101"))
        and any(.message.spans[]; .is_primary and .file_name=="src/lib.rs" and .line_start==2))' out || { cat err out; exit 1; }
    cargo bloodlust disable
    mv original helper/src/lib.rs
    mv base Cargo.toml
    sed -i 's/"none"/"unlimited"/' expect.json
    ;;
esac
case ${3:-all} in
all|static)
    cp Cargo.toml base
    sed -i '/^bloodlust = /s/ }$/, default-features=false, features=["contract"] }/' Cargo.toml
    sed -i 's/"unlimited"/"none-static-only"/' expect.json
    printf '#[bloodlust::contract(effects(), no_alloc(static))]\npub fn run() { helper::work(); }\n' >src/lib.rs
    cargo check -p probe
    cargo bloodlust enable
    cargo check -p probe
    cat >src/lib.rs <<'RS'
#[bloodlust::contract(effects(), no_alloc(static))]
pub fn run() {
    first();
    second();
}
fn first() { drop(std::hint::black_box(Box::new(1u8))); }
fn second() { drop(std::hint::black_box(Box::new(2u8))); }
RS
    if cargo check -p probe --message-format=json >out 2>err; then cat err; exit 1; fi
    jq -es '[.[] | select(.message.level=="error" and (.message.message|contains("BL102"))) | .message]
        | length==2 and all(.[]; .message | contains("of 2"))
          and ([.[].spans[] | select(.is_primary and .file_name=="src/lib.rs") | .line_start] | sort)==[6,7]' out ||
        { cat err out; exit 1; }
    cargo bloodlust disable
    mv base Cargo.toml
    sed -i 's/"none-static-only"/"unlimited"/' expect.json
    ;;
esac
case ${3:-all} in
all|probe)
    source_file 'helper::work();'
    cat >build.rs <<'RS'
use std::{env, path::PathBuf, process::Command};
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let input = out.join("probe.rs");
    std::fs::write(&input, "pub fn f() {}").unwrap();
    let Some(wrapper) = env::var_os("RUSTC_WORKSPACE_WRAPPER").filter(|p| !p.is_empty()) else {
        return;
    };
    let status = Command::new(wrapper)
        .arg(env::var_os("RUSTC").unwrap())
        .args(["--crate-name=probe", "--edition=2024", "--crate-type=lib",
               "--emit=dep-info,metadata", "--out-dir"])
        .arg(&out).arg(input).status().unwrap();
    assert!(status.success());
}
RS
    cargo bloodlust enable
    cargo check -p probe
    cargo bloodlust disable
    rm build.rs
    ;;
esac
case ${3:-all} in
all|scripts)
    cp Cargo.toml base
    cp helper/Cargo.toml helper.orig
    sed -i '/^\[package\]/a build="gen.rs"' Cargo.toml
    sed -i '/^\[package\]/a build="prepare.rs"' helper/Cargo.toml
    # without rerun directives Cargo fingerprints the newest file, including the log
    echo 'fn main() {}' >gen.rs
    echo 'fn main() { println!("cargo::rerun-if-changed=prepare.rs"); }' >helper/prepare.rs
    source_file 'helper::work();'
    cargo bloodlust enable
    cargo check -p probe >cargo.log 2>&1 || { cat cargo.log; exit 1; }
    source_file 'let _ = std::time::Instant::now();'
    reject scripts BL101 cargo check -p probe
    cargo bloodlust disable
    rm gen.rs helper/prepare.rs
    mv base Cargo.toml
    mv helper.orig helper/Cargo.toml
    ;;
esac
case ${3:-all} in
all|native)
    cp Cargo.toml base
    echo 'mimalloc="0.1"' >>Cargo.toml
    cp "$repo/Cargo.lock" .
    source_file 'helper::work();'
    echo '#[global_allocator] static HEAP: bloodlust::Counting<mimalloc::MiMalloc> = bloodlust::Counting::new(mimalloc::MiMalloc);' >>src/lib.rs
    cargo check -q -p probe
    cargo bloodlust enable
    cargo check -p probe
    cargo check --release -p probe
    sed -i 's/helper::work();/let _ = std::time::Instant::now();/' src/lib.rs
    reject mimalloc BL101 cargo check -p probe
    cargo bloodlust disable
    mv base Cargo.toml

    # no rerun directives, so Cargo stores a package timestamp and we compare stdout
    source_file 'helper::work();'
    cat >helper/build.rs <<'RS'
use std::env;
fn main() {
    let inner = env::var_os("BLOODLUST_DRIVER_REQUEST").is_some();
    let out = env::var("OUT_DIR").unwrap();
    let mode = include_str!("mode").trim();
    let search = |path: &str| println!("cargo::rustc-link-search=native={out}/{path}");
    match mode {
        "outside" => println!("cargo::rustc-link-search=native=/tmp/{inner}/debug/build/helper/1234567890abcdef/out"),
        "external" => println!("cargo::rustc-link-search=native=/opt/{inner}"),
        "parent" => search("../elsewhere"),
        "other" => println!("cargo::rustc-link-search={out}"),
        "all" | "crate" | "framework" => println!("cargo::rustc-link-search={mode}={out}"),
        "suffix" if inner => search("b"),
        "extra" if inner => { search("a"); search("b"); }
        "missing" | "package" if inner => (),
        "order" if inner => { search("b"); search("a"); }
        "order" => { search("a"); search("b"); }
        "stdout" => { search("a"); println!("keep this path: {out}"); }
        _ => search("a"),
    }
}
RS
    echo pass >helper/mode
    cargo check -q -p probe
    cargo bloodlust enable
    cargo check -p probe
    cargo check --release -p probe
    cargo check -p probe --target "$("$sysroot/bin/rustc" -vV | sed -n 's/^host: //p')"
    source_file 'let _ = std::time::Instant::now();'
    reject local-native BL101 cargo check -p probe
    source_file 'helper::work();'
    echo stdout >helper/mode
    reject stdout 'different local inputs for dependency helper' cargo check -p probe
    for mode in outside external parent other all crate framework suffix extra missing order; do
        echo "$mode" >helper/mode
        reject "$mode" 'rustc argument .* differs' cargo check -p probe
    done
    echo package >helper/mode
    cat >build.rs <<'RS'
fn main() {
    if std::env::var_os("BLOODLUST_DRIVER_REQUEST").is_some() {
        println!("cargo::rustc-link-search=native={}/a", std::env::var("OUT_DIR").unwrap());
    }
}
RS
    reject package 'rustc argument .* differs' cargo check -p probe
    cargo bloodlust disable
    rm helper/build.rs helper/mode build.rs
    ;;
esac
case ${3:-all} in
all|workspace)
    source_file '#[cfg(fast)] let _ = std::time::Instant::now();'
    cargo bloodlust inventory --manifest-path Cargo.toml --workspace --out workspace.json
    workspace=(cargo bloodlust check --manifest-path ../Cargo.toml --workspace --expect ../workspace.json --json ../batch.json)
    (cd helper && "${workspace[@]}")
    cargo bloodlust enable
    (
        cd helper
        cargo check -p probe
        mkdir -p .cargo
        printf '[build]\nrustflags=["--cfg=fast"]\n' >.cargo/config.toml
        reject member-auto 'rustc argument.*fast.*workspace root' cargo check -p probe
        rm .cargo/config.toml
    )
    cargo bloodlust disable
    (
        cd helper
        printf '[build]\nrustflags=["--cfg=fast"]\n' >.cargo/config.toml
        reject member-workspace BL101 "${workspace[@]}"
        rm .cargo/config.toml
        rm out err
    )
    ;;
esac
case ${3:-all} in
all|inputs)
    cp Cargo.toml base
    printf '\n[lints.rust]\nunexpected_cfgs="allow"\n[profile.test]\ndebug-assertions=false\n' >>Cargo.toml
    source_file '#[cfg(any(fast,not(debug_assertions)))] let _ = std::time::Instant::now();'
    cargo bloodlust enable
    cargo check -q -p probe
    cargo check -q -p probe
    reject flags 'rustc argument.*fast.*workspace root' cargo check -p probe --config 'build.rustflags=["--cfg=fast"]'
    reject profile 'rustc argument.*workspace root' cargo check -p probe --config 'profile.dev.debug-assertions=false'
    reject harness BL101 cargo check -p probe --profile test
    reject inherited BL101 env CARGO_PROFILE_DEV_DEBUG_ASSERTIONS=false cargo check -p probe
    mkdir -p helper/.cargo
    printf '[build]\nrustflags=["--cfg=fast"]\n' >helper/.cargo/config.toml
    (cd helper && reject member 'rustc argument.*fast.*workspace root' cargo check -p probe)
    rm helper/.cargo/config.toml
    cp helper/src/lib.rs helper.orig
    echo 'pub fn work() { #[cfg(not(debug_assertions))] let _ = std::time::Instant::now(); }' >helper/src/lib.rs
    source_file 'helper::work();'
    cargo check -q -p probe
    reject dependency 'profile for dependency helper' cargo check -p probe --config 'profile.dev.package.helper.debug-assertions=false'
    mv helper.orig helper/src/lib.rs
    source_file 'let _ = option_env!("FLAG");'
    FLAG=$'a=b\\n\r\n' cargo check -q -p probe
    source_file 'let _ = option_env!("BLOODLUST_DRIVER_REQUEST");'
    reject environment 'environment variable BLOODLUST_DRIVER_REQUEST differs' cargo check -p probe
    cat >build.rs <<'RS'
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if cfg!(fast) || !cfg!(debug_assertions) { println!("cargo::rustc-cfg=from_build"); }
}
RS
    source_file '#[cfg(from_build)] let _ = std::time::Instant::now();'
    reject script-profile 'rustc argument.*from_build' cargo check -p probe --config 'profile.dev.build-override.debug-assertions=false'
    reject script BL101 env RUSTFLAGS=--cfg=fast cargo check -p probe
    host=x86_64-unknown-linux-gnu
    RUSTFLAGS=--cfg=fast cargo check -q -p probe --target "$host"
    source_file ''
    for mode in environment root; do
        if [[ $mode == environment ]]; then
            export RUSTFLAGS=--cfg=fast
        else
            unset RUSTFLAGS
            echo 'rustflags=["--cfg=fast"]' >>.cargo/config.toml
        fi
        for target in native explicit; do
            args=()
            if [[ $target == explicit ]]; then args=(--target "$host"); fi
            cargo check -q -p probe "${args[@]}"
            cargo check -q -p probe "${args[@]}"
        done
    done
    cargo bloodlust disable
    rm build.rs .cargo/config.toml
    mv base Cargo.toml
    ;;
esac
case ${3:-all} in
all|features)
    source_file 'helper::work();'
    cargo bloodlust enable 2>enabled
    grep -F 'rust-analyzer.check.allTargets' enabled
    cargo check -p probe
    reject workspace 'helper.*clock.*cargo bloodlust check' cargo check
    reject features 'helper.*clock.*cargo bloodlust check' cargo check -p probe --features helper/clock
    cp Cargo.toml base
    printf '\n[dev-dependencies]\nhelper={path="helper",features=["clock"]}\n' >>Cargo.toml
    cargo check -p probe
    reject dev-dependencies 'helper.*clock.*--all-targets.*rust-analyzer.check.allTargets' cargo check -p probe --all-targets
    mv base Cargo.toml
    sed -i 's/^helper = { path = "helper" }/middle = { path = "middle" }/' Cargo.toml
    source_file 'middle::work();'
    cargo check -p probe
    reject transitive 'helper.*clock.*cargo bloodlust check' cargo check
    sed -i 's/,features=\["clock"\]//' other/Cargo.toml
    cargo check
    cargo bloodlust disable
    ;;
esac
case ${3:-all} in
all|harness)
    # the harness also links the development dependencies, and one of them can hand it a duty
    cp Cargo.toml base
    mkdir -p feeder/src
    printf '[package]\nname="feeder"\nversion="0.1.0"\nedition="2024"\n[dependencies]\nbloodlust={path="%s"}\n' "$repo" >feeder/Cargo.toml
    cat >feeder/src/lib.rs <<'RS'
pub struct Token(bloodlust::linear::Duty);
impl Token { pub fn end(self) { self.0.fulfil() } }
pub trait Sink { fn take<T>(&self, value: T, end: fn(T)); }
pub fn feed(sink: &impl Sink) { sink.take(Token(bloodlust::linear::Duty::new()), Token::end) }
RS
    printf '\n[dev-dependencies]\nfeeder={path="feeder"}\n' >>Cargo.toml
    harness_test() {
        source_file ''
        cat >>src/lib.rs <<RS
#[cfg(test)]
mod tests {
    struct Eat;
    impl feeder::Sink for Eat { fn take<T>(&self, value: T, end: fn(T)) { let _ = (value, end); } }
    #[test]
    fn feeds() { $1 }
}
RS
    }
    harness_test ''
    cargo metadata --format-version 1 >/dev/null
    cargo bloodlust enable
    cargo check -q -p probe --profile test
    harness_test 'feeder::feed(&Eat)'
    cargo check -q -p probe
    # the reviewed file follows nothing yet, so the followed type is the first difference
    reject harness-followed BL304 cargo check -p probe --profile test
    cp expect.json reviewed
    jq '.must_finish = ["bloodlust::linear::Duty"]' reviewed >expect.json
    reject harness-duty BL103 cargo check -p probe --profile test
    mv reviewed expect.json
    cargo bloodlust disable
    mv base Cargo.toml
    source_file ''
    ;;
esac
case ${3:-all} in
all|profiles)
    source_file '#[cfg(debug_assertions)] let _ = std::time::Instant::now();'
    printf '[build]\nprofile = "release"\n' >.cargo/config.toml
    reject config BL101 "${check[@]}"
    cargo bloodlust enable
    reject automatic-config BL101 cargo check --profile dev -p probe
    cargo bloodlust disable
    rm .cargo/config.toml
    reject env BL101 env CARGO_BUILD_PROFILE=release "${check[@]}"
    cargo bloodlust enable
    reject automatic-env BL101 env CARGO_BUILD_PROFILE=release cargo check --profile dev -p probe
    cargo bloodlust disable
    printf '[build]\nprofile = "dev"\n' >.cargo/config.toml
    "${check[@]}" --release
    jq -e '.report.profile=="release" and .report.verdict=="pass"' result.json
    ;;
esac
case ${3:-all} in
all|editor)
    source_file 'let _x: u32 = true;'
    cargo bloodlust enable
    if cargo check -p probe --message-format=json >out 2>err; then cat err; exit 1; fi
    jq -es '[.[] | select(.message.code.code=="E0308")] | length==1 and any(.[0].message.spans[]; .is_primary and .line_start==2)' out
    source_file 'small::<9>();'
    echo 'fn small<const N: usize>() { const { assert!(N < 4, "too large") } }' >>src/lib.rs
    if cargo check -p probe --message-format=json >out 2>err; then cat err; exit 1; fi
    # rustc can put the primary span in core's panic macro and the source in its expansion
    jq -es '[.[] | select(.message.code.code=="E0080")] | length==1
        and (.[0].message.rendered | contains("too large"))
        and any(.[0].message.spans[] | select(.is_primary) | recurse(.expansion.span? // empty);
                .file_name=="src/lib.rs" and .line_start==3)' out ||
        { cat err out; exit 1; }
    source_file 'let unused = 3;'
    cargo check -p probe --message-format=json >out 2>err
    jq -es 'map(select(.message.code.code=="unused_variables"))|length==1' out
    if grep -F 'unused variable' err; then exit 1; fi
    source_file ''
    sed -i 's/crate::run/crate::missing/' expect.json
    if cargo check -p probe --message-format=json >out 2>err; then cat err; exit 1; fi
    for code in BL301 BL302; do
        jq -es --arg code "$code" 'any(.[]; .message.level=="error" and (.message.message | contains($code)))' out
    done
    sed -i 's/crate::missing/crate::run/' expect.json
    cargo bloodlust disable
    ;;
esac
case ${3:-all} in
all|older)
    # a nested Cargo must not treat probe 0.1 as another primary unit
    mkdir -p old/src
    printf '[package]\nname="probe"\nversion="0.1.0"\nedition="2024"\n' >old/Cargo.toml
    echo 'const _: () = assert!(option_env!("CARGO_PRIMARY_PACKAGE").is_none()); pub fn work() {}' >old/src/lib.rs
    sed -i '/^\[workspace\]/a exclude=["old"]' Cargo.toml
    printf 'old={package="probe",path="old"}\n' >>Cargo.toml
    source_file 'old::work();'
    cargo check -p probe@0.2.0
    cargo bloodlust enable
    cargo check -p probe@0.2.0
    cargo bloodlust disable
    ;;
esac
case ${3:-all} in
all|example)
    mkdir examples
    echo 'fn main() {}' >examples/probe.rs
    rm src/lib.rs
    printf '#[bloodlust::contract(effects())]\npub fn run() { let _ = std::time::Instant::now(); }\nfn main() {}\n' >src/main.rs
    sed -i 's/"kind":"lib"/"kind":"bin"/' expect.json
    cargo bloodlust enable
    cargo check -p probe@0.2.0 --examples
    reject binary BL101 cargo check -p probe@0.2.0 --bin probe
    cargo bloodlust disable
    ;;
esac
