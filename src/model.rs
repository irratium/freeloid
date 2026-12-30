use crate::tr;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;
mod time;
pub use time::TimeAxis;

pub const TICKS_PER_QUARTER: i32 = 480;
pub const UTAU_ENGINE_ID: &str = "utau";
pub const SYNTHV_ENGINE_ID: &str = "synthv";
pub const V4_ENGINE_ID: &str = "v4";
pub const V6_ENGINE_ID: &str = "v6";
pub const V7_ENGINE_ID: &str = "v7";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExpressionDescriptor {
    #[serde(default)]
    pub name: String,
    pub abbr: String,
    #[serde(default, rename = "type")]
    pub type_code: u8,
    #[serde(default)]
    pub min: f32,
    #[serde(default)]
    pub max: f32,
    #[serde(default, alias = "defaultValue")]
    pub default_value: f32,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub flag: Option<String>,
    #[serde(default, alias = "skipOutputIfDefault")]
    pub skip_output_if_default: bool,
    #[serde(default, alias = "isFlag")]
    pub is_flag: bool,
}

fn default_expression_descriptors() -> BTreeMap<String, ExpressionDescriptor> {
    let mut descriptors: BTreeMap<String, ExpressionDescriptor> = [
        ("dyn", -240., 120.),
        ("pitd", -1200., 1200.),
        ("vel", 0., 200.),
        ("vol", 0., 200.),
        ("atk", 0., 200.),
        ("dec", 0., 100.),
        ("gen", -100., 100.),
        ("bre", 0., 100.),
        ("lpf", 0., 100.),
        ("norm", 0., 100.),
        ("mod", 0., 100.),
        ("modp", 0., 100.),
        ("alt", 0., 16.),
        ("shft", -36., 36.),
    ]
    .into_iter()
    .map(|(abbr, min, max)| {
        (
            abbr.to_owned(),
            ExpressionDescriptor {
                name: abbr.to_owned(),
                abbr: abbr.to_owned(),
                type_code: 0,
                min,
                max,
                default_value: 0.,
                options: Vec::new(),
                flag: None,
                skip_output_if_default: false,
                is_flag: false,
            },
        )
    })
    .collect();
    for abbr in ["dyn", "pitd"] {
        descriptors.get_mut(abbr).unwrap().type_code = 2;
    }
    for (abbr, flag, default) in [
        ("gen", "g", 0.),
        ("bre", "B", 0.),
        ("lpf", "H", 0.),
        ("norm", "P", 86.),
    ] {
        let descriptor = descriptors.get_mut(abbr).unwrap();
        descriptor.flag = Some(flag.into());
        descriptor.default_value = default;
    }
    descriptors.insert(
        "eng".into(),
        ExpressionDescriptor {
            name: tr!("model.resampler_engine", "resampler engine"),
            abbr: "eng".into(),
            type_code: 1,
            min: 0.,
            max: 1.,
            default_value: 0.,
            options: vec![String::new(), "worldline".into()],
            flag: None,
            skip_output_if_default: false,
            is_flag: false,
        },
    );
    descriptors
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SynthVNoteSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synthv_pitch_seed: Option<u32>,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub synthv_expression_x: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub synthv_expression_y: f32,
    #[serde(default = "default_synthv_vibrato", skip_serializing_if = "is_one_f32")]
    pub synthv_vibrato_modulation: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synthv_rap_tone: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synthv_rap_intonation: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synthv_language_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synthv_phoneset_override: Option<String>,
    /// Phoneme rows from a VOCALOID4 VSQX `<p>` element (space separated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v4_phonemes: Option<String>,
    /// Note velocity from a VOCALOID4 VSQX `<v>` element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v4_velocity: Option<u8>,
    /// Note-level VOCALOID4 style values from `<nStyle>`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub v4_style: Vec<(String, String)>,
    /// VOCALOID4 vibrato depth sequence (`vibDep`), raw (position, elevation).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub v4_vib_dep: Vec<(i64, i64)>,
    /// VOCALOID4 vibrato rate sequence (`vibRate`), raw (position, elevation).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub v4_vib_rate: Vec<(i64, i64)>,
}

impl Default for SynthVNoteSettings {
    fn default() -> Self {
        Self {
            synthv_pitch_seed: None,
            synthv_expression_x: 0.0,
            synthv_expression_y: 0.0,
            synthv_vibrato_modulation: default_synthv_vibrato(),
            synthv_rap_tone: None,
            synthv_rap_intonation: None,
            synthv_language_override: None,
            synthv_phoneset_override: None,
            v4_phonemes: None,
            v4_velocity: None,
            v4_style: Vec::new(),
            v4_vib_dep: Vec::new(),
            v4_vib_rate: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    #[serde(default = "new_id")]
    pub id: Uuid,
    pub position: i32,
    pub duration: i32,
    pub tone: i32,
    #[serde(default)]
    pub lyric: String,
    #[serde(default)]
    pub tuning: i32,
    #[serde(flatten)]
    pub engine_settings: SynthVNoteSettings,
    #[serde(default = "Note::default_pitch")]
    pub pitch_curve: Vec<PitchPoint>,
    #[serde(default = "snap_default")]
    pub snap_first: bool,
    #[serde(default)]
    pub vibrato: Vibrato,
    #[serde(default)]
    pub expressions: BTreeMap<String, i32>,
    #[serde(default)]
    pub phoneme_expressions: BTreeMap<usize, BTreeMap<String, i32>>,
    /// Ephemeral suggestions emitted by a phonemizer; never serialized as edits.
    #[serde(skip)]
    pub phonemizer_expressions: BTreeMap<usize, BTreeMap<String, i32>>,
    #[serde(default)]
    pub phoneme: Option<String>,
    #[serde(default)]
    pub phoneme_overrides: BTreeMap<usize, PhonemeOverride>,
    #[serde(default)]
    pub phonemizer: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PhonemeOverride {
    #[serde(default)]
    pub phoneme: Option<String>,
    #[serde(default)]
    pub offset: Option<i32>,
    #[serde(default, alias = "preutterDelta")]
    pub preutter_delta: Option<f32>,
    #[serde(default, alias = "overlapDelta")]
    pub overlap_delta: Option<f32>,
    #[serde(default, alias = "attackTimeDelta")]
    pub attack_time_delta: Option<f32>,
    #[serde(default, alias = "releaseTimeDelta")]
    pub release_time_delta: Option<f32>,
}

fn snap_default() -> bool {
    true
}

fn is_zero_f32(value: &f32) -> bool {
    *value == 0.0
}

fn default_synthv_vibrato() -> f32 {
    freeloid_engine_synthv::DEFAULT_NOTE_VIBRATO_MODULATION
}

fn is_one_f32(value: &f32) -> bool {
    *value == 1.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PitchPoint {
    #[serde(alias = "X")]
    pub x: f32,
    #[serde(alias = "Y")]
    pub y: f32,
    #[serde(default)]
    pub shape: PitchPointShape,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Vibrato {
    pub length: f32,
    pub period: f32,
    pub depth: f32,
    #[serde(rename = "in")]
    pub fade_in: f32,
    #[serde(rename = "out")]
    pub fade_out: f32,
    pub shift: f32,
    pub drift: f32,
    #[serde(alias = "volLink")]
    pub vol_link: f32,
}

impl Default for Vibrato {
    fn default() -> Self {
        Self {
            length: 0.,
            period: 175.,
            depth: 25.,
            fade_in: 10.,
            fade_out: 10.,
            shift: 0.,
            drift: 0.,
            vol_link: 0.,
        }
    }
}

impl Vibrato {
    pub fn evaluate(self, t: f32, duration_ms: f32) -> (f32, f32) {
        let len = self.length.clamp(0., 100.) / 100.;
        if len == 0. || t < 1. - len {
            return (0., 1.);
        }
        let u = (t - 1. + len) / len;
        let gain = (u * 100. / self.fade_in.max(0.001))
            .min((1. - u) * 100. / self.fade_out.max(0.001))
            .clamp(0., 1.);
        let phase = u * duration_ms * len / self.period.max(5.) + self.shift / 100.;
        let wave = (phase * std::f32::consts::TAU).sin();
        let reduction = (0.3 * self.vol_link.abs() - wave * self.vol_link / 2.) * gain / 100.;
        (
            (wave + self.drift / 100.) * gain * self.depth,
            1. - reduction,
        )
    }
    pub fn cents(self, t: f32, duration_ms: f32) -> f32 {
        self.evaluate(t, duration_ms).0
    }
}

impl Note {
    pub fn set_phoneme_expression(&mut self, index: usize, abbr: &str, value: Option<i32>) {
        if index == 0 {
            if let Some(value) = value {
                self.expressions.insert(abbr.to_owned(), value);
            } else {
                self.expressions.remove(abbr);
            }
        }
        if let Some(value) = value {
            self.phoneme_expressions
                .entry(index)
                .or_default()
                .insert(abbr.to_owned(), value);
        } else if let Some(expressions) = self.phoneme_expressions.get_mut(&index) {
            expressions.remove(abbr);
            if expressions.is_empty() {
                self.phoneme_expressions.remove(&index);
            }
        }
    }

    pub fn phoneme_expression(&self, index: usize, abbr: &str) -> Option<i32> {
        self.phoneme_expressions
            .get(&index)
            .and_then(|expressions| expressions.get(abbr))
            .copied()
            .or_else(|| {
                (index == 0)
                    .then(|| self.expressions.get(abbr).copied())
                    .flatten()
            })
            .or_else(|| {
                self.phonemizer_expressions
                    .get(&index)
                    .and_then(|expressions| expressions.get(abbr))
                    .copied()
            })
    }

    pub fn phoneme_expression_with_suggestion(
        &self,
        index: usize,
        abbr: &str,
        suggestion: Option<&f32>,
    ) -> Option<f32> {
        self.phoneme_expressions
            .get(&index)
            .and_then(|expressions| expressions.get(abbr))
            .map(|value| *value as f32)
            .or_else(|| {
                (index == 0)
                    .then(|| self.expressions.get(abbr).copied())
                    .flatten()
                    .map(|value| value as f32)
            })
            .or_else(|| suggestion.copied())
            .or_else(|| {
                self.phonemizer_expressions
                    .get(&index)
                    .and_then(|values| values.get(abbr))
                    .map(|value| *value as f32)
            })
    }

    pub fn phoneme_expression_overridden(&self, index: usize, abbr: &str) -> bool {
        self.phoneme_expressions
            .get(&index)
            .is_some_and(|expressions| expressions.contains_key(abbr))
            || (index == 0 && self.expressions.contains_key(abbr))
    }

    pub fn new(position: i32, duration: i32, tone: i32, lyric: String) -> Self {
        Self {
            id: new_id(),
            position,
            duration,
            tone,
            lyric,
            tuning: 0,
            engine_settings: SynthVNoteSettings::default(),
            pitch_curve: Self::default_pitch(),
            snap_first: true,
            vibrato: Vibrato::default(),
            expressions: BTreeMap::new(),
            phoneme_expressions: BTreeMap::new(),
            phonemizer_expressions: BTreeMap::new(),
            phoneme: None,
            phoneme_overrides: BTreeMap::new(),
            phonemizer: None,
        }
    }
    pub fn default_pitch() -> Vec<PitchPoint> {
        [-40., 40.]
            .into_iter()
            .map(|x| PitchPoint {
                x,
                y: 0.,
                shape: PitchPointShape::InOut,
            })
            .collect()
    }
    pub fn end(&self) -> i32 {
        self.position.saturating_add(self.duration)
    }
    pub fn pitch_cents(&self, ms: f32) -> f32 {
        let points = &self.pitch_curve;
        let i = points.partition_point(|p| p.x <= ms);
        if i == 0 {
            return points.first().map_or(0., |p| p.y * 10.);
        }
        let a = &points[i - 1];
        let Some(b) = points.get(i) else {
            return a.y * 10.;
        };
        let t = ((ms - a.x) / (b.x - a.x).max(0.001)).clamp(0., 1.);
        if a.shape == PitchPointShape::Spline && points.len() > 2 {
            let prev = &points[i.saturating_sub(2)];
            let next = points.get(i + 1).unwrap_or(b);
            let dx = b.x - a.x;
            let m0 = dx * (b.y - prev.y) / (b.x - prev.x).max(0.001);
            let m1 = dx * (next.y - a.y) / (next.x - a.x).max(0.001);
            let smooth = t * t * (3. - 2. * t);
            return 10. * (a.y + (b.y - a.y) * smooth + t * (1. - t) * ((1. - t) * m0 - t * m1));
        }
        use std::f32::consts::{FRAC_PI_2, PI};
        let t = match a.shape {
            PitchPointShape::InOut | PitchPointShape::Spline => (1. - (t * PI).cos()) * 0.5,
            PitchPointShape::In => 1. - (t * FRAC_PI_2).cos(),
            PitchPointShape::Out => (t * FRAC_PI_2).sin(),
            PitchPointShape::Linear => t,
        };
        (a.y + (b.y - a.y) * t) * 10.
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Curve(pub BTreeMap<i32, i32>);

impl Curve {
    pub fn selected_points(&self, start: i32, end: i32) -> Vec<(i32, i32)> {
        let (left, right) = (start.min(end), start.max(end));
        if left == right {
            return vec![(left, self.sample(left) as i32)];
        }
        let mut points = vec![(left, self.sample(left) as i32)];
        points.extend(
            self.0
                .range((
                    std::ops::Bound::Excluded(left),
                    std::ops::Bound::Excluded(right),
                ))
                .map(|(&x, &y)| (x, y)),
        );
        if right != left {
            points.push((right, self.sample(right) as i32));
        }
        points
    }

    pub fn replace_range(
        &self,
        start: i32,
        end: i32,
        points: impl IntoIterator<Item = (i32, i32)>,
        limits: (i32, i32),
    ) -> Self {
        let (left, right) = (start.min(end), start.max(end));
        let mut curve = self.clone();
        curve.0.retain(|&x, _| x < left || x > right);
        let left_neighbor = self.0.range(..left).next_back().map(|(&x, _)| x);
        let right_neighbor = self
            .0
            .range((std::ops::Bound::Excluded(right), std::ops::Bound::Unbounded))
            .next()
            .map(|(&x, _)| x);
        let left_anchor = left.saturating_sub(5);
        let right_anchor = right.saturating_add(5);
        let mut anchors = Vec::new();
        if left_neighbor.is_none_or(|x| x < left_anchor) {
            if right_neighbor.is_none()
                && let Some(x) = left_neighbor
            {
                anchors.push(x.saturating_add(1));
            }
            anchors.push(left_anchor);
        }
        if right_neighbor.is_none_or(|x| right_anchor < x) {
            anchors.push(right_anchor);
            if left_neighbor.is_none()
                && let Some(x) = right_neighbor
            {
                anchors.push(x.saturating_sub(1));
            }
        }
        for x in anchors {
            curve.0.insert(x, self.sample(x) as i32);
        }
        for (x, y) in points {
            curve.0.insert(x, y.clamp(limits.0, limits.1));
        }
        curve
    }

    pub fn sample(&self, tick: i32) -> f32 {
        let Some((&left, &a)) = self.0.range(..=tick).next_back() else {
            return 0.;
        };
        if left == tick {
            return a as f32;
        }
        let Some((&right, &b)) = self.0.range(tick..).next() else {
            return 0.;
        };
        (a as f64
            + (b as f64 - a as f64) * (tick as f64 - left as f64) / (right as f64 - left as f64))
            .round_ties_even() as f32
    }
    pub fn write(&mut self, start: i32, end: i32, mut sample: impl FnMut(i32) -> i32) {
        let (left, right) = (start.min(end), start.max(end));
        let anchors =
            [left.saturating_sub(5), right.saturating_add(5)].map(|x| (x, self.sample(x) as i32));
        self.0.extend(anchors);
        let old: Vec<_> = self.0.range(left..=right).map(|(&x, _)| x).collect();
        for x in old {
            self.0.remove(&x);
        }
        for x in (left..=right).step_by(5) {
            self.0.insert(x, sample(x));
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PitchPointShape {
    #[default]
    #[serde(rename = "io")]
    InOut,
    #[serde(rename = "l")]
    Linear,
    #[serde(rename = "i")]
    In,
    #[serde(rename = "o")]
    Out,
    #[serde(rename = "sp")]
    Spline,
}

pub fn new_id() -> Uuid {
    Uuid::new_v4()
}
pub fn default_lyric() -> String {
    String::new()
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SynthVPartSettings {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub synthv_pitch_controls: Vec<SynthVPitchControl>,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub synthv_pitch_offset: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub synthv_vibrato_envelope: Vec<(i32, f32)>,
    /// Part-level VOCALOID4 style values from `<pStyle>`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub v4_style: Vec<(String, String)>,
    /// Part-level VOCALOID4 control changes as `(relative_tick, id, value)`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub v4_cc: Vec<(i32, String, i64)>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VoicePart {
    pub name: String,
    pub position: i32,
    #[serde(default)]
    pub notes: Vec<Note>,
    #[serde(default)]
    pub duration: i32,
    #[serde(default)]
    pub curves: BTreeMap<String, Curve>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub masked_curves: BTreeMap<String, Vec<MaskedCurveRun>>,
    #[serde(flatten)]
    pub engine_settings: SynthVPartSettings,
}

fn is_zero_i32(value: &i32) -> bool {
    *value == 0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SynthVPitchControl {
    Point {
        position: i32,
        pitch: f64,
    },
    Curve {
        position: i32,
        pitch: f64,
        points: Vec<(i32, f64)>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MaskedCurveRun {
    pub x: i32,
    #[serde(default)]
    pub ys: Vec<f32>,
}

impl VoicePart {
    pub fn validate_pitch(&mut self) {
        self.notes.sort_by_key(|n| n.position);
        let mut previous = None;
        for note in &mut self.notes {
            let v = &mut note.vibrato;
            v.length = v.length.clamp(0., 100.);
            v.period = v.period.clamp(5., 500.);
            v.depth = v.depth.clamp(5., 200.);
            v.fade_in = v.fade_in.clamp(0., 100.);
            v.fade_out = v.fade_out.clamp(0., 100. - v.fade_in);
            v.shift = v.shift.clamp(0., 100.);
            v.drift = v.drift.clamp(-100., 100.);
            v.vol_link = v.vol_link.clamp(-100., 100.);
            let tone = note.tone as f32 + note.tuning as f32 / 100.;
            if note.snap_first
                && let Some(first) = note.pitch_curve.first_mut()
            {
                first.y = match previous {
                    Some((end, prev)) if end == note.position => (prev - tone) * 10.,
                    _ => 0.,
                };
            }
            previous = Some((note.end(), tone));
        }
    }
    pub fn min_length(&self) -> i32 {
        self.notes.iter().map(Note::end).max().unwrap_or(0).max(15)
    }
    pub fn length(&self, bar: i32) -> i32 {
        let min = self.min_length();
        if self.duration > 0 {
            return min.max(self.duration);
        }
        min.saturating_add(bar - 1) / bar * bar
    }
    pub fn curve(&self, name: &str, tick: i32) -> f32 {
        self.curves.get(name).map_or(0., |c| c.sample(tick))
    }
    pub fn masked_curve(&self, name: &str, tick: i32) -> Option<f32> {
        let runs = self.masked_curves.get(name)?;
        let index = runs.partition_point(|run| run.x <= tick).checked_sub(1)?;
        let run = &runs[index];
        if run.ys.is_empty() || tick > run.x.saturating_add((run.ys.len() as i32 - 1) * 5) {
            return None;
        }
        let offset = (tick - run.x) as f32 / 5.;
        let left = (offset.floor() as usize).min(run.ys.len() - 1);
        if left + 1 >= run.ys.len() {
            Some(run.ys[left])
        } else {
            let fraction = offset - left as f32;
            Some(run.ys[left] + (run.ys[left + 1] - run.ys[left]) * fraction)
        }
    }
    pub fn cents(&self, n: &Note, tick: i32, axis: &TimeAxis) -> f32 {
        let start = self.position.saturating_add(n.position);
        let elapsed = axis.elapsed(start, self.position.saturating_add(tick));
        let duration = axis
            .elapsed(start, start.saturating_add(n.duration))
            .max(0.001);
        n.tuning as f32
            + n.pitch_cents(elapsed)
            + n.vibrato.cents(elapsed / duration, duration)
            + self.curve("pitd", tick)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EngineSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synthv_language: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub synthv_style_weights: BTreeMap<String, f32>,
    #[serde(default = "default_synthv_seed")]
    pub synthv_seed: u32,
    #[serde(default = "default_synthv_seed")]
    pub synthv_pitch_seed: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synthv_model_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synthv_speaker: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub synthv_loudness: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub synthv_tension: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub synthv_breathiness: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub synthv_gender: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub synthv_tone_shift: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub synthv_pitch_shift: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub synthv_key_shift: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v4_language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v4_resolution: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v6_language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v6_speaker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v7_language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v7_speaker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v7_voice_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utau_resampler: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renderer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression_graph: Option<String>,
}

impl Default for EngineSettings {
    fn default() -> Self {
        Self {
            synthv_language: None,
            synthv_style_weights: BTreeMap::new(),
            synthv_seed: default_synthv_seed(),
            synthv_pitch_seed: default_synthv_seed(),
            synthv_model_identity: None,
            synthv_speaker: None,
            synthv_loudness: 0.0,
            synthv_tension: 0.0,
            synthv_breathiness: 0.0,
            synthv_gender: 0.0,
            synthv_tone_shift: 0.0,
            synthv_pitch_shift: 0.0,
            synthv_key_shift: 0.0,
            v4_language: None,
            v4_resolution: None,
            v6_language: None,
            v6_speaker: None,
            v7_language: None,
            v7_speaker: None,
            v7_voice_type: None,
            utau_resampler: None,
            renderer: None,
            expression_graph: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub name: String,
    #[serde(default = "default_phonemizer")]
    pub phonemizer: String,
    #[serde(default = "default_engine_id")]
    pub engine_id: String,
    #[serde(default)]
    pub engine_selected: bool,
    #[serde(default, skip)]
    pub voicebank_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voicebank_name: Option<String>,
    #[serde(default)]
    pub singer_name: Option<String>,
    #[serde(flatten)]
    pub engine_settings: EngineSettings,
    #[serde(default)]
    pub singer_id: Option<String>,
    #[serde(default)]
    pub voice_color: Option<String>,
    #[serde(default)]
    pub expression_descriptors: Vec<ExpressionDescriptor>,
    #[serde(default)]
    pub voice_parts: Vec<VoicePart>,
    #[serde(default)]
    pub audio_parts: Vec<AudioPart>,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default = "default_volume")]
    pub volume: f32,
    #[serde(default)]
    pub pan: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EngineTrackState {
    pub phonemizer: String,
    pub voicebank_path: Option<String>,
    pub voicebank_name: Option<String>,
    pub singer_name: Option<String>,
    pub singer_id: Option<String>,
    pub voice_color: Option<String>,
    pub engine_settings: EngineSettings,
    pub expression_descriptors: Vec<ExpressionDescriptor>,
    pub note_states: BTreeMap<Uuid, NoteEngineState>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NoteEngineState {
    pub engine_settings: SynthVNoteSettings,
    pub expressions: BTreeMap<String, i32>,
    pub phoneme_expressions: BTreeMap<usize, BTreeMap<String, i32>>,
    pub phoneme: Option<String>,
    pub phoneme_overrides: BTreeMap<usize, PhonemeOverride>,
    pub phonemizer: Option<String>,
}

impl Track {
    pub fn engine_state(&self) -> EngineTrackState {
        EngineTrackState {
            phonemizer: self.phonemizer.clone(),
            voicebank_path: self.voicebank_path.clone(),
            voicebank_name: self.voicebank_name.clone(),
            singer_name: self.singer_name.clone(),
            singer_id: self.singer_id.clone(),
            voice_color: self.voice_color.clone(),
            engine_settings: self.engine_settings.clone(),
            expression_descriptors: self.expression_descriptors.clone(),
            note_states: self
                .voice_parts
                .iter()
                .flat_map(|part| &part.notes)
                .map(|note| {
                    (
                        note.id,
                        NoteEngineState {
                            engine_settings: note.engine_settings.clone(),
                            expressions: note.expressions.clone(),
                            phoneme_expressions: note.phoneme_expressions.clone(),
                            phoneme: note.phoneme.clone(),
                            phoneme_overrides: note.phoneme_overrides.clone(),
                            phonemizer: note.phonemizer.clone(),
                        },
                    )
                })
                .collect(),
        }
    }

    pub fn restore_engine_state(&mut self, state: &EngineTrackState) {
        self.phonemizer = state.phonemizer.clone();
        self.voicebank_path = state.voicebank_path.clone();
        self.voicebank_name = state.voicebank_name.clone();
        self.singer_name = state.singer_name.clone();
        self.singer_id = state.singer_id.clone();
        self.voice_color = state.voice_color.clone();
        self.engine_settings = state.engine_settings.clone();
        self.expression_descriptors = state.expression_descriptors.clone();
        for note in self.voice_parts.iter_mut().flat_map(|part| &mut part.notes) {
            if let Some(note_state) = state.note_states.get(&note.id) {
                note.engine_settings = note_state.engine_settings.clone();
                note.expressions = note_state.expressions.clone();
                note.phoneme_expressions = note_state.phoneme_expressions.clone();
                note.phoneme = note_state.phoneme.clone();
                note.phoneme_overrides = note_state.phoneme_overrides.clone();
                note.phonemizer = note_state.phonemizer.clone();
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExpressionGraphNode {
    pub id: i32,
    #[serde(rename = "type", default)]
    pub node_type: String,
    #[serde(default)]
    pub parameters: BTreeMap<String, String>,
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExpressionGraphLink {
    pub from: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_port: Option<String>,
    pub to: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_port: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExpressionGraph {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub renderer: Option<String>,
    #[serde(default)]
    pub preferred_pitch_curve: Option<String>,
    #[serde(default)]
    pub nodes: Vec<ExpressionGraphNode>,
    #[serde(default)]
    pub links: Vec<ExpressionGraphLink>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioPart {
    pub name: String,
    pub path: String,
    pub position: i32,
    pub duration: i32,
    #[serde(default)]
    pub source_duration_ms: f64,
    #[serde(default)]
    pub source_offset_ms: f64,
    #[serde(default)]
    pub trim_end_ms: f64,
    #[serde(default)]
    pub fade_in: i32,
    #[serde(default)]
    pub fade_out: i32,
    #[serde(default)]
    pub peaks: Vec<f32>,
    #[serde(default)]
    pub waveform: Vec<[f32; 2]>,
}

impl AudioPart {
    pub fn end(&self) -> i32 {
        self.position.saturating_add(self.duration.max(1))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PhonemeGroup {
    pub notes: std::ops::Range<usize>,
    pub phoneme_index: usize,
    pub alias: String,
    pub offset: i32,
    pub preutter_delta: Option<f32>,
    pub overlap_delta: Option<f32>,
    pub attack_time_delta: Option<f32>,
    pub release_time_delta: Option<f32>,
    pub phonemizer_expressions: BTreeMap<String, f32>,
    pub driven_expressions: BTreeMap<String, f32>,
}

impl PhonemeGroup {
    pub fn expression(&self, note: &Note, abbr: &str) -> Option<f32> {
        self.driven_expressions
            .get(abbr)
            .copied()
            .or_else(|| self.expression_without_graph(note, abbr))
    }

    pub fn expression_without_graph(&self, note: &Note, abbr: &str) -> Option<f32> {
        note.phoneme_expression_with_suggestion(
            self.phoneme_index,
            abbr,
            self.phonemizer_expressions.get(abbr),
        )
    }
}

fn valid_phonemizer_expression(
    abbr: &str,
    value: f32,
    bank: Option<&freeloid_engine_utau::Voicebank>,
    project_descriptors: &BTreeMap<String, ExpressionDescriptor>,
    track_descriptors: &[ExpressionDescriptor],
) -> bool {
    let descriptor = track_descriptors
        .iter()
        .find(|descriptor| descriptor.abbr.eq_ignore_ascii_case(abbr))
        .or_else(|| project_descriptors.get(abbr));
    let descriptor = descriptor.map(|descriptor| {
        freeloid_engine_utau::phonemizer::ExpressionValidationDescriptor {
            type_code: descriptor.type_code,
            min: descriptor.min,
            max: descriptor.max,
        }
    });
    freeloid_engine_utau::phonemizer::accepts_phonemizer_expression(
        abbr,
        value,
        descriptor,
        bank.map_or(0, |bank| bank.info.voice_colors.len()),
    )
}

fn default_volume() -> f32 {
    1.0
}
fn default_phonemizer() -> String {
    crate::engine::default_phonemizer_id(UTAU_ENGINE_ID)
        .unwrap_or_default()
        .to_owned()
}

fn default_synthv_seed() -> u32 {
    freeloid_engine_synthv::default_track_seed()
}
fn default_engine_id() -> String {
    UTAU_ENGINE_ID.into()
}

impl Track {
    pub fn engine_is_selected(&self) -> bool {
        self.engine_selected || self.voicebank_path.is_some() || self.singer_name.is_some()
    }

    pub fn phonemes(
        &self,
        part: &VoicePart,
        bank: Option<&freeloid_engine_utau::Voicebank>,
        axis: &TimeAxis,
        expression_descriptors: &BTreeMap<String, ExpressionDescriptor>,
    ) -> Vec<PhonemeGroup> {
        self.phonemes_for_notes(part, &part.notes, bank, axis, expression_descriptors)
    }

    pub fn phonemes_for_notes(
        &self,
        part: &VoicePart,
        notes: &[Note],
        bank: Option<&freeloid_engine_utau::Voicebank>,
        axis: &TimeAxis,
        expression_descriptors: &BTreeMap<String, ExpressionDescriptor>,
    ) -> Vec<PhonemeGroup> {
        if self.engine_id != UTAU_ENGINE_ID {
            return Vec::new();
        }
        use freeloid_engine_utau::phonemizer::PhonemeNoteInput;
        fn input<'a>(
            note: &'a Note,
            index: usize,
            track: &'a Track,
            bank: Option<&'a freeloid_engine_utau::Voicebank>,
        ) -> PhonemeNoteInput<'a> {
            let color_index = note.phoneme_expression(index, "clr");
            PhonemeNoteInput {
                lyric: &note.lyric,
                tone: note.tone,
                tone_shift: note.phoneme_expression(index, "shft"),
                alternate: note.phoneme_expression(index, "alt"),
                color: color_index
                    .and_then(|index| bank?.info.voice_colors.get(index as usize))
                    .map(String::as_str),
                has_color_expression: color_index.is_some(),
                track_color: track.voice_color.as_deref(),
            }
        }
        let parent_descriptor = |abbr: &str| {
            self.expression_descriptors
                .iter()
                .find(|descriptor| descriptor.abbr == abbr)
                .or_else(|| expression_descriptors.get(abbr))
        };
        let parent_velocity = parent_descriptor("vel")
            .map(|descriptor| f64::from(descriptor.default_value))
            .unwrap_or(100.0);
        let parent_shift = parent_descriptor("shft")
            .map(|descriptor| descriptor.default_value as i32)
            .unwrap_or(0);
        let parent_alternate = parent_descriptor("alt")
            .map(|descriptor| descriptor.default_value as i32)
            .filter(|&value| value != 0);
        let parent_color = parent_descriptor("clr")
            .and_then(|descriptor| descriptor.options.get(descriptor.default_value as usize))
            .map(String::as_str)
            .unwrap_or("");
        let score_notes = notes
            .iter()
            .map(
                |note| freeloid_engine_utau::phonemizer::PhonemeScoreNoteInput {
                    position: note.position,
                    duration: note.duration,
                    phonemizer_id: note.phonemizer.as_deref(),
                    note: input(note, 0, self, bank),
                    vc: input(note, 1, self, bank),
                    pre_c: input(note, 2, self, bank),
                    velocity: note.phoneme_expression(0, "vel"),
                },
            )
            .collect::<Vec<_>>();
        let generated_groups = freeloid_engine_utau::phonemizer::process_part_output(
            freeloid_engine_utau::phonemizer::PhonemePartInput {
                notes: &score_notes,
                track_phonemizer_id: &self.phonemizer,
                part_start_tick: part.position,
                bank,
                parent_tone_shift: parent_shift,
                parent_alternate,
                parent_color,
                parent_velocity,
                ms_to_ticks: |ms| axis.tick(ms).round_ties_even() as i32,
                presamp_ms_to_ticks: |end_tick, ms| {
                    (axis.tick(axis.ms(end_tick) + ms).round_ties_even() - end_tick) as i32
                },
                ms_duration: |duration| axis.ms(f64::from(duration)),
            },
        );
        let mut groups = Vec::new();
        for generated_group in generated_groups {
            let note = &notes[generated_group.notes.start];
            for phone in generated_group.phonemes {
                let index = phone.index;
                let override_ = note.phoneme_overrides.get(&index);
                let alias = override_
                    .and_then(|value| value.phoneme.as_ref())
                    .filter(|alias| !alias.trim().is_empty())
                    .or_else(|| {
                        (index == 0)
                            .then_some(note.phoneme.as_ref())
                            .flatten()
                            .filter(|alias| !alias.trim().is_empty())
                    })
                    .cloned()
                    .unwrap_or(phone.phoneme);
                groups.push(PhonemeGroup {
                    notes: generated_group.notes.clone(),
                    phoneme_index: index,
                    alias,
                    offset: phone
                        .position
                        .saturating_add(override_.and_then(|value| value.offset).unwrap_or(0)),
                    preutter_delta: override_.and_then(|value| value.preutter_delta),
                    overlap_delta: override_.and_then(|value| value.overlap_delta),
                    attack_time_delta: override_.and_then(|value| value.attack_time_delta),
                    release_time_delta: override_.and_then(|value| value.release_time_delta),
                    phonemizer_expressions: phone
                        .expressions
                        .into_iter()
                        .filter(|expression| {
                            valid_phonemizer_expression(
                                &expression.abbr,
                                expression.value,
                                bank,
                                expression_descriptors,
                                &self.expression_descriptors,
                            )
                        })
                        .map(|expression| (expression.abbr, expression.value))
                        .collect(),
                    driven_expressions: BTreeMap::new(),
                });
            }
        }
        // UVoicePart.Validate keeps generation order and moves earlier phones back.
        let mut phone_positions = groups
            .iter()
            .map(|group| (notes[group.notes.start].position, group.offset))
            .collect::<Vec<_>>();
        freeloid_engine_utau::phonemizer::clamp_phone_offsets(&mut phone_positions);
        for (group, (_, offset)) in groups.iter_mut().zip(phone_positions) {
            group.offset = offset;
        }
        groups
    }

    pub fn new(name: String, voice_parts: Vec<VoicePart>) -> Self {
        Self {
            name,
            phonemizer: default_phonemizer(),
            engine_id: default_engine_id(),
            engine_selected: false,
            voicebank_path: None,
            voicebank_name: None,
            singer_name: None,
            engine_settings: EngineSettings::default(),
            singer_id: None,
            voice_color: None,
            expression_descriptors: Vec::new(),
            voice_parts,
            audio_parts: Vec::new(),
            mute: false,
            solo: false,
            volume: 1.0,
            pan: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    #[serde(default = "new_id")]
    pub id: Uuid,
    pub name: String,
    #[serde(default = "default_tempo")]
    pub bpm: f64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tempos: BTreeMap<i32, f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meters: BTreeMap<i32, (u8, u8)>,
    #[serde(default = "default_expression_descriptors")]
    pub expression_descriptors: BTreeMap<String, ExpressionDescriptor>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expression_graphs: Vec<ExpressionGraph>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub default_expression_graphs: BTreeMap<String, String>,
    #[serde(default = "default_time_signature_numerator")]
    pub time_signature_numerator: u8,
    #[serde(default = "default_time_signature_denominator")]
    pub time_signature_denominator: u8,
    #[serde(default)]
    pub metronome: bool,
    #[serde(default = "default_tracks")]
    pub tracks: Vec<Track>,
}

fn default_tempo() -> f64 {
    120.0
}
fn default_time_signature_numerator() -> u8 {
    4
}
fn default_time_signature_denominator() -> u8 {
    4
}
fn default_tracks() -> Vec<Track> {
    vec![Track::new(
        tr!("model.default_track_name", "Track 1"),
        vec![VoicePart {
            name: tr!("model.default_voice_part", "Voice Part 1"),
            position: 0,
            notes: Vec::new(),
            ..Default::default()
        }],
    )]
}

impl Default for Project {
    fn default() -> Self {
        Self {
            id: new_id(),
            name: tr!("model.untitled_project", "Untitled Freeloid Project"),
            bpm: 120.0,
            tempos: Default::default(),
            meters: Default::default(),
            expression_descriptors: default_expression_descriptors(),
            expression_graphs: Vec::new(),
            default_expression_graphs: BTreeMap::new(),
            time_signature_numerator: 4,
            time_signature_denominator: 4,
            metronome: false,
            tracks: default_tracks(),
        }
    }
}

impl Project {
    pub fn set_track_solo(&mut self, selected: usize, solo: bool, additionally: bool) {
        if selected >= self.tracks.len() {
            return;
        }
        if solo && !additionally {
            for (index, track) in self.tracks.iter_mut().enumerate() {
                track.solo = index == selected;
            }
        } else {
            self.tracks[selected].solo = solo;
        }
    }

    pub fn from_loid(text: &str) -> Result<Self, String> {
        Self::from_project_text(text)
    }

    fn from_project_text(text: &str) -> Result<Self, String> {
        let mut value: serde_yaml::Value = serde_yaml::from_str(text).map_err(|e| e.to_string())?;
        let ms = 125. / value["bpm"].as_f64().unwrap_or(120.).clamp(30., 300.);
        if let Some(tracks) = value
            .get_mut("tracks")
            .and_then(serde_yaml::Value::as_sequence_mut)
        {
            for track in tracks {
                if let Some(parts) = track
                    .get_mut("voice_parts")
                    .and_then(serde_yaml::Value::as_sequence_mut)
                {
                    for part in parts {
                        if let Some(notes) = part
                            .get_mut("notes")
                            .and_then(serde_yaml::Value::as_sequence_mut)
                        {
                            for note in notes {
                                if let Some(points) = note
                                    .get_mut("pitch_curve")
                                    .and_then(serde_yaml::Value::as_sequence_mut)
                                {
                                    let mut migrated = false;
                                    for point in points {
                                        if let (Some(x), Some(y)) = (
                                            point["position"].as_f64(),
                                            point["deviation"].as_f64(),
                                        ) {
                                            point["x"] = (x * ms).into();
                                            point["y"] = y.into();
                                            migrated = true;
                                        }
                                    }
                                    if migrated {
                                        note["snap_first"] = false.into();
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        let mut project: Self = serde_yaml::from_value(value).map_err(|e| e.to_string())?;
        project.validate();
        Ok(project)
    }
    pub fn validate(&mut self) {
        self.tempos
            .retain(|tick, bpm| *tick > 0 && bpm.is_finite() && *bpm > 0.);
        self.meters
            .retain(|bar, (num, den)| *bar > 0 && *num > 0 && den.is_power_of_two() && *den <= 32);
        for part in self.tracks.iter_mut().flat_map(|t| &mut t.voice_parts) {
            part.validate_pitch();
        }
    }
    pub fn beat(&self) -> i32 {
        1920 / self.time_signature_denominator.max(1) as i32
    }
    pub fn bar(&self) -> i32 {
        self.beat() * self.time_signature_numerator.max(1) as i32
    }
    pub fn end(&self) -> i32 {
        self.tracks
            .iter()
            .flat_map(|t| {
                t.voice_parts
                    .iter()
                    .map(|p| p.position.saturating_add(p.length(self.bar())))
                    .chain(t.audio_parts.iter().map(AudioPart::end))
            })
            .max()
            .unwrap_or(0)
    }
    pub fn demo() -> Self {
        let mut project = Self::default();
        project.name = tr!("model.demo_project", "Freeloid • First Song");
        project.tracks = vec![
            Track::new(
                tr!("model.demo_lead", "Lead Vocal"),
                vec![VoicePart {
                    name: tr!("model.demo_verse", "Verse"),
                    position: 0,
                    notes: vec![
                        demo_note(0, 60, 480, "a"),
                        demo_note(480, 62, 480, "i"),
                        demo_note(960, 64, 480, "u"),
                        demo_note(1440, 67, 480, "e"),
                        demo_note(1920, 69, 960, "o"),
                        demo_note(2880, 67, 480, "a"),
                        demo_note(3360, 64, 480, "i"),
                        demo_note(3840, 62, 960, "a"),
                    ],
                    ..Default::default()
                }],
            ),
            Track::new(
                tr!("model.demo_harmony", "Harmony"),
                vec![VoicePart {
                    name: tr!("model.demo_backing", "Backing"),
                    position: 0,
                    notes: vec![
                        demo_note(0, 67, 960, "a"),
                        demo_note(960, 69, 960, "a"),
                        demo_note(1920, 72, 960, "a"),
                        demo_note(2880, 71, 960, "a"),
                    ],
                    ..Default::default()
                }],
            ),
            Track::new(
                tr!("model.demo_bass", "Bass"),
                vec![VoicePart {
                    name: tr!("model.demo_low_line", "Low line"),
                    position: 0,
                    notes: vec![
                        demo_note(0, 48, 960, "a"),
                        demo_note(960, 45, 960, "a"),
                        demo_note(1920, 41, 960, "a"),
                        demo_note(2880, 43, 960, "a"),
                    ],
                    ..Default::default()
                }],
            ),
        ];
        project.validate();
        project
    }
}

#[cfg(test)]
mod model_tests {
    use super::{
        EngineSettings, ExpressionDescriptor, Note, SynthVNoteSettings, SynthVPartSettings, Track,
        VoicePart, default_expression_descriptors, valid_phonemizer_expression,
    };

    #[test]
    fn engine_settings_round_trip_with_legacy_flat_track_fields() {
        let mut track = Track::new("Singer".into(), Vec::new());
        track.engine_settings = EngineSettings {
            synthv_language: Some("japanese".into()),
            synthv_seed: 123,
            utau_resampler: Some("worldline".into()),
            ..EngineSettings::default()
        };

        let value = serde_json::to_value(&track).unwrap();
        assert_eq!(value["synthv_language"], "japanese");
        assert_eq!(value["synthv_seed"], 123);
        assert_eq!(value["utau_resampler"], "worldline");
        assert!(value.get("engine_settings").is_none());

        let decoded: Track = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.engine_settings, track.engine_settings);

        let mut note = Note::new(0, 240, 60, "a".into());
        note.engine_settings = SynthVNoteSettings {
            synthv_pitch_seed: Some(77),
            synthv_expression_x: 0.25,
            synthv_language_override: Some("english".into()),
            synthv_phoneset_override: Some("arpabet".into()),
            ..SynthVNoteSettings::default()
        };
        let note_value = serde_json::to_value(&note).unwrap();
        assert_eq!(note_value["synthv_pitch_seed"], 77);
        assert_eq!(note_value["synthv_expression_x"], 0.25);
        assert_eq!(note_value["synthv_language_override"], "english");
        assert_eq!(note_value["synthv_phoneset_override"], "arpabet");
        assert!(note_value.get("engine_settings").is_none());
        let decoded_note: Note = serde_json::from_value(note_value).unwrap();
        assert_eq!(decoded_note.engine_settings, note.engine_settings);

        let part = VoicePart {
            engine_settings: SynthVPartSettings {
                synthv_pitch_offset: 35,
                ..SynthVPartSettings::default()
            },
            ..VoicePart::default()
        };
        let part_value = serde_json::to_value(&part).unwrap();
        assert_eq!(part_value["synthv_pitch_offset"], 35);
        assert!(part_value.get("engine_settings").is_none());
        let decoded_part: VoicePart = serde_json::from_value(part_value).unwrap();
        assert_eq!(decoded_part.engine_settings, part.engine_settings);
    }

    #[test]
    fn suggestions_match_known_scalar_descriptor_types_and_ranges() {
        let standard = default_expression_descriptors();
        assert!(valid_phonemizer_expression(
            "vel",
            120.5,
            None,
            &standard,
            &[]
        ));
        assert!(!valid_phonemizer_expression(
            "vel",
            200.1,
            None,
            &standard,
            &[]
        ));
        assert!(valid_phonemizer_expression(
            "modp",
            99.5,
            None,
            &standard,
            &[]
        ));
        assert!(!valid_phonemizer_expression(
            "pitd",
            0.,
            None,
            &standard,
            &[]
        ));
        assert!(!valid_phonemizer_expression(
            "unknown",
            1.,
            None,
            &standard,
            &[]
        ));
        assert!(!valid_phonemizer_expression(
            "vel",
            f32::NAN,
            None,
            &standard,
            &[]
        ));
        let custom = ExpressionDescriptor {
            name: "Custom scalar".into(),
            abbr: "cust".into(),
            type_code: 0,
            min: -2.,
            max: 3.,
            default_value: 0.,
            options: vec![],
            flag: None,
            skip_output_if_default: false,
            is_flag: false,
        };
        assert!(valid_phonemizer_expression(
            "cust",
            2.5,
            None,
            &standard,
            &[custom.clone()]
        ));
        assert!(!valid_phonemizer_expression(
            "cust",
            3.1,
            None,
            &standard,
            &[custom]
        ));
        let mut project = standard;
        project.insert(
            "userexp".into(),
            ExpressionDescriptor {
                name: "Project expression".into(),
                abbr: "userexp".into(),
                type_code: 0,
                min: 0.,
                max: 10.,
                default_value: 5.,
                options: vec![],
                flag: None,
                skip_output_if_default: false,
                is_flag: false,
            },
        );
        assert!(valid_phonemizer_expression(
            "userexp",
            9.,
            None,
            &project,
            &[]
        ));
        let track_override = ExpressionDescriptor {
            name: "Track curve".into(),
            abbr: "userexp".into(),
            type_code: 2,
            min: 0.,
            max: 10.,
            default_value: 0.,
            options: vec![],
            flag: None,
            skip_output_if_default: false,
            is_flag: false,
        };
        assert!(!valid_phonemizer_expression(
            "userexp",
            9.,
            None,
            &project,
            &[track_override]
        ));
    }
}

fn demo_note(position: i32, tone: i32, duration: i32, lyric: &str) -> Note {
    Note::new(position, duration, tone, lyric.into())
}
