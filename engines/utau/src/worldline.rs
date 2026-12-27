use crate::VoiceSample;
use rayon::prelude::*;
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    hash::{Hash, Hasher},
    sync::{Arc, Mutex, OnceLock},
};

pub const SAMPLE_RATE: i32 = 44_100;
pub const HOP_SIZE: i32 = 441;
pub const PITCH_CURVE_TICK_STEP: f64 = 5.;
const RESAMPLER_PADDING: usize = 2;
const WORLD_FFT_SIZE: usize = 2048;
const WORLD_SAFE_MIN: f64 = 1e-12;
const WORLD_DEFAULT_F0: f64 = 500.;

struct SourceAnalysis {
    f0: Vec<f64>,
    spectral: Vec<f64>,
    aperiodic: Vec<f64>,
}

/// Source pitch data decoded from a UTAU `.frq` file.
#[derive(Clone, Debug)]
pub struct SourcePitchAnalysis {
    pub hop_size: usize,
    pub average_f0: f64,
    pub f0: Vec<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct WorldKey {
    first: u64,
    second: u64,
}

struct WorldHasher {
    first: std::collections::hash_map::DefaultHasher,
    second: std::collections::hash_map::DefaultHasher,
}

impl WorldHasher {
    fn new(domain: &str) -> Self {
        let mut first = std::collections::hash_map::DefaultHasher::new();
        let mut second = std::collections::hash_map::DefaultHasher::new();
        domain.hash(&mut first);
        0x517c_c1b7_2722_0a95_u64.hash(&mut first);
        domain.hash(&mut second);
        0x9e3779b9_7f4a_7c15_u64.hash(&mut second);
        Self { first, second }
    }

    fn put<T: Hash + ?Sized>(&mut self, value: &T) {
        value.hash(&mut self.first);
        value.hash(&mut self.second);
    }

    fn finish(self) -> WorldKey {
        WorldKey {
            first: self.first.finish(),
            second: self.second.finish(),
        }
    }
}

const ANALYSIS_CACHE_MAX_ENTRIES: usize = 32;
const ANALYSIS_CACHE_MAX_BYTES: usize = 96 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct AnalysisCacheKey {
    source_path: std::path::PathBuf,
    file_len: u64,
    file_modified_nanos: u128,
    content_hash: Option<WorldKey>,
    source_len: usize,
    input_sample_rate: u32,
    sample_rate: usize,
    hop: usize,
    trim_start: usize,
    trim_end: usize,
    frq_hash: Option<WorldKey>,
}

#[derive(Default)]
struct AnalysisCache {
    entries: HashMap<AnalysisCacheKey, Arc<SourceAnalysis>>,
    order: VecDeque<AnalysisCacheKey>,
    bytes: usize,
}

impl AnalysisCache {
    fn get(&mut self, key: &AnalysisCacheKey) -> Option<Arc<SourceAnalysis>> {
        let analysis = self.entries.get(key).cloned()?;
        self.order.retain(|entry| entry != key);
        self.order.push_back(key.clone());
        Some(analysis)
    }

    fn insert(&mut self, key: AnalysisCacheKey, analysis: Arc<SourceAnalysis>, bytes: usize) {
        if bytes > ANALYSIS_CACHE_MAX_BYTES {
            return;
        }
        self.remove(&key);
        self.bytes = self.bytes.saturating_add(bytes);
        self.entries.insert(key.clone(), analysis);
        self.order.push_back(key);
        while self.bytes > ANALYSIS_CACHE_MAX_BYTES
            || self.entries.len() > ANALYSIS_CACHE_MAX_ENTRIES
        {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.remove(&oldest);
        }
    }

    fn remove(&mut self, key: &AnalysisCacheKey) {
        if let Some(previous) = self.entries.remove(key) {
            let bytes = (previous.f0.len() + previous.spectral.len() + previous.aperiodic.len())
                * std::mem::size_of::<f64>();
            self.bytes = self.bytes.saturating_sub(bytes);
        }
        self.order.retain(|entry| entry != key);
    }
}

fn analysis_cache() -> &'static Mutex<AnalysisCache> {
    static CACHE: OnceLock<Mutex<AnalysisCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(AnalysisCache::default()))
}

fn load_frq(source: &VoiceSample) -> Option<(Vec<u8>, i32, Vec<f64>)> {
    let path = crate::source_frq_path(&source.source_path);
    let bytes = std::fs::read(path).ok()?;
    if bytes.get(..8)? != b"FREQ0003" {
        return None;
    }
    let hop_size = i32::from_le_bytes(bytes.get(8..12)?.try_into().ok()?);
    if hop_size <= 0 {
        return None;
    }
    let length = i32::from_le_bytes(bytes.get(36..40)?.try_into().ok()?);
    if length < 0 || length as usize > bytes.len().saturating_sub(40) / 16 {
        return None;
    }
    let f0 = (0..length as usize)
        .map(|index| {
            let offset = 40 + index * 16;
            f64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
        })
        .collect();
    Some((bytes, hop_size, f0))
}

/// Load and validate the FREQ0003 pitch data associated with a voice sample.
pub fn load_source_pitch_analysis(source: &VoiceSample) -> Option<SourcePitchAnalysis> {
    let (bytes, hop_size, f0) = load_frq(source)?;
    let average_f0 = f64::from_le_bytes(bytes.get(12..20)?.try_into().ok()?);
    if !average_f0.is_finite() || average_f0 <= 0. {
        return None;
    }
    Some(SourcePitchAnalysis {
        hop_size: hop_size as usize,
        average_f0,
        f0,
    })
}

/// Neutral timing and overlap inputs for UTAU's MODP/source-pitch correction.
pub struct ModpPitchTiming {
    pub pitch_start_tick: i32,
    pub phone_position_tick: i32,
    pub phone_end_tick: i32,
    pub tempo_bpm: f64,
    pub velocity: i32,
    pub modp: f32,
    pub preutter_ms: f64,
    pub tail_intrude_ms: f64,
    pub tail_overlap_ms: f64,
    pub previous_adjacent: bool,
    pub next_adjacent: bool,
    pub envelope_start: f64,
    pub envelope_end: f64,
}

/// Apply UTAU's FRQ-derived consonant/vowel pitch correction to a phrase curve.
pub fn apply_modp_pitch(
    pitches: &mut [f32],
    sample: &VoiceSample,
    frq: &SourcePitchAnalysis,
    timing: ModpPitchTiming,
) {
    if pitches.is_empty() || frq.f0.is_empty() || frq.average_f0 <= 0. || timing.tempo_bpm <= 0. {
        return;
    }
    let to_frq_index =
        |ms: f64| (ms * SAMPLE_RATE as f64 / 1000. / frq.hop_size as f64).floor() as usize;
    let offset = to_frq_index(sample.offset_ms).min(frq.f0.len());
    let consonant = to_frq_index(sample.offset_ms + sample.consonant_ms).min(frq.f0.len());
    let cutoff = if sample.cutoff_ms < 0. {
        to_frq_index(sample.offset_ms - sample.cutoff_ms).min(frq.f0.len())
    } else {
        frq.f0.len().saturating_sub(to_frq_index(sample.cutoff_ms))
    };
    if offset >= consonant || consonant >= cutoff {
        return;
    }
    let mut completed = frq.f0.clone();
    for index in 0..completed.len() {
        if frq.f0[index] > 60. {
            continue;
        }
        let before = (0..index).rev().find(|&candidate| frq.f0[candidate] > 60.);
        let after = (index + 1..frq.f0.len()).find(|&candidate| frq.f0[candidate] > 60.);
        completed[index] = match (before, after) {
            (Some(left), Some(right)) => {
                frq.f0[left]
                    + (frq.f0[right] - frq.f0[left]) * (index - left) as f64 / (right - left) as f64
            }
            (Some(left), None) => frq.f0[left],
            (None, Some(right)) => frq.f0[right],
            (None, None) => 0.,
        };
    }
    let average_tone = 69. + 12. * (frq.average_f0 / 440.).log2();
    let tone_diff = |range: std::ops::Range<usize>| {
        completed[range]
            .iter()
            .map(|&f0| {
                if f0 > 0. {
                    69. + 12. * (f0 / 440.).log2() - average_tone
                } else {
                    0.
                }
            })
            .collect::<Vec<_>>()
    };
    let fixed = tone_diff(offset..consonant);
    let stretched = tone_diff(consonant..cutoff);
    if fixed.is_empty() || stretched.is_empty() {
        return;
    }

    let ticks_per_ms = timing.tempo_bpm * 480. / 60_000.;
    let consonant_stretch = 2f64.powf(1. - timing.velocity as f64 / 100.);
    let preutter_ms = timing
        .preutter_ms
        .min(sample.preutter_ms * consonant_stretch);
    let preutter_ticks = preutter_ms * ticks_per_ms;
    let position_index = (timing.phone_position_tick - timing.pitch_start_tick) / 5;
    let start_index =
        (((timing.phone_position_tick - timing.pitch_start_tick) as f64 - preutter_ticks) / 5.)
            .floor() as i32;
    let start_index = start_index.max(0);
    let consonant_ticks =
        (sample.consonant_ms - sample.preutter_ms) * consonant_stretch * ticks_per_ms;
    let start_stretch = position_index + (consonant_ticks / 5.).round_ties_even() as i32;
    let tail_ticks = (timing.tail_intrude_ms - timing.tail_overlap_ms) * ticks_per_ms;
    let end_index =
        (((timing.phone_end_tick - timing.pitch_start_tick) as f64 - tail_ticks).ceil() as i32 / 5)
            .clamp(0, pitches.len() as i32);
    if end_index <= start_index || start_stretch < 0 {
        return;
    }
    let frq_interval_ticks = (1000. * frq.hop_size as f64 / SAMPLE_RATE as f64) * ticks_per_ms;
    if frq_interval_ticks <= 0. {
        return;
    }
    let mut stretch = 1.;
    if stretched.len() as f64 * frq_interval_ticks < (end_index - start_stretch).max(0) as f64 * 5.
    {
        stretch = (end_index - start_stretch).max(0) as f64 * 5.
            / (stretched.len() as f64 * frq_interval_ticks);
    }
    let sample_curve = |values: &[f64], point: f64| {
        let min = (point.floor() as isize).clamp(0, values.len() as isize - 1) as usize;
        let max = (point.ceil() as isize).clamp(0, values.len() as isize - 1) as usize;
        if min == max {
            values[min]
        } else {
            values[min] + (values[max] - values[min]) * (point - min as f64)
        }
    };
    let fade = |diff: f64, pitch_index: i32| {
        let percentage = (pitch_index - start_index) as f64 / (end_index - start_index) as f64;
        let mut value = diff;
        if timing.next_adjacent && percentage > timing.envelope_end {
            value *=
                ((1. - percentage) / (1. - timing.envelope_end).max(f64::EPSILON)).clamp(0., 1.);
        }
        if timing.previous_adjacent && percentage < timing.envelope_start {
            value *= (percentage / timing.envelope_start.max(f64::EPSILON)).clamp(0., 1.);
        }
        value
    };
    for i in 0.. {
        let pitch_index = start_stretch + i;
        if pitch_index > end_index || pitch_index >= pitches.len() as i32 {
            break;
        }
        let point = i as f64 * (5. / frq_interval_ticks) / stretch;
        pitches[pitch_index as usize] +=
            (fade(sample_curve(&stretched, point), pitch_index) * timing.modp as f64) as f32;
    }
    let mut i = 0_i32;
    loop {
        let pitch_index = start_stretch + i - 1;
        if pitch_index < start_index {
            break;
        }
        if pitch_index > end_index || pitch_index >= pitches.len() as i32 {
            i -= 1;
            continue;
        }
        let point = fixed.len() as f64 + (i as f64 * (5. / frq_interval_ticks) / consonant_stretch);
        pitches[pitch_index as usize] +=
            (fade(sample_curve(&fixed, point), pitch_index) * timing.modp as f64) as f32;
        i -= 1;
    }
}

pub struct ResampleRequest<'a> {
    pub tone: f64,
    pub tempo: f64,
    pub velocity: i32,
    pub volume: f64,
    pub direct: bool,
    pub gender_curve: &'a [f32],
    pub tension_curve: &'a [f32],
    pub breathiness_curve: &'a [f32],
    pub voicing_curve: &'a [f32],
    pub flags: &'a [(String, Option<i32>)],
    pub offset_ms: f64,
    pub cutoff_ms: f64,
    pub consonant_ms: f64,
    pub duration_ms: f64,
    /// Pitch offsets in cents sampled every five ticks from the requested output start.
    pub pitch_cents: &'a [f32],
}

/// One Worldline-R request as it enters phrase-level feature synthesis.
///
/// UTAU analyzes each request independently, blends the resulting WORLD
/// features at the phrase frame positions, and synthesizes the phrase once.
/// The resampler pitch array is intentionally not part of this request: the
/// renderer applies the shared phrase pitch curve after feature blending.
#[derive(Clone)]
pub struct PhraseSegment {
    pub sample: Arc<VoiceSample>,
    pub velocity: i32,
    pub volume: f64,
    pub direct: bool,
    pub flags: Vec<(String, Option<i32>)>,
    pub offset_ms: f64,
    pub cutoff_ms: f64,
    pub consonant_ms: f64,
    pub duration_ms: f64,
    pub position_ms: f64,
    pub skip_ms: f64,
    pub length_ms: f64,
    pub fade_in_ms: f64,
    pub fade_out_ms: f64,
}

/// Neutral timing and expression input for constructing a UTAU WORLD segment.
/// Project ticks and tempo mapping are resolved by the editor before this call.
pub struct PhraseSegmentInput {
    pub sample: Arc<VoiceSample>,
    pub velocity: i32,
    pub volume: f64,
    pub direct: bool,
    pub flags: Vec<(String, Option<i32>)>,
    pub start_ms: f64,
    pub phrase_origin_ms: f64,
    pub duration_ms: f64,
    pub preutter_ms: f64,
    pub tail_intrude_ms: f64,
    pub tail_overlap_ms: f64,
    pub output_end_ms: f64,
    pub fade_in_ms: f64,
    pub fade_out_ms: f64,
}

/// A prepared segment plus timing values also needed by the editor scheduler.
pub struct PreparedPhraseSegment {
    pub segment: PhraseSegment,
    pub skip_over_ms: f64,
}

/// Fade durations selected by UTAU's resampler envelope policy.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhoneFadeTiming {
    pub fade_in_ms: f64,
    pub fade_out_ms: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModpPhoneTimingInput {
    pub start_ms: f64,
    pub duration_ms: f64,
    pub preutter_ms: f64,
    pub tail_intrude_ms: f64,
    pub tail_overlap_ms: f64,
    pub overlapped: bool,
    pub overlap_ms: f64,
    pub attack_delta_ms: f64,
    pub release_delta_ms: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModpPhonePosition {
    pub start_ms: f64,
    pub duration_ms: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModpPhoneContext {
    pub fade_in_ms: f64,
    pub fade_out_ms: f64,
    pub previous_adjacent: bool,
    pub next_adjacent: bool,
    pub envelope_start: f64,
    pub envelope_end: f64,
}

/// Project-independent timing for grouping adjacent UTAU phoneme groups.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhraseTiming {
    pub start_ms: f64,
    pub end_ms: f64,
}

/// Split UTAU WORLD phrases at every positive gap between adjacent groups.
pub fn phrase_ranges(timing: &[PhraseTiming]) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let mut first = 0;
    while first < timing.len() {
        let mut end = first + 1;
        while end < timing.len() {
            if timing[end].start_ms - timing[end - 1].end_ms > 0. {
                break;
            }
            end += 1;
        }
        ranges.push(first..end);
        first = end;
    }
    ranges
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhonePhraseBatch {
    pub start: usize,
    /// Exclusive lookahead limit, which may extend beyond the next batch start.
    pub lookahead_end: usize,
}

pub struct PhrasePitchRun<'a> {
    pub start_tick: i32,
    pub values: &'a [f32],
}

pub fn phrase_hop_duration_ms() -> f64 {
    HOP_SIZE as f64 * 1000. / SAMPLE_RATE as f64
}

pub fn phrase_frame_count(duration_ms: f64) -> usize {
    (duration_ms / phrase_hop_duration_ms()).ceil() as usize
}

/// Sample UTAU's five-tick phrase pitch grid, preferring the latest run
/// whose tick range contains the rounded phrase-grid tick.
pub fn sample_phrase_pitch(runs: &[PhrasePitchRun<'_>], sample_tick: f64) -> Option<f32> {
    let run = runs
        .iter()
        .rev()
        .find(|run| {
            sample_tick >= run.start_tick as f64
                && sample_tick
                    <= run.start_tick as f64
                        + run.values.len().saturating_sub(1) as f64 * PITCH_CURVE_TICK_STEP
        })
        .or_else(|| runs.last())?;
    let start_tick = run.start_tick;
    let values = run.values;
    if values.is_empty() {
        return None;
    }
    let index = ((sample_tick - start_tick as f64) / PITCH_CURVE_TICK_STEP)
        .floor()
        .clamp(0., values.len().saturating_sub(1) as f64) as usize;
    Some(values[index])
}

/// Resolve WORLD phrase starts and their accumulated lookahead limits.
/// Starts follow adjacent-phone gaps, while lookahead follows the accumulated
/// phrase end, matching the renderer's established two-stage behavior.
pub fn phone_phrase_batches(
    timing: &[PhraseTiming],
    gap_tolerance_ms: f64,
) -> Vec<PhonePhraseBatch> {
    timing
        .iter()
        .enumerate()
        .filter_map(|(start, current)| {
            let is_start =
                start == 0 || current.start_ms > timing[start - 1].end_ms + gap_tolerance_ms;
            if !is_start {
                return None;
            }
            let mut lookahead_end = start + 1;
            let mut phrase_end_ms = current.end_ms;
            while let Some(next) = timing.get(lookahead_end) {
                if next.start_ms > phrase_end_ms + gap_tolerance_ms {
                    break;
                }
                phrase_end_ms = phrase_end_ms.max(next.end_ms);
                lookahead_end += 1;
            }
            Some(PhonePhraseBatch {
                start,
                lookahead_end,
            })
        })
        .collect()
}

/// Resolve UTAU's overlap defaults and attack/release expression deltas.
pub fn phone_fade_timing(
    overlapped: bool,
    overlap_ms: f64,
    tail_overlap_ms: f64,
    attack_delta_ms: f64,
    release_delta_ms: f64,
) -> PhoneFadeTiming {
    let fade_in_ms = (if overlapped { overlap_ms } else { 5. } + attack_delta_ms).max(5.);
    let fade_out_ms = (if tail_overlap_ms > 0. {
        tail_overlap_ms
    } else {
        35.
    } + release_delta_ms)
        .max(0.);
    PhoneFadeTiming {
        fade_in_ms,
        fade_out_ms,
    }
}

/// Build UTAU's MODP phone adjacency and normalized envelope context.
pub fn modp_phone_context(
    current: ModpPhoneTimingInput,
    previous: Option<ModpPhonePosition>,
    next: Option<ModpPhonePosition>,
) -> ModpPhoneContext {
    let fade = phone_fade_timing(
        current.overlapped,
        current.overlap_ms,
        current.tail_overlap_ms,
        current.attack_delta_ms,
        current.release_delta_ms,
    );
    let p0_ms = -current.preutter_ms;
    let p1_ms = p0_ms + fade.fade_in_ms;
    let p2_ms = 0.0_f64.max(p1_ms);
    let p4_ms = current.duration_ms - current.tail_intrude_ms + current.tail_overlap_ms;
    let p3_ms = p2_ms.max(p4_ms - fade.fade_out_ms);
    let envelope_span = (p4_ms - p0_ms).max(0.001);
    let previous_adjacent = previous
        .is_some_and(|previous| previous.start_ms + previous.duration_ms >= current.start_ms);
    let next_adjacent =
        next.is_some_and(|next| current.start_ms + current.duration_ms >= next.start_ms);
    ModpPhoneContext {
        fade_in_ms: fade.fade_in_ms,
        fade_out_ms: fade.fade_out_ms,
        previous_adjacent,
        next_adjacent,
        envelope_start: (p1_ms - p0_ms) / envelope_span,
        envelope_end: (p3_ms - p0_ms) / envelope_span,
    }
}

fn pulled_sample_ms(sample: &VoiceSample, velocity: i32, leading_ms: f64) -> f64 {
    let stretch = crate::VoiceSample::stretch(velocity);
    let pulled_ms = ((leading_ms / stretch - sample.preutter_ms) * 1000.).round() / 1000.;
    pulled_ms.clamp(0., sample.offset_ms.max(0.))
}

/// Apply UTAU velocity stretch to an oto sample's timing metadata.
pub fn scale_phone_timing(preutter_ms: f64, overlap_ms: f64, velocity: i32) -> (f64, f64) {
    let stretch = crate::VoiceSample::stretch(velocity);
    (preutter_ms * stretch, overlap_ms * stretch)
}

/// Validate an oto sample after UTAU's leading-time pull is applied.
pub fn validate_phrase_sample(
    sample: &VoiceSample,
    velocity: i32,
    leading_ms: f64,
) -> Result<(), &'static str> {
    let pulled_ms = pulled_sample_ms(sample, velocity, leading_ms);
    let offset_ms = sample.offset_ms - pulled_ms;
    let cutoff_ms = if sample.cutoff_ms < 0. {
        sample.cutoff_ms - pulled_ms
    } else {
        sample.cutoff_ms
    };
    let duration_ms = sample.samples.len() as f64 * 1000. / sample.sample_rate.max(1) as f64;
    let end_ms = if cutoff_ms < 0. {
        -cutoff_ms + offset_ms
    } else {
        duration_ms - cutoff_ms
    };
    if cutoff_ms < 0. && end_ms > duration_ms + 0.1 {
        return Err("Oto cutoff exceeds audio duration");
    }
    if end_ms <= offset_ms {
        return Err("Oto cutoff is before offset");
    }
    Ok(())
}

/// Apply UTAU sample-leading and resampler-duration rules to a WORLD segment.
pub fn prepare_phrase_segment(input: PhraseSegmentInput) -> PreparedPhraseSegment {
    let pulled_ms = pulled_sample_ms(&input.sample, input.velocity, input.preutter_ms);
    let stretch = crate::VoiceSample::stretch(input.velocity);
    let pitch_leading_ms = (input.sample.preutter_ms + pulled_ms) * stretch;
    let skip_over_ms = pitch_leading_ms - input.preutter_ms;
    let consonant_ms = input.sample.consonant_ms + pulled_ms;
    let duration_correction_ms = input.preutter_ms - input.tail_intrude_ms + input.tail_overlap_ms;
    let duration_ms = (input.duration_ms + duration_correction_ms + skip_over_ms)
        .max(consonant_ms)
        .max(0.);
    let duration_ms = (duration_ms / 50. + 0.5).ceil() * 50.;
    let p4_ms = input.output_end_ms - input.start_ms;
    let segment = PhraseSegment {
        sample: input.sample.clone(),
        velocity: input.velocity,
        volume: input.volume,
        direct: input.direct,
        flags: input.flags,
        offset_ms: input.sample.offset_ms - pulled_ms,
        cutoff_ms: if input.sample.cutoff_ms < 0. {
            input.sample.cutoff_ms - pulled_ms
        } else {
            input.sample.cutoff_ms
        },
        consonant_ms,
        duration_ms,
        position_ms: input.start_ms - input.preutter_ms - input.phrase_origin_ms,
        skip_ms: skip_over_ms,
        length_ms: p4_ms + input.preutter_ms,
        fade_in_ms: input.fade_in_ms,
        fade_out_ms: input.fade_out_ms,
    };
    PreparedPhraseSegment {
        segment,
        skip_over_ms,
    }
}

pub struct PhraseCurves<'a> {
    pub f0: &'a [f64],
    pub gender: &'a [f64],
    pub tension: &'a [f64],
    pub breathiness: &'a [f64],
    pub voicing: &'a [f64],
}

/// Editor-sampled curve values before UTAU WORLD-specific unit conversion.
pub struct PhraseCurveInput<'a> {
    /// Pitch offsets in cents, sampled at the UTAU phrase hop.
    pub pitch_cents: &'a [f32],
    pub gender: &'a [f32],
    pub tension: &'a [f32],
    pub breathiness: &'a [f32],
    pub voicing: &'a [f32],
}

/// WORLD-ready curves generated from editor-sampled, model-neutral values.
pub struct PreparedPhraseCurves {
    pub f0: Vec<f64>,
    pub gender: Vec<f64>,
    pub tension: Vec<f64>,
    pub breathiness: Vec<f64>,
    pub voicing: Vec<f64>,
}

/// Native-rate PCM produced by a UTAU phrase render.
pub struct RenderedPhrase {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

/// Render a UTAU phrase and discard source frames before its output origin.
pub fn render_phrase_pcm(
    segments: &[PhraseSegment],
    curves: PhraseCurves<'_>,
    duration_ms: f64,
    phrase_origin_ms: f64,
) -> Result<RenderedPhrase, String> {
    let samples = resample_phrase(
        segments,
        curves,
        duration_ms,
        HOP_SIZE as usize,
        SAMPLE_RATE as usize,
    )?;
    let signed_origin_frame = (phrase_origin_ms * SAMPLE_RATE as f64 / 1000.).trunc() as i64;
    let trim_frames = signed_origin_frame.saturating_neg().max(0) as usize;
    Ok(RenderedPhrase {
        samples: samples.into_iter().skip(trim_frames).collect(),
        sample_rate: SAMPLE_RATE as u32,
    })
}

/// Convert UTAU expression units into WORLD frequency and normalized controls.
pub fn prepare_phrase_curves(input: PhraseCurveInput<'_>) -> PreparedPhraseCurves {
    let f0 = input
        .pitch_cents
        .iter()
        .map(|pitch| 440. * 2f64.powf((*pitch as f64 / 100. - 69.) / 12.))
        .collect();
    let scale_expression = |values: &[f32]| {
        values
            .iter()
            .map(|value| 0.5 + 0.005 * (*value as f64).clamp(-100., 100.))
            .collect::<Vec<_>>()
    };
    PreparedPhraseCurves {
        f0,
        gender: scale_expression(input.gender),
        tension: scale_expression(input.tension),
        breathiness: scale_expression(input.breathiness),
        voicing: input
            .voicing
            .iter()
            .map(|value| *value as f64 * 0.01)
            .collect(),
    }
}

fn to_worldline_rate(samples: &[f32], input_rate: u32) -> Vec<f32> {
    if input_rate == SAMPLE_RATE as u32 {
        return samples.to_vec();
    }
    if samples.is_empty() {
        return Vec::new();
    }
    let output_len = (samples.len() as u64 * SAMPLE_RATE as u64 / input_rate.max(1) as u64)
        .clamp(1, i32::MAX as u64) as usize;
    (0..output_len)
        .map(|index| {
            let position = index as f64 * input_rate as f64 / SAMPLE_RATE as f64;
            let start = (position.floor() as usize).min(samples.len() - 1);
            let end = (start + 1).min(samples.len() - 1);
            let fraction = (position - start as f64) as f32;
            samples[start] * (1. - fraction) + samples[end] * fraction
        })
        .collect()
}

fn interpolate(values: &[f64], position: f64) -> f64 {
    if values.is_empty() {
        return 0.;
    }
    let position = position.clamp(0., values.len().saturating_sub(1) as f64);
    let start = position.floor() as usize;
    let end = (start + 1).min(values.len() - 1);
    let fraction = position - start as f64;
    values[start] * (1. - fraction) + values[end] * fraction
}

fn interpolate_f32(values: &[f32], position: f64) -> f64 {
    if values.is_empty() {
        return 0.;
    }
    let position = position.clamp(0., values.len().saturating_sub(1) as f64);
    let start = position.floor() as usize;
    let end = (start + 1).min(values.len() - 1);
    let fraction = position - start as f64;
    values[start] as f64 * (1. - fraction) + values[end] as f64 * fraction
}

fn flag_value(flags: &[(String, Option<i32>)], name: &str, default: i32) -> i32 {
    flags
        .iter()
        .find(|(flag, _)| flag == name)
        .and_then(|(_, value)| *value)
        .unwrap_or(default)
}

const RESAMPLE_CACHE_MAX_ENTRIES: usize = 128;
const RESAMPLE_CACHE_MAX_BYTES: usize = 128 * 1024 * 1024;

#[derive(Default)]
struct ResampleCache {
    entries: HashMap<WorldKey, Vec<f32>>,
    order: VecDeque<WorldKey>,
    bytes: usize,
}

impl ResampleCache {
    fn get(&mut self, key: &WorldKey) -> Option<Vec<f32>> {
        let rendered = self.entries.get(key).cloned()?;
        self.order.retain(|entry| entry != key);
        self.order.push_back(*key);
        Some(rendered)
    }

    fn insert(&mut self, key: WorldKey, rendered: Vec<f32>) {
        let bytes = rendered.len().saturating_mul(std::mem::size_of::<f32>());
        if bytes > RESAMPLE_CACHE_MAX_BYTES {
            return;
        }
        if let Some(previous) = self.entries.remove(&key) {
            self.bytes = self
                .bytes
                .saturating_sub(previous.len().saturating_mul(std::mem::size_of::<f32>()));
            self.order.retain(|entry| entry != &key);
        }
        self.bytes = self.bytes.saturating_add(bytes);
        self.entries.insert(key, rendered);
        self.order.push_back(key);
        while self.bytes > RESAMPLE_CACHE_MAX_BYTES
            || self.entries.len() > RESAMPLE_CACHE_MAX_ENTRIES
        {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(previous) = self.entries.remove(&oldest) {
                self.bytes = self
                    .bytes
                    .saturating_sub(previous.len().saturating_mul(std::mem::size_of::<f32>()));
            }
        }
    }
}

fn resample_cache() -> &'static Mutex<ResampleCache> {
    static CACHE: OnceLock<Mutex<ResampleCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(ResampleCache::default()))
}

/// Analyze, retime and resynthesize one oto sample with the Rust UTAU renderer.
pub fn resample(sample: &VoiceSample, request: &ResampleRequest<'_>) -> Result<Vec<f32>, String> {
    let mut hasher = WorldHasher::new("utau-resample-v1");
    hasher.put(&sample.sample_rate);
    hasher.put(&sample.source_path);
    hasher.put(&sample.offset_ms.to_bits());
    hasher.put(&sample.cutoff_ms.to_bits());
    hasher.put(&sample.consonant_ms.to_bits());
    hasher.put(&(sample.samples.len() as u64));
    for value in &sample.samples {
        hasher.put(&value.to_bits());
    }
    if let Some((bytes, _, _)) = load_frq(sample) {
        hasher.put(&bytes);
    }
    hasher.put(&request.tone.to_bits());
    hasher.put(&request.tempo.to_bits());
    hasher.put(&request.velocity);
    hasher.put(&request.volume.to_bits());
    hasher.put(&request.direct);
    for curve in [
        request.gender_curve,
        request.tension_curve,
        request.breathiness_curve,
        request.voicing_curve,
    ] {
        hasher.put(&(curve.len() as u64));
        for value in curve {
            hasher.put(&value.to_bits());
        }
    }
    hasher.put(&request.flags);
    hasher.put(&request.offset_ms.to_bits());
    hasher.put(&request.cutoff_ms.to_bits());
    hasher.put(&request.consonant_ms.to_bits());
    hasher.put(&request.duration_ms.to_bits());
    hasher.put(&(request.pitch_cents.len() as u64));
    for pitch in request.pitch_cents {
        hasher.put(&pitch.to_bits());
    }
    let key = hasher.finish();
    if let Some(rendered) = resample_cache()
        .lock()
        .map_err(|_| "Worldline render cache is unavailable".to_owned())?
        .get(&key)
    {
        return Ok(rendered);
    }
    let rendered = resample_uncached(sample, request)?;
    let mut cache = resample_cache()
        .lock()
        .map_err(|_| "Worldline render cache is unavailable".to_owned())?;
    cache.insert(key, rendered.clone());
    Ok(rendered)
}

fn resample_uncached(
    sample: &VoiceSample,
    request: &ResampleRequest<'_>,
) -> Result<Vec<f32>, String> {
    resample_worldline(sample, request)
}

struct PhraseSegmentFeatures {
    f0: Vec<f64>,
    spectral: Vec<f64>,
    aperiodic: Vec<f64>,
}

/// Analyze and retime all phone segments, blend their WORLD features in phrase
/// space, and run WORLD synthesis once for the complete phrase.
pub fn resample_phrase(
    segments: &[PhraseSegment],
    curves: PhraseCurves<'_>,
    _phrase_duration_ms: f64,
    hop: usize,
    sample_rate: usize,
) -> Result<Vec<f32>, String> {
    if segments.is_empty() || hop == 0 || sample_rate == 0 {
        return Ok(Vec::new());
    }
    let frame_ms = hop as f64 * 1000. / sample_rate as f64;
    let bins = WORLD_FFT_SIZE / 2 + 1;
    let mut analyzed = Vec::with_capacity(segments.len());
    // PhraseSynthV2 derives its synthesis length solely from the segment p4
    // values. The renderer's estimated phrase duration is layout metadata and
    // must not add an extra WORLD frame here.
    let mut total_frames = 0usize;

    let prepared = segments
        .par_iter()
        .map(
            |segment| -> Result<
                Option<(
                    PhraseSegmentFeatures,
                    isize,
                    isize,
                    isize,
                    isize,
                    isize,
                    isize,
                    isize,
                )>,
                String,
            > {
                if segment.direct || segment.sample.samples.is_empty() {
                    return Ok(None);
                }
                let request = ResampleRequest {
                    tone: 60.,
                    tempo: 120.,
                    velocity: segment.velocity,
                    volume: segment.volume,
                    direct: segment.direct,
                    gender_curve: &[],
                    tension_curve: &[],
                    breathiness_curve: &[],
                    voicing_curve: &[],
                    flags: &segment.flags,
                    offset_ms: segment.offset_ms,
                    cutoff_ms: segment.cutoff_ms,
                    consonant_ms: segment.consonant_ms,
                    duration_ms: segment.duration_ms,
                    pitch_cents: &[],
                };
                let features = analyze_phrase_segment(&segment.sample, &request, sample_rate, hop)?;
                let round_frame = |ms: f64| (ms / frame_ms).round_ties_even() as isize;
                let p0 = round_frame(segment.position_ms).max(0);
                let skip_frames = round_frame(segment.skip_ms);
                let mut p1 = round_frame(segment.position_ms + segment.fade_in_ms);
                let mut p3 =
                    round_frame(segment.position_ms + segment.length_ms - segment.fade_out_ms);
                let p4 = round_frame(segment.position_ms + segment.length_ms).max(0);
                p1 = p1.max(p0 + 1);
                p3 = p3.min(p4 - 1);
                let first_frame = p0.max(p0 - skip_frames);
                let end_frame = p4.min(p0 - skip_frames + features.f0.len() as isize);
                if end_frame > first_frame {
                    Ok(Some((
                        features,
                        p0,
                        skip_frames,
                        p1,
                        p3,
                        p4,
                        first_frame,
                        end_frame,
                    )))
                } else {
                    Ok(None)
                }
            },
        )
        .collect::<Result<Vec<_>, String>>()?;
    for (features, p0, skip_frames, p1, p3, p4, first_frame, end_frame) in
        prepared.into_iter().flatten()
    {
        total_frames = total_frames.max(p4 as usize + 1);
        analyzed.push((
            features,
            p0,
            skip_frames,
            p1,
            p3,
            p4,
            first_frame,
            end_frame,
        ));
    }
    if analyzed.is_empty() || total_frames == 0 {
        return Ok(Vec::new());
    }

    let mut f0 = vec![0.; total_frames];
    let mut spectral = vec![WORLD_SAFE_MIN; total_frames * bins];
    let mut aperiodic = vec![1.; total_frames * bins];
    let mut dirty = vec![false; total_frames];
    for (features, p0, skip, p1, p3, p4, first, end) in analyzed {
        for phrase_frame in first..end {
            let weight = if phrase_frame < p1 {
                (phrase_frame - p0) as f64 / (p1 - p0) as f64
            } else if phrase_frame >= p3 {
                (p4 - phrase_frame) as f64 / (p4 - p3) as f64
            } else {
                1.
            };
            let segment_frame = (skip + phrase_frame - p0) as usize;
            let phrase_frame = phrase_frame as usize;
            if !dirty[phrase_frame] || weight > 0.5 {
                f0[phrase_frame] = features.f0[segment_frame];
            }
            for bin in 0..bins {
                let index = phrase_frame * bins + bin;
                spectral[index] += features.spectral[segment_frame * bins + bin] * weight;
                let wa = if dirty[phrase_frame] { 1. - weight } else { 0. };
                let wb = if dirty[phrase_frame] { weight } else { 1. };
                aperiodic[index] =
                    aperiodic[index] * wa + features.aperiodic[segment_frame * bins + bin] * wb;
            }
            dirty[phrase_frame] = true;
        }
    }
    if total_frames >= 2 {
        f0[total_frames - 1] = f0[total_frames - 2];
        let last = (total_frames - 1) * bins;
        let previous = (total_frames - 2) * bins;
        for bin in 0..bins {
            spectral[last + bin] = spectral[previous + bin];
            aperiodic[last + bin] = aperiodic[previous + bin];
        }
    }

    let fit_curve = |input: &[f64], default: f64| {
        let mut output = vec![default; total_frames];
        if let Some((&last, prefix)) = input.split_last() {
            let copy = prefix.len().min(total_frames);
            output[..copy].copy_from_slice(&prefix[..copy]);
            output[copy..].fill(last);
        }
        output
    };
    let f0_curve = fit_curve(curves.f0, 0.);
    let gender = fit_curve(curves.gender, 0.5);
    let tension = fit_curve(curves.tension, 0.5);
    let breathiness = fit_curve(curves.breathiness, 0.5);
    let voicing = fit_curve(curves.voicing, 1.);
    let f0_floor = 3. * sample_rate as f64 / (WORLD_FFT_SIZE as f64 - 3.);
    for (index, pitch) in f0.iter_mut().enumerate() {
        if *pitch > f0_floor && f0_curve[index] > 0. {
            *pitch = f0_curve[index];
        }
        if *pitch > f0_floor {
            let below = (*pitch * WORLD_FFT_SIZE as f64 / sample_rate as f64)
                .ceil()
                .min(bins as f64) as usize;
            for bin in 0..below {
                aperiodic[index * bins + bin] = 1e-3;
            }
        }
        shift_gender(
            &mut spectral[index * bins..(index + 1) * bins],
            ((gender[index] - 0.5) * 200.).round(),
        );
    }
    let output_len = 1 + (total_frames - 1) * hop;
    let mut output = vec![0.; output_len];
    synthesize_world(
        &f0,
        &spectral,
        &aperiodic,
        &tension,
        &breathiness,
        &voicing,
        hop,
        sample_rate,
        &mut output,
    );
    Ok(output.into_iter().map(|sample| sample as f32).collect())
}

struct SourceRegionAnalysis {
    analysis: Arc<SourceAnalysis>,
    source_start_frame: usize,
    source_end_frame: usize,
    trim_start: usize,
    trim_end: usize,
    frame_ms: f64,
    f0_floor: f64,
}

fn analyze_source_region(
    sample: &VoiceSample,
    source: &[f32],
    request: &ResampleRequest<'_>,
    hop: usize,
    sample_rate: usize,
) -> Result<SourceRegionAnalysis, String> {
    let frame_ms = hop as f64 * 1000. / sample_rate as f64;
    let f0_floor = 3. * sample_rate as f64 / (WORLD_FFT_SIZE as f64 - 3.);
    let frq = load_frq(sample);
    let frame_count = source.len() / hop + 1;
    let source_duration_ms = source.len() as f64 * 1000. / sample_rate as f64;
    let source_start_frame = (request.offset_ms / frame_ms).floor().max(0.) as usize;
    let source_end_ms = if request.cutoff_ms < 0. {
        -request.cutoff_ms + request.offset_ms
    } else {
        source_duration_ms - request.cutoff_ms
    };
    if source_end_ms > source_duration_ms + 0.1 {
        return Err("Oto cutoff exceeds audio duration".into());
    }
    let source_end_frame = ((source_end_ms / frame_ms).ceil().max(0.) as usize).min(frame_count);
    if source_end_frame <= source_start_frame {
        return Err("Oto cutoff is before offset".into());
    }
    let trim_start = source_start_frame.saturating_sub(2);
    let trim_end = source_end_frame.saturating_add(2).min(frame_count);
    let analysis = source_analysis_cached(
        sample,
        source,
        trim_start,
        trim_end,
        frq.as_ref(),
        hop,
        sample_rate,
        || {
            if let Some(frq) = &frq {
                frq_frames(frq, frame_count, hop, f0_floor)
            } else {
                estimate_f0(source, frame_count, hop, sample_rate)
            }
        },
    )?;
    Ok(SourceRegionAnalysis {
        analysis,
        source_start_frame,
        source_end_frame,
        trim_start,
        trim_end,
        frame_ms,
        f0_floor,
    })
}

struct RetimeSpeeds {
    consonant_speed: f64,
    source_consonant_ms: f64,
    destination_consonant_ms: f64,
    vowel_speed: f64,
}

fn retime_speeds(
    source_length_ms: f64,
    request: &ResampleRequest<'_>,
    destination_frames: usize,
    frame_ms: f64,
) -> RetimeSpeeds {
    let consonant_speed = 0.5_f64.powf(1. - request.velocity.clamp(0, 200) as f64 / 100.);
    let source_consonant_ms = request.consonant_ms.max(0.);
    let source_vowel_ms = source_length_ms - source_consonant_ms;
    let destination_consonant_ms = source_consonant_ms / consonant_speed;
    let destination_vowel_ms = destination_frames as f64 * frame_ms - destination_consonant_ms;
    let vowel_speed = if destination_vowel_ms > 0. {
        (source_vowel_ms / destination_vowel_ms).clamp(0.01, 1.)
    } else {
        1.
    };
    RetimeSpeeds {
        consonant_speed,
        source_consonant_ms,
        destination_consonant_ms,
        vowel_speed,
    }
}

fn retimed_source_ms(destination_ms: f64, speeds: &RetimeSpeeds) -> f64 {
    if destination_ms < speeds.destination_consonant_ms {
        destination_ms * speeds.consonant_speed
    } else {
        speeds.source_consonant_ms
            + (destination_ms - speeds.destination_consonant_ms) * speeds.vowel_speed
    }
}

fn analyze_phrase_segment(
    sample: &VoiceSample,
    request: &ResampleRequest<'_>,
    sample_rate: usize,
    hop: usize,
) -> Result<PhraseSegmentFeatures, String> {
    let converted;
    let source: &[f32] = if sample.sample_rate == SAMPLE_RATE as u32 {
        sample.samples.as_slice()
    } else {
        converted = to_worldline_rate(&sample.samples, sample.sample_rate);
        converted.as_slice()
    };
    if source.is_empty() {
        return Err("Voice sample is empty after sample-rate conversion".into());
    }
    let region = analyze_source_region(sample, source, request, hop, sample_rate)?;
    let analysis = region.analysis;
    let start_frame = region.source_start_frame - region.trim_start;
    let end_frame = region.source_end_frame - region.trim_start;
    let destination_frames = (request.duration_ms.max(0.) / region.frame_ms).ceil() as usize;
    if destination_frames == 0 || end_frame <= start_frame {
        return Ok(PhraseSegmentFeatures {
            f0: Vec::new(),
            spectral: Vec::new(),
            aperiodic: Vec::new(),
        });
    }
    let offset_fraction_ms =
        (request.offset_ms - region.source_start_frame as f64 * region.frame_ms).max(0.);
    let source_length_ms = (end_frame - start_frame) as f64 * region.frame_ms - offset_fraction_ms;
    let speeds = retime_speeds(
        source_length_ms,
        request,
        destination_frames,
        region.frame_ms,
    );
    let mut positions = Vec::with_capacity(destination_frames);
    for frame in 0..destination_frames {
        let destination_ms = frame as f64 * region.frame_ms;
        let source_ms = retimed_source_ms(destination_ms, &speeds);
        positions.push(
            ((source_ms + offset_fraction_ms) / region.frame_ms + start_frame as f64)
                .clamp(0., analysis.f0.len().saturating_sub(1) as f64),
        );
    }
    let bins = WORLD_FFT_SIZE / 2 + 1;
    let voiced_ratio = analysis
        .f0
        .iter()
        .filter(|pitch| **pitch > region.f0_floor)
        .count() as f64
        / analysis.f0.len().max(1) as f64;
    let weight = 1. / (1. + (5. - 10. * voiced_ratio).exp());
    let analysis_start = region.trim_start.saturating_mul(hop);
    let analysis_end = region.trim_end.saturating_mul(hop).min(source.len());
    let segment_max = if analysis_end > analysis_start {
        source[analysis_start..analysis_end]
            .iter()
            .map(|value| value.abs() as f64)
            .fold(0., f64::max)
    } else {
        0.
    };
    let wav_max = source
        .iter()
        .map(|value| value.abs() as f64)
        .fold(0., f64::max);
    let peak: f64 = segment_max * weight + wav_max * (1. - weight);
    let auto_gain = if peak < 1e-3 {
        1.
    } else {
        (0.5 / peak).powf(flag_value(request.flags, "P", 86) as f64 * 0.01)
    };
    let gain = if request.direct {
        0.
    } else {
        request.volume.max(0.) / 100.
    } * auto_gain;
    let mut output = PhraseSegmentFeatures {
        f0: Vec::with_capacity(destination_frames),
        spectral: Vec::with_capacity(destination_frames * bins),
        aperiodic: Vec::with_capacity(destination_frames * bins),
    };
    for position in positions {
        let low = position.floor() as usize;
        let high = (low + 1).min(analysis.f0.len() - 1);
        let fraction = position - low as f64;
        output
            .f0
            .push(analysis.f0[low] + (analysis.f0[high] - analysis.f0[low]) * fraction);
        for bin in 0..bins {
            let left = low * bins + bin;
            let right = high * bins + bin;
            output.spectral.push(
                (analysis.spectral[left]
                    + (analysis.spectral[right] - analysis.spectral[left]) * fraction)
                    * gain
                    * gain,
            );
            output.aperiodic.push(
                analysis.aperiodic[left]
                    + (analysis.aperiodic[right] - analysis.aperiodic[left]) * fraction,
            );
        }
    }
    Ok(output)
}

fn source_analysis_cached(
    sample: &VoiceSample,
    source: &[f32],
    trim_start: usize,
    trim_end: usize,
    frq: Option<&(Vec<u8>, i32, Vec<f64>)>,
    hop: usize,
    sample_rate: usize,
    compute_f0: impl FnOnce() -> Vec<f64>,
) -> Result<Arc<SourceAnalysis>, String> {
    let metadata = std::fs::metadata(&sample.source_path).ok();
    let content_hash = if metadata.is_none() || sample.source_path.as_os_str().is_empty() {
        let mut hasher = WorldHasher::new("utau-analysis-content-v1");
        hasher.put(&(source.len() as u64));
        for value in source {
            hasher.put(&value.to_bits());
        }
        Some(hasher.finish())
    } else {
        None
    };
    let frq_hash = frq.map(|(bytes, _, _)| {
        let mut hasher = WorldHasher::new("utau-analysis-frq-v1");
        hasher.put(&(bytes.len() as u64));
        hasher.put(bytes);
        hasher.finish()
    });
    let source_key = AnalysisCacheKey {
        source_path: sample.source_path.clone(),
        file_len: metadata.as_ref().map_or(0, |meta| meta.len()),
        file_modified_nanos: metadata
            .as_ref()
            .and_then(|meta| meta.modified().ok())
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |time| time.as_nanos()),
        content_hash,
        source_len: source.len(),
        input_sample_rate: sample.sample_rate,
        sample_rate,
        hop,
        trim_start,
        trim_end,
        frq_hash,
    };
    if let Some(analysis) = analysis_cache()
        .lock()
        .map_err(|_| "Worldline analysis cache is unavailable".to_owned())?
        .get(&source_key)
    {
        return Ok(analysis);
    }
    let full_f0 = compute_f0();
    if full_f0.len() < trim_end {
        return Err("Worldline returned fewer pitch frames than the oto region requires".into());
    }
    let f0 = full_f0[trim_start..trim_end].to_vec();
    let analysis_source_start = trim_start.saturating_mul(hop);
    let analysis_source_end = trim_end.saturating_mul(hop).min(source.len());
    let analysis_length = trim_end.saturating_sub(trim_start) * hop;
    let mut analysis_source = vec![0.; analysis_length];
    if analysis_source_end > analysis_source_start {
        let copy_length = (analysis_source_end - analysis_source_start).min(analysis_length);
        analysis_source[..copy_length]
            .copy_from_slice(&source[analysis_source_start..analysis_source_start + copy_length]);
    }
    let analysis = Arc::new(analyze_world(&analysis_source, &f0));
    let bytes = analysis.f0.len() * std::mem::size_of::<f64>()
        + analysis.spectral.len() * std::mem::size_of::<f64>()
        + analysis.aperiodic.len() * std::mem::size_of::<f64>();
    if bytes <= 32 * 1024 * 1024 {
        let mut cache = analysis_cache()
            .lock()
            .map_err(|_| "Worldline analysis cache is unavailable".to_owned())?;
        cache.insert(source_key, analysis.clone(), bytes);
    }
    Ok(analysis)
}

fn resample_worldline(
    sample: &VoiceSample,
    request: &ResampleRequest<'_>,
) -> Result<Vec<f32>, String> {
    if sample.samples.is_empty() {
        return Err("Cannot resample an empty voice sample".into());
    }
    let converted;
    let source: &[f32] = if sample.sample_rate == SAMPLE_RATE as u32 {
        sample.samples.as_slice()
    } else {
        converted = to_worldline_rate(&sample.samples, sample.sample_rate);
        converted.as_slice()
    };
    if source.is_empty() {
        return Err("Voice sample is empty after sample-rate conversion".into());
    }
    let region = analyze_source_region(
        sample,
        source,
        request,
        HOP_SIZE as usize,
        SAMPLE_RATE as usize,
    )?;
    let source_analysis = region.analysis;
    let analysis_f0 = &source_analysis.f0;
    let start_frame = region.source_start_frame - region.trim_start;
    let end_frame = region.source_end_frame - region.trim_start;
    if end_frame <= start_frame {
        return Err("Oto sample contains no analyzable frames".into());
    }
    let required_ms = request.duration_ms.max(0.);
    let destination_frames = (required_ms / region.frame_ms).ceil() as usize;
    if destination_frames == 0 {
        return Ok(Vec::new());
    }
    let offset_fraction_ms =
        (request.offset_ms - region.source_start_frame as f64 * region.frame_ms).max(0.);
    let source_length_ms = (end_frame - start_frame) as f64 * region.frame_ms - offset_fraction_ms;
    let speeds = retime_speeds(
        source_length_ms,
        request,
        destination_frames,
        region.frame_ms,
    );
    let total_frames = destination_frames + RESAMPLER_PADDING * 2;
    let mut f0 = vec![0.; total_frames];
    let mut source_positions = vec![0.; total_frames];
    for output_frame in 0..total_frames {
        let destination_frame = output_frame
            .saturating_sub(RESAMPLER_PADDING)
            .min(destination_frames - 1);
        let destination_ms = destination_frame as f64 * region.frame_ms;
        let source_ms = retimed_source_ms(destination_ms, &speeds);
        let source_position = ((source_ms + offset_fraction_ms) / region.frame_ms
            + start_frame as f64)
            .clamp(0., analysis_f0.len().saturating_sub(1) as f64);
        source_positions[output_frame] = source_position;
        f0[output_frame] = interpolate(analysis_f0, source_position);
    }

    let step_ms = 60_000. / request.tempo.max(1.) / 480. * 5.;
    let start_ms = RESAMPLER_PADDING as f64 * region.frame_ms + offset_fraction_ms;
    for (index, value) in f0.iter_mut().enumerate() {
        if *value <= region.f0_floor {
            continue;
        }
        let pitch_position = ((index as f64 * region.frame_ms - start_ms) / step_ms)
            .clamp(0., request.pitch_cents.len().saturating_sub(1) as f64);
        let pitch_cents = if request.pitch_cents.is_empty() {
            0.
        } else {
            interpolate_f32(request.pitch_cents, pitch_position)
        };
        *value = 440. * 2_f64.powf((request.tone + pitch_cents / 100. - 69.) / 12.);
    }

    let curve_at = |curve: &[f32], position: f64, default: f64| {
        if curve.is_empty() {
            default
        } else {
            interpolate_f32(
                curve,
                position.clamp(0., curve.len().saturating_sub(1) as f64),
            )
        }
    };
    let mut voicing = Vec::with_capacity(total_frames);
    let mut gender = Vec::with_capacity(total_frames);
    let mut tension = Vec::with_capacity(total_frames);
    let mut breathiness = Vec::with_capacity(total_frames);
    let flag_gender = flag_value(request.flags, "g", 0);
    let flag_tension = flag_value(request.flags, "Mt", 0);
    let flag_breathiness = flag_value(request.flags, "Mb", 0);
    let flag_voicing = flag_value(request.flags, "Mv", 100);
    for index in 0..total_frames {
        let curve_position = ((index as f64 * region.frame_ms - start_ms) / step_ms).max(0.);
        gender.push(
            0.5 + 0.005
                * (flag_gender as f64 + curve_at(request.gender_curve, curve_position, 0.))
                    .clamp(-100., 100.),
        );
        tension.push(
            0.5 + 0.005
                * (flag_tension as f64 + curve_at(request.tension_curve, curve_position, 0.))
                    .clamp(-100., 100.),
        );
        let breathiness_value = 0.5
            + 0.005
                * (flag_breathiness as f64
                    + curve_at(request.breathiness_curve, curve_position, 0.))
                .clamp(-100., 100.);
        breathiness.push(if breathiness_value > 0.5 {
            breathiness_value * 4. - 1.
        } else {
            breathiness_value * 2.
        });
        voicing.push(
            0.01 * (flag_voicing as f64 + curve_at(request.voicing_curve, curve_position, 100.)
                - 100.)
                .clamp(0., 100.),
        );
    }
    let synthesis_sample_count = 1 + (total_frames - 1) * HOP_SIZE as usize;
    let mut rendered = vec![0.; synthesis_sample_count];
    let mut spectral_frames = interpolate_features(
        &source_analysis.spectral,
        analysis_f0.len(),
        &source_positions,
        WORLD_FFT_SIZE / 2 + 1,
    );
    let mut aperiodic_frames = interpolate_features(
        &source_analysis.aperiodic,
        analysis_f0.len(),
        &source_positions,
        WORLD_FFT_SIZE / 2 + 1,
    );
    let bins = WORLD_FFT_SIZE / 2 + 1;
    for frame in 0..total_frames {
        if f0[frame] > region.f0_floor {
            let below = ((f0[frame] * WORLD_FFT_SIZE as f64 / SAMPLE_RATE as f64).ceil() as usize)
                .min(bins);
            for bin in 0..below {
                aperiodic_frames[frame * bins + bin] = 1e-3;
            }
        }
    }
    for frame in 0..total_frames {
        shift_gender(
            &mut spectral_frames[frame * bins..(frame + 1) * bins],
            ((gender[frame] - 0.5) * 200.).round(),
        );
    }
    synthesize_world(
        &f0,
        &spectral_frames,
        &aperiodic_frames,
        &tension,
        &breathiness,
        &voicing,
        HOP_SIZE as usize,
        SAMPLE_RATE as usize,
        &mut rendered,
    );
    let first_sample = ((start_ms * SAMPLE_RATE as f64 / 1000.) as usize).min(rendered.len());
    let sample_count =
        ((required_ms * SAMPLE_RATE as f64 / 1000.) as usize).min(rendered.len() - first_sample);
    let mut output = rendered[first_sample..first_sample + sample_count]
        .iter()
        .map(|sample| *sample as f32)
        .collect::<Vec<_>>();
    let voiced_ratio = f0.iter().filter(|value| **value > 40.).count() as f64 / f0.len() as f64;
    let output_max = output
        .iter()
        .map(|sample| sample.abs() as f64)
        .fold(0., f64::max);
    let wav_max = source
        .iter()
        .map(|sample| sample.abs() as f64)
        .fold(0., f64::max);
    let voiced_weight = 1. / (1. + (5. - 10. * voiced_ratio).exp());
    let peak = output_max * voiced_weight + wav_max * (1. - voiced_weight);
    let auto_gain = if peak == 0. {
        1.
    } else {
        (0.5 / peak).powf(flag_value(request.flags, "P", 86) as f64 * 0.01)
    };
    let gain = auto_gain
        * if request.direct {
            0.
        } else {
            request.volume.max(0.) / 100.
        };
    for value in &mut output {
        *value *= gain as f32;
    }
    Ok(output)
}

fn frq_frames(
    frq: &(Vec<u8>, i32, Vec<f64>),
    frame_count: usize,
    hop: usize,
    f0_floor: f64,
) -> Vec<f64> {
    let (_, frq_hop, frq_f0) = frq;
    let mut result = vec![0.; frame_count];
    if frq_f0.is_empty() {
        return result;
    }
    let ratio = hop as f64 / *frq_hop as f64;
    for (index, value) in result.iter_mut().enumerate() {
        let start = (index as f64 * ratio).floor() as usize;
        let end = (((index + 1) as f64 * ratio).ceil() as usize).min(frq_f0.len() - 1);
        let start = start.min(frq_f0.len() - 1);
        let (sum, count) = frq_f0[start..=end]
            .iter()
            .filter(|pitch| **pitch > f0_floor)
            .fold((0., 0usize), |(sum, count), pitch| (sum + pitch, count + 1));
        *value = if count == 0 { 0. } else { sum / count as f64 };
    }
    result
}

fn estimate_f0_window() -> &'static [f64] {
    static WINDOW: OnceLock<Vec<f64>> = OnceLock::new();
    WINDOW.get_or_init(|| {
        (0..2_048)
            .map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / 2_047.).cos())
            .collect()
    })
}

fn estimate_f0(samples: &[f32], frames: usize, hop: usize, sample_rate: usize) -> Vec<f64> {
    const WINDOW: usize = 2_048;
    const FFT_SIZE: usize = 4_096;
    let min_lag = sample_rate / 800;
    let max_lag = (sample_rate / 40).min(WINDOW / 2);
    let window = estimate_f0_window();
    let mut result = vec![0.; frames];
    let mut spectrum = vec![(0., 0.); FFT_SIZE];
    for (frame, pitch) in result.iter_mut().enumerate() {
        let center = frame * hop;
        let start = center.saturating_sub(WINDOW / 2);
        spectrum.fill((0., 0.));
        for (i, value) in spectrum.iter_mut().take(WINDOW).enumerate() {
            if let Some(sample) = samples.get(start + i) {
                value.0 = *sample as f64 * window[i];
            }
        }
        fft(&mut spectrum, false);
        for value in &mut spectrum {
            *value = (value.0 * value.0 + value.1 * value.1, 0.);
        }
        fft(&mut spectrum, true);
        let energy = spectrum[0].0 / FFT_SIZE as f64;
        if energy < 1e-8 {
            continue;
        }
        let mut best_lag = min_lag.max(1);
        let mut best_correlation = 0.;
        for lag in min_lag.max(1)..=max_lag {
            let correlation = spectrum[lag].0 / spectrum[0].0.max(1e-12);
            if correlation > best_correlation {
                best_correlation = correlation;
                best_lag = lag;
            }
        }
        if best_lag > min_lag && best_correlation > 0.15 {
            let left = spectrum[best_lag - 1].0 / spectrum[0].0.max(1e-12);
            let center = best_correlation;
            let right = spectrum[best_lag + 1].0 / spectrum[0].0.max(1e-12);
            let curvature = left - 2. * center + right;
            let correction = if curvature.abs() > 1e-12 {
                (0.5 * (left - right) / curvature).clamp(-0.5, 0.5)
            } else {
                0.
            };
            *pitch = sample_rate as f64 / (best_lag as f64 + correction);
        }
    }
    result
}

fn world_round(value: f64) -> usize {
    (value + 0.5).floor().max(0.) as usize
}

fn world_rng(state: &mut [u32; 4]) -> f64 {
    let t = state[0] ^ (state[0] << 11);
    state[0] = state[1];
    state[1] = state[2];
    state[2] = state[3];
    state[3] = (state[3] ^ (state[3] >> 19)) ^ (t ^ (t >> 8));
    let mut value = state[3] >> 4;
    for _ in 0..11 {
        let t = state[0] ^ (state[0] << 11);
        state[0] = state[1];
        state[1] = state[2];
        state[2] = state[3];
        state[3] = (state[3] ^ (state[3] >> 19)) ^ (t ^ (t >> 8));
        value = value.wrapping_add(state[3] >> 4);
    }
    value as f64 / 268_435_456. - 6.
}

fn world_random_state() -> [u32; 4] {
    [123_456_789, 362_436_069, 521_288_629, 88_675_123]
}

fn interpolate_uniform(values: &[f64], origin: f64, step: f64, position: f64) -> f64 {
    if values.is_empty() {
        return 0.;
    }
    if values.len() == 1 {
        return values[0];
    }
    let coordinate = ((position - origin) / step).clamp(0., values.len() as f64 - 1.);
    let low = coordinate.floor() as usize;
    let high = (low + 1).min(values.len() - 1);
    values[low] + (values[high] - values[low]) * (coordinate - low as f64)
}

fn real_spectrum_into(values: &[f64], fft_size: usize, spectrum: &mut [(f64, f64)]) {
    spectrum[..fft_size].fill((0., 0.));
    for (index, value) in values.iter().take(fft_size).enumerate() {
        spectrum[index].0 = *value;
    }
    fft(&mut spectrum[..fft_size], false);
}

fn dc_correction_scratch(power: &mut [f64], f0: f64, sample_rate: f64, copy: &mut Vec<f64>) {
    let upper =
        (2. + f0 * power.len().saturating_sub(1) as f64 * 2. / sample_rate).floor() as usize;
    let upper = upper.clamp(2, power.len().saturating_sub(1));
    copy.clear();
    copy.extend_from_slice(power);
    let bin_hz = sample_rate / ((power.len() - 1) * 2) as f64;
    for index in 0..upper - 1 {
        let frequency = index as f64 * bin_hz;
        let replica =
            interpolate_uniform(&copy[..(upper + 1).min(copy.len())], f0, -bin_hz, frequency);
        power[index] = copy[index] + replica;
    }
}

fn linear_smoothing_scratch(
    power: &mut [f64],
    width: f64,
    sample_rate: f64,
    mirrored: &mut Vec<f64>,
    cumulative: &mut Vec<f64>,
    result: &mut Vec<f64>,
) {
    if width <= 0. || power.len() < 2 {
        return;
    }
    let fft_size = (power.len() - 1) * 2;
    let bin_hz = sample_rate / fft_size as f64;
    let boundary = (width / bin_hz).floor() as usize + 1;
    let mirrored_len = fft_size / 2 + boundary * 2 + 1;
    mirrored.clear();
    mirrored.resize(mirrored_len, 0.);
    for index in 0..boundary {
        mirrored[index] = power[boundary - index];
    }
    for index in boundary..fft_size / 2 + boundary {
        mirrored[index] = power[index - boundary];
    }
    for index in fft_size / 2 + boundary..=fft_size / 2 + boundary * 2 {
        mirrored[index] = power[fft_size / 2 - (index - (fft_size / 2 + boundary))];
    }
    cumulative.clear();
    cumulative.resize(mirrored_len, 0.);
    cumulative[0] = mirrored[0] * bin_hz;
    for index in 1..mirrored_len {
        cumulative[index] = cumulative[index - 1] + mirrored[index] * bin_hz;
    }
    let origin = -(boundary as f64 - 0.5) * bin_hz;
    result.clear();
    result.resize(power.len(), 0.);
    for index in 0..power.len() {
        let frequency = index as f64 * bin_hz;
        let low = interpolate_uniform(cumulative, origin, bin_hz, frequency - width / 2.);
        let high = interpolate_uniform(cumulative, origin, bin_hz, frequency + width / 2.);
        result[index] = (high - low) / width;
    }
    power.copy_from_slice(result);
}

struct FrameScratch {
    window: Vec<f64>,
    waveform: Vec<f64>,
    f_aux: Vec<f64>,
    spectrum1: Vec<(f64, f64)>,
    spectrum2: Vec<(f64, f64)>,
    power: Vec<f64>,
    centroid: Vec<f64>,
    group_delay: Vec<f64>,
    smoothed: Vec<f64>,
    sorted: Vec<f64>,
    smooth_mirrored: Vec<f64>,
    smooth_cumulative: Vec<f64>,
    smooth_result: Vec<f64>,
    dc_copy: Vec<f64>,
    radix_keys: Vec<u64>,
    radix_temp: Vec<u64>,
    coarse: [f64; 8],
    coarse_axis: [f64; 8],
}

impl FrameScratch {
    fn new() -> Self {
        Self {
            window: vec![0.; 4096],
            waveform: vec![0.; 4096],
            f_aux: vec![0.; 4096],
            spectrum1: vec![(0., 0.); 4096],
            spectrum2: vec![(0., 0.); 4096],
            power: vec![0.; 2049],
            centroid: vec![0.; 2049],
            group_delay: vec![0.; 2049],
            smoothed: vec![0.; 2049],
            sorted: vec![0.; 2049],
            smooth_mirrored: Vec::with_capacity(4096),
            smooth_cumulative: Vec::with_capacity(4096),
            smooth_result: Vec::with_capacity(4096),
            dc_copy: Vec::with_capacity(2049),
            radix_keys: Vec::with_capacity(2049),
            radix_temp: Vec::with_capacity(2049),
            coarse: [0.; 8],
            coarse_axis: [0.; 8],
        }
    }
}

thread_local! {
    static FRAME_SCRATCH: RefCell<FrameScratch> = RefCell::new(FrameScratch::new());
}

fn cheaptrick_frame_into(
    source: &[f32],
    frame_position: f64,
    f0: f64,
    rng: &mut [u32; 4],
    scratch: &mut FrameScratch,
    out: &mut [f64],
) {
    let sample_rate = SAMPLE_RATE as f64;
    let analysis_f0 = if f0 <= 3. * sample_rate / (WORLD_FFT_SIZE as f64 - 3.) {
        500.
    } else {
        f0
    };
    let half_window = world_round(1.5 * sample_rate / analysis_f0);
    let length = half_window * 2 + 1;
    let origin = (frame_position * sample_rate + 0.001).round() as isize;
    scratch.waveform[..WORLD_FFT_SIZE].fill(0.);
    let window = &mut scratch.window[..length];
    let mut window_energy = 0.;
    for index in 0..length {
        let relative = index as isize - half_window as isize;
        let coefficient = 0.5
            * (std::f64::consts::PI * relative as f64 / 1.5 / sample_rate * analysis_f0).cos()
            + 0.5;
        window[index] = coefficient;
        window_energy += coefficient * coefficient;
    }
    let scale = window_energy.sqrt().max(WORLD_SAFE_MIN);
    let mut weighted_sum = 0.;
    let mut window_sum = 0.;
    for index in 0..length {
        let source_index = (origin + index as isize - half_window as isize)
            .clamp(0, source.len().saturating_sub(1) as isize) as usize;
        let value = source[source_index] as f64 * window[index] / scale;
        scratch.waveform[index] = value;
        weighted_sum += value;
        window_sum += window[index] / scale;
    }
    let mean = weighted_sum / window_sum.max(WORLD_SAFE_MIN);
    for index in 0..length {
        scratch.waveform[index] -= window[index] / scale * mean;
    }
    let bins = WORLD_FFT_SIZE / 2 + 1;
    real_spectrum_into(
        &scratch.waveform[..WORLD_FFT_SIZE],
        WORLD_FFT_SIZE,
        &mut scratch.spectrum1[..WORLD_FFT_SIZE],
    );
    for bin in 0..bins {
        let (real, imag) = scratch.spectrum1[bin];
        scratch.power[bin] = real * real + imag * imag;
    }
    dc_correction_scratch(
        &mut scratch.power[..bins],
        analysis_f0,
        sample_rate,
        &mut scratch.dc_copy,
    );
    linear_smoothing_scratch(
        &mut scratch.power[..bins],
        analysis_f0 * 2. / 3.,
        sample_rate,
        &mut scratch.smooth_mirrored,
        &mut scratch.smooth_cumulative,
        &mut scratch.smooth_result,
    );
    for value in &mut scratch.power[..bins] {
        *value += world_rng(rng).abs() * f64::EPSILON;
    }

    scratch.f_aux[..WORLD_FFT_SIZE].fill(0.);
    for index in 0..=WORLD_FFT_SIZE / 2 {
        scratch.f_aux[index] = scratch.power[index].max(WORLD_SAFE_MIN).ln();
    }
    for index in 1..WORLD_FFT_SIZE / 2 {
        scratch.f_aux[WORLD_FFT_SIZE - index] = scratch.f_aux[index];
    }
    real_spectrum_into(
        &scratch.f_aux[..WORLD_FFT_SIZE],
        WORLD_FFT_SIZE,
        &mut scratch.spectrum2[..WORLD_FFT_SIZE],
    );
    for index in 0..=WORLD_FFT_SIZE / 2 {
        let quefrency = index as f64 / sample_rate;
        let smoothing = if quefrency == 0. {
            1.
        } else {
            (std::f64::consts::PI * analysis_f0 * quefrency).sin()
                / (std::f64::consts::PI * analysis_f0 * quefrency)
        };
        let compensation = if quefrency == 0. {
            1.
        } else {
            (1. + 0.3) - 0.3 * (2. * std::f64::consts::PI * quefrency * analysis_f0).cos()
        };
        scratch.spectrum1[index] = (scratch.spectrum2[index].0 * smoothing * compensation, 0.);
    }
    let fft_size = WORLD_FFT_SIZE;
    let full = &mut scratch.spectrum2[..fft_size];
    full.fill((0., 0.));
    full[..fft_size / 2 + 1].copy_from_slice(&scratch.spectrum1[..fft_size / 2 + 1]);
    for index in 1..fft_size / 2 {
        full[fft_size - index] = (scratch.spectrum1[index].0, -scratch.spectrum1[index].1);
    }
    fft(full, true);
    for bin in 0..bins {
        out[bin] = full[bin].0.exp();
    }
}

fn d4c_windowed_into(
    source: &[f32],
    frame_position: f64,
    f0: f64,
    fft_size: usize,
    ratio: f64,
    blackman: bool,
    rng: &mut [u32; 4],
    waveform: &mut [f64],
    window: &mut [f64],
) {
    let sample_rate = SAMPLE_RATE as f64;
    let half_window = world_round(ratio * sample_rate / f0 / 2.);
    let length = half_window * 2 + 1;
    let origin = (frame_position * sample_rate + 0.001).round() as isize;
    waveform[..fft_size].fill(0.);
    let window = &mut window[..length];
    for index in 0..length {
        let relative = index as isize - half_window as isize;
        let position = 2. * relative as f64 / ratio / sample_rate;
        window[index] = if blackman {
            0.42 + 0.5 * (std::f64::consts::PI * position * f0).cos()
                + 0.08 * (2. * std::f64::consts::PI * position * f0).cos()
        } else {
            0.5 * (std::f64::consts::PI * position * f0).cos() + 0.5
        };
        let source_index =
            (origin + relative).clamp(0, source.len().saturating_sub(1) as isize) as usize;
        waveform[index] =
            source[source_index] as f64 * window[index] + world_rng(rng) * WORLD_SAFE_MIN;
    }
    let window_weight = window.iter().take(length).sum::<f64>().max(WORLD_SAFE_MIN);
    let waveform_weight = waveform.iter().take(length).sum::<f64>() / window_weight;
    for index in 0..length {
        waveform[index] -= window[index] * waveform_weight;
    }
}

fn d4c_love_train_scratch(
    source: &[f32],
    frame_position: f64,
    f0: f64,
    rng: &mut [u32; 4],
    scratch: &mut FrameScratch,
) -> f64 {
    let fft_size = 4096usize;
    let current_f0 = f0.max(40.);
    d4c_windowed_into(
        source,
        frame_position,
        current_f0,
        fft_size,
        3.,
        true,
        rng,
        &mut scratch.waveform[..fft_size],
        &mut scratch.window[..fft_size],
    );
    real_spectrum_into(
        &scratch.waveform[..fft_size],
        fft_size,
        &mut scratch.spectrum1[..fft_size],
    );
    let boundary0 = (100. * fft_size as f64 / SAMPLE_RATE as f64).ceil() as usize;
    let boundary1 = (4000. * fft_size as f64 / SAMPLE_RATE as f64).ceil() as usize;
    let boundary2 = (7900. * fft_size as f64 / SAMPLE_RATE as f64).ceil() as usize;
    let cumulative = &mut scratch.sorted[..fft_size / 2 + 1];
    cumulative.fill(0.);
    for index in boundary0 + 1..=fft_size / 2 {
        cumulative[index] = scratch.spectrum1[index].0 * scratch.spectrum1[index].0
            + scratch.spectrum1[index].1 * scratch.spectrum1[index].1;
    }
    for index in boundary0..=boundary2 {
        cumulative[index] += cumulative[index - 1];
    }
    if cumulative[boundary2] <= WORLD_SAFE_MIN {
        0.
    } else {
        cumulative[boundary1] / cumulative[boundary2]
    }
}

fn radix_sort_nonnegative(values: &mut [f64], keys: &mut Vec<u64>, temp: &mut Vec<u64>) {
    debug_assert!(
        values
            .iter()
            .all(|value| value.is_finite() && *value >= 0.0),
        "radix_sort_nonnegative expects finite non-negative values"
    );
    let len = values.len();
    keys.clear();
    keys.extend(values.iter().map(|value| value.to_bits()));
    temp.clear();
    temp.resize(len, 0);
    let mut counts = [0u32; 256];
    let mut from_keys = true;
    for shift in (0..64).step_by(8) {
        counts.fill(0);
        if from_keys {
            for &key in keys.iter() {
                counts[((key >> shift) & 255) as usize] += 1;
            }
            let mut total = 0u32;
            for count in &mut counts {
                let next = *count;
                *count = total;
                total += next;
            }
            for &key in keys.iter() {
                let bucket = ((key >> shift) & 255) as usize;
                temp[counts[bucket] as usize] = key;
                counts[bucket] += 1;
            }
        } else {
            for &key in temp.iter() {
                counts[((key >> shift) & 255) as usize] += 1;
            }
            let mut total = 0u32;
            for count in &mut counts {
                let next = *count;
                *count = total;
                total += next;
            }
            for &key in temp.iter() {
                let bucket = ((key >> shift) & 255) as usize;
                keys[counts[bucket] as usize] = key;
                counts[bucket] += 1;
            }
        }
        from_keys = !from_keys;
    }
    debug_assert!(from_keys);
    for (value, key) in values.iter_mut().zip(keys.iter()) {
        *value = f64::from_bits(*key);
    }
}

fn nuttall_window(length: usize) -> Vec<f64> {
    (0..length)
        .map(|index| {
            let position = index as f64 / (length as f64 - 1.).max(1.);
            0.355768 - 0.487396 * (2. * std::f64::consts::PI * position).cos()
                + 0.144232 * (4. * std::f64::consts::PI * position).cos()
                - 0.012604 * (6. * std::f64::consts::PI * position).cos()
        })
        .collect()
}

fn nuttall_window_cached(length: usize) -> &'static [f64] {
    static WINDOW: OnceLock<Vec<f64>> = OnceLock::new();
    WINDOW.get_or_init(|| nuttall_window(length))
}

fn d4c_frame_into(
    source: &[f32],
    frame_position: f64,
    f0: f64,
    love_train: f64,
    rng: &mut [u32; 4],
    scratch: &mut FrameScratch,
    out: &mut [f64],
) {
    let bins = WORLD_FFT_SIZE / 2 + 1;
    if f0 <= 0. {
        out[..bins].fill(1. - WORLD_SAFE_MIN);
        return;
    }
    if love_train <= 0. {
        out[..bins].fill(1. - WORLD_SAFE_MIN);
        return;
    }
    let current_f0 = f0.max(47.);
    let d4c_fft = 4096usize;
    let centroid = &mut scratch.centroid[..d4c_fft / 2 + 1];
    centroid.fill(0.);
    for offset in [-0.25 / current_f0, 0.25 / current_f0] {
        d4c_windowed_into(
            source,
            frame_position + offset,
            current_f0,
            d4c_fft,
            4.,
            true,
            rng,
            &mut scratch.waveform[..d4c_fft],
            &mut scratch.window[..d4c_fft],
        );
        let sample_count = world_round(2. * SAMPLE_RATE as f64 / current_f0) * 2 + 1;
        let power = scratch.waveform[..d4c_fft]
            .iter()
            .take(sample_count)
            .map(|value| value * value)
            .sum::<f64>()
            .sqrt()
            .max(WORLD_SAFE_MIN);
        for value in &mut scratch.waveform[..d4c_fft] {
            *value /= power;
        }
        real_spectrum_into(
            &scratch.waveform[..d4c_fft],
            d4c_fft,
            &mut scratch.spectrum1[..d4c_fft],
        );
        for (index, value) in scratch.waveform[..d4c_fft].iter_mut().enumerate() {
            *value *= index as f64 + 1.;
        }
        real_spectrum_into(
            &scratch.waveform[..d4c_fft],
            d4c_fft,
            &mut scratch.spectrum2[..d4c_fft],
        );
        for bin in 0..=d4c_fft / 2 {
            centroid[bin] += scratch.spectrum2[bin].0 * scratch.spectrum1[bin].0
                + scratch.spectrum2[bin].1 * scratch.spectrum1[bin].1;
        }
    }
    let power = &mut scratch.power[..d4c_fft / 2 + 1];
    {
        d4c_windowed_into(
            source,
            frame_position,
            current_f0,
            d4c_fft,
            4.,
            false,
            rng,
            &mut scratch.waveform[..d4c_fft],
            &mut scratch.window[..d4c_fft],
        );
        real_spectrum_into(
            &scratch.waveform[..d4c_fft],
            d4c_fft,
            &mut scratch.spectrum1[..d4c_fft],
        );
        for bin in 0..=d4c_fft / 2 {
            let (real, imag) = scratch.spectrum1[bin];
            power[bin] = real * real + imag * imag;
        }
    }
    dc_correction_scratch(power, current_f0, SAMPLE_RATE as f64, &mut scratch.dc_copy);
    linear_smoothing_scratch(
        power,
        current_f0,
        SAMPLE_RATE as f64,
        &mut scratch.smooth_mirrored,
        &mut scratch.smooth_cumulative,
        &mut scratch.smooth_result,
    );
    let group_delay = &mut scratch.group_delay[..d4c_fft / 2 + 1];
    for bin in 0..=d4c_fft / 2 {
        group_delay[bin] = centroid[bin] / power[bin].max(WORLD_SAFE_MIN);
    }
    linear_smoothing_scratch(
        group_delay,
        current_f0 / 2.,
        SAMPLE_RATE as f64,
        &mut scratch.smooth_mirrored,
        &mut scratch.smooth_cumulative,
        &mut scratch.smooth_result,
    );
    scratch.smoothed[..d4c_fft / 2 + 1].copy_from_slice(group_delay);
    linear_smoothing_scratch(
        &mut scratch.smoothed[..d4c_fft / 2 + 1],
        current_f0,
        SAMPLE_RATE as f64,
        &mut scratch.smooth_mirrored,
        &mut scratch.smooth_cumulative,
        &mut scratch.smooth_result,
    );
    for (value, smooth) in group_delay
        .iter_mut()
        .zip(scratch.smoothed[..d4c_fft / 2 + 1].iter())
    {
        *value -= smooth;
    }

    let interval = 3000.;
    let window_length = (interval * d4c_fft as f64 / SAMPLE_RATE as f64).floor() as usize * 2 + 1;
    let window = nuttall_window_cached(window_length);
    let boundary = world_round(d4c_fft as f64 * 8. / window_length as f64);
    let bands = (15000.0_f64.min(SAMPLE_RATE as f64 / 2. - interval) / interval) as usize;
    debug_assert!(bands + 2 <= scratch.coarse.len());
    let coarse = &mut scratch.coarse[..bands + 2];
    coarse.fill(-60.);
    coarse[bands + 1] = -WORLD_SAFE_MIN;
    let coarse_axis = &mut scratch.coarse_axis[..bands + 2];
    for index in 0..=bands {
        coarse_axis[index] = index as f64 * interval;
    }
    coarse_axis[bands + 1] = SAMPLE_RATE as f64 / 2.;
    for band in 0..bands {
        let center = (interval * (band + 1) as f64 * d4c_fft as f64 / SAMPLE_RATE as f64) as usize;
        let half = window_length / 2;
        scratch.waveform[..d4c_fft].fill(0.);
        for index in 0..window_length {
            scratch.waveform[index] = group_delay[center - half + index] * window[index];
        }
        real_spectrum_into(
            &scratch.waveform[..d4c_fft],
            d4c_fft,
            &mut scratch.spectrum1[..d4c_fft],
        );
        let sorted = &mut scratch.sorted[..=d4c_fft / 2];
        for bin in 0..=d4c_fft / 2 {
            let (real, imag) = scratch.spectrum1[bin];
            sorted[bin] = real * real + imag * imag;
        }
        radix_sort_nonnegative(sorted, &mut scratch.radix_keys, &mut scratch.radix_temp);
        let numerator_index = d4c_fft / 2 - boundary - 1;
        let mut cumulative = sorted[0];
        let mut numerator = if numerator_index == 0 { cumulative } else { 0. };
        for index in 1..=d4c_fft / 2 {
            cumulative += sorted[index];
            if index == numerator_index {
                numerator = cumulative;
            }
        }
        let denominator = cumulative.max(WORLD_SAFE_MIN);
        let numerator = numerator.max(WORLD_SAFE_MIN);
        coarse[band + 1] = 10. * (numerator / denominator).log10();
    }
    for index in 0..=bands {
        coarse[index + 1] = (coarse[index + 1] + (current_f0 - 100.) / 50.).min(0.);
    }
    for bin in 0..bins {
        let frequency = bin as f64 * SAMPLE_RATE as f64 / WORLD_FFT_SIZE as f64;
        let mut right = 1;
        while right < coarse_axis.len() && coarse_axis[right] < frequency {
            right += 1;
        }
        let right = right.min(coarse_axis.len() - 1);
        let left = right.saturating_sub(1);
        let span = (coarse_axis[right] - coarse_axis[left]).max(WORLD_SAFE_MIN);
        let db =
            coarse[left] + (coarse[right] - coarse[left]) * (frequency - coarse_axis[left]) / span;
        out[bin] = 10_f64.powf(db / 20.).clamp(0.001, 1. - WORLD_SAFE_MIN);
    }
}

fn d4c_window_length(f0: f64, ratio: f64) -> usize {
    let current_f0 = f0.max(40.).max(47.);
    let half_window = world_round(ratio * SAMPLE_RATE as f64 / current_f0 / 2.);
    half_window * 2 + 1
}

fn advance_rng(state: &mut [u32; 4], draws: usize) {
    for _ in 0..draws {
        let _ = world_rng(state);
    }
}

fn analyze_world(source: &[f32], f0: &[f64]) -> SourceAnalysis {
    let frames = f0.len();
    let bins = WORLD_FFT_SIZE / 2 + 1;
    let mut rng = world_random_state();
    let mut cheat_states = Vec::with_capacity(frames);
    for _ in 0..frames {
        cheat_states.push(rng);
        advance_rng(&mut rng, bins);
    }
    let mut spectral = vec![0.0; frames * bins];
    spectral
        .par_chunks_mut(bins)
        .enumerate()
        .for_each(|(index, out)| {
            let mut frame_rng = cheat_states[index];
            FRAME_SCRATCH.with(|scratch| {
                let scratch = &mut *scratch.borrow_mut();
                cheaptrick_frame_into(
                    source,
                    index as f64 * HOP_SIZE as f64 / SAMPLE_RATE as f64,
                    f0[index],
                    &mut frame_rng,
                    scratch,
                    out,
                );
            });
        });

    let mut d4c_rng = world_random_state();
    let mut love_states = Vec::with_capacity(frames);
    for pitch in f0.iter().copied() {
        love_states.push(d4c_rng);
        let draws = d4c_window_length(pitch.max(40.), 3.);
        advance_rng(&mut d4c_rng, draws);
    }
    let mut love_train = vec![0.0; frames];
    love_train
        .par_iter_mut()
        .enumerate()
        .for_each(|(index, out)| {
            let mut frame_rng = love_states[index];
            *out = FRAME_SCRATCH.with(|scratch| {
                let scratch = &mut *scratch.borrow_mut();
                d4c_love_train_scratch(
                    source,
                    index as f64 * HOP_SIZE as f64 / SAMPLE_RATE as f64,
                    f0[index],
                    &mut frame_rng,
                    scratch,
                )
            });
        });

    let mut d4c_states = Vec::with_capacity(frames);
    for (index, pitch) in f0.iter().copied().enumerate() {
        d4c_states.push(d4c_rng);
        if pitch > 0. && love_train[index] > 0. {
            let draws = 3 * d4c_window_length(pitch, 4.);
            advance_rng(&mut d4c_rng, draws);
        }
    }
    let mut aperiodic = vec![0.0; frames * bins];
    aperiodic
        .par_chunks_mut(bins)
        .enumerate()
        .for_each(|(index, out)| {
            let mut frame_rng = d4c_states[index];
            FRAME_SCRATCH.with(|scratch| {
                let scratch = &mut *scratch.borrow_mut();
                d4c_frame_into(
                    source,
                    index as f64 * HOP_SIZE as f64 / SAMPLE_RATE as f64,
                    f0[index],
                    love_train[index],
                    &mut frame_rng,
                    scratch,
                    out,
                );
            });
        });
    SourceAnalysis {
        f0: f0.to_vec(),
        spectral,
        aperiodic,
    }
}

fn interpolate_features(
    features: &[f64],
    frame_count: usize,
    positions: &[f64],
    width: usize,
) -> Vec<f64> {
    let mut output = vec![0.; positions.len() * width];
    if frame_count == 0 {
        return output;
    }
    for (frame, position) in positions.iter().copied().enumerate() {
        let position = position.clamp(0., frame_count.saturating_sub(1) as f64);
        let low = position.floor() as usize;
        let high = (low + 1).min(frame_count - 1);
        let fraction = position - low as f64;
        for bin in 0..width {
            let left = features[low * width + bin];
            let right = features[high * width + bin];
            output[frame * width + bin] = left + (right - left) * fraction;
        }
    }
    output
}

fn minimum_phase_spectrum_into(
    magnitude: &[f64],
    fft_size: usize,
    log_spectrum: &mut [f64],
    liftered: &mut [(f64, f64)],
    out: &mut [(f64, f64)],
) {
    for index in 0..=fft_size / 2 {
        log_spectrum[index] = magnitude[index].max(WORLD_SAFE_MIN).ln() * 0.5;
    }
    for index in 1..fft_size / 2 {
        log_spectrum[fft_size - index] = log_spectrum[index];
    }
    real_spectrum_into(&log_spectrum[..fft_size], fft_size, liftered);
    liftered[0].1 *= -1.;
    for index in 1..fft_size / 2 {
        liftered[index].0 *= 2.;
        liftered[index].1 *= -2.;
    }
    liftered[fft_size / 2].1 *= -1.;
    for index in fft_size / 2 + 1..fft_size {
        liftered[index] = (0., 0.);
    }
    fft(&mut liftered[..fft_size], false);
    for index in 0..=fft_size / 2 {
        let (real, imag) = liftered[index];
        let magnitude = (real / fft_size as f64).exp();
        let phase = imag / fft_size as f64;
        out[index] = (magnitude * phase.cos(), magnitude * phase.sin());
    }
}

fn shift_gender(spectrum: &mut [f64], value: f64) {
    let ratio = 2_f64.powf(value * 0.01);
    if (ratio - 1.).abs() < f64::EPSILON || ratio <= 0. || spectrum.len() < 2 {
        return;
    }
    let original = spectrum.to_vec();
    let width = spectrum.len();
    for (index, output) in spectrum.iter_mut().enumerate() {
        let position = (index as f64 * ratio).min(width as f64 - 1.);
        let low = (position.floor() as usize).min(width - 2);
        let fraction = position - low as f64;
        *output = original[low] * (1. - fraction) + original[low + 1] * fraction;
    }
}

fn tension_coefficients_into(
    f0: f64,
    value: f64,
    width: usize,
    sample_rate: f64,
    out: &mut [f64],
    points: &mut Vec<(f64, f64)>,
    second_derivatives: &mut Vec<f64>,
    work: &mut Vec<f64>,
) {
    out[..width].fill(1.);
    if f0 < 50. || width == 0 {
        return;
    }
    let factor = value * 0.01;
    let s0 = -1.5 * factor;
    let s1 = if factor < 0. {
        4. * factor
    } else {
        2. * factor
    };
    let f0_bins = f0 / (sample_rate / 2.) * width as f64;
    points.clear();
    points.push((0., s0));
    points.push((f0_bins, s0));
    let mut harmonic = 4_usize;
    while harmonic as f64 * f0_bins < 250. {
        points.push((harmonic as f64 * f0_bins, s1));
        harmonic += 1;
    }
    while harmonic as f64 * f0_bins < 350. {
        harmonic += 1;
    }
    while harmonic as f64 * f0_bins < width as f64 + f0_bins {
        points.push((harmonic as f64 * f0_bins, 0.));
        harmonic += 1;
    }
    if points.len() < 2 {
        return;
    }
    natural_spline_second_derivatives_into(points, second_derivatives, work);
    for (index, coefficient) in out[..width].iter_mut().enumerate() {
        let x = index as f64;
        let mut right = 1;
        while right < points.len() && points[right].0 < x {
            right += 1;
        }
        let right = right.min(points.len() - 1);
        let left = right - 1;
        let h = (points[right].0 - points[left].0).max(WORLD_SAFE_MIN);
        let a = (points[right].0 - x) / h;
        let b = (x - points[left].0) / h;
        let value = a * points[left].1
            + b * points[right].1
            + ((a * a * a - a) * second_derivatives[left]
                + (b * b * b - b) * second_derivatives[right])
                * h
                * h
                / 6.;
        *coefficient = value.exp();
    }
}

fn natural_spline_second_derivatives_into(
    points: &[(f64, f64)],
    second: &mut Vec<f64>,
    work: &mut Vec<f64>,
) {
    let count = points.len();
    second.clear();
    second.resize(count, 0.);
    if count < 3 {
        return;
    }
    work.clear();
    work.resize(count, 0.);
    for index in 1..count - 1 {
        let h_left = (points[index].0 - points[index - 1].0).max(WORLD_SAFE_MIN);
        let h_right = (points[index + 1].0 - points[index].0).max(WORLD_SAFE_MIN);
        let sigma = h_left / (h_left + h_right);
        let pivot = sigma * second[index - 1] + 2.;
        second[index] = (sigma - 1.) / pivot;
        work[index] = (6.
            * ((points[index + 1].1 - points[index].1) / h_right
                - (points[index].1 - points[index - 1].1) / h_left)
            / (h_left + h_right)
            - sigma * work[index - 1])
            / pivot;
    }
    for index in (0..count - 1).rev() {
        second[index] = second[index] * second[index + 1] + work[index];
    }
}

fn synthesize_world(
    f0: &[f64],
    spectral: &[f64],
    aperiodic: &[f64],
    tension: &[f64],
    breathiness: &[f64],
    voicing: &[f64],
    hop: usize,
    sample_rate: usize,
    output: &mut [f64],
) {
    if f0.is_empty() || output.is_empty() {
        return;
    }
    let frame_period = hop as f64 / sample_rate as f64;
    let lowest_f0 = sample_rate as f64 / WORLD_FFT_SIZE as f64 + 1.;
    let mut interpolated_f0 = vec![0.; output.len()];
    let mut interpolated_vuv = vec![0.; output.len()];
    let mut coarse_f0 = f0
        .iter()
        .map(|value| if *value < lowest_f0 { 0. } else { *value })
        .collect::<Vec<_>>();
    let mut coarse_vuv = coarse_f0
        .iter()
        .map(|value| if *value == 0. { 0. } else { 1. })
        .collect::<Vec<_>>();
    coarse_f0.push(if coarse_f0.len() >= 2 {
        coarse_f0[coarse_f0.len() - 1] * 2. - coarse_f0[coarse_f0.len() - 2]
    } else {
        coarse_f0[0]
    });
    coarse_vuv.push(if coarse_vuv.len() >= 2 {
        coarse_vuv[coarse_vuv.len() - 1] * 2. - coarse_vuv[coarse_vuv.len() - 2]
    } else {
        coarse_vuv[0]
    });
    for index in 0..output.len() {
        let position = index as f64 / hop as f64;
        let frame = position.floor() as usize;
        let fraction = position - frame as f64;
        let low = frame.min(f0.len() - 1);
        let high = (low + 1).min(f0.len());
        let low_f0 = coarse_f0[low];
        let high_f0 = coarse_f0[high];
        let vuv = coarse_vuv[low] + (coarse_vuv[high] - coarse_vuv[low]) * fraction;
        interpolated_vuv[index] = if vuv > 0.5 { 1. } else { 0. };
        interpolated_f0[index] = if interpolated_vuv[index] == 0. {
            WORLD_DEFAULT_F0
        } else {
            low_f0 + (high_f0 - low_f0) * fraction
        };
    }
    let mut pulses = Vec::new();
    let mut phase = 2. * std::f64::consts::PI * interpolated_f0[0] / sample_rate as f64;
    let mut previous_wrap = phase.rem_euclid(2. * std::f64::consts::PI);
    for index in 0..output.len().saturating_sub(1) {
        if index > 0 {
            phase += 2. * std::f64::consts::PI * interpolated_f0[index] / sample_rate as f64;
        }
        let wrapped = phase.rem_euclid(2. * std::f64::consts::PI);
        let difference = (wrapped - previous_wrap).abs();
        if difference > std::f64::consts::PI {
            let y1 = previous_wrap - 2. * std::f64::consts::PI;
            let y2 = wrapped;
            let fraction = -y1 / (y2 - y1);
            pulses.push((index - 1, fraction / sample_rate as f64));
        }
        previous_wrap = wrapped;
    }
    let mut rng = world_random_state();
    let mut dc_remover = vec![0.; WORLD_FFT_SIZE];
    let mut dc_component = 0.;
    for index in 0..WORLD_FFT_SIZE / 2 {
        let value = 0.5
            - 0.5
                * (2. * std::f64::consts::PI * (index as f64 + 1.) / (WORLD_FFT_SIZE as f64 + 1.))
                    .cos();
        dc_remover[index] = value;
        dc_remover[WORLD_FFT_SIZE - index - 1] = value;
        dc_component += value * 2.;
    }
    for value in &mut dc_remover {
        *value /= dc_component.max(WORLD_SAFE_MIN);
    }
    const CHUNK: usize = 128;
    let mut noise_waves = vec![0.0; CHUNK * WORLD_FFT_SIZE];
    let mut contributions = vec![0.0; CHUNK * WORLD_FFT_SIZE];
    for chunk_start in (0..pulses.len()).step_by(CHUNK) {
        let chunk_end = (chunk_start + CHUNK).min(pulses.len());
        let count = chunk_end - chunk_start;
        for local in 0..count {
            let pulse_index = chunk_start + local;
            let (index, _) = pulses[pulse_index];
            let noise_size = if pulse_index + 1 < pulses.len() {
                pulses[pulse_index + 1].0 - index
            } else {
                0
            };
            let noise_count = noise_size.min(WORLD_FFT_SIZE);
            let noise_wave = &mut noise_waves[local * WORLD_FFT_SIZE..(local + 1) * WORLD_FFT_SIZE];
            noise_wave.fill(0.);
            let mut average = 0.;
            for value in noise_wave.iter_mut().take(noise_count) {
                *value = world_rng(&mut rng);
                average += *value;
            }
            if noise_count > 0 {
                average /= noise_count as f64;
                for value in noise_wave.iter_mut().take(noise_count) {
                    *value -= average;
                }
            }
        }
        contributions[..count * WORLD_FFT_SIZE]
            .par_chunks_mut(WORLD_FFT_SIZE)
            .enumerate()
            .for_each(|(local, out)| {
                let pulse_index = chunk_start + local;
                let noise_wave = &noise_waves[local * WORLD_FFT_SIZE..(local + 1) * WORLD_FFT_SIZE];
                PULSE_SCRATCH.with(|scratch| {
                    let scratch = &mut *scratch.borrow_mut();
                    synthesize_world_pulse_into(
                        pulse_index,
                        &pulses,
                        noise_wave,
                        f0,
                        spectral,
                        aperiodic,
                        tension,
                        breathiness,
                        voicing,
                        &interpolated_vuv,
                        hop,
                        frame_period,
                        sample_rate,
                        &dc_remover,
                        scratch,
                        out,
                    );
                });
            });
        for local in 0..count {
            let pulse_index = chunk_start + local;
            let (index, _) = pulses[pulse_index];
            let contribution = &contributions[local * WORLD_FFT_SIZE..(local + 1) * WORLD_FFT_SIZE];
            let offset = index as isize - WORLD_FFT_SIZE as isize / 2 + 1;
            let start = (-offset).max(0) as usize;
            let end = (output.len() as isize - offset).clamp(0, WORLD_FFT_SIZE as isize) as usize;
            for local_index in start..end {
                output[(offset + local_index as isize) as usize] += contribution[local_index];
            }
        }
    }
}

struct PulseScratch {
    envelope: Vec<f64>,
    ap: Vec<f64>,
    tension: Vec<f64>,
    magnitude: Vec<f64>,
    minimum: Vec<(f64, f64)>,
    log_spectrum: Vec<f64>,
    liftered: Vec<(f64, f64)>,
    complex_a: Vec<(f64, f64)>,
    complex_b: Vec<(f64, f64)>,
    noise_time: Vec<f64>,
    points: Vec<(f64, f64)>,
    second_derivatives: Vec<f64>,
    spline_work: Vec<f64>,
}

impl PulseScratch {
    fn new() -> Self {
        let bins = WORLD_FFT_SIZE / 2 + 1;
        Self {
            envelope: vec![0.; bins],
            ap: vec![0.; bins],
            tension: vec![0.; bins],
            magnitude: vec![0.; bins],
            minimum: vec![(0., 0.); bins],
            log_spectrum: vec![0.; WORLD_FFT_SIZE],
            liftered: vec![(0., 0.); WORLD_FFT_SIZE],
            complex_a: vec![(0., 0.); WORLD_FFT_SIZE],
            complex_b: vec![(0., 0.); WORLD_FFT_SIZE],
            noise_time: vec![0.; WORLD_FFT_SIZE],
            points: Vec::new(),
            second_derivatives: Vec::new(),
            spline_work: Vec::new(),
        }
    }
}

thread_local! {
    static PULSE_SCRATCH: RefCell<PulseScratch> = RefCell::new(PulseScratch::new());
}

#[allow(clippy::too_many_arguments)]
fn synthesize_world_pulse_into(
    pulse_index: usize,
    pulses: &[(usize, f64)],
    noise_wave: &[f64],
    f0: &[f64],
    spectral: &[f64],
    aperiodic: &[f64],
    tension: &[f64],
    breathiness: &[f64],
    voicing: &[f64],
    interpolated_vuv: &[f64],
    hop: usize,
    frame_period: f64,
    sample_rate: usize,
    dc_remover: &[f64],
    scratch: &mut PulseScratch,
    out: &mut [f64],
) {
    let bins = WORLD_FFT_SIZE / 2 + 1;
    let (index, time_shift) = pulses[pulse_index];
    let noise_size = if pulse_index + 1 < pulses.len() {
        pulses[pulse_index + 1].0 - index
    } else {
        0
    };
    let current_time = index as f64 / sample_rate as f64;
    let frame_position = current_time / frame_period;
    let frame = frame_position.floor() as usize;
    let next = (frame + 1).min(f0.len() - 1);
    let fraction = frame_position - frame as f64;
    for bin in 0..bins {
        scratch.envelope[bin] = spectral[frame * bins + bin]
            + (spectral[next * bins + bin] - spectral[frame * bins + bin]) * fraction;
        scratch.ap[bin] = aperiodic[frame * bins + bin]
            + (aperiodic[next * bins + bin] - aperiodic[frame * bins + bin]) * fraction;
    }
    let current_vuv = interpolated_vuv[index.min(interpolated_vuv.len() - 1)];
    let sample_voicing = if voicing.is_empty() {
        1.
    } else {
        voicing[(index / hop).min(voicing.len() - 1)].clamp(0., 1.)
    };
    let voiced = current_vuv * sample_voicing;
    let expression_frame = frame_position.floor() as usize;
    let tension_value = if tension.is_empty() {
        0.
    } else {
        tension[expression_frame.min(tension.len() - 1)]
    };
    tension_coefficients_into(
        f0[frame.min(f0.len() - 1)],
        (tension_value - 0.5) * 200.,
        bins,
        sample_rate as f64,
        &mut scratch.tension,
        &mut scratch.points,
        &mut scratch.second_derivatives,
        &mut scratch.spline_work,
    );
    for bin in 0..bins {
        scratch.magnitude[bin] = (scratch.envelope[bin]
            * (1. - scratch.ap[bin] * scratch.ap[bin])
            * scratch.tension[bin])
            .max(WORLD_SAFE_MIN);
    }
    minimum_phase_spectrum_into(
        &scratch.magnitude[..bins],
        WORLD_FFT_SIZE,
        &mut scratch.log_spectrum,
        &mut scratch.liftered,
        &mut scratch.minimum,
    );
    let coefficient =
        2. * std::f64::consts::PI * time_shift * sample_rate as f64 / WORLD_FFT_SIZE as f64;
    for bin in 0..bins {
        let (real, imag) = scratch.minimum[bin];
        let angle = coefficient * bin as f64;
        let sine = (1. - angle.cos() * angle.cos()).max(0.).sqrt();
        scratch.complex_a[bin] = (
            real * angle.cos() + imag * sine,
            imag * angle.cos() - real * sine,
        );
    }
    for bin in 1..WORLD_FFT_SIZE / 2 {
        scratch.complex_a[WORLD_FFT_SIZE - bin] =
            (scratch.complex_a[bin].0, -scratch.complex_a[bin].1);
    }
    fft(&mut scratch.complex_a[..WORLD_FFT_SIZE], true);
    let middle = WORLD_FFT_SIZE / 2;
    if current_vuv <= 0.5 || scratch.ap[0] > 0.999 {
        out[..WORLD_FFT_SIZE].fill(0.);
    } else {
        for local in 0..middle {
            out[local] = scratch.complex_a[middle + local].0;
        }
        for local in 0..middle {
            out[middle + local] = scratch.complex_a[local].0;
        }
    }
    for bin in 0..bins {
        scratch.magnitude[bin] = (scratch.envelope[bin]
            * if current_vuv != 0. {
                (scratch.ap[bin] * scratch.ap[bin]).max(WORLD_SAFE_MIN)
            } else {
                1.
            })
        .max(WORLD_SAFE_MIN);
    }
    minimum_phase_spectrum_into(
        &scratch.magnitude[..bins],
        WORLD_FFT_SIZE,
        &mut scratch.log_spectrum,
        &mut scratch.liftered,
        &mut scratch.minimum,
    );
    real_spectrum_into(
        &noise_wave[..WORLD_FFT_SIZE],
        WORLD_FFT_SIZE,
        &mut scratch.complex_b[..WORLD_FFT_SIZE],
    );
    for bin in 0..bins {
        let (real, imag) = scratch.minimum[bin];
        let (noise_real, noise_imag) = scratch.complex_b[bin];
        scratch.complex_b[bin] = (
            real * noise_real - imag * noise_imag,
            real * noise_imag + imag * noise_real,
        );
    }
    for bin in 1..WORLD_FFT_SIZE / 2 {
        scratch.complex_b[WORLD_FFT_SIZE - bin] =
            (scratch.complex_b[bin].0, -scratch.complex_b[bin].1);
    }
    fft(&mut scratch.complex_b[..WORLD_FFT_SIZE], true);
    for local in 0..middle {
        scratch.noise_time[local] = scratch.complex_b[middle + local].0;
    }
    for local in 0..middle {
        scratch.noise_time[middle + local] = scratch.complex_b[local].0;
    }
    let dc_component = out[middle..].iter().sum::<f64>();
    for local in 0..WORLD_FFT_SIZE {
        out[local] -= dc_component * dc_remover[local];
    }
    let breathiness_gain = if breathiness.is_empty() {
        1.
    } else {
        breathiness[expression_frame.min(breathiness.len() - 1)]
    };
    let noise_gain = (noise_size as f64).sqrt();
    for local in 0..WORLD_FFT_SIZE {
        out[local] = (out[local] * voiced * noise_gain
            + scratch.noise_time[local] * breathiness_gain)
            * std::f64::consts::SQRT_2;
    }
}

struct FftPlan {
    swaps: Vec<(usize, usize)>,
    stages: Vec<(usize, Vec<(f64, f64)>)>,
}

fn fft_plan(length: usize, inverse: bool) -> Arc<FftPlan> {
    thread_local! {
        static CACHE: RefCell<HashMap<(usize, bool), Arc<FftPlan>>> =
            RefCell::new(HashMap::new());
    }
    if let Some(plan) = CACHE.with(|cache| cache.borrow().get(&(length, inverse)).cloned()) {
        return plan;
    }
    let mut swaps = Vec::new();
    let mut j = 0usize;
    for i in 1..length {
        let mut bit = length >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            swaps.push((i, j));
        }
    }
    let mut stages = Vec::new();
    let mut size = 2usize;
    while size <= length {
        let angle = std::f64::consts::TAU / size as f64 * if inverse { 1. } else { -1. };
        let step = (angle.cos(), angle.sin());
        let mut twiddles = Vec::with_capacity(size / 2);
        let mut twiddle = (1., 0.);
        for _ in 0..size / 2 {
            twiddles.push(twiddle);
            twiddle = (
                twiddle.0 * step.0 - twiddle.1 * step.1,
                twiddle.0 * step.1 + twiddle.1 * step.0,
            );
        }
        stages.push((size, twiddles));
        size <<= 1;
    }
    let plan = Arc::new(FftPlan { swaps, stages });
    CACHE.with(|cache| {
        cache
            .borrow_mut()
            .insert((length, inverse), Arc::clone(&plan));
    });
    plan
}

fn fft(values: &mut [(f64, f64)], inverse: bool) {
    let length = values.len();
    let plan = fft_plan(length, inverse);
    for &(i, j) in &plan.swaps {
        values.swap(i, j);
    }
    for (size, twiddles) in &plan.stages {
        let size = *size;
        let half = size / 2;
        for start in (0..length).step_by(size) {
            let (left, right) = values[start..start + size].split_at_mut(half);
            for index in 0..half {
                let even = left[index];
                let odd = right[index];
                let twiddle = twiddles[index];
                let rotated = (
                    odd.0 * twiddle.0 - odd.1 * twiddle.1,
                    odd.0 * twiddle.1 + odd.1 * twiddle.0,
                );
                left[index] = (even.0 + rotated.0, even.1 + rotated.1);
                right[index] = (even.0 - rotated.0, even.1 - rotated.1);
            }
        }
    }
    if inverse {
        for value in values {
            value.0 /= length as f64;
            value.1 /= length as f64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radix_sort_matches_total_cmp_for_nonnegative_values() {
        let mut values = vec![0., 1.5, f64::MIN_POSITIVE, 1.5, 4., 1e-12, 2.];
        let mut keys = Vec::new();
        let mut temp = Vec::new();
        radix_sort_nonnegative(&mut values, &mut keys, &mut temp);
        let mut expected = values.clone();
        expected.sort_unstable_by(|left, right| left.total_cmp(right));
        assert_eq!(values, expected);
    }
}
