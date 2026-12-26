use bloodlust::contract;

struct Subject;

#[contract(effects())]
fn control(_: &Subject) {}

#[cfg(feature = "broken")]
#[contract(effects())]
impl Subject {} //~ impl => a contract needs a free function, move it to the function it describes

fn main() {
    control(&Subject);
}
