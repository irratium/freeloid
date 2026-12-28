//! Embedded VOCALOID7 (`v7`) synthesis runtime for Freeloid.
#![allow(dead_code)]

mod acoustic_model;
mod base64;
mod error;
mod fft;
mod frame_driver;
mod frame_synth;
mod g2p;
mod harmonic_split;
mod json;
mod manifest;
mod md5;
mod model_file;
mod networks;
mod parallel;
mod phoneme_conversion;
mod phonemizer;
mod score;
mod score_features;
mod speex_resampler;
mod style_pitch;
mod tables;
mod timing;
mod types;
mod util;
mod vocoder;
mod voice;
mod vsm_pitch;
mod vtmg_model;

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context, Result, ensure};
use freeloid_engine_api::{
    EngineSetting, EngineSettingValue, EngineSettingsContext, EngineVoiceSettings,
    KeyboardPreviewRequest, KeyboardReference, VoiceChoice, VoiceProviderInstall,
    VoiceProviderProgress, VoiceProviderProgressCallback, VoiceProviderScan,
};

use crate::manifest::Manifest;
use crate::score::{Score, ScoreNote};
pub use crate::voice::{RenderResult, Voice, VoiceOptions};

pub const ENGINE_ID: &str = "v7";
pub const ENGINE_NAME: &str = "VOCALOID7";
pub const SAMPLE_RATE: u32 = 44100;

pub const PHRASE_EDGE_SILENCE_SECONDS: f64 = 0.1;
const PHRASE_MAX_GAP_SECONDS: f64 = 0.2;
const PHRASE_MAX_DURATION_SECONDS: f64 = 30.0;
const TICKS_PER_SECOND: f64 = 960.0;
const PREROLL_SECONDS: f64 = 0.5;
const PHRASE_CACHE_BYTES: usize = 128 * 1024 * 1024;
const PHRASE_CACHE_ENTRIES: usize = 128;
const ENGINE_CACHE_ENTRIES: usize = 8;

const MAX_ARCHIVE_ENTRIES: usize = 8192;
const MAX_ARCHIVE_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ARCHIVE_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceBank {
    pub root: PathBuf,
    pub voice_path: PathBuf,
    pub name: String,
    pub bank_id: String,
    pub language: String,
    pub profile: Option<PathBuf>,
    pub portrait: Option<PathBuf>,
}

fn language_label(language_id: i32) -> &'static str {
    match language_id {
        0 => "japanese",
        1 => "english",
        4 => "chinese",
        _ => "japanese",
    }
}

fn manifest_file(root: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("vmanifest"))
        {
            return Some(path);
        }
    }
    None
}

fn parse_simple_yaml(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if !name.trim().eq_ignore_ascii_case(key) {
            continue;
        }
        let mut value = value.trim();
        if value.len() >= 2
            && ((value.starts_with('"') && value.ends_with('"'))
                || (value.starts_with('\'') && value.ends_with('\'')))
        {
            value = &value[1..value.len() - 1];
        }
        if !value.is_empty() {
            return Some(value.to_owned());
        }
    }
    None
}

fn character_name(root: &Path, manifest: &Manifest) -> String {
    if let Ok(text) = fs::read_to_string(root.join("character.txt")) {
        for line in text.lines() {
            if let Some((key, value)) = line.split_once('=')
                && key.trim().eq_ignore_ascii_case("name")
            {
                let value = value.trim();
                if !value.is_empty() {
                    return value.to_owned();
                }
            }
        }
    }
    if let Ok(text) = fs::read_to_string(root.join("character.yaml"))
        && let Some(value) = parse_simple_yaml(&text, "name")
    {
        return value;
    }
    if let Ok(entries) = fs::read_dir(root.join("StylePreset")) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json"))
                && let Ok(text) = fs::read_to_string(&path)
                && let Some(start) = text.find("\"SingerName\"")
            {
                let rest = &text[start + "\"SingerName\"".len()..];
                if let Some(rest) = rest.trim_start().strip_prefix(':')
                    && let Some(rest) = rest.trim_start().strip_prefix('"')
                    && let Some(end) = rest.find('"')
                {
                    return rest[..end].to_owned();
                }
            }
        }
    }
    let base = manifest.bank_name.replace('_', " ");
    let major = manifest
        .version
        .split('.')
        .next()
        .unwrap_or("7");
    format!("{base} (V{major})")
}

fn resolve_artwork(root: &Path, yaml: &str, key: &str, fallbacks: &[&str]) -> Option<PathBuf> {
    let candidates = parse_simple_yaml(yaml, key)
        .into_iter()
        .chain(fallbacks.iter().map(|name| (*name).to_owned()));
    for candidate in candidates {
        let path = Path::new(&candidate);
        let full = if path.is_absolute() {
            path.to_path_buf()
        } else {
            root.join(path)
        };
        if full.is_file() {
            return Some(full);
        }
    }
    None
}

fn manifest_language_ids(manifest: &Manifest) -> Vec<i32> {
    let mut ids = Vec::new();
    for id in [0, 1, 4] {
        if manifest.languages & (1 << id) != 0 {
            ids.push(id);
        }
    }
    if ids.is_empty() {
        ids.push(0);
    }
    ids
}

fn package_is_renderable(root: &Path, manifest: &Manifest) -> bool {
    let Some(voice_type) = manifest.voice_types.first() else {
        return false;
    };
    let timbre = root.join(format!("{}.vtb2", voice_type.timbre_model));
    let pitch = root.join(format!("{}.vpit", voice_type.pitch_model));
    timbre.is_file() && pitch.is_file()
}

impl VoiceBank {
    pub fn from_voice_path(voice_path: PathBuf) -> Option<Self> {
        let root = if voice_path.is_file() {
            voice_path.parent()?.to_path_buf()
        } else {
            voice_path
        };
        let manifest_path = manifest_file(&root)?;
        let manifest = Manifest::load(&root).ok()?;
        if !package_is_renderable(&root, &manifest) {
            return None;
        }
        let name = character_name(&root, &manifest);
        let yaml = fs::read_to_string(root.join("character.yaml")).unwrap_or_default();
        let profile = resolve_artwork(&root, &yaml, "image", &["icon.png"]);
        let portrait = resolve_artwork(
            &root,
            &yaml,
            "portrait",
            &["overlay.png", "standing.png", "banner.png", "portrait.png", "logo.png"],
        );
        let bank_id = manifest_path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| manifest.bank_name.clone());
        let language = language_label(
            manifest_language_ids(&manifest)
                .first()
                .copied()
                .unwrap_or(0),
        )
        .to_owned();
        Some(Self {
            voice_path: root.clone(),
            root,
            name,
            bank_id,
            language,
            profile,
            portrait,
        })
    }

    fn choice(&self, engine_id: &str) -> VoiceChoice {
        VoiceChoice {
            engine_id: engine_id.to_owned(),
            name: self.name.clone(),
            root_path: self.root.clone(),
            voice_path: self.voice_path.clone(),
            subtitle: "VOCALOID7 voicebank".into(),
            artwork_path: self.profile.clone().or_else(|| self.portrait.clone()),
            default_phonemizer: None,
        }
    }
}

fn collect_package_dirs(path: &Path, depth: usize, output: &mut Vec<PathBuf>) {
    if depth > 6 || output.len() >= 4096 {
        return;
    }
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    let kind = metadata.file_type();
    if kind.is_symlink() {
        return;
    }
    if !kind.is_dir() {
        return;
    }
    if manifest_file(path).is_some() {
        output.push(path.to_path_buf());
        return;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten().take(4097) {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if let Ok(kind) = entry.file_type()
            && kind.is_dir()
        {
            collect_package_dirs(&entry.path(), depth + 1, output);
        }
    }
}

fn install_time(path: &Path) -> std::time::SystemTime {
    path.metadata()
        .and_then(|metadata| metadata.modified())
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
}

pub fn scan_voice_banks(root: &Path) -> Vec<VoiceBank> {
    let mut dirs = Vec::new();
    if root.is_dir() {
        collect_package_dirs(root, 0, &mut dirs);
    }
    dirs.sort();
    dirs.dedup();
    let mut banks = dirs
        .into_iter()
        .filter_map(VoiceBank::from_voice_path)
        .collect::<Vec<_>>();
    banks.sort_by_key(|bank| install_time(&bank.root));
    banks
}

pub fn scan_voice_choices(
    root: &Path,
    progress: &mut VoiceProviderProgressCallback,
) -> std::result::Result<VoiceProviderScan, String> {
    let banks = scan_voice_banks(root);
    let total = banks.len();
    let voices = banks
        .into_iter()
        .enumerate()
        .map(|(index, bank)| {
            progress(VoiceProviderProgress {
                completed: index,
                total,
                stage: "Indexing VOCALOID7 voices".into(),
            });
            bank.choice(ENGINE_ID)
        })
        .collect();
    Ok(VoiceProviderScan {
        voices,
        warnings: Vec::new(),
    })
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackSettings {
    pub language: Option<String>,
    pub speaker: Option<i32>,
    pub voice_type: Option<String>,
}

pub fn language_id_from_name(name: &str) -> Option<i32> {
    let name = name.trim().to_ascii_lowercase();
    if name.is_empty() {
        return None;
    }
    if name.contains("japanese") || matches!(name.as_str(), "ja" | "jp") {
        Some(0)
    } else if name.contains("english") || name == "en" {
        Some(1)
    } else if name.contains("chinese")
        || name.contains("mandarin")
        || matches!(name.as_str(), "zh" | "zh-cn")
    {
        Some(4)
    } else {
        None
    }
}

pub fn language_label_name(language: &str) -> &'static str {
    match language_id_from_name(language) {
        Some(0) => "Japanese",
        Some(1) => "English",
        Some(4) => "Chinese",
        _ => "Voice language",
    }
}

pub fn voice_settings(path: &Path) -> Result<EngineVoiceSettings> {
    let manifest = Manifest::load(path).map_err(|error| anyhow::anyhow!(error.0))?;
    let languages = manifest_language_ids(&manifest)
        .into_iter()
        .map(|id| language_label(id).to_owned())
        .collect();
    let styles = manifest
        .voice_types
        .iter()
        .map(|voice_type| voice_type.name.clone())
        .collect();
    Ok(EngineVoiceSettings {
        languages,
        styles,
        voices: Vec::new(),
        model_version: None,
    })
}

pub fn describe_track_settings(
    settings: &TrackSettings,
    context: &EngineSettingsContext,
) -> Vec<EngineSetting> {
    let language_options = std::iter::once((None, "Auto".to_owned()))
        .chain(
            context
                .languages
                .iter()
                .map(|language| (Some(language.clone()), language_label_name(language).to_owned())),
        )
        .collect();
    let mut output = vec![EngineSetting {
        id: "v7.language".into(),
        label: "Language".into(),
        value: EngineSettingValue::Choice {
            selected: settings.language.clone(),
            options: language_options,
        },
        help: context
            .scan_pending
            .then(|| "Reading supported languages and styles from this voice…".into()),
        placeholder: None,
    }];
    if !context.styles.is_empty() {
        let style_options = std::iter::once((None, "Default".to_owned()))
            .chain(
                context
                    .styles
                    .iter()
                    .map(|name| (Some(name.clone()), name.clone())),
            )
            .collect();
        output.push(EngineSetting {
            id: "v7.voice_type".into(),
            label: "Style".into(),
            value: EngineSettingValue::Choice {
                selected: settings.voice_type.clone(),
                options: style_options,
            },
            help: None,
            placeholder: None,
        });
    }
    if !context.voices.is_empty() {
        let voice_options = std::iter::once((None, "Default".to_owned()))
            .chain(
                context
                    .voices
                    .iter()
                    .enumerate()
                    .map(|(row, label)| (Some(row.to_string()), label.clone())),
            )
            .collect();
        output.push(EngineSetting {
            id: "v7.speaker".into(),
            label: "Speaker".into(),
            value: EngineSettingValue::Choice {
                selected: settings.speaker.map(|row| row.to_string()),
                options: voice_options,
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
    value: EngineSettingValue,
) -> bool {
    match (id, value) {
        ("v7.language", EngineSettingValue::Choice { selected, .. }) => {
            if settings.language == selected {
                return false;
            }
            settings.language = selected;
        }
        ("v7.voice_type", EngineSettingValue::Choice { selected, .. }) => {
            if settings.voice_type == selected {
                return false;
            }
            settings.voice_type = selected;
        }
        ("v7.speaker", EngineSettingValue::Choice { selected, .. }) => {
            let speaker = match selected.as_deref() {
                Some(value) => match value.parse::<i32>() {
                    Ok(row) => Some(row),
                    Err(_) => return false,
                },
                None => None,
            };
            if settings.speaker == speaker {
                return false;
            }
            settings.speaker = speaker;
        }
        _ => return false,
    }
    true
}

fn is_render_entry(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let base = Path::new(&lower)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    matches!(
        base,
        "character.txt" | "character.yaml" | "character.yml"
    ) || lower.ends_with(".vtb2")
        || lower.ends_with(".vpit")
        || lower.ends_with(".vtmg")
        || lower.ends_with(".vmanifest")
        || lower.ends_with(".png")
        || lower.ends_with(".vsstyle")
        || (lower.ends_with(".txt") && base.starts_with("licenses_"))
        || (lower.contains("stylepreset") && lower.ends_with(".json"))
}

pub fn archive_is_v7(archive_path: &Path) -> bool {
    let Ok(file) = fs::File::open(archive_path) else {
        return false;
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return false;
    };
    (0..archive.len()).any(|index| {
        archive.by_index(index).is_ok_and(|entry| {
            Path::new(entry.name())
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("vmanifest"))
        })
    })
}

fn unpack_v7_zip(archive_path: &Path, destination: &Path) -> Result<Vec<PathBuf>> {
    ensure!(!destination.exists(), "destination already exists");
    fs::create_dir_all(destination)?;
    let result = (|| -> Result<Vec<PathBuf>> {
        let file = fs::File::open(archive_path).context("open VOCALOID7 voicebank ZIP")?;
        let mut archive = zip::ZipArchive::new(file).context("invalid VOCALOID7 voicebank ZIP")?;
        ensure!(
            archive.len() <= MAX_ARCHIVE_ENTRIES,
            "too many entries in VOCALOID7 voicebank ZIP"
        );
        let mut total_written = 0u64;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            if entry.is_dir() {
                continue;
            }
            let name = entry.name().to_owned();
            if !is_render_entry(&name) {
                continue;
            }
            let enclosed = entry
                .enclosed_name()
                .context("unsafe path in VOCALOID7 voicebank ZIP")?;
            ensure!(
                entry.size() <= MAX_ARCHIVE_ENTRY_BYTES,
                "VOCALOID7 voicebank entry exceeds size limit"
            );
            let mut bytes = Vec::with_capacity(entry.size().min(16 * 1024 * 1024) as usize);
            entry
                .by_ref()
                .take(MAX_ARCHIVE_ENTRY_BYTES + 1)
                .read_to_end(&mut bytes)?;
            ensure!(
                bytes.len() as u64 <= MAX_ARCHIVE_ENTRY_BYTES,
                "VOCALOID7 voicebank entry exceeds size limit"
            );
            total_written = total_written.saturating_add(bytes.len() as u64);
            ensure!(
                total_written <= MAX_ARCHIVE_TOTAL_BYTES,
                "VOCALOID7 voicebank archive exceeds total size limit"
            );
            let output = destination.join(&enclosed);
            if let Some(parent) = output.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&output, bytes)?;
        }
        let mut packages = Vec::new();
        collect_package_dirs(destination, 0, &mut packages);
        ensure!(!packages.is_empty(), "ZIP has no VOCALOID7 voicebank (.vmanifest)");
        Ok(packages)
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(destination);
    }
    result
}

fn unique_staging(banks_directory: &Path) -> PathBuf {
    loop {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = banks_directory.join(format!(".v7-import-{}-{nonce}", std::process::id()));
        if !path.exists() {
            return path;
        }
    }
}

fn safe_folder_name(stem: &str) -> String {
    let cleaned: String = stem
        .chars()
        .filter(|ch| {
            !ch.is_control()
                && !matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    if cleaned.is_empty() {
        "voicebank".into()
    } else {
        cleaned.to_owned()
    }
}

pub fn install_voice_archive_with_status(
    archive: &Path,
    banks_directory: &Path,
) -> Result<(Vec<VoiceBank>, bool)> {
    fs::create_dir_all(banks_directory).context("create VOCALOID7 voice directory")?;
    let staging = unique_staging(banks_directory);
    let result = (|| -> Result<(Vec<VoiceBank>, bool)> {
        let package_dirs =
            unpack_v7_zip(archive, &staging).context("unpack VOCALOID7 voicebank archive")?;
        let staged_banks = package_dirs
            .iter()
            .filter_map(|path| VoiceBank::from_voice_path(path.clone()))
            .collect::<Vec<_>>();
        ensure!(!staged_banks.is_empty(), "archive has no renderable VOCALOID7 voicebank");
        let existing = scan_voice_banks(banks_directory);
        if staged_banks
            .iter()
            .all(|bank| existing.iter().any(|present| present.bank_id == bank.bank_id))
        {
            let first = existing
                .into_iter()
                .find(|bank| bank.bank_id == staged_banks[0].bank_id)
                .context("installed VOCALOID7 voicebank disappeared")?;
            return Ok((vec![first], true));
        }
        let stem = archive
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "voicebank".into());
        let base = format!("v7-{}", safe_folder_name(&stem));
        let mut destination = banks_directory.join(&base);
        let mut suffix = 2;
        while destination.exists() {
            destination = banks_directory.join(format!("{base} ({suffix})"));
            suffix += 1;
        }
        fs::rename(&staging, &destination).context("install VOCALOID7 voicebank")?;
        let mut installed = scan_voice_banks(&destination);
        ensure!(!installed.is_empty(), "installed VOCALOID7 voicebank is not readable");
        installed.sort_by_key(|bank| bank.root.clone());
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
    progress: &mut VoiceProviderProgressCallback,
) -> std::result::Result<VoiceProviderInstall, String> {
    progress(VoiceProviderProgress {
        completed: 0,
        total: 1,
        stage: "Installing VOCALOID7 voicebank".into(),
    });
    let (banks, already_installed) = install_voice_archive_with_status(archive, banks_directory)
        .map_err(|error| format!("{error:#}"))?;
    let first = banks
        .first()
        .context("no VOCALOID7 voicebank installed")
        .map_err(|error| error.to_string())?;
    progress(VoiceProviderProgress {
        completed: 1,
        total: 1,
        stage: if already_installed {
            "VOCALOID7 voicebank already installed".into()
        } else {
            "VOCALOID7 voicebank installed".into()
        },
    });
    Ok(VoiceProviderInstall {
        voice: first.choice(ENGINE_ID),
        already_installed,
    })
}

// ---------------------------------------------------------------------------
// Phrase contract and engine runtime
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct PhraseNoteInput {
    pub lyric: String,
    pub manual_phones: Option<String>,
    pub start_seconds: f64,
    pub end_seconds: f64,
    pub silence_before_seconds: f64,
    pub pitch: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PhraseNote {
    pub lyric: String,
    pub manual_phones: Option<String>,
    pub seconds: f64,
    pub silence_before_seconds: f64,
    pub start_offset_seconds: f64,
    pub end_offset_seconds: f64,
    pub pitch: i32,
    pub language_id: i32,
}

#[derive(Clone, Debug)]
pub struct PreparedPhrase {
    pub language: String,
    pub notes: Vec<PhraseNote>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhraseTiming {
    pub start_seconds: f64,
    pub end_seconds: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhraseAudioOrigin {
    pub output_start_frame: u64,
    pub source_offset_frames: usize,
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
    end_frame
        .saturating_add((PHRASE_EDGE_SILENCE_SECONDS * f64::from(sample_rate)).round() as u64)
}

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
        let mut first = std::collections::hash_map::DefaultHasher::new();
        let mut second = std::collections::hash_map::DefaultHasher::new();
        domain.hash(&mut first);
        0x517c_c1b7_2722_0a95_u64.hash(&mut first);
        domain.hash(&mut second);
        0x9e37_79b9_7f4a_7c15_u64.hash(&mut second);
        Self { first, second }
    }
    fn put<T: Hash + ?Sized>(&mut self, value: &T) {
        value.hash(&mut self.first);
        value.hash(&mut self.second);
    }
    fn finish(self) -> PhraseCacheKey {
        PhraseCacheKey {
            first: self.first.finish(),
            second: self.second.finish(),
        }
    }
}

fn phrase_cache_key(notes: &[PhraseNote]) -> PhraseCacheKey {
    let mut hasher = PairHasher::new("v7-phrase-v1");
    hasher.put(&(notes.len() as u64));
    for note in notes {
        hasher.put(&note.lyric);
        hasher.put(&note.manual_phones);
        hasher.put(&note.seconds.to_bits());
        hasher.put(&note.silence_before_seconds.to_bits());
        hasher.put(&note.start_offset_seconds.to_bits());
        hasher.put(&note.end_offset_seconds.to_bits());
        hasher.put(&note.pitch);
        hasher.put(&note.language_id);
    }
    hasher.finish()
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
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            max_bytes: PHRASE_CACHE_BYTES,
            max_entries: PHRASE_CACHE_ENTRIES,
        }
    }
}

impl PhraseCache {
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

fn normalize_phrase_lyric(lyric: &str) -> String {
    let lyric = lyric.trim();
    if lyric.starts_with('+') {
        return lyric.to_owned();
    }
    if matches!(lyric, "-" | "–" | "—" | "－" | "ー" | "~" | "～") {
        return "+".to_owned();
    }
    if lyric.is_empty() || !lyric.chars().any(char::is_alphanumeric) {
        return "a".to_owned();
    }
    lyric.to_owned()
}

fn detect_phrase_language(
    supported: &[i32],
    default_language_id: i32,
    notes: &[PhraseNoteInput],
    preceding_notes: &[PhraseNoteInput],
) -> i32 {
    let candidates = supported
        .iter()
        .map(|id| language_label(*id))
        .collect::<Vec<_>>();
    let is_neutral = |lyric: &str| {
        let lyric = lyric.trim();
        lyric.starts_with('+')
            || matches!(lyric, "-" | "–" | "—" | "－" | "ー" | "~" | "～")
            || phonemizer::is_rest(0, None, lyric)
    };
    fn clue(note: &PhraseNoteInput) -> freeloid_g2p::language::LyricClue<'_> {
        freeloid_g2p::language::LyricClue {
            lyric: &note.lyric,
            phoneme: note.manual_phones.as_deref(),
            disabled: false,
        }
    }
    let phrase_has_lyrics = notes.iter().any(|note| {
        !is_neutral(&note.lyric)
            || note
                .manual_phones
                .as_deref()
                .is_some_and(|phones| !is_neutral(phones))
    });
    let mut clues: Vec<freeloid_g2p::language::LyricClue<'_>> = Vec::new();
    if !phrase_has_lyrics {
        let preceding = preceding_notes
            .iter()
            .rev()
            .filter(|note| !is_neutral(&note.lyric))
            .take(8)
            .collect::<Vec<_>>();
        clues.extend(preceding.into_iter().rev().map(clue));
    }
    clues.extend(notes.iter().map(clue));
    let detected = freeloid_g2p::language::detect_language(
        &clues,
        &candidates,
        None,
        is_neutral,
        |lyric, language| {
            language_id_from_name(language)
                .is_some_and(|id| g2p::assign(lyric, None, id, &[false]).is_ok())
        },
    );
    detected
        .and_then(language_id_from_name)
        .unwrap_or(default_language_id)
}

#[derive(Clone, Debug)]
struct EngineCacheKey {
    path: PathBuf,
    voice_type: String,
    speaker: Option<i32>,
    native_language: i32,
}

impl PartialEq for EngineCacheKey {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
            && self.voice_type == other.voice_type
            && self.speaker == other.speaker
            && self.native_language == other.native_language
    }
}
impl Eq for EngineCacheKey {}
impl Hash for EngineCacheKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.path.hash(state);
        self.voice_type.hash(state);
        self.speaker.hash(state);
        self.native_language.hash(state);
    }
}

pub struct V7Engine {
    directory: PathBuf,
    manifest: Manifest,
    options: VoiceOptions,
    default_language_id: i32,
    default_language: String,
    voice: Arc<Voice>,
    phrase_cache: Mutex<PhraseCache>,
}

impl V7Engine {
    pub fn load(path: &Path) -> Result<Self> {
        Self::load_with_options(path, &VoiceOptions::default())
    }

    pub fn load_with_options(path: &Path, options: &VoiceOptions) -> Result<Self> {
        let manifest = Manifest::load(path).map_err(|error| anyhow::anyhow!(error.0))?;
        let voice = Voice::new(path, options).map_err(|error| anyhow::anyhow!(error.0))?;
        let supported = manifest_language_ids(&manifest);
        let default_language_id = if supported.contains(&0) {
            0
        } else {
            *supported.first().unwrap_or(&0)
        };
        Ok(Self {
            directory: path.to_path_buf(),
            manifest,
            options: options.clone(),
            default_language_id,
            default_language: language_label(default_language_id).to_owned(),
            voice: Arc::new(voice),
            phrase_cache: Mutex::new(PhraseCache::default()),
        })
    }

    pub fn sample_rate(&self) -> u32 {
        SAMPLE_RATE
    }

    pub fn language(&self) -> &str {
        &self.default_language
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn speakers(&self) -> Result<Vec<String>> {
        self.voice.speakers().map_err(|error| anyhow::anyhow!(error.0))
    }

    pub fn prepare_phrase(&self, notes: &[PhraseNoteInput]) -> Result<PreparedPhrase> {
        self.prepare_phrase_with_language(notes, &[], Some(&self.default_language))
    }

    pub fn prepare_phrase_with_language(
        &self,
        notes: &[PhraseNoteInput],
        preceding_notes: &[PhraseNoteInput],
        selected_language: Option<&str>,
    ) -> Result<PreparedPhrase> {
        ensure!(!notes.is_empty(), "VOCALOID7 phrase has no notes");
        let supported = manifest_language_ids(&self.manifest);
        let language_id = if let Some(name) = selected_language {
            let id = language_id_from_name(name)
                .ok_or_else(|| anyhow::anyhow!("Unknown VOCALOID7 language: {name}"))?;
            ensure!(
                supported.contains(&id),
                "VOCALOID7 voice does not support language {name:?}"
            );
            id
        } else {
            detect_phrase_language(
                &supported,
                self.default_language_id,
                notes,
                preceding_notes,
            )
        };
        let language = language_label(language_id).to_owned();
        let first_start = notes[0].start_seconds;
        let mut prepared = Vec::with_capacity(notes.len());
        let mut warnings = Vec::new();
        for (index, note) in notes.iter().enumerate() {
            ensure!(
                note.start_seconds.is_finite()
                    && note.end_seconds.is_finite()
                    && note.end_seconds > note.start_seconds
                    && note.silence_before_seconds.is_finite()
                    && note.silence_before_seconds >= 0.0,
                "VOCALOID7 note {} has invalid tempo-mapped timing",
                index
            );
            ensure!(
                (0..=127).contains(&note.pitch),
                "VOCALOID7 note {} pitch must be 0-127",
                index
            );
            ensure!(
                note.start_seconds + 1e-9 >= first_start,
                "VOCALOID7 phrase notes must be ordered by start time"
            );
            let lyric = note.lyric.trim();
            let lyric = if lyric.is_empty() {
                if index == 0 {
                    warnings.push("empty lyric rendered as 'a'".to_owned());
                }
                "a".to_owned()
            } else {
                normalize_phrase_lyric(lyric)
            };
            let manual_phones = note
                .manual_phones
                .as_deref()
                .map(str::trim)
                .filter(|phones| !phones.is_empty())
                .map(str::to_owned);
            prepared.push(PhraseNote {
                lyric,
                manual_phones,
                seconds: note.end_seconds - note.start_seconds,
                silence_before_seconds: note.silence_before_seconds,
                start_offset_seconds: note.start_seconds - first_start,
                end_offset_seconds: note.end_seconds - first_start,
                pitch: note.pitch,
                language_id,
            });
        }
        Ok(PreparedPhrase {
            language,
            notes: prepared,
            warnings,
        })
    }

    fn score_for_phrase(&self, notes: &[PhraseNote]) -> Score {
        let tempo_bpm = 60.0 * TICKS_PER_SECOND / 480.0;
        let language_id = notes
            .first()
            .map(|note| note.language_id)
            .unwrap_or(self.default_language_id);
        let mut score = Score {
            tempo_bpm,
            language_id,
            take: 0,
            ..Score::default()
        };
        let mut previous_end_tick = 0i64;
        for note in notes {
            let start_seconds = PHRASE_EDGE_SILENCE_SECONDS + note.start_offset_seconds;
            let end_seconds = PHRASE_EDGE_SILENCE_SECONDS + note.end_offset_seconds;
            let mut start_tick = (start_seconds * TICKS_PER_SECOND).round() as i64;
            let mut end_tick = (end_seconds * TICKS_PER_SECOND).round() as i64;
            start_tick = start_tick.max(previous_end_tick).max(0);
            if end_tick <= start_tick {
                end_tick = start_tick + 1;
            }
            previous_end_tick = end_tick;
            let mut score_note = ScoreNote {
                start_tick,
                duration_tick: end_tick - start_tick,
                pitch: note.pitch.clamp(0, 127),
                language_id: Some(note.language_id),
                ..ScoreNote::default()
            };
            if let Some(phones) = &note.manual_phones {
                score_note.phonemes = phones.clone();
            } else {
                score_note.lyric = note.lyric.clone();
            }
            score.notes.push(score_note);
        }
        score
    }

    pub fn render_phrase(&self, notes: &[PhraseNote]) -> Result<Arc<[f32]>> {
        ensure!(!notes.is_empty(), "VOCALOID7 phrase has no notes");
        let mut score = self.score_for_phrase(notes);
        phonemizer::phonemize_score(&mut score, "")
            .map_err(|error| anyhow::anyhow!(error.0))?;
        if score.notes.is_empty() {
            let last_end = notes
                .last()
                .map(|note| note.end_offset_seconds + PHRASE_EDGE_SILENCE_SECONDS)
                .unwrap_or(PHRASE_EDGE_SILENCE_SECONDS)
                .max(0.0);
            let frames = (last_end * SAMPLE_RATE as f64).round() as usize;
            return Ok(vec![0.0f32; frames].into());
        }
        let RenderResult { samples, .. } = self
            .voice
            .render(&score)
            .map_err(|error| anyhow::anyhow!(error.0))?;
        let preroll = (PREROLL_SECONDS * SAMPLE_RATE as f64).round() as usize;
        ensure!(
            samples.len() > preroll,
            "VOCALOID7 produced too few samples"
        );
        Ok(Arc::from(&samples[preroll..]))
    }

    pub fn render_phrase_cached(&self, notes: &[PhraseNote]) -> Result<PhraseRender> {
        let key = phrase_cache_key(notes);
        {
            let mut cache = self
                .phrase_cache
                .lock()
                .map_err(|_| anyhow::anyhow!("VOCALOID7 phrase cache is unavailable"))?;
            if let Some(samples) = cache.get(&key) {
                return Ok(PhraseRender {
                    samples,
                    generated: false,
                });
            }
        }
        let samples = self.render_phrase(notes)?;
        let mut cache = self
            .phrase_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("VOCALOID7 phrase cache is unavailable"))?;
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

    pub fn cached_phrase(&self, notes: &[PhraseNote]) -> Result<Option<Arc<[f32]>>> {
        let key = phrase_cache_key(notes);
        let mut cache = self
            .phrase_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("VOCALOID7 phrase cache is unavailable"))?;
        Ok(cache.get(&key))
    }

    pub fn render_live_phrase(&self, notes: &[PhraseNote]) -> Result<LivePhraseRender> {
        let phrase = self.render_phrase_cached(notes)?;
        Ok(LivePhraseRender {
            samples: phrase.samples,
            sample_rate: SAMPLE_RATE,
            generated: phrase.generated,
        })
    }
}

#[derive(Default)]
struct EngineCache {
    entries: HashMap<EngineCacheKey, (u64, Arc<V7Engine>)>,
    order: VecDeque<EngineCacheKey>,
}

fn engine_cache() -> &'static Mutex<EngineCache> {
    static CACHE: OnceLock<Mutex<EngineCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(EngineCache::default()))
}

fn file_stamp(hasher: &mut std::collections::hash_map::DefaultHasher, path: &Path) {
    path.hash(hasher);
    match fs::metadata(path) {
        Ok(metadata) => {
            metadata.len().hash(hasher);
            metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|time| time.as_nanos())
                .hash(hasher);
        }
        Err(_) => 0u64.hash(hasher),
    }
}

fn voice_model_stamp(path: &Path, options: &VoiceOptions) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    "v7-voice-stamp".hash(&mut hasher);
    options.voice_type.hash(&mut hasher);
    options.speaker.hash(&mut hasher);
    options.native_language.hash(&mut hasher);
    if let Some(manifest_path) = manifest_file(path) {
        file_stamp(&mut hasher, &manifest_path);
        if let Ok(manifest) = Manifest::load(path) {
            for voice_type in &manifest.voice_types {
                file_stamp(&mut hasher, &path.join(format!("{}.vtb2", voice_type.timbre_model)));
                file_stamp(&mut hasher, &path.join(format!("{}.vpit", voice_type.pitch_model)));
                file_stamp(&mut hasher, &path.join(format!("{}.vtmg", voice_type.timing_model)));
            }
        }
    }
    if let Some(env) = std::env::var_os("VOCALOID7_VTMG") {
        file_stamp(&mut hasher, Path::new(&env));
    }
    hasher.finish()
}

fn touch_engine_cache(cache: &mut EngineCache, key: &EngineCacheKey) {
    cache.order.retain(|entry| entry != key);
    cache.order.push_back(key.clone());
}

pub fn load_cached(path: &Path) -> Result<Arc<V7Engine>> {
    load_cached_with_options(path, &VoiceOptions::default())
}

pub fn load_cached_with_speaker(path: &Path, speaker: Option<i32>) -> Result<Arc<V7Engine>> {
    let options = VoiceOptions {
        speaker,
        ..VoiceOptions::default()
    };
    load_cached_with_options(path, &options)
}

pub fn load_cached_with_options(path: &Path, options: &VoiceOptions) -> Result<Arc<V7Engine>> {
    let key = EngineCacheKey {
        path: path.to_path_buf(),
        voice_type: options.voice_type.clone(),
        speaker: options.speaker,
        native_language: options.native_language,
    };
    let stamp = voice_model_stamp(path, options);
    {
        let mut cache = engine_cache()
            .lock()
            .map_err(|_| anyhow::anyhow!("VOCALOID7 model cache is unavailable"))?;
        if let Some((cached_stamp, engine)) = cache.entries.get(&key)
            && *cached_stamp == stamp
        {
            let engine = Arc::clone(engine);
            touch_engine_cache(&mut cache, &key);
            return Ok(engine);
        }
        if cache.entries.remove(&key).is_some() {
            cache.order.retain(|entry| entry != &key);
        }
    }
    let engine = Arc::new(
        V7Engine::load_with_options(path, options).context("load VOCALOID7 voice")?,
    );
    let mut cache = engine_cache()
        .lock()
        .map_err(|_| anyhow::anyhow!("VOCALOID7 model cache is unavailable"))?;
    if let Some((cached_stamp, existing)) = cache.entries.get(&key)
        && *cached_stamp == stamp
    {
        let existing = Arc::clone(existing);
        touch_engine_cache(&mut cache, &key);
        return Ok(existing);
    }
    cache.entries.insert(key.clone(), (stamp, engine.clone()));
    touch_engine_cache(&mut cache, &key);
    while cache.entries.len() > ENGINE_CACHE_ENTRIES {
        let Some(oldest) = cache.order.pop_front() else {
            break;
        };
        cache.entries.remove(&oldest);
    }
    Ok(engine)
}

/// Parses, phonemizes and renders a score JSON with a VOCALOID7 voicebank.
pub fn render_score_text(
    voicebank: &Path,
    score_text: &str,
    options: &VoiceOptions,
) -> Result<RenderResult> {
    let mut score = score::parse_score_text(score_text).map_err(|error| anyhow::anyhow!(error.0))?;
    score::validate_score(&score, false).map_err(|error| anyhow::anyhow!(error.0))?;
    phonemizer::phonemize_score(&mut score, "").map_err(|error| anyhow::anyhow!(error.0))?;
    let voice = Voice::new(voicebank, options).map_err(|error| anyhow::anyhow!(error.0))?;
    voice.render(&score).map_err(|error| anyhow::anyhow!(error.0))
}

/// Returns automatic phoneme positions for a score JSON.
pub fn phoneme_positions_text(
    voicebank: &Path,
    score_text: &str,
    options: &VoiceOptions,
) -> Result<Vec<Vec<i32>>> {
    let mut score = score::parse_score_text(score_text).map_err(|error| anyhow::anyhow!(error.0))?;
    score::validate_score(&score, false).map_err(|error| anyhow::anyhow!(error.0))?;
    phonemizer::phonemize_score(&mut score, "").map_err(|error| anyhow::anyhow!(error.0))?;
    let voice = Voice::new(voicebank, options).map_err(|error| anyhow::anyhow!(error.0))?;
    voice
        .phoneme_positions(&score)
        .map_err(|error| anyhow::anyhow!(error.0))
}

pub fn render_keyboard_preview(
    request: &KeyboardPreviewRequest,
) -> std::result::Result<KeyboardReference, String> {
    render_keyboard_preview_inner(request).map_err(|error| format!("{error:#}"))
}

fn render_keyboard_preview_inner(request: &KeyboardPreviewRequest) -> Result<KeyboardReference> {
    ensure!((0..=127).contains(&request.tone), "preview tone must be 0-127");
    let speaker = match request.speaker.as_deref() {
        Some(value) if !value.trim().is_empty() => Some(
            value
                .trim()
                .parse::<i32>()
                .map_err(|_| anyhow::anyhow!("invalid VOCALOID7 speaker row {value:?}"))?,
        ),
        _ => None,
    };
    let options = VoiceOptions {
        voice_type: request.voice_color.clone().unwrap_or_default(),
        speaker,
        ..VoiceOptions::default()
    };
    let engine = load_cached_with_options(&request.voicebank_path, &options)?;
    let input = PhraseNoteInput {
        lyric: "a".into(),
        manual_phones: None,
        start_seconds: 0.0,
        end_seconds: 0.8,
        silence_before_seconds: 0.0,
        pitch: request.tone,
    };
    let prepared = match request.language.as_deref() {
        Some(language) if !language.trim().is_empty() => {
            engine.prepare_phrase_with_language(&[input], &[], Some(language))?
        }
        _ => engine.prepare_phrase(&[input])?,
    };
    let samples = engine.render_phrase(&prepared.notes)?;
    let start = (PHRASE_EDGE_SILENCE_SECONDS * SAMPLE_RATE as f64).round() as usize;
    let end = (start + (1.05 * SAMPLE_RATE as f64).round() as usize).min(samples.len());
    ensure!(start < end, "VOCALOID7 keyboard preview rendered no audio");
    Ok(KeyboardReference {
        samples: samples[start..end].to_vec(),
        sample_rate: SAMPLE_RATE,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::score::{Controller, ControllerEvent};
    use crate::types::{AiNoteExpression, NoteVibrato};

    #[test]
    fn phrase_ranges_split_at_gap_and_duration_limits() {
        let notes = [
            PhraseTiming { start_seconds: 0.0, end_seconds: 10.0 },
            PhraseTiming { start_seconds: 10.1, end_seconds: 20.0 },
            PhraseTiming { start_seconds: 20.1, end_seconds: 29.9 },
            PhraseTiming { start_seconds: 30.3, end_seconds: 31.0 },
        ];
        assert_eq!(phrase_ranges(&notes), [0..3, 3..4]);
    }

    #[test]
    fn phrase_audio_origin_matches_v6_contract() {
        assert_eq!(
            phrase_audio_origin(150.0, 1000, 2000),
            PhraseAudioOrigin { output_start_frame: 50, source_offset_frames: 0 }
        );
        assert_eq!(
            phrase_audio_origin(50.0, 1000, 2000),
            PhraseAudioOrigin { output_start_frame: 0, source_offset_frames: 100 }
        );
    }

    #[test]
    fn manifest_and_vibrato_defaults() {
        let manifest = Manifest::parse(
            "Format=\"vocaloid/7/voice-bank-manifest.v1\"\n[[VoiceBank]]\nBankName=\"Test\"\nVersion=\"7.0.0\"\nLanguages=19\n[[VoiceType]]\nVoiceTypeName=\"Normal\"\nNModelName=\"Test\"\nPIdx=27\nTModelName=\"../../Model/VOCALOID7\"\nParamDyn=4\nParamExp=45\n[[/VoiceType]]\n[[/VoiceBank]]",
        )
        .unwrap();
        assert_eq!(manifest.bank_name, "Test");
        assert_eq!(manifest.languages, 19);
        assert_eq!(manifest.voice_types.len(), 1);
        let v = &manifest.voice_types[0];
        assert_eq!(v.pitch_row, 27);
        assert_eq!(v.param_dyn, 4.0);
        assert_eq!(v.param_exp, 45);
        let vibrato = NoteVibrato::default();
        assert_eq!(vibrato.depth, 64);
        assert_eq!(vibrato.rate, 64);
    }

    #[test]
    fn score_validation_and_build_notes() {
        let mut score = score::parse_score_text(
            r#"{"tempoBpm": 120, "languageId": 0, "take": 3, "notes": [
                {"startTick": 0, "durationTick": 480, "pitch": 60, "phonemes": "k a"},
                {"startTick": 480, "durationTick": 480, "pitch": 62, "phonemes": "a", "vibrato": {"depth": 80, "beginRate": 50}},
                {"startTick": 1440, "durationTick": 480, "pitch": 64, "phonemes": "s a", "aiParams": {"vibratoLeadingDepth": 0.8}}]}"#,
        )
        .unwrap();
        score::validate_score(&score, true).unwrap();
        assert_eq!(score.take, 3);
        let built = score::build_notes(&score, 60.0 / (120.0 * 480.0)).unwrap();
        assert_eq!(built.notes.len(), 6);
        assert!(built.notes[0].rest() && built.notes[3].rest() && built.notes[5].rest());
        assert!(built.notes[1].vibrato.untouched);
        assert_eq!(built.notes[1].vibrato.depth, 64);
        assert!(!built.notes[2].vibrato.untouched);
        assert_eq!(built.notes[2].vibrato.depth, 80);
        assert_eq!(built.notes[2].vibrato.begin_rate, 50);
        assert!(!built.notes[4].vibrato.untouched);
        assert!((built.notes[1].start - 0.5).abs() < 1e-12);
        assert!((built.notes[4].start - 2.0).abs() < 1e-12);

        score.take = 5;
        assert!(score::validate_score(&score, true).is_err());
        score.take = 0;
        score.controllers = Some(vec![Controller {
            name: "S5Attack".into(),
            events: vec![ControllerEvent { tick: 0, value: 10 }],
        }]);
        assert!(score::validate_score(&score, true).is_err());
    }

    #[test]
    fn frame_driver_controls_and_vibrato() {
        assert_eq!(frame_driver::control(50, 0, 0.0), 0.0);
        assert!((frame_driver::control(50, 45 * 60 - 3000, 0.0) + 0.1).abs() < 1e-6);
        assert_eq!(frame_driver::dynamics_gain(64, 0.0), 1.0);
        let mut n = 400usize;
        let mut residual = vec![0.0f32; n];
        let flat = vec![0.0f32; n];
        for i in 100..n {
            residual[i] = 30.0f32 * (((i - 100) as f32) * 6.2831855f32 / 36.0f32).sin();
        }
        let neutral = AiNoteExpression::default();
        let mut kept = flat.clone();
        vsm_pitch::add_vibrato(&mut kept, &residual, &NoteVibrato::default(), 1.0, &neutral);
        assert!(kept[..100].iter().all(|&v| v == 0.0));
        let peak = kept[100..300].iter().fold(0.0f32, |a, &b| a.max(b.abs()));
        assert!(peak > 20.0 && peak < 45.0);
        let mut halved = flat.clone();
        vsm_pitch::add_vibrato(&mut halved, &residual, &NoteVibrato::default(), 0.5, &neutral);
        let half_peak = halved[100..300].iter().fold(0.0f32, |a, &b| a.max(b.abs()));
        assert!((half_peak - peak * 0.5).abs() < 1.0);
        let mut none = flat.clone();
        vsm_pitch::add_vibrato(&mut none, &flat, &NoteVibrato::default(), 1.0, &neutral);
        assert!(none.iter().all(|&v| v == 0.0));
        let mut edited = flat.clone();
        let edited_vibrato = NoteVibrato { depth: 64, rate: 64, begin_rate: 50, ai: true, untouched: false };
        vsm_pitch::add_vibrato(&mut edited, &flat, &edited_vibrato, 1.0, &neutral);
        assert_eq!(edited[100], 0.0);
    }

    #[test]
    fn vtmg_synthetic_matches_reference() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../openv7-src/OpenV7/tests/data/vtmg");
        let Ok(raw) = fs::read(dir.join("timing-synthetic-scratch.vtmg")) else {
            return;
        };
        let model = vtmg_model::VtmgModel::from_container(&raw).unwrap();
        let features_raw = fs::read(dir.join("vtmg-input.bin")).unwrap();
        let features: Vec<f32> = features_raw
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        let native_raw = fs::read(dir.join("vtmg-scratch-output.bin")).unwrap();
        let native: Vec<f32> = native_raw
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        let frames = (features.len() / 82) as i32;
        let predicted = model.forward(&features, frames, 0).unwrap();
        assert_eq!(predicted.len(), (frames as usize - 6) * 3);
        let mut max_error = 0.0f32;
        for f in 0..(frames as usize - 6) {
            for c in 0..3 {
                max_error = max_error
                    .max((predicted[f * 3 + c] - native[(f + 3) * 3 + c]).abs());
            }
        }
        assert!(max_error < 2e-6, "vtmg error {max_error}");
    }

    #[test]
    fn clean_converted_zip_imports_and_reports_settings() {
        let archive = PathBuf::from("/mnt/IRRing/voicedb/V7_clean/AI_Megpoid_V7.zip");
        if !archive.is_file() {
            return;
        }
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/work")
            .join(format!("v7-clean-import-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        assert!(archive_is_v7(&archive));
        let banks_dir = root.join("voicebanks");
        let (banks, already) = install_voice_archive_with_status(&archive, &banks_dir).unwrap();
        assert!(!already);
        assert_eq!(banks.len(), 1);
        assert_eq!(banks[0].name, "AI Megpoid (V7)");
        let settings = voice_settings(&banks[0].voice_path).unwrap();
        assert!(settings.languages.contains(&"japanese".to_owned()));
        assert!(settings.styles.contains(&"Native".to_owned()));
        assert!(settings.styles.contains(&"Whisper".to_owned()));
        assert!(banks[0].root.join("VOCALOID7.vtmg").is_file());
        let engine = V7Engine::load(&banks[0].voice_path).unwrap();
        assert!(!engine.speakers().unwrap().is_empty());
        let rendered = render_score_text(
            &banks[0].voice_path,
            r#"{"tempoBpm": 120, "languageId": 0, "notes": [{"startTick": 0, "durationTick": 480, "pitch": 64, "lyric": "ら"}]}"#,
            &VoiceOptions::default(),
        )
        .unwrap();
        let peak = rendered.samples.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
        assert!(peak > 0.001, "VOCALOID7 render is silent");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn archive_is_v7_detects_manifest() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/work")
            .join(format!("v7-archive-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let path = root.join("test.zip");
        let file = fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file("TEST_V7.0/BEAF.vmanifest", zip::write::SimpleFileOptions::default()).unwrap();
        use std::io::Write;
        zip.write_all(b"Format=\"vocaloid/7/voice-bank-manifest.v1\"").unwrap();
        zip.finish().unwrap();
        assert!(archive_is_v7(&path));
        let _ = fs::remove_dir_all(&root);
    }
}
