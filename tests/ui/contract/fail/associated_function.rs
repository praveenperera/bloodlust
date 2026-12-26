use bloodlust::contract;

struct Subject;

#[contract(effects())]
fn control(_: Subject) {}

#[cfg(feature = "broken")]
impl Subject {
    #[contract(effects())]
    fn broken(_: Self) {} //~ Self => a contract cannot cover an associated function, annotate a free function around it
}

fn main() {
    control(Subject);
}
