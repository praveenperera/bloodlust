//! Exports its arguments as records

use std::{env, error::Error, path::PathBuf, process::ExitCode};

use bl::linear::Outcome;
use exporter::export_records;
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: MiMalloc = MiMalloc;

fn main() -> Result<ExitCode, Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let destination = PathBuf::from(args.next().ok_or("usage: <destination> [record...]")?);
    let records = args.map(|arg| arg.into_encoded_bytes()).collect::<Vec<_>>();
    let records = records.iter().map(Vec::as_slice).collect::<Vec<_>>();

    Ok(match export_records(&destination, &records, None)? {
        Outcome::Finished(Ok(receipt)) => {
            println!("exported {} records", receipt.records);
            ExitCode::SUCCESS
        }
        Outcome::Finished(Err(error)) => return Err(error.into()),
        Outcome::Aborted { cause, cleanup } => {
            eprintln!("aborted: {cause:?}, cleanup: {cleanup:?}");
            ExitCode::FAILURE
        }
    })
}
