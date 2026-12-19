//! Read-only: how much each cleanup target would free on this PC.
fn main() {
    for t in charon_core::cleanup::targets() {
        println!("{:>10.1} MB  {}{}", charon_core::cleanup::measure(&t) as f64 / 1048576.0, t.name, if t.admin { " (admin)" } else { "" });
    }
}
