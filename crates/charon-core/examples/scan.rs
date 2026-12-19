//! Read-only speed check: `cargo run --release -p charon-core --example scan -- C:\`
fn main() {
    let root = std::env::args().nth(1).unwrap_or_else(|| "C:\\".into());
    let t = std::time::Instant::now();
    let s = charon_core::analyzer::scan(std::path::Path::new(&root), &Default::default(), &Default::default());
    let n = &s.nodes[0];
    println!("{root}: {} files, {:.1} GB, {} folders, {} unreadable, {:.1}s", n.files, n.size as f64 / 1e9, s.nodes.len(), s.unreadable, t.elapsed().as_secs_f32());
    for &c in n.children.iter().take(8) {
        let c = &s.nodes[c as usize];
        println!("  {:>8.1} GB  {}", c.size as f64 / 1e9, c.name);
    }
}
