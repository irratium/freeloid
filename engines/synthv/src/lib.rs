//! Embedded SynthV synthesis runtime for Freeloid, based on RynthV's engine.

mod model;
mod platform;
pub mod phonemizer;
pub mod phones;
pub mod synthesis;

use anyhow::{Context, Result, anyhow, bail, ensure};
use model::{
    Automation, Extra, Language, NotePerformance, PitchControl, PitchCurve, PitchPoint, Take,
    TakeSet, VocalModeComponent,
};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs,
    hash::{Hash, Hasher},
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};
use synthesis::{
    engine as synth_engine,
    plan::{self, GlobalBlick, LocalBlick, OwnerInput, TempoMapping, TempoPoint, VoiceInput},
    score::{LyricFrontend, PreparedPhrase as CorePreparedPhrase, prepare_owner},
    voice::{
        PhoneSet as CorePhoneSet, PreparedModule, PreparedTree, PreparedVoice, VoiceConfiguration,
        VoiceError, VoiceFamily, VoiceInventory, session_identity,
    },
};

pub const PHRASE_EDGE_SILENCE_SECONDS: f64 = 0.1;
/// Default retake seeds match RynthV's default note take set (all zero).
pub const DEFAULT_PHRASE_SEED: u32 = 0;
pub const DEFAULT_NOTE_VIBRATO_MODULATION: f32 = 1.0;
pub const STYLE_WEIGHT_MAX: f32 = 1.5;
pub const STYLE_WEIGHT_EPSILON: f32 = 0.0001;

const ENGINE_CACHE_ENTRIES: usize = 8;
const PHRASE_CACHE_ENTRIES: usize = 128;
const PHRASE_CACHE_BYTES: usize = 128 * 1024 * 1024;
const RYNTHV_QUARTER: i64 = 705_600_000;
const FREELOID_QUARTER: i64 = 480;

pub fn style_weight_is_active(weight: f32) -> bool {
    weight > STYLE_WEIGHT_EPSILON
}

pub fn default_track_seed() -> u32 {
    DEFAULT_PHRASE_SEED
}

fn tick_to_blick(tick: i64) -> i64 {
    tick.saturating_mul(RYNTHV_QUARTER / FREELOID_QUARTER)
}

fn normalize_language(value: &str) -> Option<Language> {
    let value = value.trim().to_ascii_lowercase();
    if value.is_empty() {
        return None;
    }
    if value.contains("japan") || value.contains("romaji") {
        Some(Language::Japanese)
    } else if value.contains("mandarin") || value.contains("chinese") || value.contains("pinyin") {
        Some(Language::Mandarin)
    } else if value.contains("english") || value.contains("arpabet") {
        Some(Language::English)
    } else if value.contains("cantonese") {
        Some(Language::Cantonese)
    } else if value.contains("spanish") {
        Some(Language::Spanish)
    } else if value.contains("korean") {
        Some(Language::Korean)
    } else {
        None
    }
}

fn normalize_phone_set_language(value: &str) -> Option<Language> {
    let value = value.trim().to_ascii_lowercase();
    if value.is_empty() {
        return None;
    }
    if value.contains("arpabet") || value.contains("english") {
        Some(Language::English)
    } else if value.contains("romaji") || value.contains("japanese") {
        Some(Language::Japanese)
    } else if value.contains("mandarin") || value.contains("pinyin") {
        Some(Language::Mandarin)
    } else if value.contains("cantonese") {
        Some(Language::Cantonese)
    } else if value.contains("spanish") {
        Some(Language::Spanish)
    } else if value.contains("korean") {
        Some(Language::Korean)
    } else {
        None
    }
}

fn legacy_language_name(language: &str) -> String {
    let language = normalize_language(language).unwrap_or(Language::Japanese);
    format!("{}-phones", language.phone_set())
}

fn canonical_language(language: Language) -> &'static str {
    language.id()
}

pub fn canonical_language_id(value: &str) -> Option<&'static str> {
    normalize_language(value).map(canonical_language)
}

pub fn language_label(language: &str) -> &'static str {
    match normalize_language(language) {
        Some(Language::Japanese) => "Japanese · Romaji",
        Some(Language::Mandarin) => "Mandarin Chinese · X-SAMPA",
        Some(Language::English) => "English · ARPAbet",
        Some(Language::Cantonese) => "Cantonese · X-SAMPA",
        Some(Language::Spanish) => "Spanish · X-SAMPA",
        Some(Language::Korean) => "Korean · X-SAMPA",
        None => "Voice language",
    }
}

pub fn preview_lyric_is_english(language: Option<&str>, part_lyrics: &[&str]) -> bool {
    language.is_some_and(|language| language.to_ascii_lowercase().contains("english"))
        || (language.is_none()
            && part_lyrics.iter().any(|lyric| {
                [
                    "hello", "the", "this", "that", "you", "your", "what", "where", "with",
                ]
                .iter()
                .any(|word| {
                    lyric
                        .split_whitespace()
                        .any(|token| token.eq_ignore_ascii_case(word))
                })
            }))
}

pub fn voice_name_matches(voice_name: &str, root_path: &Path, identity: &str) -> bool {
    voice_name.eq_ignore_ascii_case(identity)
        || root_path
            .file_name()
            .is_some_and(|file| file.to_string_lossy().eq_ignore_ascii_case(identity))
}

pub fn voice_path_matches(root_path: &Path, voice_path: &Path, identity: &str) -> bool {
    root_path.to_string_lossy() == identity || voice_path.to_string_lossy() == identity
}

#[derive(Clone, Debug, Default)]
pub struct VoiceSettings {
    pub languages: Vec<String>,
    pub styles: Vec<String>,
    pub model_version: Option<u8>,
    /// Selectable speaker/voice labels in declaration order.
    pub voices: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrackSettings {
    pub language: Option<String>,
    pub style_weights: BTreeMap<String, f32>,
    pub acoustic_seed: u32,
    pub pitch_seed: u32,
    pub model_identity: Option<String>,
    pub speaker: Option<String>,
    pub loudness: f32,
    pub tension: f32,
    pub breathiness: f32,
    pub gender: f32,
    pub tone_shift: f32,
    pub pitch_shift: f32,
    pub key_shift: f32,
}

impl Default for TrackSettings {
    fn default() -> Self {
        Self {
            language: None,
            style_weights: BTreeMap::new(),
            acoustic_seed: DEFAULT_PHRASE_SEED,
            pitch_seed: DEFAULT_PHRASE_SEED,
            model_identity: None,
            speaker: None,
            loudness: 0.0,
            tension: 0.0,
            breathiness: 0.0,
            gender: 0.0,
            tone_shift: 0.0,
            pitch_shift: 0.0,
            key_shift: 0.0,
        }
    }
}

pub fn describe_track_settings(
    settings: &TrackSettings,
    context: &freeloid_engine_api::EngineSettingsContext,
) -> Vec<freeloid_engine_api::EngineSetting> {
    use freeloid_engine_api::{EngineSetting, EngineSettingValue};

    let language_options: Vec<(Option<String>, String)> = std::iter::once((None, "Auto".to_owned()))
        .chain(
            context
                .languages
                .iter()
                .map(|language| (Some(language.clone()), language_label(language).to_owned())),
        )
        .collect();
    let selected_language = settings.language.as_ref().and_then(|selected| {
        if language_options
            .iter()
            .any(|(option, _)| option.as_deref() == Some(selected.as_str()))
        {
            Some(selected.clone())
        } else {
            let normalized = normalize_language(selected)?;
            language_options.iter().find_map(|(option, _)| {
                let option = option.as_deref()?;
                (normalize_language(option) == Some(normalized)).then(|| option.to_owned())
            })
        }
    });
    let mut output = vec![EngineSetting {
        id: "synthv.language".into(),
        label: "Language".into(),
        value: EngineSettingValue::Choice {
            selected: selected_language,
            options: language_options,
        },
        help: context
            .scan_pending
            .then(|| "Reading supported languages from this voice…".into()),
        placeholder: None,
    }];
    if !context.voices.is_empty() {
        let options = std::iter::once((None, "All speakers".to_owned()))
            .chain(
                context
                    .voices
                    .iter()
                    .map(|voice| (Some(voice.clone()), voice.clone())),
            )
            .collect();
        output.push(EngineSetting {
            id: "synthv.speaker".into(),
            label: "Speaker".into(),
            value: EngineSettingValue::Choice {
                selected: settings.speaker.clone(),
                options,
            },
            help: None,
            placeholder: None,
        });
    }
    output.extend([
        EngineSetting {
            id: "synthv.seed".into(),
            label: "Acoustic seed".into(),
            value: EngineSettingValue::Unsigned(settings.acoustic_seed),
            help: None,
            placeholder: None,
        },
        EngineSetting {
            id: "synthv.pitch_seed".into(),
            label: "Pitch seed".into(),
            value: EngineSettingValue::Unsigned(settings.pitch_seed),
            help: None,
            placeholder: None,
        },
    ]);
    if let Some(version) = context.model_version {
        output.push(EngineSetting {
            id: "synthv.model_version".into(),
            label: "Model".into(),
            value: EngineSettingValue::Information(format!("Native DNNI model v{version}")),
            help: None,
            placeholder: None,
        });
        output.push(EngineSetting {
            id: "synthv.model_identity".into(),
            label: "Model identity".into(),
            value: EngineSettingValue::Text(
                settings
                    .model_identity
                    .as_ref()
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty()),
            ),
            help: settings
                .model_identity
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
                .then(|| "Enter the explicit model identity required by this voice".into()),
            placeholder: Some("decimal or 0x hexadecimal".into()),
        });
    }
    if !context.styles.is_empty() {
        output.push(EngineSetting {
            id: "synthv.styles_heading".into(),
            label: String::new(),
            value: EngineSettingValue::Information("Vocal styles".into()),
            help: None,
            placeholder: None,
        });
        output.extend(context.styles.iter().map(|style| EngineSetting {
            id: format!("synthv.style:{style}"),
            label: style.clone(),
            value: EngineSettingValue::Slider {
                value: settings.style_weights.get(style).copied().unwrap_or(0.0),
                minimum: 0.0,
                maximum: STYLE_WEIGHT_MAX,
            },
            help: None,
            placeholder: None,
        }));
    } else if context.scan_pending {
        output.push(EngineSetting {
            id: "synthv.styles_pending".into(),
            label: String::new(),
            value: EngineSettingValue::Information(
                "Reading vocal styles supported by this voice…".into(),
            ),
            help: None,
            placeholder: None,
        });
    }
    for (id, label, value, minimum, maximum) in [
        ("synthv.loudness", "Loudness", settings.loudness, -12.0, 12.0),
        ("synthv.tension", "Tension", settings.tension, -1.0, 1.0),
        (
            "synthv.breathiness",
            "Breathiness",
            settings.breathiness,
            -1.0,
            1.0,
        ),
        ("synthv.gender", "Gender", settings.gender, -1.0, 1.0),
        (
            "synthv.tone_shift",
            "Tone shift",
            settings.tone_shift,
            -400.0,
            400.0,
        ),
        (
            "synthv.pitch_shift",
            "Pitch shift",
            settings.pitch_shift,
            -50.0,
            50.0,
        ),
        (
            "synthv.key_shift",
            "Key shift",
            settings.key_shift,
            -12.0,
            12.0,
        ),
    ] {
        output.push(EngineSetting {
            id: id.into(),
            label: label.into(),
            value: EngineSettingValue::Slider {
                value,
                minimum,
                maximum,
            },
            help: None,
            placeholder: None,
        });
    }
    output
}

pub fn apply_track_setting(
    settings: &mut TrackSettings,
    id: &str,
    value: freeloid_engine_api::EngineSettingValue,
) -> bool {
    use freeloid_engine_api::EngineSettingValue;

    match (id, value) {
        ("synthv.language", EngineSettingValue::Choice { selected, .. }) => {
            if settings.language == selected {
                return false;
            }
            settings.language = selected;
        }
        ("synthv.speaker", EngineSettingValue::Choice { selected, .. }) => {
            if settings.speaker == selected {
                return false;
            }
            settings.speaker = selected;
        }
        ("synthv.seed", EngineSettingValue::Unsigned(value)) => {
            if settings.acoustic_seed == value {
                return false;
            }
            settings.acoustic_seed = value;
        }
        ("synthv.pitch_seed", EngineSettingValue::Unsigned(value)) => {
            if settings.pitch_seed == value {
                return false;
            }
            settings.pitch_seed = value;
        }
        ("synthv.model_identity", EngineSettingValue::Text(value)) => {
            let value = value
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty());
            if settings.model_identity == value {
                return false;
            }
            settings.model_identity = value;
        }
        (id, EngineSettingValue::Slider { value, .. })
            if let Some(style) = id.strip_prefix("synthv.style:") =>
        {
            let value = value.clamp(0.0, STYLE_WEIGHT_MAX);
            if !value.is_finite() {
                return false;
            }
            if (settings.style_weights.get(style).copied().unwrap_or(0.0) - value).abs()
                <= STYLE_WEIGHT_EPSILON
            {
                settings.style_weights.remove(style);
                return false;
            }
            if style_weight_is_active(value) {
                settings.style_weights.insert(style.to_owned(), value);
            } else {
                settings.style_weights.remove(style);
            }
        }
        ("synthv.loudness", EngineSettingValue::Slider { value, .. }) => {
            let value = value.clamp(-12.0, 12.0);
            if settings.loudness == value {
                return false;
            }
            settings.loudness = value;
        }
        ("synthv.tension", EngineSettingValue::Slider { value, .. }) => {
            let value = value.clamp(-1.0, 1.0);
            if settings.tension == value {
                return false;
            }
            settings.tension = value;
        }
        ("synthv.breathiness", EngineSettingValue::Slider { value, .. }) => {
            let value = value.clamp(-1.0, 1.0);
            if settings.breathiness == value {
                return false;
            }
            settings.breathiness = value;
        }
        ("synthv.gender", EngineSettingValue::Slider { value, .. }) => {
            let value = value.clamp(-1.0, 1.0);
            if settings.gender == value {
                return false;
            }
            settings.gender = value;
        }
        ("synthv.tone_shift", EngineSettingValue::Slider { value, .. }) => {
            let value = value.clamp(-400.0, 400.0);
            if settings.tone_shift == value {
                return false;
            }
            settings.tone_shift = value;
        }
        ("synthv.pitch_shift", EngineSettingValue::Slider { value, .. }) => {
            let value = value.clamp(-50.0, 50.0);
            if settings.pitch_shift == value {
                return false;
            }
            settings.pitch_shift = value;
        }
        ("synthv.key_shift", EngineSettingValue::Slider { value, .. }) => {
            let value = value.clamp(-12.0, 12.0);
            if settings.key_shift == value {
                return false;
            }
            settings.key_shift = value;
        }
        _ => return false,
    }
    true
}

#[derive(Clone, Debug)]
pub struct VoiceBank {
    pub root: PathBuf,
    pub voice_path: PathBuf,
    pub name: String,
    pub profile: Option<PathBuf>,
    pub portrait: Option<PathBuf>,
}

fn voice_name_from_config(root: &Path) -> Option<String> {
    ["package-config", "package-config.json"]
        .into_iter()
        .find_map(|file| {
            let bytes = fs::read(root.join(file)).ok()?;
            let config = serde_json::from_slice::<serde_json::Value>(&bytes).ok()?;
            voice_name_from_package_config(&config)
        })
}

impl VoiceBank {
    pub fn from_voice_path(voice_path: PathBuf) -> Option<Self> {
        let root = if voice_path.is_file() {
            voice_path.parent()?.to_path_buf()
        } else if voice_path.is_dir() {
            voice_path.clone()
        } else {
            return None;
        };
        let name = voice_name_from_config(&root)
            .or_else(|| {
                VoiceInventory::load(&voice_path).ok().map(|inventory| {
                    inventory.configuration.as_ref().map_or_else(
                        || inventory.display_name.clone(),
                        |config| config.name.clone(),
                    )
                })
            })
            .unwrap_or_else(|| {
                root.file_name()
                    .map_or_else(|| "SynthV voice".into(), |name| name.to_string_lossy().into_owned())
            });
        let image = |file: &str| {
            let path = root.join(file);
            path.is_file().then_some(path)
        };
        let profile = image("profile.png");
        let portrait = image("background.png");
        Some(Self {
            root,
            voice_path,
            name,
            profile,
            portrait,
        })
    }
}

pub fn scan_voice_banks(root: &Path) -> Vec<VoiceBank> {
    fn collect(path: &Path, depth: usize, output: &mut Vec<PathBuf>) {
        let Ok(metadata) = fs::symlink_metadata(path) else {
            return;
        };
        let kind = metadata.file_type();
        if kind.is_symlink() {
            return;
        }
        if kind.is_file() {
            if path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("nofs"))
            {
                output.push(path.to_path_buf());
            }
            return;
        }
        if !kind.is_dir() {
            return;
        }
        let packaged_voice = path.join("voice.nofs");
        if packaged_voice.is_file() {
            output.push(packaged_voice);
            return;
        }
        if let Ok(entries) = fs::read_dir(path) {
            let has_dnni = entries.flatten().any(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("dnni"))
            });
            if has_dnni {
                output.push(path.to_path_buf());
                return;
            }
        }
        if depth >= 4 {
            return;
        }
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten().take(4097) {
                if entry.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_file() || kind.is_dir() {
                    collect(&entry.path(), depth + 1, output);
                }
            }
        }
    }

    let mut paths = Vec::new();
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten().take(4097) {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            collect(&entry.path(), 0, &mut paths);
        }
    }
    paths.sort();
    paths.dedup();
    let mut banks = paths
        .into_iter()
        .filter_map(VoiceBank::from_voice_path)
        .collect::<Vec<_>>();
    banks.sort_by_key(|bank| {
        bank.root
            .metadata()
            .and_then(|metadata| metadata.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
    });
    banks
}

pub fn scan_voice_choices(
    root: &Path,
    progress: &mut freeloid_engine_api::VoiceProviderProgressCallback,
) -> std::result::Result<freeloid_engine_api::VoiceProviderScan, String> {
    let banks = scan_voice_banks(root);
    let total = banks.len();
    let voices = banks
        .into_iter()
        .enumerate()
        .map(|(index, bank)| {
            progress(freeloid_engine_api::VoiceProviderProgress {
                completed: index,
                total,
                stage: "Indexing SynthV voices".into(),
            });
            freeloid_engine_api::VoiceChoice {
                engine_id: "synthv".into(),
                name: bank.name,
                root_path: bank.root,
                voice_path: bank.voice_path,
                subtitle: "SynthV voice model".into(),
                artwork_path: bank.profile.or(bank.portrait),
                default_phonemizer: None,
            }
        })
        .collect();
    Ok(freeloid_engine_api::VoiceProviderScan {
        voices,
        warnings: Vec::new(),
    })
}

pub fn voice_name_from_package_config(value: &serde_json::Value) -> Option<String> {
    fn is_uuid(value: &str) -> bool {
        let compact = value.replace('-', "");
        compact.len() == 32 && compact.bytes().all(|byte| byte.is_ascii_hexdigit())
    }
    fn collect(value: &serde_json::Value, names: &mut Vec<(u8, String)>) {
        match value {
            serde_json::Value::Object(object) => {
                for (key, item) in object {
                    let normalized: String = key
                        .chars()
                        .filter(|character| character.is_ascii_alphanumeric())
                        .flat_map(char::to_lowercase)
                        .collect();
                    if let Some(name) = item
                        .as_str()
                        .map(str::trim)
                        .filter(|name| !name.is_empty() && !is_uuid(name))
                    {
                        let rank = match normalized.as_str() {
                            "productname" => 0,
                            "packagename" => 1,
                            "displayname" => 2,
                            "voicename" => 3,
                            "name" => 4,
                            _ => 10,
                        };
                        if rank < 10 {
                            names.push((rank, name.to_owned()));
                        }
                    }
                    collect(item, names);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    collect(item, names);
                }
            }
            _ => {}
        }
    }
    let mut names = Vec::new();
    collect(value, &mut names);
    names
        .into_iter()
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, name)| name)
}

pub fn unpack_svpk(archive_path: &Path, destination: &Path) -> Result<PathBuf> {
    ensure!(!destination.exists(), "destination already exists");
    fs::create_dir_all(destination)?;
    let result = (|| -> Result<PathBuf> {
        let file = fs::File::open(archive_path).context("open SVPK")?;
        let mut archive = zip::ZipArchive::new(file).context("invalid SVPK archive")?;
        ensure!(archive.len() <= 1024, "too many SVPK entries");
        let mut found_voice = false;
        for index in 0..archive.len() {
            let entry = archive.by_index(index)?;
            let name = entry.name().to_owned();
            let Some(base) = Path::new(&name).file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let allowed = [
                "voice.nofs",
                "package-config",
                "package-config.json",
                "profile.png",
                "background.png",
                "portrait.png",
                "icon.png",
            ];
            if !allowed.contains(&base) && !base.to_ascii_lowercase().ends_with(".dnni") {
                continue;
            }
            if base == "voice.nofs" || base.to_ascii_lowercase().ends_with(".dnni") {
                ensure!(entry.size() <= 512 * 1024 * 1024, "voice model exceeds 512 MiB");
            }
            let mut bytes = Vec::with_capacity(entry.size().min(16 * 1024 * 1024) as usize);
            entry.take(512 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
            ensure!(bytes.len() <= 512 * 1024 * 1024, "SVPK entry exceeds size limit");
            fs::write(destination.join(base), bytes)?;
            found_voice |= base == "voice.nofs" || base.to_ascii_lowercase().ends_with(".dnni");
        }
        ensure!(found_voice, "SVPK has no voice.nofs or model");
        if destination.join("voice.nofs").is_file() {
            Ok(destination.join("voice.nofs"))
        } else {
            Ok(destination.to_path_buf())
        }
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(destination);
    }
    result
}

pub fn install_voice_archive(archive: &Path, banks_directory: &Path) -> Result<VoiceBank> {
    install_voice_archive_with(archive, banks_directory, |_| Ok(()))
}

pub fn install_voice_archive_with(
    archive: &Path,
    banks_directory: &Path,
    prepare: impl FnMut(&VoiceBank) -> std::result::Result<(), String>,
) -> Result<VoiceBank> {
    install_voice_archive_with_status(archive, banks_directory, prepare).map(|(bank, _)| bank)
}

pub fn install_voice_archive_with_status(
    archive: &Path,
    banks_directory: &Path,
    mut prepare: impl FnMut(&VoiceBank) -> std::result::Result<(), String>,
) -> Result<(VoiceBank, bool)> {
    fs::create_dir_all(banks_directory).context("create SynthV voice directory")?;
    let staging = loop {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = banks_directory.join(format!(".synthv-import-{}-{nonce}", std::process::id()));
        if !path.exists() {
            break path;
        }
    };
    let result = (|| -> Result<(VoiceBank, bool)> {
        let staged_voice = unpack_svpk(archive, &staging).context("unpack SynthV voice archive")?;
        let bank = VoiceBank::from_voice_path(staged_voice).context("read SynthV voice metadata")?;
        for entry in fs::read_dir(banks_directory).context("scan installed SynthV voices")? {
            let entry = entry.context("read installed SynthV voice entry")?;
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let existing = entry
                .path()
                .join("voice.nofs")
                .is_file()
                .then(|| VoiceBank::from_voice_path(entry.path().join("voice.nofs")))
                .flatten()
                .or_else(|| VoiceBank::from_voice_path(entry.path()));
            if let Some(existing) = existing
                && existing.name.to_lowercase() == bank.name.to_lowercase()
            {
                prepare(&existing).map_err(anyhow::Error::msg)?;
                return Ok((existing, true));
            }
        }
        prepare(&bank).map_err(anyhow::Error::msg)?;
        let _ = load_cached(&bank.voice_path).context("validate SynthV render package")?;
        let folder: String = bank
            .name
            .chars()
            .filter(|ch| {
                !ch.is_control()
                    && !matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            })
            .collect();
        let folder = folder.trim().trim_matches('.').trim();
        let name = format!("synthv-{}", if folder.is_empty() { "Voice" } else { folder });
        let mut destination = banks_directory.join(&name);
        let mut suffix = 2;
        while destination.exists() {
            destination = banks_directory.join(format!("{name} ({suffix})"));
            suffix += 1;
        }
        fs::rename(&staging, &destination).context("install SynthV voice")?;
        let installed = if destination.join("voice.nofs").is_file() {
            VoiceBank::from_voice_path(destination.join("voice.nofs"))
        } else {
            VoiceBank::from_voice_path(destination.clone())
        }
        .context("read installed SynthV voice metadata")?;
        Ok((installed, false))
    })();
    if staging.is_dir() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

pub fn install_voice_choice(
    archive: &Path,
    banks_directory: &Path,
    progress: &mut freeloid_engine_api::VoiceProviderProgressCallback,
) -> std::result::Result<freeloid_engine_api::VoiceProviderInstall, String> {
    progress(freeloid_engine_api::VoiceProviderProgress {
        completed: 0,
        total: 1,
        stage: "Installing SynthV voice".into(),
    });
    let (bank, already_installed) =
        install_voice_archive_with_status(archive, banks_directory, |_| Ok(()))
            .map_err(|error| format!("{error:#}"))?;
    progress(freeloid_engine_api::VoiceProviderProgress {
        completed: 1,
        total: 1,
        stage: if already_installed {
            "SynthV voice already installed".into()
        } else {
            "SynthV voice installed".into()
        },
    });
    Ok(freeloid_engine_api::VoiceProviderInstall {
        voice: freeloid_engine_api::VoiceChoice {
            engine_id: "synthv".into(),
            name: bank.name,
            root_path: bank.root,
            voice_path: bank.voice_path,
            subtitle: "SynthV voice model".into(),
            artwork_path: bank.profile.or(bank.portrait),
            default_phonemizer: None,
        },
        already_installed,
    })
}

#[derive(Clone, Debug, Default)]
pub struct PhonemeOverrideInput {
    pub phoneme: Option<String>,
    pub offset_ticks: Option<i32>,
}

#[derive(Clone, Debug, Default)]
pub struct PitchCurvePoint {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug, Default)]
pub struct PhraseNoteInput {
    pub source_id: Option<u64>,
    pub lyric: String,
    pub manual_phones: Option<String>,
    /// Part-local Freeloid ticks.
    pub start_tick: i64,
    pub end_tick: i64,
    pub pitch: i32,
    pub tuning_cents: i32,
    pub pitch_seed: Option<u32>,
    pub expression_x: f64,
    pub expression_y: f64,
    pub vibrato_modulation: f64,
    pub rap_tone: Option<f64>,
    pub rap_intonation: Option<f64>,
    pub language_override: Option<String>,
    pub phoneset_override: Option<String>,
    pub phoneme_overrides: BTreeMap<usize, PhonemeOverrideInput>,
    pub pitch_curve: Vec<PitchCurvePoint>,
    /// Legacy SVP "first point follows previous note"; the stored curve's
    /// first point already carries the automatic connector pitch.
    pub snap_first: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TempoPointInput {
    pub tick: i64,
    pub bpm: f64,
}

#[derive(Clone, Debug)]
pub enum PitchControlInput {
    Point { position_tick: i64, pitch: f64 },
    Curve {
        position_tick: i64,
        pitch: f64,
        points: Vec<(i64, f64)>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VoiceParametersInput {
    pub loudness: f32,
    pub tension: f32,
    pub breathiness: f32,
    pub gender: f32,
    pub tone_shift: f32,
    pub pitch_shift: f32,
    pub key_shift: f32,
}

#[derive(Clone, Debug)]
pub struct PhrasePreparationInput {
    /// All notes of the voice part (the complete RynthV owner context).
    pub notes: Vec<PhraseNoteInput>,
    pub selected_language: Option<String>,
    pub phonemizer: Option<String>,
    pub tempo_bpm: f64,
    pub tempo_points: Vec<TempoPointInput>,
    pub style_weights: BTreeMap<String, f32>,
    pub acoustic_seed: u32,
    pub pitch_seed: u32,
    /// Freeloid part position in ticks; maps to RynthV content offset.
    pub part_position_tick: i64,
    pub part_pitch_offset: i32,
    /// Part-local Freeloid ticks.
    pub part_pitch_controls: Vec<PitchControlInput>,
    /// Part-local Freeloid ticks.
    pub part_vibrato_envelope: Vec<(i64, f32)>,
    pub voice_parameters: VoiceParametersInput,
    /// Optional explicit publication bounds in global Freeloid ticks.
    pub visible_begin_tick: Option<i64>,
    pub visible_end_tick: Option<i64>,
}

impl Default for PhrasePreparationInput {
    fn default() -> Self {
        Self {
            notes: Vec::new(),
            selected_language: None,
            phonemizer: None,
            tempo_bpm: 120.0,
            tempo_points: Vec::new(),
            style_weights: BTreeMap::new(),
            acoustic_seed: DEFAULT_PHRASE_SEED,
            pitch_seed: DEFAULT_PHRASE_SEED,
            part_position_tick: 0,
            part_pitch_offset: 0,
            part_pitch_controls: Vec::new(),
            part_vibrato_envelope: Vec::new(),
            voice_parameters: VoiceParametersInput::default(),
            visible_begin_tick: None,
            visible_end_tick: None,
        }
    }
}

#[derive(Clone, Debug)]
struct ResolvedNoteLanguage {
    language: Language,
    language_override: bool,
    phoneset: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RenderOptions {
    pub model_identity: Option<String>,
    pub speaker: Option<String>,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            model_identity: None,
            speaker: None,
        }
    }
}

#[derive(Clone)]
pub struct PreparedPhrase {
    pub language: String,
    pub warnings: Vec<String>,
    inner: Arc<CorePreparedPhrase>,
    key: u64,
}

#[derive(Clone, Debug)]
pub struct SynthVNoteControls {
    pub pitch_curve: Vec<(f32, f32)>,
    pub vibrato: [f32; 8],
}

pub fn validate_note_controls(controls: &SynthVNoteControls) -> Result<()> {
    ensure!(
        controls.pitch_curve.len() <= 65_536
            && controls
                .pitch_curve
                .iter()
                .all(|(x, y)| x.is_finite() && y.is_finite())
            && controls
                .pitch_curve
                .windows(2)
                .all(|pair| pair[0].0 <= pair[1].0),
        "invalid pitch points; coordinates must be finite and nondecreasing"
    );
    ensure!(
        controls.vibrato.iter().all(|value| value.is_finite()),
        "non-finite vibrato controls"
    );
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhraseTiming {
    pub start_seconds: f64,
    pub end_seconds: f64,
}

pub fn phrase_ranges(notes: &[PhraseTiming]) -> Vec<std::ops::Range<usize>> {
    const MAX_GAP_SECONDS: f64 = 0.2;
    const MAX_DURATION_SECONDS: f64 = 30.0;
    let mut ranges = Vec::new();
    let mut first = 0;
    while first < notes.len() {
        let mut end = first + 1;
        while end < notes.len() {
            let gap_seconds = notes[end].start_seconds - notes[end - 1].end_seconds;
            let phrase_seconds = notes[end].end_seconds - notes[first].start_seconds;
            if gap_seconds >= MAX_GAP_SECONDS || phrase_seconds >= MAX_DURATION_SECONDS {
                break;
            }
            end += 1;
        }
        ranges.push(first..end);
        first = end;
    }
    ranges
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PhraseAudioOrigin {
    pub output_start_frame: u64,
    pub source_offset_frames: usize,
}

pub fn phrase_audio_origin(
    phrase_start_ms: f64,
    output_rate: u32,
    source_rate: u32,
) -> PhraseAudioOrigin {
    let start_frame =
        ((phrase_start_ms - PHRASE_EDGE_SILENCE_SECONDS * 1000.0) * output_rate as f64 / 1000.0)
            .round() as i64;
    let clipped_output_frames = start_frame.saturating_neg().max(0) as u64;
    let output_start_frame = start_frame.max(0) as u64;
    let source_offset_frames = (clipped_output_frames as f64 * source_rate as f64
        / output_rate.max(1) as f64)
        .round() as usize;
    PhraseAudioOrigin {
        output_start_frame,
        source_offset_frames,
    }
}

pub fn phrase_barrier_end_frame(end_frame: u64, sample_rate: u32) -> u64 {
    end_frame.saturating_add((PHRASE_EDGE_SILENCE_SECONDS * f64::from(sample_rate)).round() as u64)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhraseSeedCursor {
    next_seed: u32,
}

impl Default for PhraseSeedCursor {
    fn default() -> Self {
        Self::new(DEFAULT_PHRASE_SEED)
    }
}

impl PhraseSeedCursor {
    pub fn new(first_seed: u32) -> Self {
        Self {
            next_seed: first_seed,
        }
    }

    pub fn next_seed(&mut self) -> u32 {
        let seed = self.next_seed;
        self.next_seed = self.next_seed.wrapping_add(1);
        seed
    }

    pub fn reserve(&mut self, count: u32) {
        self.next_seed = self.next_seed.wrapping_add(count);
    }
}

/// Combine the track pitch seed with the phrase seed.
pub fn phrase_pitch_seed(track_seed: u32, phrase_seed: u32) -> u32 {
    phrase_seed ^ track_seed ^ DEFAULT_PHRASE_SEED
}

pub struct PhraseRender {
    pub samples: Arc<[f32]>,
    pub generated: bool,
    pub start_seconds: f64,
    pub sample_rate: u32,
}

pub struct LivePhraseRender {
    pub samples: Arc<[f32]>,
    pub sample_rate: u32,
    pub generated: bool,
    pub start_seconds: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct StreamOutputInfo {
    pub start_seconds: f64,
    pub samples: usize,
    pub sample_rate: u32,
}

#[derive(Clone, Debug)]
pub struct StreamChunk {
    /// Offset from the final published output's first sample. May be negative
    /// for model context outside the visible window.
    pub offset: i64,
    pub samples: Arc<[f32]>,
}

#[derive(Clone, Debug)]
pub enum StreamEvent {
    Start(StreamOutputInfo),
    Chunk(StreamChunk),
}

struct CachedPhrase {
    samples: Arc<[f32]>,
    start_seconds: f64,
    bytes: usize,
}

#[derive(Default)]
struct PhraseCache {
    entries: HashMap<u64, CachedPhrase>,
    order: VecDeque<u64>,
    bytes: usize,
}

impl PhraseCache {
    fn get(&mut self, key: &u64) -> Option<(Arc<[f32]>, f64)> {
        let entry = self.entries.get(key)?;
        let samples = entry.samples.clone();
        let start_seconds = entry.start_seconds;
        self.order.retain(|entry| entry != key);
        self.order.push_back(*key);
        Some((samples, start_seconds))
    }

    fn insert(&mut self, key: u64, samples: Arc<[f32]>, start_seconds: f64) {
        let bytes = std::mem::size_of_val(samples.as_ref());
        if bytes > PHRASE_CACHE_BYTES {
            return;
        }
        if let Some(previous) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(previous.bytes);
            self.order.retain(|entry| *entry != key);
        }
        self.bytes = self.bytes.saturating_add(bytes);
        self.entries.insert(
            key,
            CachedPhrase {
                samples,
                start_seconds,
                bytes,
            },
        );
        self.order.push_back(key);
        while self.bytes > PHRASE_CACHE_BYTES || self.entries.len() > PHRASE_CACHE_ENTRIES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(entry) = self.entries.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(entry.bytes);
            }
        }
    }
}

pub struct SynthEngine {
    inventory: VoiceInventory,
    voice: Arc<PreparedVoice>,
    lexicon: LyricFrontend,
    sets: Vec<phones::PhoneSet>,
    phrase_cache: Mutex<PhraseCache>,
}

fn voice_tables(tree: &PreparedTree) -> Vec<&CorePhoneSet> {
    tree.nodes()
        .iter()
        .filter_map(|node| match &node.module {
            PreparedModule::PhoneSet(table) => Some(table),
            _ => None,
        })
        .collect()
}

fn compat_phone_sets(tree: &PreparedTree) -> Vec<phones::PhoneSet> {
    voice_tables(tree)
        .into_iter()
        .filter(|table| table.name != "multiphone")
        .map(|table| phones::PhoneSet {
            name: table.name.clone(),
            symbols: table.symbols.clone(),
            categories: table.classes_by_symbol.clone(),
            unified: table
                .mapped_symbols
                .iter()
                .take(table.symbols.len())
                .cloned()
                .collect(),
            classes: table.classes.clone(),
        })
        .collect()
}

fn language_table<'a>(tree: &'a PreparedTree, language: Language) -> Option<&'a CorePhoneSet> {
    let tables = voice_tables(tree);
    tables
        .iter()
        .copied()
        .find(|table| table.name != "multiphone" && table.name.contains(language.id()))
        .or_else(|| {
            tables
                .iter()
                .copied()
                .find(|table| table.name != "multiphone" && table.name.contains(language.phone_set()))
        })
}

fn normalized_phone_symbol(table: &CorePhoneSet, token: &str) -> Option<String> {
    let token = token
        .trim()
        .trim_matches(['[', ']', '/', '"', '\'', '.'])
        .trim_end_matches(['0', '1', '2', '3', '4', '5']);
    if token.is_empty() {
        return None;
    }
    table
        .symbols
        .iter()
        .find(|symbol| symbol.as_str() == token)
        .or_else(|| {
            table
                .symbols
                .iter()
                .find(|symbol| symbol.eq_ignore_ascii_case(token))
        })
        .cloned()
}

fn normalize_phone_token(
    tree: &PreparedTree,
    language: Language,
    token: &str,
) -> Result<String> {
    let table = language_table(tree, language).ok_or_else(|| {
        anyhow!(
            "Voice model has no phoneme table for {} ({})",
            language.label(),
            language.id()
        )
    })?;
    normalized_phone_symbol(table, token).ok_or_else(|| {
        anyhow!(
            "Unknown {} phoneme {:?} for this voice model",
            language.label(),
            token
        )
    })
}

fn split_explicit_tokens(text: &str) -> Vec<&str> {
    text.split(|c: char| c.is_whitespace() || matches!(c, ',' | '|'))
        .map(str::trim)
        .map(|token| token.trim_matches(['[', ']', '/', '"', '\'', '.']))
        .filter(|token| !token.is_empty())
        .collect()
}

fn explicit_tokens(tree: &PreparedTree, language: Language, text: &str) -> Result<Vec<String>> {
    let tokens = split_explicit_tokens(text);
    ensure!(!tokens.is_empty(), "Empty SynthV phoneme input");
    tokens
        .into_iter()
        .map(|token| normalize_phone_token(tree, language, token))
        .collect()
}

fn english_symbol(table: &CorePhoneSet, phone: &str) -> Option<String> {
    normalized_phone_symbol(table, phone)
}

fn g2p_english_tokens(
    tree: &PreparedTree,
    language: Language,
    lyric: &str,
) -> Result<Vec<String>> {
    let table = language_table(tree, language)
        .ok_or_else(|| anyhow!("Voice model has no English phoneme table"))?;
    let mut tokens = Vec::new();
    for word in lyric
        .split_ascii_whitespace()
        .flat_map(|token| token.split(|c: char| !c.is_ascii_alphabetic() && c != '\''))
        .map(|word| word.trim_matches('\''))
        .filter(|word| !word.is_empty())
    {
        let pronunciation = freeloid_g2p::english::word_pronunciation(word)
            .map_err(|error| anyhow!("English G2P failed for {word:?}: {error}"))?;
        for phone in pronunciation {
            tokens.push(english_symbol(table, &phone).ok_or_else(|| {
                anyhow!("Voice has no English phoneme for {phone:?} in {word:?}")
            })?);
        }
    }
    ensure!(
        !tokens.is_empty(),
        "English lyric {lyric:?} has no pronounceable words"
    );
    Ok(tokens)
}

fn sustainable_phone(phone: &str, language: Language) -> bool {
    matches!(
        phone.to_ascii_lowercase().as_str(),
        "a" | "i"
            | "u"
            | "e"
            | "o"
            | "aa"
            | "ae"
            | "ah"
            | "ao"
            | "aw"
            | "ay"
            | "eh"
            | "er"
            | "ey"
            | "ih"
            | "iy"
            | "ow"
            | "oy"
            | "uh"
            | "uw"
    ) || matches!(
        phone,
        "A" | "{"
            | "aI"
            | "aU"
            | "E"
            | "eI"
            | "I"
            | "O"
            | "oU"
            | "OI"
            | "U"
            | "V"
            | "@"
            | "@`"
            | "ɑ"
            | "æ"
            | "ɛ"
            | "ɪ"
            | "ɔ"
            | "ʊ"
            | "ʌ"
            | "ɚ"
            | "eɪ"
            | "aɪ"
            | "aʊ"
            | "oʊ"
            | "ɔɪ"
    ) || (phone == "N" && language == Language::Japanese)
}

fn sustainable_token(tree: &PreparedTree, language: Language, token: &str) -> bool {
    if matches!(language, Language::English | Language::Japanese) {
        return sustainable_phone(token, language);
    }
    if tree
        .resolve_phone(language.id(), token)
        .is_ok_and(|resolved| matches!(resolved.source_class, Some("vowel" | "diphthong")))
    {
        return true;
    }
    sustainable_phone(token, language)
}

fn language_supported(config: &VoiceConfiguration, language: Language) -> bool {
    config
        .supported_languages
        .iter()
        .filter_map(|value| normalize_language(value))
        .any(|supported| supported == language)
}

fn default_lyric(language: Language) -> &'static str {
    if language == Language::English {
        "la"
    } else {
        "a"
    }
}

fn pause_token(tree: &PreparedTree, language: Language, lyric: &str) -> String {
    const PAUSES: [&str; 4] = ["br", "sil", "pau", "cl"];
    let preferred = PAUSES
        .iter()
        .copied()
        .find(|marker| lyric.eq_ignore_ascii_case(marker));
    if let Some(table) = language_table(tree, language) {
        if let Some(preferred) = preferred
            && let Some(found) = normalized_phone_symbol(table, preferred)
        {
            return found;
        }
        if let Some(found) = PAUSES
            .iter()
            .find_map(|marker| normalized_phone_symbol(table, marker))
        {
            return found;
        }
    }
    preferred.unwrap_or("sil").to_owned()
}

fn build_tempo_mapping(input: &PhrasePreparationInput) -> Result<TempoMapping> {
    ensure!(
        input.tempo_bpm.is_finite() && input.tempo_bpm > 0.0,
        "Invalid SynthV tempo BPM"
    );
    let mut base = input.tempo_bpm;
    let mut points: Vec<TempoPoint> = Vec::new();
    let mut changes = input.tempo_points.clone();
    changes.sort_by_key(|point| point.tick);
    for point in changes {
        ensure!(
            point.bpm.is_finite() && point.bpm > 0.0,
            "Invalid SynthV tempo point BPM"
        );
        if point.tick <= 0 {
            base = point.bpm;
            continue;
        }
        let position = GlobalBlick(tick_to_blick(point.tick));
        if let Some(last) = points.last_mut()
            && last.position == position
        {
            last.bpm = point.bpm;
            continue;
        }
        points.push(TempoPoint {
            position,
            bpm: point.bpm,
        });
    }
    let mut all: Vec<TempoPoint> = Vec::with_capacity(points.len() + 1);
    all.push(TempoPoint {
        position: GlobalBlick(0),
        bpm: base,
    });
    for point in points {
        if point.position.0 <= 0 {
            continue;
        }
        // RynthV's TempoMapping drops redundant markers whose BPM equals the
        // previous marker; keep the identical arithmetic.
        if all
            .last()
            .is_none_or(|previous| previous.bpm != point.bpm)
        {
            all.push(point);
        }
    }
    Ok(TempoMapping {
        origin_seconds: 0.0,
        points: all,
        extensions: Extra::new(),
        event_extensions: Vec::new(),
    })
}

fn finite_f64(value: f64, label: &str) -> Result<f64> {
    ensure!(value.is_finite(), "SynthV {label} must be finite");
    Ok(value)
}

fn note_phoneme_attributes(
    note: &PhraseNoteInput,
    tempo: &TempoMapping,
    content_offset: GlobalBlick,
    onset_blick: i64,
) -> Result<Option<serde_json::Value>> {
    let mut entries: Vec<(usize, serde_json::Value)> = Vec::new();
    let note_start = onset_blick
        .checked_add(content_offset.0)
        .ok_or_else(|| anyhow!("Note onset overflows"))?;
    for (index, override_) in &note.phoneme_overrides {
        if let Some(offset_ticks) = override_.offset_ticks {
            let offset_blick = tick_to_blick(i64::from(offset_ticks));
            let position = note_start
                .checked_add(offset_blick)
                .ok_or_else(|| anyhow!("Phoneme offset overflows"))?;
            let seconds = tempo.seconds_at(GlobalBlick(position))
                - tempo.seconds_at(GlobalBlick(note_start));
            ensure!(seconds.is_finite(), "Phoneme offset is not finite");
            let mut object = serde_json::Map::new();
            object.insert("leftOffset".into(), seconds.into());
            entries.push((*index, serde_json::Value::Object(object)));
        }
    }
    if entries.is_empty() {
        return Ok(None);
    }
    let max = entries.iter().map(|(index, _)| *index).max().unwrap_or(0);
    ensure!(max < 4096, "Too many phoneme attribute entries");
    let mut attributes = vec![serde_json::Value::Object(serde_json::Map::new()); max + 1];
    for (index, value) in entries {
        attributes[index] = value;
    }
    Ok(Some(serde_json::Value::Array(attributes)))
}

fn materialize_pitch_points(
    note: &PhraseNoteInput,
    tempo: &TempoMapping,
    content_offset: GlobalBlick,
) -> Result<Vec<(i64, f64)>> {
    for point in &note.pitch_curve {
        ensure!(
            point.x.is_finite() && point.y.is_finite(),
            "Note pitch curve coordinates must be finite"
        );
    }
    let onset_blick = tick_to_blick(note.start_tick);
    let end_blick = tick_to_blick(note.end_tick);
    let start_seconds = tempo.seconds_at(GlobalBlick(onset_blick + content_offset.0));
    let base_pitch = note.pitch as f64 + f64::from(note.tuning_cents) / 100.0;
    let mut converted: Vec<(i64, f64)> = Vec::with_capacity(note.pitch_curve.len() + 2);
    for point in &note.pitch_curve {
        let target_seconds = start_seconds + f64::from(point.x) / 1000.0;
        let global = tempo.position_at(target_seconds);
        let local = global.0 - content_offset.0;
        let pitch = base_pitch + f64::from(point.y) / 10.0;
        if let Some(last) = converted.last_mut()
            && last.0 == local
        {
            last.1 = pitch;
        } else if converted.last().is_none_or(|last| last.0 < local) {
            converted.push((local, pitch));
        }
    }
    if converted.is_empty() {
        converted.push((onset_blick, base_pitch));
    } else if converted[0].0 > onset_blick {
        converted.insert(0, (onset_blick, converted[0].1));
    }
    let last = *converted.last().expect("pitch points are nonempty");
    if last.0 < end_blick {
        converted.push((end_blick, last.1));
    }
    if converted.len() < 2 {
        converted.push((last.0.saturating_add(1), last.1));
    }
    Ok(converted)
}

fn pitch_curve_for_note(
    note: &PhraseNoteInput,
    tempo: &TempoMapping,
    content_offset: GlobalBlick,
) -> Result<Option<PitchControl>> {
    let converted = materialize_pitch_points(note, tempo, content_offset)?;
    let (pos, anchor) = converted[0];
    let relative: Vec<(i64, f64)> = converted
        .into_iter()
        .map(|(time, pitch)| (time - pos, pitch - anchor))
        .collect();
    let id = PITCH_CURVE_ID.fetch_add(1, Ordering::Relaxed).to_string();
    Ok(Some(PitchControl::Curve(PitchCurve {
        pos,
        pitch: anchor,
        id,
        points: relative,
        extra: Extra::new(),
    })))
}

fn combined_sustain_pitch_curve(
    notes: &[PhraseNoteInput],
    tempo: &TempoMapping,
    content_offset: GlobalBlick,
) -> Result<Vec<PitchCurvePoint>> {
    let first = notes
        .first()
        .ok_or_else(|| anyhow!("Sustain pitch curve requires a base note"))?;
    let mut combined: Vec<(i64, f64)> = Vec::new();
    for note in notes {
        let points = materialize_pitch_points(note, tempo, content_offset)?;
        if combined.is_empty() {
            combined = points;
            continue;
        }
        let first_time = points[0].0;
        combined.retain(|(time, _)| *time < first_time);
        for (time, pitch) in points {
            if let Some(last) = combined.last_mut()
                && last.0 == time
            {
                last.1 = pitch;
            } else if combined.last().is_none_or(|last| last.0 < time) {
                combined.push((time, pitch));
            }
        }
    }
    let base_pitch = f64::from(first.pitch);
    let start_blick = tick_to_blick(first.start_tick);
    let start_seconds = tempo.seconds_at(GlobalBlick(start_blick + content_offset.0));
    let mut result: Vec<PitchCurvePoint> = Vec::with_capacity(combined.len());
    for (local, pitch) in combined {
        let seconds = tempo.seconds_at(GlobalBlick(local + content_offset.0));
        let x = ((seconds - start_seconds) * 1000.0) as f32;
        let y = ((pitch - base_pitch) * 10.0) as f32;
        if let Some(last) = result.last_mut()
            && last.x == x
        {
            last.y = y;
        } else if result.last().is_none_or(|last| last.x < x) {
            result.push(PitchCurvePoint { x, y });
        }
    }
    if result.len() < 2 {
        result.push(PitchCurvePoint {
            x: result.last().map_or(1.0, |point| point.x + 1.0),
            y: result.last().map_or(0.0, |point| point.y),
        });
    }
    Ok(result)
}

fn split_syllable_tokens(
    tree: &PreparedTree,
    language: Language,
    tokens: &[String],
) -> Result<Vec<Vec<String>>> {
    let mut groups: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    for token in tokens {
        current.push(token.clone());
        let resolved = tree.resolve_phone(language.id(), token)?;
        if matches!(resolved.source_class, Some("vowel" | "diphthong")) {
            groups.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        if let Some(last) = groups.last_mut() {
            last.extend(current);
        } else {
            groups.push(current);
        }
    }
    if groups.is_empty() {
        groups.push(Vec::new());
    }
    Ok(groups)
}

static PITCH_CURVE_ID: AtomicU64 = AtomicU64::new(1);

fn build_vibrato_envelope(input: &PhrasePreparationInput) -> Option<Automation> {
    if input.part_vibrato_envelope.len() < 2 {
        return None;
    }
    let mut points: Vec<(i64, f64)> = input
        .part_vibrato_envelope
        .iter()
        .map(|(tick, value)| (tick_to_blick(*tick), f64::from(*value)))
        .collect();
    points.sort_by_key(|(position, _)| *position);
    points.dedup_by_key(|(position, _)| *position);
    if points.len() < 2 {
        return None;
    }
    let mut curve = Automation::default();
    curve.points = points;
    Some(curve)
}

fn build_style_params(
    engine: &SynthEngine,
    input: &PhrasePreparationInput,
    family: VoiceFamily,
) -> Result<serde_json::Value> {
    let mut modes = serde_json::Map::new();
    for (name, weight) in &input.style_weights {
        if !weight.is_finite() || !style_weight_is_active(*weight) {
            continue;
        }
        ensure!(
            engine.configuration().styles.contains(name),
            "Current voice bank does not support style {name:?}"
        );
        let value = (f64::from(*weight) * 100.0).clamp(0.0, 150.0);
        let mut components = serde_json::Map::new();
        for component in VocalModeComponent::ALL {
            if family != VoiceFamily::Sv2 && component != VocalModeComponent::Timbre {
                continue;
            }
            components.insert(component.key().into(), value.into());
        }
        modes.insert(name.clone(), serde_json::Value::Object(components));
    }
    Ok(serde_json::Value::Object(modes))
}

fn build_instance_options(
    engine: &SynthEngine,
    input: &PhrasePreparationInput,
    family: VoiceFamily,
) -> Result<Extra> {
    let mut voice = serde_json::Map::new();
    let parameters = [
        ("paramLoudness", f64::from(input.voice_parameters.loudness)),
        ("paramTension", f64::from(input.voice_parameters.tension)),
        (
            "paramBreathiness",
            f64::from(input.voice_parameters.breathiness),
        ),
        ("paramGender", f64::from(input.voice_parameters.gender)),
        ("paramToneShift", f64::from(input.voice_parameters.tone_shift)),
        ("transposeCents", f64::from(input.voice_parameters.pitch_shift)),
        (
            "transposeSemitones",
            f64::from(input.voice_parameters.key_shift),
        ),
    ];
    for (name, value) in parameters {
        finite_f64(value, name)?;
        voice.insert(name.into(), value.into());
    }
    voice.insert("vocalModeInherited".into(), true.into());
    voice.insert("vocalModePreset".into(), "".into());
    voice.insert(
        "vocalModeParams".into(),
        build_style_params(engine, input, family)?,
    );
    let mut instance_options = Extra::new();
    instance_options.insert("voice".into(), serde_json::Value::Object(voice));
    Ok(instance_options)
}

fn build_takes(
    note: &PhraseNoteInput,
    track_pitch_seed: u32,
    acoustic_seed: u32,
) -> Option<serde_json::Value> {
    let pitch = note.pitch_seed.unwrap_or(track_pitch_seed);
    let timbre = acoustic_seed;
    if pitch == 0 && timbre == 0 {
        return None;
    }
    let set = TakeSet {
        active_take_id: 1,
        takes: vec![
            Take {
                id: 0,
                seed_duration: 0,
                seed_pitch: 0,
                seed_timbre: 0,
                liked: false,
            },
            Take {
                id: 1,
                seed_duration: 0,
                seed_pitch: pitch,
                seed_timbre: timbre,
                liked: false,
            },
        ],
        script_data: None,
    };
    Some(set.to_value())
}

impl SynthEngine {
    pub fn load(path: &Path) -> Result<Self> {
        let inventory = VoiceInventory::load(path).map_err(|error| anyhow!(error.to_string()))?;
        let configuration = inventory
            .configuration
            .as_ref()
            .ok_or_else(|| anyhow!("Voice configuration is missing"))?;
        let voice = inventory
            .prepare()
            .map_err(|error| anyhow!(error.to_string()))?;
        let lexicon = LyricFrontend::new(
            synthesis::assets::dictionaries(),
            &configuration.default_language,
            &configuration.supported_languages,
        )
        .map_err(|error| anyhow!(error.to_string()))?;
        let duration_tree = voice
            .model("duration")
            .map_err(|error| anyhow!(error.to_string()))?;
        let sets = compat_phone_sets(duration_tree);
        Ok(Self {
            inventory,
            voice,
            lexicon,
            sets,
            phrase_cache: Mutex::new(PhraseCache::default()),
        })
    }

    pub fn sample_rate(&self) -> u32 {
        synthesis::score::SAMPLE_RATE
    }

    pub fn phoneme_sets(&self) -> &[phones::PhoneSet] {
        &self.sets
    }

    pub fn configuration(&self) -> &VoiceConfiguration {
        self.inventory
            .configuration
            .as_ref()
            .expect("loaded engine has configuration")
    }

    fn detect_language(
        &self,
        input: &PhrasePreparationInput,
        config: &VoiceConfiguration,
    ) -> Result<Language> {
        if let Some(selected) = input
            .selected_language
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return normalize_language(selected)
                .ok_or_else(|| anyhow!("Unsupported SynthV language {selected:?}"));
        }
        let mut candidates = Vec::new();
        for language in &config.supported_languages {
            if let Some(language) = normalize_language(language)
                && !candidates.contains(&language)
            {
                candidates.push(language);
            }
        }
        if candidates.is_empty() {
            return Err(anyhow!("Voice has no supported languages"));
        }
        let candidate_names: Vec<String> = candidates
            .iter()
            .map(|language| format!("{}-phones", language.phone_set()))
            .collect();
        let candidate_refs: Vec<&str> = candidate_names.iter().map(String::as_str).collect();
        let clues: Vec<freeloid_g2p::language::LyricClue> = input
            .notes
            .iter()
            .map(|note| freeloid_g2p::language::LyricClue {
                lyric: &note.lyric,
                phoneme: note
                    .manual_phones
                    .as_deref()
                    .or_else(|| {
                        note.phoneme_overrides
                            .get(&0)
                            .and_then(|override_| override_.phoneme.as_deref())
                    })
                    .or_else(|| {
                        note.phoneme_overrides.values().find_map(|override_| {
                            override_.phoneme.as_deref()
                        })
                    }),
                disabled: note
                    .language_override
                    .as_deref()
                    .is_some_and(|value| !value.trim().is_empty())
                    || note
                        .phoneset_override
                        .as_deref()
                        .is_some_and(|value| !value.trim().is_empty()),
            })
            .collect();
        let detected = freeloid_g2p::language::detect_language(
            &clues,
            &candidate_refs,
            input.phonemizer.as_deref(),
            |lyric| phonemizer::is_language_neutral_lyric(lyric),
            |lyric, candidate| {
                let Some(language) = normalize_language(candidate) else {
                    return false;
                };
                if self.lexicon.resolve_text(language.id(), lyric).is_ok() {
                    return true;
                }
                language == Language::English
                    && lyric
                        .split_ascii_whitespace()
                        .any(|word| word.chars().any(|c| c.is_ascii_alphabetic()))
            },
        );
        if let Some(detected) = detected.and_then(normalize_language) {
            return Ok(detected);
        }
        normalize_language(&config.default_language)
            .ok_or_else(|| anyhow!("Could not determine SynthV phrase language"))
    }

    fn resolve_lyric_tokens(
        &self,
        tree: &PreparedTree,
        language: Language,
        lyric: &str,
        warnings: &mut Vec<String>,
    ) -> Result<Vec<String>> {
        match self.lexicon.resolve_text(language.id(), lyric) {
            Ok(syllables) => {
                let tokens: Vec<String> = syllables.into_iter().flatten().collect();
                if !tokens.is_empty() {
                    return Ok(tokens);
                }
            }
            Err(error) => {
                if language == Language::English
                    && let Ok(tokens) = g2p_english_tokens(tree, language, lyric)
                {
                    warnings.push(format!(
                        "note {lyric:?} resolved with the bundled English G2P fallback"
                    ));
                    return Ok(tokens);
                }
                if let Ok(tokens) = explicit_tokens(tree, language, lyric) {
                    return Ok(tokens);
                }
                return Err(anyhow!(error.to_string()));
            }
        }
        Err(anyhow!("SynthV lyric {lyric:?} has no synthesizable phonemes"))
    }

    fn resolve_manual_tokens(
        &self,
        tree: &PreparedTree,
        language: Language,
        manual: &str,
        warnings: &mut Vec<String>,
    ) -> Result<Vec<String>> {
        let text = manual.trim();
        if text.is_empty() {
            bail!("SynthV manual phonemes are empty");
        }
        if let Ok(tokens) = explicit_tokens(tree, language, text) {
            return Ok(tokens);
        }
        if let Some(stripped) = text
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'))
            .or_else(|| text.strip_prefix('.'))
            && let Ok(tokens) = explicit_tokens(tree, language, stripped)
        {
            return Ok(tokens);
        }
        // A single legacy alias such as "ka" may be a lyric/romaji spelling.
        if let Ok(tokens) = self.resolve_lyric_tokens(tree, language, text, warnings) {
            return Ok(tokens);
        }
        if language == Language::English
            && let Ok(tokens) = g2p_english_tokens(tree, language, text)
        {
            return Ok(tokens);
        }
        Err(anyhow!(
            "Unknown {} manual phonemes {manual:?} for this voice model",
            language.label()
        ))
    }

    fn replacement_tokens(
        &self,
        tree: &PreparedTree,
        language: Language,
        replacement: &str,
        warnings: &mut Vec<String>,
    ) -> Result<Vec<String>> {
        if let Ok(tokens) = explicit_tokens(tree, language, replacement) {
            return Ok(tokens);
        }
        if let Ok(tokens) = self.resolve_lyric_tokens(tree, language, replacement, warnings) {
            return Ok(tokens);
        }
        if language == Language::English
            && let Ok(tokens) = g2p_english_tokens(tree, language, replacement)
        {
            return Ok(tokens);
        }
        Err(anyhow!(
            "Unknown {} phoneme override {replacement:?}",
            language.label()
        ))
    }

    fn resolve_note_language(
        &self,
        base_language: Language,
        note: &PhraseNoteInput,
        index: usize,
    ) -> Result<ResolvedNoteLanguage> {
        let config = self.configuration();
        let requested_language = note
            .language_override
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let mut language = match requested_language {
            Some(value) => normalize_language(value)
                .ok_or_else(|| anyhow!("Invalid SynthV note language override {value:?}"))?,
            None => base_language,
        };
        let requested_phoneset = note
            .phoneset_override
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if let Some(phoneset) = requested_phoneset {
            if let Some(implied) = normalize_phone_set_language(phoneset)
                && requested_language.is_none()
                && implied != language
                && language.phoneme_alphabet() != phoneset.to_ascii_lowercase()
            {
                language = implied;
            } else if requested_language.is_none()
                && language.phoneme_alphabet() != "xsampa"
                && normalize_phone_set_language(phoneset).is_some()
                && normalize_phone_set_language(phoneset) != Some(language)
            {
                language = normalize_phone_set_language(phoneset).unwrap();
            }
        }
        ensure!(
            language_supported(config, language),
            "Voice bank does not support {} for note {index}",
            language.label()
        );
        let phoneset = if let Some(phoneset) = requested_phoneset {
            let left: String = phoneset
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .map(|c| c.to_ascii_lowercase())
                .collect();
            let alphabet = language.phoneme_alphabet();
            ensure!(
                left.contains(alphabet)
                    || (alphabet == "xsampa" && left.contains("xsampa"))
                    || (alphabet == "arpabet" && left.contains("arpabet"))
                    || (alphabet == "romaji" && left.contains("romaji")),
                "{} phoneme set should be {}, but is {phoneset:?}",
                language.label(),
                alphabet
            );
            Some(alphabet.to_owned())
        } else {
            None
        };
        Ok(ResolvedNoteLanguage {
            language,
            language_override: requested_language.is_some() || language != base_language,
            phoneset,
        })
    }

    fn resolve_non_continuation_lyric(
        &self,
        note: &PhraseNoteInput,
        index: usize,
        language: Language,
        duration_tree: &PreparedTree,
        warnings: &mut Vec<String>,
    ) -> Result<(String, Vec<String>, Option<String>)> {
        let lyric = note.lyric.trim();
        let mut phoneme_string: Option<String> = None;
        let mut tracked_tokens: Vec<String> = Vec::new();
        let mut resolved_lyric = note.lyric.clone();
        let full_manual = note
            .phoneme_overrides
            .get(&0)
            .and_then(|override_| override_.phoneme.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .or_else(|| {
                note.manual_phones
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
            });
        if let Some(manual) = full_manual {
            let tokens =
                self.resolve_manual_tokens(duration_tree, language, manual, warnings)?;
            tracked_tokens = tokens.clone();
            phoneme_string = Some(tokens.join(" "));
        } else {
            let explicit_notation = if lyric.starts_with('[') && lyric.ends_with(']') {
                Some(&lyric[1..lyric.len() - 1])
            } else {
                lyric.strip_prefix('.')
            };
            let lower = lyric.to_ascii_lowercase();
            if let Some(text) = explicit_notation {
                let resolved =
                    explicit_tokens(duration_tree, language, text).map_err(|error| {
                        anyhow!("Note {index} lyric {lyric:?}: {error}")
                    })?;
                tracked_tokens = resolved.clone();
                phoneme_string = Some(resolved.join(" "));
            } else if matches!(lower.as_str(), "br" | "sil" | "pau" | "cl") {
                let token = pause_token(duration_tree, language, lyric);
                tracked_tokens.push(token.clone());
                phoneme_string = Some(token);
            } else {
                let text = if lyric.is_empty()
                    || !lyric.chars().any(char::is_alphanumeric)
                {
                    default_lyric(language)
                } else {
                    lyric
                };
                resolved_lyric = text.to_owned();
                match self.lexicon.resolve_text(language.id(), text) {
                    Ok(syllables) => {
                        tracked_tokens = syllables.into_iter().flatten().collect();
                    }
                    Err(error) => {
                        if language == Language::English
                            && let Ok(tokens) =
                                g2p_english_tokens(duration_tree, language, text)
                        {
                            warnings.push(format!(
                                "note {text:?} resolved with the bundled English G2P fallback"
                            ));
                            tracked_tokens = tokens.clone();
                            phoneme_string = Some(tokens.join(" "));
                        } else if let Ok(tokens) =
                            explicit_tokens(duration_tree, language, text)
                        {
                            tracked_tokens = tokens.clone();
                            phoneme_string = Some(tokens.join(" "));
                        } else {
                            return Err(anyhow!(
                                "Note {index} · {}: {error}",
                                language.label()
                            ));
                        }
                    }
                }
            }
            let mut replaced = false;
            for (override_index, override_) in &note.phoneme_overrides {
                if *override_index == 0 {
                    continue;
                }
                let Some(replacement) = override_
                    .phoneme
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                else {
                    continue;
                };
                if *override_index >= tracked_tokens.len() {
                    continue;
                }
                let replacement = self.replacement_tokens(
                    duration_tree,
                    language,
                    replacement,
                    warnings,
                )?;
                tracked_tokens.splice(*override_index..=*override_index, replacement);
                replaced = true;
            }
            if replaced {
                phoneme_string = Some(tracked_tokens.join(" "));
            }
        }
        Ok((resolved_lyric, tracked_tokens, phoneme_string))
    }

    fn expand_continuation_notes(
        &self,
        input: &PhrasePreparationInput,
        base_language: Language,
        duration_tree: &PreparedTree,
        tempo: &TempoMapping,
        content_offset: GlobalBlick,
        warnings: &mut Vec<String>,
    ) -> Result<Vec<PhraseNoteInput>> {
        let has_continuation = input
            .notes
            .iter()
            .any(|note| phonemizer::is_continuation_lyric(&note.lyric));
        if !has_continuation {
            return Ok(input.notes.clone());
        }
        let mut output = Vec::with_capacity(input.notes.len());
        let mut index = 0usize;
        while index < input.notes.len() {
            let note = &input.notes[index];
            let lyric = note.lyric.trim();
            if phonemizer::is_continuation_lyric(lyric) {
                output.push(note.clone());
                index += 1;
                continue;
            }
            let mut followers = Vec::new();
            let mut candidate = index + 1;
            while candidate < input.notes.len() {
                let previous = &input.notes[candidate - 1];
                let next = &input.notes[candidate];
                if previous.end_tick != next.start_tick
                    || !phonemizer::is_continuation_lyric(&next.lyric)
                    || next
                        .language_override
                        .as_deref()
                        .is_some_and(|value| !value.trim().is_empty())
                    || next
                        .phoneset_override
                        .as_deref()
                        .is_some_and(|value| !value.trim().is_empty())
                {
                    break;
                }
                followers.push(candidate);
                candidate += 1;
            }
            if followers.is_empty() {
                output.push(note.clone());
                index += 1;
                continue;
            }
            let language_info = self.resolve_note_language(base_language, note, index)?;
            let (resolved_lyric, tokens, _) = self.resolve_non_continuation_lyric(
                note,
                index,
                language_info.language,
                duration_tree,
                warnings,
            )?;
            let groups =
                split_syllable_tokens(duration_tree, language_info.language, &tokens)?;
            let mut slots = vec![index];
            if groups.len() > 1 {
                for &follower in &followers {
                    if slots.len() >= groups.len() {
                        break;
                    }
                    if !phonemizer::continuation_has_natural_pitch_onset(
                        &input.notes[follower].lyric,
                    ) {
                        break;
                    }
                    slots.push(follower);
                }
            }
            let distribute = slots.len() > 1;
            let last_slot = *slots.last().expect("at least the base slot");
            let sustain: Vec<usize> = followers
                .iter()
                .copied()
                .filter(|candidate| !slots.contains(candidate))
                .collect();
            for (slot_position, &slot_index) in slots.iter().enumerate() {
                let is_last = slot_position + 1 == slots.len();
                let slot_note = &input.notes[slot_index];
                let slot_tokens: Vec<String> = if distribute {
                    if is_last {
                        groups[slot_position..].iter().flatten().cloned().collect()
                    } else {
                        groups[slot_position].clone()
                    }
                } else {
                    tokens.clone()
                };
                let mut synthetic = slot_note.clone();
                synthetic.lyric = resolved_lyric.clone();
                synthetic.manual_phones = Some(slot_tokens.join(" "));
                for override_ in synthetic.phoneme_overrides.values_mut() {
                    override_.phoneme = None;
                }
                if slot_index != index {
                    if synthetic.language_override.is_none() {
                        synthetic.language_override = note.language_override.clone();
                    }
                    if synthetic.phoneset_override.is_none() {
                        synthetic.phoneset_override = note.phoneset_override.clone();
                    }
                }
                if is_last && !sustain.is_empty() {
                    let mut chain = Vec::with_capacity(sustain.len() + 1);
                    chain.push(slot_note.clone());
                    chain.extend(sustain.iter().map(|&sustain_index| input.notes[sustain_index].clone()));
                    synthetic.end_tick = input.notes[*sustain.last().unwrap()].end_tick;
                    synthetic.pitch_curve = combined_sustain_pitch_curve(
                        &chain,
                        tempo,
                        content_offset,
                    )?;
                    synthetic.tuning_cents = 0;
                    synthetic.snap_first = false;
                }
                output.push(synthetic);
            }
            debug_assert_eq!(last_slot, *slots.last().unwrap());
            index = followers.last().copied().unwrap_or(index) + 1;
        }
        Ok(output)
    }

    pub fn prepare_phrase(&self, input: &PhrasePreparationInput) -> Result<PreparedPhrase> {
        ensure!(!input.notes.is_empty(), "SynthV phrase has no notes");
        let duration_tree = self
            .voice
            .model("duration")
            .map_err(|error| anyhow!(error.to_string()))?;
        let config = self.configuration();
        let family = self.voice.family;
        let base_language = self.detect_language(input, config)?;
        ensure!(
            language_supported(config, base_language),
            "Current voice bank does not support {}",
            base_language.label()
        );
        let tempo = build_tempo_mapping(input)?;
        let content_offset = GlobalBlick(tick_to_blick(input.part_position_tick));
        let mut warnings = Vec::new();
        let expanded_notes = self.expand_continuation_notes(
            input,
            base_language,
            &duration_tree,
            &tempo,
            content_offset,
            &mut warnings,
        )?;
        let mut notes = Vec::with_capacity(expanded_notes.len());
        let mut pitch_curves: Vec<PitchControl> = Vec::new();
        let mut previous_end_tick: Option<i64> = None;
        let mut previous_tokens: Option<Vec<String>> = None;
        let mut previous_language = base_language;
        for (index, note) in expanded_notes.iter().enumerate() {
            ensure!(
                note.end_tick > note.start_tick,
                "SynthV note {index} has nonpositive duration"
            );
            ensure!(
                note.pitch
                    .checked_add(input.part_pitch_offset)
                    .is_some_and(|pitch| (0..=127).contains(&pitch)),
                "SynthV note {index} MIDI pitch is outside 0..=127"
            );
            let requested_language = note
                .language_override
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty());
            let mut language = match requested_language {
                Some(value) => normalize_language(value)
                    .ok_or_else(|| anyhow!("Invalid SynthV note language override {value:?}"))?,
                None => base_language,
            };
            let requested_phoneset = note
                .phoneset_override
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty());
            if let Some(phoneset) = requested_phoneset {
                if let Some(implied) = normalize_phone_set_language(phoneset)
                    && requested_language.is_none()
                    && implied != language
                    && language.phoneme_alphabet() != phoneset.to_ascii_lowercase()
                {
                    language = implied;
                } else if requested_language.is_none()
                    && language.phoneme_alphabet() != "xsampa"
                    && normalize_phone_set_language(phoneset).is_some()
                    && normalize_phone_set_language(phoneset) != Some(language)
                {
                    language = normalize_phone_set_language(phoneset).unwrap();
                }
            }
            ensure!(
                language_supported(config, language),
                "Voice bank does not support {} for note {index}",
                language.label()
            );
            let mut attributes = Extra::new();
            attributes.insert("evenSyllableDuration".into(), true.into());
            if requested_language.is_some() || language != base_language {
                attributes.insert("languageOverride".into(), language.id().into());
            }
            if let Some(phoneset) = requested_phoneset {
                let left: String = phoneset
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                let alphabet = language.phoneme_alphabet();
                ensure!(
                    left.contains(alphabet)
                        || (alphabet == "xsampa" && left.contains("xsampa"))
                        || (alphabet == "arpabet" && left.contains("arpabet"))
                        || (alphabet == "romaji" && left.contains("romaji")),
                    "{} phoneme set should be {}, but is {phoneset:?}",
                    language.label(),
                    alphabet
                );
                attributes.insert("phonesetOverride".into(), alphabet.into());
            }
            let onset_blick = tick_to_blick(note.start_tick);
            let end_blick = tick_to_blick(note.end_tick);
            let lyric = note.lyric.trim();
            let continuation = phonemizer::is_continuation_lyric(lyric);
            let mut phoneme_string: Option<String> = None;
            let mut tracked_tokens: Vec<String> = Vec::new();
            let mut resolved_lyric = note.lyric.clone();
            if continuation {
                let contiguous = previous_end_tick == Some(note.start_tick);
                let tokens = if contiguous {
                    previous_tokens.take().unwrap_or_default()
                } else {
                    Vec::new()
                };
                let token = tokens
                    .iter()
                    .rev()
                    .find(|token| sustainable_token(duration_tree, previous_language, token))
                    .or_else(|| {
                        tokens
                            .iter()
                            .rev()
                            .find(|token| sustainable_token(duration_tree, language, token))
                    })
                    .cloned()
                    .ok_or_else(|| {
                        anyhow!(
                            "SynthV continuation {lyric:?} has no contiguous preceding syllable"
                        )
                    })?;
                let token = normalize_phone_token(duration_tree, language, &token).unwrap_or(token);
                tracked_tokens.push(token.clone());
                phoneme_string = Some(token);
            } else {
                let full_manual = note
                    .phoneme_overrides
                    .get(&0)
                    .and_then(|override_| override_.phoneme.as_deref())
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .or_else(|| {
                        note.manual_phones
                            .as_deref()
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                    });
                if let Some(manual) = full_manual {
                    let tokens =
                        self.resolve_manual_tokens(duration_tree, language, manual, &mut warnings)?;
                    tracked_tokens = tokens.clone();
                    phoneme_string = Some(tokens.join(" "));
                } else {
                    let explicit_notation = if lyric.starts_with('[') && lyric.ends_with(']') {
                        Some(&lyric[1..lyric.len() - 1])
                    } else {
                        lyric.strip_prefix('.')
                    };
                    let lower = lyric.to_ascii_lowercase();
                    if let Some(text) = explicit_notation {
                        let resolved =
                            explicit_tokens(duration_tree, language, text).map_err(|error| {
                                anyhow!("Note {index} lyric {lyric:?}: {error}")
                            })?;
                        tracked_tokens = resolved.clone();
                        phoneme_string = Some(resolved.join(" "));
                    } else if matches!(lower.as_str(), "br" | "sil" | "pau" | "cl") {
                        let token = pause_token(duration_tree, language, lyric);
                        tracked_tokens.push(token.clone());
                        phoneme_string = Some(token);
                    } else {
                        let text = if lyric.is_empty()
                            || !lyric.chars().any(char::is_alphanumeric)
                        {
                            default_lyric(language)
                        } else {
                            lyric
                        };
                        resolved_lyric = text.to_owned();
                        match self.lexicon.resolve_text(language.id(), text) {
                            Ok(syllables) => {
                                tracked_tokens = syllables.into_iter().flatten().collect();
                            }
                            Err(error) => {
                                if language == Language::English
                                    && let Ok(tokens) =
                                        g2p_english_tokens(duration_tree, language, text)
                                {
                                    warnings.push(format!(
                                        "note {text:?} resolved with the bundled English G2P fallback"
                                    ));
                                    tracked_tokens = tokens.clone();
                                    phoneme_string = Some(tokens.join(" "));
                                } else if let Ok(tokens) =
                                    explicit_tokens(duration_tree, language, text)
                                {
                                    tracked_tokens = tokens.clone();
                                    phoneme_string = Some(tokens.join(" "));
                                } else {
                                    return Err(anyhow!(
                                        "Note {index} · {}: {error}",
                                        language.label()
                                    ));
                                }
                            }
                        }
                    }
                    let mut replaced = false;
                    for (override_index, override_) in &note.phoneme_overrides {
                        if *override_index == 0 {
                            continue;
                        }
                        let Some(replacement) = override_
                            .phoneme
                            .as_deref()
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                        else {
                            continue;
                        };
                        if *override_index >= tracked_tokens.len() {
                            continue;
                        }
                        let replacement = self.replacement_tokens(
                            duration_tree,
                            language,
                            replacement,
                            &mut warnings,
                        )?;
                        tracked_tokens.splice(*override_index..=*override_index, replacement);
                        replaced = true;
                    }
                    if replaced {
                        phoneme_string = Some(tracked_tokens.join(" "));
                    }
                }
            }
            let previous_tokens_out = tracked_tokens.clone();
            if !note.expression_x.is_finite() || !note.expression_y.is_finite() {
                bail!("SynthV note {index} expression coordinates must be finite");
            }
            if note.expression_x != 0.0 || note.expression_y != 0.0 {
                ensure!(
                    NotePerformance::valid_expression(note.expression_x, note.expression_y),
                    "Note {index} expression coordinates are outside [-1, 1]"
                );
                attributes.insert("expValueX".into(), note.expression_x.into());
                attributes.insert("expValueY".into(), note.expression_y.into());
            }
            ensure!(
                note.vibrato_modulation.is_finite(),
                "SynthV note {index} vibrato modulation must be finite"
            );
            if (note.vibrato_modulation - 1.0).abs() > f64::EPSILON {
                ensure!(
                    NotePerformance::valid_vibrato(note.vibrato_modulation),
                    "Note {index} vibrato modulation is outside [0, 2]"
                );
                attributes.insert("dF0VbrMod".into(), note.vibrato_modulation.into());
            }
            let rap = note.rap_tone.is_some() || note.rap_intonation.is_some();
            if let Some(value) = note.rap_tone {
                ensure!(value.is_finite(), "Note {index} rap tone is not finite");
                ensure!(
                    NotePerformance::valid_rap_tone(Some(value as f32)),
                    "Note {index} rap tone is outside its range"
                );
                attributes.insert("rTone".into(), value.into());
            }
            if let Some(value) = note.rap_intonation {
                ensure!(value.is_finite(), "Note {index} rap intonation is not finite");
                ensure!(
                    NotePerformance::valid_rap_intonation(Some(value as f32)),
                    "Note {index} rap intonation is outside its range"
                );
                attributes.insert("rIntonation".into(), value.into());
            }
            let musical_type = if rap {
                ensure!(
                    family != VoiceFamily::Sv1,
                    "Native first-generation voices do not support rap synthesis yet"
                );
                "rap"
            } else {
                "singing"
            };
            if let Some(phonemes) =
                note_phoneme_attributes(note, &tempo, content_offset, onset_blick)?
            {
                attributes.insert("phonemes".into(), phonemes);
            }
            let mut extensions = Extra::new();
            if let Some(takes) = build_takes(note, input.pitch_seed, input.acoustic_seed) {
                extensions.insert("takes".into(), takes);
            }
            if let Some(curve) =
                pitch_curve_for_note(note, &tempo, content_offset)?
            {
                pitch_curves.push(curve);
            }
            notes.push(plan::NoteInput {
                id: note
                    .source_id
                    .unwrap_or_else(|| u64::try_from(index + 1).unwrap_or(u64::MAX)),
                onset: LocalBlick(onset_blick),
                duration: end_blick.saturating_sub(onset_blick),
                pitch: note.pitch,
                lyrics: resolved_lyric,
                phonemes: phoneme_string.unwrap_or_default(),
                musical_type: musical_type.to_owned(),
                attributes,
                extensions,
            });
            previous_end_tick = Some(note.end_tick);
            previous_tokens = Some(previous_tokens_out);
            previous_language = language;
        }
        // Note-local pitch controls first, then explicit part controls win.
        for control in &input.part_pitch_controls {
            match control {
                PitchControlInput::Point {
                    position_tick,
                    pitch,
                } => {
                    ensure!(pitch.is_finite(), "Part pitch control is not finite");
                    pitch_curves.push(PitchControl::Point(PitchPoint::new(
                        tick_to_blick(*position_tick),
                        *pitch,
                    )));
                }
                PitchControlInput::Curve {
                    position_tick,
                    pitch,
                    points,
                } => {
                    ensure!(pitch.is_finite(), "Part pitch control is not finite");
                    let converted: Vec<(i64, f64)> = points
                        .iter()
                        .map(|(tick, value)| {
                            ensure!(value.is_finite(), "Part pitch control point is not finite");
                            Ok((tick_to_blick(*tick), *value))
                        })
                        .collect::<Result<_>>()?;
                    ensure!(
                        converted.len() >= 2
                            && converted.windows(2).all(|pair| pair[0].0 < pair[1].0),
                        "Part pitch curve requires at least two increasing points"
                    );
                    let id = PITCH_CURVE_ID.fetch_add(1, Ordering::Relaxed).to_string();
                    pitch_curves.push(PitchControl::Curve(PitchCurve {
                        pos: tick_to_blick(*position_tick),
                        pitch: *pitch,
                        id,
                        points: converted,
                        extra: Extra::new(),
                    }));
                }
            }
        }
        let mut automation: BTreeMap<String, Automation> = BTreeMap::new();
        if let Some(curve) = build_vibrato_envelope(input) {
            automation.insert("vibratoEnv".into(), curve);
        }
        let first_seconds = input
            .notes
            .iter()
            .map(|note| note.start_tick)
            .min()
            .map(|tick| {
                tempo.seconds_at(GlobalBlick(
                    tick_to_blick(tick) + content_offset.0,
                ))
            })
            .unwrap_or(0.0);
        let last_seconds = input
            .notes
            .iter()
            .map(|note| note.end_tick)
            .max()
            .map(|tick| {
                tempo.seconds_at(GlobalBlick(
                    tick_to_blick(tick) + content_offset.0,
                ))
            })
            .unwrap_or(first_seconds);
        let visible_begin = match input.visible_begin_tick {
            Some(tick) => GlobalBlick(tick_to_blick(tick)),
            None => tempo.position_at(first_seconds - PHRASE_EDGE_SILENCE_SECONDS),
        };
        let visible_end = match input.visible_end_tick {
            Some(tick) => Some(GlobalBlick(tick_to_blick(tick))),
            None => Some(tempo.position_at(last_seconds + PHRASE_EDGE_SILENCE_SECONDS)),
        };
        let instance_options = build_instance_options(self, input, family)?;
        let owner = OwnerInput {
            group_id: "freeloid".into(),
            content_offset,
            visible_begin,
            visible_end,
            pitch_offset: input.part_pitch_offset,
            notes,
            automation,
            vocal_modes: BTreeMap::new(),
            track_automation: BTreeMap::new(),
            track_vocal_modes: BTreeMap::new(),
            track_automation_offset: GlobalBlick(0),
            pitch_controls: pitch_curves,
            group_options: Extra::new(),
            voice: VoiceInput {
                model_content_identity: None,
                database: serde_json::json!({
                    "name": "",
                    "language": canonical_language(base_language),
                    "languageOverride": "",
                    "phonesetOverride": "",
                    "backendType": "",
                    "version": "-2"
                }),
                instance_options,
                track_default_database: serde_json::json!({}),
                track_default_options: Extra::new(),
                track_options: Extra::new(),
                dictionary: None,
            },
            tempo,
            sample_rate: synthesis::score::SAMPLE_RATE,
            output_options: Extra::new(),
            project_options: Extra::new(),
        };
        let phrase = prepare_owner(&owner, &self.lexicon, duration_tree, family)
            .map_err(|error| anyhow!(error.to_string()))?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.inventory.content_hash.hash(&mut hasher);
        format!("{input:?}").hash(&mut hasher);
        let key = hasher.finish();
        Ok(PreparedPhrase {
            language: canonical_language(base_language).to_owned(),
            warnings,
            inner: Arc::new(phrase),
            key,
        })
    }

    fn resolve_identity(&self, options: &RenderOptions) -> Result<Option<u64>> {
        if !self.voice.family.requires_identity() {
            return Ok(None);
        }
        if let Some(text) = options
            .model_identity
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            let value = session_identity::parse_identity(text)
                .map_err(|error| anyhow!(error.to_string()))?;
            return Ok(Some(value));
        }
        let value = session_identity::synthesis_identity(
            &self.configuration().name,
            self.voice.family.model_version(),
        )
        .map_err(|error| anyhow!(error.to_string()))?;
        Ok(Some(value))
    }

    fn select_voice(&self, speaker: Option<&str>) -> Result<VoiceSelectionRef<'_>> {
        if self.voice.speakers.is_empty() {
            return Ok(VoiceSelectionRef::Borrowed(&self.voice));
        }
        let Some(speaker) = speaker.map(str::trim).filter(|value| !value.is_empty()) else {
            return Ok(VoiceSelectionRef::Borrowed(&self.voice));
        };
        let selected = if let Ok(index) = speaker.parse::<usize>() {
            self.voice.speakers.get(index)
        } else {
            self.voice
                .speakers
                .iter()
                .find(|item| item.name == speaker)
                .or_else(|| self.voice.speakers.iter().find(|item| item.part == speaker))
        }
        .ok_or_else(|| anyhow!("Unknown SynthV speaker {speaker:?}"))?;
        let member = self
            .voice
            .member(selected)
            .map_err(|error| anyhow!(error.to_string()))?;
        Ok(VoiceSelectionRef::Member(member))
    }

    fn render_raw(
        &self,
        phrase: &PreparedPhrase,
        options: &RenderOptions,
    ) -> Result<synth_engine::RenderResult> {
        let identity = self.resolve_identity(options)?;
        let selection = self.select_voice(options.speaker.as_deref())?;
        let started = std::time::Instant::now();
        let voice = selection.as_ref();
        let mut prepared = synthesis::engine::progressive::prepare_phrase(
            voice,
            identity,
            &phrase.inner,
            |_stage| Ok::<(), VoiceError>(()),
        )
        .map_err(|error| anyhow!(error.to_string()))?;
        let network = synthesis::engine::progressive::Network::prepare(voice)
            .map_err(|error| anyhow!(error.to_string()))?;
        while let Some(mut cursor) = prepared
            .start(&network, voice, 0.0)
            .map_err(|error| anyhow!(error.to_string()))?
        {
            while !cursor.is_finished() {
                prepared
                    .advance(&mut cursor, 4096, |_stage| Ok::<(), VoiceError>(()))
                    .map_err(|error| anyhow!(error.to_string()))?;
            }
        }
        let result = prepared
            .finish()
            .map_err(|error| anyhow!(error.to_string()))?;
        if std::env::var_os("FREELOID_SYNTHV_TIMINGS").is_some() {
            eprintln!(
                "SynthV timings total={:.1}ms duration={:.1} pitch={:.1} timbre={:.1} vocoder={:.1} visuals={:.1}",
                started.elapsed().as_secs_f64() * 1000.0,
                result.timings.duration_ms,
                result.timings.pitch_ms,
                result.timings.timbre_ms,
                result.timings.vocoder_ms,
                result.timings.visuals_ms,
            );
        }
        Ok(result)
    }

    pub fn render_prepared(
        &self,
        phrase: &PreparedPhrase,
        options: &RenderOptions,
    ) -> Result<PhraseRender> {
        let mut key_hasher = std::collections::hash_map::DefaultHasher::new();
        phrase.key.hash(&mut key_hasher);
        options.hash(&mut key_hasher);
        let key = key_hasher.finish();
        {
            let mut cache = self
                .phrase_cache
                .lock()
                .map_err(|_| anyhow!("SynthV phrase cache is unavailable"))?;
            if let Some((samples, start_seconds)) = cache.get(&key) {
                return Ok(PhraseRender {
                    samples,
                    generated: false,
                    start_seconds,
                    sample_rate: synthesis::score::SAMPLE_RATE,
                });
            }
        }
        let result = self.render_raw(phrase, options)?;
        let audio = result.audio;
        let samples: Arc<[f32]> = audio.samples().to_vec().into();
        let start_seconds = audio.start_seconds();
        let sample_rate = audio.sample_rate();
        let mut cache = self
            .phrase_cache
            .lock()
            .map_err(|_| anyhow!("SynthV phrase cache is unavailable"))?;
        cache.insert(key, samples.clone(), start_seconds);
        Ok(PhraseRender {
            samples,
            generated: true,
            start_seconds,
            sample_rate,
        })
    }

    pub fn cached_prepared(
        &self,
        phrase: &PreparedPhrase,
        options: &RenderOptions,
    ) -> Result<Option<PhraseRender>> {
        let mut key_hasher = std::collections::hash_map::DefaultHasher::new();
        phrase.key.hash(&mut key_hasher);
        options.hash(&mut key_hasher);
        let key = key_hasher.finish();
        let mut cache = self
            .phrase_cache
            .lock()
            .map_err(|_| anyhow!("SynthV phrase cache is unavailable"))?;
        Ok(cache.get(&key).map(|(samples, start_seconds)| PhraseRender {
            samples,
            generated: false,
            start_seconds,
            sample_rate: synthesis::score::SAMPLE_RATE,
        }))
    }

    pub fn render_live_phrase_streaming(
        &self,
        phrase: &PreparedPhrase,
        options: &RenderOptions,
        mut on_event: impl FnMut(StreamEvent),
    ) -> Result<LivePhraseRender> {
        let mut key_hasher = std::collections::hash_map::DefaultHasher::new();
        phrase.key.hash(&mut key_hasher);
        options.hash(&mut key_hasher);
        let key = key_hasher.finish();
        {
            let mut cache = self
                .phrase_cache
                .lock()
                .map_err(|_| anyhow!("SynthV phrase cache is unavailable"))?;
            if let Some((samples, start_seconds)) = cache.get(&key) {
                on_event(StreamEvent::Start(StreamOutputInfo {
                    start_seconds,
                    samples: samples.len(),
                    sample_rate: synthesis::score::SAMPLE_RATE,
                }));
                if !samples.is_empty() {
                    on_event(StreamEvent::Chunk(StreamChunk {
                        offset: 0,
                        samples: samples.clone(),
                    }));
                }
                return Ok(LivePhraseRender {
                    samples,
                    sample_rate: synthesis::score::SAMPLE_RATE,
                    generated: false,
                    start_seconds,
                });
            }
        }
        let identity = self.resolve_identity(options)?;
        let selection = self.select_voice(options.speaker.as_deref())?;
        let voice = selection.as_ref();
        let rate = synthesis::score::SAMPLE_RATE;
        let mut prepared = synthesis::engine::progressive::prepare_phrase(
            voice,
            identity,
            &phrase.inner,
            |_stage| Ok::<(), VoiceError>(()),
        )
        .map_err(|error| anyhow!(error.to_string()))?;
        let model_range = prepared.model_samples();
        let model_origin = model_range.start;
        let model_len = usize::try_from(model_range.end - model_range.start)
            .map_err(|_| anyhow!("SynthV model sample range overflows"))?;
        let components_start = model_origin as f64 / f64::from(rate);
        let visible_begin = phrase.inner.visible_begin_seconds;
        let visible_end = phrase.inner.visible_end_seconds;
        let first = ((visible_begin.max(0.0) - components_start) * f64::from(rate))
            .ceil()
            .clamp(0.0, model_len as f64) as usize;
        let end = visible_end.map_or(model_len, |visible_end| {
            ((visible_end - components_start) * f64::from(rate))
                .floor()
                .clamp(0.0, model_len as f64) as usize
        });
        ensure!(
            first < end,
            "Rendered components have no visible samples"
        );
        let final_start_seconds = components_start + first as f64 / f64::from(rate);
        let final_len = end - first;
        on_event(StreamEvent::Start(StreamOutputInfo {
            start_seconds: final_start_seconds,
            samples: final_len,
            sample_rate: rate,
        }));
        let network = synthesis::engine::progressive::Network::prepare(voice)
            .map_err(|error| anyhow!(error.to_string()))?;
        while let Some(mut cursor) = prepared
            .start(&network, voice, 0.0)
            .map_err(|error| anyhow!(error.to_string()))?
        {
            while !cursor.is_finished() {
                let chunks = prepared
                    .advance(&mut cursor, 2048, |_stage| Ok::<(), VoiceError>(()))
                    .map_err(|error| anyhow!(error.to_string()))?;
                for chunk in chunks {
                    if chunk.samples().is_empty() {
                        continue;
                    }
                    let abs_start = (chunk.start_seconds() * f64::from(rate)).round() as i64;
                    let offset = abs_start - (model_origin + first as i64);
                    on_event(StreamEvent::Chunk(StreamChunk {
                        offset,
                        samples: chunk.samples().to_vec().into(),
                    }));
                }
            }
        }
        let result = prepared
            .finish()
            .map_err(|error| anyhow!(error.to_string()))?;
        let audio = result.audio;
        let samples: Arc<[f32]> = audio.samples().to_vec().into();
        let start_seconds = audio.start_seconds();
        let sample_rate = audio.sample_rate();
        let mut cache = self
            .phrase_cache
            .lock()
            .map_err(|_| anyhow!("SynthV phrase cache is unavailable"))?;
        cache.insert(key, samples.clone(), start_seconds);
        Ok(LivePhraseRender {
            samples,
            sample_rate,
            generated: true,
            start_seconds,
        })
    }

    pub fn render_live_phrase(
        &self,
        phrase: &PreparedPhrase,
        options: &RenderOptions,
    ) -> Result<LivePhraseRender> {
        let rendered = self.render_prepared(phrase, options)?;
        Ok(LivePhraseRender {
            samples: rendered.samples,
            sample_rate: rendered.sample_rate,
            generated: rendered.generated,
            start_seconds: rendered.start_seconds,
        })
    }
}

enum VoiceSelectionRef<'a> {
    Borrowed(&'a PreparedVoice),
    Member(PreparedVoice),
}

impl VoiceSelectionRef<'_> {
    fn as_ref(&self) -> &PreparedVoice {
        match self {
            Self::Borrowed(voice) => voice,
            Self::Member(voice) => voice,
        }
    }
}

#[derive(Default)]
struct EngineCache {
    entries: HashMap<PathBuf, (u64, Arc<SynthEngine>)>,
    order: VecDeque<PathBuf>,
}

fn engine_cache() -> &'static Mutex<EngineCache> {
    static CACHE: OnceLock<Mutex<EngineCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(EngineCache::default()))
}

fn voice_model_stamp(path: &Path) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    if let Ok(metadata) = fs::metadata(path) {
        metadata.len().hash(&mut hasher);
        metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|time| time.as_nanos())
            .hash(&mut hasher);
    }
    if path.is_dir()
        && let Ok(entries) = fs::read_dir(path)
    {
        for entry in entries.flatten() {
            entry.file_name().hash(&mut hasher);
            if let Ok(metadata) = entry.metadata() {
                metadata.len().hash(&mut hasher);
                metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|time| time.as_nanos())
                    .hash(&mut hasher);
            }
        }
    }
    hasher.finish()
}

fn touch_engine_cache(cache: &mut EngineCache, path: &Path) {
    cache.order.retain(|entry| entry != path);
    cache.order.push_back(path.to_path_buf());
}

pub fn load_cached(path: &Path) -> Result<Arc<SynthEngine>> {
    let stamp = voice_model_stamp(path);
    {
        let mut cache = engine_cache()
            .lock()
            .map_err(|_| anyhow!("SynthV model cache is unavailable"))?;
        if let Some((cached_stamp, engine)) = cache.entries.get(path)
            && *cached_stamp == stamp
        {
            let engine = Arc::clone(engine);
            touch_engine_cache(&mut cache, path);
            return Ok(engine);
        }
        if cache.entries.remove(path).is_some() {
            cache.order.retain(|entry| entry != path);
        }
    }
    let engine = Arc::new(SynthEngine::load(path).context("load SynthV voice")?);
    let mut cache = engine_cache()
        .lock()
        .map_err(|_| anyhow!("SynthV model cache is unavailable"))?;
    if let Some((cached_stamp, existing)) = cache.entries.get(path)
        && *cached_stamp == stamp
    {
        let existing = Arc::clone(existing);
        touch_engine_cache(&mut cache, path);
        return Ok(existing);
    }
    cache
        .entries
        .insert(path.to_path_buf(), (stamp, engine.clone()));
    touch_engine_cache(&mut cache, path);
    while cache.entries.len() > ENGINE_CACHE_ENTRIES {
        let Some(oldest) = cache.order.pop_front() else {
            break;
        };
        cache.entries.remove(&oldest);
    }
    Ok(engine)
}

pub fn voice_settings(path: &Path) -> Result<VoiceSettings> {
    let engine = load_cached(path)?;
    let config = engine.configuration();
    let model_version = match engine.voice.family {
        VoiceFamily::Sv1 => None,
        VoiceFamily::Sv2Compatible => Some(1),
        VoiceFamily::Sv2 => Some(2),
    };
    Ok(VoiceSettings {
        languages: config
            .supported_languages
            .iter()
            .map(|language| legacy_language_name(language))
            .collect(),
        styles: config.styles.clone(),
        model_version,
        voices: engine
            .voice
            .speakers
            .iter()
            .map(|speaker| speaker.name.clone())
            .collect(),
    })
}

pub fn render_keyboard_preview(
    request: &freeloid_engine_api::KeyboardPreviewRequest,
) -> std::result::Result<freeloid_engine_api::KeyboardReference, String> {
    render_keyboard_preview_inner(request).map_err(|error| format!("{error:#}"))
}

fn render_keyboard_preview_inner(
    request: &freeloid_engine_api::KeyboardPreviewRequest,
) -> Result<freeloid_engine_api::KeyboardReference> {
    let engine = load_cached(&request.voicebank_path)?;
    let config = engine.configuration();
    let language = request
        .language
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(normalize_language)
        .or_else(|| normalize_language(&config.default_language))
        .ok_or_else(|| anyhow!("SynthV voice has no usable language"))?;
    ensure!(
        language_supported(config, language),
        "Current voice bank does not support {}",
        language.label()
    );
    let bpm = 120.0_f64;
    // 0.5 s note start and 0.9 s note length at 120 BPM (480 ticks = quarter).
    let start_tick = 480_i64;
    let duration_ticks = 864_i64;
    let note_start_seconds = 0.5;
    let note_end_seconds = 1.4;
    let input = PhrasePreparationInput {
        notes: vec![PhraseNoteInput {
            source_id: Some(1),
            lyric: if language == Language::English {
                "la".into()
            } else {
                "a".into()
            },
            manual_phones: None,
            start_tick,
            end_tick: start_tick + duration_ticks,
            pitch: request.tone,
            tuning_cents: 0,
            pitch_seed: None,
            expression_x: 0.0,
            expression_y: 0.0,
            vibrato_modulation: 1.0,
            rap_tone: None,
            rap_intonation: None,
            language_override: None,
            phoneset_override: None,
            phoneme_overrides: BTreeMap::new(),
            snap_first: false,
            pitch_curve: Vec::new(),
        }],
        selected_language: Some(canonical_language(language).to_owned()),
        phonemizer: None,
        tempo_bpm: bpm,
        tempo_points: Vec::new(),
        style_weights: BTreeMap::new(),
        acoustic_seed: request.seed,
        pitch_seed: request.pitch_seed,
        part_position_tick: 0,
        part_pitch_offset: 0,
        part_pitch_controls: Vec::new(),
        part_vibrato_envelope: Vec::new(),
        voice_parameters: VoiceParametersInput::default(),
        visible_begin_tick: None,
        visible_end_tick: None,
    };
    let phrase = engine.prepare_phrase(&input)?;
    let rendered = engine.render_prepared(
        &phrase,
        &RenderOptions {
            model_identity: None,
            speaker: request.speaker.clone(),
        },
    )?;
    let sample_rate = rendered.sample_rate;
    let start = (((note_start_seconds - rendered.start_seconds) * f64::from(sample_rate)).round())
        .max(0.0) as usize;
    let end = (((note_end_seconds - rendered.start_seconds) * f64::from(sample_rate)).round())
        .clamp(0.0, rendered.samples.len() as f64) as usize;
    ensure!(
        start < end && end <= rendered.samples.len(),
        "SynthV keyboard preview rendered no vowel audio"
    );
    Ok(freeloid_engine_api::KeyboardReference {
        samples: rendered.samples[start..end].to_vec(),
        sample_rate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use freeloid_engine_api::EngineSettingValue;

    #[test]
    fn language_ids_and_legacy_labels_round_trip() {
        assert_eq!(normalize_language("japanese-romaji-phones"), Some(Language::Japanese));
        assert_eq!(normalize_language("english-arpabet"), Some(Language::English));
        assert_eq!(normalize_language("mandarin-xsampa"), Some(Language::Mandarin));
        assert_eq!(
            legacy_language_name("english"),
            "english-arpabet-phones"
        );
        assert_eq!(language_label("japanese"), "Japanese · Romaji");
        assert_eq!(language_label("english"), "English · ARPAbet");
        assert_eq!(language_label("mandarin"), "Mandarin Chinese · X-SAMPA");
    }

    #[test]
    fn track_settings_describe_and_apply_all_voice_parameters() {
        let mut settings = TrackSettings::default();
        let context = freeloid_engine_api::EngineSettingsContext {
            languages: vec!["japanese-romaji-phones".into(), "english-arpabet-phones".into()],
            styles: vec!["Soft".into()],
            voices: vec!["A".into(), "B".into()],
            model_version: Some(2),
            scan_pending: false,
        };
        let described = describe_track_settings(&settings, &context);
        for id in [
            "synthv.language",
            "synthv.speaker",
            "synthv.seed",
            "synthv.pitch_seed",
            "synthv.model_version",
            "synthv.model_identity",
            "synthv.style:Soft",
            "synthv.loudness",
            "synthv.tension",
            "synthv.breathiness",
            "synthv.gender",
            "synthv.tone_shift",
            "synthv.pitch_shift",
            "synthv.key_shift",
        ] {
            assert!(
                described.iter().any(|setting| setting.id == id),
                "missing {id}"
            );
        }
        assert!(apply_track_setting(
            &mut settings,
            "synthv.language",
            EngineSettingValue::Choice {
                selected: Some("english-arpabet-phones".into()),
                options: Vec::new(),
            }
        ));
        assert!(apply_track_setting(
            &mut settings,
            "synthv.speaker",
            EngineSettingValue::Choice {
                selected: Some("B".into()),
                options: Vec::new(),
            }
        ));
        assert!(apply_track_setting(
            &mut settings,
            "synthv.style:Soft",
            EngineSettingValue::Slider {
                value: 0.75,
                minimum: 0.0,
                maximum: 1.5,
            }
        ));
        for (id, value, field) in [
            ("synthv.loudness", 3.0_f32, &mut settings.loudness as *mut f32),
            ("synthv.tension", 0.25, &mut settings.tension),
            ("synthv.breathiness", -0.5, &mut settings.breathiness),
            ("synthv.gender", 0.5, &mut settings.gender),
            ("synthv.tone_shift", 120.0, &mut settings.tone_shift),
            ("synthv.pitch_shift", 25.0, &mut settings.pitch_shift),
            ("synthv.key_shift", 2.0, &mut settings.key_shift),
        ] {
            assert!(apply_track_setting(
                &mut settings,
                id,
                EngineSettingValue::Slider {
                    value,
                    minimum: -400.0,
                    maximum: 400.0,
                }
            ));
            // SAFETY: the pointer refers to the distinct field updated above.
            assert_eq!(unsafe { *field }, value);
        }
        assert!(apply_track_setting(
            &mut settings,
            "synthv.model_identity",
            EngineSettingValue::Text(Some("0x1234".into()))
        ));
        assert_eq!(settings.model_identity.as_deref(), Some("0x1234"));
        assert_eq!(settings.speaker.as_deref(), Some("B"));
        assert_eq!(settings.style_weights["Soft"], 0.75);
    }

    #[test]
    fn package_config_prefers_product_name_and_skips_uuid() {
        let value = serde_json::json!({
            "name": "550e8400-e29b-41d4-a716-446655440000",
            "productName": "Real Voice",
            "voiceName": "Generic Voice"
        });
        assert_eq!(
            voice_name_from_package_config(&value).as_deref(),
            Some("Real Voice")
        );
    }

    #[test]
    fn bundled_dictionaries_resolve_japanese_english_and_mandarin() {
        let lexicon = LyricFrontend::new(
            synthesis::assets::dictionaries(),
            "japanese",
            &[
                "japanese".into(),
                "english".into(),
                "mandarin".into(),
            ],
        )
        .unwrap();
        assert_eq!(
            lexicon.resolve_text("japanese", "か").unwrap(),
            vec![vec!["k".to_owned(), "a".to_owned()]]
        );
        let english: Vec<String> = lexicon
            .resolve_text("english", "world")
            .unwrap()
            .into_iter()
            .flatten()
            .collect();
        assert!(english.contains(&"w".to_owned()));
        assert!(english.contains(&"er".to_owned()));
        assert!(english.contains(&"d".to_owned()));
        let mandarin: Vec<String> = lexicon
            .resolve_text("mandarin", "la")
            .unwrap()
            .into_iter()
            .flatten()
            .collect();
        assert!(!mandarin.is_empty());
    }

    #[test]
    fn tempo_mapping_uses_quarter_tick_conversion_and_changes() {
        let input = PhrasePreparationInput {
            tempo_bpm: 120.0,
            tempo_points: vec![TempoPointInput {
                tick: 1920,
                bpm: 60.0,
            }],
            ..Default::default()
        };
        let tempo = build_tempo_mapping(&input).unwrap();
        assert!((tempo.seconds_at(GlobalBlick(tick_to_blick(480))) - 0.5).abs() < 1e-9);
        assert!((tempo.seconds_at(GlobalBlick(tick_to_blick(1920))) - 2.0).abs() < 1e-9);
        assert!((tempo.seconds_at(GlobalBlick(tick_to_blick(2880))) - 4.0).abs() < 1e-9);
    }

    #[test]
    fn note_pitch_curve_covers_full_note_including_snap_first_and_tuning() {
        let tempo = build_tempo_mapping(&PhrasePreparationInput::default()).unwrap();
        let offset = GlobalBlick(0);
        let note = PhraseNoteInput {
            start_tick: 0,
            end_tick: 480,
            pitch: 60,
            tuning_cents: 25,
            snap_first: true,
            pitch_curve: vec![
                PitchCurvePoint { x: -40.0, y: -20.0 },
                PitchCurvePoint { x: 40.0, y: 0.0 },
            ],
            ..Default::default()
        };
        let curve = pitch_curve_for_note(&note, &tempo, offset)
            .unwrap()
            .expect("note curve");
        match curve {
            PitchControl::Curve(curve) => {
                let points: Vec<_> = curve.absolute_points().collect();
                assert_eq!(points.len(), 3);
                assert!((points[0].1 - 58.25).abs() < 1e-9);
                assert!((points[1].1 - 60.25).abs() < 1e-9);
                assert_eq!(points[2].0, tick_to_blick(note.end_tick));
                assert!((points[2].1 - 60.25).abs() < 1e-9);
            }
            _ => panic!("expected curve"),
        }
        let custom = PhraseNoteInput {
            pitch_curve: vec![
                PitchCurvePoint { x: 0.0, y: 2.0 },
                PitchCurvePoint { x: 250.0, y: -2.0 },
            ],
            ..note
        };
        let curve = pitch_curve_for_note(&custom, &tempo, offset)
            .unwrap()
            .expect("custom curve");
        match curve {
            PitchControl::Curve(curve) => {
                let points: Vec<_> = curve.absolute_points().collect();
                assert_eq!(points.len(), 3);
                assert!((points[0].1 - 60.45).abs() < 1e-9);
                assert_eq!(points[2].0, tick_to_blick(custom.end_tick));
                assert!((points[2].1 - 60.05).abs() < 1e-9);
            }
            _ => panic!("expected curve"),
        }
    }

    #[test]
    fn english_symbol_maps_arpabet_to_voice_table_case_insensitively() {
        let symbols = engines_like_english_symbols();
        let table = CorePhoneSet {
            name: "english".into(),
            symbols,
            classes_by_symbol: Vec::new(),
            mapped_symbols: Vec::new(),
            classes: Vec::new(),
        };
        for (phone, expected) in [
            ("T", "t"),
            ("TH", "th"),
            ("N", "n"),
            ("NG", "ng"),
            ("D", "d"),
            ("DH", "dh"),
            ("S", "s"),
            ("SH", "sh"),
            ("Z", "z"),
            ("ZH", "zh"),
            ("Y", "y"),
            ("AH", "ah"),
            ("AX", "ax"),
        ] {
            assert_eq!(english_symbol(&table, phone).as_deref(), Some(expected), "{phone}");
        }
    }

    fn engines_like_english_symbols() -> Vec<String> {
        [
            "aa", "ae", "ah", "ao", "aw", "ax", "ay", "b", "ch", "d", "dh", "dr", "dx",
            "eh", "er", "ey", "f", "g", "hh", "ih", "iy", "jh", "k", "l", "m", "n", "ng",
            "ow", "oy", "p", "q", "r", "s", "sh", "t", "th", "tr", "uh", "uw", "v", "w",
            "y", "z", "zh",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    }

    #[test]
    fn phrase_helpers_split_and_reserve_seeds() {
        let timing = vec![
            PhraseTiming {
                start_seconds: 0.0,
                end_seconds: 0.5,
            },
            PhraseTiming {
                start_seconds: 0.6,
                end_seconds: 1.0,
            },
            PhraseTiming {
                start_seconds: 1.3,
                end_seconds: 1.5,
            },
        ];
        assert_eq!(phrase_ranges(&timing), vec![0..2, 2..3]);
        let origin = phrase_audio_origin(1000.0, 48_000, 48_000);
        assert_eq!(origin.output_start_frame, 43_200);
        assert_eq!(origin.source_offset_frames, 0);
        let origin = phrase_audio_origin(50.0, 48_000, 48_000);
        assert_eq!(origin.output_start_frame, 0);
        assert_eq!(origin.source_offset_frames, 2400);
        let mut cursor = PhraseSeedCursor::default();
        assert_eq!(cursor.next_seed(), 0);
        assert_eq!(cursor.next_seed(), 1);
        cursor.reserve(3);
        assert_eq!(cursor.next_seed(), 5);
        assert_eq!(phrase_pitch_seed(7, 2), 5);
    }

    #[test]
    #[ignore = "requires SYNTHV_TEST_VOICE pointing to a voice model path"]
    fn adapter_render_matches_rynthv_project_render_bit_for_bit() {
        let voice = std::env::var("SYNTHV_TEST_VOICE").expect("SYNTHV_TEST_VOICE");
        let engine = load_cached(Path::new(&voice)).unwrap();
        let language = if engine
            .configuration()
            .supported_languages
            .iter()
            .any(|value| normalize_language(value) == Some(Language::Japanese))
        {
            "japanese"
        } else {
            engine.configuration().default_language.as_str()
        };
        let lyric = if language.contains("japan") { "か" } else { "la" };
        let mut input = PhrasePreparationInput {
            notes: vec![PhraseNoteInput {
                source_id: Some(7),
                lyric: lyric.into(),
                manual_phones: None,
                start_tick: 0,
                end_tick: 480,
                pitch: 60,
                tuning_cents: 0,
                pitch_seed: None,
                expression_x: 0.0,
                expression_y: 0.0,
                vibrato_modulation: 1.0,
                rap_tone: None,
                rap_intonation: None,
                language_override: None,
                phoneset_override: None,
                phoneme_overrides: BTreeMap::new(),
            snap_first: false,
                pitch_curve: vec![
                    PitchCurvePoint { x: -40.0, y: 0.0 },
                    PitchCurvePoint { x: 40.0, y: 0.0 },
                ],
            }],
            selected_language: Some(language.to_owned()),
            phonemizer: Some("synthv-phones".into()),
            tempo_bpm: 120.0,
            ..Default::default()
        };
        let prepared = engine.prepare_phrase(&input).unwrap();
        let actual = engine
            .render_prepared(&prepared, &RenderOptions::default())
            .unwrap();

        // Build the same score as a native RynthV project.
        let mut project = crate::model::Project::default();
        project.time.tempo = vec![crate::model::Tempo {
            position: 0,
            bpm: 120.0,
            extra: Extra::new(),
        }];
        let mut note = crate::model::Note::new(0, 705_600_000, 60);
        note.id = 7;
        note.lyrics = lyric.into();
        let group_uuid = project.tracks[0].main_group.uuid.clone();
        project.tracks[0].main_group.notes = vec![note];
        let tempo = build_tempo_mapping(&input).unwrap();
        if let Some(curve) =
            pitch_curve_for_note(&input.notes[0], &tempo, GlobalBlick(0)).unwrap()
        {
            project.tracks[0].main_group.pitch_controls.push(curve);
        }
        let visible_end = tempo.position_at(0.6);
        project.tracks[0].main_ref.group_id = group_uuid;
        project.tracks[0].main_ref.blick_absolute_begin = 0;
        project.tracks[0].main_ref.blick_absolute_end = visible_end.0;
        project.tracks[0].main_ref.database["language"] = serde_json::json!(language);
        let mut planner = synthesis::plan::Planner::default();
        let plan = planner.update(&project, 0, |_| Some("test".into()));
        let owner = plan.requests.values().next().expect("one owner");
        let duration_tree = engine.voice.model("duration").unwrap();
        let expected_phrase =
            prepare_owner(&owner.input, &engine.lexicon, duration_tree, engine.voice.family)
                .unwrap();
        let identity = engine.resolve_identity(&RenderOptions::default()).unwrap();
        let expected_result = synth_engine::synthesize(
            engine.voice.as_ref(),
            identity,
            &expected_phrase,
            |_| Ok::<(), VoiceError>(()),
        )
        .unwrap();
        assert_eq!(actual.start_seconds, expected_result.audio.start_seconds());
        assert_eq!(actual.sample_rate, expected_result.audio.sample_rate());
        assert_eq!(actual.samples.as_ref(), expected_result.audio.samples());
        input.notes[0].pitch_seed = Some(0);
    }

    #[test]
    #[ignore = "requires SYNTHV_TEST_VOICE pointing to a voice model path"]
    fn adapter_rich_render_matches_rynthv_project_render_bit_for_bit() {
        let voice = std::env::var("SYNTHV_TEST_VOICE").expect("SYNTHV_TEST_VOICE");
        let engine = load_cached(Path::new(&voice)).unwrap();
        let language = if engine
            .configuration()
            .supported_languages
            .iter()
            .any(|value| normalize_language(value) == Some(Language::Japanese))
        {
            "japanese"
        } else {
            engine.configuration().default_language.as_str()
        };
        let lyric1 = if language.contains("japan") { "か" } else { "la" };
        let lyric2 = if language.contains("japan") { "さ" } else { "la" };
        let style = engine.configuration().styles.first().cloned();
        let mut input = PhrasePreparationInput {
            notes: vec![
                PhraseNoteInput {
                    source_id: Some(1),
                    lyric: lyric1.into(),
                    manual_phones: None,
                    start_tick: 0,
                    end_tick: 480,
                    pitch: 60,
                    tuning_cents: 25,
                    pitch_seed: Some(456),
                    expression_x: 0.0,
                    expression_y: 0.0,
                    vibrato_modulation: 1.2,
                    rap_tone: None,
                    rap_intonation: None,
                    language_override: None,
                    phoneset_override: None,
                    phoneme_overrides: BTreeMap::new(),
            snap_first: false,
                    pitch_curve: vec![
                        PitchCurvePoint { x: -40.0, y: 0.0 },
                        PitchCurvePoint { x: 40.0, y: 0.0 },
                    ],
                },
                PhraseNoteInput {
                    source_id: Some(2),
                    lyric: lyric2.into(),
                    manual_phones: None,
                    start_tick: 600,
                    end_tick: 1080,
                    pitch: 64,
                    tuning_cents: 0,
                    pitch_seed: None,
                    expression_x: 0.0,
                    expression_y: 0.0,
                    vibrato_modulation: 0.8,
                    rap_tone: None,
                    rap_intonation: None,
                    language_override: None,
                    phoneset_override: None,
                    phoneme_overrides: BTreeMap::new(),
            snap_first: false,
                    pitch_curve: vec![
                        PitchCurvePoint { x: -40.0, y: 0.0 },
                        PitchCurvePoint { x: 40.0, y: 0.0 },
                    ],
                },
            ],
            selected_language: Some(language.to_owned()),
            phonemizer: Some("synthv-phones".into()),
            tempo_bpm: 120.0,
            tempo_points: vec![TempoPointInput {
                tick: 960,
                bpm: 100.0,
            }],
            style_weights: style
                .iter()
                .map(|name| (name.clone(), 0.5_f32))
                .collect(),
            acoustic_seed: 123,
            pitch_seed: 456,
            part_position_tick: 120,
            part_pitch_offset: 2,
            part_pitch_controls: vec![PitchControlInput::Curve {
                position_tick: 0,
                pitch: 60.0,
                points: vec![(0, 0.0), (480, 0.0)],
            }],
            part_vibrato_envelope: vec![(0, 1.0), (480, 1.5)],
            voice_parameters: VoiceParametersInput {
                loudness: 3.0,
                tension: 0.2,
                breathiness: -0.1,
                gender: 0.15,
                tone_shift: 40.0,
                pitch_shift: 10.0,
                key_shift: 1.0,
            },
            visible_begin_tick: None,
            visible_end_tick: None,
        };
        let prepared = engine.prepare_phrase(&input).unwrap();
        let actual = engine
            .render_prepared(&prepared, &RenderOptions::default())
            .unwrap();

        let tempo = build_tempo_mapping(&input).unwrap();
        let content_offset = tick_to_blick(input.part_position_tick);
        let mut project = crate::model::Project::default();
        project.time.tempo = tempo
            .points
            .iter()
            .map(|point| crate::model::Tempo {
                position: point.position.0,
                bpm: point.bpm,
                extra: Extra::new(),
            })
            .collect();
        let mut notes = Vec::new();
        for note in &input.notes {
            let mut rnote = crate::model::Note::new(
                tick_to_blick(note.start_tick),
                tick_to_blick(note.end_tick) - tick_to_blick(note.start_tick),
                note.pitch,
            );
            rnote.id = note.source_id.unwrap_or(1);
            rnote.lyrics = note.lyric.clone();
            rnote
                .attributes
                .insert("dF0VbrMod".into(), note.vibrato_modulation.into());
            let takes = build_takes(note, input.pitch_seed, input.acoustic_seed).unwrap();
            rnote.extra.insert("takes".into(), takes);
            notes.push(rnote);
        }
        let mut group = crate::model::Group::new("main");
        group.notes = notes;
        group.parameters = crate::model::Parameter::ALL
            .into_iter()
            .map(|parameter| (parameter.key().into(), Automation::default()))
            .collect();
        if let Some(envelope) = build_vibrato_envelope(&input) {
            group.parameters.insert("vibratoEnv".into(), envelope);
        }
        for note in &input.notes {
            if let Some(curve) =
                pitch_curve_for_note(note, &tempo, GlobalBlick(content_offset)).unwrap()
            {
                group.pitch_controls.push(curve);
            }
        }
        group.pitch_controls.push(PitchControl::Curve(PitchCurve {
            pos: 0,
            pitch: 60.0,
            id: "999".into(),
            points: vec![(0, 0.0), (tick_to_blick(480), 0.0)],
            extra: Extra::new(),
        }));
        let visible_end = tempo.position_at(
            tempo.seconds_at(GlobalBlick(
                tick_to_blick(input.notes[1].end_tick) + content_offset,
            )) + PHRASE_EDGE_SILENCE_SECONDS,
        );
        let group_uuid = group.uuid.clone();
        project.tracks[0].main_group = group;
        project.tracks[0].main_ref.group_id = group_uuid;
        project.tracks[0].main_ref.blick_offset = content_offset;
        project.tracks[0].main_ref.pitch_offset = input.part_pitch_offset;
        let visible_begin = tempo.position_at(
            tempo.seconds_at(GlobalBlick(
                tick_to_blick(input.notes[0].start_tick) + content_offset,
            )) - PHRASE_EDGE_SILENCE_SECONDS,
        );
        project.tracks[0].main_ref.blick_absolute_begin = visible_begin.0;
        project.tracks[0].main_ref.blick_absolute_end = visible_end.0;
        project.tracks[0].main_ref.database["language"] = serde_json::json!(language);
        let mut voice_json = serde_json::Map::new();
        for (key, value) in [
            ("paramLoudness", f64::from(input.voice_parameters.loudness)),
            ("paramTension", f64::from(input.voice_parameters.tension)),
            (
                "paramBreathiness",
                f64::from(input.voice_parameters.breathiness),
            ),
            ("paramGender", f64::from(input.voice_parameters.gender)),
            ("paramToneShift", f64::from(input.voice_parameters.tone_shift)),
            (
                "transposeCents",
                f64::from(input.voice_parameters.pitch_shift),
            ),
            (
                "transposeSemitones",
                f64::from(input.voice_parameters.key_shift),
            ),
        ] {
            voice_json.insert(key.into(), value.into());
        }
        voice_json.insert("vocalModeInherited".into(), true.into());
        voice_json.insert("vocalModePreset".into(), "".into());
        let mut modes = serde_json::Map::new();
        if let Some(style) = &style {
            let components = if engine.voice.family == VoiceFamily::Sv2 {
                serde_json::json!({
                    "pitch": 50.0,
                    "timbre": 50.0,
                    "pronunciation": 50.0,
                })
            } else {
                serde_json::json!({"timbre": 50.0})
            };
            modes.insert(style.clone(), components);
        }
        voice_json.insert(
            "vocalModeParams".into(),
            serde_json::Value::Object(modes),
        );
        project.tracks[0].main_ref.extra.insert(
            "voice".into(),
            serde_json::Value::Object(voice_json),
        );
        let mut planner = synthesis::plan::Planner::default();
        let plan = planner.update(&project, 0, |_| Some("test".into()));
        let owner = plan.requests.values().next().expect("one owner");
        let duration_tree = engine.voice.model("duration").unwrap();
        let expected_phrase =
            prepare_owner(&owner.input, &engine.lexicon, duration_tree, engine.voice.family)
                .unwrap();
        let identity = engine.resolve_identity(&RenderOptions::default()).unwrap();
        let expected_result = synth_engine::synthesize(
            engine.voice.as_ref(),
            identity,
            &expected_phrase,
            |_| Ok::<(), VoiceError>(()),
        )
        .unwrap();
        assert_eq!(actual.start_seconds, expected_result.audio.start_seconds());
        assert_eq!(actual.samples.as_ref(), expected_result.audio.samples());
        input.notes[0].tuning_cents = 0;
    }

    #[test]
    #[ignore = "requires SYNTHV_TEST_VOICEBANKS_DIR pointing to a voices directory"]
    fn scans_installed_voicebanks() {
        let root = std::env::var("SYNTHV_TEST_VOICEBANKS_DIR").expect("dir");
        let banks = scan_voice_banks(Path::new(&root));
        assert!(!banks.is_empty());
        let mut dummy = |_progress: freeloid_engine_api::VoiceProviderProgress| {};
        let scan = scan_voice_choices(Path::new(&root), &mut dummy).unwrap();
        assert_eq!(scan.voices.len(), banks.len());
        for bank in &banks {
            assert!(!bank.name.is_empty());
            assert!(bank.voice_path.exists());
        }
    }

    #[test]
    #[ignore = "requires SYNTHV_TEST_SVPK pointing to an SVPK archive"]
    fn installs_and_removes_svpk_voice() {
        let archive = std::env::var("SYNTHV_TEST_SVPK").expect("svpk");
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/work")
            .join(format!("svpk-test-{nonce}"));
        let banks_dir = root.join("banks");
        let result = (|| {
            let (bank, installed) =
                install_voice_archive_with_status(Path::new(&archive), &banks_dir, |_| Ok(()))?;
            assert!(!installed);
            assert!(bank.voice_path.exists());
            let (again, already) =
                install_voice_archive_with_status(Path::new(&archive), &banks_dir, |_| Ok(()))?;
            assert!(already);
            assert_eq!(again.name, bank.name);
            let _loaded = load_cached(&bank.voice_path)?;
            Ok::<(), anyhow::Error>(())
        })();
        let _ = std::fs::remove_dir_all(&root);
        result.unwrap();
    }

    #[test]
    #[ignore = "requires SYNTHV_TEST_VOICE pointing to a voice model path"]
    fn streaming_matches_final_pcm_with_negative_context_offset() {
        let voice = std::env::var("SYNTHV_TEST_VOICE").expect("SYNTHV_TEST_VOICE");
        let engine = load_cached(Path::new(&voice)).unwrap();
        let language = if engine
            .configuration()
            .supported_languages
            .iter()
            .any(|value| normalize_language(value) == Some(Language::Japanese))
        {
            "japanese"
        } else {
            engine.configuration().default_language.as_str()
        };
        let lyric = if language.contains("japan") { "か" } else { "la" };
        let input = PhrasePreparationInput {
            notes: vec![
                PhraseNoteInput {
                    source_id: Some(1),
                    lyric: lyric.into(),
                    start_tick: 240,
                    end_tick: 720,
                    pitch: 60,
                    vibrato_modulation: 1.0,
                    ..Default::default()
                },
                PhraseNoteInput {
                    source_id: Some(2),
                    lyric: lyric.into(),
                    start_tick: 900,
                    end_tick: 1300,
                    pitch: 64,
                    vibrato_modulation: 1.0,
                    ..Default::default()
                },
            ],
            selected_language: Some(language.to_owned()),
            tempo_bpm: 120.0,
            ..Default::default()
        };
        let prepared = engine.prepare_phrase(&input).unwrap();
        let options = RenderOptions::default();
        let mut info = None;
        let mut buffer = Vec::new();
        let rendered = engine
            .render_live_phrase_streaming(&prepared, &options, |event| match event {
                StreamEvent::Start(output) => {
                    buffer.resize(output.samples, 0.0);
                    info = Some(output);
                }
                StreamEvent::Chunk(chunk) => {
                    let skip = chunk.offset.saturating_neg() as usize;
                    if skip >= chunk.samples.len() {
                        return;
                    }
                    let start = chunk.offset.max(0) as usize;
                    if start >= buffer.len() {
                        return;
                    }
                    let available =
                        (chunk.samples.len() - skip).min(buffer.len() - start);
                    buffer[start..start + available]
                        .copy_from_slice(&chunk.samples[skip..skip + available]);
                }
            })
            .unwrap();
        let info = info.expect("stream start");
        assert_eq!(info.samples, rendered.samples.len());
        assert_eq!(info.start_seconds, rendered.start_seconds);
        assert_eq!(buffer.as_slice(), rendered.samples.as_ref());
    }
}
