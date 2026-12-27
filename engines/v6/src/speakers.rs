//! Voice registration (`bank.json`) and dynamic speaker layout from models.

use std::path::Path;

use crate::error::{fail, Result};
use crate::json;
use crate::model_file::ModelFile;
use crate::networks;
use crate::util::read_text;

/// Bank component registration from `bank.json`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct V6Registration {
    pub pitch_model: String,
    pub timbre_model: String,
    pub np_idx: i32,
    pub timing_condition: Option<i32>,
    pub param_exp: i32,
    pub param_dyn: i32,
    /// Bitmask of supported language ids from `bank.json` (`Languages`).
    pub languages: i32,
}

impl V6Registration {
    pub fn timbre_row(&self) -> i32 {
        self.np_idx & 0xff
    }

    pub fn pitch_row(&self) -> i32 {
        (self.np_idx >> 8) & 0xff
    }

    /// Reads the registration for `bank_id` from `<location>/bank.json`.
    pub fn read(location: &Path, bank_id: &str) -> Result<Self> {
        let text = read_text(&location.join("bank.json"))?;
        let bank = json::parse(&text)?;
        let component = bank.get_property(&format!("Components\\{bank_id}"))?;
        let integer = |name: &str, fallback: i32| -> Result<i32> {
            match component.try_get_property(name)? {
                Some(value) => value.get_int32(),
                None => Ok(fallback),
            }
        };
        let pitch_model = component
            .get_property("PModelName")?
            .get_string()?
            .to_owned();
        let timbre_model = match component.try_get_property("TModelName")? {
            Some(value) => value.get_string()?.to_owned(),
            None => pitch_model.clone(),
        };
        let np_idx = integer("NPIdx", 0)?;
        let timing_condition = match component.try_get_property("TIdxs1")? {
            Some(value) => Some(value.get_int32()? & 0xff),
            None => None,
        };
        let param_exp = integer("ParamExp", 3000)?;
        let param_dyn = integer("ParamDyn", 3000)?;
        let languages = integer("Languages", 19)?;
        Ok(Self {
            pitch_model,
            timbre_model,
            np_idx,
            timing_condition,
            param_exp,
            param_dyn,
            languages,
        })
    }
}

/// One selectable speaker row for a timbre model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct V6Speaker {
    pub row: i32,
    pub name: String,
}

/// Speaker row counts discovered from the loaded networks themselves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeakerLayout {
    pub timbre_rows: usize,
    pub pitch_rows: usize,
}

fn pitch_model_path(directory: &Path, registration: &V6Registration) -> std::path::PathBuf {
    let named = directory.join(format!("{}.vpit", registration.pitch_model));
    if named.is_file() {
        named
    } else {
        directory.join("VOCALOID6.vpit")
    }
}

/// Reads the number of speaker rows from the timbre and pitch models.
pub fn layout(models: &str, registration: &V6Registration) -> Result<SpeakerLayout> {
    let directory = Path::new(models);
    let timbre = ModelFile::load(
        &directory.join(format!("{}.vtb2", registration.timbre_model)),
    )?;
    let pitch_path = pitch_model_path(directory, registration);
    let pitch = ModelFile::load(&pitch_path)?;
    let timbre_rows = networks::causal_stack_speaker_rows(
        timbre.root(),
        networks::keys::SYNTHESIS,
        128,
    )?;
    let pitch_rows = networks::causal_stack_speaker_rows(
        pitch.root(),
        crate::pitch_model::NET_KEY,
        65,
    )?;
    Ok(SpeakerLayout {
        timbre_rows,
        pitch_rows,
    })
}

/// Lists all speaker rows of the timbre model discovered at runtime.
pub fn available(models: &str, registration: &V6Registration) -> Result<Vec<V6Speaker>> {
    let layout = layout(models, registration)?;
    (0..layout.timbre_rows)
        .map(|row| {
            Ok(V6Speaker {
                row: row as i32,
                name: format!("Voice {}", row + 1),
            })
        })
        .collect()
}

/// Computes the `NPIdx` for a timbre speaker row using the model row counts.
pub fn np_idx(models: &str, registration: &V6Registration, row: i32) -> Result<i32> {
    let layout = layout(models, registration)?;
    if row < 0 || row as usize >= layout.timbre_rows {
        return fail(format!(
            "{} has no speaker row {} (model has {} rows).",
            registration.timbre_model, row, layout.timbre_rows
        ));
    }
    if row == registration.timbre_row() {
        return Ok(registration.np_idx);
    }
    let pitch_row = if (row as usize) < layout.pitch_rows {
        row
    } else if registration.pitch_row() >= 0
        && (registration.pitch_row() as usize) < layout.pitch_rows
    {
        registration.pitch_row()
    } else {
        return fail(format!(
            "{} has no pitch speaker row for timbre row {}.",
            registration.pitch_model, row
        ));
    };
    Ok(row | (pitch_row << 8))
}
