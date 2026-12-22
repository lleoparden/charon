//! Updates the exe given as argument to the latest release (for testing the updater on a copy).
use charon_core::selfupdate;
fn main() -> anyhow::Result<()> {
    let exe = std::path::PathBuf::from(std::env::args().nth(1).expect("path to a copy of charon.exe"));
    let r = selfupdate::latest()?;
    selfupdate::install(&r, &exe)?;
    println!("updated to {}", r.version);
    Ok(())
}
