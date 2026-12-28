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
