use std::collections::BTreeMap;

use serde::Serialize;

use super::{Result, VoiceError, VoiceFamily, archive::ResourceId};

pub(super) const CONFIGURATION_ID: ResourceId = ResourceId([
    0x21, 0x19, 0x4a, 0xe9, 0x56, 0x77, 0x3e, 0x78, 0x8d, 0x0e, 0x8c, 0xe2, 0xd3, 0x26, 0xbc, 0x44,
]);


#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Sv1F0ModelConfig {
    pub temperature: f32,
    pub position_scale: f32,
    pub flagged_temperature_scale: f32,
    pub expressiveness_offset: f32,
    pub expressiveness_scale: f32,
    pub min_midi: i32,
    pub max_midi: i32,
    pub position_a: f32,
    #[serde(skip)]
    pub temperature_override: Option<f32>,
    #[serde(skip)]
    pub position_scale_override: Option<f32>,
    #[serde(skip)]
    pub flagged_temperature_scale_override: Option<f32>,
}

impl Default for Sv1F0ModelConfig {
    fn default() -> Self {
        Self {
            temperature: 0.8,
            position_scale: 1.0,
            flagged_temperature_scale: 0.7,
            expressiveness_offset: 0.0,
            expressiveness_scale: 1.0,
            min_midi: 36,
            max_midi: 79,
            position_a: 0.995,
            temperature_override: None,
            position_scale_override: None,
            flagged_temperature_scale_override: None,
        }
    }
}

impl Sv1F0ModelConfig {
    pub fn resolve_model_params(&self, payload: [f32; 3]) -> (f32, f32, f32) {
        (
            self.temperature_override.unwrap_or(payload[0]),
            self.position_scale_override.unwrap_or(payload[1]),
            self.flagged_temperature_scale_override.unwrap_or(payload[2]),
        )
    }

    pub fn parse(raw: Option<&str>) -> Result<Self> {
        let mut config = Self::default();
        let Some(raw) = raw else {
            return Ok(config);
        };
        let tokens: Vec<&str> = raw.split_whitespace().collect();
        if tokens.len() > 8 {
            return Err(VoiceError::new("SV1 f0model-configs has too many fields"));
        }
        let parse_f32 = |token: &str, non_negative: bool, label: &str| -> Result<f32> {
            let value = token
                .parse::<f32>()
                .map_err(|_| VoiceError::new(format!("Invalid SV1 {label} config value: {token}")))?;
            if !value.is_finite() || (non_negative && value < 0.0) {
                return Err(VoiceError::new(format!("Invalid SV1 {label} config value: {token}")));
            }
            Ok(value)
        };
        let parse_i32 = |token: &str, label: &str| -> Result<i32> {
            let value = token
                .parse::<i32>()
                .map_err(|_| VoiceError::new(format!("Invalid SV1 {label} config value: {token}")))?;
            if !(0..=127).contains(&value) {
                return Err(VoiceError::new(format!("Out-of-range SV1 {label} config value: {token}")));
            }
            Ok(value)
        };
        for (index, &token) in tokens.iter().enumerate() {
            if token == "_" {
                continue;
            }
            match index {
                0 => {
                    let value = parse_f32(token, true, "f0model-configs[0]")?;
                    config.temperature = value;
                    config.temperature_override = Some(value);
                }
                1 => {
                    let value = parse_f32(token, true, "f0model-configs[1]")?;
                    config.position_scale = value;
                    config.position_scale_override = Some(value);
                }
                2 => {
                    let value = parse_f32(token, true, "f0model-configs[2]")?;
                    config.flagged_temperature_scale = value;
                    config.flagged_temperature_scale_override = Some(value);
                }
                3 => config.expressiveness_offset = parse_f32(token, false, "f0model-configs[3]")?,
                4 => config.expressiveness_scale = parse_f32(token, true, "f0model-configs[4]")?,
                5 => config.min_midi = parse_i32(token, "f0model-configs[5]")?,
                6 => config.max_midi = parse_i32(token, "f0model-configs[6]")?,
                7 => config.position_a = parse_f32(token, true, "f0model-configs[7]")?,
                _ => unreachable!(),
            }
        }
        if config.min_midi > config.max_midi {
            return Err(VoiceError::new("SV1 f0model-configs min MIDI exceeds max MIDI"));
        }
        Ok(config)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Sv1VoiceFeatures {
    pub f0_vibmod: bool,
    pub f0_orn: bool,
    pub timbre_enhancement: bool,
    pub hdvm: bool,
    pub arpabet_twdw: bool,
    pub rap_languages: Vec<String>,
    pub musical_preference: String,
    pub f0_configs: Sv1F0ModelConfig,
}

impl Default for Sv1VoiceFeatures {
    fn default() -> Self {
        Self {
            f0_vibmod: false,
            f0_orn: false,
            timbre_enhancement: false,
            hdvm: false,
            arpabet_twdw: false,
            rap_languages: Vec::new(),
            musical_preference: "sing".to_owned(),
            f0_configs: Sv1F0ModelConfig::default(),
        }
    }
}

fn parse_rap_languages(raw: &str) -> Vec<String> {
    raw.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';'))
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

#[derive(Serialize)]
pub struct VoiceConfiguration {
    pub family: VoiceFamily,
    pub model_version: u8,
    pub f0_enhancement: Option<f32>,
    pub name: String,
    pub version: String,
    pub vendor: String,
    pub default_language: String,
    pub supported_languages: Vec<String>,
    pub styles: Vec<String>,
    pub speakers: Vec<super::Speaker>,
    pub sv1_features: Sv1VoiceFeatures,
    pub additional_fields: usize,
    pub parser_scope: &'static str,
    #[serde(skip)]
    _uninterpreted: BTreeMap<String, String>,
}

impl VoiceConfiguration {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| VoiceError::new("Voice configuration is not UTF-8"))?;
        let mut fields = BTreeMap::new();
        // Both model generations use `key value\n`. Values are kept literally;
        // reject duplicate keys so configuration values remain unambiguous.
        for line in text.lines() {
            let (key, value) = line
                .split_once(' ')
                .filter(|(key, value)| !key.is_empty() && !value.is_empty())
                .ok_or_else(|| VoiceError::new("Unsupported voice configuration line grammar"))?;
            if fields.insert(key.to_owned(), value.to_owned()).is_some() {
                return Err(VoiceError::new(
                    "Duplicate voice configuration field is unsupported",
                ));
            }
        }
        let model_version = match fields.remove("model-version").as_deref() {
            None | Some("1") => 1,
            Some("2") => 2,
            _ => return Err(VoiceError::new("Unsupported voice model-version")),
        };
        let name = take(&mut fields, "name")?;
        let version = take(&mut fields, "version")?;
        let vendor = take(&mut fields, "vendor")?;
        let default_language = take(&mut fields, "default_language")?;
        let supported_languages = take(&mut fields, "supported_languages")?
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let styles = fields
            .remove("style_config")
            .filter(|value| !value.is_empty())
            .map(|value| value.split(',').map(str::to_owned).collect::<Vec<_>>())
            .unwrap_or_default();
        let speakers = fields
            .remove("subspeaker_config")
            .map(|text| super::speakers::Speaker::parse(&text))
            .transpose()?
            .unwrap_or_default();
        if !supported_languages.contains(&default_language) || styles.iter().any(String::is_empty) {
            return Err(VoiceError::new("Invalid voice language or style metadata"));
        }
        if styles.iter().any(|style| style.contains('=')) {
            return Err(VoiceError::new(
                "Extended voice style configuration grammar is not implemented",
            ));
        }
        Ok(Self {
            family: if model_version == 1 {
                VoiceFamily::Sv2Compatible
            } else {
                VoiceFamily::Sv2
            },
            model_version,
            f0_enhancement: None,
            name,
            version,
            vendor,
            default_language,
            supported_languages,
            styles,
            speakers,
            sv1_features: Sv1VoiceFeatures::default(),
            additional_fields: fields.len(),
            parser_scope: "observed model-version 1/2 key-space-value grammar; extended style grammar and duplicate policy not recovered",
            _uninterpreted: fields,
        })
    }

    pub(super) fn from_nofs(mut fields: BTreeMap<String, String>) -> Result<Self> {
        let kind = take(&mut fields, ".type")?;
        if !matches!(kind.as_str(), "mu" | "dds") {
            return Err(VoiceError::new(
                "This SV1 voice type is unsupported; only DDS AI voices are supported",
            ));
        }
        let f0_configs = Sv1F0ModelConfig::parse(fields.remove("f0model-configs").as_deref())?;
        let hdvm = fields.remove(".hdvm").is_some_and(|value| value == "true");
        let arpabet_twdw = fields
            .remove(".arpabet-twdw")
            .is_some_and(|value| value == "true");
        let f0_vibmod = fields.remove(".feature_f0_vibmod").is_some();
        let f0_orn = fields.remove(".feature_f0_orn").is_some();
        let timbre_enhancement = fields.remove(".feature_timbre_enhancement").is_some();
        let rap_languages = fields
            .remove(".feature_rap_languages")
            .map(|value| parse_rap_languages(&value))
            .unwrap_or_default();
        let musical_preference = fields
            .remove(".musical_preference")
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "sing".to_owned());
        let name = take(&mut fields, ".name")?;
        let version = take(&mut fields, ".version")?;
        let vendor = take(&mut fields, ".vendor")?;
        let default_language = take(&mut fields, ".language")?;
        let supported_languages = match fields.remove(".multi") {
            Some(value) => value.split_whitespace().map(str::to_owned).collect(),
            None => vec![default_language.clone()],
        };
        let styles = fields
            .remove(".timbre_styles")
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let f0_enhancement = fields
            .remove(".feature_f0_enhancement")
            .map(|value| {
                if value.is_empty() {
                    Ok(1.0)
                } else {
                    value
                        .parse::<f32>()
                        .map_err(|_| VoiceError::new("SV1 F0 enhancement is invalid"))
                }
            })
            .transpose()?;
        if name.is_empty()
            || vendor.is_empty()
            || version.parse::<u32>().is_err()
            || !supported_languages.contains(&default_language)
            || f0_enhancement.is_some_and(|value| !value.is_finite() || value < 0.0)
        {
            return Err(VoiceError::new("SV1 voice configuration is invalid"));
        }
        Ok(Self {
            family: VoiceFamily::Sv1,
            model_version: 1,
            f0_enhancement,
            name,
            version,
            vendor,
            default_language,
            supported_languages,
            styles,
            speakers: Vec::new(),
            sv1_features: Sv1VoiceFeatures {
                f0_vibmod,
                f0_orn,
                timbre_enhancement,
                hdvm,
                arpabet_twdw,
                rap_languages,
                musical_preference,
                f0_configs,
            },
            additional_fields: fields.len(),
            parser_scope: "SV1 AI NOFS public metadata; DDS model family",
            _uninterpreted: fields,
        })
    }
}
fn take(fields: &mut BTreeMap<String, String>, key: &str) -> Result<String> {
    fields
        .remove(key)
        .ok_or_else(|| VoiceError::new(format!("Missing voice configuration field: {key}")))
}
