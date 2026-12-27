use bloodlust::contract;

#[contract(effects())]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects())]
async fn broken() {} //~ async => an `async fn` can suspend or be cancelled outside the contract, annotate a synchronous function it calls

fn main() {
    control();
}
