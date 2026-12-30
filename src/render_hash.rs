use crate::model::*;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RenderKey {
    first: u64,
    second: u64,
}

struct RenderHasher {
    first: std::collections::hash_map::DefaultHasher,
    second: std::collections::hash_map::DefaultHasher,
}

impl RenderHasher {
    fn new(domain: &str) -> Self {
        let mut first = std::collections::hash_map::DefaultHasher::new();
        let mut second = std::collections::hash_map::DefaultHasher::new();
        domain.hash(&mut first);
        0x517c_c1b7_2722_0a95_u64.hash(&mut first);
        domain.hash(&mut second);
        0x9e37_79b9_7f4a_7c15_u64.hash(&mut second);
        Self { first, second }
    }

    fn put<T: Hash + ?Sized>(&mut self, value: &T) {
        value.hash(&mut self.first);
        value.hash(&mut self.second);
    }

    fn tag(&mut self, value: u8) {
        self.put(&value);
    }

    fn f32(&mut self, value: f32) {
        self.put(&value.to_bits());
    }

    fn f64(&mut self, value: f64) {
        self.put(&value.to_bits());
    }

    fn opt_f32(&mut self, value: Option<f32>) {
        match value {
            Some(value) => {
                self.tag(1);
                self.f32(value);
            }
            None => self.tag(0),
        }
    }

    fn opt_string(&mut self, value: &Option<String>) {
        match value {
            Some(value) => {
                self.tag(1);
                self.put(value);
            }
            None => self.tag(0),
        }
    }

    fn opt_i32(&mut self, value: Option<i32>) {
        match value {
            Some(value) => {
                self.tag(1);
                self.put(&value);
            }
            None => self.tag(0),
        }
    }

    fn opt_u32(&mut self, value: Option<u32>) {
        match value {
            Some(value) => {
                self.tag(1);
                self.put(&value);
            }
            None => self.tag(0),
        }
    }

    fn string_i32_map(&mut self, map: &BTreeMap<String, i32>) {
        self.put(&(map.len() as u64));
        for (key, value) in map {
            self.put(key);
            self.put(value);
        }
    }

    fn string_f32_map(&mut self, map: &BTreeMap<String, f32>) {
        self.put(&(map.len() as u64));
        for (key, value) in map {
            self.put(key);
            self.f32(*value);
        }
    }

    fn note(&mut self, note: &Note) {
        self.put(&note.id);
        self.put(&note.position);
        self.put(&note.duration);
        self.put(&note.tone);
        self.put(&note.lyric);
        self.put(&note.tuning);
        self.synthv_note_settings(&note.engine_settings);
        self.put(&(note.pitch_curve.len() as u64));
        for point in &note.pitch_curve {
            self.f32(point.x);
            self.f32(point.y);
            self.put(&pitch_shape_code(point.shape));
        }
        self.put(&note.snap_first);
        self.vibrato(note.vibrato);
        self.string_i32_map(&note.expressions);
        self.put(&(note.phoneme_expressions.len() as u64));
        for (index, expressions) in &note.phoneme_expressions {
            self.put(index);
            self.string_i32_map(expressions);
        }
        self.put(&(note.phonemizer_expressions.len() as u64));
        for (index, expressions) in &note.phonemizer_expressions {
            self.put(index);
            self.string_i32_map(expressions);
        }
        self.opt_string(&note.phoneme);
        self.put(&(note.phoneme_overrides.len() as u64));
        for (index, override_) in &note.phoneme_overrides {
            self.put(index);
            self.opt_string(&override_.phoneme);
            self.opt_i32(override_.offset);
            self.opt_f32(override_.preutter_delta);
            self.opt_f32(override_.overlap_delta);
            self.opt_f32(override_.attack_time_delta);
            self.opt_f32(override_.release_time_delta);
        }
        self.opt_string(&note.phonemizer);
    }

    fn synthv_note_settings(&mut self, settings: &SynthVNoteSettings) {
        self.opt_u32(settings.synthv_pitch_seed);
        self.f32(settings.synthv_expression_x);
        self.f32(settings.synthv_expression_y);
        self.f32(settings.synthv_vibrato_modulation);
        self.opt_f32(settings.synthv_rap_tone);
        self.opt_f32(settings.synthv_rap_intonation);
        self.opt_string(&settings.synthv_language_override);
        self.opt_string(&settings.synthv_phoneset_override);
        self.opt_string(&settings.v4_phonemes);
        self.put(&settings.v4_velocity);
        self.put(&(settings.v4_style.len() as u64));
        for (key, value) in &settings.v4_style {
            self.put(key);
            self.put(value);
        }
        self.put(&(settings.v4_vib_dep.len() as u64));
        for (pos, elv) in &settings.v4_vib_dep {
            self.put(pos);
            self.put(elv);
        }
        self.put(&(settings.v4_vib_rate.len() as u64));
        for (pos, elv) in &settings.v4_vib_rate {
            self.put(pos);
            self.put(elv);
        }
    }

    fn vibrato(&mut self, vibrato: Vibrato) {
        self.f32(vibrato.length);
        self.f32(vibrato.period);
        self.f32(vibrato.depth);
        self.f32(vibrato.fade_in);
        self.f32(vibrato.fade_out);
        self.f32(vibrato.shift);
        self.f32(vibrato.drift);
        self.f32(vibrato.vol_link);
    }

    fn expression_descriptor(&mut self, descriptor: &ExpressionDescriptor) {
        self.put(&descriptor.abbr);
        self.put(&descriptor.type_code);
        self.f32(descriptor.min);
        self.f32(descriptor.max);
        self.f32(descriptor.default_value);
        self.put(&(descriptor.options.len() as u64));
        for option in &descriptor.options {
            self.put(option);
        }
        self.opt_string(&descriptor.flag);
        self.put(&descriptor.skip_output_if_default);
        self.put(&descriptor.is_flag);
        // The display name is UI-only and intentionally not part of render keys.
    }

    fn expression_descriptors(&mut self, descriptors: &[ExpressionDescriptor]) {
        self.put(&(descriptors.len() as u64));
        for descriptor in descriptors {
            self.expression_descriptor(descriptor);
        }
    }

    fn expression_descriptor_map(&mut self, descriptors: &BTreeMap<String, ExpressionDescriptor>) {
        self.put(&(descriptors.len() as u64));
        for (name, descriptor) in descriptors {
            self.put(name);
            self.expression_descriptor(descriptor);
        }
    }

    fn expression_graphs(&mut self, graphs: &[ExpressionGraph]) {
        self.put(&(graphs.len() as u64));
        for graph in graphs {
            self.put(&graph.id);
            self.opt_string(&graph.name);
            self.opt_string(&graph.renderer);
            self.opt_string(&graph.preferred_pitch_curve);
            self.put(&(graph.nodes.len() as u64));
            for node in &graph.nodes {
                self.put(&node.id);
                self.put(&node.node_type);
                self.put(&(node.parameters.len() as u64));
                for (key, value) in &node.parameters {
                    self.put(key);
                    self.put(value);
                }
                self.f32(node.x);
                self.f32(node.y);
            }
            self.put(&(graph.links.len() as u64));
            for link in &graph.links {
                self.put(&link.from);
                self.opt_string(&link.from_port);
                self.put(&link.to);
                self.opt_string(&link.to_port);
            }
        }
    }

    fn engine_settings(&mut self, settings: &EngineSettings) {
        self.opt_string(&settings.synthv_language);
        self.string_f32_map(&settings.synthv_style_weights);
        self.put(&settings.synthv_seed);
        self.put(&settings.synthv_pitch_seed);
        self.opt_string(&settings.synthv_model_identity);
        self.opt_string(&settings.synthv_speaker);
        self.f32(settings.synthv_loudness);
        self.f32(settings.synthv_tension);
        self.f32(settings.synthv_breathiness);
        self.f32(settings.synthv_gender);
        self.f32(settings.synthv_tone_shift);
        self.f32(settings.synthv_pitch_shift);
        self.f32(settings.synthv_key_shift);
        self.opt_string(&settings.v4_language);
        self.opt_u32(settings.v4_resolution);
        self.opt_string(&settings.v6_language);
        self.opt_string(&settings.v6_speaker);
        self.opt_string(&settings.v7_language);
        self.opt_string(&settings.v7_speaker);
        self.opt_string(&settings.v7_voice_type);
        self.opt_string(&settings.utau_resampler);
        self.opt_string(&settings.renderer);
        self.opt_string(&settings.expression_graph);
    }

    fn curve(&mut self, curve: &Curve) {
        self.put(&(curve.0.len() as u64));
        for (x, y) in &curve.0 {
            self.put(x);
            self.put(y);
        }
    }

    fn part(&mut self, part: &VoicePart, notes: &[Note]) {
        self.put(&part.position);
        self.put(&part.duration);
        self.put(&(notes.len() as u64));
        for note in notes {
            self.note(note);
        }
        self.put(&(part.curves.len() as u64));
        for (name, curve) in &part.curves {
            self.put(name);
            self.curve(curve);
        }
        self.put(&(part.masked_curves.len() as u64));
        for (name, runs) in &part.masked_curves {
            self.put(name);
            self.put(&(runs.len() as u64));
            for run in runs {
                self.put(&run.x);
                self.put(&(run.ys.len() as u64));
                for value in &run.ys {
                    self.f32(*value);
                }
            }
        }
        self.put(&(part.engine_settings.synthv_pitch_controls.len() as u64));
        for control in &part.engine_settings.synthv_pitch_controls {
            match control {
                SynthVPitchControl::Point { position, pitch } => {
                    self.tag(0);
                    self.put(position);
                    self.f64(*pitch);
                }
                SynthVPitchControl::Curve {
                    position,
                    pitch,
                    points,
                } => {
                    self.tag(1);
                    self.put(position);
                    self.f64(*pitch);
                    self.put(&(points.len() as u64));
                    for (point_pos, point_pitch) in points {
                        self.put(point_pos);
                        self.f64(*point_pitch);
                    }
                }
            }
        }
        self.put(&part.engine_settings.synthv_pitch_offset);
        self.put(&(part.engine_settings.synthv_vibrato_envelope.len() as u64));
        for (tick, value) in &part.engine_settings.synthv_vibrato_envelope {
            self.put(tick);
            self.f32(*value);
        }
        self.put(&(part.engine_settings.v4_style.len() as u64));
        for (key, value) in &part.engine_settings.v4_style {
            self.put(key);
            self.put(value);
        }
        self.put(&(part.engine_settings.v4_cc.len() as u64));
        for (tick, id, value) in &part.engine_settings.v4_cc {
            self.put(tick);
            self.put(id);
            self.put(value);
        }
    }

    fn audio_part(&mut self, part: &AudioPart) {
        self.put(&part.path);
        self.put(&part.position);
        self.put(&part.duration);
        self.f64(part.source_duration_ms);
        self.f64(part.source_offset_ms);
        self.f64(part.trim_end_ms);
        self.put(&part.fade_in);
        self.put(&part.fade_out);
        // peaks/waveform are UI presentation data, not render inputs.
    }

    fn track(&mut self, track: &Track, include_parts: bool) {
        self.put(&track.engine_id);
        self.put(&track.phonemizer);
        self.put(&track.voicebank_path);
        self.put(&track.voicebank_name);
        self.opt_string(&track.voice_color);
        self.engine_settings(&track.engine_settings);
        self.expression_descriptors(&track.expression_descriptors);
        if include_parts {
            self.put(&(track.voice_parts.len() as u64));
            for part in &track.voice_parts {
                self.part(part, &part.notes);
            }
            self.put(&(track.audio_parts.len() as u64));
            for part in &track.audio_parts {
                self.audio_part(part);
            }
        }
    }

    fn project_timing_and_expressions(&mut self, project: &Project) {
        self.f64(project.bpm);
        self.put(&(project.tempos.len() as u64));
        for (tick, bpm) in &project.tempos {
            self.put(tick);
            self.f64(*bpm);
        }
        self.put(&(project.meters.len() as u64));
        for (tick, meter) in &project.meters {
            self.put(tick);
            self.put(meter);
        }
        self.put(&project.time_signature_numerator);
        self.put(&project.time_signature_denominator);
        self.expression_descriptor_map(&project.expression_descriptors);
        self.expression_graphs(&project.expression_graphs);
        self.put(&(project.default_expression_graphs.len() as u64));
        for (slot, graph) in &project.default_expression_graphs {
            self.put(slot);
            self.put(graph);
        }
    }

    fn finish(self) -> RenderKey {
        RenderKey {
            first: self.first.finish(),
            second: self.second.finish(),
        }
    }
}

fn pitch_shape_code(shape: PitchPointShape) -> u8 {
    match shape {
        PitchPointShape::InOut => 0,
        PitchPointShape::Linear => 1,
        PitchPointShape::In => 2,
        PitchPointShape::Out => 3,
        PitchPointShape::Spline => 4,
    }
}

pub(crate) fn project_render_key(project: &Project) -> RenderKey {
    let mut hasher = RenderHasher::new("freeloid-project-render-v1");
    hasher.project_timing_and_expressions(project);
    hasher.put(&(project.tracks.len() as u64));
    for track in &project.tracks {
        hasher.track(track, true);
    }
    hasher.finish()
}

pub(crate) fn utau_phrase_render_key(
    project: &Project,
    track: &Track,
    part: &VoicePart,
    notes: &[Note],
    sample_rate: u32,
) -> RenderKey {
    let mut hasher = RenderHasher::new("freeloid-utau-phrase-v1");
    hasher.put(&sample_rate);
    hasher.project_timing_and_expressions(project);
    hasher.track(track, false);
    hasher.part(part, notes);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_keys_ignore_ui_only_fields_and_change_with_render_inputs() {
        let project = Project::default();
        let original = project_render_key(&project);

        let mut ui_only = project.clone();
        ui_only.name = "renamed".into();
        ui_only.metronome = !ui_only.metronome;
        ui_only.tracks[0].name = "renamed track".into();
        ui_only.tracks[0].engine_selected = !ui_only.tracks[0].engine_selected;
        ui_only.tracks[0].mute = true;
        ui_only.tracks[0].solo = true;
        ui_only.tracks[0].volume = 0.25;
        ui_only.tracks[0].pan = 0.5;
        ui_only.tracks[0].voice_parts[0].name = "renamed part".into();
        assert_eq!(project_render_key(&ui_only), original);

        let mut tempo_changed = project.clone();
        tempo_changed.bpm = 90.;
        assert_ne!(project_render_key(&tempo_changed), original);

        let mut note_changed = project.clone();
        note_changed.tracks[0].voice_parts[0]
            .notes
            .push(Note::new(0, 480, 60, "a".into()));
        assert_ne!(project_render_key(&note_changed), original);

        let track = &note_changed.tracks[0];
        let part = &track.voice_parts[0];
        let base_phrase =
            utau_phrase_render_key(&project, &project.tracks[0], &part, &part.notes, 44_100);
        let other_slice = utau_phrase_render_key(&project, &project.tracks[0], &part, &[], 44_100);
        assert_ne!(base_phrase, other_slice);
    }
}
