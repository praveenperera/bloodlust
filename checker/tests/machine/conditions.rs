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
