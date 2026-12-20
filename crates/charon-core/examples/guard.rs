//! Read-only: which top-level folders of C: the analyzer would offer to delete.
use charon_core::analyzer::*;
fn main() {
    for p in [r"C:\$Recycle.Bin", r"C:\Recovery", r"C:\CharonTest"] {
        println!("typed  {p}: {}", can_delete(std::path::Path::new(p)));
    }
    let s = scan(std::path::Path::new("C:\\"), &Default::default(), &Default::default());
    for &c in &s.nodes[0].children {
        let p = s.path_of(c);
        println!("scanned {:?}: {}", p, can_delete(&p));
    }
}
