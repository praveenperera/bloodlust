use bloodlust::contract;

macro_rules! pair {
    ($function:ident, $first:ident) => {
        #[contract(requires($first < 10))]
        fn $function($first: u32, n: u32) -> u32 { //~ n => repeated parameter name, give each parameter a distinct name for conditions
            $first + n
        }
    };
}

pair!(distinct, left);
#[cfg(feature = "broken")]
pair!(twins, n);

fn main() {
    assert_eq!(distinct(1, 50), 51);
    assert!(std::panic::catch_unwind(|| distinct(50, 1)).is_err());
}
