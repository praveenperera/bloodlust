extern crate bloodlust;

#[bloodlust::contract(requires(n > 0 && xs.len() == ys.len()), ensures(|r| r == n))]
#[requires_fn(valid)]
fn identity<T>(n: u8, xs: &[T], ys: &[bool]) -> u8 {
    n
}

fn main() {
    assert!(valid(1, &[4], &[true]));
    assert!(!valid(0, &[4], &[true]));
    assert_eq!(identity(1, &[4], &[true]), 1);
}
