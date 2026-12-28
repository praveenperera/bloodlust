//! A finding about a limit has to name every local call that leads to its cause

use bloodlust_checker::{
    graph::SourceLocation,
    quantities::{Count, Quantities},
    report::{Evidence, RootReport, Verdict},
};

use super::{Workspace, analyze_with, reports};

const LIBRARY: &str = r#"
    pub fn copy(a: &[u8]) { inner(a) }
    fn inner(a: &[u8]) { drop(a.to_vec()) }
    pub fn length(a: &[u8]) -> usize { a.len() }
    pub fn run(f: impl Fn()) { f() }
    pub struct Buffer(pub [u8; 4]);
    impl Drop for Buffer { fn drop(&mut self) { copy(&self.0) } }
    pub trait Source { fn read(&self); }
"#;

/// Reads the marker `//~ <place>` after the code. A line with two places repeats it
fn marked_lines(text: &str, root: &str) -> Vec<u32> {
    let mut lines = Vec::new();
    for (index, line) in text.lines().enumerate() {
        for mark in line.split("//~ ").skip(1) {
            if mark.split_whitespace().any(|name| name == root) {
                lines.push(index as u32 + 1);
            }
        }
    }
    lines
}

fn lines(evidence: Option<&Evidence>) -> Vec<u32> {
    let mut lines = evidence
        .iter()
        .flat_map(|evidence| evidence.witnesses())
        .map(|witness| {
            let SourceLocation { file, line, .. } = witness.at_place().1.expect("a call");
            assert!(file.ends_with("sample.rs"), "{witness:#?}");
            line.get()
        })
        .collect::<Vec<_>>();
    lines.sort_unstable();
    lines
}

fn name(root: &RootReport) -> &str {
    let path = root.path().as_str();
    path.rsplit("::").next().unwrap().split('<').next().unwrap()
}

fn copies(root: &RootReport) -> &Count {
    let Quantities::Checked { prefixes, .. } = root.bounds() else {
        panic!("{}", root.path())
    };
    &prefixes.copies
}

#[test]
fn copies_name_every_local_call_that_leads_there() {
    let text = r#"
    use library::{Buffer, Source, copy, length, run};
    fn twice(a: &[u8]) {
        copy(a);                                    //~ through both shared nested
        copy(a);                                    //~ through both shared nested
    }
    fn nested_twice(a: &[u8]) { twice(a) }
    fn any<T: AsRef<[u8]>>(a: T) { copy(a.as_ref()) } //~ instances
    macro_rules! two { ($a:expr) => { copy($a); copy($a); } }
    #[none] fn calls(a: &[u8]) {
        copy(a);                                    //~ calls
        length(a);
        copy(a);                                    //~ calls
    }
    #[none] fn one_line(a: &[u8]) { copy(a); copy(a) } //~ one_line //~ one_line
    #[none] fn direct(a: &[u8], b: &mut [u8]) {
        drop(a.to_vec());                           //~ direct
        b.copy_from_slice(a);                       //~ direct
        copy(a);                                    //~ direct
    }
    #[none] fn through(a: &[u8]) { twice(a); twice(a) }
    #[none] fn both(a: &[u8]) {
        twice(a);
        copy(a);                                    //~ both
    }
    #[none] fn nested(a: &[u8]) { nested_twice(a) }
    #[none] fn instances(a: &str, b: &[u8]) { any(a); any(b) }
    #[none] fn generic<T>(a: &[u8], _: &T) {
        copy(a);                                    //~ generic
        copy(a);                                    //~ generic
    }
    #[none] fn closure(a: &[u8]) {
        run(|| copy(a));                            //~ closure
        run(|| { length(a); });
    }
    struct Outer(#[allow(dead_code)] Buffer);
    #[none] fn dropped(a: &[u8]) {
        let _first = Buffer([0; 4]);
        let _second = Outer(Buffer([1; 4]));
        // one place per type at the end of a scope, as for every other finding
        let _third = Buffer([2; 4]);
        length(a);
    }                                               //~ dropped //~ dropped
    #[none] fn expanded(a: &[u8]) {
        two!(a);                                    //~ expanded //~ expanded
    }
    #[none] fn branches(a: &[u8], b: bool) {
        if b {
            copy(a);                                //~ branches
        } else {
            copy(a);                                //~ branches
        }
    }
    #[none] fn repeated(a: &[u8], n: usize) {
        copy(a);                                    //~ repeated
        for _ in 0..n {
            copy(a);                                //~ repeated
        }
    }
    #[one] fn beyond(a: &[u8]) {
        copy(a);                                    //~ beyond
        copy(a);                                    //~ beyond
    }
    #[one] fn within(a: &[u8]) { copy(a) }
    #[none] fn clean(a: &[u8]) -> usize { length(a) + length(a) }
    #[none] fn hidden(a: &[u8], source: &dyn Source) { copy(a); source.read() }
    #[plain] fn unlimited(a: &[u8]) { twice(a) }
    #[none] fn many(a: &[u8]) { MANY }
    fn shared_helper(a: &[u8]) { twice(a) }
    #[none] fn shared(a: &[u8]) { shared_helper(a) }
    "#
    .replace("MANY", &"copy(a); ".repeat(20))
    .replace("#[none]", &marker("copies=0"))
    .replace("#[one]", &marker("copies=1"))
    .replace("#[plain]", &marker(""));
    let workspace = Workspace::new();
    workspace.dependency("library", "library", LIBRARY);
    let roots = reports(analyze_with(&workspace, &text, &["library"]));
    assert_eq!(roots.len(), 20);

    for root in &roots {
        let name = name(root);
        let evidence = root.limit_places().copies.as_ref();
        let expected = marked_lines(&text, name);
        match name {
            "within" | "clean" | "unlimited" => {
                assert_eq!(root.verdict(), Verdict::Pass, "{name}");
                assert_eq!(evidence, None, "{name}");
            }
            // nobody knows how many there are, so a list of places would look complete
            "hidden" => {
                assert_eq!(root.verdict(), Verdict::Fail, "{name}");
                assert!(matches!(copies(root), Count::Unknown { .. }), "{name}");
                assert_eq!(evidence, None, "{name}");
            }
            "many" => {
                let evidence = evidence.unwrap();
                assert_eq!(evidence.sources().get(), 20);
                assert_eq!(evidence.witnesses().len(), 20);
                assert_eq!(copies(root), &Count::Finite { maximum: 20 });
            }
            _ => {
                assert_eq!(root.verdict(), Verdict::Fail, "{name}");
                assert!(!expected.is_empty(), "{name}");
                assert_eq!(lines(evidence), expected, "{name} {evidence:#?}");
                assert_eq!(evidence.unwrap().sources().get(), expected.len() as u64);
                let is_repeated = matches!(copies(root), Count::Repeated { .. });
                assert_eq!(is_repeated, name == "repeated", "{name}");
            }
        }
    }
}

#[test]
fn new_budgets_name_every_local_call_that_leads_there() {
    let text = r#"
    use bloodlust::Steps;
    fn fresh() { drop(Steps::new(1)) }              //~ nested
    #[steps] fn direct() {
        drop(Steps::new(1));                        //~ direct
        drop(Steps::new(2));                        //~ direct
    }
    #[steps] fn nested() { fresh(); fresh() }
    #[steps] fn library() {
        budgets::fresh();                           //~ library
        budgets::fresh();                           //~ library
    }
    #[steps] fn given(steps: &mut Steps<'_>) { let _ = steps.tick(); }
    "#
    .replace("#[steps]", &marker("steps"));
    let workspace = Workspace::new();
    workspace.runtime(&["steps"]);
    workspace.compile(
        &super::super::Source {
            name: "budgets",
            package: "budgets",
            text: "pub fn fresh() { drop(bloodlust::Steps::new(1)) }",
            dependencies: &["bloodlust"],
            is_inlined: false,
        },
        |_| (),
    );
    let roots = reports(analyze_with(&workspace, &text, &["bloodlust", "budgets"]));
    assert_eq!(roots.len(), 4);
    for root in &roots {
        let name = name(root);
        let evidence = root.limit_places().budgets.as_ref();
        assert_eq!(lines(evidence), marked_lines(&text, name), "{name}");
        assert_eq!(root.verdict() == Verdict::Pass, name == "given", "{name}");
    }
}

fn marker(clauses: &str) -> String {
    format!(
        r#"#[bloodlust_check_run_1::v2(schema=2,effects(),alloc="unlimited",clauses({clauses}))]"#
    )
}

#[test]
fn a_longer_normal_path_wins_only_at_the_same_place() {
    let workspace = Workspace::new();
    workspace.dependency(
        "library",
        "library",
        r#"
        #[cold] pub fn first(a: &[u8]) { drop(a.to_vec()); }
        fn second(a: &[u8]) { drop(a.to_vec()); }
        fn longer(a: &[u8]) { second(a) }
        pub fn both(a: &[u8], b: bool) {
            if b { first(a); } else { longer(a); }
        }
    "#,
    );
    let text = format!(
        r#"
        {} fn calls(a: &[u8], b: bool) {{
            library::both(a, b);
            library::first(a);
        }}
    "#,
        marker("copies=0")
    );
    let roots = reports(analyze_with(&workspace, &text, &["library"]));
    let root = &roots[0];
    assert_eq!(root.verdict(), Verdict::Fail);
    let places = root.limit_places().copies.as_ref().unwrap();
    let mut paths = places
        .witnesses()
        .iter()
        .map(|w| {
            (
                w.at_place().1.unwrap().line.get(),
                w.steps
                    .iter()
                    .map(|s| s.callee.as_str())
                    .collect::<Vec<_>>(),
            )
        })
        .collect::<Vec<_>>();
    paths.sort();
    assert_eq!(
        paths,
        [
            (
                3,
                vec!["library::both", "library::longer", "library::second"]
            ),
            (4, vec!["library::first"]),
        ]
    );
}

#[test]
fn unmetered_cycles_name_the_local_loops_and_calls() {
    let workspace = Workspace::new();
    workspace.runtime(&["budget"]);
    workspace.dependency(
        "library",
        "library",
        r#"
        pub fn spin(mut n: usize) { while n > 0 { n -= 1; } }
        pub fn indirect(n: usize) { spin(n) }
    "#,
    );
    let text = r#"
fn shared(mut n: usize) { while n > 0 { n -= 1; } }
#[steps] fn mixed(n: usize) {
    library::spin(n);
    library::indirect(n);
    library::spin(n);
    shared(n);
    shared(n);
}
#[steps] fn recurse(n: usize) {
    if n == 1 { recurse(0); }
    if n == 2 { recurse(1); }
}
#[steps] fn nested(mut n: usize, mut m: usize) {
    while n > 0 {
        while m > 0 { m -= 1; }
        n -= 1;
    }
}
#[steps] fn unknown(n: usize, f: fn()) { library::spin(n); f() }
#[steps] fn clean() {}
macro_rules! twice { () => { library::spin(1); library::spin(2); } }
#[steps] fn expanded() {
    twice!();
}
#[steps] fn call_at_head(n: usize) {
    loop {
        library::spin(n);
        if n == 3 { break; }
    }
}
#[steps] fn recursion_at_head(n: usize) {
    if n == 0 { return; }
    let less = n - 1;
    loop {
        recursion_at_head(less);
        if n == 3 { break; }
    }
}
#[steps] fn recursion_never_returns(n: usize) {
    loop {
        recursion_never_returns(n);
        if n == 3 { break; }
    }
}
fn guarded(n: usize) {
    let _guard = bloodlust::__private::enter_budget(bloodlust::Limits::requests(4), "guarded");
    if n > 0 { guarded(n - 1); }
}
#[steps] fn guarded_recursion(n: usize) { guarded(n); }
"#
    .replace("#[steps]", &marker("steps"));
    let roots = reports(analyze_with(&workspace, &text, &["library", "bloodlust"]));
    assert_eq!(roots.len(), 10);
    for root in &roots {
        let json = serde_json::to_value(root).unwrap();
        let stored: RootReport = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(&stored, root);
        let finding = &json["findings"][0];
        if name(root) == "clean" {
            assert_eq!(root.verdict(), Verdict::Pass);
            continue;
        }
        assert_eq!(root.verdict(), Verdict::Fail);
        if name(root) == "unknown" {
            assert_eq!(json["bounds"]["steps"]["coverage"]["kind"], "unknown");
            assert_eq!(
                json["bounds"]["steps"]["coverage"]["cycles"]
                    .as_array()
                    .unwrap()
                    .len(),
                1
            );
            continue;
        }
        assert_eq!(finding["code"], "BL105");
        assert_eq!(
            finding["violation"],
            serde_json::json!({"kind":"unmetered-cycle"})
        );
        let mut actual = finding["witnesses"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| {
                let step = &w["steps"][w["place"].as_u64().unwrap() as usize];
                let at = if step.is_null() { w } else { step };
                (
                    at["site"]["line"].as_u64().unwrap(),
                    at["site"]["column"].as_u64().unwrap(),
                    w["operation"].as_str().unwrap(),
                )
            })
            .collect::<Vec<_>>();
        actual.sort();
        let expected = match name(root) {
            "mixed" => vec![
                (2, 33, "sample::shared"),
                (4, 5, "library::spin"),
                (5, 5, "library::spin"),
                (6, 5, "library::spin"),
            ],
            "recurse" => vec![(11, 17, "sample::recurse"), (12, 17, "sample::recurse")],
            "nested" => vec![(15, 11, "sample::nested"), (16, 15, "sample::nested")],
            "expanded" => vec![(24, 5, "library::spin"); 2],
            "call_at_head" => vec![(28, 9, "library::spin"), (28, 9, "sample::call_at_head")],
            "recursion_at_head" => vec![(36, 9, "sample::recursion_at_head"); 2],
            // the call never comes back, so the loop around it cannot repeat
            "recursion_never_returns" => vec![(42, 9, "sample::recursion_never_returns")],
            "guarded_recursion" => vec![(48, 16, "sample::guarded")],
            _ => unreachable!(),
        };
        assert_eq!(actual, expected, "{}", name(root));
        assert_eq!(finding["sources"], expected.len());
        assert_eq!(finding["omitted"], 0);
        let mut broken = json.clone();
        broken["findings"][0]["witnesses"][0]["operation"] = "other".into();
        assert!(serde_json::from_value::<RootReport>(broken).is_err());
    }
}
