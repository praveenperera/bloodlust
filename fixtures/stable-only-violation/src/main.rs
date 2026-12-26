//! Needs nothing but stable Rust, which accepts the broken contract of [`load`]

use std::{env, error::Error, fs, io, path::Path};

use bl::contract;
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: MiMalloc = MiMalloc;

/// Reads a file although it declares no service, which only `cargo bloodlust check` reports
#[contract(effects())]
fn load(path: &Path) -> io::Result<Vec<u8>> {
    fs::read(path)
}

fn main() -> Result<(), Box<dyn Error>> {
    let path = env::args_os().nth(1).ok_or("usage: <file>")?;
    println!("{} bytes", load(Path::new(&path))?.len());

    Ok(())
}
