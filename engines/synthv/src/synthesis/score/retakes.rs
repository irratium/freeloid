use crate::{
    model::{RetakeSeeds, TakeSet},
    synthesis::{
        plan::NoteInput,
        voice::{Result, VoiceError, VoiceFamily},
    },
};
use serde_json::Value;

pub(super) fn validate(value: &Value, family: VoiceFamily) -> Result<()> {
    let takes = TakeSet::from_value(value).map_err(VoiceError::new)?;
    validate_seeds(takes.active().seeds(), family)
}

pub(super) fn validate_instance(value: &Value) -> Result<()> {
    let takes = TakeSet::from_value(value).map_err(VoiceError::new)?;
    if takes.active().seeds() != RetakeSeeds::default() {
        return Err(VoiceError::new(
            "Retake samples are not supported for note group instances yet. Retake the note instead.",
        ));
    }
    Ok(())
}

pub(super) fn validate_seeds(seeds: RetakeSeeds, family: VoiceFamily) -> Result<()> {
    if family != VoiceFamily::Sv2 && seeds.duration != 0 {
        return Err(VoiceError::new(
            "Duration retakes are supported only for second-generation voices. The current voice supports pitch and timbre retakes.",
        ));
    }
    Ok(())
}

pub(super) fn note_seeds(note: &NoteInput, family: VoiceFamily) -> Result<RetakeSeeds> {
    let seeds = TakeSet::from_extra(&note.extensions)
        .map_err(VoiceError::new)?
        .active()
        .seeds();
    validate_seeds(seeds, family)?;
    Ok(seeds)
}
