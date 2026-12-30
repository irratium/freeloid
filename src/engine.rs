use crate::model::{
    SYNTHV_ENGINE_ID, Track, UTAU_ENGINE_ID, V4_ENGINE_ID, V6_ENGINE_ID, V7_ENGINE_ID,
};
use crate::tr;
use freeloid_engine_api::{
    EngineSetting, EngineSettingValue, EngineSettingsContext, EngineVoiceSettings,
};

pub type KeyboardPreviewRenderer = fn(
    &freeloid_engine_api::KeyboardPreviewRequest,
) -> Result<freeloid_engine_api::KeyboardReference, String>;
pub type PreviewLyricLanguage = fn(Option<&str>, &[&str]) -> bool;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoiceAssignment<'a> {
    pub path: &'a str,
    pub name: &'a str,
    pub default_phonemizer: Option<&'a str>,
}

pub type VoiceAssignmentPolicy = fn(&mut Track, VoiceAssignment<'_>);
pub type ClearVoicePolicy = fn(&mut Track);
pub type DescribeTrackSettings = fn(&Track, &EngineSettingsContext) -> Vec<EngineSetting>;
pub type ApplyTrackSetting = fn(&mut Track, &str, EngineSettingValue) -> bool;
pub type ReplaceUnassignedTrack = fn(&Track) -> bool;
pub type VoiceSettingsProvider = fn(&std::path::Path) -> Result<EngineVoiceSettings, String>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Utau,
    SynthV,
    V4,
    V6,
    V7,
}

pub struct PhonemizerDescriptor {
    pub id: &'static str,
    pub name: &'static str,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EngineCapabilities {
    pub keyboard_preview_requires_scanned_voicebank: bool,
}

pub struct EngineDescriptor {
    pub id: &'static str,
    pub name: &'static str,
    pub backend: Backend,
    pub capabilities: EngineCapabilities,
    pub keyboard_preview: Option<KeyboardPreviewRenderer>,
    pub preview_lyric_is_english: Option<PreviewLyricLanguage>,
    pub assign_voice: VoiceAssignmentPolicy,
    pub clear_voice: ClearVoicePolicy,
    pub describe_settings: DescribeTrackSettings,
    pub apply_setting: ApplyTrackSetting,
    pub replace_unassigned_track: ReplaceUnassignedTrack,
    pub voice_provider: freeloid_engine_api::VoiceProvider,
    pub voice_settings: Option<VoiceSettingsProvider>,
    phonemizers: fn() -> Vec<PhonemizerDescriptor>,
}

impl EngineDescriptor {
    pub fn phonemizers(&self) -> Vec<PhonemizerDescriptor> {
        (self.phonemizers)()
    }
}

pub fn phonemizers(engine_id: &str) -> Vec<PhonemizerDescriptor> {
    find(engine_id).map_or_else(Vec::new, EngineDescriptor::phonemizers)
}

pub fn default_phonemizer_id(engine_id: &str) -> Option<&'static str> {
    find(engine_id).and_then(|engine| {
        (engine.phonemizers)()
            .first()
            .map(|phonemizer| phonemizer.id)
    })
}

pub fn phonemizer_name(engine_id: &str, phonemizer_id: &str) -> Option<String> {
    phonemizers(engine_id)
        .into_iter()
        .find(|phonemizer| phonemizer.id == phonemizer_id)
        .map(|phonemizer| phonemizer.name.to_owned())
}

pub fn supports_phonemizer(engine_id: &str, phonemizer_id: &str) -> bool {
    phonemizers(engine_id)
        .iter()
        .any(|phonemizer| phonemizer.id == phonemizer_id)
}

pub const ENGINES: &[EngineDescriptor] = &[
    EngineDescriptor {
        id: UTAU_ENGINE_ID,
        name: "UTAU",
        backend: Backend::Utau,
        capabilities: EngineCapabilities {
            keyboard_preview_requires_scanned_voicebank: true,
        },
        keyboard_preview: Some(freeloid_engine_utau::render_keyboard_preview),
        preview_lyric_is_english: None,
        assign_voice: |track, assignment| {
            track.voicebank_path = Some(assignment.path.to_owned());
            track.voicebank_name = Some(assignment.name.to_owned());
            track.singer_name = Some(assignment.name.to_owned());
            track.singer_id = Some(assignment.name.to_owned());
            track.voice_color = None;
            if let Some(phonemizer) = assignment
                .default_phonemizer
                .filter(|id| supports_phonemizer(UTAU_ENGINE_ID, id))
            {
                track.phonemizer = phonemizer.to_owned();
            }
        },
        clear_voice: |track| {
            track.voicebank_path = None;
            track.voicebank_name = None;
            track.singer_id = None;
            track.singer_name = None;
            track.voice_color = None;
        },
        describe_settings: |_, _| Vec::new(),
        apply_setting: |_, _, _| false,
        replace_unassigned_track: crate::is_empty_voice_track,
        voice_provider: freeloid_engine_api::VoiceProvider {
            scan: freeloid_engine_utau::scan_voice_choices,
            install: freeloid_engine_utau::install_voice_choice,
        },
        voice_settings: None,
        phonemizers: || {
            freeloid_engine_utau::phonemizer::Phonemizer::ALL
                .into_iter()
                .map(|kind| PhonemizerDescriptor {
                    id: kind.id(),
                    name: kind.name(),
                })
                .collect()
        },
    },
    EngineDescriptor {
        id: SYNTHV_ENGINE_ID,
        name: "SynthV",
        backend: Backend::SynthV,
        capabilities: EngineCapabilities {
            keyboard_preview_requires_scanned_voicebank: false,
        },
        keyboard_preview: Some(freeloid_engine_synthv::render_keyboard_preview),
        preview_lyric_is_english: Some(freeloid_engine_synthv::preview_lyric_is_english),
        assign_voice: |track, assignment| {
            track.voicebank_path = Some(assignment.path.to_owned());
            track.voicebank_name = Some(assignment.name.to_owned());
            track.singer_name = Some(assignment.name.to_owned());
            track.singer_id = Some(assignment.name.to_owned());
            track.voice_color = None;
            track.engine_settings.synthv_language = None;
            track.engine_settings.synthv_style_weights.clear();
            track.engine_settings.synthv_model_identity = None;
            track.engine_settings.synthv_speaker = None;
            track.engine_settings.synthv_loudness = 0.0;
            track.engine_settings.synthv_tension = 0.0;
            track.engine_settings.synthv_breathiness = 0.0;
            track.engine_settings.synthv_gender = 0.0;
            track.engine_settings.synthv_tone_shift = 0.0;
            track.engine_settings.synthv_pitch_shift = 0.0;
            track.engine_settings.synthv_key_shift = 0.0;
        },
        clear_voice: |track| {
            track.voicebank_path = None;
            track.voicebank_name = None;
            track.singer_id = None;
            track.singer_name = None;
            track.voice_color = None;
            track.engine_settings.synthv_language = None;
            track.engine_settings.synthv_style_weights.clear();
            track.engine_settings.synthv_model_identity = None;
            track.engine_settings.synthv_speaker = None;
            track.engine_settings.synthv_loudness = 0.0;
            track.engine_settings.synthv_tension = 0.0;
            track.engine_settings.synthv_breathiness = 0.0;
            track.engine_settings.synthv_gender = 0.0;
            track.engine_settings.synthv_tone_shift = 0.0;
            track.engine_settings.synthv_pitch_shift = 0.0;
            track.engine_settings.synthv_key_shift = 0.0;
        },
        describe_settings: describe_synthv_settings,
        apply_setting: apply_synthv_setting,
        replace_unassigned_track: crate::is_unassigned_voice_track,
        voice_provider: freeloid_engine_api::VoiceProvider {
            scan: freeloid_engine_synthv::scan_voice_choices,
            install: freeloid_engine_synthv::install_voice_choice,
        },
        voice_settings: Some(synthv_voice_settings_adapter),
        phonemizers: || {
            vec![PhonemizerDescriptor {
                id: "synthv-phones",
                name: "SynthV phone input",
            }]
        },
    },
    EngineDescriptor {
        id: V4_ENGINE_ID,
        name: "VOCALOID4",
        backend: Backend::V4,
        capabilities: EngineCapabilities {
            keyboard_preview_requires_scanned_voicebank: false,
        },
        keyboard_preview: Some(freeloid_engine_v4::render_keyboard_preview),
        preview_lyric_is_english: None,
        assign_voice: |track, assignment| {
            track.voicebank_path = Some(assignment.path.to_owned());
            track.voicebank_name = Some(assignment.name.to_owned());
            track.singer_name = Some(assignment.name.to_owned());
            track.singer_id = Some(assignment.name.to_owned());
            track.voice_color = None;
            track.engine_settings.v4_language = None;
        },
        clear_voice: |track| {
            track.voicebank_path = None;
            track.voicebank_name = None;
            track.singer_id = None;
            track.singer_name = None;
            track.voice_color = None;
            track.engine_settings.v4_language = None;
        },
        describe_settings: describe_v4_settings,
        apply_setting: apply_v4_setting,
        replace_unassigned_track: crate::is_unassigned_voice_track,
        voice_provider: freeloid_engine_api::VoiceProvider {
            scan: freeloid_engine_v4::scan_voice_choices,
            install: freeloid_engine_v4::install_voice_choice,
        },
        voice_settings: Some(v4_voice_settings_adapter),
        phonemizers: || {
            vec![PhonemizerDescriptor {
                id: "v4-lyrics",
                name: "VOCALOID4 lyrics",
            }]
        },
    },
    EngineDescriptor {
        id: V6_ENGINE_ID,
        name: "VOCALOID6",
        backend: Backend::V6,
        capabilities: EngineCapabilities {
            keyboard_preview_requires_scanned_voicebank: false,
        },
        keyboard_preview: Some(freeloid_engine_v6::render_keyboard_preview),
        preview_lyric_is_english: None,
        assign_voice: |track, assignment| {
            track.voicebank_path = Some(assignment.path.to_owned());
            track.voicebank_name = Some(assignment.name.to_owned());
            track.singer_name = Some(assignment.name.to_owned());
            track.singer_id = Some(assignment.name.to_owned());
            track.voice_color = None;
            track.engine_settings.v6_language = None;
            track.engine_settings.v6_speaker = None;
        },
        clear_voice: |track| {
            track.voicebank_path = None;
            track.voicebank_name = None;
            track.singer_id = None;
            track.singer_name = None;
            track.voice_color = None;
            track.engine_settings.v6_language = None;
            track.engine_settings.v6_speaker = None;
        },
        describe_settings: describe_v6_settings,
        apply_setting: apply_v6_setting,
        replace_unassigned_track: crate::is_unassigned_voice_track,
        voice_provider: freeloid_engine_api::VoiceProvider {
            scan: freeloid_engine_v6::scan_voice_choices,
            install: freeloid_engine_v6::install_voice_choice,
        },
        voice_settings: Some(v6_voice_settings_adapter),
        phonemizers: || {
            vec![PhonemizerDescriptor {
                id: "v6-lyrics",
                name: "VOCALOID6 lyrics",
            }]
        },
    },
    EngineDescriptor {
        id: V7_ENGINE_ID,
        name: "VOCALOID7",
        backend: Backend::V7,
        capabilities: EngineCapabilities {
            keyboard_preview_requires_scanned_voicebank: false,
        },
        keyboard_preview: Some(freeloid_engine_v7::render_keyboard_preview),
        preview_lyric_is_english: None,
        assign_voice: |track, assignment| {
            track.voicebank_path = Some(assignment.path.to_owned());
            track.voicebank_name = Some(assignment.name.to_owned());
            track.singer_name = Some(assignment.name.to_owned());
            track.singer_id = Some(assignment.name.to_owned());
            track.voice_color = None;
            track.engine_settings.v7_language = None;
            track.engine_settings.v7_speaker = None;
            track.engine_settings.v7_voice_type = None;
        },
        clear_voice: |track| {
            track.voicebank_path = None;
            track.voicebank_name = None;
            track.singer_id = None;
            track.singer_name = None;
            track.voice_color = None;
            track.engine_settings.v7_language = None;
            track.engine_settings.v7_speaker = None;
            track.engine_settings.v7_voice_type = None;
        },
        describe_settings: describe_v7_settings,
        apply_setting: apply_v7_setting,
        replace_unassigned_track: crate::is_unassigned_voice_track,
        voice_provider: freeloid_engine_api::VoiceProvider {
            scan: freeloid_engine_v7::scan_voice_choices,
            install: freeloid_engine_v7::install_voice_choice,
        },
        voice_settings: Some(v7_voice_settings_adapter),
        phonemizers: || {
            vec![PhonemizerDescriptor {
                id: "v7-lyrics",
                name: "VOCALOID7 lyrics",
            }]
        },
    },
];

fn synthv_track_settings(track: &Track) -> freeloid_engine_synthv::TrackSettings {
    let settings = &track.engine_settings;
    freeloid_engine_synthv::TrackSettings {
        language: settings.synthv_language.clone(),
        style_weights: settings.synthv_style_weights.clone(),
        acoustic_seed: settings.synthv_seed,
        pitch_seed: settings.synthv_pitch_seed,
        model_identity: settings.synthv_model_identity.clone(),
        speaker: settings.synthv_speaker.clone(),
        loudness: settings.synthv_loudness,
        tension: settings.synthv_tension,
        breathiness: settings.synthv_breathiness,
        gender: settings.synthv_gender,
        tone_shift: settings.synthv_tone_shift,
        pitch_shift: settings.synthv_pitch_shift,
        key_shift: settings.synthv_key_shift,
    }
}

fn write_synthv_track_settings(track: &mut Track, settings: freeloid_engine_synthv::TrackSettings) {
    track.engine_settings.synthv_language = settings.language;
    track.engine_settings.synthv_style_weights = settings.style_weights;
    track.engine_settings.synthv_seed = settings.acoustic_seed;
    track.engine_settings.synthv_pitch_seed = settings.pitch_seed;
    track.engine_settings.synthv_model_identity = settings.model_identity;
    track.engine_settings.synthv_speaker = settings.speaker;
    track.engine_settings.synthv_loudness = settings.loudness;
    track.engine_settings.synthv_tension = settings.tension;
    track.engine_settings.synthv_breathiness = settings.breathiness;
    track.engine_settings.synthv_gender = settings.gender;
    track.engine_settings.synthv_tone_shift = settings.tone_shift;
    track.engine_settings.synthv_pitch_shift = settings.pitch_shift;
    track.engine_settings.synthv_key_shift = settings.key_shift;
}

fn describe_synthv_settings(track: &Track, context: &EngineSettingsContext) -> Vec<EngineSetting> {
    freeloid_engine_synthv::describe_track_settings(&synthv_track_settings(track), context)
}

fn apply_synthv_setting(track: &mut Track, id: &str, value: EngineSettingValue) -> bool {
    let mut settings = synthv_track_settings(track);
    if !freeloid_engine_synthv::apply_track_setting(&mut settings, id, value) {
        return false;
    }
    write_synthv_track_settings(track, settings);
    true
}

fn synthv_voice_settings_adapter(path: &std::path::Path) -> Result<EngineVoiceSettings, String> {
    freeloid_engine_synthv::voice_settings(path)
        .map(|settings| EngineVoiceSettings {
            languages: settings.languages,
            styles: settings.styles,
            voices: settings.voices,
            model_version: settings.model_version,
        })
        .map_err(|error| format!("{error:#}"))
}

fn v4_voice_settings_adapter(path: &std::path::Path) -> Result<EngineVoiceSettings, String> {
    freeloid_engine_v4::voice_settings(path).map_err(|error| format!("{error:#}"))
}

fn v4_track_settings(track: &Track) -> freeloid_engine_v4::TrackSettings {
    freeloid_engine_v4::TrackSettings {
        language: track.engine_settings.v4_language.clone(),
    }
}

fn write_v4_track_settings(track: &mut Track, settings: freeloid_engine_v4::TrackSettings) {
    track.engine_settings.v4_language = settings.language;
}

fn describe_v4_settings(track: &Track, context: &EngineSettingsContext) -> Vec<EngineSetting> {
    freeloid_engine_v4::describe_track_settings(&v4_track_settings(track), context)
}

fn apply_v4_setting(track: &mut Track, id: &str, value: EngineSettingValue) -> bool {
    let mut settings = v4_track_settings(track);
    if !freeloid_engine_v4::apply_track_setting(&mut settings, id, value) {
        return false;
    }
    write_v4_track_settings(track, settings);
    true
}

fn v6_voice_settings_adapter(path: &std::path::Path) -> Result<EngineVoiceSettings, String> {
    freeloid_engine_v6::voice_settings(path).map_err(|error| format!("{error:#}"))
}

fn v6_track_settings(track: &Track) -> freeloid_engine_v6::TrackSettings {
    freeloid_engine_v6::TrackSettings {
        language: track.engine_settings.v6_language.clone(),
        speaker: track
            .engine_settings
            .v6_speaker
            .as_deref()
            .and_then(|value| value.parse::<i32>().ok()),
    }
}

fn write_v6_track_settings(track: &mut Track, settings: freeloid_engine_v6::TrackSettings) {
    track.engine_settings.v6_language = settings.language;
    track.engine_settings.v6_speaker = settings.speaker.map(|row| row.to_string());
}

fn describe_v6_settings(track: &Track, context: &EngineSettingsContext) -> Vec<EngineSetting> {
    freeloid_engine_v6::describe_track_settings(&v6_track_settings(track), context)
}

fn apply_v6_setting(track: &mut Track, id: &str, value: EngineSettingValue) -> bool {
    let mut settings = v6_track_settings(track);
    if !freeloid_engine_v6::apply_track_setting(&mut settings, id, value) {
        return false;
    }
    write_v6_track_settings(track, settings);
    true
}

fn v7_voice_settings_adapter(path: &std::path::Path) -> Result<EngineVoiceSettings, String> {
    freeloid_engine_v7::voice_settings(path).map_err(|error| format!("{error:#}"))
}

fn v7_track_settings(track: &Track) -> freeloid_engine_v7::TrackSettings {
    freeloid_engine_v7::TrackSettings {
        language: track.engine_settings.v7_language.clone(),
        speaker: track
            .engine_settings
            .v7_speaker
            .as_deref()
            .and_then(|value| value.trim().parse::<i32>().ok()),
        voice_type: track.engine_settings.v7_voice_type.clone(),
    }
}

fn write_v7_track_settings(track: &mut Track, settings: freeloid_engine_v7::TrackSettings) {
    track.engine_settings.v7_language = settings.language;
    track.engine_settings.v7_speaker = settings.speaker.map(|row| row.to_string());
    track.engine_settings.v7_voice_type = settings.voice_type;
}

fn describe_v7_settings(track: &Track, context: &EngineSettingsContext) -> Vec<EngineSetting> {
    freeloid_engine_v7::describe_track_settings(&v7_track_settings(track), context)
}

fn apply_v7_setting(track: &mut Track, id: &str, value: EngineSettingValue) -> bool {
    let mut settings = v7_track_settings(track);
    if !freeloid_engine_v7::apply_track_setting(&mut settings, id, value) {
        return false;
    }
    write_v7_track_settings(track, settings);
    true
}

pub fn find(id: &str) -> Option<&'static EngineDescriptor> {
    ENGINES.iter().find(|engine| engine.id == id)
}

pub fn backend(id: &str) -> Result<Backend, String> {
    find(id).map(|engine| engine.backend).ok_or_else(|| {
        tr!(
            "app.engine_not_installed",
            "Voice engine is not installed: {id}",
            id = id
        )
    })
}

pub fn preview_lyric_is_english(engine_id: &str, language: Option<&str>, lyrics: &[&str]) -> bool {
    find(engine_id)
        .and_then(|engine| engine.preview_lyric_is_english)
        .is_some_and(|callback| callback(language, lyrics))
}

pub fn assign_voice(track: &mut Track, assignment: VoiceAssignment<'_>) -> Result<(), String> {
    let engine = find(&track.engine_id).ok_or_else(|| {
        tr!(
            "app.engine_not_installed",
            "Voice engine is not installed: {engine_id}",
            engine_id = track.engine_id
        )
    })?;
    (engine.assign_voice)(track, assignment);
    Ok(())
}

pub fn clear_voice(track: &mut Track) {
    if let Some(engine) = find(&track.engine_id) {
        (engine.clear_voice)(track);
    } else {
        track.voicebank_path = None;
        track.voicebank_name = None;
        track.singer_id = None;
        track.singer_name = None;
        track.voice_color = None;
    }
}

pub fn describe_settings(
    engine_id: &str,
    track: &Track,
    context: &EngineSettingsContext,
) -> Vec<EngineSetting> {
    find(engine_id).map_or_else(Vec::new, |engine| {
        (engine.describe_settings)(track, context)
    })
}

pub fn apply_setting(track: &mut Track, id: &str, value: EngineSettingValue) -> bool {
    find(&track.engine_id).is_some_and(|engine| (engine.apply_setting)(track, id, value))
}

pub fn may_replace_unassigned_track(engine_id: &str, track: &Track) -> bool {
    find(engine_id).is_some_and(|engine| (engine.replace_unassigned_track)(track))
}

pub fn scan_voice_choices(
    engine_id: &str,
    root: &std::path::Path,
    progress: &mut freeloid_engine_api::VoiceProviderProgressCallback,
) -> Result<freeloid_engine_api::VoiceProviderScan, String> {
    let engine = find(engine_id).ok_or_else(|| {
        tr!(
            "app.engine_not_installed",
            "Voice engine is not installed: {engine_id}",
            engine_id = engine_id
        )
    })?;
    (engine.voice_provider.scan)(root, progress)
}

pub fn install_voice_choice(
    engine_id: &str,
    archive: &std::path::Path,
    destination: &std::path::Path,
    progress: &mut freeloid_engine_api::VoiceProviderProgressCallback,
) -> Result<freeloid_engine_api::VoiceProviderInstall, String> {
    let engine = find(engine_id).ok_or_else(|| {
        tr!(
            "app.engine_not_installed",
            "Voice engine is not installed: {engine_id}",
            engine_id = engine_id
        )
    })?;
    (engine.voice_provider.install)(archive, destination, progress)
}

pub fn voice_settings(
    engine_id: &str,
    path: &std::path::Path,
) -> Result<EngineVoiceSettings, String> {
    let engine = find(engine_id).ok_or_else(|| {
        tr!(
            "app.engine_not_installed",
            "Voice engine is not installed: {engine_id}",
            engine_id = engine_id
        )
    })?;
    let provider = engine.voice_settings.ok_or_else(|| {
        tr!(
            "engine.no_voice_settings",
            "{engine} does not expose voice settings",
            engine = engine.name
        )
    })?;
    provider(path)
}

pub fn select(track: &mut Track, id: &str) -> Result<(), String> {
    let engine = find(id).ok_or_else(|| {
        tr!(
            "app.engine_not_installed",
            "Voice engine is not installed: {id}",
            id = id
        )
    })?;
    if track.engine_id == id {
        return Ok(());
    }
    track.engine_selected = true;
    track.engine_id = engine.id.into();
    track.phonemizer = engine
        .phonemizers()
        .first()
        .map_or_else(String::new, |kind| kind.id.into());
    track.voicebank_path = None;
    track.voicebank_name = None;
    track.singer_id = None;
    track.singer_name = None;
    track.voice_color = None;
    let v4_resolution = track.engine_settings.v4_resolution;
    track.engine_settings = crate::model::EngineSettings::default();
    if id == V4_ENGINE_ID {
        track.engine_settings.v4_resolution = v4_resolution;
    }
    track.expression_descriptors.clear();
    let preserve_language_overrides = id == SYNTHV_ENGINE_ID;
    let preserve_v4_settings = id == V4_ENGINE_ID;
    for note in track
        .voice_parts
        .iter_mut()
        .flat_map(|part| &mut part.notes)
    {
        let device_settings = &mut note.engine_settings;
        let language_override = device_settings.synthv_language_override.take();
        let phoneset_override = device_settings.synthv_phoneset_override.take();
        let v4_phonemes = device_settings.v4_phonemes.take();
        let v4_velocity = device_settings.v4_velocity.take();
        let v4_style = std::mem::take(&mut device_settings.v4_style);
        let v4_vib_dep = std::mem::take(&mut device_settings.v4_vib_dep);
        let v4_vib_rate = std::mem::take(&mut device_settings.v4_vib_rate);
        *device_settings = crate::model::SynthVNoteSettings::default();
        if preserve_language_overrides {
            device_settings.synthv_language_override = language_override;
            device_settings.synthv_phoneset_override = phoneset_override;
        }
        if preserve_v4_settings {
            device_settings.v4_phonemes = v4_phonemes;
            device_settings.v4_velocity = v4_velocity;
            device_settings.v4_style = v4_style;
            device_settings.v4_vib_dep = v4_vib_dep;
            device_settings.v4_vib_rate = v4_vib_rate;
        }
        note.expressions.clear();
        note.phoneme_expressions.clear();
        note.phoneme = None;
        note.phoneme_overrides.clear();
        note.phonemizer = None;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Note, VoicePart};

    #[test]
    fn keyboard_preview_support_is_declared_by_the_engine_registry() {
        assert!(find(UTAU_ENGINE_ID).is_some_and(|engine| {
            engine
                .capabilities
                .keyboard_preview_requires_scanned_voicebank
                && engine.keyboard_preview.is_some()
        }));
        assert!(find(SYNTHV_ENGINE_ID).is_some_and(|engine| {
            !engine
                .capabilities
                .keyboard_preview_requires_scanned_voicebank
                && engine.keyboard_preview.is_some()
        }));
        assert!(find(V6_ENGINE_ID).is_some_and(|engine| {
            engine.name == "VOCALOID6"
                && engine.backend == Backend::V6
                && !engine
                    .capabilities
                    .keyboard_preview_requires_scanned_voicebank
                && engine.keyboard_preview.is_some()
        }));
        assert!(find("not-installed").is_none());
    }

    #[test]
    fn phonemizer_queries_use_the_engine_registry() {
        let utau_default = "OpenUtau.Core.DefaultPhonemizer";
        assert!(supports_phonemizer(UTAU_ENGINE_ID, utau_default));
        assert_eq!(default_phonemizer_id(UTAU_ENGINE_ID), Some(utau_default));
        assert_eq!(
            phonemizer_name(UTAU_ENGINE_ID, utau_default).as_deref(),
            Some("Default Phonemizer")
        );
        assert!(!supports_phonemizer(SYNTHV_ENGINE_ID, "default"));
        assert!(supports_phonemizer(SYNTHV_ENGINE_ID, "synthv-phones"));
        assert!(supports_phonemizer(V6_ENGINE_ID, "v6-lyrics"));
        assert_eq!(
            phonemizer_name(V6_ENGINE_ID, "v6-lyrics").as_deref(),
            Some("VOCALOID6 lyrics")
        );
        assert!(!supports_phonemizer(V6_ENGINE_ID, "default"));
    }

    #[test]
    fn voice_provider_dispatch_is_registry_owned_and_rejects_unknown_engines() {
        let root = std::path::PathBuf::from(format!(
            "target/work/missing-voice-provider-root-{}",
            std::process::id()
        ));
        let scan = scan_voice_choices(UTAU_ENGINE_ID, &root, &mut |_| {}).unwrap();
        assert!(scan.voices.is_empty());
        assert!(scan.warnings.is_empty());

        let error = scan_voice_choices("missing-engine", &root, &mut |_| {}).unwrap_err();
        assert!(error.contains("missing-engine"));
        let error = install_voice_choice(
            "missing-engine",
            std::path::Path::new("unused.zip"),
            &root,
            &mut |_| {},
        )
        .unwrap_err();
        assert!(error.contains("missing-engine"));
    }

    #[test]
    fn preview_lyric_language_is_dispatched_by_the_engine_registry() {
        assert!(preview_lyric_is_english(
            SYNTHV_ENGINE_ID,
            None,
            &["hello there"]
        ));
        assert!(!preview_lyric_is_english(
            UTAU_ENGINE_ID,
            Some("english"),
            &[]
        ));
        assert!(!preview_lyric_is_english("missing", None, &["hello"]));
    }

    #[test]
    fn voice_assignment_policies_keep_engine_specific_defaults_in_registry() {
        let mut utau = Track::new("UTAU".into(), Vec::new());
        utau.phonemizer = "custom".into();
        assign_voice(
            &mut utau,
            VoiceAssignment {
                path: "/voice/utau",
                name: "UTAU singer",
                default_phonemizer: Some("OpenUtau.Core.DefaultPhonemizer"),
            },
        )
        .unwrap();
        assert_eq!(utau.voicebank_path.as_deref(), Some("/voice/utau"));
        assert_eq!(utau.singer_name.as_deref(), Some("UTAU singer"));
        assert_eq!(utau.phonemizer, "OpenUtau.Core.DefaultPhonemizer");

        let mut synthv = Track::new("SynthV".into(), Vec::new());
        synthv.engine_id = SYNTHV_ENGINE_ID.into();
        synthv.engine_settings.synthv_language = Some("japanese".into());
        synthv
            .engine_settings
            .synthv_style_weights
            .insert("Soft".into(), 0.8);
        assign_voice(
            &mut synthv,
            VoiceAssignment {
                path: "/voice/synthv.nofs",
                name: "Synth singer",
                default_phonemizer: None,
            },
        )
        .unwrap();
        assert_eq!(synthv.voicebank_path.as_deref(), Some("/voice/synthv.nofs"));
        assert_eq!(synthv.engine_settings.synthv_language, None);
        assert!(synthv.engine_settings.synthv_style_weights.is_empty());
        synthv.engine_settings.synthv_language = Some("english".into());
        clear_voice(&mut synthv);
        assert_eq!(synthv.voicebank_path, None);
        assert_eq!(synthv.engine_settings.synthv_language, None);
    }

    #[test]
    fn settings_contract_describes_and_applies_engine_neutral_values() {
        let mut synthv = Track::new("SynthV".into(), Vec::new());
        synthv.engine_id = SYNTHV_ENGINE_ID.into();
        let context = EngineSettingsContext {
            languages: vec!["english-arpabet-phones".into()],
            styles: vec!["Soft".into()],
            voices: Vec::new(),
            model_version: Some(3),
            scan_pending: false,
        };
        let settings = describe_settings(SYNTHV_ENGINE_ID, &synthv, &context);
        assert!(
            settings
                .iter()
                .any(|setting| setting.id == "synthv.language")
        );
        assert!(
            settings
                .iter()
                .any(|setting| setting.id == "synthv.model_version")
        );
        assert!(
            settings
                .iter()
                .any(|setting| setting.id == "synthv.style:Soft")
        );
        assert!(settings.iter().any(|setting| setting.id == "synthv.seed"));

        assert!(apply_setting(
            &mut synthv,
            "synthv.seed",
            EngineSettingValue::Unsigned(42)
        ));
        assert_eq!(synthv.engine_settings.synthv_seed, 42);
        assert!(apply_setting(
            &mut synthv,
            "synthv.style:Soft",
            EngineSettingValue::Slider {
                value: 0.75,
                minimum: 0.0,
                maximum: 1.5,
            }
        ));
        assert_eq!(synthv.engine_settings.synthv_style_weights["Soft"], 0.75);
        assert!(!apply_setting(
            &mut synthv,
            "unknown.setting",
            EngineSettingValue::Unsigned(1)
        ));
        assert!(describe_settings(UTAU_ENGINE_ID, &synthv, &context).is_empty());
    }

    #[test]
    fn engine_replacement_policy_preserves_distinct_unassigned_track_rules() {
        let mut utau_track = Track::new(
            "Empty UTAU".into(),
            vec![VoicePart {
                ..Default::default()
            }],
        );
        assert!(may_replace_unassigned_track(UTAU_ENGINE_ID, &utau_track));
        utau_track.voice_parts[0]
            .notes
            .push(Note::new(0, 480, 60, "a".into()));
        assert!(!may_replace_unassigned_track(UTAU_ENGINE_ID, &utau_track));
        assert!(may_replace_unassigned_track(SYNTHV_ENGINE_ID, &utau_track));
    }

    #[test]
    fn selecting_engine_resets_engine_specific_voice_state() {
        let mut track = Track::new(
            "Singer".into(),
            vec![VoicePart {
                notes: vec![Note::new(0, 480, 60, "あ".into())],
                ..Default::default()
            }],
        );
        track.voicebank_path = Some("/voicebank".into());
        track.voicebank_name = Some("Singer bank".into());
        track.singer_name = Some("Singer bank".into());
        track.singer_id = Some("bank-id".into());
        track.voice_color = Some("Soft".into());
        track.voice_parts[0].notes[0].phonemizer = Some("note-phonemizer".into());

        let before = track.clone();
        select(&mut track, UTAU_ENGINE_ID).unwrap();
        assert_eq!(track, before);
        assert!(select(&mut track, "missing-engine").is_err());
        assert_eq!(track, before);

        track.engine_id = "another-engine".into();

        select(&mut track, UTAU_ENGINE_ID).unwrap();

        assert_eq!(track.engine_id, UTAU_ENGINE_ID);
        assert_eq!(track.phonemizer, "OpenUtau.Core.DefaultPhonemizer");
        assert_eq!(track.voicebank_path, None);
        assert_eq!(track.voicebank_name, None);
        assert_eq!(track.singer_name, None);
        assert_eq!(track.singer_id, None);
        assert_eq!(track.voice_color, None);
        assert_eq!(track.voice_parts[0].notes[0].phonemizer, None);
        assert!(select(&mut track, "missing-engine").is_err());
    }

    #[test]
    fn selecting_synthv_preserves_note_language_overrides() {
        let mut note = Note::new(0, 480, 60, "dream".into());
        note.engine_settings.synthv_language_override = Some("english".into());
        note.engine_settings.synthv_phoneset_override = Some("arpabet".into());
        note.engine_settings.synthv_pitch_seed = Some(42);
        let mut track = Track::new(
            "Singer".into(),
            vec![VoicePart {
                notes: vec![note],
                ..Default::default()
            }],
        );

        select(&mut track, SYNTHV_ENGINE_ID).unwrap();

        let settings = &track.voice_parts[0].notes[0].engine_settings;
        assert_eq!(
            settings.synthv_language_override.as_deref(),
            Some("english")
        );
        assert_eq!(
            settings.synthv_phoneset_override.as_deref(),
            Some("arpabet")
        );
        assert_eq!(settings.synthv_pitch_seed, None);

        let mut track = track.clone();
        track.engine_id = "another-engine".into();
        select(&mut track, UTAU_ENGINE_ID).unwrap();
        let settings = &track.voice_parts[0].notes[0].engine_settings;
        assert_eq!(settings.synthv_language_override, None);
        assert_eq!(settings.synthv_phoneset_override, None);
    }

    #[test]
    fn v4_settings_registry_describes_language_and_assigns_voice() {
        assert!(find(V4_ENGINE_ID).is_some_and(|engine| {
            engine.name == "VOCALOID4"
                && engine.backend == Backend::V4
                && !engine
                    .capabilities
                    .keyboard_preview_requires_scanned_voicebank
                && engine.keyboard_preview.is_some()
                && engine.voice_settings.is_some()
        }));
        let mut track = Track::new("Singer".into(), Vec::new());
        select(&mut track, V4_ENGINE_ID).unwrap();
        assert_eq!(track.phonemizer, "v4-lyrics");
        let context = EngineSettingsContext {
            languages: vec!["english".into()],
            styles: Vec::new(),
            voices: Vec::new(),
            model_version: None,
            scan_pending: false,
        };
        let settings = describe_settings(V4_ENGINE_ID, &track, &context);
        assert!(settings.iter().any(|setting| setting.id == "v4.language"));
        assert!(apply_setting(
            &mut track,
            "v4.language",
            EngineSettingValue::Choice {
                selected: Some("english".into()),
                options: Vec::new(),
            }
        ));
        assert_eq!(
            track.engine_settings.v4_language.as_deref(),
            Some("english")
        );
        clear_voice(&mut track);
        assert_eq!(track.engine_settings.v4_language, None);
        assert_eq!(track.voicebank_path, None);
    }

    #[test]
    fn v6_settings_registry_describes_language_and_voice_selection() {
        let mut track = Track::new("Singer".into(), Vec::new());
        select(&mut track, V6_ENGINE_ID).unwrap();
        let context = EngineSettingsContext {
            languages: vec!["japanese".into(), "english".into(), "chinese".into()],
            styles: Vec::new(),
            voices: vec!["0: Default".into(), "1: English".into()],
            model_version: None,
            scan_pending: false,
        };
        let settings = describe_settings(V6_ENGINE_ID, &track, &context);
        assert!(settings.iter().any(|setting| setting.id == "v6.language"));
        assert!(settings.iter().any(|setting| setting.id == "v6.speaker"));
        assert!(apply_setting(
            &mut track,
            "v6.language",
            EngineSettingValue::Choice {
                selected: Some("english".into()),
                options: Vec::new(),
            }
        ));
        assert!(apply_setting(
            &mut track,
            "v6.speaker",
            EngineSettingValue::Choice {
                selected: Some("1".into()),
                options: Vec::new(),
            }
        ));
        assert_eq!(
            track.engine_settings.v6_language.as_deref(),
            Some("english")
        );
        assert_eq!(track.engine_settings.v6_speaker.as_deref(), Some("1"));
        assert!(find(V6_ENGINE_ID).is_some_and(|engine| engine.voice_settings.is_some()));
        clear_voice(&mut track);
        assert_eq!(track.engine_settings.v6_language, None);
        assert_eq!(track.engine_settings.v6_speaker, None);
    }
}
