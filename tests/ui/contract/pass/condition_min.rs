use bloodlust::contract;

#[contract(requires(n > -128), ensures(|r| r >= -128i8))]
#[requires_fn(valid)]
fn lowest(n: i8) -> i8 {
    n - 1
}

#[contract(requires(n == -(128)), ensures(|r| r == -170141183460469231731687303715884105728i128))]
fn wide(n: i8) -> i128 {
    i128::from(n) << 120
}

#[contract(requires(n == -9223372036854775808i64 && n < 0))]
#[requires_fn(is_low)]
fn signed(n: i64) -> i64 {
    n
}

fn main() {
    assert!(is_low(i64::MIN));
    assert_eq!(signed(i64::MIN), i64::MIN);
    assert!(!valid(i8::MIN));
    assert!(valid(i8::MIN + 1));
    assert_eq!(lowest(-127), i8::MIN);
    assert_eq!(wide(i8::MIN), i128::MIN);
}
