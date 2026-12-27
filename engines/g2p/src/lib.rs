//! Shared grapheme-to-phoneme model and language auto-detection.
//!
//! SynthV expects ARPABET phonemes and uses the bundled CMU dictionary with
//! the neural English G2P model as a fallback for unknown words. VOCALOID6
//! converts the same ARPABET output to its own pronunciation tokens instead
//! of shipping a separate DLL dictionary.

pub mod english;
pub mod language;
