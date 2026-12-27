use super::*;

mod phonemes;
mod pitch;
pub(super) use phonemes::apply_expression_graph_phonemes;
pub(super) use pitch::apply_expression_graph_pitch;

#[derive(Clone, Debug, Default)]
pub(super) struct PhasePitchCurve {
    pub(super) values: Vec<f32>,
    pub(super) notes: Vec<f32>,
    pub(super) vibrato: Vec<f32>,
    pub(super) parametric: Vec<f32>,
    pub(super) start_tick: i32,
    pub(super) driven_curves: BTreeMap<String, Vec<f32>>,
}
