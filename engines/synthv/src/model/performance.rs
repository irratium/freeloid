use super::{Extra, Note};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NoteMode {
    #[default]
    Singing,
    Rap,
}

impl NoteMode {
    pub fn id(self) -> &'static str {
        match self {
            Self::Singing => "singing",
            Self::Rap => "rap",
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "singing" => Ok(Self::Singing),
            "rap" => Ok(Self::Rap),
            _ => Err(format!("Unsupported note mode: {value}")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct NotePerformance {
    pub mode: NoteMode,
    pub expression_x: f64,
    pub expression_y: f64,
    pub vibrato: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r_tone: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r_intonation: Option<f32>,
}

impl Default for NotePerformance {
    fn default() -> Self {
        Self {
            mode: NoteMode::Singing,
            expression_x: 0.0,
            expression_y: 0.0,
            vibrato: 1.0,
            r_tone: None,
            r_intonation: None,
        }
    }
}

impl NotePerformance {
    pub const EXPRESSION_MIN: f64 = -1.0;
    pub const EXPRESSION_MAX: f64 = 1.0;
    pub const VIBRATO_MIN: f64 = 0.0;
    pub const VIBRATO_MAX: f64 = 2.0;
    pub const RAP_TONE_MIN: f32 = -5.0;
    pub const RAP_TONE_MAX: f32 = 1.0;
    pub const RAP_INTONATION_MIN: f32 = -0.5;
    pub const RAP_INTONATION_MAX: f32 = 0.5;

    pub fn from_note(note: &Note) -> Result<Self, String> {
        Self::read_accent(&note.extra)?;
        Self::from_parts(&note.musical_type, &note.attributes)
    }

    pub fn read_accent(extra: &Extra) -> Result<Option<u8>, String> {
        match extra.get("accent") {
            None => Ok(None),
            Some(serde_json::Value::String(value)) if value.is_empty() => Ok(None),
            Some(serde_json::Value::String(value))
                if matches!(value.as_str(), "1" | "2" | "3" | "4" | "5") =>
            {
                Ok(Some(value.as_bytes()[0] - b'0'))
            }
            Some(_) => Err("Rap accent must be an empty string or a string from 1 to 5".into()),
        }
    }

    pub fn from_parts(musical_type: &str, attributes: &Extra) -> Result<Self, String> {
        let value = Self {
            mode: NoteMode::parse(musical_type)?,
            expression_x: read_number(attributes, "expValueX", 0.0)?,
            expression_y: read_number(attributes, "expValueY", 0.0)?,
            vibrato: read_number(attributes, "dF0VbrMod", 1.0)?,
            r_tone: read_optional(attributes, "rTone")?,
            r_intonation: read_optional(attributes, "rIntonation")?,
        };
        value.validate()?;
        Ok(value)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !Self::valid_expression(self.expression_x, self.expression_y) {
            return Err("Performance coordinates must be finite values between -1 and 1".into());
        }
        if !Self::valid_vibrato(self.vibrato) {
            return Err("Vibrato modulation must be a finite value between 0 and 2".into());
        }
        if !Self::valid_rap_tone(self.r_tone) {
            return Err("Rap tone must be a finite value between -5 and 1".into());
        }
        if !Self::valid_rap_intonation(self.r_intonation) {
            return Err("Rap intonation must be a finite value between -0.5 and 0.5".into());
        }
        Ok(())
    }

    pub fn valid_expression(x: f64, y: f64) -> bool {
        [x, y]
            .into_iter()
            .all(|value| (Self::EXPRESSION_MIN..=Self::EXPRESSION_MAX).contains(&value))
    }

    pub fn valid_vibrato(value: f64) -> bool {
        (Self::VIBRATO_MIN..=Self::VIBRATO_MAX).contains(&value)
    }

    pub fn valid_rap_tone(value: Option<f32>) -> bool {
        value.is_none_or(|value| (Self::RAP_TONE_MIN..=Self::RAP_TONE_MAX).contains(&value))
    }

    pub fn valid_rap_intonation(value: Option<f32>) -> bool {
        value.is_none_or(|value| {
            (Self::RAP_INTONATION_MIN..=Self::RAP_INTONATION_MAX).contains(&value)
        })
    }

    pub fn write_expression(note: &mut Note, x: f64, y: f64) {
        write_number(&mut note.attributes, "expValueX", x, 0.0);
        write_number(&mut note.attributes, "expValueY", y, 0.0);
    }

    pub fn write_vibrato(note: &mut Note, value: f64) {
        write_number(&mut note.attributes, "dF0VbrMod", value, 1.0);
    }

    pub fn write_rap_tone(note: &mut Note, value: Option<f32>) {
        write_optional(&mut note.attributes, "rTone", value);
    }

    pub fn write_rap_intonation(note: &mut Note, value: Option<f32>) {
        write_optional(&mut note.attributes, "rIntonation", value);
    }
}

fn read_number(attributes: &Extra, key: &str, default: f64) -> Result<f64, String> {
    match attributes.get(key) {
        None => Ok(default),
        Some(value) => value
            .as_f64()
            .map(|value| f64::from(value as f32))
            .filter(|value| value.is_finite())
            .ok_or_else(|| format!("Note attribute {key} must be a finite number")),
    }
}

fn read_optional(attributes: &Extra, key: &str) -> Result<Option<f32>, String> {
    attributes
        .contains_key(key)
        .then(|| read_number(attributes, key, 0.0).map(|value| value as f32))
        .transpose()
}

fn write_number(attributes: &mut Extra, key: &str, value: f64, default: f64) {
    let value = f64::from(value as f32);
    if value == default {
        attributes.remove(key);
    } else {
        attributes.insert(key.into(), value.into());
    }
}

fn write_optional(attributes: &mut Extra, key: &str, value: Option<f32>) {
    if let Some(value) = value {
        attributes.insert(key.into(), f64::from(value).into());
    } else {
        attributes.remove(key);
    }
}
