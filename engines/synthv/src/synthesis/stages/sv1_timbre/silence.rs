use crate::synthesis::voice::{Result, VoiceError};

/// Marks the complete duration of silence phones so the vocoder does not turn
/// the model's silence tail into audible breath. Silence conditioning must
/// cover the whole rest, including the frames next to voiced transitions.
pub(super) fn flags(categories: &[bool], frames: &[usize]) -> Result<Vec<bool>> {
    if categories.len() != frames.len() {
        return Err(VoiceError::new("Silence phone flags are not aligned"));
    }
    let count = frames
        .iter()
        .try_fold(0usize, |total, &frames| total.checked_add(frames))
        .filter(|&count| count <= i32::MAX as usize)
        .ok_or_else(|| VoiceError::new("Silence timeline overflows"))?;
    let mut result = Vec::with_capacity(count);
    for (&silence, &length) in categories.iter().zip(frames) {
        result.extend(std::iter::repeat_n(silence, length));
    }
    debug_assert_eq!(result.len(), count);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_cover_complete_silence_phones() {
        let flags = flags(&[true, false, true, false], &[4, 5, 3, 2]).unwrap();
        assert_eq!(
            flags,
            vec![
                true, true, true, true, false, false, false, false, false, true, true, true,
                false, false
            ]
        );
    }
}
