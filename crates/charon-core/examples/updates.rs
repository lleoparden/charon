//! Read-only: what the Updates page will list.
fn main() {
    let u = charon_core::updates::list().unwrap();
    println!("{} updates", u.len());
    for x in u.iter().take(6).chain(u.iter().rev().take(3)) {
        println!("  {} | {} | {} -> {} | {}", x.name, x.id, x.current, x.available, x.source);
    }
}
