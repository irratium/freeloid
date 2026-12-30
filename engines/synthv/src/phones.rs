//! Compatibility phone table view used by Freeloid's tests and UI helpers.

use anyhow::{Result, bail};

#[derive(Clone, Debug)]
pub struct PhoneSet {
    pub name: String,
    pub symbols: Vec<String>,
    pub categories: Vec<String>,
    pub unified: Vec<String>,
    pub classes: Vec<String>,
}

impl PhoneSet {
    pub fn index(&self, symbol: &str) -> Result<usize> {
        self.symbols
            .iter()
            .position(|s| s == symbol)
            .ok_or_else(|| anyhow::anyhow!("unknown phoneme {symbol} in {}", self.name))
    }
}
