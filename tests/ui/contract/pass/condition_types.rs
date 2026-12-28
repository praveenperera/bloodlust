use bloodlust::contract;

macro_rules! check {
    ($n:ty, $slice:ty, $reference:ty, $out:ty) => {
        #[contract(requires(n > 0 && x.len() == y.len()), ensures(|r| r == n))]
        #[requires_fn(valid)]
        fn identity(n: $n, x: &$slice, y: $reference) -> $out {
            n
        }
    };
}

check!(u8, [u16], &[bool], u8);

fn main() {
    assert!(valid(1, &[1u16], &[true]));
    assert!(!valid(1, &[1u16], &[true, false]));
    assert_eq!(identity(1, &[1], &[true]), 1);
}
