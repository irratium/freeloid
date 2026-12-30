//! Embedded VOCALOID4 (`v4`) synthesis runtime for Freeloid.
//!
//! The crate bundles the clean-room Rust DSE4 synthesis core and exposes the
//! engine-neutral Freeloid adapter (voicebank discovery/import, phrase
//! preparation, cached rendering, and keyboard preview).
#![allow(dead_code)]

pub(crate) mod breath;
pub(crate) mod config;
pub(crate) mod dse;
pub(crate) mod formats;
pub(crate) mod render;
pub(crate) mod score;
pub(crate) mod synth;

mod adapter;

pub use adapter::*;
