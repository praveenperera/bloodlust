use bloodlust::contract;

struct Subject;

#[contract(effects())]
fn control(_: &Subject) {}

#[cfg(feature = "broken")]
impl Subject {
    #[contract(effects())]
    fn broken(&self) {} //~ &self => a contract cannot cover a method, annotate a free function around it
}

fn main() {
    control(&Subject);
}
