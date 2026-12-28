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
