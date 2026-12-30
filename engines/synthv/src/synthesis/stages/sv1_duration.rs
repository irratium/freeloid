//! Six-child duration program for SV1 NOFS models.
//!
//! Its conditioning is a stored model vector. It has neither a session identity
//! projection nor the impulse heads of the newer duration programs.

mod configuration;
mod encoding;
mod frontend;
mod g5;
mod postprocess;

use crate::synthesis::voice::{PreparedTree, Result, VoiceError};

use super::duration::{DurationPrediction, DurationRecord, DurationResult};
use configuration::Configuration;

enum Program {
    Legacy {
        children: [usize; 6],
        configuration: Configuration,
    },
    G5(g5::Program),
}

pub struct Sv1DurationStage<'a> {
    tree: &'a PreparedTree,
    program: Program,
}

pub struct Sv1DurationResult {
    pub result: DurationResult,
    /// Derived record targets after stop/semivowel time borrowing. The F0
    /// note clock consumes these values rather than the original score times.
    pub record_seconds: Vec<f64>,
}

impl<'a> Sv1DurationStage<'a> {
    pub fn prepare(tree: &'a PreparedTree) -> Result<Self> {
        let root = tree.node(tree.root_index())?;
        if root.type_id != crate::synthesis::voice::embedded::types::DURATION_TYPE_ID {
            return Err(VoiceError::new("Not an original SV1 duration model"));
        }
        let program = if root.children.len() == 6 {
            let (configuration, children) = configuration::validate(tree)?;
            Program::Legacy {
                children,
                configuration,
            }
        } else {
            Program::G5(g5::Program::prepare(tree)?)
        };
        Ok(Self { tree, program })
    }

    pub fn predict_explicit(&self, records: &[DurationRecord]) -> Result<Sv1DurationResult> {
        match &self.program {
            Program::Legacy {
                children,
                configuration,
            } => self.predict_legacy(records, children, *configuration),
            Program::G5(program) => g5::predict(self.tree, program, records),
        }
    }

    fn predict_legacy(
        &self,
        records: &[DurationRecord],
        children: &[usize; 6],
        configuration: Configuration,
    ) -> Result<Sv1DurationResult> {
        let phones = frontend::prepare(self.tree, children[0], records)?;
        let scalars = if phones.is_empty() {
            Vec::new()
        } else {
            let features = encoding::encode(self.tree, children, configuration, &phones)?;
            let scalars = self.tree.execute_node(children[1], &features)?;
            if scalars.len() != phones.len() || scalars.iter().any(|value| !value.is_finite()) {
                return Err(VoiceError::new(
                    "SV1 duration must produce one finite scalar per phone",
                ));
            }
            scalars
        };
        let (durations, record_seconds) =
            postprocess::execute(self.tree, children[0], records, &scalars)?;
        let mut result = DurationResult::new(
            records,
            DurationPrediction {
                phones,
                scalars,
                impulse_values: Vec::new(),
                impulse_positions: Vec::new(),
                default_impulse_values: Vec::new(),
                default_impulse_positions: Vec::new(),
            },
            durations.clone(),
            durations,
        )?;
        result.supports_timing = false;
        result.supports_strength = false;
        Ok(Sv1DurationResult {
            result,
            record_seconds,
        })
    }
}
