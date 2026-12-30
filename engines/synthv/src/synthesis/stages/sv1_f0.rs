//! DDS pitch program with SV1 NOFS and SV2 compatibility input contracts.

mod controls;
mod features;
mod frontend;
mod sampler;
mod statistics;
mod timing;

use crate::synthesis::{
    inference::{ModelRuntime, Sequence},
    stages::f0::{PitchResult, TimedPhone, frontend::FrontendNote},
    voice::{
        PreparedTree, Result, Sv1VoiceFeatures, VoiceError,
        embedded::types::{F0_ROOT_TYPE_ID, F0_WRAPPER_TYPE_ID},
    },
};

use frontend::Frontend;

#[derive(Clone, Copy)]
enum Contract {
    Compatible,
    Native { enhancement: f32 },
}

pub struct Sv1F0Stage<'a> {
    tree: &'a PreparedTree,
    frontend: Frontend<'a>,
    features: usize,
    sampler: usize,
    style: Vec<f32>,
    contract: Contract,
    defaults: controls::Defaults,
    sv1_features: Sv1VoiceFeatures,
}

impl<'a> Sv1F0Stage<'a> {
    pub fn prepare(tree: &'a PreparedTree) -> Result<Self> {
        Self::prepare_contract(tree, Contract::Compatible, &Sv1VoiceFeatures::default())
    }

    pub fn prepare_native(tree: &'a PreparedTree, enhancement: f32) -> Result<Self> {
        Self::prepare_native_with_features(tree, enhancement, &Sv1VoiceFeatures::default())
    }

    pub fn prepare_native_with_features(
        tree: &'a PreparedTree,
        enhancement: f32,
        sv1_features: &Sv1VoiceFeatures,
    ) -> Result<Self> {
        if !enhancement.is_finite() {
            return Err(VoiceError::new("Native DDS F0 enhancement must be finite"));
        }
        Self::prepare_contract(
            tree,
            Contract::Native {
                enhancement: enhancement.clamp(0.0, 1.0),
            },
            sv1_features,
        )
    }

    fn prepare_contract(
        tree: &'a PreparedTree,
        contract: Contract,
        sv1_features: &Sv1VoiceFeatures,
    ) -> Result<Self> {
        let wrapper = tree.node(tree.root_index())?;
        let payload = tree.payload(tree.root_index())?;
        if wrapper.type_id != F0_WRAPPER_TYPE_ID
            || wrapper.children.len() != 1
            || payload.len() != 16
        {
            return Err(VoiceError::new("Expected the compatible DDS F0 wrapper"));
        }
        let parameters: Vec<f32> = payload
            .as_chunks::<4>()
            .0
            .iter()
            .take(3)
            .map(|value| f32::from_le_bytes(*value))
            .collect();
        if parameters.iter().any(|value| !value.is_finite()) {
            return Err(VoiceError::new("Compatible DDS F0 controls must be finite"));
        }
        let root = tree.node(wrapper.children[0])?;
        if root.type_id != F0_ROOT_TYPE_ID
            || root.children.len() != 5
            || !tree.payload(wrapper.children[0])?.is_empty()
        {
            return Err(VoiceError::new(
                "Expected the five-child compatible DDS F0 model",
            ));
        }
        let frontend = Frontend::prepare(tree, root.children[0])?;
        let mut style = tree
            .tensor(root.children[1])?
            .vector()
            .ok_or_else(|| VoiceError::new("Compatible F0 style is not a float vector"))?
            .to_vec();
        // Enable the default scalar style flag. Add its learned contribution
        // to the stored style independently of position C.
        let mut runtime = ModelRuntime::new(tree);
        let projection =
            runtime.execute(root.children[2], &Sequence::new(1, 1, vec![1.0])?, true)?;
        if projection.frames != 1 || projection.channels != style.len() {
            return Err(VoiceError::new(
                "Compatible F0 style projection width differs from the stored style",
            ));
        }
        for (style, &projected) in style.iter_mut().zip(&projection.values) {
            *style += projected;
        }
        Ok(Self {
            tree,
            frontend,
            features: root.children[3],
            sampler: root.children[4],
            style,
            contract,
            defaults: {
                let (temperature, position_scale, flagged_temperature_scale) = match contract {
                    Contract::Compatible => (1.0, 1.0, parameters[2]),
                    Contract::Native { .. } => sv1_features.f0_configs.resolve_model_params([
                        parameters[0],
                        parameters[1],
                        parameters[2],
                    ]),
                };
                controls::Defaults {
                    temperature,
                    flagged_temperature_scale,
                    position_scale,
                    expressiveness_offset: match contract {
                        Contract::Compatible => 0.0,
                        Contract::Native { .. } => {
                            sv1_features.f0_configs.expressiveness_offset
                        }
                    },
                    expressiveness_scale: match contract {
                        Contract::Compatible => 1.0,
                        Contract::Native { .. } => sv1_features.f0_configs.expressiveness_scale,
                    },
                    position_a: match contract {
                        Contract::Compatible => f32::from_bits(0x3f7e_b852),
                        Contract::Native { .. } => sv1_features.f0_configs.position_a,
                    },
                }
            },
            sv1_features: sv1_features.clone(),
        })
    }

    pub fn note_frames(&self, notes: &[FrontendNote]) -> Result<Vec<usize>> {
        match self.contract {
            Contract::Compatible => frontend::note_frame_counts(notes, self.frontend.frame_seconds),
            Contract::Native { .. } => {
                timing::note_frame_counts(notes, self.frontend.frame_seconds)
            }
        }
    }

    pub fn frame_seconds(&self) -> f64 {
        f64::from(self.frontend.frame_seconds)
    }

    pub fn predict_singing(
        &self,
        notes: &[FrontendNote],
        phones: &[TimedPhone],
        pitch_seeds: &[u32],
        vibrato: Option<&[f32]>,
    ) -> Result<PitchResult> {
        if !matches!(self.contract, Contract::Compatible) {
            return Err(VoiceError::new(
                "Native DDS F0 requires continuous phone durations",
            ));
        }
        // The SV2 adapter consumes the duration stage's corrected phone frame
        // counts directly; it does not quantize NOFS phone seconds.
        let phone_frames: Vec<_> = phones.iter().map(|phone| phone.frames).collect();
        self.predict(notes, phones, &phone_frames, pitch_seeds, vibrato, None)
    }

    pub fn predict_native(
        &self,
        notes: &[FrontendNote],
        phones: &[TimedPhone],
        phone_seconds: &[f64],
        pitch_seeds: &[u32],
        vibrato: Option<&[f32]>,
    ) -> Result<PitchResult> {
        if !matches!(self.contract, Contract::Native { .. }) || phone_seconds.len() != phones.len()
        {
            return Err(VoiceError::new(
                "Invalid native DDS F0 phone timing request",
            ));
        }
        let phone_frames = timing::phone_frame_counts(phone_seconds, self.frontend.frame_seconds)?;
        self.predict(notes, phones, &phone_frames, pitch_seeds, vibrato, None)
    }

    pub fn predict_native_with_languages(
        &self,
        notes: &[FrontendNote],
        note_languages: &[String],
        phones: &[TimedPhone],
        phone_seconds: &[f64],
        pitch_seeds: &[u32],
        vibrato: Option<&[f32]>,
    ) -> Result<PitchResult> {
        if !matches!(self.contract, Contract::Native { .. })
            || phone_seconds.len() != phones.len()
            || note_languages.len() != notes.len()
        {
            return Err(VoiceError::new(
                "Invalid native DDS F0 phone timing or note language request",
            ));
        }
        let phone_frames = timing::phone_frame_counts(phone_seconds, self.frontend.frame_seconds)?;
        self.predict(
            notes,
            phones,
            &phone_frames,
            pitch_seeds,
            vibrato,
            Some((note_languages, self.sv1_features.hdvm)),
        )
    }

    fn predict(
        &self,
        notes: &[FrontendNote],
        phones: &[TimedPhone],
        phone_frames: &[usize],
        pitch_seeds: &[u32],
        vibrato: Option<&[f32]>,
        note_languages: Option<(&[String], bool)>,
    ) -> Result<PitchResult> {
        if notes.is_empty() || phones.is_empty() {
            return Err(VoiceError::new(
                "Compatible F0 needs aligned note, phone and duration records",
            ));
        }
        let note_frames = self.note_frames(notes)?;
        let (min_midi, max_midi) = match self.contract {
            Contract::Compatible => (36, 79),
            Contract::Native { .. } => (
                self.sv1_features.f0_configs.min_midi,
                self.sv1_features.f0_configs.max_midi,
            ),
        };
        let transpose = transposition_with_bounds(notes, min_midi, max_midi)?;
        let encoded =
            self.frontend
                .encode(
                    notes,
                    phones,
                    phone_frames,
                    transpose,
                    self.contract,
                    note_languages,
                )?;
        let features = features::execute(
            self.tree,
            self.features,
            &encoded,
            &note_frames,
            phone_frames,
            &self.style,
        )?;
        let controls = controls::prepare(
            notes,
            &note_frames,
            phones,
            phone_frames,
            features.context.frames,
            self.defaults,
            self.contract,
            pitch_seeds,
        )?;
        let expression = controls::vibrato(
            notes,
            &note_frames,
            features.context.frames,
            vibrato,
            self.defaults.expressiveness_offset,
            self.defaults.expressiveness_scale,
        )?;
        let sampled = sampler::sample(
            self.tree,
            self.sampler,
            sampler::Request {
                source: &features.source,
                context: &features.context,
                positions: &controls.positions,
                noise: &controls.noise,
                expression: &expression,
                notes,
                note_frames: &note_frames,
                vowel_mask: &encoded.vowel_mask,
                normalizer: self.frontend.normalizer,
                transpose,
                contract: self.contract,
            },
        )?;
        let inverse = |value| {
            self.frontend
                .normalizer
                .denormalize_scalar(2, value)
                .map_err(|error| VoiceError::new(error.to_string()))
        };
        let mut pitch = Vec::with_capacity(sampled.pitch.len());
        for frame in 0..sampled.pitch.len() {
            // Initial boundary checks are asymmetric: frame 0 contributes only
            // its right neighbor, and frame 1 has no left term.
            let left = if frame > 1 {
                sampled.pitch[frame - 1] * 0.25
            } else {
                0.0
            };
            let center = if frame > 0 {
                sampled.pitch[frame] * 0.5
            } else {
                0.0
            };
            let right = sampled.pitch.get(frame + 1).copied().unwrap_or(0.0) * 0.25;
            pitch.push(inverse(left + center + right)? - transpose);
        }
        let note_total: usize = note_frames.iter().sum();
        pitch.truncate(note_total);
        if matches!(self.contract, Contract::Native { .. }) {
            center_native_pitch(&mut pitch, notes, f64::from(self.frontend.frame_seconds))?;
        }
        let mut predicted_controls = sampled.predicted_controls;
        predicted_controls.slope.truncate(note_total);
        predicted_controls.offset.truncate(note_total);
        if pitch.iter().any(|value| !value.is_finite()) {
            return Err(VoiceError::new(
                "Compatible DDS F0 produced non-finite pitch",
            ));
        }
        Ok(PitchResult {
            pitch,
            frame_seconds: f64::from(self.frontend.frame_seconds),
            predicted_controls,
        })
    }
}

fn transposition_with_bounds(notes: &[FrontendNote], min_midi: i32, max_midi: i32) -> Result<f32> {
    let mut minimum = f32::INFINITY;
    let mut maximum = f32::NEG_INFINITY;
    for note in notes {
        let pitch = note.pitch + note.pitch_offset;
        if !pitch.is_finite() {
            return Err(VoiceError::new("Compatible F0 note pitch is not finite"));
        }
        minimum = minimum.min(pitch.floor());
        maximum = maximum.max(pitch.ceil());
    }
    let minimum_bound = min_midi as f32;
    let maximum_bound = max_midi as f32;
    Ok(if minimum < minimum_bound {
        minimum_bound - minimum
    } else if maximum > maximum_bound {
        maximum_bound - maximum
    } else {
        0.0
    })
}

fn center_native_pitch(
    pitch: &mut [f32],
    notes: &[FrontendNote],
    frame_seconds: f64,
) -> Result<()> {
    if pitch.is_empty() || frame_seconds <= 0.0 || !frame_seconds.is_finite() {
        return Ok(());
    }
    let mut cursor_seconds = 0.0_f64;
    for note in notes {
        let note_duration = timing::duration_seconds(note)?;
        let end_seconds = cursor_seconds + note_duration;
        let is_breath =
            note.phones.first().is_some_and(|phone| phone == "br") && note.phones.len() == 1;
        if note.kind != 1 && note.kind != 2 && !is_breath {
            let start_frame = (cursor_seconds / frame_seconds) as usize;
            let end_frame = (end_seconds / frame_seconds) as usize;
            let frame_span = end_frame.saturating_sub(start_frame);
            let win_start = ((frame_span as f64) * 0.25 + start_frame as f64) as usize;
            let win_end = (((frame_span as f64) * 0.75 + start_frame as f64) as usize).min(pitch.len());
            if win_start < win_end {
                let mut weight_sum = 0.0_f64;
                let mut weighted_sum = 0.0_f64;
                for index in win_start..win_end {
                    let prev = if index < 2 { pitch[index] } else { pitch[index - 1] };
                    let next = if index + 1 >= pitch.len() {
                        pitch[index]
                    } else {
                        pitch[index + 1]
                    };
                    let current = f64::from(pitch[index]);
                    let weight = 1.0
                        / ((f64::from(next) - current).abs()
                            + (f64::from(prev) - current).abs()
                            + 0.1);
                    weight_sum += weight;
                    weighted_sum += current * weight;
                }
                if weight_sum > 0.0 {
                    let target_pitch = f64::from(note.pitch + note.pitch_offset);
                    let delta = target_pitch - weighted_sum / weight_sum;
                    if delta.abs() > 0.2 {
                        let duration_env = ((note_duration - 0.3) / 0.1).clamp(0.0, 1.0);
                        if duration_env > 0.0 {
                            let apply_end = end_frame.min(pitch.len());
                            for index in start_frame..apply_end {
                                let fade_in = ((index - start_frame) as f64 / 10.0).min(1.0);
                                let fade_out = ((end_frame - index) as f64 / 10.0).min(1.0);
                                pitch[index] = (f64::from(pitch[index])
                                    + fade_in * delta * duration_env * fade_out)
                                    as f32;
                            }
                        }
                    }
                }
            }
        }
        cursor_seconds = end_seconds;
    }
    Ok(())
}
