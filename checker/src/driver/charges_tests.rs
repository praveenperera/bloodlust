//! Only successful charges from this caller or its loans can protect a cycle

use super::{Workspace, analyze_with, reports};
use bloodlust_checker::{quantities::Quantities, report::Verdict};

#[test]
fn cycles_need_fresh_successes_from_the_current_argument() {
    let workspace = Workspace::new();
    workspace.runtime(&["steps"]);
    let text = r#"
    use bloodlust::{Steps,StepsExhausted};
    type Done = Result<(),StepsExhausted>;
    fn spend(s: &mut Steps<'_>) -> Done { s.tick() }
    fn checked(s:&mut Steps<'_>)->Done {s.tick()?; Ok(())}
    fn conditional(s:&mut Steps<'_>,b:bool)->Done {if b {s.tick()?;} Ok(())}
    fn charge(s: &mut Steps<'_>) { s.tick().unwrap() }
    fn helper(s: &mut Steps<'_>, n: u32) -> Done {
        for _ in 0..n { s.tick()?; }
        Ok(())
    }
    #[root] fn ok_no_cycle(n:u32) -> u32 {n}
    #[root] fn ok_local(s:&mut Steps<'_>, n: u32) -> Done {
        for _ in 0..n { s.tick()?; }
        Ok(())
    }
    #[root] fn ok_many(s:&mut Steps<'_>) { while s.tick_n(2).is_ok() {} }
    #[root] fn ok_match(s:&mut Steps<'_>) { loop { if s.tick().is_err() { break; } } }
    #[root] fn ok_helper(s:&mut Steps<'_>) -> Done { loop { spend(s)?; } }
    #[root] fn ok_checked(s:&mut Steps<'_>) -> Done { loop {checked(s)?;} }
    #[root] fn conditional_callee(s:&mut Steps<'_>,b:bool)->Done {loop {conditional(s,b)?;}}
    #[root] fn ok_given(s:&mut Steps<'_>) { loop { charge(s); } }
    #[root] fn ok_nested(s:&mut Steps<'_>,n:u32) -> Done { helper(s,n) }
    #[root] fn ok_lent(s:&mut Steps<'_>,n:u32) -> Done { s.lend(5, |part| helper(part,n)) }
    #[root] fn ok_recursive(s:&mut Steps<'_>,n:u32) -> Done {
        if n == 0 {return Ok(());} s.tick()?; ok_recursive(s,n-1)
    }
    #[root] fn ok_scan(s:&str) -> usize { s.chars().count() }
    #[root] fn ignored(s:&mut Steps<'_>) { loop { let _ = s.tick(); } }
    #[root] fn zero(s:&mut Steps<'_>) -> Done { loop { s.tick_n(0)?; } }
    #[root] fn variable(s:&mut Steps<'_>,amount:u64) -> Done { loop { s.tick_n(amount)?; } }
    #[root] fn bypass(s:&mut Steps<'_>,b:bool) -> Done {loop {if b {s.tick()?;}}}
    #[root] fn failed(s:&mut Steps<'_>) { while s.tick().is_err() {} }
    #[root] fn reused(s:&mut Steps<'_>) { let r=s.tick(); while r.is_ok() {} }
    #[root] fn recursive(n:u32) { if n > 0 { recursive(n-1); } }
    #[root] fn acyclic_fresh() { drop(Steps::new(3)); }
    #[root] fn fresh(s:&mut Steps<'_>) { loop { charge(s); charge(&mut Steps::new(1)); } }
    #[root] fn other(s:&mut Steps<'_>) { charge(s); loop { charge(&mut Steps::new(1)); } }
    #[root] fn wrong(s:&mut Steps<'_>, foreign:&mut Option<Steps<'static>>) {
        charge(s);
        loop { charge(foreign.as_mut().unwrap()); }
    }
    #[root] fn swapped(s:&mut Steps<'static>,other:&mut Option<Steps<'static>>) {
        loop {std::mem::swap(s,other.as_mut().unwrap()); charge(s);}
    }
    #[root] fn raw_swap(s:&mut Steps<'static>, other:&mut Option<Steps<'static>>) {
        loop {unsafe {std::ptr::swap(s,other.as_mut().unwrap())}; charge(s);}
    }
    fn exchange<T>(s:&mut T, other:&mut T) {std::mem::swap(other,s);}
    #[root] fn indirect_swap(s:&mut Steps<'static>,other:&mut Option<Steps<'static>>) {
        loop {exchange(s,other.as_mut().unwrap()); charge(s);}
    }
    #[root] fn through_helper(s:&mut Steps<'_>, n:u32) {
        for _ in 0..n { let _ = helper(s,n); }
    }
    #[root] fn late(s:&mut Steps<'_>,n:u32) -> Done {
        if n > 0 {late(s,n-1)?;} s.tick()
    }
    "#
    .replace(
        "#[root]",
        r#"#[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses(steps))]"#,
    );
    let roots = reports(analyze_with(&workspace, &text, &["bloodlust"]));
    let mut failures = vec![];
    for root in &roots {
        let name = root.path().as_str().rsplit("::").next().unwrap();
        let Quantities::Checked {
            steps: Some(work), ..
        } = root.bounds()
        else {
            panic!("{name}")
        };
        if (root.verdict() == Verdict::Pass) != name.starts_with("ok_") {
            failures.push(format!("{name}: {work:?} {:?}", root.findings()));
        }
        if matches!(name, "fresh" | "other" | "acyclic_fresh") {
            assert!(!work.created.is_empty(), "{name}");
        }
        if name == "ok_scan" {
            assert!(!work.library.is_empty());
        }
        if matches!(name, "ignored" | "bypass" | "other" | "wrong" | "late") {
            assert!(
                work.coverage
                    .cycles()
                    .iter()
                    .flatten()
                    .any(|point| point.site.is_some()),
                "{name} {work:?}"
            );
        }
    }
    assert_eq!(roots.len(), 28);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
