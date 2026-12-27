use std::path::PathBuf;

/// Engine-neutral voice entry exposed to the application picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceChoice {
    pub engine_id: String,
    pub name: String,
    pub root_path: PathBuf,
    pub voice_path: PathBuf,
    pub subtitle: String,
    pub artwork_path: Option<PathBuf>,
    pub default_phonemizer: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceProviderProgress {
    pub completed: usize,
    pub total: usize,
    pub stage: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VoiceProviderScan {
    pub voices: Vec<VoiceChoice>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceProviderInstall {
    pub voice: VoiceChoice,
    pub already_installed: bool,
}

pub type VoiceProviderProgressCallback = dyn FnMut(VoiceProviderProgress) + Send;

/// Engine-owned filesystem operations exposed through an engine-neutral
/// catalog/import contract. UI and worker lifecycle remain application-owned.
pub struct VoiceProvider {
    pub scan: fn(
        &std::path::Path,
        &mut VoiceProviderProgressCallback,
    ) -> Result<VoiceProviderScan, String>,
    pub install: fn(
        &std::path::Path,
        &std::path::Path,
        &mut VoiceProviderProgressCallback,
    ) -> Result<VoiceProviderInstall, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EngineSetting {
    pub id: String,
    pub label: String,
    pub value: EngineSettingValue,
    pub help: Option<String>,
    pub placeholder: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EngineSettingValue {
    Choice {
        selected: Option<String>,
        options: Vec<(Option<String>, String)>,
    },
    Unsigned(u32),
    Text(Option<String>),
    Slider {
        value: f32,
        minimum: f32,
        maximum: f32,
    },
    Information(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineSettingsContext {
    pub languages: Vec<String>,
    pub styles: Vec<String>,
    /// Selectable voice/speaker labels exposed by the engine, in index order.
    pub voices: Vec<String>,
    pub model_version: Option<u8>,
    pub scan_pending: bool,
}

/// Engine-neutral settings read from a loaded voice for the inspector.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineVoiceSettings {
    pub languages: Vec<String>,
    pub styles: Vec<String>,
    /// Selectable voice/speaker labels exposed by the engine, in index order.
    pub voices: Vec<String>,
    pub model_version: Option<u8>,
}

/// Engine-neutral input for rendering a single keyboard preview tone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyboardPreviewRequest {
    pub voicebank_path: PathBuf,
    pub tone: i32,
    pub voice_color: Option<String>,
    pub language: Option<String>,
    pub speaker: Option<String>,
    pub seed: u32,
    pub pitch_seed: u32,
}

/// Engine-neutral mono audio used by the keyboard preview cache.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyboardReference {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}
