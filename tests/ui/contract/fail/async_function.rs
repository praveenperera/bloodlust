use bloodlust::contract;

#[contract(effects())]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects())]
async fn broken() {} //~ async => a contract cannot cover an `async fn`, annotate a synchronous function it calls

fn main() {
    control();
}
