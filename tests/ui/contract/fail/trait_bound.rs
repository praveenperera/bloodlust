use bloodlust::contract;

#[contract(effects())]
fn control<'a, 'b>(_: &'a u8, _: &'b u8)
where
    'a: 'b,
{
}

#[cfg(feature = "broken")]
#[contract(effects())]
fn broken()
where
    String: Clone, //~ String: Clone => a contract cannot cover a function with trait bounds, annotate a concrete function that calls it
{
}

fn main() {
    control(&1, &2);
}
