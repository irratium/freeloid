//! Acoustic silence conditioning for the Mo Xu 201 timbre stage.
//!
//! The model keeps predicting low-level spectral energy after a note ends.
//! Forcing the spectral channels of complete silence phones to the model's
//! silence floor prevents the vocoder from turning that tail into audible
//! breath inside rests.

use crate::synthesis::voice::{Result, VoiceError};

const SILENCE_SPECTRAL_FLOOR: f32 = -12.0;

/// Apply the prepared per-frame silence flags to a batch of 72-channel
/// acoustic rows starting at absolute source frame `first_frame`.
pub(super) fn apply(
    acoustics: &mut [f32],
    first_frame: usize,
    flags: Option<&[bool]>,
) -> Result<()> {
    let Some(flags) = flags else {
        return Ok(());
    };
    if !acoustics.len().is_multiple_of(72) {
        return Err(VoiceError::new(
            "Timbre silence mask requires complete 72-channel frames",
        ));
    }
    for (offset, frame) in acoustics.chunks_exact_mut(72).enumerate() {
        let index = first_frame
            .checked_add(offset)
            .ok_or_else(|| VoiceError::new("Timbre silence frame index overflow"))?;
        if flags.get(index).copied().unwrap_or(false) {
            frame[3..67].fill(SILENCE_SPECTRAL_FLOOR);
        }
    }
    Ok(())
}
