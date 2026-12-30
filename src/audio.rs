use crate::model::{
    AudioPart, Note, PhonemeGroup, PitchPointShape, Project, TimeAxis, Track, Vibrato, VoicePart,
};
use crate::render_hash;
use crate::tr;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::path::{Path, PathBuf};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
};
use uuid::Uuid;

mod curves;
mod engine;
mod expression;
mod io;
mod render;
use curves::{
    cubic_spline_y, interpolate_pitch_shape, render_phrase_vibrato, sample_phase_graph_curve,
    sample_phoneme_expression, worldline_supports_curve,
};
use expression::{PhasePitchCurve, apply_expression_graph_phonemes, apply_expression_graph_pitch};
pub(super) use io::inspect_audio;
use io::load_audio_clip;
#[cfg(test)]
use render::prepare_voices;
use render::{prepare_utau_phrase_voices, prepare_voices_with_mix, track_audible};

const TABLE_SIZE: usize = 4096;
const UTAU_RENDER_RATE: u32 = 44_100;
const UTAU_CACHE_BYTES: usize = 256 * 1024 * 1024;
const UTAU_CACHE_ENTRIES: usize = 512;

pub struct AudioEngine {
    stream: Option<cpal::Stream>,
    preview_stream: Option<cpal::Stream>,
    preview_state: Option<Arc<Mutex<KeyboardPreviewState>>>,
    playing: Arc<AtomicBool>,
    preview_playing: Arc<AtomicBool>,
    frame: Arc<AtomicU64>,
    seek_request: Arc<AtomicU64>,
    track_mix: Vec<Arc<TrackMix>>,
    axis: TimeAxis,
    rate: u32,
    live_voices: Option<Arc<Mutex<Vec<QueuedVoice>>>>,
    live_phrase_ids: Option<Arc<Mutex<HashSet<Uuid>>>>,
    render_barriers: Vec<RenderBarrier>,
    waiting_for_render: Arc<AtomicBool>,
    utau_render_cancel: Option<Arc<AtomicBool>>,
    render_error: Arc<Mutex<Option<String>>>,
}

#[derive(Clone, Debug, Default)]
pub struct PreviewReport {
    pub bank_samples: usize,
    pub unresolved_aliases: usize,
    pub failed_samples: usize,
    pub unresolved_lyrics: Vec<String>,
    pub sample_errors: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct SynthVRenderedPhrase {
    pub phrase_id: Uuid,
    pub track_index: usize,
    pub start_tick: i32,
    pub sample_rate: u32,
    pub samples: Arc<[[f32; 2]]>,
    pub volume: f32,
    pub pan: f32,
    /// Exact native timeline origin when it comes from the engine.
    pub start_seconds: Option<f64>,
}

pub type KeyboardReference = freeloid_engine_api::KeyboardReference;

struct TrackMix {
    audible: AtomicBool,
    volume: AtomicU32,
    pan: AtomicU32,
}

impl TrackMix {
    fn new(track: &Track, has_solo: bool) -> Arc<Self> {
        Arc::new(Self {
            audible: AtomicBool::new(track_audible(track.mute, track.solo, has_solo)),
            volume: AtomicU32::new(track.volume.max(0.).to_bits()),
            pan: AtomicU32::new(track.pan.clamp(-1., 1.).to_bits()),
        })
    }

    fn gains(&self) -> (f32, f32, f32) {
        let volume = f32::from_bits(self.volume.load(Ordering::Relaxed)).max(0.);
        let pan = f32::from_bits(self.pan.load(Ordering::Relaxed)).clamp(-1., 1.);
        let (left, right) = pan_gains(pan);
        (volume, left, right)
    }

    fn stereo_gains(&self) -> (f32, f32, f32) {
        let volume = f32::from_bits(self.volume.load(Ordering::Relaxed)).max(0.);
        let pan = f32::from_bits(self.pan.load(Ordering::Relaxed)).clamp(-1., 1.);
        let (left, right) = if pan < 0. {
            (1., 1. + pan)
        } else {
            (1. - pan, 1.)
        };
        (volume, left, right)
    }
}

pub fn render_keyboard_reference(
    source_track: &Track,
    tone: i32,
) -> Result<KeyboardReference, String> {
    let engine = crate::engine::find(&source_track.engine_id).ok_or_else(|| {
        tr!(
            "app.engine_not_installed",
            "Voice engine is not installed: {engine_id}",
            engine_id = source_track.engine_id
        )
    })?;
    let render = engine.keyboard_preview.ok_or_else(|| {
        tr!(
            "audio.preview_unsupported",
            "{engine} does not support keyboard preview",
            engine = engine.name
        )
    })?;
    let is_v7 = crate::engine::backend(&source_track.engine_id) == Ok(crate::engine::Backend::V7);
    render(&freeloid_engine_api::KeyboardPreviewRequest {
        voicebank_path: PathBuf::from(
            source_track
                .voicebank_path
                .as_deref()
                .ok_or_else(|| tr!("audio.no_voicebank", "No voicebank selected"))?,
        ),
        tone,
        voice_color: if is_v7 {
            source_track.engine_settings.v7_voice_type.clone()
        } else {
            source_track.voice_color.clone()
        },
        language: source_track
            .engine_settings
            .synthv_language
            .clone()
            .or_else(|| source_track.engine_settings.v4_language.clone())
            .or_else(|| source_track.engine_settings.v6_language.clone())
            .or_else(|| source_track.engine_settings.v7_language.clone()),
        speaker: if is_v7 {
            source_track.engine_settings.v7_speaker.clone()
        } else if crate::engine::backend(&source_track.engine_id)
            == Ok(crate::engine::Backend::SynthV)
        {
            source_track.engine_settings.synthv_speaker.clone()
        } else {
            source_track.engine_settings.v6_speaker.clone()
        },
        seed: source_track.engine_settings.synthv_seed,
        pitch_seed: source_track.engine_settings.synthv_pitch_seed,
    })
}

fn accept_synthv_phrase_id(phrase_ids: &mut HashSet<Uuid>, phrase_id: Uuid) -> bool {
    phrase_ids.insert(phrase_id)
}

#[derive(Clone)]
struct RenderBarrier {
    phrase_id: Uuid,
    track_index: usize,
    start_tick: i32,
    start_frame: u64,
    end_frame: u64,
    ready: Arc<AtomicBool>,
    track_mix: Option<Arc<TrackMix>>,
}

struct QueuedVoice {
    voice: Voice,
    ready: Option<Arc<AtomicBool>>,
}

#[derive(Default)]
struct UtauPhraseCache {
    entries: HashMap<render_hash::RenderKey, Arc<[Voice]>>,
    order: VecDeque<(render_hash::RenderKey, usize)>,
    bytes: usize,
    render_locks: HashMap<render_hash::RenderKey, std::sync::Weak<Mutex<()>>>,
}

fn utau_phrase_cache() -> &'static Mutex<UtauPhraseCache> {
    static CACHE: OnceLock<Mutex<UtauPhraseCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(UtauPhraseCache::default()))
}

impl Default for AudioEngine {
    fn default() -> Self {
        Self {
            stream: None,
            preview_stream: None,
            preview_state: None,
            frame: Default::default(),
            seek_request: Arc::new(AtomicU64::new(u64::MAX)),
            track_mix: Vec::new(),
            axis: Project::default().axis(),
            rate: 44100,
            live_voices: None,
            live_phrase_ids: None,
            render_barriers: Vec::new(),
            waiting_for_render: Arc::new(AtomicBool::new(false)),
            utau_render_cancel: None,
            render_error: Arc::new(Mutex::new(None)),
            playing: Arc::new(AtomicBool::new(false)),
            preview_playing: Arc::new(AtomicBool::new(false)),
        }
    }
}

#[cfg(test)]
pub fn export_wav(project: &Project, path: &Path) -> Result<(), String> {
    export_wav_with_progress(project, path, |_| {})
}

pub fn export_wav_with_progress(
    project: &Project,
    path: &Path,
    mut progress: impl FnMut(f32),
) -> Result<(), String> {
    let synthv_track = project.tracks.iter().find(|track| {
        track.engine_id == crate::model::SYNTHV_ENGINE_ID && track.voicebank_path.is_some()
    });
    let native_track = project.tracks.iter().find(|track| {
        matches!(
            crate::engine::backend(&track.engine_id),
            Ok(crate::engine::Backend::SynthV
                | crate::engine::Backend::V4
                | crate::engine::Backend::V6
                | crate::engine::Backend::V7)
        ) && track.voicebank_path.is_some()
    });
    let sample_rate = if let Some(track) = synthv_track {
        load_synthv_engine(Path::new(
            track.voicebank_path.as_deref().expect("checked above"),
        ))?
        .sample_rate()
    } else {
        44_100_u32
    };
    let active_tracks: Vec<&Track> = project
        .tracks
        .iter()
        .filter(|track| {
            !track.audio_parts.is_empty()
                || track.voice_parts.iter().any(|part| !part.notes.is_empty())
        })
        .collect();
    let v4_single = !active_tracks.is_empty()
        && active_tracks.iter().all(|track| {
            crate::engine::backend(&track.engine_id) == Ok(crate::engine::Backend::V4)
                && track.voicebank_path.is_some()
        });
    let float_output = native_track.is_some() && !v4_single;
    let has_solo = project.tracks.iter().any(|track| track.solo);
    let track_mix = project
        .tracks
        .iter()
        .map(|track| TrackMix::new(track, has_solo))
        .collect::<Vec<_>>();
    let phrase_count = render_phrase_count(project).max(1);
    let mut completed_phrases = 0usize;
    let mut on_phrase = || {
        completed_phrases += 1;
        progress((completed_phrases as f32 / phrase_count as f32 * 0.85).min(0.85));
    };
    let (mut voices, _, _) = prepare_voices_with_mix(
        project,
        sample_rate,
        &track_mix,
        true,
        false,
        &mut on_phrase,
    )?;
    let axis = project.axis();
    let utau_voicebank_cache = freeloid_engine_utau::VoicebankCache::new();
    for (track_index, track) in project.tracks.iter().enumerate() {
        if crate::engine::backend(&track.engine_id) != Ok(crate::engine::Backend::Utau)
            || track.voicebank_path.is_none()
        {
            continue;
        }
        for (part_index, part) in track.voice_parts.iter().enumerate() {
            for range in utau_phrase_ranges(&part.notes, part.position, &axis) {
                let mut phrase_voices = render_or_get_utau_phrase(
                    project,
                    track_index,
                    part_index,
                    range,
                    sample_rate,
                    &utau_voicebank_cache,
                )?;
                voices.append(&mut phrase_voices);
                on_phrase();
            }
        }
    }
    voices.sort_by_key(|voice| voice.start_frame);
    let mut end_frame = voices
        .iter()
        .map(|voice| voice.end_frame)
        .max()
        .unwrap_or(0);
    if end_frame == 0 {
        let end_tick = project
            .tracks
            .iter()
            .flat_map(|track| &track.voice_parts)
            .flat_map(|part| {
                part.notes
                    .iter()
                    .map(move |note| part.position.saturating_add(note.end()))
            })
            .max()
            .unwrap_or_default();
        end_frame = axis.frame(end_tick, sample_rate);
    }
    if end_frame > sample_rate as u64 * 600 {
        return Err(tr!(
            "audio.wav_limit",
            "WAV export is limited to ten minutes"
        ));
    }
    let spec = hound::WavSpec {
        channels: if float_output { 2 } else { 1 },
        sample_rate,
        bits_per_sample: if float_output { 32 } else { 16 },
        sample_format: if float_output {
            hound::SampleFormat::Float
        } else {
            hound::SampleFormat::Int
        },
    };
    let mut writer = hound::WavWriter::create(path, spec).map_err(|error| error.to_string())?;
    let playing = AtomicBool::new(true);
    let mut active_cursor = 0;
    if v4_single {
        // Match the standalone VOCALOID4 renderer: sum all tracks, normalize
        // the mix to 0.98 peak when needed, then write mono 16-bit PCM.
        let mut mix = Vec::with_capacity(end_frame as usize);
        for frame in 0..end_frame {
            let [left, right] = next_frame(
                &mut voices,
                &mut active_cursor,
                frame,
                end_frame,
                sample_rate,
                &playing,
            );
            mix.push((left + right) * 0.5);
            if frame % (sample_rate as u64 / 20).max(1) == 0 {
                progress(0.85 + frame as f32 / end_frame.max(1) as f32 * 0.14);
            }
        }
        let peak = mix
            .iter()
            .fold(0.0_f32, |value, sample| value.max(sample.abs()));
        let gain = if peak > 0.98 { 0.98 / peak } else { 1.0 };
        for sample in mix {
            let sample = (sample * gain).clamp(-1.0, 1.0);
            writer
                .write_sample((sample * 32767.0).round() as i16)
                .map_err(|error| error.to_string())?;
        }
    } else {
        for frame in 0..end_frame {
            let [left, right] = next_frame(
                &mut voices,
                &mut active_cursor,
                frame,
                end_frame,
                sample_rate,
                &playing,
            );
            if float_output {
                writer
                    .write_sample(left)
                    .map_err(|error| error.to_string())?;
                writer
                    .write_sample(right)
                    .map_err(|error| error.to_string())?;
            } else {
                writer
                    .write_sample(
                        (((left + right) * 0.5).clamp(-1.0, 1.0) * i16::MAX as f32) as i16,
                    )
                    .map_err(|error| error.to_string())?;
            }
            if frame % (sample_rate as u64 / 20).max(1) == 0 {
                progress(0.85 + frame as f32 / end_frame.max(1) as f32 * 0.14);
            }
        }
    }
    writer.finalize().map_err(|error| error.to_string())?;
    progress(1.0);
    Ok(())
}

pub fn render_phrase_count(project: &Project) -> usize {
    let axis = project.axis();
    project
        .tracks
        .iter()
        .map(|track| {
            if track.voicebank_path.is_none() {
                return 0;
            }
            if crate::engine::backend(&track.engine_id) == Ok(crate::engine::Backend::V4) {
                let merged = v4_merged_part(track);
                if merged.notes.is_empty() {
                    return 0;
                }
                let tick_map =
                    v4_tick_map(project, track.engine_settings.v4_resolution.unwrap_or(480));
                return v4_phrase_ranges_with_tick_map(&merged.notes, merged.position, &tick_map)
                    .len();
            }
            track
                .voice_parts
                .iter()
                .map(|part| match crate::engine::backend(&track.engine_id) {
                    Ok(crate::engine::Backend::SynthV) => {
                        synthv_phrase_ranges(&part.notes, part.position, &axis).len()
                    }
                    Ok(crate::engine::Backend::V6) => {
                        v6_phrase_ranges(&part.notes, part.position, &axis).len()
                    }
                    Ok(crate::engine::Backend::V7) => {
                        v7_phrase_ranges(&part.notes, part.position, &axis).len()
                    }
                    Ok(crate::engine::Backend::Utau) => {
                        utau_phrase_ranges(&part.notes, part.position, &axis).len()
                    }
                    _ => 0,
                })
                .sum::<usize>()
        })
        .sum()
}

#[derive(Clone)]
struct Voice {
    synthv_phrase_id: Option<Uuid>,
    start_frame: u64,
    end_frame: u64,
    frequency: f64,
    phase: f64,
    table: Option<Arc<[f32]>>,
    sample: Option<Arc<freeloid_engine_utau::VoiceSample>>,
    audio: Option<AudioClip>,
    fade_in_frames: u64,
    fade_out_frames: u64,
    envelope: Vec<(u64, f32)>,
    sample_rate_ratio: f64,
    volume: f32,
    left_gain: f32,
    right_gain: f32,
    pitch_curve: Vec<(u64, f32)>,
    dynamics: Vec<(u64, f32)>,
    region: std::ops::Range<usize>,
    note_modulations: Vec<NoteModulation>,
    note_start_offset: u64,
    track_mix: Option<Arc<TrackMix>>,
}

#[derive(Clone)]
struct AudioClip {
    samples: Arc<[[f32; 2]]>,
    sample_rate: u32,
    fade_in_frames: u64,
    fade_out_frames: u64,
}

#[derive(Clone)]
struct NoteModulation {
    start: u64,
    end: u64,
    vibrato: Vibrato,
}

struct KeyboardPreviewState {
    voices: Vec<Voice>,
    active_cursor: usize,
    frame: u64,
    end_frame: u64,
    playing: Arc<AtomicBool>,
}

impl KeyboardPreviewState {
    fn new(playing: Arc<AtomicBool>) -> Self {
        Self {
            voices: Vec::new(),
            active_cursor: 0,
            frame: 0,
            end_frame: 0,
            playing,
        }
    }

    fn clear(&mut self) {
        self.voices.clear();
        self.active_cursor = 0;
        self.frame = 0;
        self.end_frame = 0;
        self.playing.store(false, Ordering::Relaxed);
    }

    fn set_voice(&mut self, voice: Voice, end_frame: u64) {
        self.voices.clear();
        self.voices.push(voice);
        self.active_cursor = 0;
        self.frame = 0;
        self.end_frame = end_frame;
        self.playing.store(true, Ordering::Relaxed);
    }

    fn next(&mut self, sample_rate: u32) -> [f32; 2] {
        if self.frame >= self.end_frame {
            self.playing.store(false, Ordering::Relaxed);
            return [0., 0.];
        }
        let sample = next_frame(
            &mut self.voices,
            &mut self.active_cursor,
            self.frame,
            self.end_frame,
            sample_rate,
            &self.playing,
        );
        self.frame = self.frame.saturating_add(1);
        sample
    }
}

#[derive(Clone, Copy, Default)]
struct PhoneTiming {
    start_tick: i32,
    end_tick: i32,
    start_ms: f64,
    duration_ms: f64,
    preutter_ms: f64,
    overlap_ms: f64,
    tail_intrude_ms: f64,
    tail_overlap_ms: f64,
    overlapped: bool,
}

fn phone_timings_for_notes(
    part: &VoicePart,
    part_notes: &[Note],
    groups: &[PhonemeGroup],
    bank: Option<&freeloid_engine_utau::Voicebank>,
    track_color: Option<&str>,
    axis: &TimeAxis,
) -> Vec<PhoneTiming> {
    let mut timings: Vec<_> = groups
        .iter()
        .enumerate()
        .map(|(index, group)| {
            let notes = &part_notes[group.notes.clone()];
            let start_tick = notes[0].position.saturating_add(group.offset);
            let next_start = groups.get(index + 1).map(|next| {
                let next_note = &part_notes[next.notes.start];
                next_note.position.saturating_add(next.offset)
            });
            let end_tick = next_start
                .filter(|&next| next < notes.last().unwrap().end())
                .unwrap_or_else(|| notes.last().unwrap().end());
            let start_ms = axis.ms(part.position.saturating_add(start_tick) as f64);
            let end_ms = axis.ms(part.position.saturating_add(end_tick) as f64);
            let note = &notes[0];
            let velocity = groups[index].expression(note, "vel").unwrap_or(100.) as i32;
            let oto = bank.and_then(|bank| group_oto(bank, group, note, track_color));
            let (preutter_ms, overlap_ms) = oto.map_or((0., 0.), |oto| {
                freeloid_engine_utau::worldline::scale_phone_timing(
                    oto.preutter_ms,
                    oto.overlap_ms,
                    velocity,
                )
            });
            PhoneTiming {
                start_tick,
                end_tick,
                start_ms,
                duration_ms: end_ms - start_ms,
                preutter_ms,
                overlap_ms,
                ..Default::default()
            }
        })
        .collect();

    for index in 0..timings.len() {
        let note = &part_notes[groups[index].notes.start];
        if bank
            .and_then(|bank| group_oto(bank, &groups[index], note, track_color))
            .is_none()
        {
            continue;
        }
        if index > 0 {
            let (previous, current) = timings.split_at_mut(index);
            let previous_timing = &mut previous[index - 1];
            let current_timing = &mut current[0];
            let mut engine_previous = utau_phone_overlap_timing(previous_timing);
            let mut engine_current = utau_phone_overlap_timing(current_timing);
            freeloid_engine_utau::apply_phone_overlap(
                &mut engine_previous,
                &mut engine_current,
                groups[index].preutter_delta.unwrap_or(0.) as f64,
                groups[index].overlap_delta.unwrap_or(0.) as f64,
            );
            previous_timing.tail_intrude_ms = engine_previous.tail_intrude_ms;
            previous_timing.tail_overlap_ms = engine_previous.tail_overlap_ms;
            current_timing.preutter_ms = engine_current.preutter_ms;
            current_timing.overlap_ms = engine_current.overlap_ms;
            current_timing.overlapped = engine_current.overlapped;
        } else {
            let (preutter_ms, overlap_ms) = freeloid_engine_utau::apply_initial_phone_timing(
                timings[index].preutter_ms,
                timings[index].overlap_ms,
                groups[index].preutter_delta.unwrap_or(0.) as f64,
                groups[index].overlap_delta.unwrap_or(0.) as f64,
            );
            timings[index].preutter_ms = preutter_ms;
            timings[index].overlap_ms = overlap_ms;
        }
    }
    timings
}

fn group_oto<'a>(
    bank: &'a freeloid_engine_utau::Voicebank,
    group: &PhonemeGroup,
    note: &Note,
    track_color: Option<&str>,
) -> Option<&'a freeloid_engine_utau::OtoSample> {
    let color = group
        .expression(note, "clr")
        .and_then(|index| bank.info.voice_colors.get(index as usize))
        .map(String::as_str)
        .or(track_color)
        .unwrap_or_default();
    bank.mapped_oto(
        &group.alias,
        note.tone
            .saturating_add(group.expression(note, "shft").unwrap_or(0.) as i32),
        color,
    )
}

fn utau_phone_overlap_timing(timing: &PhoneTiming) -> freeloid_engine_utau::PhoneOverlapTiming {
    freeloid_engine_utau::PhoneOverlapTiming {
        start_ms: timing.start_ms,
        duration_ms: timing.duration_ms,
        preutter_ms: timing.preutter_ms,
        overlap_ms: timing.overlap_ms,
        tail_intrude_ms: timing.tail_intrude_ms,
        tail_overlap_ms: timing.tail_overlap_ms,
        overlapped: timing.overlapped,
    }
}

fn load_synthv_engine(path: &Path) -> Result<Arc<freeloid_engine_synthv::SynthEngine>, String> {
    freeloid_engine_synthv::load_cached(path).map_err(|error| format!("{error:#}"))
}

fn load_v4_engine(path: &Path) -> Result<Arc<freeloid_engine_v4::V4Engine>, String> {
    freeloid_engine_v4::load_cached(path).map_err(|error| format!("{error:#}"))
}

fn load_v6_engine(
    path: &Path,
    speaker: Option<i32>,
) -> Result<Arc<freeloid_engine_v6::V6Engine>, String> {
    freeloid_engine_v6::load_cached_with_speaker(path, speaker)
        .map_err(|error| format!("{error:#}"))
}

fn v6_track_speaker(track: &Track) -> Option<i32> {
    track
        .engine_settings
        .v6_speaker
        .as_deref()
        .and_then(|value| value.trim().parse::<i32>().ok())
}

fn load_v7_engine(
    path: &Path,
    speaker: Option<i32>,
    voice_type: Option<&str>,
) -> Result<Arc<freeloid_engine_v7::V7Engine>, String> {
    let options = freeloid_engine_v7::VoiceOptions {
        voice_type: voice_type.unwrap_or("").to_owned(),
        speaker,
        native_language: 0,
    };
    freeloid_engine_v7::load_cached_with_options(path, &options)
        .map_err(|error| format!("{error:#}"))
}

fn v7_track_speaker(track: &Track) -> Option<i32> {
    track
        .engine_settings
        .v7_speaker
        .as_deref()
        .and_then(|value| value.trim().parse::<i32>().ok())
}

fn v7_track_voice_type(track: &Track) -> Option<&str> {
    track.engine_settings.v7_voice_type.as_deref()
}

pub fn project_render_signature(project: &Project) -> render_hash::RenderKey {
    render_hash::project_render_key(project)
}

pub enum SynthVRenderUpdate {
    Phrase(SynthVRenderedPhrase),
}

fn synthv_track_settings(track: &Track) -> freeloid_engine_synthv::TrackSettings {
    let settings = &track.engine_settings;
    freeloid_engine_synthv::TrackSettings {
        language: settings.synthv_language.clone(),
        style_weights: settings.synthv_style_weights.clone(),
        acoustic_seed: settings.synthv_seed,
        pitch_seed: settings.synthv_pitch_seed,
        model_identity: settings.synthv_model_identity.clone(),
        speaker: settings.synthv_speaker.clone(),
        loudness: settings.synthv_loudness,
        tension: settings.synthv_tension,
        breathiness: settings.synthv_breathiness,
        gender: settings.synthv_gender,
        tone_shift: settings.synthv_tone_shift,
        pitch_shift: settings.synthv_pitch_shift,
        key_shift: settings.synthv_key_shift,
    }
}

fn synthv_render_options(track: &Track) -> freeloid_engine_synthv::RenderOptions {
    freeloid_engine_synthv::RenderOptions {
        model_identity: track.engine_settings.synthv_model_identity.clone(),
        speaker: track.engine_settings.synthv_speaker.clone(),
    }
}

fn synthv_prepare_part(
    engine: &freeloid_engine_synthv::SynthEngine,
    project: &Project,
    track: &Track,
    part: &VoicePart,
) -> Result<freeloid_engine_synthv::PreparedPhrase, String> {
    for note in &part.notes {
        let vibrato = note.vibrato;
        let controls = freeloid_engine_synthv::SynthVNoteControls {
            pitch_curve: note
                .pitch_curve
                .iter()
                .map(|point| (point.x, point.y))
                .collect(),
            vibrato: [
                vibrato.length,
                vibrato.period,
                vibrato.depth,
                vibrato.fade_in,
                vibrato.fade_out,
                vibrato.shift,
                vibrato.drift,
                vibrato.vol_link,
            ],
        };
        freeloid_engine_synthv::validate_note_controls(&controls)
            .map_err(|error| format!("SynthV note {}: {error}", note.id))?;
    }
    let notes = part
        .notes
        .iter()
        .enumerate()
        .map(|(index, note)| {
            let start_tick = i64::from(note.position);
            let end_tick = start_tick.saturating_add(i64::from(note.duration));
            freeloid_engine_synthv::PhraseNoteInput {
                source_id: Some(index as u64 + 1),
                lyric: note.lyric.clone(),
                manual_phones: note.phoneme.clone(),
                start_tick,
                end_tick,
                pitch: note.tone,
                tuning_cents: note.tuning,
                pitch_seed: note.engine_settings.synthv_pitch_seed,
                expression_x: f64::from(note.engine_settings.synthv_expression_x),
                expression_y: f64::from(note.engine_settings.synthv_expression_y),
                vibrato_modulation: f64::from(note.engine_settings.synthv_vibrato_modulation),
                rap_tone: note.engine_settings.synthv_rap_tone.map(f64::from),
                rap_intonation: note.engine_settings.synthv_rap_intonation.map(f64::from),
                language_override: note.engine_settings.synthv_language_override.clone(),
                phoneset_override: note.engine_settings.synthv_phoneset_override.clone(),
                phoneme_overrides: note
                    .phoneme_overrides
                    .iter()
                    .map(|(index, override_)| {
                        (
                            *index,
                            freeloid_engine_synthv::PhonemeOverrideInput {
                                phoneme: override_.phoneme.clone(),
                                offset_ticks: override_.offset,
                            },
                        )
                    })
                    .collect(),
                pitch_curve: note
                    .pitch_curve
                    .iter()
                    .map(|point| freeloid_engine_synthv::PitchCurvePoint {
                        x: point.x,
                        y: point.y,
                    })
                    .collect(),
                snap_first: note.snap_first,
            }
        })
        .collect();
    let pitch_controls = part
        .engine_settings
        .synthv_pitch_controls
        .iter()
        .map(|control| match control {
            crate::model::SynthVPitchControl::Point { position, pitch } => {
                freeloid_engine_synthv::PitchControlInput::Point {
                    position_tick: i64::from(*position),
                    pitch: *pitch,
                }
            }
            crate::model::SynthVPitchControl::Curve {
                position,
                pitch,
                points,
            } => freeloid_engine_synthv::PitchControlInput::Curve {
                position_tick: i64::from(*position),
                pitch: *pitch,
                points: points
                    .iter()
                    .map(|(tick, value)| (i64::from(*tick), *value))
                    .collect(),
            },
        })
        .collect();
    let settings = synthv_track_settings(track);
    let input = freeloid_engine_synthv::PhrasePreparationInput {
        notes,
        selected_language: settings.language,
        phonemizer: Some(track.phonemizer.clone()),
        tempo_bpm: project.bpm,
        tempo_points: project
            .tempos
            .iter()
            .map(|(tick, bpm)| freeloid_engine_synthv::TempoPointInput {
                tick: i64::from(*tick),
                bpm: *bpm,
            })
            .collect(),
        style_weights: settings.style_weights,
        acoustic_seed: settings.acoustic_seed,
        pitch_seed: settings.pitch_seed,
        part_position_tick: i64::from(part.position),
        part_pitch_offset: part.engine_settings.synthv_pitch_offset,
        part_pitch_controls: pitch_controls,
        part_vibrato_envelope: part
            .engine_settings
            .synthv_vibrato_envelope
            .iter()
            .map(|(tick, value)| (i64::from(*tick), *value))
            .collect(),
        voice_parameters: freeloid_engine_synthv::VoiceParametersInput {
            loudness: settings.loudness,
            tension: settings.tension,
            breathiness: settings.breathiness,
            gender: settings.gender,
            tone_shift: settings.tone_shift,
            pitch_shift: settings.pitch_shift,
            key_shift: settings.key_shift,
        },
        visible_begin_tick: None,
        visible_end_tick: None,
    };
    engine
        .prepare_phrase(&input)
        .map_err(|error| format!("{error:#}"))
}

pub(super) struct SynthVPhraseSlice {
    pub phrase_id: Uuid,
    pub start_tick: i32,
    pub start_seconds: f64,
    pub range: std::ops::Range<usize>,
}

pub(super) fn synthv_phrase_slices(
    part: &VoicePart,
    axis: &TimeAxis,
    start_seconds: f64,
    source_rate: u32,
    total_samples: usize,
) -> Vec<SynthVPhraseSlice> {
    let ranges = synthv_phrase_ranges(&part.notes, part.position, axis);
    if ranges.is_empty() || total_samples == 0 {
        return Vec::new();
    }
    let mut offsets = Vec::with_capacity(ranges.len() + 1);
    offsets.push(0usize);
    for range in ranges.iter().skip(1) {
        let Some(note) = part.notes.get(range.start) else {
            continue;
        };
        let start_tick = part.position.saturating_add(note.position);
        let want_seconds = (axis.ms(start_tick as f64) / 1000.0
            - freeloid_engine_synthv::PHRASE_EDGE_SILENCE_SECONDS)
            .max(0.0);
        let previous = *offsets.last().unwrap_or(&0);
        let offset = (((want_seconds - start_seconds) * source_rate as f64).round() as i64)
            .clamp(previous as i64, total_samples as i64) as usize;
        offsets.push(offset);
    }
    if offsets.len() != ranges.len() {
        offsets.resize(ranges.len(), total_samples);
    }
    offsets.push(total_samples);
    ranges
        .into_iter()
        .zip(offsets.windows(2))
        .filter_map(|(range, window)| {
            let Some(first) = part.notes.get(range.start) else {
                return None;
            };
            if window[1] <= window[0] {
                return None;
            }
            Some(SynthVPhraseSlice {
                phrase_id: first.id,
                start_tick: part.position.saturating_add(first.position),
                start_seconds: start_seconds + window[0] as f64 / source_rate as f64,
                range: window[0]..window[1],
            })
        })
        .collect()
}

fn synthv_phrase_ranges(
    notes: &[Note],
    part_position: i32,
    axis: &TimeAxis,
) -> Vec<std::ops::Range<usize>> {
    let timing = notes
        .iter()
        .map(|note| freeloid_engine_synthv::PhraseTiming {
            start_seconds: axis.ms(part_position.saturating_add(note.position) as f64) / 1000.0,
            end_seconds: axis.ms(part_position.saturating_add(note.end()) as f64) / 1000.0,
        })
        .collect::<Vec<_>>();
    freeloid_engine_synthv::phrase_ranges(&timing)
}

/// Merges every part of a VOCALOID4 track into one engine timeline so that
/// the standalone engine's track-level planning, noise schedule, and CC curves
/// are reproduced exactly.
pub(crate) fn v4_merged_part(track: &Track) -> VoicePart {
    let mut notes = Vec::new();
    let mut cc = Vec::new();
    for part in &track.voice_parts {
        for (tick, id, value) in &part.engine_settings.v4_cc {
            cc.push((part.position.saturating_add(*tick), id.clone(), *value));
        }
        let part_style = &part.engine_settings.v4_style;
        for note in &part.notes {
            let mut merged_note = note.clone();
            merged_note.position = part.position.saturating_add(note.position);
            if !part_style.is_empty() {
                let mut style = part_style.clone();
                for (key, value) in &note.engine_settings.v4_style {
                    if let Some(slot) = style.iter_mut().find(|(k, _)| k == key) {
                        slot.1 = value.clone();
                    } else {
                        style.push((key.clone(), value.clone()));
                    }
                }
                merged_note.engine_settings.v4_style = style;
            }
            notes.push(merged_note);
        }
    }
    notes.sort_by_key(|note| note.position);
    cc.sort_by_key(|(tick, _, _)| *tick);
    VoicePart {
        name: track.name.clone(),
        position: 0,
        notes,
        engine_settings: crate::model::SynthVPartSettings {
            v4_cc: cc,
            ..Default::default()
        },
        ..Default::default()
    }
}

pub(crate) fn v4_tick_map(project: &Project, resolution: u32) -> freeloid_engine_v4::V4TickMap {
    let mut tempos = vec![(0.0, project.bpm)];
    for (&tick, &bpm) in &project.tempos {
        if tick > 0 && bpm.is_finite() && bpm > 0.0 {
            tempos.push((tick as f64, bpm));
        }
    }
    tempos.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    freeloid_engine_v4::V4TickMap {
        resolution: resolution.max(1),
        tempos,
    }
}

fn v4_prepare_phrase(
    engine: &freeloid_engine_v4::V4Engine,
    tick_map: &freeloid_engine_v4::V4TickMap,
    part: &VoicePart,
    notes: &[Note],
    preceding_notes: &[Note],
    selected_language: Option<&str>,
) -> Result<freeloid_engine_v4::PreparedPhrase, String> {
    let part_position = part.position;
    let part_style = part.engine_settings.v4_style.clone();
    let note_seconds = |tick: i32| tick_map.tick_to_sec(part_position.saturating_add(tick) as f64);
    let map_notes = |notes: &[Note]| {
        notes
            .iter()
            .enumerate()
            .map(|(index, note)| {
                let start_seconds = note_seconds(note.position);
                let end_seconds = note_seconds(note.end());
                let silence_before_seconds = index
                    .checked_sub(1)
                    .map(|previous| (start_seconds - note_seconds(notes[previous].end())).max(0.0))
                    .unwrap_or(0.0);
                let vibrato = note.vibrato;
                freeloid_engine_v4::PhraseNoteInput {
                    lyric: note.lyric.clone(),
                    manual_phones: note
                        .phoneme_overrides
                        .get(&0)
                        .and_then(|override_| override_.phoneme.clone())
                        .or_else(|| note.phoneme.clone())
                        .or_else(|| note.engine_settings.v4_phonemes.clone()),
                    start_seconds,
                    end_seconds,
                    silence_before_seconds,
                    pitch: note.tone,
                    tuning_cents: note.tuning,
                    velocity: note.engine_settings.v4_velocity.unwrap_or(64),
                    vibrato: [
                        vibrato.length,
                        vibrato.period,
                        vibrato.depth,
                        vibrato.fade_in,
                        vibrato.fade_out,
                        vibrato.shift,
                        vibrato.drift,
                        vibrato.vol_link,
                    ],
                    pitch_curve: note
                        .pitch_curve
                        .iter()
                        .enumerate()
                        .map(|(index, point)| {
                            let shape = match point.shape {
                                crate::model::PitchPointShape::InOut => 0,
                                crate::model::PitchPointShape::Linear => 1,
                                crate::model::PitchPointShape::In => 2,
                                crate::model::PitchPointShape::Out => 3,
                                crate::model::PitchPointShape::Spline => 4,
                            };
                            let y = if index == 0 && note.snap_first {
                                0.0
                            } else {
                                point.y
                            };
                            (point.x, y, shape)
                        })
                        .collect(),
                    note_style: note.engine_settings.v4_style.clone(),
                    part_style: part_style.clone(),
                    vib_dep: note.engine_settings.v4_vib_dep.clone(),
                    vib_rate: note.engine_settings.v4_vib_rate.clone(),
                    start_tick: i64::from(part_position.saturating_add(note.position)),
                    dur_ticks: u32::try_from(note.duration.max(1)).unwrap_or(u32::MAX),
                }
            })
            .collect::<Vec<_>>()
    };
    let inputs = map_notes(notes);
    let preceding = map_notes(preceding_notes);
    let cc_points = part
        .engine_settings
        .v4_cc
        .iter()
        .map(|(tick, id, value)| {
            (
                tick_map.tick_to_sec(part.position.saturating_add(*tick) as f64),
                id.clone(),
                *value,
            )
        })
        .collect::<Vec<_>>();
    engine
        .prepare_phrase_with_timeline(&inputs, &preceding, selected_language, &cc_points, tick_map)
        .map_err(|error| format!("{error:#}"))
}

fn v4_phrase_ranges(
    notes: &[Note],
    part_position: i32,
    axis: &TimeAxis,
) -> Vec<std::ops::Range<usize>> {
    let timing = notes
        .iter()
        .map(|note| freeloid_engine_v4::PhraseTiming {
            start_seconds: axis.ms(part_position.saturating_add(note.position) as f64) / 1000.0,
            end_seconds: axis.ms(part_position.saturating_add(note.end()) as f64) / 1000.0,
        })
        .collect::<Vec<_>>();
    freeloid_engine_v4::phrase_ranges(&timing)
}

fn v4_phrase_ranges_with_tick_map(
    notes: &[Note],
    part_position: i32,
    tick_map: &freeloid_engine_v4::V4TickMap,
) -> Vec<std::ops::Range<usize>> {
    let timing = notes
        .iter()
        .map(|note| freeloid_engine_v4::PhraseTiming {
            start_seconds: tick_map
                .tick_to_sec(part_position.saturating_add(note.position) as f64),
            end_seconds: tick_map.tick_to_sec(part_position.saturating_add(note.end()) as f64),
        })
        .collect::<Vec<_>>();
    freeloid_engine_v4::phrase_ranges(&timing)
}

#[derive(Clone, Debug)]
pub(super) struct V4PhraseBoundary {
    pub phrase_id: Uuid,
    pub start_tick: i32,
    pub end_tick: i32,
    pub source_start: usize,
}

pub(super) fn v4_phrase_boundaries(
    part: &VoicePart,
    tick_map: &freeloid_engine_v4::V4TickMap,
    engine_rate: u32,
) -> Vec<V4PhraseBoundary> {
    let ranges = v4_phrase_ranges_with_tick_map(&part.notes, part.position, tick_map);
    let mut boundaries = Vec::with_capacity(ranges.len());
    for (index, range) in ranges.into_iter().enumerate() {
        let Some(first) = part.notes.get(range.start) else {
            continue;
        };
        let Some(last) = part.notes.get(range.end.saturating_sub(1)) else {
            continue;
        };
        let start_tick = part.position.saturating_add(first.position);
        let end_tick = part.position.saturating_add(last.end());
        let source_start = if index == 0 {
            0
        } else {
            let start_ms = tick_map.tick_to_sec(start_tick as f64) * 1000.0;
            let boundary = freeloid_engine_v4::phrase_audio_origin(
                start_ms,
                engine_rate,
                engine_rate,
            )
            .output_start_frame as usize;
            let previous = boundaries
                .last()
                .map_or(0, |previous: &V4PhraseBoundary| previous.source_start);
            boundary.max(previous)
        };
        boundaries.push(V4PhraseBoundary {
            phrase_id: first.id,
            start_tick,
            end_tick,
            source_start,
        });
    }
    boundaries
}

fn v4_output_frame(source_frame: usize, engine_rate: u32, output_rate: u32) -> u64 {
    if output_rate == engine_rate {
        source_frame as u64
    } else {
        ((source_frame as f64 / engine_rate as f64) * output_rate as f64).round() as u64
    }
}

pub(super) struct V4PcmSlice {
    pub phrase_id: Uuid,
    pub start_tick: i32,
    pub start_frame: u64,
    pub end_frame: u64,
    pub samples: Arc<[[f32; 2]]>,
}

fn v4_resample_pcm(
    samples: &[f32],
    engine_rate: u32,
    output_rate: u32,
    frames: u64,
) -> Vec<[f32; 2]> {
    let ratio = engine_rate as f64 / output_rate as f64;
    let mut phase = 0.0f64;
    let mut out = Vec::with_capacity(frames as usize);
    for _ in 0..frames {
        let value = {
            let index = phase.floor() as usize;
            if index >= samples.len() {
                0.0f32
            } else {
                let next = (index + 1).min(samples.len() - 1);
                let fraction = (phase - index as f64) as f32;
                samples[index] * (1.0 - fraction) + samples[next] * fraction
            }
        };
        out.push([value, value]);
        phase += ratio;
    }
    out
}

pub(super) fn v4_slice_pcm(
    samples: &[f32],
    boundaries: &[V4PhraseBoundary],
    engine_rate: u32,
    output_rate: u32,
    full_duration_frames: u64,
) -> Vec<V4PcmSlice> {
    if boundaries.is_empty() {
        return Vec::new();
    }
    let resampled = (output_rate != engine_rate).then(|| {
        v4_resample_pcm(samples, engine_rate, output_rate, full_duration_frames)
    });
    let mut slices = Vec::with_capacity(boundaries.len());
    for (index, boundary) in boundaries.iter().enumerate() {
        let start_frame = v4_output_frame(boundary.source_start, engine_rate, output_rate)
            .min(full_duration_frames);
        let end_frame = boundaries
            .get(index + 1)
            .map(|next| v4_output_frame(next.source_start, engine_rate, output_rate))
            .unwrap_or(full_duration_frames)
            .min(full_duration_frames)
            .max(start_frame);
        let clip: Arc<[[f32; 2]]> = if let Some(resampled) = &resampled {
            let start = (start_frame as usize).min(resampled.len());
            let end = (end_frame as usize).min(resampled.len()).max(start);
            Arc::from(resampled[start..end].to_vec())
        } else {
            let start = (start_frame as usize).min(samples.len());
            let end = (end_frame as usize).min(samples.len()).max(start);
            Arc::from(
                samples[start..end]
                    .iter()
                    .map(|sample| [*sample, *sample])
                    .collect::<Vec<_>>(),
            )
        };
        slices.push(V4PcmSlice {
            phrase_id: boundary.phrase_id,
            start_tick: boundary.start_tick,
            start_frame,
            end_frame,
            samples: clip,
        });
    }
    slices
}

fn v6_prepare_phrase(
    engine: &freeloid_engine_v6::V6Engine,
    notes: &[Note],
    preceding_notes: &[Note],
    part_position: i32,
    axis: &TimeAxis,
    selected_language: Option<&str>,
) -> Result<freeloid_engine_v6::PreparedPhrase, String> {
    let note_seconds = |tick: i32| axis.ms(part_position.saturating_add(tick) as f64) / 1000.0;
    let map_notes = |notes: &[Note]| {
        notes
            .iter()
            .enumerate()
            .map(|(index, note)| {
                let start_seconds = note_seconds(note.position);
                let end_seconds = note_seconds(note.end());
                let silence_before_seconds = index
                    .checked_sub(1)
                    .map(|previous| (start_seconds - note_seconds(notes[previous].end())).max(0.0))
                    .unwrap_or(0.0);
                freeloid_engine_v6::PhraseNoteInput {
                    lyric: note.lyric.clone(),
                    manual_phones: note
                        .phoneme_overrides
                        .get(&0)
                        .and_then(|override_| override_.phoneme.clone())
                        .or_else(|| note.phoneme.clone()),
                    start_seconds,
                    end_seconds,
                    silence_before_seconds,
                    pitch: (note.tone + note.tuning / 100).clamp(0, 127),
                }
            })
            .collect::<Vec<_>>()
    };
    let inputs = map_notes(notes);
    let preceding = map_notes(preceding_notes);
    engine
        .prepare_phrase_with_language(&inputs, &preceding, selected_language)
        .map_err(|error| format!("{error:#}"))
}

fn v6_phrase_ranges(
    notes: &[Note],
    part_position: i32,
    axis: &TimeAxis,
) -> Vec<std::ops::Range<usize>> {
    let timing = notes
        .iter()
        .map(|note| freeloid_engine_v6::PhraseTiming {
            start_seconds: axis.ms(part_position.saturating_add(note.position) as f64) / 1000.0,
            end_seconds: axis.ms(part_position.saturating_add(note.end()) as f64) / 1000.0,
        })
        .collect::<Vec<_>>();
    freeloid_engine_v6::phrase_ranges(&timing)
}

fn v7_prepare_phrase(
    engine: &freeloid_engine_v7::V7Engine,
    notes: &[Note],
    preceding_notes: &[Note],
    part_position: i32,
    axis: &TimeAxis,
    selected_language: Option<&str>,
) -> Result<freeloid_engine_v7::PreparedPhrase, String> {
    let note_seconds = |tick: i32| axis.ms(part_position.saturating_add(tick) as f64) / 1000.0;
    let map_notes = |notes: &[Note]| {
        notes
            .iter()
            .enumerate()
            .map(|(index, note)| {
                let start_seconds = note_seconds(note.position);
                let end_seconds = note_seconds(note.end());
                let silence_before_seconds = index
                    .checked_sub(1)
                    .map(|previous| (start_seconds - note_seconds(notes[previous].end())).max(0.0))
                    .unwrap_or(0.0);
                freeloid_engine_v7::PhraseNoteInput {
                    lyric: note.lyric.clone(),
                    manual_phones: note
                        .phoneme_overrides
                        .get(&0)
                        .and_then(|override_| override_.phoneme.clone())
                        .or_else(|| note.phoneme.clone()),
                    start_seconds,
                    end_seconds,
                    silence_before_seconds,
                    pitch: (note.tone + note.tuning / 100).clamp(0, 127),
                }
            })
            .collect::<Vec<_>>()
    };
    let inputs = map_notes(notes);
    let preceding = map_notes(preceding_notes);
    engine
        .prepare_phrase_with_language(&inputs, &preceding, selected_language)
        .map_err(|error| format!("{error:#}"))
}

fn v7_phrase_ranges(
    notes: &[Note],
    part_position: i32,
    axis: &TimeAxis,
) -> Vec<std::ops::Range<usize>> {
    let timing = notes
        .iter()
        .map(|note| freeloid_engine_v7::PhraseTiming {
            start_seconds: axis.ms(part_position.saturating_add(note.position) as f64) / 1000.0,
            end_seconds: axis.ms(part_position.saturating_add(note.end()) as f64) / 1000.0,
        })
        .collect::<Vec<_>>();
    freeloid_engine_v7::phrase_ranges(&timing)
}

fn utau_phrase_ranges(
    notes: &[Note],
    part_position: i32,
    axis: &TimeAxis,
) -> Vec<std::ops::Range<usize>> {
    let timing = notes
        .iter()
        .map(|note| freeloid_engine_utau::worldline::PhraseTiming {
            start_ms: axis.ms(part_position.saturating_add(note.position) as f64),
            end_ms: axis.ms(part_position.saturating_add(note.end()) as f64),
        })
        .collect::<Vec<_>>();
    freeloid_engine_utau::worldline::phrase_ranges(&timing)
}

fn utau_render_barriers(project: &Project, sample_rate: u32) -> Vec<RenderBarrier> {
    let axis = project.axis();
    let lead_frames = (sample_rate as f64 * 0.5).round() as u64;
    let tail_frames = (sample_rate as f64 * 0.1).round() as u64;
    let mut barriers = Vec::new();
    for (track_index, track) in project.tracks.iter().enumerate() {
        if crate::engine::backend(&track.engine_id) != Ok(crate::engine::Backend::Utau)
            || track.voicebank_path.is_none()
        {
            continue;
        }
        for part in &track.voice_parts {
            for range in utau_phrase_ranges(&part.notes, part.position, &axis) {
                let Some(first) = part.notes.get(range.start) else {
                    continue;
                };
                let Some(last) = part.notes.get(range.end.saturating_sub(1)) else {
                    continue;
                };
                let start_tick = part.position.saturating_add(first.position);
                let start_frame = axis
                    .frame(start_tick, sample_rate)
                    .saturating_sub(lead_frames);
                let end_tick = part.position.saturating_add(last.end());
                let end_frame = axis
                    .frame(end_tick, sample_rate)
                    .saturating_add(tail_frames);
                if end_frame > start_frame {
                    barriers.push(RenderBarrier {
                        phrase_id: first.id,
                        track_index,
                        start_tick,
                        start_frame,
                        end_frame,
                        ready: Arc::new(AtomicBool::new(false)),
                        track_mix: None,
                    });
                }
            }
        }
    }
    barriers.sort_by_key(|barrier| barrier.start_frame);
    barriers
}

fn cache_utau_phrase(key: render_hash::RenderKey, voices: Arc<[Voice]>) {
    if let Ok(mut cache) = utau_phrase_cache().lock() {
        let bytes = voices
            .iter()
            .filter_map(|voice| voice.audio.as_ref())
            .map(|audio| audio.samples.len() * std::mem::size_of::<[f32; 2]>())
            .sum::<usize>();
        if bytes <= UTAU_CACHE_BYTES {
            if let Some(previous) = cache.entries.remove(&key) {
                let previous_bytes = previous
                    .iter()
                    .filter_map(|voice| voice.audio.as_ref())
                    .map(|audio| audio.samples.len() * std::mem::size_of::<[f32; 2]>())
                    .sum::<usize>();
                cache.bytes = cache.bytes.saturating_sub(previous_bytes);
                cache.order.retain(|(entry, _)| *entry != key);
            }
            cache.entries.insert(key, Arc::clone(&voices));
            cache.order.push_back((key, bytes));
            cache.bytes += bytes;
        }
        while cache.bytes > UTAU_CACHE_BYTES || cache.entries.len() > UTAU_CACHE_ENTRIES {
            if let Some((oldest, oldest_bytes)) = cache.order.pop_front() {
                cache.entries.remove(&oldest);
                cache.bytes = cache.bytes.saturating_sub(oldest_bytes);
            }
        }
    }
}

fn render_or_get_utau_phrase(
    project: &Project,
    track_index: usize,
    part_index: usize,
    note_range: std::ops::Range<usize>,
    sample_rate: u32,
    voicebank_cache: &freeloid_engine_utau::VoicebankCache,
) -> Result<Vec<Voice>, String> {
    let track = project.tracks.get(track_index).ok_or_else(|| {
        tr!(
            "audio.utau_track_unavailable",
            "UTAU phrase track is unavailable"
        )
    })?;
    let part = track.voice_parts.get(part_index).ok_or_else(|| {
        tr!(
            "audio.utau_part_unavailable",
            "UTAU phrase part is unavailable"
        )
    })?;
    let notes = part.notes.get(note_range.clone()).ok_or_else(|| {
        tr!(
            "audio.utau_note_range_unavailable",
            "UTAU phrase note range is out of bounds"
        )
    })?;
    let audible = TrackMix::new(track, project.tracks.iter().any(|candidate| candidate.solo));
    let key = render_hash::utau_phrase_render_key(project, track, part, notes, UTAU_RENDER_RATE);
    let render_lock = {
        let mut cache = utau_phrase_cache().lock().map_err(|_| {
            tr!(
                "audio.utau_cache_unavailable",
                "UTAU phrase cache is unavailable"
            )
        })?;
        cache.render_locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = cache
            .render_locks
            .get(&key)
            .and_then(std::sync::Weak::upgrade)
            .unwrap_or_else(|| Arc::new(Mutex::new(())));
        cache.render_locks.insert(key, Arc::downgrade(&lock));
        lock
    };
    let _render_guard = render_lock.lock().map_err(|_| {
        tr!(
            "audio.utau_renderer_unavailable",
            "UTAU phrase renderer is unavailable"
        )
    })?;
    let cached = {
        let mut cache = utau_phrase_cache().lock().map_err(|_| {
            tr!(
                "audio.utau_cache_unavailable",
                "UTAU phrase cache is unavailable"
            )
        })?;
        let cached = cache.entries.get(&key).cloned();
        if cached.is_some()
            && let Some(index) = cache.order.iter().position(|(entry, _)| *entry == key)
            && let Some(entry) = cache.order.remove(index)
        {
            cache.order.push_back(entry);
        }
        cached
    };
    let mut voices = if let Some(cached) = cached {
        cached.as_ref().to_vec()
    } else {
        let mut voices = prepare_utau_phrase_voices(
            project,
            track_index,
            part_index,
            note_range,
            UTAU_RENDER_RATE,
            voicebank_cache,
        )?;
        for voice in &mut voices {
            voice.track_mix = None;
        }
        cache_utau_phrase(key, Arc::from(voices.clone()));
        voices
    };
    let (left_gain, right_gain) = pan_gains(track.pan);
    for voice in &mut voices {
        voice.retime(UTAU_RENDER_RATE, sample_rate);
        voice.volume = track.volume.max(0.);
        voice.left_gain = left_gain;
        voice.right_gain = right_gain;
        voice.track_mix = Some(Arc::clone(&audible));
    }
    Ok(voices)
}

fn render_utau_live(
    project: &Project,
    sample_rate: u32,
    track_mix: &[Arc<TrackMix>],
    live: &Mutex<Vec<QueuedVoice>>,
    barriers: &[RenderBarrier],
    cancelled: &AtomicBool,
    start_frame: u64,
    render_error: &Mutex<Option<String>>,
) {
    let axis = project.axis();
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for track_index in 0..project.tracks.len() {
            let Some(track) = project.tracks.get(track_index) else {
                continue;
            };
            if crate::engine::backend(&track.engine_id) != Ok(crate::engine::Backend::Utau)
                || track.voicebank_path.is_none()
            {
                continue;
            }
            let voice_parts = track.voice_parts.clone();
            let axis = axis.clone();
            let project = project.clone();
            let track_mix = track_mix.to_vec();
            let barriers = barriers.to_vec();
            let render_error = render_error;
            workers.push(scope.spawn(move || {
                let utau_voicebank_cache = freeloid_engine_utau::VoicebankCache::new();
                let mut phrases = Vec::new();
                for (part_index, part) in voice_parts.iter().enumerate() {
                    for range in utau_phrase_ranges(&part.notes, part.position, &axis) {
                        let first = &part.notes[range.start];
                        let last = &part.notes[range.end - 1];
                        let start_tick = part.position.saturating_add(first.position);
                        let end_tick = part.position.saturating_add(last.end());
                        let phrase_start = axis.frame(start_tick, sample_rate);
                        let phrase_end = axis.frame(end_tick, sample_rate);
                        let is_past = phrase_end <= start_frame;
                        phrases.push((is_past, phrase_start, part_index, range));
                    }
                }
                phrases.sort_by_key(|(is_past, phrase_start, part_index, _)| {
                    (
                        *is_past,
                        if *is_past {
                            u64::MAX - *phrase_start
                        } else {
                            *phrase_start
                        },
                        *part_index,
                    )
                });
                for (_, _, part_index, range) in phrases {
                    let part = &voice_parts[part_index];
                    if cancelled.load(Ordering::Relaxed) {
                        return;
                    }
                    let Some(first) = part.notes.get(range.start) else {
                        continue;
                    };
                    let phrase_id = first.id;
                    let barrier = barriers.iter().find(|barrier| {
                        barrier.track_index == track_index && barrier.phrase_id == phrase_id
                    });
                    let rendered = match render_or_get_utau_phrase(
                        &project,
                        track_index,
                        part_index,
                        range,
                        sample_rate,
                        &utau_voicebank_cache,
                    ) {
                        Ok(voices) => voices,
                        Err(error) => {
                            if let Ok(mut render_error) = render_error.lock() {
                                render_error.get_or_insert(error);
                            }
                            Vec::new()
                        }
                    };
                    if cancelled.load(Ordering::Relaxed) {
                        return;
                    }
                    if rendered.is_empty() {
                        if let Some(barrier) = barrier {
                            barrier.ready.store(true, Ordering::Release);
                        }
                        continue;
                    }
                    if let Ok(mut pending) = live.lock() {
                        let last = rendered.len().saturating_sub(1);
                        for (index, mut voice) in rendered.into_iter().enumerate() {
                            voice.track_mix = track_mix.get(track_index).cloned();
                            if voice.start_frame < start_frame {
                                voice.phase = start_frame.saturating_sub(voice.start_frame) as f64
                                    * voice.sample_rate_ratio;
                            }
                            pending.push(QueuedVoice {
                                voice,
                                ready: (index == last)
                                    .then(|| barrier.map(|barrier| Arc::clone(&barrier.ready)))
                                    .flatten(),
                            });
                        }
                    }
                }
            }));
        }
        for worker in workers {
            let _ = worker.join();
        }
    });
}

fn native_render_barriers(project: &Project, sample_rate: u32) -> Vec<RenderBarrier> {
    let axis = project.axis();
    let mut barriers = Vec::new();
    for (track_index, track) in project.tracks.iter().enumerate() {
        let backend = crate::engine::backend(&track.engine_id);
        if !matches!(
            backend,
            Ok(crate::engine::Backend::SynthV
                | crate::engine::Backend::V4
                | crate::engine::Backend::V6
                | crate::engine::Backend::V7)
        ) || track.voicebank_path.is_none()
        {
            continue;
        }
        if backend == Ok(crate::engine::Backend::V4) {
            let merged = v4_merged_part(track);
            if merged.notes.is_empty() {
                continue;
            }
            let tick_map =
                v4_tick_map(project, track.engine_settings.v4_resolution.unwrap_or(480));
            let boundaries =
                v4_phrase_boundaries(&merged, &tick_map, freeloid_engine_v4::SAMPLE_RATE);
            for boundary in boundaries {
                let start_frame = v4_output_frame(
                    boundary.source_start,
                    freeloid_engine_v4::SAMPLE_RATE,
                    sample_rate,
                );
                let end_frame = freeloid_engine_v4::phrase_barrier_end_frame(
                    axis.frame(boundary.end_tick, sample_rate),
                    sample_rate,
                );
                if end_frame > start_frame {
                    barriers.push(RenderBarrier {
                        phrase_id: boundary.phrase_id,
                        track_index,
                        start_tick: boundary.start_tick,
                        start_frame,
                        end_frame,
                        ready: Arc::new(AtomicBool::new(false)),
                        track_mix: None,
                    });
                }
            }
            continue;
        }
        for part in &track.voice_parts {
            let ranges = match backend {
                Ok(crate::engine::Backend::SynthV) => {
                    synthv_phrase_ranges(&part.notes, part.position, &axis)
                }
                Ok(crate::engine::Backend::V4) => {
                    v4_phrase_ranges(&part.notes, part.position, &axis)
                }
                Ok(crate::engine::Backend::V6) => {
                    v6_phrase_ranges(&part.notes, part.position, &axis)
                }
                Ok(crate::engine::Backend::V7) => {
                    v7_phrase_ranges(&part.notes, part.position, &axis)
                }
                _ => continue,
            };
            for range in ranges {
                let Some(first) = part.notes.get(range.start) else {
                    continue;
                };
                let Some(last) = part.notes.get(range.end.saturating_sub(1)) else {
                    continue;
                };
                let start_tick = part.position.saturating_add(first.position);
                let end_tick = part.position.saturating_add(last.end());
                let start_ms = axis.ms(start_tick as f64);
                let (start_frame, end_frame) = match backend {
                    Ok(crate::engine::Backend::SynthV) => (
                        freeloid_engine_synthv::phrase_audio_origin(
                            start_ms,
                            sample_rate,
                            sample_rate,
                        )
                        .output_start_frame,
                        freeloid_engine_synthv::phrase_barrier_end_frame(
                            axis.frame(end_tick, sample_rate),
                            sample_rate,
                        ),
                    ),
                    Ok(crate::engine::Backend::V4) => (
                        0,
                        freeloid_engine_v4::phrase_barrier_end_frame(
                            axis.frame(end_tick, sample_rate),
                            sample_rate,
                        ),
                    ),
                    Ok(crate::engine::Backend::V6) => (
                        freeloid_engine_v6::phrase_audio_origin(start_ms, sample_rate, sample_rate)
                            .output_start_frame,
                        freeloid_engine_v6::phrase_barrier_end_frame(
                            axis.frame(end_tick, sample_rate),
                            sample_rate,
                        ),
                    ),
                    Ok(crate::engine::Backend::V7) => (
                        freeloid_engine_v7::phrase_audio_origin(start_ms, sample_rate, sample_rate)
                            .output_start_frame,
                        freeloid_engine_v7::phrase_barrier_end_frame(
                            axis.frame(end_tick, sample_rate),
                            sample_rate,
                        ),
                    ),
                    _ => continue,
                };
                if end_frame > start_frame {
                    barriers.push(RenderBarrier {
                        phrase_id: first.id,
                        track_index,
                        start_tick,
                        start_frame,
                        end_frame,
                        ready: Arc::new(AtomicBool::new(false)),
                        track_mix: None,
                    });
                }
            }
        }
    }
    barriers.sort_by_key(|barrier| barrier.start_frame);
    barriers
}

fn render_frame_ready(barriers: &[RenderBarrier], frame: u64) -> bool {
    barriers.iter().all(|barrier| {
        barrier
            .track_mix
            .as_ref()
            .is_some_and(|mix| !mix.audible.load(Ordering::Relaxed))
            || frame < barrier.start_frame
            || frame >= barrier.end_frame
            || barrier.ready.load(Ordering::Acquire)
    })
}

/// Renders each SynthV track on its own worker and publishes phrases as soon
/// as they are ready, so one slow track does not hold the others back.
fn emit_synthv_slice(
    sender: &std::sync::mpsc::Sender<SynthVRenderUpdate>,
    track_index: usize,
    track: &Track,
    slice: &SynthVPhraseSlice,
    sample_rate: u32,
    samples: &[f32],
) {
    let samples: Arc<[[f32; 2]]> = samples
        .iter()
        .map(|sample| [*sample, *sample])
        .collect::<Vec<_>>()
        .into();
    let _ = sender.send(SynthVRenderUpdate::Phrase(SynthVRenderedPhrase {
        phrase_id: slice.phrase_id,
        track_index,
        start_tick: slice.start_tick,
        sample_rate,
        samples,
        volume: track.volume,
        pan: track.pan,
        start_seconds: Some(slice.start_seconds),
    }));
}

pub fn render_synthv(
    project: &Project,
    cancelled: &AtomicBool,
    updates: std::sync::mpsc::Sender<SynthVRenderUpdate>,
) -> Result<(), String> {
    let axis = project.axis();
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for (track_index, track) in project.tracks.iter().enumerate() {
            if crate::engine::backend(&track.engine_id)? != crate::engine::Backend::SynthV {
                continue;
            }
            let Some(path) = track.voicebank_path.as_deref() else {
                continue;
            };
            let sender = updates.clone();
            let axis = axis.clone();
            workers.push(scope.spawn(move || -> Result<(), String> {
                let model_path = PathBuf::from(path);
                let engine = load_synthv_engine(&model_path)?;
                let options = synthv_render_options(track);
                for part in &track.voice_parts {
                    if part.notes.is_empty() {
                        continue;
                    }
                    if cancelled.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    let prepared = synthv_prepare_part(&engine, project, track, part)?;
                    let mut slice_list: Vec<SynthVPhraseSlice> = Vec::new();
                    let mut buffer: Vec<f32> = Vec::new();
                    let mut next_slice = 0usize;
                    let mut ready_end = 0usize;
                    let mut streamed_sample_rate = 48_000u32;
                    let rendered = engine
                        .render_live_phrase_streaming(&prepared, &options, |event| {
                            if cancelled.load(Ordering::Relaxed) {
                                return;
                            }
                            match event {
                                freeloid_engine_synthv::StreamEvent::Start(info) => {
                                    streamed_sample_rate = info.sample_rate;
                                    buffer.resize(info.samples, 0.0);
                                    slice_list = synthv_phrase_slices(
                                        part,
                                        &axis,
                                        info.start_seconds,
                                        info.sample_rate,
                                        info.samples,
                                    );
                                }
                                freeloid_engine_synthv::StreamEvent::Chunk(chunk) => {
                                    let skip = chunk.offset.saturating_neg() as usize;
                                    if skip >= chunk.samples.len() {
                                        return;
                                    }
                                    let start = chunk.offset.max(0) as usize;
                                    if start >= buffer.len() {
                                        return;
                                    }
                                    let available =
                                        (chunk.samples.len() - skip).min(buffer.len() - start);
                                    buffer[start..start + available]
                                        .copy_from_slice(&chunk.samples[skip..skip + available]);
                                    ready_end = ready_end.max(start + available);
                                    while next_slice < slice_list.len()
                                        && slice_list[next_slice].range.end <= ready_end
                                    {
                                        let slice = &slice_list[next_slice];
                                        emit_synthv_slice(
                                            &sender,
                                            track_index,
                                            track,
                                            slice,
                                            streamed_sample_rate,
                                            &buffer[slice.range.clone()],
                                        );
                                        next_slice += 1;
                                    }
                                }
                            }
                        })
                        .map_err(|error| format!("{error:#}"))?;
                    if cancelled.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    if slice_list.is_empty() {
                        slice_list = synthv_phrase_slices(
                            part,
                            &axis,
                            rendered.start_seconds,
                            rendered.sample_rate,
                            rendered.samples.len(),
                        );
                    }
                    // Publish any slices not completed by streamed blocks using the
                    // exact final render (also covers cached phrases).
                    for slice in slice_list.iter().skip(next_slice) {
                        emit_synthv_slice(
                            &sender,
                            track_index,
                            track,
                            slice,
                            rendered.sample_rate,
                            &rendered.samples[slice.range.clone()],
                        );
                    }
                }
                Ok(())
            }));
        }
        for worker in workers {
            worker.join().map_err(|_| {
                tr!(
                    "audio.synthv_track_renderer_panicked",
                    "SynthV track renderer panicked"
                )
            })??;
        }
        Ok(())
    })
}

/// Renders each VOCALOID4 track on its own worker and publishes phrases as
/// soon as they are ready, mirroring the SynthV live phrase path.
pub fn render_v4(
    project: &Project,
    cancelled: &AtomicBool,
    updates: std::sync::mpsc::Sender<SynthVRenderUpdate>,
) -> Result<(), String> {
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for (track_index, track) in project.tracks.iter().enumerate() {
            if crate::engine::backend(&track.engine_id)? != crate::engine::Backend::V4 {
                continue;
            }
            let Some(path) = track.voicebank_path.as_deref() else {
                continue;
            };
            let sender = updates.clone();
            workers.push(scope.spawn(move || -> Result<(), String> {
                let engine = load_v4_engine(Path::new(path))?;
                let language = track.engine_settings.v4_language.as_deref();
                let tick_map =
                    v4_tick_map(project, track.engine_settings.v4_resolution.unwrap_or(480));
                let part = v4_merged_part(track);
                if part.notes.is_empty() {
                    return Ok(());
                }
                if cancelled.load(Ordering::Relaxed) {
                    return Ok(());
                }
                let prepared =
                    v4_prepare_phrase(&engine, &tick_map, &part, &part.notes, &[], language)?;
                let rendered = engine
                    .render_live_prepared_phrase(&prepared)
                    .map_err(|error| format!("{error:#}"))?;
                if cancelled.load(Ordering::Relaxed) {
                    return Ok(());
                }
                let boundaries = v4_phrase_boundaries(&part, &tick_map, rendered.sample_rate);
                let full_duration = rendered.samples.len() as u64;
                let slices = v4_slice_pcm(
                    &rendered.samples,
                    &boundaries,
                    rendered.sample_rate,
                    rendered.sample_rate,
                    full_duration,
                );
                for slice in slices {
                    if cancelled.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    let _ = sender.send(SynthVRenderUpdate::Phrase(SynthVRenderedPhrase {
                        phrase_id: slice.phrase_id,
                        track_index,
                        start_tick: slice.start_tick,
                        sample_rate: rendered.sample_rate,
                        samples: slice.samples,
                        volume: track.volume,
                        pan: track.pan,
                        start_seconds: Some(
                            slice.start_frame as f64 / rendered.sample_rate as f64,
                        ),
                    }));
                }
                Ok(())
            }));
        }
        for worker in workers {
            worker.join().map_err(|_| {
                tr!(
                    "audio.v4_track_renderer_panicked",
                    "VOCALOID4 track renderer panicked"
                )
            })??;
        }
        Ok(())
    })
}

/// Renders each VOCALOID6 track on its own worker and publishes phrases as
/// soon as they are ready, mirroring the SynthV live phrase path.
pub fn render_v6(
    project: &Project,
    cancelled: &AtomicBool,
    updates: std::sync::mpsc::Sender<SynthVRenderUpdate>,
) -> Result<(), String> {
    let axis = project.axis();
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for (track_index, track) in project.tracks.iter().enumerate() {
            if crate::engine::backend(&track.engine_id)? != crate::engine::Backend::V6 {
                continue;
            }
            let Some(path) = track.voicebank_path.as_deref() else {
                continue;
            };
            let sender = updates.clone();
            let axis = axis.clone();
            workers.push(scope.spawn(move || -> Result<(), String> {
                let engine = load_v6_engine(Path::new(path), v6_track_speaker(track))?;
                let language = track.engine_settings.v6_language.as_deref();
                for part in &track.voice_parts {
                    for range in v6_phrase_ranges(&part.notes, part.position, &axis) {
                        if cancelled.load(Ordering::Relaxed) {
                            return Ok(());
                        }
                        let notes = &part.notes[range.clone()];
                        if notes.is_empty() {
                            continue;
                        }
                        let prepared = v6_prepare_phrase(
                            &engine,
                            notes,
                            &part.notes[..range.start],
                            part.position,
                            &axis,
                            language,
                        )?;
                        let request = prepared.notes;
                        let rendered = engine
                            .render_live_phrase(&request)
                            .map_err(|error| format!("{error:#}"))?;
                        if cancelled.load(Ordering::Relaxed) {
                            return Ok(());
                        }
                        let start_tick = part.position.saturating_add(notes[0].position);
                        let _ = sender.send(SynthVRenderUpdate::Phrase(SynthVRenderedPhrase {
                            phrase_id: notes[0].id,
                            track_index,
                            start_tick,
                            sample_rate: rendered.sample_rate,
                            samples: rendered
                                .samples
                                .iter()
                                .map(|sample| [*sample, *sample])
                                .collect::<Vec<_>>()
                                .into(),
                            volume: track.volume,
                            pan: track.pan,
                            start_seconds: None,
                        }));
                    }
                }
                Ok(())
            }));
        }
        for worker in workers {
            worker.join().map_err(|_| {
                tr!(
                    "audio.v6_track_renderer_panicked",
                    "VOCALOID6 track renderer panicked"
                )
            })??;
        }
        Ok(())
    })
}

/// Renders each VOCALOID7 track on its own worker and publishes phrases as
/// soon as they are ready, mirroring the SynthV live phrase path.
pub fn render_v7(
    project: &Project,
    cancelled: &AtomicBool,
    updates: std::sync::mpsc::Sender<SynthVRenderUpdate>,
) -> Result<(), String> {
    let axis = project.axis();
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for (track_index, track) in project.tracks.iter().enumerate() {
            if crate::engine::backend(&track.engine_id)? != crate::engine::Backend::V7 {
                continue;
            }
            let Some(path) = track.voicebank_path.as_deref() else {
                continue;
            };
            let sender = updates.clone();
            let axis = axis.clone();
            workers.push(scope.spawn(move || -> Result<(), String> {
                let engine = load_v7_engine(
                    Path::new(path),
                    v7_track_speaker(track),
                    v7_track_voice_type(track),
                )?;
                let language = track.engine_settings.v7_language.as_deref();
                for part in &track.voice_parts {
                    for range in v7_phrase_ranges(&part.notes, part.position, &axis) {
                        if cancelled.load(Ordering::Relaxed) {
                            return Ok(());
                        }
                        let notes = &part.notes[range.clone()];
                        if notes.is_empty() {
                            continue;
                        }
                        let prepared = v7_prepare_phrase(
                            &engine,
                            notes,
                            &part.notes[..range.start],
                            part.position,
                            &axis,
                            language,
                        )?;
                        let request = prepared.notes;
                        let rendered = engine
                            .render_live_phrase(&request)
                            .map_err(|error| format!("{error:#}"))?;
                        if cancelled.load(Ordering::Relaxed) {
                            return Ok(());
                        }
                        let start_tick = part.position.saturating_add(notes[0].position);
                        let _ = sender.send(SynthVRenderUpdate::Phrase(SynthVRenderedPhrase {
                            phrase_id: notes[0].id,
                            track_index,
                            start_tick,
                            sample_rate: rendered.sample_rate,
                            samples: rendered
                                .samples
                                .iter()
                                .map(|sample| [*sample, *sample])
                                .collect::<Vec<_>>()
                                .into(),
                            volume: track.volume,
                            pan: track.pan,
                            start_seconds: None,
                        }));
                    }
                }
                Ok(())
            }));
        }
        for worker in workers {
            worker.join().map_err(|_| {
                tr!(
                    "audio.v7_track_renderer_panicked",
                    "VOCALOID7 track renderer panicked"
                )
            })??;
        }
        Ok(())
    })
}

/// Renders all native phrase engines (SynthV, VOCALOID4, VOCALOID6 and VOCALOID7) concurrently.
pub fn render_native_phrases(
    project: &Project,
    cancelled: &AtomicBool,
    updates: std::sync::mpsc::Sender<SynthVRenderUpdate>,
) -> Result<(), String> {
    let has_synthv = project.tracks.iter().any(|track| {
        crate::engine::backend(&track.engine_id) == Ok(crate::engine::Backend::SynthV)
    });
    let has_v4 = project
        .tracks
        .iter()
        .any(|track| crate::engine::backend(&track.engine_id) == Ok(crate::engine::Backend::V4));
    let has_v6 = project
        .tracks
        .iter()
        .any(|track| crate::engine::backend(&track.engine_id) == Ok(crate::engine::Backend::V6));
    let has_v7 = project
        .tracks
        .iter()
        .any(|track| crate::engine::backend(&track.engine_id) == Ok(crate::engine::Backend::V7));
    if !has_synthv && !has_v4 && !has_v6 && !has_v7 {
        return Ok(());
    }
    std::thread::scope(|scope| {
        let updates_synthv = updates.clone();
        let updates_v4 = updates.clone();
        let updates_v6 = updates.clone();
        let updates_v7 = updates;
        let synthv_worker = has_synthv
            .then(|| scope.spawn(move || render_synthv(project, cancelled, updates_synthv)));
        let v4_worker =
            has_v4.then(|| scope.spawn(move || render_v4(project, cancelled, updates_v4)));
        let v6_worker =
            has_v6.then(|| scope.spawn(move || render_v6(project, cancelled, updates_v6)));
        let v7_worker =
            has_v7.then(|| scope.spawn(move || render_v7(project, cancelled, updates_v7)));
        if let Some(worker) = synthv_worker {
            worker
                .join()
                .map_err(|_| tr!("audio.synthv_renderer_panicked", "SynthV renderer panicked"))??;
        }
        if let Some(worker) = v4_worker {
            worker
                .join()
                .map_err(|_| tr!("audio.v4_renderer_panicked", "VOCALOID4 renderer panicked"))??;
        }
        if let Some(worker) = v6_worker {
            worker
                .join()
                .map_err(|_| tr!("audio.v6_renderer_panicked", "VOCALOID6 renderer panicked"))??;
        }
        if let Some(worker) = v7_worker {
            worker
                .join()
                .map_err(|_| tr!("audio.v7_renderer_panicked", "VOCALOID7 renderer panicked"))??;
        }
        Ok(())
    })
}

#[cfg(test)]
pub(crate) fn synthv_lyric_phones(
    lyric: &str,
    sets: &[freeloid_engine_synthv::phones::PhoneSet],
) -> Result<Vec<String>, String> {
    let set = sets
        .iter()
        .find(|set| set.name.to_lowercase().contains("japanese"))
        .or_else(|| (sets.len() == 1).then(|| &sets[0]))
        .ok_or_else(|| {
            tr!(
                "audio.synthv_no_japanese_phones",
                "SynthV voice has no unambiguous Japanese phoneme set"
            )
        })?;
    let lyric = lyric.trim();
    if lyric.is_empty() {
        return Err(tr!(
            "audio.synthv_empty_lyric",
            "SynthV note lyric is empty"
        ));
    }
    let explicit: Vec<String> = lyric.split_whitespace().map(str::to_owned).collect();
    if explicit.len() > 1 {
        for phone in &explicit {
            set.index(phone).map_err(|error| error.to_string())?;
        }
        return Ok(explicit);
    }
    if set.index(lyric).is_ok() {
        return Ok(vec![lyric.to_owned()]);
    }
    freeloid_engine_synthv::phonemizer::japanese_phones(lyric, set)
        .map_err(|error| error.to_string())
}

fn next_frame(
    voices: &mut [Voice],
    active_cursor: &mut usize,
    frame: u64,
    end_frame: u64,
    sample_rate: u32,
    playing: &AtomicBool,
) -> [f32; 2] {
    if frame >= end_frame {
        playing.store(false, Ordering::Relaxed);
        return [0.0, 0.0];
    }
    while *active_cursor < voices.len() && voices[*active_cursor].end_frame <= frame {
        *active_cursor += 1;
    }
    let mut left = 0.0_f32;
    let mut right = 0.0_f32;
    let mut synthv_left = 0.0_f32;
    let mut synthv_right = 0.0_f32;
    for voice in &mut voices[*active_cursor..] {
        if voice.start_frame > frame {
            break;
        }
        if frame >= voice.end_frame {
            continue;
        }
        let local_frame = frame - voice.start_frame;
        let envelope = if let Some(audio) = &voice.audio {
            let fade_in = if audio.fade_in_frames == 0 {
                1.
            } else {
                (local_frame as f32 / audio.fade_in_frames as f32).clamp(0., 1.)
            };
            let left = voice.end_frame.saturating_sub(frame);
            let fade_out = if audio.fade_out_frames == 0 {
                1.
            } else {
                (left as f32 / audio.fade_out_frames as f32).clamp(0., 1.)
            };
            let phone_envelope = if voice.envelope.is_empty() {
                1.
            } else {
                pitch_at(&voice.envelope, local_frame)
            };
            fade_in.min(fade_out) * phone_envelope
        } else if !voice.envelope.is_empty() {
            pitch_at(&voice.envelope, local_frame)
        } else {
            let fade_in = if voice.fade_in_frames == 0 {
                1.0
            } else {
                (local_frame as f32 / voice.fade_in_frames as f32).clamp(0.0, 1.0)
            };
            let remaining = voice.end_frame.saturating_sub(frame);
            let fade_out = if voice.fade_out_frames == 0 {
                1.0
            } else {
                (remaining as f32 / voice.fade_out_frames as f32).clamp(0.0, 1.0)
            };
            fade_in.min(fade_out)
        };
        let (pitch_ratio, vib_gain) = voice.modulation(local_frame, sample_rate);
        let pitch_ratio = if pitch_ratio.is_finite() && pitch_ratio > 0.0 {
            pitch_ratio
        } else {
            1.0
        };
        let vib_gain = if vib_gain.is_finite() { vib_gain } else { 1.0 };
        let wave = if let Some(audio) = &voice.audio {
            let position = voice.phase;
            let index = position.floor() as usize;
            if index >= audio.samples.len() {
                [0., 0.]
            } else {
                let next = (index + 1).min(audio.samples.len() - 1);
                let fraction = (position - index as f64) as f32;
                [
                    audio.samples[index][0] * (1. - fraction) + audio.samples[next][0] * fraction,
                    audio.samples[index][1] * (1. - fraction) + audio.samples[next][1] * fraction,
                ]
            }
        } else if let Some(sample) = &voice.sample {
            let source_end = voice.region.end;
            let position = voice.region.start as f64 + voice.phase;
            let index = position.floor() as usize;
            if index >= source_end || index >= sample.samples.len() {
                [0.0; 2]
            } else {
                let next = (index + 1)
                    .min(source_end.saturating_sub(1))
                    .min(sample.samples.len().saturating_sub(1));
                let fraction = (position - index as f64) as f32;
                let value =
                    sample.samples[index] * (1.0 - fraction) + sample.samples[next] * fraction;
                [value; 2]
            }
        } else if let Some(table) = &voice.table {
            let position = voice.phase.rem_euclid(TABLE_SIZE as f64);
            let index = position.floor() as usize;
            let next = (index + 1) % TABLE_SIZE;
            let fraction = (position - index as f64) as f32;
            let value = table[index] * (1.0 - fraction) + table[next] * fraction;
            [value; 2]
        } else {
            [0.0; 2]
        };
        let (mix_gain, volume, left_gain, right_gain) = voice.track_mix.as_ref().map_or(
            (1., voice.volume, voice.left_gain, voice.right_gain),
            |mix| {
                let (volume, left_gain, right_gain) = if voice.audio.is_some() {
                    mix.stereo_gains()
                } else {
                    mix.gains()
                };
                (
                    mix.audible.load(Ordering::Relaxed) as u8 as f32,
                    volume,
                    left_gain,
                    right_gain,
                )
            },
        );
        let source_gain = if voice.sample.is_some() || voice.audio.is_some() {
            1.0
        } else {
            0.19
        };
        if voice.synthv_phrase_id.is_some() {
            synthv_left += wave[0] * envelope * volume * left_gain * mix_gain;
            synthv_right += wave[1] * envelope * volume * right_gain * mix_gain;
        } else if voice.audio.is_some() {
            left += wave[0] * envelope * volume * left_gain * mix_gain;
            right += wave[1] * envelope * volume * right_gain * mix_gain;
        } else {
            let sample = wave[0] * envelope * volume * vib_gain * source_gain * mix_gain;
            left += sample * left_gain;
            right += sample * right_gain;
        }
        voice.phase += voice.step(sample_rate) * pitch_ratio;
        if !voice.phase.is_finite() {
            voice.phase = 0.0;
        }
    }
    [synthv_left + left, synthv_right + right]
}

fn merge_live_voices(
    voices: &mut Vec<Voice>,
    live: &Mutex<Vec<QueuedVoice>>,
    active_cursor: &mut usize,
    frame: u64,
) {
    let Ok(mut pending) = live.try_lock() else {
        return;
    };
    if pending.is_empty() {
        return;
    }
    for mut queued in pending.drain(..) {
        queued.voice.phase =
            frame.saturating_sub(queued.voice.start_frame) as f64 * queued.voice.sample_rate_ratio;
        voices.push(queued.voice);
        if let Some(ready) = queued.ready {
            ready.store(true, Ordering::Release);
        }
    }
    voices.sort_by_key(|voice| voice.start_frame);
    *active_cursor = voices
        .iter()
        .position(|voice| voice.end_frame > frame)
        .unwrap_or(voices.len());
}

fn apply_seek_request(
    voices: &mut [Voice],
    active_cursor: &mut usize,
    frame_cursor: &mut u64,
    seek_request: &AtomicU64,
    sample_rate: u32,
) {
    let target = seek_request.swap(u64::MAX, Ordering::AcqRel);
    if target == u64::MAX || target == *frame_cursor {
        return;
    }
    *frame_cursor = target;
    for voice in voices.iter_mut() {
        voice.phase = 0.0;
        if target > voice.start_frame && target < voice.end_frame {
            let offset = target - voice.start_frame;
            if voice.audio.is_some() {
                voice.phase = offset as f64 * voice.sample_rate_ratio;
            } else {
                voice.seek(offset, sample_rate);
            }
        }
    }
    *active_cursor = voices
        .iter()
        .position(|voice| voice.end_frame > target)
        .unwrap_or(voices.len());
}

#[cfg(test)]
pub(crate) fn verify_cached_synthv_playback(project: &Project, reference: &[f32], rate: u32) {
    let mix: Vec<_> = project
        .tracks
        .iter()
        .map(|track| TrackMix::new(track, false))
        .collect();
    let (mut voices, end, _) =
        prepare_voices_with_mix(project, rate, &mix, false, true, &mut || {}).unwrap();
    let phrase_count = native_render_barriers(project, rate).len();
    assert_eq!(
        voices.len(),
        phrase_count,
        "all rendered phrases must be available without synthesis"
    );
    let playing = AtomicBool::new(true);
    let mut cursor = 0;
    let mut max_error = 0.0f32;
    for (frame, expected) in reference.iter().enumerate() {
        let actual = next_frame(&mut voices, &mut cursor, frame as u64, end, rate, &playing);
        max_error = max_error.max((actual[0] - expected).abs());
        assert_eq!(actual[0], actual[1]);
    }
    assert!(
        max_error < 1e-5,
        "cached realtime mix differs from reference: {max_error}"
    );
    for target in [
        rate as u64 * 10,
        rate as u64 * 5,
        rate as u64 * 150,
        rate as u64 * 20,
    ] {
        let mut frame = reference.len() as u64;
        let seek = AtomicU64::new(target);
        apply_seek_request(&mut voices, &mut cursor, &mut frame, &seek, rate);
        let actual = next_frame(&mut voices, &mut cursor, frame, end, rate, &playing);
        assert!((actual[0] - reference[target as usize]).abs() < 1e-5);
    }
    eprintln!(
        "Cached realtime playback and backward/forward seeks match export; {phrase_count} phrases retained"
    );
}

fn pitch_at(points: &[(u64, f32)], frame: u64) -> f32 {
    pitch_at_position(points, frame as f64)
}

fn pitch_at_position(points: &[(u64, f32)], frame: f64) -> f32 {
    if points.is_empty() {
        return 0.0;
    }
    if frame <= points[0].0 as f64 {
        return points[0].1;
    }
    let i = points.partition_point(|p| (p.0 as f64) < frame);
    let (x, a) = points[i - 1];
    let Some(&(end, b)) = points.get(i) else {
        return a;
    };
    a + (b - a) * ((frame - x as f64) as f32) / (end - x).max(1) as f32
}

fn part_phase_pitch_curve(
    part: &VoicePart,
    notes: &[Note],
    axis: &TimeAxis,
    pitch_start_tick: i32,
    note_range: std::ops::Range<usize>,
) -> PhasePitchCurve {
    let Some(last_note) = note_range
        .end
        .checked_sub(1)
        .and_then(|index| notes.get(index))
    else {
        return PhasePitchCurve::default();
    };
    let pitch_start = pitch_start_tick.saturating_sub(part.position);
    let count = last_note
        .end()
        .saturating_sub(pitch_start)
        .div_euclid(5)
        .max(0) as usize
        + 1;
    let phrase_notes = &notes[note_range.clone()];
    let mut pitches = vec![0.; count];
    let mut index = 0;
    for note in phrase_notes {
        while pitch_start.saturating_add((index as i32).saturating_mul(5)) < note.end()
            && index < pitches.len()
        {
            pitches[index] = note.tone as f32 * 100. + note.tuning as f32;
            index += 1;
        }
    }
    index = index.max(1);
    while index < pitches.len() {
        pitches[index] = pitches[index - 1];
        index += 1;
    }
    let notes_pitch = pitches.clone();

    for note in phrase_notes {
        if note.vibrato.length <= 0. {
            continue;
        }
        let start_index = ((note.position - pitch_start) as f32 / 5.).ceil().max(0.) as usize;
        let end_index = ((note.end() - pitch_start) / 5).max(0) as usize;
        let note_start = part.position.saturating_add(note.position);
        let duration_ms = axis.elapsed(note_start, part.position.saturating_add(note.end()));
        for i in start_index..end_index.min(pitches.len()) {
            let local_tick = pitch_start.saturating_add((i as i32).saturating_mul(5));
            let normalized = (local_tick - note.position) as f32 / note.duration as f32;
            pitches[i] = note.tone as f32 * 100.
                + note.tuning as f32
                + render_phrase_vibrato(note.vibrato, normalized, duration_ms);
        }
    }
    let vibrato_delta = pitches
        .iter()
        .zip(&notes_pitch)
        .map(|(pitch, notes)| pitch - notes)
        .collect::<Vec<_>>();

    for (note_index, note) in phrase_notes.iter().enumerate() {
        let base_pitch = note.tone as f64 * 100. + note.tuning as f64;
        let absolute_start = part.position.saturating_add(note.position);
        let mut points: Vec<(i32, f64, PitchPointShape)> = note
            .pitch_curve
            .iter()
            .map(|point| {
                (
                    axis.tick(axis.ms(absolute_start as f64) + point.x as f64)
                        .round_ties_even() as i32
                        - part.position,
                    point.y as f64 * 10. + base_pitch,
                    point.shape,
                )
            })
            .collect();
        if points.is_empty() {
            points.push((note.position, base_pitch, PitchPointShape::InOut));
            points.push((note.end(), base_pitch, PitchPointShape::InOut));
        }
        if note_index == 0 && points[0].0 > pitch_start {
            points.insert(0, (pitch_start, points[0].1, PitchPointShape::InOut));
        } else if points[0].0 > note.position {
            points.insert(0, (note.position, points[0].1, PitchPointShape::InOut));
        }
        if points.last().is_some_and(|point| point.0 < note.end()) {
            let last = *points.last().unwrap();
            points.push((note.end(), last.1, PitchPointShape::InOut));
        }
        index = ((points[0].0 - pitch_start) / 5).max(0) as usize;
        for point_index in 0..points.len() - 1 {
            let previous = points[if point_index == 0 { 0 } else { point_index - 1 }];
            let current = points[point_index];
            let next = points[point_index + 1];
            let after = points[(point_index + 2).min(points.len() - 1)];
            let mut x = pitch_start.saturating_add((index as i32).saturating_mul(5));
            while x < next.0 && index < pitches.len() {
                let value = if note.pitch_curve.len() > 2 && current.2 == PitchPointShape::Spline {
                    cubic_spline_y(previous, current, next, after, x)
                } else {
                    interpolate_pitch_shape(current, next, x)
                };
                let previous_base = phrase_notes
                    .get(note_index.wrapping_sub(1))
                    .filter(|previous| x < previous.end())
                    .map_or(base_pitch, |previous| {
                        previous.tone as f64 * 100. + previous.tuning as f64
                    });
                pitches[index] += (value - previous_base) as f32;
                index += 1;
                x = x.saturating_add(5);
            }
        }
    }
    let parametric_pitch = pitches.clone();
    for (index, pitch) in pitches.iter_mut().enumerate() {
        let local_tick = pitch_start.saturating_add((index as i32).saturating_mul(5));
        *pitch += part.curve("pitd", local_tick);
    }
    PhasePitchCurve {
        values: pitches,
        notes: notes_pitch,
        vibrato: vibrato_delta,
        parametric: parametric_pitch,
        start_tick: pitch_start_tick,
        driven_curves: BTreeMap::new(),
    }
}

impl Voice {
    fn retime(&mut self, source_rate: u32, output_rate: u32) {
        if source_rate == output_rate {
            return;
        }
        let frame = |value: u64| {
            ((value as u128 * output_rate as u128 + source_rate as u128 / 2) / source_rate as u128)
                as u64
        };
        let curve = |values: &mut Vec<(u64, f32)>| {
            for (position, _) in values {
                *position = frame(*position);
            }
        };
        self.start_frame = frame(self.start_frame);
        self.end_frame = frame(self.end_frame);
        self.fade_in_frames = frame(self.fade_in_frames);
        self.fade_out_frames = frame(self.fade_out_frames);
        self.note_start_offset = frame(self.note_start_offset);
        curve(&mut self.envelope);
        curve(&mut self.pitch_curve);
        curve(&mut self.dynamics);
        for note in &mut self.note_modulations {
            note.start = frame(note.start);
            note.end = frame(note.end);
        }
        if let Some(audio) = &mut self.audio {
            audio.fade_in_frames = frame(audio.fade_in_frames);
            audio.fade_out_frames = frame(audio.fade_out_frames);
        }
        self.sample_rate_ratio *= source_rate as f64 / output_rate as f64;
    }

    fn step(&self, sample_rate: u32) -> f64 {
        if self.sample.is_some() || self.audio.is_some() {
            self.sample_rate_ratio
        } else {
            self.frequency * TABLE_SIZE as f64 / sample_rate as f64
        }
    }
    fn modulation(&self, frame: u64, rate: u32) -> (f64, f32) {
        let local = frame.saturating_sub(self.note_start_offset);
        let index = self
            .note_modulations
            .partition_point(|note| note.start <= local)
            .saturating_sub(1);
        let (vib, gain) = self.note_modulations.get(index).map_or((0., 1.), |note| {
            let length = note.end.saturating_sub(note.start).max(1) as f32;
            note.vibrato.evaluate(
                local.saturating_sub(note.start) as f32 / length,
                length * 1000. / rate as f32,
            )
        });
        let cents = pitch_at(&self.pitch_curve, local) + vib;
        let dynamics = if self.dynamics.is_empty() {
            1.
        } else {
            pitch_at(&self.dynamics, local)
        };
        (2f64.powf(cents as f64 / 1200.), gain * dynamics)
    }
    fn seek(&mut self, target: u64, rate: u32) {
        let mut start = 0;
        while start < target {
            let n = (target - start).min(32);
            self.phase += self.step(rate) * self.modulation(start + n / 2, rate).0 * n as f64;
            start += n;
        }
    }
}

fn write_frame(output: &mut [f32], samples: [f32; 2]) {
    for (channel, destination) in output.iter_mut().enumerate() {
        *destination = channel_sample(samples, channel);
    }
}

fn channel_sample(samples: [f32; 2], channel: usize) -> f32 {
    match channel {
        0 => samples[0],
        1 => samples[1],
        _ => (samples[0] + samples[1]) * 0.5,
    }
}

fn pan_gains(pan: f32) -> (f32, f32) {
    let angle = (pan.clamp(-1., 1.) + 1.) * std::f32::consts::FRAC_PI_4;
    (angle.cos(), angle.sin())
}

fn formant_table(frequency: f64, lyric: &str, sample_rate: u32) -> Vec<f32> {
    let (f1, f2, f3) = match lyric.chars().next().unwrap_or('a').to_ascii_lowercase() {
        'i' => (300.0, 2_300.0, 3_000.0),
        'e' => (450.0, 1_900.0, 2_600.0),
        'o' => (500.0, 1_000.0, 2_600.0),
        'u' => (350.0, 800.0, 2_200.0),
        _ => (800.0, 1_200.0, 2_800.0),
    };
    let max_harmonic = ((sample_rate as f64 * 0.48 / frequency).floor() as usize).clamp(1, 64);
    let mut harmonics = Vec::with_capacity(max_harmonic);
    for harmonic in 1..=max_harmonic {
        let partial = frequency * harmonic as f64;
        let peak = |center: f64, width: f64| (-0.5 * ((partial - center) / width).powi(2)).exp();
        let weight = (peak(f1, 140.0) + peak(f2, 210.0) + 0.6 * peak(f3, 320.0))
            / (harmonic as f64).powf(0.32);
        harmonics.push(weight);
    }
    let total = harmonics.iter().sum::<f64>().max(f64::MIN_POSITIVE);
    (0..TABLE_SIZE)
        .map(|sample| {
            let phase = sample as f64 / TABLE_SIZE as f64 * 2.0 * std::f64::consts::PI;
            harmonics
                .iter()
                .enumerate()
                .map(|(index, weight)| weight * (phase * (index + 1) as f64).sin())
                .sum::<f64>() as f32
                / total as f32
        })
        .collect()
}

#[cfg(test)]
mod tests;
