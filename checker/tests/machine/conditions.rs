//! Compare conditional answers with every byte input of the shipped functions

use std::{fmt::Write, fs, process::Command};

use bloodlust_checker::machine::{BuildReport, PanicJudgment};
use serde_json::{Value, json};

use super::{AGENT, EXPECT, Request, verify};
use crate::harness::{Consumer, Profile};

/// One program with equal function names, argument names, conditions and panic messages
/// across modules. Some calls fail in another function with the very same guard
fn generate(consumer: &Consumer, failures: bool) -> Vec<(String, u8, bool)> {
    let mut inventory: Value =
        serde_json::from_slice(&fs::read(consumer.fixtures().join(EXPECT)).unwrap()).unwrap();
    let mut functions = String::new();
    let mut calls = String::new();
    let mut cases = Vec::new();
    let mut roots = Vec::new();
    for k in [1, 2, 7, 63, 128, 253] {
        let condition = format!("n + {k} > {k}");
        for (kind, body) in [
            ("first", "n".to_owned()),
            ("second", "n".to_owned()),
            ("nested", format!("super::first{k}::trial(0)")),
            ("assertion", "assert!(n != 1); n".to_owned()),
        ] {
            let safe = matches!(kind, "first" | "second");
            if !safe && !failures {
                continue;
            }
            let module = format!("{kind}{k}");
            let path = format!("crate::{module}::trial");
            writeln!(
                functions,
                "mod {module} {{
                #[bloodlust::contract(effects(), no_panic(if_valid), requires({condition}))]
                pub fn trial(n: u8) -> u8 {{ {body} }}
            }}"
            )
            .unwrap();
            writeln!(calls, "probe({module}::trial);").unwrap();
            roots.push(json!({
                "path":path, "effects":[], "allocation":{"kind":"unlimited"},
                "clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":condition}]
            }));
            cases.push((path, k, safe));
        }
    }
    inventory["targets"][0]["roots"] = json!(roots);
    consumer.write(EXPECT, &inventory.to_string());
    consumer.write(
        AGENT,
        &format!(
            r#"
        use std::sync::atomic::{{AtomicBool, Ordering}};
        static STARTED: AtomicBool = AtomicBool::new(false);
        {functions}
        fn probe(f: fn(u8) -> u8) {{
            let mut line = String::new();
            for n in 0..=255 {{
                let _ = std::panic::catch_unwind(|| std::hint::black_box(f)(n));
                line.push(if STARTED.swap(false, Ordering::Relaxed) {{ '!' }} else {{ '.' }});
            }}
            println!("{{line}}");
        }}
        fn main() {{
            std::panic::set_hook(Box::new(|_| STARTED.store(true, Ordering::Relaxed)));
            {calls}
        }}
    "#
        ),
    );
    cases
}

#[test]
fn if_valid_generated_calls_keep_the_guard_and_exclude_only_its_failure() {
    let consumer = Consumer::new("guard-programs");
    consumer.edit(
        "Cargo.toml",
        "[workspace.package]",
        "[profile.small]\ninherits = \"release\"\nlto = true\nstrip = true\n\n[workspace.package]",
    );
    for failures in [false, true] {
        let cases = generate(&consumer, failures);
        for request in [
            Request::agent(Profile::Release, "release.json"),
            Request {
                profile: (&["--profile", "small"], "small"),
                ..Request::agent(Profile::Release, "small.json")
            },
        ] {
            let built = request.run(&consumer);
            let status = Some(i32::from(failures));
            assert_eq!(built.status, status, "{}", built.stderr);
            let verdict = if failures { "fail" } else { "conditional" };
            assert_eq!(built.result["report"]["verdict"], verdict);
            let (verified, text) = verify(&consumer, &built.program, &built.json);
            assert_eq!(verified, status, "{text}");
            assert!(text.contains(&format!("result: {verdict},")), "{text}");

            let output = Command::new(&built.program).env_clear().output().unwrap();
            assert!(output.status.success(), "{output:?}");
            let trace = String::from_utf8(output.stdout).unwrap();
            let report = built.report();
            assert_eq!(report.panics().count(), cases.len());
            assert_eq!(trace.lines().count(), cases.len());
            for ((path, k, safe), line) in cases.iter().zip(trace.lines()) {
                let root = report
                    .panics()
                    .find(|root| root.path().as_str() == path)
                    .unwrap();
                let expected = if *safe {
                    PanicJudgment::Conditional
                } else {
                    PanicJudgment::Finding
                };
                assert_eq!(root.outcome(), expected, "{path} {root:?}");
                assert_eq!(line.len(), 256);
                for (n, observed) in (0u8..=255).zip(line.bytes()) {
                    let valid = n != 0 && n <= 255 - k;
                    let panic = !valid || path.contains("nested") || (!safe && n == 1);
                    assert_eq!(observed, if panic { b'!' } else { b'.' }, "{path}({n})");
                    if valid && root.outcome() == PanicJudgment::Conditional {
                        assert_eq!(observed, b'.', "{path}({n})");
                    }
                }
            }
            if !failures {
                let mut changed = built.result.clone();
                let target = &mut changed["report"]["targets"][0];
                let first = &mut target["panics"][0];
                assert_eq!(first["answer"]["caller"], "satisfy-requires");
                first["answer"]["witness"] = json!("(n = 0)");
                assert!(serde_json::from_value::<BuildReport>(changed.clone()).is_err());
                let target = &mut changed["report"]["targets"][0];
                let path = target["panics"][0]["path"].as_str().unwrap().to_owned();
                target["build"]["input_guards"][path]["witness"] = json!("(n = 0)");
                let forged = consumer.path("changed.json");
                fs::write(&forged, changed.to_string()).unwrap();
                assert_eq!(verify(&consumer, &built.program, &forged).0, Some(2));
                let mut changed = built.result.clone();
                let first = &mut changed["report"]["targets"][0]["panics"][0];
                first["answer"] = json!({"kind":"absent"});
                first["outcome"] = json!("pass");
                assert!(serde_json::from_value::<BuildReport>(changed).is_err());
            }
        }
    }
}

#[test]
fn if_valid_handles_clauses_everyday_methods_search_order_and_reentry() {
    let consumer = Consumer::new("if-valid-followup");
    let mut inventory: Value =
        serde_json::from_slice(&fs::read(consumer.fixtures().join(EXPECT)).unwrap()).unwrap();
    inventory["targets"][0]["roots"] = json!([
        {"path":"crate::det_valid","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"deterministic"},{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]},
        {"path":"crate::sat_add","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]},
        {"path":"crate::rot_left","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]},
        {"path":"crate::ones","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]},
        {"path":"crate::lz","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]},
        {"path":"crate::min_val","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]},
        {"path":"crate::fold_sum","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]},
        {"path":"crate::helped","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0 && xs.len() > 2 && i < 5"}]},
        {"path":"crate::too_many","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"a > 0"}]},
        {"path":"crate::{impl#0 Holder}::method","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]}
    ]);
    consumer.write(EXPECT, &inventory.to_string());
    consumer.write(
        AGENT,
        r#"
        use bloodlust::contract;
        use std::hint::black_box;

        #[contract(effects(), deterministic, no_panic(if_valid), requires(n > 0))]
        fn det_valid(n: u8) -> u8 { n }

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn sat_add(n: u8) -> u8 { n.saturating_add(1) }

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn rot_left(n: u8) -> u8 { n.rotate_left(1) }

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn ones(n: u8) -> u32 { n.count_ones() }

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn lz(n: u8) -> u32 { n.leading_zeros() }

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn min_val(n: u8) -> u8 { n.min(10) }

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn fold_sum(n: u8) -> u8 { [n, 1, 2].iter().fold(0u8, |a, &b| a.wrapping_add(b)) }

        #[contract(effects(), no_panic(if_valid), requires(n > 0 && xs.len() > 2 && i < 5))]
        fn helped(n: u8, xs: &[u8], i: i128) -> u8 { n.wrapping_add(xs.len() as u8).wrapping_add(i as u8) }

        #[contract(effects(), no_panic(if_valid), requires(a > 0))]
        fn too_many(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8, g: u8, h: u8, ninth: u8) -> u8 {
            a.wrapping_add(b).wrapping_add(c).wrapping_add(d).wrapping_add(e)
                .wrapping_add(f).wrapping_add(g).wrapping_add(h).wrapping_add(ninth)
        }

        struct Holder(u8);
        impl Holder {
            #[contract(effects(), no_panic(if_valid), requires(n > 0))]
            fn method(&self, n: u8) -> u8 { self.0.wrapping_add(n) }
        }

        fn main() {
            let h = Holder(1);
            black_box((
                det_valid(1), sat_add(1), rot_left(1), ones(1), lz(1),
                min_val(1), fold_sum(1), helped(1, &[1, 2, 3], 0),
                too_many(1, 0, 0, 0, 0, 0, 0, 0, 0), h.method(1),
            ));
        }
        "#,
    );
    let built = Request::agent(Profile::Release, "followup.json").run(&consumer);
    assert_eq!(built.status, Some(1), "{}", built.stderr);
    for path in [
        "crate::det_valid",
        "crate::sat_add",
        "crate::rot_left",
        "crate::ones",
        "crate::lz",
        "crate::min_val",
        "crate::fold_sum",
        "crate::helped",
    ] {
        let (outcome, detail) = built.panic("packet-agent", path);
        assert_eq!(outcome, PanicJudgment::Conditional, "{path} {detail}");
    }
    let (outcome, detail) = built.panic("packet-agent", "crate::too_many");
    assert_eq!(outcome, PanicJudgment::Unknown, "{detail}");
    assert!(
        detail.contains("UnsupportedParameter(\"ninth\")"),
        "{detail}"
    );
    let (outcome, detail) = built.panic("packet-agent", "crate::{impl#0 Holder}::method");
    assert_eq!(outcome, PanicJudgment::Unknown, "{detail}");
    assert!(
        detail.contains("UnsupportedParameter(\"self\")"),
        "{detail}"
    );
}

#[test]
fn if_valid_refuses_fixed_symbol_reentry_and_memcmp_inlining() {
    let consumer = Consumer::new("if-valid-reentry");
    let mut inventory: Value =
        serde_json::from_slice(&fs::read(consumer.fixtures().join(EXPECT)).unwrap()).unwrap();
    inventory["targets"][0]["roots"] = json!([
        {"path":"crate::trial","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]}
    ]);
    consumer.write(EXPECT, &inventory.to_string());
    consumer.write(
        AGENT,
        r#"
        use bloodlust::contract;
        use std::hint::black_box;
        use std::sync::atomic::{AtomicBool, Ordering};

        static ARMED: AtomicBool = AtomicBool::new(true);

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
            if n == 8 && ARMED.swap(false, Ordering::Relaxed) {
                black_box(trial(black_box(0)));
            }
            let mut i = 0;
            while i < n {
                let x = unsafe { *a.add(i) };
                let y = unsafe { *b.add(i) };
                if x != y {
                    return i32::from(x) - i32::from(y);
                }
                i += 1;
            }
            0
        }

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn trial(n: u8) -> u8 {
            let a = [n; 8];
            let b = [1u8; 8];
            if black_box(&a[..]) == black_box(&b[..]) { n } else { 1 }
        }

        fn main() {
            black_box(trial(1));
        }
        "#,
    );
    let built = Request::agent(Profile::Release, "reentry.json").run(&consumer);
    assert_eq!(built.status, Some(1), "{}", built.stderr);
    let (outcome, detail) = built.panic("packet-agent", "crate::trial");
    assert_eq!(outcome, PanicJudgment::Unknown, "{detail}");
    assert!(detail.contains("FixedFunction("), "{detail}");
    let (verified, text) = verify(&consumer, &built.program, &built.json);
    assert_eq!(verified, Some(1), "{text}");
}

#[test]
fn if_valid_global_asm_reentry_is_refused() {
    for (name, asm_body, rust_body) in [
        (
            "asm-call",
            r#"
            .globl memset
            .type memset, @function
            memset:
                push rax
                xor edi, edi
                call {entry}
                pop rax
                ret
            "#,
            "let a = [n; 4096]; black_box(&a)[usize::from(n)]",
        ),
        (
            "asm-jmp",
            r#"
            .globl memset
            .type memset, @function
            memset:
                xor edi, edi
                jmp {entry}
            "#,
            "let a = [n; 4096]; black_box(&a)[usize::from(n)]",
        ),
    ] {
        let consumer = Consumer::new(&format!("if-valid-{name}"));
        let mut inventory: Value =
            serde_json::from_slice(&fs::read(consumer.fixtures().join(EXPECT)).unwrap()).unwrap();
        inventory["targets"][0]["roots"] = json!([
            {"path":"crate::trial","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]}
        ]);
        consumer.write(EXPECT, &inventory.to_string());
        consumer.write(
            AGENT,
            &format!(
                r#"
                use bloodlust::contract;
                use std::arch::global_asm;
                use std::hint::black_box;

                global_asm!(
                    "{asm}",
                    entry = sym trial,
                );

                #[contract(effects(), no_panic(if_valid), requires(n > 0))]
                fn trial(n: u8) -> u8 {{
                    {rust_body}
                }}

                fn main() {{
                    black_box(trial(1));
                }}
                "#,
                asm = asm_body.replace('\n', "\\n"),
            ),
        );
        let built = Request::agent(Profile::Release, "asm.json").run(&consumer);
        assert_eq!(built.status, Some(1), "{name}\n{}", built.stderr);
        let (outcome, detail) = built.panic("packet-agent", "crate::trial");
        assert_eq!(outcome, PanicJudgment::Unknown, "{name} {detail}");
        assert!(detail.contains("Reentry"), "{name} {detail}");
        let (verified, text) = verify(&consumer, &built.program, &built.json);
        assert_eq!(verified, Some(1), "{name} {text}");
    }
}

#[test]
fn if_valid_program_rule_positive_and_negative_controls() {
    // Positive controls: #[no_mangle] static and #[global_allocator] do NOT trigger FixedFunction
    let pos = Consumer::new("if-valid-pos-controls");
    let mut inventory: Value =
        serde_json::from_slice(&fs::read(pos.fixtures().join(EXPECT)).unwrap()).unwrap();
    inventory["targets"][0]["roots"] = json!([
        {"path":"crate::ok","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]}
    ]);
    pos.write(EXPECT, &inventory.to_string());
    pos.write(
        AGENT,
        r#"
        use bloodlust::contract;
        use std::alloc::System;
        use std::hint::black_box;

        #[global_allocator]
        static ALLOC: System = System;

        #[unsafe(no_mangle)]
        pub static MARKER: u8 = 42;

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn ok(n: u8) -> u8 { n }

        fn main() {
            black_box((ok(1), MARKER));
        }
        "#,
    );
    let built = Request::agent(Profile::Release, "pos.json").run(&pos);
    assert_eq!(built.status, Some(0), "{}", built.stderr);
    let (outcome, detail) = built.panic("packet-agent", "crate::ok");
    assert_eq!(outcome, PanicJudgment::Conditional, "{detail}");

    // Negative controls: export_name, no_mangle in dependency, dev and lto = "fat"
    let neg = Consumer::new("if-valid-neg-controls");
    neg.edit(
        "Cargo.toml",
        "[workspace.package]",
        "[profile.fat]\ninherits = \"release\"\nlto = \"fat\"\n\n[workspace.package]",
    );
    neg.write(EXPECT, &inventory.to_string());
    neg.write(
        AGENT,
        r#"
        use bloodlust::contract;
        use std::hint::black_box;

        #[unsafe(export_name = "__udivti3")]
        pub extern "C" fn custom_div(a: u128, b: u128) -> u128 { a.wrapping_add(b) }

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn ok(n: u8) -> u8 { n }

        fn main() {
            black_box((ok(1), custom_div(1, 1)));
        }
        "#,
    );
    for request in [
        Request::agent(Profile::Dev, "dev.json"),
        Request::agent(Profile::Release, "rel.json"),
        Request {
            profile: (&["--profile", "fat"], "fat"),
            ..Request::agent(Profile::Release, "fat.json")
        },
    ] {
        let built = request.run(&neg);
        assert_eq!(built.status, Some(1), "{}", built.stderr);
        let (outcome, detail) = built.panic("packet-agent", "crate::ok");
        assert_eq!(outcome, PanicJudgment::Unknown, "{detail}");
        assert!(detail.contains("FixedFunction("), "{detail}");
        let (verified, text) = verify(&neg, &built.program, &built.json);
        assert_eq!(verified, Some(1), "{text}");
    }
}

#[test]
fn if_valid_all_twelve_everyday_bodies_and_clause_matrix() {
    let consumer = Consumer::new("if-valid-everyday");
    let mut inventory: Value =
        serde_json::from_slice(&fs::read(consumer.fixtures().join(EXPECT)).unwrap()).unwrap();
    let pairs = [
        "wrap", "checked", "sat", "rot", "ones", "lead", "min", "get", "for", "range", "fold",
        "first",
    ];
    let mut roots = Vec::new();
    for name in pairs {
        roots.push(json!({
            "path": format!("crate::v_{name}"),
            "effects": [],
            "allocation": {"kind": "unlimited"},
            "clauses": [{"kind": "no-panic-if-valid"}, {"kind": "requires", "text": "n > 0"}]
        }));
        roots.push(json!({
            "path": format!("crate::a_{name}"),
            "effects": [],
            "allocation": {"kind": "unlimited"},
            "clauses": [{"kind": "no-panic"}]
        }));
    }
    roots.push(json!({
        "path": "crate::with_clauses",
        "effects": [],
        "allocation": {"kind": "none-static-only"},
        "clauses": [
            {"kind": "no-block"},
            {"kind": "deterministic"},
            {"kind": "no-panic-if-valid"},
            {"kind": "requires", "text": "n > 0"},
            {"kind": "ensures", "text": "| r | r > 0"}
        ]
    }));
    roots.push(json!({
        "path": "crate::tracked",
        "effects": [],
        "allocation": {"kind": "unlimited"},
        "clauses": [{"kind": "no-panic-if-valid"}, {"kind": "requires", "text": "n > 0"}]
    }));
    inventory["targets"][0]["roots"] = json!(roots);
    consumer.write(EXPECT, &inventory.to_string());
    consumer.write(
        AGENT,
        r#"
        #![deny(warnings)]
        use bloodlust::contract;
        use std::hint::black_box;

        macro_rules! pair { ($($a:ident $b:ident ($($p:ident: $t:ty),*) $body:block)*) => { $(
            #[contract(effects(), requires(n > 0), no_panic(if_valid))] fn $a($($p: $t),*) -> u32 $body
            #[contract(effects(), no_panic)] fn $b($($p: $t),*) -> u32 $body
        )* } }
        pair! {
            v_wrap a_wrap (n: u32) { n.wrapping_add(7) }
            v_checked a_checked (n: u32) { n.checked_add(7).unwrap_or(0) }
            v_sat a_sat (n: u32) { n.saturating_add(7) }
            v_rot a_rot (n: u32) { n.rotate_left(3) }
            v_ones a_ones (n: u32) { n.count_ones() }
            v_lead a_lead (n: u32) { n.leading_zeros() }
            v_min a_min (n: u32) { n.min(9) }
            v_get a_get (xs: &[u32], n: u32) { xs.get(n as usize).copied().unwrap_or(0) }
            v_for a_for (xs: &[u32], n: u32) { let mut s = n; for x in xs { s ^= x; } s }
            v_range a_range (n: u32) { let mut s = n; for x in 0..n { s ^= x; } s }
            v_fold a_fold (xs: &[u32], n: u32) { xs.iter().fold(n, |a, b| a ^ b) }
            v_first a_first (xs: &[u32], n: u32) { xs.first().map_or(n, |x| x ^ n) }
        }

        #[contract(effects(), no_alloc, no_block, deterministic, requires(n > 0), ensures(|r| r > 0), no_panic(if_valid))]
        fn with_clauses(n: u32) -> u32 { n }

        #[track_caller]
        #[contract(effects(), requires(n > 0), no_panic(if_valid))]
        fn tracked(n: u32) -> u32 { n }

        fn main() {
            let n = black_box(3);
            let xs = black_box(&[1u32, 2, 3][..]);
            black_box(
                v_wrap(n) ^ a_wrap(n) ^ v_checked(n) ^ a_checked(n) ^ v_sat(n) ^ a_sat(n)
                ^ v_rot(n) ^ a_rot(n) ^ v_ones(n) ^ a_ones(n) ^ v_lead(n) ^ a_lead(n)
                ^ v_min(n) ^ a_min(n) ^ v_get(xs, n) ^ a_get(xs, n) ^ v_for(xs, n) ^ a_for(xs, n)
                ^ v_range(n) ^ a_range(n) ^ v_fold(xs, n) ^ a_fold(xs, n) ^ v_first(xs, n) ^ a_first(xs, n)
                ^ with_clauses(n) ^ tracked(n)
            );
        }
        "#,
    );
    let built = Request::agent(Profile::Release, "everyday.json").run(&consumer);
    assert_eq!(built.status, Some(0), "{}", built.stderr);
    for name in pairs {
        let (v_out, v_det) = built.panic("packet-agent", &format!("crate::v_{name}"));
        assert_eq!(v_out, PanicJudgment::Conditional, "v_{name} {v_det}");
        let (a_out, a_det) = built.panic("packet-agent", &format!("crate::a_{name}"));
        assert_eq!(a_out, PanicJudgment::Pass, "a_{name} {a_det}");
    }
    for path in ["crate::with_clauses", "crate::tracked"] {
        let (out, det) = built.panic("packet-agent", path);
        assert_eq!(out, PanicJudgment::Conditional, "{path} {det}");
    }
}

#[test]
fn if_valid_dependency_memset_with_chain_is_refused() {
    let consumer = Consumer::new("if-valid-dep-memset");
    consumer.edit(
        "packet-codec/src/lib.rs",
        "/// Appends the checksum",
        r#"
#[inline(never)]
pub fn relay(n: usize) -> usize { n }

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut u8, val: i32, n: usize) -> *mut u8 {
    let limit = relay(n);
    let mut i = 0;
    while i < limit {
        unsafe { *dst.add(i) = val as u8 };
        i += 1;
    }
    dst
}

/// Appends the checksum"#,
    );
    let mut inventory: Value =
        serde_json::from_slice(&fs::read(consumer.fixtures().join(EXPECT)).unwrap()).unwrap();
    inventory["targets"][0]["roots"] = json!([
        {"path":"crate::ok","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]}
    ]);
    consumer.write(EXPECT, &inventory.to_string());
    consumer.write(
        AGENT,
        r#"
        use bloodlust::contract;
        use std::hint::black_box;

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn ok(n: u8) -> u8 { n }

        fn main() {
            black_box((packet_codec::relay(1), ok(1)));
        }
        "#,
    );
    let built = Request::agent(Profile::Release, "dep.json").run(&consumer);
    assert_eq!(built.status, Some(1), "{}", built.stderr);
    let (outcome, detail) = built.panic("packet-agent", "crate::ok");
    assert_eq!(outcome, PanicJudgment::Unknown, "{detail}");
    assert!(
        detail.contains("FixedFunction(\"packet_codec::memset\")"),
        "{detail}"
    );
    let (verified, text) = verify(&consumer, &built.program, &built.json);
    assert_eq!(verified, Some(1), "{text}");
}

#[test]
fn if_valid_remaining_clauses_and_duty() {
    let consumer = Consumer::new("if-valid-clauses-duty");
    let mut inventory: Value =
        serde_json::from_slice(&fs::read(consumer.fixtures().join(EXPECT)).unwrap()).unwrap();
    inventory["targets"][0]["must_finish"] = json!(["bloodlust::linear::Duty"]);
    inventory["targets"][0]["roots"] = json!([
        {
            "path": "crate::with_alloc_budget",
            "effects": [],
            "allocation": {"kind": "limited", "allocations": 4},
            "clauses": [{"kind": "no-panic-if-valid"}, {"kind": "requires", "text": "n > 0"}]
        },
        {
            "path": "crate::with_copies",
            "effects": [],
            "allocation": {"kind": "unlimited"},
            "clauses": [
                {"kind": "copies", "limit": 0},
                {"kind": "no-panic-if-valid"},
                {"kind": "requires", "text": "n > 0"}
            ]
        },
        {
            "path": "crate::with_stack",
            "effects": [],
            "allocation": {"kind": "unlimited"},
            "clauses": [
                {"kind": "stack", "limit": 4096},
                {"kind": "no-panic-if-valid"},
                {"kind": "requires", "text": "n > 0"}
            ]
        }
    ]);
    consumer.write(EXPECT, &inventory.to_string());
    consumer.write(
        AGENT,
        r#"
        use bloodlust::contract;
        use std::hint::black_box;

        #[contract(effects(), budget(allocations = 4, runtime), no_panic(if_valid), requires(n > 0))]
        fn with_alloc_budget(n: u8) -> u8 { n }

        #[contract(effects(), budget(copies = 0), no_panic(if_valid), requires(n > 0))]
        fn with_copies(n: u8) -> u8 { n }

        #[contract(effects(), budget(stack = 4096), no_panic(if_valid), requires(n > 0))]
        fn with_stack(n: u8) -> u8 { n }

        fn main() {
            bloodlust::linear::Duty::new().fulfil();
            black_box((with_alloc_budget(1), with_copies(1), with_stack(1)));
        }
        "#,
    );
    let built = Request::agent(Profile::Release, "clauses.json").run(&consumer);
    assert_eq!(built.status, Some(1), "{}", built.stderr);
    // the guard of a run-time budget panics, which counts even though its drop stays open
    let (out, det) = built.panic("packet-agent", "crate::with_alloc_budget");
    assert_eq!(out, PanicJudgment::Finding, "{det}");
    assert!(det.contains("BudgetGuard"), "{det}");
    let (out, det) = built.panic("packet-agent", "crate::with_copies");
    assert_eq!(out, PanicJudgment::Conditional, "{det}");
    let (out, det) = built.panic("packet-agent", "crate::with_stack");
    assert_eq!(out, PanicJudgment::Conditional, "{det}");
}

#[test]
fn if_valid_failure_addresses_with_icf_all() {
    let consumer = Consumer::new("if-valid-icf");
    let mut inventory: Value =
        serde_json::from_slice(&fs::read(consumer.fixtures().join(EXPECT)).unwrap()).unwrap();
    inventory["targets"][0]["roots"] = json!([
        {"path":"crate::first","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]},
        {"path":"crate::second","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]},
        {"path":"crate::bad","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]}
    ]);
    consumer.write(EXPECT, &inventory.to_string());
    consumer.write(
        AGENT,
        r#"
        use bloodlust::contract;
        use std::hint::black_box;

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn first(n: u8) -> u8 { n }

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn second(n: u8) -> u8 { n }

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn bad(n: u8) -> u8 { assert!(n != 1); n }

        fn main() {
            black_box((first(1), second(1), bad(2)));
        }
        "#,
    );
    let built = Request {
        vars: &[(
            "RUSTFLAGS",
            "-Clink-arg=-fuse-ld=lld -Clink-arg=-Wl,--icf=all",
        )],
        ..Request::agent(Profile::Release, "icf.json")
    }
    .run(&consumer);
    assert_eq!(built.status, Some(1), "{}", built.stderr);
    let (bad_out, bad_det) = built.panic("packet-agent", "crate::bad");
    assert_eq!(bad_out, PanicJudgment::Finding, "{bad_det}");
    for path in ["crate::first", "crate::second"] {
        let (out, det) = built.panic("packet-agent", path);
        assert!(
            out == PanicJudgment::Conditional
                || (out == PanicJudgment::Unknown && det.contains("SharedGuard")),
            "{path} {out:?} {det}"
        );
    }
}

#[test]
fn if_valid_core_panic_helpers_are_conditional_when_elided_and_findings_when_kept() {
    let consumer = Consumer::new("if-valid-core-helpers");
    consumer.edit(
        "Cargo.toml",
        "[workspace.package]",
        "[profile.fat]\ninherits = \"release\"\nlto = \"fat\"\n\n[workspace.package]",
    );
    let mut inventory: Value =
        serde_json::from_slice(&fs::read(consumer.fixtures().join(EXPECT)).unwrap()).unwrap();
    inventory["targets"][0]["roots"] = json!([
        {"path":"crate::try_u8","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n < 256"}]},
        {"path":"crate::slice_prefix","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"k <= xs.len()"}]},
        {"path":"crate::log2","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]},
        {"path":"crate::arr4","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"xs.len() == 4"}]},
        {"path":"crate::unreach","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n < 10"}]},
        {"path":"crate::uncovered_try","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]},
        {"path":"crate::local_diverge","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]}
    ]);
    consumer.write(EXPECT, &inventory.to_string());
    consumer.write(
        AGENT,
        r#"
        use bloodlust::contract;
        use std::hint::black_box;

        #[contract(effects(), no_panic(if_valid), requires(n < 256))]
        fn try_u8(n: u32) -> u8 { u8::try_from(n).unwrap() }

        #[contract(effects(), no_panic(if_valid), requires(k <= xs.len()))]
        fn slice_prefix(xs: &[u8], k: usize) -> usize { xs[..k].len() }

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn log2(n: u32) -> u32 { n.ilog2() }

        #[contract(effects(), no_panic(if_valid), requires(xs.len() == 4))]
        fn arr4(xs: &[u8]) -> [u8; 4] { xs.try_into().unwrap() }

        #[contract(effects(), no_panic(if_valid), requires(n < 10))]
        fn unreach(n: u8) -> u8 {
            match n {
                0..=9 => n,
                _ => unreachable!(),
            }
        }

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn uncovered_try(n: u32) -> u8 { u8::try_from(n).unwrap() }

        #[inline(never)]
        fn bounce() -> ! {
            let _ = local_diverge(0);
            loop {}
        }

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn local_diverge(n: u8) -> u8 {
            if n == 99 { bounce() } else { n }
        }

        fn main() {
            let xs = black_box(&[1u8, 2, 3, 4][..]);
            black_box((
                try_u8(1), slice_prefix(xs, 2), log2(4), arr4(xs), unreach(5),
                uncovered_try(1), local_diverge(1),
            ));
        }
        "#,
    );
    for request in [
        Request::agent(Profile::Release, "rel.json"),
        Request {
            profile: (&["--profile", "fat"], "fat"),
            ..Request::agent(Profile::Release, "fat.json")
        },
    ] {
        let built = request.run(&consumer);
        assert_eq!(built.status, Some(1), "{}", built.stderr);
        for path in [
            "crate::try_u8",
            "crate::slice_prefix",
            "crate::log2",
            "crate::arr4",
            "crate::unreach",
        ] {
            let (out, det) = built.panic("packet-agent", path);
            assert_eq!(out, PanicJudgment::Conditional, "{path} {det}");
        }
        let (out, det) = built.panic("packet-agent", "crate::uncovered_try");
        assert_eq!(out, PanicJudgment::Finding, "{det}");
        let (out, det) = built.panic("packet-agent", "crate::local_diverge");
        assert_eq!(out, PanicJudgment::Unknown, "{det}");
        assert!(det.contains("Reentry"), "{det}");
        assert_eq!(
            built.result["report"]["targets"][0]["build"]["input_guards"]["crate::local_diverge"]["kind"],
            "reentry"
        );
    }
}

#[test]
fn if_valid_findings_override_unknown_reasons() {
    let consumer = Consumer::new("if-valid-finding-over-unknown");
    let mut inventory: Value =
        serde_json::from_slice(&fs::read(consumer.fixtures().join(EXPECT)).unwrap()).unwrap();
    inventory["targets"][0]["roots"] = json!([
        {"path":"crate::fixed_and_panics","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]},
        {"path":"crate::fixed_and_clean","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]}
    ]);
    consumer.write(EXPECT, &inventory.to_string());
    consumer.write(
        AGENT,
        r#"
        use bloodlust::contract;
        use std::hint::black_box;

        #[unsafe(no_mangle)]
        pub extern "C" fn custom_sym(x: u8) -> u8 { x }

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn fixed_and_panics(n: u8) -> u8 {
            assert!(n != 1);
            n
        }

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn fixed_and_clean(n: u8) -> u8 { n }

        fn main() {
            black_box((custom_sym(1), fixed_and_panics(2), fixed_and_clean(1)));
        }
        "#,
    );
    let built = Request::agent(Profile::Release, "override.json").run(&consumer);
    assert_eq!(built.status, Some(1), "{}", built.stderr);
    let (out, det) = built.panic("packet-agent", "crate::fixed_and_panics");
    assert_eq!(out, PanicJudgment::Finding, "{det}");
    let (out, det) = built.panic("packet-agent", "crate::fixed_and_clean");
    assert_eq!(out, PanicJudgment::Unknown, "{det}");
    assert!(det.contains("FixedFunction("), "{det}");
    let (verified, text) = verify(&consumer, &built.program, &built.json);
    assert_eq!(verified, Some(1), "{text}");
    assert!(text.contains("FAIL crate::fixed_and_panics"), "{text}");
    assert!(text.contains("UNKNOWN crate::fixed_and_clean"), "{text}");
}

#[test]
fn if_valid_unsupported_parameter_markers_and_result_line() {
    let consumer = Consumer::new("if-valid-param-markers");
    let mut inventory: Value =
        serde_json::from_slice(&fs::read(consumer.fixtures().join(EXPECT)).unwrap()).unwrap();
    inventory["targets"][0]["roots"] = json!([
        {"path":"crate::mut_slice","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]},
        {"path":"crate::alias_param","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]},
        {"path":"crate::array_param","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]},
        {"path":"crate::impossible","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 9 && n < 3"}]}
    ]);
    consumer.write(EXPECT, &inventory.to_string());
    consumer.write(
        AGENT,
        r#"
        use bloodlust::contract;
        use std::hint::black_box;

        type Alias = u16;

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn mut_slice(buf: &mut [u8], n: usize) -> usize { buf.len().wrapping_add(n) }

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn alias_param(a: Alias, n: u8) -> u8 { (a as u8).wrapping_add(n) }

        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn array_param(arr: [u8; 2], n: u8) -> u8 { arr[0].wrapping_add(n) }

        #[contract(effects(), no_panic(if_valid), requires(n > 9 && n < 3))]
        fn impossible(n: u8) -> u8 { n }

        fn main() {
            let mut b = [0u8; 2];
            black_box((mut_slice(&mut b, 1), alias_param(1, 1), array_param([1, 2], 1), impossible(0)));
        }
        "#,
    );
    let built = Request::agent(Profile::Release, "markers.json").run(&consumer);
    assert_eq!(built.status, Some(1), "{}", built.stderr);
    for (path, param) in [
        ("crate::mut_slice", "buf"),
        ("crate::alias_param", "a"),
        ("crate::array_param", "arr"),
    ] {
        let (out, det) = built.panic("packet-agent", path);
        assert_eq!(out, PanicJudgment::Unknown, "{path} {det}");
        assert!(
            det.contains(&format!("UnsupportedParameter(\"{param}\")")),
            "{path} {det}"
        );
    }
    let (out, det) = built.panic("packet-agent", "crate::impossible");
    assert_eq!(out, PanicJudgment::Unknown, "{det}");
    assert!(det.contains("NoWitness"), "{det}");

    // Check result line formatting for one conditional alone
    let one = Consumer::new("if-valid-one-line");
    inventory["targets"][0]["roots"] = json!([
        {"path":"crate::only","effects":[],"allocation":{"kind":"unlimited"},"clauses":[{"kind":"no-panic-if-valid"},{"kind":"requires","text":"n > 0"}]}
    ]);
    one.write(EXPECT, &inventory.to_string());
    one.write(
        AGENT,
        r#"
        use bloodlust::contract;
        use std::hint::black_box;
        #[contract(effects(), no_panic(if_valid), requires(n > 0))]
        fn only(n: u8) -> u8 { n }
        fn main() { black_box(only(1)); }
        "#,
    );
    let built = Request::agent(Profile::Release, "one.json").run(&one);
    assert_eq!(built.status, Some(0), "{}", built.stderr);
    assert!(
        built
            .stderr
            .contains("result: conditional, 1 conditional `no_panic` in this file"),
        "{}",
        built.stderr
    );
}
