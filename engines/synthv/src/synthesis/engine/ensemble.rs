//! Choir rendering: every declared speaker is an independently conditioned
//! member of the same voice bank, mixed into one publication.
use super::{PcmComponents, RenderResult, RenderStage, StageTimings, render};
use crate::synthesis::{
    execution::{self, Cancellation},
    inference::parallel,
    rendered::Waveform,
    score::PreparedPhrase,
    voice::{PreparedVoice, Result, VoiceError},
};
use rayon::prelude::*;
use std::sync::Arc;

pub(super) fn synthesize(
    voice: &PreparedVoice,
    duration_identity: Option<u64>,
    phrase: &PreparedPhrase,
    mut checkpoint: impl FnMut(RenderStage) -> Result<()>,
) -> Result<RenderResult> {
    if voice.speakers.is_empty() {
        return Err(VoiceError::new("Choir render requires declared speakers"));
    }
    // Surface the stage checkpoints while the work is still scheduled, so
    // cancellation and progress remain responsive before any member starts.
    checkpoint(RenderStage::Duration)?;
    checkpoint(RenderStage::Pitch)?;
    checkpoint(RenderStage::Timbre)?;
    checkpoint(RenderStage::Vocoder)?;
    let normalization = (1.0 / voice.speakers.len() as f32).sqrt();
    let parent = execution::current();
    let pool = parallel::pool().map_err(VoiceError::new)?;
    let results: Vec<Result<RenderResult>> = pool.install(|| {
        (0..voice.speakers.len())
            .into_par_iter()
            .map(|index| {
                let cancellation = Cancellation::child(parent.clone());
                execution::scope(cancellation, || {
                    let member = voice.member(&voice.speakers[index])?;
                    render::synthesize_single(&member, duration_identity, phrase, |_| Ok(()))
                })
            })
            .collect()
    });
    let mut retained = Vec::with_capacity(results.len());
    let mut gains = Vec::with_capacity(results.len());
    let mut timings = StageTimings::default();
    for (index, result) in results.into_iter().enumerate() {
        let result = result?;
        gains.push(normalization * 10.0_f32.powf(voice.speakers[index].gain_db / 20.0));
        timings.duration_ms += result.timings.duration_ms;
        timings.pitch_ms += result.timings.pitch_ms;
        timings.timbre_ms += result.timings.timbre_ms;
        timings.vocoder_ms += result.timings.vocoder_ms;
        timings.visuals_ms += result.timings.visuals_ms;
        retained.push(result);
    }
    let mut mix = Mix::default();
    for (result, &gain) in retained.iter().zip(&gains) {
        mix.add(&result.state.components, gain)?;
    }
    let mut result = retained
        .into_iter()
        .next()
        .ok_or_else(|| VoiceError::new("Choir produced no members"))?;
    result.state.components = mix.finish()?;
    result.audio = result
        .state
        .components
        .publish(phrase.visible_begin_seconds, phrase.visible_end_seconds)?;
    result.visuals.waveform = Waveform::new(&result.audio);
    result.timings = timings;
    Ok(result)
}

#[derive(Default)]
struct Mix {
    start_seconds: Option<f64>,
    primary: Vec<f32>,
    secondary: Vec<f32>,
}

impl Mix {
    fn add(&mut self, components: &PcmComponents, gain: f32) -> Result<()> {
        if !gain.is_finite() || components.primary.len() != components.secondary.len() {
            return Err(VoiceError::new("Invalid choir member PCM or gain"));
        }
        let rate = f64::from(crate::synthesis::score::SAMPLE_RATE);
        let start = (components.start_seconds * rate).round() as i64;
        let old_start = self
            .start_seconds
            .map_or(start, |seconds| (seconds * rate).round() as i64);
        let first = old_start.min(start);
        let end = start
            .checked_add(i64::try_from(components.primary.len()).map_err(|_| overflow())?)
            .ok_or_else(overflow)?;
        let old_end = old_start
            .checked_add(i64::try_from(self.primary.len()).map_err(|_| overflow())?)
            .ok_or_else(overflow)?;
        let len = usize::try_from(end.max(old_end).checked_sub(first).ok_or_else(overflow)?)
            .map_err(|_| overflow())?;
        let prefix = usize::try_from(old_start - first).map_err(|_| overflow())?;
        for target in [&mut self.primary, &mut self.secondary] {
            let old_len = target.len();
            target
                .try_reserve(len.saturating_sub(old_len))
                .map_err(|_| overflow())?;
            target.resize(len, 0.0);
            if prefix > 0 {
                target.copy_within(..old_len, prefix);
                target[..prefix].fill(0.0);
            }
        }
        let offset = usize::try_from(start - first).map_err(|_| overflow())?;
        for (target, source) in [
            (&mut self.primary, &components.primary),
            (&mut self.secondary, &components.secondary),
        ] {
            for (index, value) in source.iter().enumerate() {
                let out = &mut target[offset + index];
                *out += gain * *value;
                if !out.is_finite() {
                    return Err(VoiceError::new("Choir mix produced a nonfinite sample"));
                }
            }
        }
        self.start_seconds = Some(first as f64 / rate);
        Ok(())
    }

    fn finish(self) -> Result<PcmComponents> {
        Ok(PcmComponents {
            start_seconds: self
                .start_seconds
                .ok_or_else(|| VoiceError::new("Empty choir mix"))?,
            primary: Arc::from(self.primary),
            secondary: Arc::from(self.secondary),
        })
    }
}

fn overflow() -> VoiceError {
    VoiceError::new("Choir PCM timeline or allocation overflow")
}
