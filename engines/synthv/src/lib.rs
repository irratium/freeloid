//! Embedded SynthV runtime. Training, command line tools and training UI are
//! intentionally excluded; synthesis runs in process through [`SynthEngine`].

pub mod acoustic;
mod excitation;
mod fft;
pub mod model;
pub mod network;
pub mod normalizer;
pub mod phonemizer;
pub mod phones;
pub mod pitch;
mod random;
mod residual;
pub mod tensor;
pub mod timing;
pub mod vocoder;
pub mod voice;

use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::Hash;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};
use timing::Syllable;
use voice::Voice;

/// Loads a model once and keeps it resident for subsequent phrase renders.
pub struct SynthEngine {
    voice: Voice,
    phrase_cache: Mutex<PhraseCache>,
}

#[derive(Clone, Debug, Default)]
pub struct VoiceSettings {
    pub languages: Vec<String>,
    pub styles: Vec<String>,
    pub model_version: Option<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrackSettings {
    pub language: Option<String>,
    pub style_weights: BTreeMap<String, f32>,
    pub acoustic_seed: u32,
    pub pitch_seed: u32,
    pub model_identity: Option<String>,
}

pub fn describe_track_settings(
    settings: &TrackSettings,
    context: &freeloid_engine_api::EngineSettingsContext,
) -> Vec<freeloid_engine_api::EngineSetting> {
    use freeloid_engine_api::{EngineSetting, EngineSettingValue};

    let language_options = std::iter::once((None, "Auto".to_owned()))
        .chain(
            context
                .languages
                .iter()
                .map(|language| (Some(language.clone()), language_label(language).to_owned())),
        )
        .collect();
    let mut output = vec![EngineSetting {
        id: "synthv.language".into(),
        label: "Language".into(),
        value: EngineSettingValue::Choice {
            selected: settings.language.clone(),
            options: language_options,
        },
        help: context
            .scan_pending
            .then(|| "Reading supported languages from this voice…".into()),
        placeholder: None,
    }];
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
            value: EngineSettingValue::Text(settings.model_identity.clone()),
            help: settings
                .model_identity
                .is_none()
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
            if settings.model_identity == value {
                return false;
            }
            settings.model_identity = value;
        }
        (id, EngineSettingValue::Slider { value, .. })
            if let Some(style) = id.strip_prefix("synthv.style:") =>
        {
            let value = value.clamp(0.0, STYLE_WEIGHT_MAX);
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

impl VoiceBank {
    pub fn from_voice_path(voice_path: PathBuf) -> Option<Self> {
        if !voice_path.is_file() {
            return None;
        }
        let root = voice_path.parent()?.to_path_buf();
        let name = ["package-config", "package-config.json"]
            .into_iter()
            .find_map(|file| {
                let bytes = fs::read(root.join(file)).ok()?;
                let config = serde_json::from_slice::<serde_json::Value>(&bytes).ok()?;
                voice_name_from_package_config(&config)
            })
            .unwrap_or_else(|| "SynthV voice".into());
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
        if depth >= 3 {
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
) -> Result<freeloid_engine_api::VoiceProviderScan, String> {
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
        let bank =
            VoiceBank::from_voice_path(staged_voice).context("read SynthV voice metadata")?;
        for entry in fs::read_dir(banks_directory).context("scan installed SynthV voices")? {
            let entry = entry.context("read installed SynthV voice entry")?;
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            if let Some(existing) = VoiceBank::from_voice_path(entry.path().join("voice.nofs"))
                && existing.name.to_lowercase() == bank.name.to_lowercase()
            {
                prepare(&existing).map_err(anyhow::Error::msg)?;
                return Ok((existing, true));
            }
        }
        prepare(&bank).map_err(anyhow::Error::msg)?;
        SynthEngine::load(&bank.voice_path).context("validate SynthV render package")?;
        let folder: String = bank
            .name
            .chars()
            .filter(|ch| {
                !ch.is_control()
                    && !matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            })
            .collect();
        let folder = folder.trim().trim_matches('.').trim();
        let name = format!(
            "synthv-{}",
            if folder.is_empty() { "Voice" } else { folder }
        );
        let mut destination = banks_directory.join(&name);
        let mut suffix = 2;
        while destination.exists() {
            destination = banks_directory.join(format!("{name} ({suffix})"));
            suffix += 1;
        }
        fs::rename(&staging, &destination).context("install SynthV voice")?;
        let installed = VoiceBank::from_voice_path(destination.join("voice.nofs"))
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
) -> Result<freeloid_engine_api::VoiceProviderInstall, String> {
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

pub struct PhraseRender {
    pub samples: Arc<[f32]>,
    pub generated: bool,
}

pub struct LivePhraseRender {
    pub samples: Arc<[f32]>,
    pub sample_rate: u32,
    pub generated: bool,
}

const PHRASE_CACHE_BYTES: usize = 128 * 1024 * 1024;
const PHRASE_CACHE_ENTRIES: usize = 128;
const ENGINE_CACHE_ENTRIES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct PhraseCacheKey {
    first: u64,
    second: u64,
}

struct PairHasher {
    first: std::collections::hash_map::DefaultHasher,
    second: std::collections::hash_map::DefaultHasher,
}

impl PairHasher {
    fn new(domain: &str) -> Self {
        use std::hash::Hash;
        let mut first = std::collections::hash_map::DefaultHasher::new();
        let mut second = std::collections::hash_map::DefaultHasher::new();
        domain.hash(&mut first);
        0x517c_c1b7_2722_0a95_u64.hash(&mut first);
        domain.hash(&mut second);
        0x9e37_79b9_7f4a_7c15_u64.hash(&mut second);
        Self { first, second }
    }

    fn put<T: std::hash::Hash + ?Sized>(&mut self, value: &T) {
        value.hash(&mut self.first);
        value.hash(&mut self.second);
    }

    fn finish(self) -> PhraseCacheKey {
        use std::hash::Hasher;
        PhraseCacheKey {
            first: self.first.finish(),
            second: self.second.finish(),
        }
    }
}

struct PhraseCache {
    entries: HashMap<PhraseCacheKey, Arc<[f32]>>,
    order: VecDeque<PhraseCacheKey>,
    bytes: usize,
    max_bytes: usize,
    max_entries: usize,
}

impl Default for PhraseCache {
    fn default() -> Self {
        Self::with_limits(PHRASE_CACHE_BYTES, PHRASE_CACHE_ENTRIES)
    }
}

impl PhraseCache {
    fn with_limits(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            max_bytes,
            max_entries,
        }
    }

    fn get(&mut self, key: &PhraseCacheKey) -> Option<Arc<[f32]>> {
        let value = self.entries.get(key).cloned()?;
        if let Some(index) = self.order.iter().position(|entry| entry == key) {
            self.order.remove(index);
        }
        self.order.push_back(*key);
        Some(value)
    }

    fn insert(&mut self, key: PhraseCacheKey, samples: Arc<[f32]>) {
        let bytes = samples.len().saturating_mul(std::mem::size_of::<f32>());
        if bytes > self.max_bytes || self.max_entries == 0 {
            return;
        }
        if let Some(previous) = self.entries.remove(&key) {
            self.bytes = self
                .bytes
                .saturating_sub(previous.len().saturating_mul(std::mem::size_of::<f32>()));
            self.order.retain(|entry| *entry != key);
        }
        self.bytes = self.bytes.saturating_add(bytes);
        self.entries.insert(key, samples);
        self.order.push_back(key);
        while self.bytes > self.max_bytes || self.entries.len() > self.max_entries {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(previous) = self.entries.remove(&oldest) {
                self.bytes = self
                    .bytes
                    .saturating_sub(previous.len().saturating_mul(std::mem::size_of::<f32>()));
            }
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
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    match std::fs::metadata(path) {
        Ok(metadata) => {
            metadata.len().hash(&mut hasher);
            metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|time| time.as_nanos())
                .hash(&mut hasher);
        }
        Err(_) => 0_u64.hash(&mut hasher),
    }
    hasher.finish()
}

fn touch_engine_cache(cache: &mut EngineCache, path: &Path) {
    cache.order.retain(|entry| entry != path);
    cache.order.push_back(path.to_path_buf());
}

/// Load and cache a voice model for editor integrations.
pub fn load_cached(path: &Path) -> Result<Arc<SynthEngine>> {
    let stamp = voice_model_stamp(path);
    {
        let mut cache = engine_cache()
            .lock()
            .map_err(|_| anyhow::anyhow!("SynthV model cache is unavailable"))?;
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
        .map_err(|_| anyhow::anyhow!("SynthV model cache is unavailable"))?;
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
    Ok(VoiceSettings {
        languages: engine
            .phoneme_sets()
            .iter()
            .map(|set| set.name.clone())
            .collect(),
        styles: Vec::new(),
        model_version: None,
    })
}

/// Render the standard single-vowel keyboard reference through the SynthV path.
pub fn render_keyboard_preview(
    request: &freeloid_engine_api::KeyboardPreviewRequest,
) -> std::result::Result<freeloid_engine_api::KeyboardReference, String> {
    render_keyboard_preview_inner(request).map_err(|error| format!("{error:#}"))
}

fn render_keyboard_preview_inner(
    request: &freeloid_engine_api::KeyboardPreviewRequest,
) -> Result<freeloid_engine_api::KeyboardReference> {
    let engine = load_cached(&request.voicebank_path)?;
    let set = engine
        .phoneme_sets()
        .iter()
        .find(|set| {
            request
                .language
                .as_deref()
                .is_some_and(|language| set.name == language)
        })
        .or_else(|| engine.phoneme_sets().first())
        .ok_or_else(|| anyhow::anyhow!("SynthV voice has no phoneme set"))?;
    let language = request.language.as_deref().unwrap_or(&set.name);
    let phones = phonemizer::resolve_phones("a", language, set)?;
    let samples = engine.render_phrase(
        &[PhraseNote {
            phones,
            seconds: 0.9,
            silence_before_seconds: 0.,
            start_offset_seconds: 0.,
            end_offset_seconds: 0.,
            natural_pitch_onset_frame: None,
            natural_pitch_end_frame: 0,
            pitch: request.tone,
            language: language.to_owned(),
            sustain: false,
        }],
        false,
        request.seed,
        request.pitch_seed,
    )?;
    let sample_rate = engine.sample_rate();
    let start = (PHRASE_EDGE_SILENCE_SECONDS * sample_rate as f64).round() as usize;
    let end = samples.len().saturating_sub(start);
    ensure!(
        start < end,
        "SynthV keyboard preview rendered no vowel audio"
    );
    Ok(freeloid_engine_api::KeyboardReference {
        samples: samples[start..end].to_vec(),
        sample_rate,
    })
}

#[derive(Clone, Debug)]
pub struct PhraseNote {
    pub phones: Vec<String>,
    pub seconds: f64,
    pub silence_before_seconds: f64,
    pub start_offset_seconds: f64,
    pub end_offset_seconds: f64,
    pub natural_pitch_onset_frame: Option<usize>,
    pub natural_pitch_end_frame: usize,
    pub pitch: i32,
    pub language: String,
    pub sustain: bool,
}

/// Neutral score-note payload used to prepare a SynthV phrase.
#[derive(Clone, Debug)]
pub struct PhraseNoteInput {
    pub lyric: String,
    pub manual_phones: Option<String>,
    pub start_seconds: f64,
    pub end_seconds: f64,
    pub silence_before_seconds: f64,
    pub pitch: i32,
    pub language_override: Option<String>,
    pub phoneset_override: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct PhrasePreparationInput {
    pub notes: Vec<PhraseNoteInput>,
    pub preceding_notes: Vec<PhraseNoteInput>,
    pub language_clues: Vec<LanguageClue>,
    pub selected_language: Option<String>,
    pub phonemizer: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PreparedPhrase {
    pub language: String,
    pub notes: Vec<PhraseNote>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct SynthVNoteControls {
    pub pitch_curve: Vec<(f32, f32)>,
    pub vibrato: [f32; 8],
}

#[derive(Clone, Debug)]
pub struct LanguageClue {
    pub lyric: String,
    pub phoneme: Option<String>,
    pub language_override: Option<String>,
    pub phoneset_override: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhraseTiming {
    pub start_seconds: f64,
    pub end_seconds: f64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PhraseAudioOrigin {
    pub output_start_frame: u64,
    pub source_offset_frames: usize,
}

pub const PHRASE_EDGE_SILENCE_SECONDS: f64 = 0.1;
pub const DEFAULT_PHRASE_SEED: u32 = 5489;
pub const DEFAULT_NOTE_VIBRATO_MODULATION: f32 = 1.0;
pub const STYLE_WEIGHT_MAX: f32 = 1.5;
pub const STYLE_WEIGHT_EPSILON: f32 = 0.0001;

pub fn style_weight_is_active(weight: f32) -> bool {
    weight > STYLE_WEIGHT_EPSILON
}

pub fn default_track_seed() -> u32 {
    DEFAULT_PHRASE_SEED
}

pub fn voice_name_matches(voice_name: &str, root_path: &std::path::Path, identity: &str) -> bool {
    voice_name.eq_ignore_ascii_case(identity)
        || root_path
            .file_name()
            .is_some_and(|file| file.to_string_lossy().eq_ignore_ascii_case(identity))
}

pub fn voice_path_matches(
    root_path: &std::path::Path,
    voice_path: &std::path::Path,
    identity: &str,
) -> bool {
    root_path.to_string_lossy() == identity || voice_path.to_string_lossy() == identity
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

pub fn language_label(language: &str) -> &'static str {
    match language {
        "japanese-romaji-phones" => "Japanese · Romaji",
        "mandarin-xsampa-phones" => "Mandarin Chinese · X-SAMPA",
        "english-arpabet-phones" => "English · ARPAbet",
        "cantonese-xsampa-phones" => "Cantonese · X-SAMPA",
        "spanish-xsampa-phones" => "Spanish · X-SAMPA",
        _ => "Voice language",
    }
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

pub fn phrase_barrier_end_frame(end_frame: u64, sample_rate: u32) -> u64 {
    end_frame.saturating_add((PHRASE_EDGE_SILENCE_SECONDS * f64::from(sample_rate)).round() as u64)
}

/// Combine the track pitch seed with the per-phrase seed used by SynthV pitch naturalization.
pub fn phrase_pitch_seed(track_seed: u32, phrase_seed: u32) -> u32 {
    phrase_seed ^ track_seed ^ DEFAULT_PHRASE_SEED
}
const PHRASE_MAX_GAP_SECONDS: f64 = 0.2;
const PHRASE_MAX_DURATION_SECONDS: f64 = 30.0;

fn sustainable_phone_in_set(phone: &str, set: &phones::PhoneSet) -> bool {
    // Keep the historically pinned English/Japanese phone tables for
    // bit-exact compatibility; read model categories for the remaining sets.
    let language = phones::normalized_language(&set.name);
    if language.contains("english") || language.contains("japanese") {
        return sustainable_phone(phone, &set.name);
    }
    if let Some(index) = set
        .symbols
        .iter()
        .position(|symbol| symbol.eq_ignore_ascii_case(phone))
        && let Some(category) = set.categories.get(index)
    {
        let category = category.trim().to_ascii_lowercase();
        if matches!(category.as_str(), "vowel" | "diphthong") {
            return true;
        }
    }
    sustainable_phone(phone, &set.name)
}

pub fn sustainable_phone(phone: &str, language: &str) -> bool {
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
    ) || phone == "N" && language.to_ascii_lowercase().contains("japanese")
}

fn phrase_syllables(notes: &[PhraseNote], sets: &[phones::PhoneSet]) -> Vec<Syllable> {
    let is_sustainable = |phone: &str, language: &str| {
        phones::language_index(sets, language)
            .ok()
            .is_some_and(|index| sustainable_phone_in_set(phone, &sets[index]))
    };
    let mut syllables: Vec<Syllable> = Vec::with_capacity(notes.len() + 2);
    syllables.push(Syllable {
        language: notes[0].language.clone(),
        phones: vec!["sil".into()],
        seconds: PHRASE_EDGE_SILENCE_SECONDS,
        pitch: notes[0].pitch,
    });
    for note in notes {
        if note.silence_before_seconds > 0.0 {
            syllables.push(Syllable {
                language: note.language.clone(),
                phones: vec!["sil".into()],
                seconds: note.silence_before_seconds,
                pitch: note.pitch,
            });
        }
        if note.sustain
            && note.phones.len() == 1
            && let Some(previous) = syllables.last_mut()
            && previous.language == note.language
            && previous
                .phones
                .iter()
                .rev()
                .find(|phone| is_sustainable(phone, &note.language))
                == note.phones.first()
        {
            previous.seconds += note.seconds;
            continue;
        }
        let mut groups: Vec<Vec<String>> = Vec::new();
        let mut phones = Vec::new();
        for phone in &note.phones {
            phones.push(phone.clone());
            if is_sustainable(phone, &note.language) {
                groups.push(std::mem::take(&mut phones));
            }
        }
        if !phones.is_empty() {
            if let Some(last) = groups.last_mut() {
                last.extend(phones);
            } else {
                groups.push(phones);
            }
        }
        let seconds = note.seconds / groups.len() as f64;
        for phones in groups {
            syllables.push(Syllable {
                language: note.language.clone(),
                phones,
                seconds,
                pitch: note.pitch,
            });
        }
    }
    let last = notes
        .last()
        .expect("phrase notes validated before syllables");
    syllables.push(Syllable {
        language: last.language.clone(),
        phones: vec!["sil".into()],
        seconds: PHRASE_EDGE_SILENCE_SECONDS,
        pitch: last.pitch,
    });
    syllables
}

impl SynthEngine {
    pub fn load(path: &Path) -> Result<Self> {
        Ok(Self {
            voice: Voice::load(path).context("load SynthV voice")?,
            phrase_cache: Mutex::new(PhraseCache::default()),
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.voice.vocoder.sample_rate
    }

    pub fn phoneme_sets(&self) -> &[phones::PhoneSet] {
        &self.voice.acoustic.features.sets
    }

    /// Resolve editor-neutral notes into the engine's synthesis phrase.
    pub fn prepare_phrase_notes(
        &self,
        notes: &[PhraseNoteInput],
        language: &str,
        preceding_phone: Option<&str>,
    ) -> Result<Vec<PhraseNote>> {
        prepare_phrase_notes(self.phoneme_sets(), notes, language, preceding_phone)
    }

    /// Mirrors README-EDITOR.md's phrase path: timing prediction, F0 creation,
    /// optional naturalization, acoustic inference, then vocoder synthesis.
    pub fn render_phrase(
        &self,
        notes: &[PhraseNote],
        natural_pitch: bool,
        seed: u32,
        pitch_seed: u32,
    ) -> Result<Vec<f32>> {
        ensure!(
            !notes.is_empty() && notes.len() <= 4096,
            "empty or oversized phrase"
        );
        ensure!(
            notes.iter().all(|n| n.seconds.is_finite()
                && n.seconds > 0.0
                && n.silence_before_seconds.is_finite()
                && n.silence_before_seconds >= 0.0
                && !n.phones.is_empty()),
            "invalid phrase note"
        );
        let syllables = phrase_syllables(notes, self.phoneme_sets());
        let phones = self.voice.timing.predict(&syllables)?;
        let frames: usize = phones.iter().map(|p| p.frames).sum();
        ensure!(
            (1..=32768).contains(&frames),
            "phrase frame count exceeds engine limits"
        );
        let mut log_f0 = Vec::with_capacity(frames);
        let mut note_starts = Vec::with_capacity(notes.len());
        for note in notes {
            note_starts.push(PHRASE_EDGE_SILENCE_SECONDS + note.start_offset_seconds);
        }
        let mut note_index = 0usize;
        for frame in 0..frames {
            let time = frame as f64 * 0.005;
            while note_index + 1 < notes.len() && time >= note_starts[note_index + 1] {
                note_index += 1;
            }
            let pitch = notes[note_index].pitch;
            log_f0.push((440f64.ln() + (pitch - 69) as f64 * std::f64::consts::LN_2 / 12.0) as f32);
        }
        if natural_pitch {
            let mut onsets = Vec::with_capacity(notes.len() + 1);
            for note in notes {
                if let Some(onset) = note.natural_pitch_onset_frame {
                    onsets.push(onset);
                }
            }
            onsets.push(
                notes
                    .last()
                    .expect("nonempty phrase")
                    .natural_pitch_end_frame,
            );
            log_f0 = pitch::naturalize_with_onsets(&log_f0, &onsets, pitch_seed);
        }
        let acoustic = self.voice.acoustic.run(&phones, &log_f0, seed)?;
        self.voice.vocoder.render(&acoustic.decoded)
    }

    /// Render or reuse phrase PCM cached by this loaded voice model.
    pub fn render_phrase_cached(
        &self,
        notes: &[PhraseNote],
        natural_pitch: bool,
        seed: u32,
        pitch_seed: u32,
    ) -> Result<PhraseRender> {
        let key = phrase_cache_key(notes, natural_pitch, seed, pitch_seed);
        let cached = {
            let mut cache = self
                .phrase_cache
                .lock()
                .map_err(|_| anyhow::anyhow!("SynthV phrase cache is unavailable"))?;
            cache.get(&key)
        };
        if let Some(samples) = cached {
            return Ok(PhraseRender {
                samples,
                generated: false,
            });
        }
        let samples: Arc<[f32]> = self
            .render_phrase(notes, natural_pitch, seed, pitch_seed)?
            .into();
        let mut cache = self
            .phrase_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("SynthV phrase cache is unavailable"))?;
        if let Some(existing) = cache.get(&key) {
            return Ok(PhraseRender {
                samples: existing,
                generated: false,
            });
        }
        cache.insert(key, samples.clone());
        Ok(PhraseRender {
            samples,
            generated: true,
        })
    }

    /// Render a live phrase for streaming playback.
    pub fn render_live_phrase(
        &self,
        notes: &[PhraseNote],
        seed: u32,
        pitch_seed: u32,
    ) -> Result<LivePhraseRender> {
        let phrase = self.render_phrase_cached(notes, true, seed, pitch_seed)?;
        Ok(LivePhraseRender {
            samples: phrase.samples,
            sample_rate: self.sample_rate(),
            generated: phrase.generated,
        })
    }

    pub fn cached_phrase(
        &self,
        notes: &[PhraseNote],
        natural_pitch: bool,
        seed: u32,
        pitch_seed: u32,
    ) -> Result<Option<Arc<[f32]>>> {
        let key = phrase_cache_key(notes, natural_pitch, seed, pitch_seed);
        let mut cache = self
            .phrase_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("SynthV phrase cache is unavailable"))?;
        Ok(cache.get(&key))
    }
}

fn normalized_override(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_ascii_lowercase)
}

fn has_note_language_override(note: &PhraseNoteInput) -> bool {
    normalized_override(note.language_override.as_deref()).is_some()
        || normalized_override(note.phoneset_override.as_deref()).is_some()
}

fn phone_set_matches_language(set_name: &str, language: &str) -> bool {
    phones::language_matches(set_name, language)
}

fn phone_set_index_for_override(
    sets: &[phones::PhoneSet],
    language_override: Option<&str>,
    phoneset_override: Option<&str>,
) -> Result<usize> {
    let language = normalized_override(language_override);
    let phoneset = normalized_override(phoneset_override);
    ensure!(
        language.is_some() || phoneset.is_some(),
        "SynthV note has no language or phoneset override"
    );
    let names = sets
        .iter()
        .map(|set| set.name.to_ascii_lowercase())
        .collect::<Vec<_>>();
    if let Some(index) = (0..sets.len()).find(|&index| {
        language
            .as_deref()
            .is_none_or(|language| phone_set_matches_language(&names[index], language))
            && phoneset
                .as_deref()
                .is_none_or(|phoneset| names[index].contains(phoneset))
    }) {
        return Ok(index);
    }
    if let Some(language) = language.as_deref()
        && let Some(index) =
            (0..sets.len()).find(|&index| phone_set_matches_language(&names[index], language))
    {
        return Ok(index);
    }
    if let Some(phoneset) = phoneset.as_deref()
        && let Some(index) = (0..sets.len()).find(|&index| names[index].contains(phoneset))
    {
        return Ok(index);
    }
    Err(anyhow::anyhow!(
        "voice has no phoneme set for language override {:?} and phoneset override {:?}",
        language_override,
        phoneset_override
    ))
}

fn resolve_lyric_for_set(
    note: &PhraseNoteInput,
    set_index: usize,
    sets: &[phones::PhoneSet],
) -> Result<Vec<String>> {
    let set = &sets[set_index];
    let trimmed = note.lyric.trim();
    let lyric = if trimmed.is_empty() || !trimmed.chars().any(char::is_alphanumeric) {
        if set.name.to_ascii_lowercase().contains("english") {
            "la"
        } else {
            "a"
        }
    } else {
        trimmed
    };
    if let Some(manual_phones) = note
        .manual_phones
        .as_deref()
        .filter(|phones| !phones.trim().is_empty())
    {
        phonemizer::explicit_phones(manual_phones, set)
    } else {
        phonemizer::resolve_phones(lyric, &set.name, set)
    }
}

fn resolve_note_phones_detailed(
    sets: &[phones::PhoneSet],
    note: &PhraseNoteInput,
    default_set_index: usize,
) -> Result<(Vec<String>, usize, Option<String>)> {
    if has_note_language_override(note) {
        let set_index = phone_set_index_for_override(
            sets,
            note.language_override.as_deref(),
            note.phoneset_override.as_deref(),
        )?;
        let phones = resolve_lyric_for_set(note, set_index, sets)?;
        return Ok((phones, set_index, None));
    }
    match resolve_lyric_for_set(note, default_set_index, sets) {
        Ok(phones) => Ok((phones, default_set_index, None)),
        Err(default_error) => {
            if note
                .manual_phones
                .as_deref()
                .is_some_and(|phones| !phones.trim().is_empty())
            {
                return Err(default_error);
            }
            for index in 0..sets.len() {
                if index != default_set_index
                    && let Ok(phones) = resolve_lyric_for_set(note, index, sets)
                {
                    let warning = format!(
                        "note {:?} resolved as {} via fallback from {}",
                        note.lyric, sets[index].name, sets[default_set_index].name
                    );
                    return Ok((phones, index, Some(warning)));
                }
            }
            Err(default_error)
        }
    }
}

fn resolve_note_phones(
    sets: &[phones::PhoneSet],
    note: &PhraseNoteInput,
    default_set_index: usize,
) -> Result<(Vec<String>, usize)> {
    resolve_note_phones_detailed(sets, note, default_set_index)
        .map(|(phones, set_index, _warning)| (phones, set_index))
}

pub fn prepare_phrase_notes(
    sets: &[phones::PhoneSet],
    notes: &[PhraseNoteInput],
    language: &str,
    preceding_phone: Option<&str>,
) -> Result<Vec<PhraseNote>> {
    let mut warnings = Vec::new();
    prepare_phrase_notes_inner(sets, notes, language, preceding_phone, &mut warnings)
}

fn split_phone_syllables(
    phones: &[String],
    language: &str,
    set: &phones::PhoneSet,
) -> Vec<Vec<String>> {
    let _ = language;
    let mut groups: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    for phone in phones {
        current.push(phone.clone());
        if sustainable_phone_in_set(phone, set) {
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
    groups
}

fn prepare_phrase_notes_inner(
    sets: &[phones::PhoneSet],
    notes: &[PhraseNoteInput],
    language: &str,
    preceding_phone: Option<&str>,
    warnings: &mut Vec<String>,
) -> Result<Vec<PhraseNote>> {
    ensure!(!notes.is_empty(), "SynthV phrase has no notes");
    for (index, note) in notes.iter().enumerate() {
        ensure!(
            note.start_seconds.is_finite()
                && note.end_seconds.is_finite()
                && note.end_seconds > note.start_seconds
                && note.silence_before_seconds.is_finite()
                && note.silence_before_seconds >= 0.0,
            "SynthV note {} has invalid tempo-mapped timing",
            index
        );
    }
    let default_set_index = phones::language_index(sets, language)?;
    let phrase_render_start_seconds = notes[0].start_seconds - PHRASE_EDGE_SILENCE_SECONDS;
    let mut request: Vec<PhraseNote> = Vec::with_capacity(notes.len());
    let mut note_sets = Vec::with_capacity(notes.len());
    let mut index = 0usize;
    while index < notes.len() {
        let note = &notes[index];
        if !phonemizer::is_continuation_lyric(&note.lyric) {
            let (phones, set_index, warning) =
                resolve_note_phones_detailed(sets, note, default_set_index)?;
            if let Some(warning) = warning {
                warnings.push(warning);
            }
            let note_set = &sets[set_index];
            let groups = split_phone_syllables(&phones, &note_set.name, note_set);
            if groups.len() > 1 {
                let mut slots = vec![index];
                let mut candidate = index + 1;
                while candidate < notes.len() && slots.len() < groups.len() {
                    let next = &notes[candidate];
                    let contiguous =
                        (notes[candidate - 1].end_seconds - next.start_seconds).abs() <= 1e-9;
                    if !contiguous
                        || !phonemizer::continuation_has_natural_pitch_onset(&next.lyric)
                        || has_note_language_override(next)
                    {
                        break;
                    }
                    slots.push(candidate);
                    candidate += 1;
                }
                if slots.len() > 1 {
                    let slot_count = slots.len();
                    for (slot_position, &note_index) in slots.iter().enumerate() {
                        let slot_note = &notes[note_index];
                        let slot_phones = if slot_position + 1 == slot_count {
                            groups[slot_position..]
                                .iter()
                                .flatten()
                                .cloned()
                                .collect::<Vec<_>>()
                        } else {
                            groups[slot_position].clone()
                        };
                        let sustain = false;
                        note_sets.push(set_index);
                        request.push(PhraseNote {
                            phones: slot_phones,
                            seconds: slot_note.end_seconds - slot_note.start_seconds,
                            silence_before_seconds: slot_note.silence_before_seconds,
                            start_offset_seconds: slot_note.start_seconds - notes[0].start_seconds,
                            end_offset_seconds: slot_note.end_seconds - notes[0].start_seconds,
                            natural_pitch_onset_frame: (!sustain
                                || phonemizer::continuation_has_natural_pitch_onset(
                                    &slot_note.lyric,
                                ))
                            .then(|| {
                                ((slot_note.start_seconds - phrase_render_start_seconds) / 0.005)
                                    .ceil() as usize
                            }),
                            natural_pitch_end_frame: ((slot_note.end_seconds
                                - phrase_render_start_seconds)
                                / 0.005)
                                .ceil() as usize,
                            pitch: slot_note.pitch,
                            language: note_set.name.clone(),
                            sustain,
                        });
                    }
                    index = slots.last().copied().unwrap_or(index) + 1;
                    continue;
                }
            }
            let sustain = false;
            note_sets.push(set_index);
            request.push(PhraseNote {
                phones,
                seconds: note.end_seconds - note.start_seconds,
                silence_before_seconds: note.silence_before_seconds,
                start_offset_seconds: note.start_seconds - notes[0].start_seconds,
                end_offset_seconds: note.end_seconds - notes[0].start_seconds,
                natural_pitch_onset_frame: (!sustain
                    || phonemizer::continuation_has_natural_pitch_onset(&note.lyric))
                .then(|| {
                    ((note.start_seconds - phrase_render_start_seconds) / 0.005).ceil() as usize
                }),
                natural_pitch_end_frame: ((note.end_seconds - phrase_render_start_seconds) / 0.005)
                    .ceil() as usize,
                pitch: note.pitch,
                language: sets[set_index].name.clone(),
                sustain,
            });
            index += 1;
            continue;
        }
        let sustain = true;
        let previous = index
            .checked_sub(1)
            .filter(|&i| (notes[i].end_seconds - note.start_seconds).abs() <= 1e-9);
        let set_index = if has_note_language_override(note) {
            phone_set_index_for_override(
                sets,
                note.language_override.as_deref(),
                note.phoneset_override.as_deref(),
            )?
        } else {
            previous.map_or(default_set_index, |i| note_sets[i])
        };
        let note_set = &sets[set_index];
        let previous_set = previous.map(|index| &sets[note_sets[index]]);
        let phone = previous
            .and_then(|i| request.get(i))
            .and_then(|previous: &PhraseNote| {
                previous
                    .phones
                    .iter()
                    .rev()
                    .find(|phone| sustainable_phone_in_set(phone, note_set))
                    .or_else(|| {
                        previous_set.and_then(|set| {
                            previous
                                .phones
                                .iter()
                                .rev()
                                .find(|phone| sustainable_phone_in_set(phone, set))
                        })
                    })
                    .cloned()
            })
            .or_else(|| {
                (index == 0)
                    .then_some(preceding_phone)
                    .flatten()
                    .map(str::to_owned)
            })
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "SynthV continuation {:?} has no contiguous preceding syllable",
                    note.lyric
                )
            })?;
        note_sets.push(set_index);
        request.push(PhraseNote {
            phones: vec![phone],
            seconds: note.end_seconds - note.start_seconds,
            silence_before_seconds: note.silence_before_seconds,
            start_offset_seconds: note.start_seconds - notes[0].start_seconds,
            end_offset_seconds: note.end_seconds - notes[0].start_seconds,
            natural_pitch_onset_frame: (!sustain
                || phonemizer::continuation_has_natural_pitch_onset(&note.lyric))
            .then(|| {
                ((note.start_seconds - phrase_render_start_seconds) / 0.005).ceil() as usize
            }),
            natural_pitch_end_frame: ((note.end_seconds - phrase_render_start_seconds) / 0.005)
                .ceil() as usize,
            pitch: note.pitch,
            language: sets[set_index].name.clone(),
            sustain,
        });
        index += 1;
    }
    Ok(request)
}

pub fn detect_language<'a>(
    clues: &[LanguageClue],
    sets: &'a [phones::PhoneSet],
    phonemizer: Option<&str>,
) -> Option<&'a str> {
    let clues = clues
        .iter()
        .map(|note| freeloid_g2p::language::LyricClue {
            lyric: &note.lyric,
            phoneme: note.phoneme.as_deref(),
            disabled: normalized_override(note.language_override.as_deref()).is_some()
                || normalized_override(note.phoneset_override.as_deref()).is_some(),
        })
        .collect::<Vec<_>>();
    let names = sets.iter().map(|set| set.name.as_str()).collect::<Vec<_>>();
    freeloid_g2p::language::detect_language(
        &clues,
        &names,
        phonemizer,
        |lyric| phonemizer::is_language_neutral_lyric(lyric),
        |lyric, language| {
            sets.iter()
                .find(|set| set.name == language)
                .is_some_and(|set| phonemizer::resolve_phones(lyric, language, set).is_ok())
        },
    )
}

pub fn preceding_sustainable_phone(
    notes: &[PhraseNoteInput],
    phrase_start_seconds: f64,
    sets: &[phones::PhoneSet],
    language: &str,
) -> Option<String> {
    let default_set_index = phones::language_index(sets, language).ok()?;
    let mut position = phrase_start_seconds;
    for note in notes.iter().rev() {
        if (note.end_seconds - position).abs() > 1e-9 {
            return None;
        }
        if !phonemizer::is_continuation_lyric(&note.lyric) {
            let (phones, set_index) = resolve_note_phones(sets, note, default_set_index).ok()?;
            return phones
                .into_iter()
                .rev()
                .find(|phone| sustainable_phone_in_set(phone, &sets[set_index]));
        }
        position = note.start_seconds;
    }
    None
}

fn language_clue_has_lyrics(clue: &LanguageClue) -> bool {
    normalized_override(clue.language_override.as_deref()).is_some()
        || normalized_override(clue.phoneset_override.as_deref()).is_some()
        || (!clue.lyric.trim().is_empty() && !phonemizer::is_language_neutral_lyric(&clue.lyric))
        || clue.phoneme.as_deref().is_some_and(|phoneme| {
            !phoneme.trim().is_empty() && !phonemizer::is_language_neutral_lyric(phoneme)
        })
}

/// Resolve language, continuation context and synthesis notes as one phrase.
pub fn prepare_phrase(
    sets: &[phones::PhoneSet],
    input: &PhrasePreparationInput,
) -> Result<PreparedPhrase> {
    let language = input
        .selected_language
        .as_deref()
        .or_else(|| {
            if input.language_clues.iter().any(language_clue_has_lyrics) {
                detect_language(&input.language_clues, sets, input.phonemizer.as_deref())
            } else {
                let mut clues: Vec<LanguageClue> = input
                    .preceding_notes
                    .iter()
                    .rev()
                    .filter(|note| !phonemizer::is_language_neutral_lyric(&note.lyric))
                    .take(8)
                    .map(|note| LanguageClue {
                        lyric: note.lyric.clone(),
                        phoneme: note.manual_phones.clone(),
                        language_override: note.language_override.clone(),
                        phoneset_override: note.phoneset_override.clone(),
                    })
                    .collect();
                clues.reverse();
                clues.extend(input.language_clues.iter().cloned());
                detect_language(&clues, sets, input.phonemizer.as_deref())
            }
        })
        .ok_or_else(|| anyhow::anyhow!("SynthV voice has no language phoneme sets"))?;
    let preceding_phone = input.notes.first().and_then(|first| {
        preceding_sustainable_phone(&input.preceding_notes, first.start_seconds, sets, language)
    });
    let mut warnings = Vec::new();
    let notes = prepare_phrase_notes_inner(
        sets,
        &input.notes,
        language,
        preceding_phone.as_deref(),
        &mut warnings,
    )?;
    Ok(PreparedPhrase {
        language: language.to_owned(),
        notes,
        warnings,
    })
}

/// Split tempo-mapped score timings using SynthV's phrase merge limits.
pub fn phrase_ranges(notes: &[PhraseTiming]) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let mut first = 0;
    while first < notes.len() {
        let mut end = first + 1;
        while end < notes.len() {
            let gap_seconds = notes[end].start_seconds - notes[end - 1].end_seconds;
            let phrase_seconds = notes[end].end_seconds - notes[first].start_seconds;
            if gap_seconds >= PHRASE_MAX_GAP_SECONDS
                || phrase_seconds >= PHRASE_MAX_DURATION_SECONDS
            {
                break;
            }
            end += 1;
        }
        ranges.push(first..end);
        first = end;
    }
    ranges
}

/// Place a phrase after removing its leading edge silence, accounting for
/// phrases whose engine-side pre-roll starts before output time zero.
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

/// Validate the neutral control data accepted from a project note for SynthV.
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

fn phrase_cache_key(
    notes: &[PhraseNote],
    natural_pitch: bool,
    seed: u32,
    pitch_seed: u32,
) -> PhraseCacheKey {
    let mut hasher = PairHasher::new("synthv-phrase-v1");
    hasher.put(&(notes.len() as u64));
    for note in notes {
        hasher.put(&note.phones);
        hasher.put(&note.seconds.to_bits());
        hasher.put(&note.silence_before_seconds.to_bits());
        hasher.put(&note.start_offset_seconds.to_bits());
        hasher.put(&note.end_offset_seconds.to_bits());
        hasher.put(&note.natural_pitch_onset_frame);
        hasher.put(&note.natural_pitch_end_frame);
        hasher.put(&note.pitch);
        hasher.put(&note.language);
        hasher.put(&note.sustain);
    }
    hasher.put(&natural_pitch);
    hasher.put(&seed);
    hasher.put(&pitch_seed);
    hasher.finish()
}

/// Extracts only synthesis payload and optional artwork from an SVPK archive.
/// The returned path points to `voice.nofs`, which the runtime loads directly.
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
            if ![
                "voice.nofs",
                "package-config",
                "package-config.json",
                "profile.png",
                "background.png",
                "portrait.png",
                "icon.png",
            ]
            .contains(&base)
            {
                continue;
            }
            if base == "voice.nofs" {
                ensure!(
                    entry.size() <= 512 * 1024 * 1024,
                    "voice.nofs exceeds 512 MiB"
                );
            }
            let mut bytes = Vec::with_capacity(entry.size().min(16 * 1024 * 1024) as usize);
            entry.take(512 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
            ensure!(
                bytes.len() <= 512 * 1024 * 1024,
                "SVPK entry exceeds size limit"
            );
            fs::write(destination.join(base), bytes)?;
            found_voice |= base == "voice.nofs";
        }
        ensure!(found_voice, "SVPK has no voice.nofs");
        Ok(destination.join("voice.nofs"))
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(destination);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn test_phone_set() -> phones::PhoneSet {
        phones::PhoneSet {
            name: "English".into(),
            symbols: vec!["a".into(), "sil".into()],
            categories: vec!["vowel".into(), "silence".into()],
            unified: vec!["a".into(), "sil".into()],
            classes: Vec::new(),
        }
    }

    fn full_japanese_test_set() -> phones::PhoneSet {
        let symbols: Vec<String> = [
            "a", "i", "u", "e", "o", "N", "cl", "f", "sh", "ch", "j", "t", "d", "ts", "w", "v",
            "k", "ky", "gy", "by", "py", "hy", "r", "s", "z", "h", "b", "p", "m", "n", "y", "g",
            "kw", "gw", "ty", "dy", "ny", "my", "ry",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        phones::PhoneSet {
            name: "japanese-romaji-phones".into(),
            categories: vec![String::new(); symbols.len()],
            unified: symbols.clone(),
            symbols,
            classes: Vec::new(),
        }
    }

    fn full_english_test_set() -> phones::PhoneSet {
        let symbols: Vec<String> = [
            "AA", "AE", "AH", "AO", "AW", "AY", "B", "CH", "D", "DH", "EH", "ER", "EY", "F", "G",
            "HH", "IH", "IY", "JH", "K", "L", "M", "N", "NG", "OW", "OY", "P", "R", "S", "SH", "T",
            "TH", "UH", "UW", "V", "W", "Y", "Z", "ZH",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        phones::PhoneSet {
            name: "english-arpabet-phones".into(),
            categories: vec![String::new(); symbols.len()],
            unified: symbols.clone(),
            symbols,
            classes: Vec::new(),
        }
    }

    fn minimal_mandarin_test_set() -> phones::PhoneSet {
        let symbols: Vec<String> = ["t", "o", "d", "sh", "i", "n", "a"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        phones::PhoneSet {
            name: "mandarin-xsampa-phones".into(),
            categories: vec![String::new(); symbols.len()],
            unified: symbols.clone(),
            symbols,
            classes: Vec::new(),
        }
    }

    fn clue(lyric: &str) -> LanguageClue {
        LanguageClue {
            lyric: lyric.into(),
            phoneme: None,
            language_override: None,
            phoneset_override: None,
        }
    }

    fn note_input(
        lyric: &str,
        start_seconds: f64,
        end_seconds: f64,
        language_override: Option<&str>,
        phoneset_override: Option<&str>,
    ) -> PhraseNoteInput {
        PhraseNoteInput {
            lyric: lyric.into(),
            manual_phones: None,
            start_seconds,
            end_seconds,
            silence_before_seconds: 0.0,
            pitch: 60,
            language_override: language_override.map(str::to_owned),
            phoneset_override: phoneset_override.map(str::to_owned),
        }
    }

    #[test]
    fn language_detection_requires_all_romaji_lyrics_for_japanese() {
        let sets = [
            full_japanese_test_set(),
            minimal_mandarin_test_set(),
            full_english_test_set(),
        ];
        let japanese = "japanese-romaji-phones";
        let english = "english-arpabet-phones";

        let clues = ["de", "mo", "na", "ko", "ro"].map(clue);
        assert_eq!(detect_language(&clues, &sets, None), Some(japanese));

        let clues = ["de", "mo", "dream", "na"].map(clue);
        assert_eq!(detect_language(&clues, &sets, None), Some(english));

        assert_eq!(
            detect_language(&[clue("dream")], &sets, None),
            Some(english)
        );
        assert_eq!(detect_language(&[clue("my")], &sets, None), Some(english));
        assert_eq!(
            detect_language(
                &[clue("maddi")],
                &sets,
                Some("OpenUtau.Plugin.Builtin.EnXSampaPhonemizer")
            ),
            Some(english)
        );

        let mut clues = vec![clue("de"), clue("mo")];
        for lyric in ["she's", "brigade", "with", "magic"] {
            clues.push(LanguageClue {
                lyric: lyric.into(),
                phoneme: None,
                language_override: Some("english".into()),
                phoneset_override: Some("arpabet".into()),
            });
        }
        assert_eq!(detect_language(&clues, &sets, None), Some(japanese));
    }

    #[test]
    fn language_detection_ignores_breath_pause_and_continuation_lyrics() {
        let sets = [
            full_japanese_test_set(),
            minimal_mandarin_test_set(),
            full_english_test_set(),
        ];
        let japanese = "japanese-romaji-phones";
        let english = "english-arpabet-phones";

        let clues = ["br", "de", "mo", "-", "sil", "pau", "cl"].map(clue);
        assert_eq!(detect_language(&clues, &sets, None), Some(japanese));

        let clues = ["br", "de", "dream", "mo"].map(clue);
        assert_eq!(detect_language(&clues, &sets, None), Some(english));

        let clues = ["br", "+~"].map(clue);
        assert_eq!(detect_language(&clues, &sets, None), Some(japanese));
    }

    #[test]
    fn continuation_only_phrase_inherits_language_from_preceding_notes() {
        let sets = [
            full_japanese_test_set(),
            minimal_mandarin_test_set(),
            full_english_test_set(),
        ];
        let notes = vec![note_input("+~", 1.0, 1.5, None, None)];
        let preceding = vec![
            note_input("de", 0.0, 0.5, None, None),
            note_input("mo", 0.5, 1.0, None, None),
        ];
        let prepared = prepare_phrase(
            &sets,
            &PhrasePreparationInput {
                notes: notes.clone(),
                preceding_notes: preceding,
                language_clues: notes
                    .iter()
                    .map(|note| LanguageClue {
                        lyric: note.lyric.clone(),
                        phoneme: note.manual_phones.clone(),
                        language_override: note.language_override.clone(),
                        phoneset_override: note.phoneset_override.clone(),
                    })
                    .collect(),
                selected_language: None,
                phonemizer: None,
            },
        )
        .unwrap();
        assert_eq!(prepared.language, "japanese-romaji-phones");
        assert_eq!(prepared.notes[0].phones, ["o"]);
    }

    #[test]
    fn phrase_preparation_resolves_mixed_notes_with_language_overrides() {
        let sets = [
            full_japanese_test_set(),
            minimal_mandarin_test_set(),
            full_english_test_set(),
        ];
        let notes = vec![
            note_input("de", 0.0, 0.5, None, None),
            note_input("dream", 0.5, 1.0, Some("english"), Some("arpabet")),
            note_input("+", 1.0, 1.5, None, None),
            note_input("the", 1.5, 2.0, Some("english"), Some("arpabet")),
            note_input("+", 2.0, 2.5, Some("english"), Some("arpabet")),
            note_input("mo", 2.5, 3.0, None, None),
        ];
        let prepared = prepare_phrase(
            &sets,
            &PhrasePreparationInput {
                notes: notes.clone(),
                preceding_notes: Vec::new(),
                language_clues: notes
                    .iter()
                    .map(|note| LanguageClue {
                        lyric: note.lyric.clone(),
                        phoneme: note.manual_phones.clone(),
                        language_override: note.language_override.clone(),
                        phoneset_override: note.phoneset_override.clone(),
                    })
                    .collect(),
                selected_language: None,
                phonemizer: None,
            },
        )
        .unwrap();

        assert_eq!(prepared.language, "japanese-romaji-phones");
        assert_eq!(prepared.notes[0].language, "japanese-romaji-phones");
        assert_eq!(prepared.notes[1].language, "english-arpabet-phones");
        assert!(!prepared.notes[1].phones.is_empty());
        assert!(prepared.notes[2].sustain);
        assert_eq!(prepared.notes[2].language, "english-arpabet-phones");
        assert_eq!(
            prepared.notes[2].phones,
            vec![
                prepared.notes[1]
                    .phones
                    .iter()
                    .rev()
                    .find(|phone| sustainable_phone(phone, "english-arpabet-phones"))
                    .unwrap()
                    .clone()
            ]
        );
        assert_eq!(prepared.notes[3].language, "english-arpabet-phones");
        assert!(prepared.notes[4].sustain);
        assert_eq!(prepared.notes[4].language, "english-arpabet-phones");
        assert_eq!(prepared.notes[5].language, "japanese-romaji-phones");
    }

    #[test]
    fn phrase_pitch_seed_combines_track_and_phrase_seeds() {
        assert_eq!(phrase_pitch_seed(0, 0), 5489);
        assert_eq!(phrase_pitch_seed(17, 29), 17 ^ 29 ^ 5489);
    }

    #[test]
    fn phrase_seed_cursor_reserves_tracks_and_wraps_like_legacy_sequence() {
        let mut cursor = PhraseSeedCursor::default();
        assert_eq!(cursor.next_seed(), 5489);
        cursor.reserve(2);
        assert_eq!(cursor.next_seed(), 5492);

        let mut wrapping = PhraseSeedCursor::new(u32::MAX);
        assert_eq!(wrapping.next_seed(), u32::MAX);
        assert_eq!(wrapping.next_seed(), 0);
    }

    #[test]
    fn voice_setting_defaults_and_style_weight_policy_are_engine_owned() {
        assert_eq!(default_track_seed(), 5489);
        assert_eq!(DEFAULT_NOTE_VIBRATO_MODULATION, 1.0);
        assert_eq!(STYLE_WEIGHT_MAX, 1.5);
        assert!(!style_weight_is_active(STYLE_WEIGHT_EPSILON));
        assert!(style_weight_is_active(STYLE_WEIGHT_EPSILON * 2.0));
    }

    #[test]
    fn track_settings_describe_and_apply_neutral_setting_values() {
        use freeloid_engine_api::{EngineSettingValue, EngineSettingsContext};

        let context = EngineSettingsContext {
            languages: vec!["english-arpabet-phones".into()],
            styles: vec!["Soft".into()],
            voices: Vec::new(),
            model_version: Some(3),
            scan_pending: false,
        };
        let mut settings = TrackSettings {
            language: None,
            style_weights: BTreeMap::new(),
            acoustic_seed: 5489,
            pitch_seed: 5489,
            model_identity: None,
        };
        let described = describe_track_settings(&settings, &context);
        assert!(described.iter().any(|item| item.id == "synthv.language"));
        assert!(
            described
                .iter()
                .any(|item| item.id == "synthv.model_version")
        );
        assert!(described.iter().any(|item| item.id == "synthv.style:Soft"));
        assert!(apply_track_setting(
            &mut settings,
            "synthv.seed",
            EngineSettingValue::Unsigned(12),
        ));
        assert_eq!(settings.acoustic_seed, 12);
        assert!(apply_track_setting(
            &mut settings,
            "synthv.style:Soft",
            EngineSettingValue::Slider {
                value: 2.0,
                minimum: 0.0,
                maximum: STYLE_WEIGHT_MAX,
            },
        ));
        assert_eq!(settings.style_weights["Soft"], STYLE_WEIGHT_MAX);
        assert!(!apply_track_setting(
            &mut settings,
            "unknown.setting",
            EngineSettingValue::Unsigned(1),
        ));
    }

    #[test]
    fn voice_identity_matches_names_and_legacy_path_representations() {
        let root = std::path::Path::new("/voices/Example");
        let voice = root.join("voice.nofs");
        assert!(voice_name_matches("Singer", root, "singer"));
        assert!(voice_name_matches("Singer", root, "example"));
        assert!(voice_path_matches(root, &voice, "/voices/Example"));
        assert!(voice_path_matches(
            root,
            &voice,
            "/voices/Example/voice.nofs"
        ));
        assert!(!voice_path_matches(root, &voice, "/voices/Other"));
    }

    #[test]
    fn piano_preview_language_hint_uses_explicit_and_automatic_detection() {
        assert!(preview_lyric_is_english(
            Some("english-arpabet-phones"),
            &[]
        ));
        assert!(preview_lyric_is_english(None, &["hello world"]));
        assert!(!preview_lyric_is_english(None, &["こんにちは"]));
        assert!(!preview_lyric_is_english(
            Some("japanese-romaji-phones"),
            &["hello"]
        ));
    }

    #[test]
    fn language_labels_follow_synthv_phone_language_ids() {
        assert_eq!(
            language_label("english-arpabet-phones"),
            "English · ARPAbet"
        );
        assert_eq!(
            language_label("japanese-romaji-phones"),
            "Japanese · Romaji"
        );
        assert_eq!(language_label("unrecognized"), "Voice language");
    }

    #[test]
    fn phrase_barrier_end_includes_engine_edge_silence() {
        assert_eq!(phrase_barrier_end_frame(100, 1_000), 200);
        assert_eq!(phrase_barrier_end_frame(u64::MAX - 10, 1_000), u64::MAX);
    }

    #[test]
    fn phrase_preparation_resolves_phones_and_continuations_in_engine() {
        let sets = [test_phone_set()];
        let notes = [
            PhraseNoteInput {
                lyric: "first".into(),
                manual_phones: Some("a".into()),
                start_seconds: 2.0,
                end_seconds: 2.5,
                silence_before_seconds: 0.0,
                pitch: 60,
                language_override: None,
                phoneset_override: None,
            },
            PhraseNoteInput {
                lyric: "+".into(),
                manual_phones: None,
                start_seconds: 2.5,
                end_seconds: 3.0,
                silence_before_seconds: 0.0,
                pitch: 64,
                language_override: None,
                phoneset_override: None,
            },
        ];

        let phrase = prepare_phrase_notes(&sets, &notes, "English", None).unwrap();

        assert_eq!(phrase[0].phones, ["a"]);
        assert_eq!(phrase[1].phones, ["a"]);
        assert!(!phrase[0].sustain);
        assert!(phrase[1].sustain);
        let phrase_render_start = notes[0].start_seconds - PHRASE_EDGE_SILENCE_SECONDS;
        assert_eq!(
            phrase[0].natural_pitch_onset_frame,
            Some(((notes[0].start_seconds - phrase_render_start) / 0.005).ceil() as usize)
        );
        assert_eq!(
            phrase[1].natural_pitch_onset_frame,
            Some(((notes[1].start_seconds - phrase_render_start) / 0.005).ceil() as usize)
        );
        assert_eq!(phrase[1].natural_pitch_end_frame, 220);
        assert_eq!(phrase[1].start_offset_seconds, 0.5);
        assert_eq!(phrase[1].end_offset_seconds, 1.0);
    }

    #[test]
    fn combined_phrase_preparation_resolves_language_and_previous_phone() {
        let sets = [test_phone_set()];
        let input = PhrasePreparationInput {
            notes: vec![PhraseNoteInput {
                lyric: "+".into(),
                manual_phones: None,
                start_seconds: 1.0,
                end_seconds: 1.5,
                silence_before_seconds: 0.0,
                pitch: 64,
                language_override: None,
                phoneset_override: None,
            }],
            preceding_notes: vec![PhraseNoteInput {
                lyric: "a".into(),
                manual_phones: Some("a".into()),
                start_seconds: 0.5,
                end_seconds: 1.0,
                silence_before_seconds: 0.0,
                pitch: 60,
                language_override: None,
                phoneset_override: None,
            }],
            language_clues: vec![LanguageClue {
                lyric: "+".into(),
                phoneme: None,
                language_override: None,
                phoneset_override: None,
            }],
            selected_language: None,
            phonemizer: None,
        };

        let prepared = prepare_phrase(&sets, &input).unwrap();

        assert_eq!(prepared.language, "English");
        assert_eq!(prepared.notes[0].phones, ["a"]);
        assert!(prepared.notes[0].sustain);
    }

    #[test]
    fn language_detection_ignores_continuations_and_prefers_explicit_script() {
        let sets = [
            test_phone_set(),
            phones::PhoneSet {
                name: "Japanese".into(),
                symbols: vec!["a".into()],
                categories: vec!["vowel".into()],
                unified: vec!["a".into()],
                classes: Vec::new(),
            },
        ];
        let clues = [
            LanguageClue {
                lyric: "+".into(),
                phoneme: None,
                language_override: None,
                phoneset_override: None,
            },
            LanguageClue {
                lyric: "あ".into(),
                phoneme: None,
                language_override: None,
                phoneset_override: None,
            },
        ];

        assert_eq!(
            detect_language(&clues, &sets, Some("english")),
            Some("Japanese")
        );
    }

    #[test]
    fn phrase_ranges_split_at_gap_and_duration_limits() {
        let notes = [
            PhraseTiming {
                start_seconds: 0.0,
                end_seconds: 10.0,
            },
            PhraseTiming {
                start_seconds: 10.1,
                end_seconds: 20.0,
            },
            PhraseTiming {
                start_seconds: 20.1,
                end_seconds: 29.9,
            },
            PhraseTiming {
                start_seconds: 30.3,
                end_seconds: 31.0,
            },
        ];

        assert_eq!(phrase_ranges(&notes), [0..3, 3..4]);

        let duration_limited = [
            PhraseTiming {
                start_seconds: 0.0,
                end_seconds: 20.0,
            },
            PhraseTiming {
                start_seconds: 20.1,
                end_seconds: 30.0,
            },
        ];
        assert_eq!(phrase_ranges(&duration_limited), [0..1, 1..2]);
    }

    #[test]
    fn phrase_audio_origin_trims_edge_silence_and_clips_preroll() {
        assert_eq!(
            phrase_audio_origin(150.0, 1_000, 2_000),
            PhraseAudioOrigin {
                output_start_frame: 50,
                source_offset_frames: 0,
            }
        );
        assert_eq!(
            phrase_audio_origin(50.0, 1_000, 2_000),
            PhraseAudioOrigin {
                output_start_frame: 0,
                source_offset_frames: 100,
            }
        );
    }

            #[test]
    fn note_control_validation_rejects_invalid_curve_and_vibrato_inputs() {
        let valid = SynthVNoteControls {
            pitch_curve: vec![(0.0, 0.0), (1.0, 2.0)],
            vibrato: [0.0; 8],
        };
        assert!(validate_note_controls(&valid).is_ok());

        let descending_curve = SynthVNoteControls {
            pitch_curve: vec![(1.0, 0.0), (0.0, 1.0)],
            ..valid.clone()
        };
        assert!(validate_note_controls(&descending_curve).is_err());

        let non_finite_vibrato = SynthVNoteControls {
            vibrato: [0.0, f32::NAN, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..valid
        };
        assert!(validate_note_controls(&non_finite_vibrato).is_err());
    }

    #[test]
    fn phrase_cache_keeps_audio_and_keys_all_render_inputs() {
        let samples: Arc<[f32]> = vec![0.1, -0.2, 0.3].into();
        let key = |value: u64| PhraseCacheKey {
            first: value,
            second: value ^ 0x55aa,
        };
        let mut cache = PhraseCache::with_limits(16, 2);
        cache.insert(key(7), samples.clone());
        assert_eq!(cache.get(&key(7)).unwrap().as_ref(), samples.as_ref());
        cache.insert(key(8), vec![0.5].into());
        cache.get(&key(7));
        cache.insert(key(9), vec![0.5].into());
        assert_eq!(cache.entries.len(), 2);
        assert!(cache.get(&key(8)).is_none());
        assert!(cache.get(&key(7)).is_some());
        assert!(cache.get(&key(9)).is_some());
        let oversized: Arc<[f32]> = vec![0.5; 8].into();
        cache.insert(key(10), oversized);
        assert!(cache.get(&key(10)).is_none());

        let note = PhraseNote {
            phones: vec!["a".into()],
            seconds: 0.5,
            silence_before_seconds: 0.,
            start_offset_seconds: 0.,
            end_offset_seconds: 0.5,
            natural_pitch_onset_frame: None,
            natural_pitch_end_frame: 100,
            pitch: 60,
            language: "japanese".into(),
            sustain: false,
        };
        let base = phrase_cache_key(std::slice::from_ref(&note), true, 1, 2);
        assert_eq!(
            base,
            phrase_cache_key(std::slice::from_ref(&note), true, 1, 2)
        );
        assert_ne!(
            base,
            phrase_cache_key(std::slice::from_ref(&note), false, 1, 2)
        );
        assert_ne!(
            base,
            phrase_cache_key(std::slice::from_ref(&note), true, 2, 2)
        );
        assert_ne!(
            base,
            phrase_cache_key(std::slice::from_ref(&note), true, 1, 3)
        );
    }

    #[test]
    fn continued_notes_merge_for_timing_but_keep_the_score_pitch_notes() {
        let notes = vec![
            PhraseNote {
                phones: vec!["k".into(), "a".into()],
                seconds: 0.5,
                silence_before_seconds: 0.0,
                start_offset_seconds: 0.0,
                end_offset_seconds: 0.5,
                natural_pitch_onset_frame: Some(20),
                natural_pitch_end_frame: 220,
                pitch: 60,
                language: "japanese".into(),
                sustain: false,
            },
            PhraseNote {
                phones: vec!["a".into()],
                seconds: 0.25,
                silence_before_seconds: 0.0,
                start_offset_seconds: 0.5,
                end_offset_seconds: 0.75,
                natural_pitch_onset_frame: None,
                natural_pitch_end_frame: 270,
                pitch: 64,
                language: "japanese".into(),
                sustain: true,
            },
            PhraseNote {
                phones: vec!["a".into()],
                seconds: 0.25,
                silence_before_seconds: 0.0,
                start_offset_seconds: 0.75,
                end_offset_seconds: 1.0,
                natural_pitch_onset_frame: None,
                natural_pitch_end_frame: 320,
                pitch: 67,
                language: "japanese".into(),
                sustain: true,
            },
        ];
        let syllables = phrase_syllables(&notes, &[full_japanese_test_set()]);
        assert_eq!(syllables.len(), 3);
        assert_eq!(syllables[0].phones, ["sil"]);
        assert_eq!(syllables[1].phones, ["k", "a"]);
        assert_eq!(syllables[1].seconds, 1.0);
        assert_eq!(syllables[2].phones, ["sil"]);
        assert_eq!(
            notes.iter().map(|note| note.pitch).collect::<Vec<_>>(),
            [60, 64, 67]
        );
    }

    #[test]
    fn svpk_unpack_keeps_voice_payload_and_allowed_artwork() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/work")
            .join(format!("synthv-unpack-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let archive_path = root.join("fixture.svpk");
        {
            let file = fs::File::create(&archive_path).unwrap();
            let mut archive = zip::ZipWriter::new(file);
            archive
                .start_file("nested/voice.nofs", SimpleFileOptions::default())
                .unwrap();
            archive.write_all(b"voice payload").unwrap();
            archive
                .start_file("package-config.json", SimpleFileOptions::default())
                .unwrap();
            archive.write_all(br#"{"name":"Test Voice"}"#).unwrap();
            archive
                .start_file("package-config", SimpleFileOptions::default())
                .unwrap();
            archive
                .write_all(br#"{"productName":"Kasane Teto"}"#)
                .unwrap();
            archive
                .start_file("profile.png", SimpleFileOptions::default())
                .unwrap();
            archive.write_all(b"image payload").unwrap();
            archive
                .start_file("portrait.png", SimpleFileOptions::default())
                .unwrap();
            archive.write_all(b"portrait payload").unwrap();
            archive
                .start_file("unneeded/model.dnni", SimpleFileOptions::default())
                .unwrap();
            archive.write_all(b"not copied").unwrap();
            archive.finish().unwrap();
        }
        let output = root.join("installed");
        let voice = unpack_svpk(&archive_path, &output).unwrap();
        assert_eq!(fs::read(&voice).unwrap(), b"voice payload");
        assert_eq!(
            fs::read(output.join("package-config")).unwrap(),
            br#"{"productName":"Kasane Teto"}"#
        );
        assert_eq!(
            fs::read(output.join("package-config.json")).unwrap(),
            br#"{"name":"Test Voice"}"#
        );
        assert_eq!(
            fs::read(output.join("profile.png")).unwrap(),
            b"image payload"
        );
        assert_eq!(
            fs::read(output.join("portrait.png")).unwrap(),
            b"portrait payload"
        );
        assert!(!output.join("model.dnni").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn svpk_install_stages_into_a_new_directory() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/work")
            .join(format!("synthv-install-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let banks = root.join("voicebanks");
        fs::create_dir_all(&banks).unwrap();
        let archive_path = root.join("fixture.svpk");
        {
            let file = fs::File::create(&archive_path).unwrap();
            let mut archive = zip::ZipWriter::new(file);
            archive
                .start_file("voice.nofs", SimpleFileOptions::default())
                .unwrap();
            archive.write_all(b"voice payload").unwrap();
            archive.finish().unwrap();
        }
        let error = install_voice_archive_with_status(&archive_path, &banks, |_| {
            Err("stop after unpack".into())
        })
        .unwrap_err();
        assert!(error.to_string().contains("stop after unpack"));
        assert!(fs::read_dir(&banks).unwrap().next().is_none());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn voice_model_stamp_changes_with_file_contents() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/work");
        fs::create_dir_all(&root).unwrap();
        let path = root.join(format!("synthv-stamp-test-{}", std::process::id()));
        fs::write(&path, b"one").unwrap();
        let first = voice_model_stamp(&path);
        fs::write(&path, b"two much longer").unwrap();
        let second = voice_model_stamp(&path);
        assert_ne!(first, second);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn language_fallback_is_reported_in_prepared_phrase_warnings() {
        let sets = [full_japanese_test_set(), full_english_test_set()];
        let notes = vec![note_input("dream", 0.0, 0.5, None, None)];
        let prepared = prepare_phrase(
            &sets,
            &PhrasePreparationInput {
                notes: notes.clone(),
                preceding_notes: Vec::new(),
                language_clues: notes
                    .iter()
                    .map(|note| LanguageClue {
                        lyric: note.lyric.clone(),
                        phoneme: note.manual_phones.clone(),
                        language_override: note.language_override.clone(),
                        phoneset_override: note.phoneset_override.clone(),
                    })
                    .collect(),
                selected_language: Some("japanese".into()),
                phonemizer: None,
            },
        )
        .unwrap();
        assert_eq!(prepared.notes[0].language, "english-arpabet-phones");
        assert!(
            prepared
                .warnings
                .iter()
                .any(|warning| warning.contains("via fallback"))
        );
    }

    #[test]
    fn sustainable_phone_prefers_phone_set_categories() {
        let set = phones::PhoneSet {
            name: "custom-phones".into(),
            symbols: vec!["X".into(), "sil".into()],
            categories: vec!["vowel".into(), "silence".into()],
            unified: vec!["X".into(), "sil".into()],
            classes: Vec::new(),
        };
        assert!(sustainable_phone_in_set("X", &set));
        assert!(!sustainable_phone_in_set("sil", &set));
    }
    #[test]
    fn multisyllable_words_distribute_across_continuation_notes() {
        let symbols: Vec<String> = ["s", "ah", "m", "b", "aa", "d", "iy"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let sets = [phones::PhoneSet {
            name: "english-arpabet-phones".into(),
            categories: vec![String::new(); symbols.len()],
            unified: symbols.clone(),
            symbols,
            classes: Vec::new(),
        }];
        let notes = vec![
            note_input("somebody", 0.0, 0.5, None, None),
            note_input("+", 0.5, 0.75, None, None),
            note_input("+", 0.75, 1.0, None, None),
        ];
        let prepared =
            prepare_phrase_notes(&sets, &notes, "english-arpabet-phones", None).unwrap();
        assert_eq!(prepared[0].phones, ["s", "ah"]);
        assert_eq!(prepared[1].phones, ["m", "b", "aa"]);
        assert_eq!(prepared[2].phones, ["d", "iy"]);
        assert!(prepared.iter().all(|note| !note.sustain));

        // Extra continuation notes sustain the final syllable.
        let notes = vec![
            note_input("somebody", 0.0, 0.5, None, None),
            note_input("+", 0.5, 0.75, None, None),
            note_input("+", 0.75, 1.0, None, None),
            note_input("+", 1.0, 1.25, None, None),
        ];
        let prepared =
            prepare_phrase_notes(&sets, &notes, "english-arpabet-phones", None).unwrap();
        assert_eq!(prepared[3].phones, ["iy"]);
        assert!(prepared[3].sustain);
    }
    #[test]
    fn punctuation_only_lyrics_fall_back_to_a_pronounceable_vowel() {
        let sets = [full_english_test_set()];
        let notes = vec![note_input("?", 0.0, 0.25, None, None)];
        let prepared =
            prepare_phrase_notes(&sets, &notes, "english-arpabet-phones", None).unwrap();
        assert!(!prepared[0].phones.is_empty());
    }
}
