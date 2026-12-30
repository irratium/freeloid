use super::{PcmStore, PreparedRender};
use crate::synthesis::{
    engine::{
        OwnerSynthesis, PreparedModelFeatures, PreparedRenderAcoustics, RenderStage, models,
        prepare_acoustics,
    },
    plan::OwnerInput,
    rendered::RenderedPhonemeTrack,
    score::{self, HOP_SAMPLES, LyricFrontend},
    voice::{PreparedVoice, Result, VoiceError},
};

/// Both voice generations prepare duration and pitch before choosing a demand
/// position. Frame-level acoustics and PCM remain deferred to streaming cursors.
pub fn prepare(
    voice: &PreparedVoice,
    identity: Option<u64>,
    input: &OwnerInput,
    lexicon: &LyricFrontend,
    checkpoint: impl FnMut(RenderStage) -> Result<()>,
) -> Result<PreparedRender> {
    let phrase = score::prepare_owner(input, lexicon, voice.model("duration")?, voice.family)?;
    prepare_phrase(voice, identity, &phrase, checkpoint)
}

/// Progressive preparation for an already prepared score phrase.
pub fn prepare_phrase(
    voice: &PreparedVoice,
    identity: Option<u64>,
    phrase: &score::PreparedPhrase,
    mut checkpoint: impl FnMut(RenderStage) -> Result<()>,
) -> Result<PreparedRender> {
    if !voice.speakers.is_empty() {
        // Choir owners are rendered as a complete ensemble and published as
        // ready PCM; cursor streaming is reserved for single-member programs.
        let rendered = super::super::synthesize(voice, identity, &phrase, &mut checkpoint)?;
        let pcm = PcmStore::from_complete(&rendered.state.components)?;
        let OwnerSynthesis {
            prepared,
            duration,
            pitch,
            ..
        } = rendered.state;
        return Ok(PreparedRender {
            acoustic: PreparedRenderAcoustics {
                prepared,
                duration,
                pitch: pitch.clone(),
                timings: rendered.timings,
            },
            pcm,
            pitch: rendered.visuals.pitch,
            phonemes: rendered.visuals.phonemes,
            timbre_frames: Default::default(),
        });
    }
    let acoustic = prepare_acoustics(voice, identity, phrase, checkpoint)?;
    let frames = match acoustic.prepared.features {
        PreparedModelFeatures::Sv1Local => acoustic
            .prepared
            .phones
            .iter()
            .try_fold(0_usize, |total, phone| total.checked_add(phone.frames)),
        PreparedModelFeatures::Sv2 { .. } => Some(acoustic.pitch.pitch.len()),
    }
    .ok_or_else(|| VoiceError::new("Progressive acoustic frame count overflow"))?;
    let samples = frames
        .checked_mul(HOP_SAMPLES)
        .ok_or_else(|| VoiceError::new("Progressive PCM size overflow"))?;
    let pcm = PcmStore::new(phrase.start_seconds, samples)?;
    let pitch = models::pitch_track(voice, &acoustic.prepared.phrase, acoustic.pitch.clone())?;
    let phonemes =
        RenderedPhonemeTrack::from_phrase(&acoustic.prepared.phrase, &acoustic.duration)?;
    Ok(PreparedRender {
        acoustic,
        pcm,
        pitch,
        phonemes,
        timbre_frames: Default::default(),
    })
}
