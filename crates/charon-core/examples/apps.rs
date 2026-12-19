//! Read-only: lists installed apps and (for one name) what leftovers would be suggested.
//! `cargo run -p charon-core --example apps -- "7-Zip"`
use charon_core::uninstall::*;
fn main() {
    let apps = list_installed(&uninstall_roots());
    println!("{} installed apps", apps.len());
    for a in apps.iter().take(12) {
        println!("  {} | {} | {} | {} KB | {:?}", a.name, a.version, a.publisher, a.size / 1024, a.location);
    }
    if let Some(q) = std::env::args().nth(1) {
        for a in apps.iter().filter(|a| a.name.to_lowercase().contains(&q.to_lowercase())) {
            println!("leftovers for {} (read-only preview):", a.name);
            for l in find_leftovers(a, &Roots::system(), false, &apps) {
                println!("  {:?} {} ({} KB) - {}", l.kind, l.path, l.bytes / 1024, l.reason);
            }
        }
    }
}
