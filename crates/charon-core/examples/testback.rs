//! Test helper: moves every record in the TEST store (C:\CharonTest) back. Refuses anything outside C:\CharonTest.
use charon_core::{mover, store::Store};
use std::sync::atomic::AtomicBool;

fn main() {
    let store = Store::new(r"C:\CharonTest\Program Files\charon-state.json");
    for r in store.load().unwrap().moves {
        assert!(r.source.starts_with(r"C:\CharonTest"), "not test data: {}", r.source.display());
        let out = mover::move_back(&store, &r, &mut |_| {}, &AtomicBool::new(false));
        println!("{}: {:?}", r.name, out.map(|_| "back"));
    }
}
