//! Charon engine: finds program folders, moves them to another drive behind a
//! junction, and moves them back. No UI code lives here.

pub mod busy;
pub mod drives;
pub mod epic;
pub mod fsutil;
pub mod mover;
pub mod scan;
pub mod store;
