//! Compare library dispatch before and after supplying an element type

use std::fmt::Write as _;

use bloodlust_checker::{
    graph::UnknownReason,
    policy::Service,
    report::{CallerOperation, CheckScope},
};

use super::{analyze, marked};

const TYPES: &str = r#"
use std::{collections::*, fmt::Display, hash::{BuildHasher, Hash}, rc::Rc, sync::Arc};
type S = std::hash::BuildHasherDefault<std::hash::DefaultHasher>;
type W = String;
const N: usize = 7;
fn clock() { std::hint::black_box(std::time::Instant::now()); }
struct Ticking;
impl Iterator for Ticking {
    type Item = u8;
    fn next(&mut self) -> Option<u8> { clock(); None }
}
"#;

const ELEMENT: &str = r#"
#[derive(Hash, Eq)]
struct Element(u8);
impl Clone for Element {fn clone(&self) -> Self {clock(); Self(self.0)}}
impl PartialEq for Element {fn eq(&self, other:&Self) -> bool {clock(); self.0 == other.0}}
impl Ord for Element {fn cmp(&self, other:&Self) -> std::cmp::Ordering {clock(); self.0.cmp(&other.0)}}
impl PartialOrd for Element {fn partial_cmp(&self, other:&Self) -> Option<std::cmp::Ordering> {Some(self.cmp(other))}}
impl Display for Element {fn fmt(&self, _: &mut std::fmt::Formatter) -> std::fmt::Result {clock(); Ok(())}}
impl From<Element> for u32 {fn from(e: Element) -> u32 {clock(); e.0.into()}}
impl From<Element> for u64 {fn from(e: Element) -> u64 {clock(); e.0.into()}}
"#;

enum Inputs {
    Owned,
    Copy,
    Integer,
    Iterator,
}

use Inputs::{Copy, Integer, Iterator, Owned};

struct Case {
    name: &'static str,
    params: &'static str,
    signature: &'static str,
    body: &'static str,
    arguments: &'static str,
    inputs: Inputs,
}

impl Case {
    fn source(&self, text: &mut String) {
        let Self {
            name,
            params,
            signature,
            body,
            arguments,
            inputs,
        } = self;
        writeln!(
            text,
            "mod {name} {{ use super::*; #[root] fn generic<{params}>{signature} {{ {body} }}"
        )
        .unwrap();
        // Copy excludes String and a type with Drop. A borrowed String still
        // exercises the lifetime of the element. Integer conversions require a number
        let types = match inputs {
            Owned => ["u8", "String", "Loud"],
            Copy => ["u8", "&'static String", "LoudCopy"],
            Integer => ["u8", "u16", "LoudCopy"],
            Iterator => [
                "std::vec::IntoIter<u8>",
                "std::str::Bytes<'static>",
                "Ticking",
            ],
        };
        for (label, ty) in ["byte", "text", "noisy"].into_iter().zip(types) {
            let param = if matches!(inputs, Iterator) { "I" } else { "T" };
            writeln!(text, "mod {label} {{ use super::*; type {param} = {ty}; #[root] fn run{signature} {{ generic({arguments}) }} }}").unwrap();
        }
        text.push('}');
    }
}

#[test]
fn oracle_standard_library_dispatch() {
    let mut source = String::from(TYPES);
    source.push_str(&ELEMENT.replace("Element", "Loud"));
    source.push_str(&ELEMENT.replace("Element", "LoudCopy"));
    source.push_str("impl Drop for Loud {fn drop(&mut self){clock()}} impl Copy for LoudCopy {}");
    for case in CASES {
        case.source(&mut source);
    }
    let checked = analyze(&marked(&source));
    let reports = checked.graph_reports();
    let mut compared = 0;
    for case in CASES {
        let prefix = format!("crate::{}::generic<", case.name);
        let generic = reports
            .iter()
            .find(|r| r.path().as_str().starts_with(&prefix))
            .unwrap();
        let CheckScope::Generic { through_caller } = generic.scope() else {
            panic!("{prefix}")
        };
        let definition = checked.root(generic.path().as_str());
        let calls = |method: &str| through_caller.contains(&CallerOperation::Call(method.into()));
        let opaque = matches!(
            case.name,
            "to_string" | "hash_get" | "hash_insert" | "impl_iter"
        );
        assert_eq!(!definition.unknowns().is_empty(), opaque, "{prefix}");
        match case.name {
            "to_vec" | "extend_from_slice" => assert!(calls("<T as std::clone::Clone>::clone")),
            "eq_slice" => assert!(calls("<T as std::cmp::PartialEq>::ne")),
            "contains" => assert!(calls("<T as std::cmp::PartialEq>::eq")),
            "impl_iter" => assert!(calls("<I as std::iter::Iterator>::collect")),
            _ => {}
        }
        let writer = calls("<W as std::fmt::Write>::write_fmt");
        let methods = through_caller
            .iter()
            .any(|op| matches!(op, CallerOperation::Call(name) if name.starts_with("<T as ") || name.starts_with("<I as ")));
        let may_drop = through_caller.contains(&CallerOperation::Drop("T".into()));
        for label in ["byte", "text", "noisy"] {
            let path = format!("crate::{}::{label}::run", case.name);
            let concrete = checked.root(&path);
            // the library does not ship the body of String::clone_from. Only
            // the matching caller operation can account for that missing body
            if label == "text" && matches!(case.name, "fill" | "clone_slice") {
                assert!(calls("<T as std::clone::Clone>::clone_from"));
                assert_eq!(concrete.unknowns(), [UnknownReason::OpaqueDependency]);
                assert!(
                    concrete
                        .nodes
                        .iter()
                        .any(|n| n.label.contains("clone_from") && n.label.contains("String")),
                    "{path}"
                );
            } else {
                assert!(concrete.unknowns().is_empty(), "{path}");
            }
            if label == "noisy"
                && matches!(
                    case.name,
                    "eq_slice"
                        | "contains"
                        | "to_vec"
                        | "extend_from_slice"
                        | "sort"
                        | "sort_unstable"
                        | "truncate"
                        | "collect_known"
                        | "impl_iter"
                )
            {
                assert!(concrete.services().contains(&Service::Clock), "{path}");
            }
            if definition.unknowns().is_empty() {
                for service in concrete.services() {
                    assert!(
                        definition.services().contains(&service)
                            || service == Service::Clock
                                && label == "noisy"
                                && (methods || may_drop),
                        "{path}: {through_caller:?} did not cover {service:?}"
                    );
                }
                if concrete.may_allocate() {
                    assert!(
                        definition.may_allocate() || writer || label == "text" && methods,
                        "{path}: {through_caller:?} missed an allocation"
                    );
                }
            }
            compared += 1;
        }
    }
    assert_eq!(compared, 180);
}

macro_rules! operations {
    ($($inputs:ident $name:ident [$($params:tt)*]
        ($($arg:ident: $ty:ty),*) $(-> $result:ty)? $body:block)*) => {
        const CASES: &[Case; 60] = &[$(Case {
            name: stringify!($name),
            inputs: $inputs,
            params: stringify!($($params)*),
            signature: stringify!(($($arg: $ty),*) $(-> $result)?),
            body: stringify!($body),
            arguments: stringify!($($arg),*),
        }),*];
    };
}

operations! {
    Copy push_loop [T: Copy] (a: &[T], o: &mut Vec<T>) { for x in a { o.push(*x) } }
    Owned with_capacity [T] (n: usize) -> Vec<T> { Vec::with_capacity(n) }
    Owned reserve [T] (a: &mut Vec<T>) { a.reserve(4) }
    Copy extend_from_slice [T: Copy] (a: &[T], o: &mut Vec<T>) { o.extend_from_slice(a) }
    Owned extend_from_slice_clone [T: Clone] (a: &[T], o: &mut Vec<T>) { o.extend_from_slice(a) }
    Copy extend_iter [T: Copy] (a: &[T], o: &mut Vec<T>) { o.extend(a.iter().copied()) }
    Copy extend_map [T: Copy] (a: &[T], o: &mut Vec<T>) { o.extend(a.iter().map(|x| *x)) }
    Owned extend_vec [T] (a: Vec<T>, o: &mut Vec<T>) { o.extend(a) }
    Owned append [T] (a: &mut Vec<T>, o: &mut Vec<T>) { o.append(a) }
    Owned into_boxed [T] (a: Vec<T>) -> Box<[T]> { a.into_boxed_slice() }
    Owned resize [T: Clone] (a: &mut Vec<T>, x: T) { a.resize(9, x) }
    Owned vec_macro [T: Clone] (x: T) -> Vec<T> { vec![x; 9] }
    Owned vec_list [T] (x: T, y: T) -> Vec<T> { vec![x, y] }
    Copy to_vec [T: Copy] (a: &[T]) -> Vec<T> { a.to_vec() }
    Owned clone_vec [T: Clone] (a: &Vec<T>) -> Vec<T> { a.clone() }
    Owned clone_box [T: Clone] (a: &Box<[T]>) -> Box<[T]> { a.clone() }
    Copy collect_map [T: Copy] (a: &[T]) -> Vec<T> { a.iter().map(|x| *x).collect() }
    Owned collect_refs [T] (a: &[T]) -> Vec<&T> { a.iter().collect() }
    Integer collect_known [T: Copy + Into<u32>] (a: &[T]) -> Vec<u32> { a.iter().map(|x| (*x).into()).collect() }
    Copy collect_deque [T: Copy] (a: &[T]) -> VecDeque<T> { a.iter().map(|x| *x).collect() }
    Copy collect_option [T: Copy] (a: &[Option<T>]) -> Option<Vec<T>> { a.iter().copied().collect() }
    Copy collect_btree [T: Ord + Copy] (a: &[T]) -> BTreeSet<T> { a.iter().map(|x| *x).collect() }
    Owned btree_insert [T: Ord] (a: &mut BTreeSet<T>, x: T) -> bool { a.insert(x) }
    Copy clone_btree [T: Copy] (a: &BTreeSet<T>) -> BTreeSet<T> { a.clone() }
    Owned hash_insert [T: Hash + Eq, S: BuildHasher] (a: &mut HashSet<T, S>, x: T) -> bool { a.insert(x) }
    Owned hash_get [T: Hash + Eq, S: BuildHasher] (a: &HashSet<T, S>, x: &T) -> bool { a.contains(x) }
    Copy clone_hash [T: Copy, S: Clone] (a: &HashSet<T, S>) -> HashSet<T, S> { a.clone() }
    Owned sort [T: Ord] (a: &mut [T]) { a.sort() }
    Owned sort_unstable [T: Ord] (a: &mut [T]) { a.sort_unstable() }
    Owned binary_search [T: Ord] (a: &[T], x: &T) -> bool { a.binary_search(x).is_ok() }
    Owned eq_slice [T: PartialEq] (a: &[T], b: &[T]) -> bool { a == b }
    Owned cmp_slice [T: Ord] (a: &[T], b: &[T]) -> bool { a < b }
    Owned contains [T: PartialEq] (a: &[T], x: &T) -> bool { a.contains(x) }
    Owned fill [T: Clone] (a: &mut [T], x: T) { a.fill(x) }
    Copy copy_slice [T: Copy] (a: &[T], o: &mut [T]) { o.copy_from_slice(a) }
    Owned clone_slice [T: Clone] (a: &[T], o: &mut [T]) { o.clone_from_slice(a) }
    Owned reverse [T] (a: &mut [T]) { a.reverse() }
    Owned swap [T] (a: &mut [T]) { a.swap(0, 1) }
    Integer iter_sum [T: Copy + Into<u64>] (a: &[T]) -> u64 { a.iter().map(|x| (*x).into()).sum() }
    Owned iter_max [T: Ord] (a: &[T]) -> Option<&T> { a.iter().max() }
    Copy zip [T: Copy] (a: &[T], o: &mut [T]) { for (x, y) in a.iter().zip(o) { *y = *x } }
    Owned chunks [T] (a: &[T]) -> usize { a.chunks(3).map(|c| c.len()).sum() }
    Owned array_clone [T: Clone, const N: usize] (a: &[T; N]) -> [T; N] { a.clone() }
    Owned array_map [T, const N: usize] (a: [T; N]) -> [Option<T>; N] { a.map(Some) }
    Owned drain [T] (a: &mut Vec<T>) { a.drain(..).for_each(drop) }
    Owned retain [T] (a: &mut Vec<T>) { a.retain(|_| false) }
    Owned dedup [T: PartialEq] (a: &mut Vec<T>) { a.dedup() }
    Owned insert [T] (a: &mut Vec<T>, x: T) { a.insert(0, x) }
    Owned truncate [T] (a: &mut Vec<T>) { a.truncate(1) }
    Owned deque_push [T] (a: &mut VecDeque<T>, x: T) { a.push_back(x) }
    Owned box_new [T] (x: T) -> Box<T> { Box::new(x) }
    Owned rc_new [T] (x: T) -> Rc<T> { Rc::new(x) }
    Owned arc_clone [T] (x: &Arc<T>) -> Arc<T> { x.clone() }
    Owned to_string [T: Display] (x: &T) -> String { x.to_string() }
    Owned format [T: Display] (x: &T) -> String { format!("{x}") }
    Owned write [T: Display, W: std::fmt::Write] (x: &T, w: &mut W) -> std::fmt::Result { write!(w, "{x}") }
    Owned into_iter [T] (a: Vec<T>) -> usize { a.into_iter().map(|_| 1).sum() }
    Owned concat [T: Clone] (a: &[Vec<T>]) -> Vec<T> { a.concat() }
    Owned from_array [T, const N: usize] (a: [T; N]) -> Vec<T> { Vec::from(a) }
    Iterator impl_iter [I: Iterator<Item = u8>] (a: I) -> Vec<u8> { a.collect() }
}
