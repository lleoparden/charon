//! Lists Explorer right-click entries programs added (read-only).
fn main() {
    for e in charon_core::ctxmenu::list(&charon_core::ctxmenu::Roots::real()) {
        println!("{:<5} {:<20} {:<40} {}", if e.enabled { "on" } else { "OFF" }, e.place, e.name, e.command);
    }
}
