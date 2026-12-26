use bloodlust::contract;

#[contract(effects(net))]
fn control() {}

#[cfg(feature = "broken")]
#[contract(effects(gpu_memory))] //~ gpu_memory => unknown service `gpu_memory`, supported services are `fs`, `net`, `stdio`, `clock`, `env`, `process`
fn broken() {}

fn main() {
    control();
}
