//! Orchestration of the full synthesis pipeline: timing, timbre vectors,
//! pitch curves, frame synthesis, mixing and 32 kHz -> 44.1 kHz resampling.

use crate::error::Result;
use crate::frame_driver;
use crate::frame_synth::FrameSynth;
use crate::model_file::ModelFile;
use crate::networks::GatedStack;
use crate::parallel::parallel_map;
use crate::pitch_model::PitchModel;
use crate::score_features;
use crate::speex_resampler;
use crate::timing;
use crate::types::{TimeSpan, V6Controls, V6Frame, V6Note, V6Phoneme, V6PitchEdit};
use crate::util::round_away_f64;
use crate::vpit_features::{VpitFeatures, WIDTH as VPIT_WIDTH};
use crate::vsm_pitch;
use crate::vtmg_model::VtmgModel;

const PITCH_NOISE: f32 = 0.1;

fn to_frame(seconds: f64) -> i32 {
    round_away_f64(seconds * 200.0) as i32
}

fn resampled(samples: usize) -> i32 {
    (samples as f64 * 44100.0 / 32000.0).ceil() as i32
}

struct SectionVectors {
    origin: i32,
    frames: i32,
    vec: Vec<f32>,
}

struct SectionMix {
    dry: Vec<f32>,
    wet: Vec<f32>,
}

struct Placed {
    offset: usize,
    samples: Vec<f32>,
}

pub struct PitchCurveResult {
    pub f0: Vec<f32>,
    pub residual: Vec<f32>,
}

pub struct RenderResult {
    pub samples: Vec<f32>,
    pub f0: Vec<f32>,
}

pub struct V6Synthesizer {
    timbre: ModelFile,
    pitch: ModelFile,
    timing: VtmgModel,
    timbre_speaker: i32,
    pitch_speaker: i32,
    expression_k: i32,
    dynamics_offset: f32,
}

impl V6Synthesizer {
    pub const SAMPLE_RATE: i32 = 44100;

    pub fn new(
        timbre: ModelFile,
        pitch: ModelFile,
        timing: VtmgModel,
        np_idx: i32,
        param_exp: i32,
        param_dyn: i32,
    ) -> Self {
        Self {
            timbre,
            pitch,
            timing,
            timbre_speaker: np_idx & 0xff,
            pitch_speaker: (np_idx >> 8) & 0xff,
            expression_k: param_exp - 3000,
            dynamics_offset: (param_dyn - 3000) as f32 / 100.0f32,
        }
    }

    pub fn time(&self, notes: &[V6Note], condition: i32, tick: f64) -> Result<Vec<V6Phoneme>> {
        let timed = timing::run(&self.timing, notes, condition)?;
        Ok(timing::edit(&timed, notes, tick))
    }

    pub fn frame_vectors(&self, timed: &[V6Phoneme], frames: &mut i32) -> Result<Vec<f32>> {
        let phonemes = score_features::merge_dashes(timed);
        let mut width = 0usize;
        let rows = score_features::frame_rows(self.timbre.root(), &phonemes, frames, &mut width)?;
        let encoder = GatedStack::new(
            self.timbre
                .root()
                .get_property(crate::networks::keys::ENCODER)?,
            width as i32,
            64,
            40,
        )?;
        let encoded = encoder.run_aligned(&rows, *frames);
        let records = score_features::frame_records(
            &score_features::table(self.timbre.root())?,
            &phonemes,
            false,
        );
        let frame_count = *frames as usize;
        let mut vec = vec![0.0f32; frame_count * 47];
        for f in 0..frame_count {
            vec[f * 47..f * 47 + 7].copy_from_slice(
                &records[f * 3 * score_features::RECORD_WIDTH
                    ..f * 3 * score_features::RECORD_WIDTH + 7],
            );
            vec[f * 47 + 7..(f + 1) * 47].copy_from_slice(&encoded[f * 40..(f + 1) * 40]);
        }
        Ok(vec)
    }

    pub fn pitch_curve(&self, phonemes: &[V6Phoneme]) -> Result<PitchCurveResult> {
        let mut frames = 0i32;
        let rows = VpitFeatures::new(self.pitch.root())?.rows(phonemes, &mut frames)?;
        let mut model = PitchModel::new(
            self.pitch.root(),
            &rows[..VPIT_WIDTH],
            PITCH_NOISE,
            self.pitch_speaker,
        )?;
        let frame_count = frames as usize;
        let mut result = PitchCurveResult {
            f0: vec![0.0f32; frame_count],
            residual: vec![0.0f32; frame_count],
        };
        for f in 0..frame_count {
            let step = model.step(&rows[f * VPIT_WIDTH..(f + 1) * VPIT_WIDTH])?;
            result.f0[f] = step.f0;
            result.residual[f] = step.residual;
        }
        Ok(result)
    }

    pub fn f0(
        &self,
        notes: &[V6Note],
        timed: &[V6Phoneme],
        pitch_edit: Option<&V6PitchEdit>,
    ) -> Result<Vec<f32>> {
        let part_frames = to_frame(notes.last().unwrap().end);
        let frame_count = part_frames.max(0) as usize;
        let mut pitch_part = vec![vsm_pitch::GAP; frame_count];
        let mut residual_part = vec![vsm_pitch::GAP; frame_count];
        let sections = timing::sections(timed);
        let curves = parallel_map(sections.len(), |i| self.pitch_curve(&sections[i].phonemes));
        for (i, curve) in curves.into_iter().enumerate() {
            let curve = curve?;
            let at = to_frame(sections[i].origin);
            let n = (curve.f0.len() as i32).min(part_frames - at);
            if n > 0 && at >= 0 {
                pitch_part[at as usize..at as usize + n as usize]
                    .copy_from_slice(&curve.f0[..n as usize]);
                residual_part[at as usize..at as usize + n as usize]
                    .copy_from_slice(&curve.residual[..n as usize]);
            }
        }
        Ok(vsm_pitch::f0_curve(
            &pitch_part,
            &residual_part,
            &vsm_pitch::pitch_notes(notes, timed),
            part_frames,
            pitch_edit,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        notes: &[V6Note],
        timed: &[V6Phoneme],
        controls: &V6Controls,
        pitch_edit: Option<&V6PitchEdit>,
        breaths: &[TimeSpan],
        exhalation: i32,
    ) -> Result<RenderResult> {
        let end = notes.last().unwrap().end;
        let part_frames = to_frame(end);
        let sections = timing::sections(timed);
        let (part_f0_result, vectors_result) = rayon::join(
            || self.f0(notes, timed, pitch_edit),
            || -> Result<Vec<SectionVectors>> {
                let results: Vec<Result<SectionVectors>> = parallel_map(sections.len(), |i| {
                    let mut frames = 0i32;
                    let vec = self.frame_vectors(&sections[i].phonemes, &mut frames)?;
                    Ok(SectionVectors {
                        origin: to_frame(sections[i].origin),
                        frames,
                        vec,
                    })
                });
                results.into_iter().collect()
            },
        );
        let part_f0 = part_f0_result?;
        let vectors = vectors_result?;
        let with_breaths = !breaths.is_empty();
        let gate = frame_driver::gate(timed, part_frames, false, 5);
        let ramps = frame_driver::expression_ramps(
            &frame_driver::amplitude_spans(notes, timed),
            part_frames,
        );
        let mut breath_gate: Vec<f32> = Vec::new();
        let mut harmonics: Vec<f32> = Vec::new();
        if with_breaths {
            breath_gate = frame_driver::gate(timed, part_frames, true, exhalation);
            harmonics = frame_driver::breath_harmonics(timed, part_frames);
        }
        let mixed_results: Vec<Result<SectionMix>> = parallel_map(vectors.len(), |i| {
            let s = &vectors[i];
            let at = |f: i32| -> usize {
                let shifted = f + s.origin;
                let clamped = if shifted < part_frames - 1 {
                    shifted
                } else {
                    part_frames - 1
                };
                clamped.max(0) as usize
            };
            let mut inputs = Vec::with_capacity((s.frames + frame_driver::LATENCY) as usize);
            for c in 0..s.frames + frame_driver::LATENCY {
                let f = c.min(s.frames - 1) as usize;
                let f_index = at(f as i32);
                inputs.push(V6Frame {
                    vec: s.vec[f * 47..(f + 1) * 47].to_vec(),
                    f0: part_f0[f_index].clamp(-6900.0f32, 6200.0f32),
                    control: frame_driver::control(
                        controls.expression_at(f_index as i32),
                        self.expression_k,
                        ramps[f_index],
                    ),
                    alpha: 0.3f32
                        * frame_driver::bipolar(controls.character_at(f_index as i32), -64, 63),
                });
            }
            let mut synth = FrameSynth::new(self.timbre.root(), self.timbre_speaker)?;
            let channels = synth.run(&inputs)?;
            let mix = |g: &[f32], h: Option<&[f32]>| -> Vec<f32> {
                frame_driver::mix(
                    &channels.harmonic,
                    &channels.noise,
                    s.frames,
                    |f| frame_driver::bipolar(controls.air_at(at(f) as i32), -100, 100),
                    |f| {
                        frame_driver::dynamics_gain(
                            controls.dynamics_at(at(f) as i32),
                            self.dynamics_offset,
                        )
                    },
                    |f| g[at(f)],
                    |f| h.map(|h| h[at(f)]).unwrap_or(1.0f32),
                )
            };
            let dry = mix(&gate, None);
            let wet = if with_breaths {
                mix(&breath_gate, Some(&harmonics))
            } else {
                Vec::new()
            };
            Ok(SectionMix { dry, wet })
        });
        let mixed: Vec<SectionMix> = mixed_results.into_iter().collect::<Result<Vec<_>>>()?;
        let outputs_results: Vec<Result<Placed>> = parallel_map(vectors.len(), |i| {
            let start = vectors[i].origin * frame_driver::HOP as i32;
            let dry = &mixed[i].dry;
            let section_len = if i == vectors.len() - 1 {
                (part_frames as usize * frame_driver::HOP).saturating_sub(start as usize)
            } else {
                dry.len()
            };
            let mut section = vec![0.0f32; section_len];
            let n = section.len().min(dry.len());
            section[..n].copy_from_slice(&dry[..n]);
            if with_breaths {
                let wet = &mixed[i].wet;
                for span in breaths {
                    let b = crate::util::round_even_f64(span.start * 32000.0) as i32;
                    let e = crate::util::round_even_f64(span.end * 32000.0) as i32;
                    let ramp = 320.min((e - b) / 2);
                    let from = (b - start).max(0);
                    let to = (e - start).min(wet.len() as i32);
                    let mut j = from;
                    while j < to {
                        let t = start + j;
                        let w = if ramp == 0 {
                            1.0f32
                        } else {
                            (1.0f32).min((t - b).min(e - 1 - t) as f32 / ramp as f32)
                        };
                        let idx = j as usize;
                        section[idx] += w * (wet[idx] - section[idx]);
                        j += 1;
                    }
                }
            }
            let out_len = resampled(section.len());
            let samples = speex_resampler::resample(&section, 32000, 44100, out_len);
            Ok(Placed {
                offset: resampled(start.max(0) as usize) as usize,
                samples,
            })
        });
        let outputs: Vec<Placed> = outputs_results.into_iter().collect::<Result<Vec<_>>>()?;
        let mut length = round_away_f64(end * Self::SAMPLE_RATE as f64).max(0.0) as usize;
        for o in &outputs {
            length = length.max(o.offset + o.samples.len());
        }
        let mut output = vec![0.0f32; length];
        for o in &outputs {
            for j in 0..o.samples.len() {
                output[o.offset + j] += o.samples[j];
            }
        }
        Ok(RenderResult {
            samples: output,
            f0: part_f0,
        })
    }
}
