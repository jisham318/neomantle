//! Shared resource contracts for neomantle. See docs/DESIGN.md.
//!
//! This crate is deliberately tiny and frozen: every other crate depends on it.

pub mod resource;

pub use resource::*;
