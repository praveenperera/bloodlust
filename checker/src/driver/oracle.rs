//! Compares the generic judgment with concrete recipients that only use their inputs

use std::{collections::BTreeMap, fmt::Write as _};

use bloodlust_checker::{graph::UnknownReason, policy::Service, report::Verdict};

use super::{analyze, marked};

/// The same operation is supplied by each of five different kinds of user code
const SOURCES: [(&str, &str, &str); 5] = [
    ("function", "action", "()"),
    ("closure", "|| action()", "()"),
    ("method", "<Job as Action>::run", "()"),
    ("destructor", "|| drop(Token)", "()"),
    ("returned", "|| Token", "Token"),
];

/// A concrete indirect call can be unknown even with a unique source. Each source
/// also has a direct, typed control before the conversion to a pointer or object
#[derive(Clone, Copy)]
enum Dispatch {
    Typed,
    Pointer,
    Object,
}

use Dispatch::{Object, Pointer, Typed};

const ROUTES: [(&str, &str, &str, Dispatch); 15] = [
    ("argument", "Run", "r.apply(CODE)", Typed),
    ("value", "Run", "r.take(OnDrop(CODE))", Typed),
    ("pointer", "Run", "r.pointer(CODE)", Pointer),
    ("object", "Run", "r.object(&(CODE))", Typed),
    ("constant", "Run", "r.own(VALUE)", Pointer),
    ("table", "Run", "r.table(TABLE)", Pointer),
    ("global", "Run", "r.borrow(&OPS)", Pointer),
    ("nested", "Run", "r.borrow(NESTED)", Pointer),
    ("vtable", "Run", "r.object(OBJECT)", Object),
    ("field", "Run", "r.field(Field(CODE))", Typed),
    ("associated", "Run", "r.start(First)", Typed),
    ("explicit", "Accept<Job>", "r.accept(Job)", Typed),
    ("defaulted", "Accept", "r.accept(Job)", Typed),
    (
        "iteration",
        "Iterator<Item=u8>",
        "r.for_each(|_| { (CODE)(); })",
        Typed,
    ),
    (
        "extension",
        "Extend<u8>",
        "r.extend([1u8].iter().map(|b| { (CODE)(); *b }))",
        Typed,
    ),
];

const SUPPORT: &str = r#"
    type Output = RESULT;
    struct Job;
    trait Action { fn run(); }
    impl Action for Job { fn run() { action() } }
    struct Token;
    impl Drop for Token { fn drop(&mut self) { action(); } }
    struct Field<F>(F);
    struct OnDrop<F: Fn() -> Output>(F);
    impl<F: Fn() -> Output> Drop for OnDrop<F> { fn drop(&mut self) { (self.0)(); } }
    struct Ops { f: fn() -> Output }
    const VALUE: Ops = Ops { f: CODE };
    const TABLE: [fn() -> Output; 2] = [CODE, CODE];
    static OPS: Ops = Ops { f: CODE };
    static NESTED: &Ops = &Ops { f: CODE };
    static OBJECT: &(dyn Fn() -> Output + Sync) = &(CODE);

    trait Task { type Next: Next; fn next(self) -> Self::Next; }
    trait Next { fn go(self); }
    struct First;
    impl Task for First { type Next = Job; fn next(self) -> Job { Job } }
    impl Next for Job { fn go(self) { (CODE)(); } }
    trait Accept<T: Next = Job> { fn accept(&mut self, x: T); }
    impl Accept for Recipient { fn accept(&mut self, x: Job) { x.go(); } }

    trait Run {
        fn apply<F: Fn() -> Output>(&mut self, f: F);
        fn take<T>(&mut self, x: T);
        fn pointer(&mut self, f: fn() -> Output);
        fn object(&mut self, f: &dyn Fn() -> Output);
        fn own(&mut self, ops: Ops);
        fn borrow(&mut self, ops: &Ops);
        fn table(&mut self, table: [fn() -> Output; 2]);
        fn field<F: Fn() -> Output>(&mut self, x: Field<F>);
        fn start<T: Task>(&mut self, task: T);
    }
    struct Recipient(Option<u8>);
    impl Run for Recipient {
        fn apply<F: Fn() -> Output>(&mut self, f: F) { f(); }
        fn take<T>(&mut self, x: T) { drop(x); }
        fn pointer(&mut self, f: fn() -> Output) { f(); }
        fn object(&mut self, f: &dyn Fn() -> Output) { f(); }
        fn own(&mut self, ops: Ops) { (ops.f)(); }
        fn borrow(&mut self, ops: &Ops) { (ops.f)(); }
        fn table(&mut self, table: [fn() -> Output; 2]) { table[0](); }
        fn field<F: Fn() -> Output>(&mut self, x: Field<F>) { (x.0)(); }
        fn start<T: Task>(&mut self, task: T) { task.next().go(); }
    }
    impl Iterator for Recipient {
        type Item = u8;
        fn next(&mut self) -> Option<u8> { self.0.take() }
    }
    impl Extend<u8> for Recipient {
        fn extend<I: IntoIterator<Item=u8>>(&mut self, items: I) {
            for _ in items {}
        }
    }
    #[root] fn direct() { (CODE)(); }
"#;

#[test]
fn oracle_generic_contracts_cover_the_work_of_their_inputs() {
    let mut count = 0;
    for (name, action, services, allocates) in [
        ("clean", "", &[][..], false),
        (
            "clock",
            "std::time::Instant::now();",
            &[Service::Clock][..],
            false,
        ),
        (
            "heap",
            "std::hint::black_box(Box::new(1u8));",
            &[][..],
            true,
        ),
    ] {
        let mut source = String::new();
        for (origin, code, output) in SOURCES {
            writeln!(source, "mod {origin} {{ fn action() {{ {action} }}").unwrap();
            source.push_str(&SUPPORT.replace("RESULT", output).replace("CODE", code));
            for (route, bound, body, _) in ROUTES {
                let body = body.replace("CODE", code);
                writeln!(
                    source,
                    "
                    #[root] fn {route}<R: {bound}>(mut r: R) {{ {body}; }}
                    #[root] fn use_{route}() {{ {route}(Recipient(Some(1))); }}
                "
                )
                .unwrap();
            }
            source.push('}');
        }
        let checked = analyze(&marked(&source));
        let reports = checked.0.reports();
        let verdicts = reports
            .iter()
            .map(|r| (r.path().as_str(), r.verdict()))
            .collect::<BTreeMap<_, _>>();
        for (origin, _, _) in SOURCES {
            let prefix = format!("crate::{origin}");
            let direct = format!("{prefix}::direct");
            checked.root(&direct).assert(services, allocates, &[]);
            for (route, _, _, dispatch) in ROUTES {
                let generic = format!("{prefix}::{route}<R>");
                let concrete = format!("{prefix}::use_{route}");
                let actual = checked.root(&concrete);
                let definition = checked.root(&generic);
                let context = format!("{name} {generic}");
                if !actual.services().is_empty() || actual.may_allocate() {
                    assert_eq!(verdicts[generic.as_str()], Verdict::Fail, "{context}");
                }
                match dispatch {
                    Typed => actual.assert(services, allocates, &[]),
                    Pointer => assert!(
                        actual.unknowns().contains(&UnknownReason::FunctionPointer),
                        "{context}"
                    ),
                    Object => assert!(
                        actual.unknowns().contains(&UnknownReason::DynamicDispatch),
                        "{context}"
                    ),
                }
                assert_eq!(
                    verdicts[generic.as_str()],
                    verdicts[direct.as_str()],
                    "{context}\n{}",
                    definition.dump()
                );
                definition.assert(services, allocates, &[]);
                count += 1;
            }
        }
    }
    assert_eq!(count, 225);
}

/// Each recipient can overwrite, clear, replace or take a vector. The generic
/// signature gives it no operation on the elements except destruction
const LOANS: &str = r#"
    use std::cell::RefCell;
    struct Token;
    impl Drop for Token { fn drop(&mut self) { ACTION } }
    struct Field<'a, X>(&'a mut Vec<X>);
    trait Loan { type Target; fn get(self) -> Self::Target; }
    impl<'a, X> Loan for Field<'a, X> {
        type Target = &'a mut Vec<X>;
        fn get(self) -> Self::Target { self.0 }
    }
    trait Use {
        fn direct<X>(&self, x: &mut Vec<X>);
        fn cell<X>(&self, x: &RefCell<Vec<X>>);
        fn field<X>(&self, x: Field<'_, X>);
        fn callback<'a, X: 'a>(&self, f: impl FnMut() -> &'a mut Vec<X>);
        fn associated<'a, X: 'a>(&self, f: impl Loan<Target=&'a mut Vec<X>>);
    }
    struct Recipient;
    fn change<X>(target: &mut Vec<X>) { CHANGE }
    impl Use for Recipient {
        fn direct<X>(&self, x: &mut Vec<X>) { change(x); }
        fn cell<X>(&self, x: &RefCell<Vec<X>>) { change(&mut x.borrow_mut()); }
        fn field<X>(&self, x: Field<'_, X>) { change(x.0); }
        fn callback<'a, X: 'a>(&self, mut f: impl FnMut() -> &'a mut Vec<X>) { change(f()); }
        fn associated<'a, X: 'a>(&self, f: impl Loan<Target=&'a mut Vec<X>>) { change(f.get()); }
    }
"#;

#[test]
fn oracle_lent_values_include_the_destructors_run_by_replacement() {
    let mut count = 0;
    for (action, services, allocates) in [
        ("", &[][..], false),
        ("std::time::Instant::now();", &[Service::Clock][..], false),
        ("std::hint::black_box(Box::new(1u8));", &[][..], true),
    ] {
        let mut source = String::new();
        let mut cases = Vec::new();
        for (use_kind, operation) in [
            ("overwrite", "*target = Vec::new();"),
            ("clear", "target.clear();"),
            ("replace", "drop(std::mem::replace(target, Vec::new()));"),
            ("take", "drop(std::mem::take(target));"),
        ] {
            writeln!(source, "mod {use_kind} {{").unwrap();
            source.push_str(&LOANS.replace("ACTION", action).replace("CHANGE", operation));
            for (route, input, body) in [
                ("direct", "&mut Vec<Token>", "r.direct(x)"),
                ("cell", "&RefCell<Vec<Token>>", "r.cell(x)"),
                ("field", "&mut Vec<Token>", "r.field(Field(x))"),
                (
                    "callback",
                    "&mut Vec<Token>",
                    "let mut x = Some(x); r.callback(|| x.take().unwrap())",
                ),
                ("associated", "&mut Vec<Token>", "r.associated(Field(x))"),
            ] {
                writeln!(
                    source,
                    "
                    #[root] fn {route}<R: Use>(r: &R, x: {input}) {{ {body} }}
                    #[root] fn use_{route}(x: {input}) {{ {route}(&Recipient, x); }}
                "
                )
                .unwrap();
                cases.push((use_kind, route));
            }
            source.push('}');
        }
        let checked = analyze(&marked(&source));
        for (usage, route) in cases {
            let definition = checked.root(&format!("crate::{usage}::{route}<R>"));
            let concrete = checked.root(&format!("crate::{usage}::use_{route}"));
            concrete.assert(services, allocates, &[]);
            definition.assert(services, allocates, &[]);
            count += 1;
        }
    }
    assert_eq!(count, 60);
}

/// The recipient can read a constant without the generic body mentioning its value.
/// Each module exposes only one route, so a different constant cannot cover a miss
const CONSTANTS: [(&str, &str, &str, &str); 6] = [
    ("pointer", "fn()", "action", "(T::VALUE)()"),
    ("closure", "fn()", "|| action()", "(T::VALUE)()"),
    ("object", "&'static dyn Fn()", "&action", "(T::VALUE)()"),
    ("destructor", "Token", "Token", "drop(T::VALUE)"),
    ("field", "Holder", "Holder { f: action }", "(T::VALUE.f)()"),
    ("defaulted", "fn()", "action", "(T::VALUE)()"),
];

#[test]
fn oracle_constants_and_thread_locals_expose_stored_callbacks() {
    let mut count = 0;
    for (action, services, allocates) in [
        ("", &[][..], false),
        ("std::time::Instant::now();", &[Service::Clock][..], false),
        ("std::hint::black_box(Box::new(1u8));", &[][..], true),
    ] {
        let mut source = String::new();
        for (route, ty, value, read) in CONSTANTS {
            let (declaration, implementation) = if route == "defaulted" {
                (format!(" = {value}"), String::new())
            } else {
                (String::new(), format!("const VALUE: {ty} = {value};"))
            };
            writeln!(
                source,
                "
                mod {route} {{
                    fn action() {{ {action} }}
                    struct Token;
                    impl Drop for Token {{ fn drop(&mut self) {{ action(); }} }}
                    struct Holder {{ f: fn() }}
                    trait Source {{ const VALUE: {ty}{declaration}; }}
                    struct Job;
                    impl Source for Job {{ {implementation} }}
                    trait Sink {{ fn take<T: Source>(&self, x: T); }}
                    struct Recipient;
                    impl Sink for Recipient {{ fn take<T: Source>(&self, _: T) {{ {read}; }} }}
                    #[root] fn generic<R: Sink>(r: &R) {{ r.take(Job); }}
                    #[root] fn concrete() {{ generic(&Recipient); }}
                }}
            "
            )
            .unwrap();
        }
        for (route, init) in [
            ("eager", "const { Cell::new(action) }"),
            ("lazy", "Cell::new(action)"),
        ] {
            writeln!(
                source,
                "
                mod {route} {{
                    use std::cell::Cell;
                    fn action() {{ {action} }}
                    thread_local! {{ static SLOT: Cell<fn()> = {init}; }}
                    trait Sink {{ fn call(&self, f: fn()); }}
                    struct Recipient;
                    impl Sink for Recipient {{ fn call(&self, f: fn()) {{ f(); }} }}
                    #[root] fn generic<R: Sink>(r: &R) {{ SLOT.with(|s| r.call(s.get())); }}
                    #[root] fn concrete() {{ generic(&Recipient); }}
                }}
            "
            )
            .unwrap();
        }
        let checked = analyze(&marked(&source));
        for (route, ..) in CONSTANTS {
            let definition = checked.root(&format!("crate::{route}::generic<R>"));
            let concrete = checked.root(&format!("crate::{route}::concrete"));
            definition.assert(services, allocates, &[]);
            match route {
                "object" => concrete.assert(&[], false, &[UnknownReason::DynamicDispatch]),
                "field" => concrete.assert(&[], false, &[UnknownReason::FunctionPointer]),
                _ => concrete.assert(services, allocates, &[]),
            }
            count += 1;
        }
        for route in ["eager", "lazy"] {
            let definition = checked.root(&format!("crate::{route}::generic<R>"));
            let concrete = checked.root(&format!("crate::{route}::concrete"));
            // a mutable slot can have changed since initialization, even for the clean action
            definition.assert(services, allocates, &[UnknownReason::HandedOver]);
            concrete.assert(&[], false, &[UnknownReason::FunctionPointer]);
            count += 1;
        }
    }
    assert_eq!(count, 24);
}
