//! Read-only: the biggest sub-folders two levels under a folder.
fn main() {
    let root = std::env::args().nth(1).expect("folder");
    let s = charon_core::analyzer::scan(std::path::Path::new(&root), &Default::default(), &Default::default());
    for &c in s.nodes[0].children.iter().take(8) {
        let n = &s.nodes[c as usize];
        println!("{:>7.1} GB  {}", n.size as f64 / 1e9, n.name);
        for &g in n.children.iter().take(4) {
            let m = &s.nodes[g as usize];
            if m.size > 1_000_000_000 {
                println!("{:>15.1} GB  {}", m.size as f64 / 1e9, m.name);
            }
        }
    }
}
