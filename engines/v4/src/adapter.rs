//! Freeloid adapter for the VOCALOID4 (DSE4) synthesis core.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context as _, Result, bail, ensure};
use freeloid_engine_api::{
    EngineSetting, EngineSettingValue, EngineSettingsContext, EngineVoiceSettings,
    KeyboardPreviewRequest, KeyboardReference, VoiceChoice, VoiceProviderInstall,
    VoiceProviderProgress, VoiceProviderProgressCallback, VoiceProviderScan,
};
use serde::Deserialize;

use crate::breath::{BreathLibrary, breath_variation, fit_to_length};
use crate::formats::ddi_vbank::DdiBank;
use crate::render::events::{build_native_events_flat, make_plan_note, pitch_double_flags};
use crate::render::levels::{build_native_level_curve, scale_from_level};
use crate::render::phonemes::{kana_rows, kana_rows_known};
use crate::render::pitch::build_native_pitch_curve_styled_t_flags;
use crate::render::playback::Caches;
use crate::render::style::DseStyle;
use crate::render::track::render_track;
use crate::render::vibrato::{VibNote, build_vibrato_curve};

/// Engine identifier used by Freeloid's engine registry.
pub const ENGINE_ID: &str = "v4";
/// User-visible engine name.
pub const ENGINE_NAME: &str = "VOCALOID4";
/// Native sample rate of the synthesis runtime.
pub const SAMPLE_RATE: u32 = 44_100;

/// Leading/trailing phrase edge silence shared with the editor phrase contract.
pub const PHRASE_EDGE_SILENCE_SECONDS: f64 = 0.1;
const PHRASE_MAX_GAP_SECONDS: f64 = 0.2;
const PHRASE_MAX_DURATION_SECONDS: f64 = 30.0;
const BLOCK_SEC: f64 = 256.0 / 44_100.0;
const PHRASE_CACHE_BYTES: usize = 128 * 1024 * 1024;
const PHRASE_CACHE_ENTRIES: usize = 128;
const ENGINE_CACHE_ENTRIES: usize = 8;

const MAX_ARCHIVE_ENTRIES: usize = 4096;
const MAX_ARCHIVE_ENTRY_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const MAX_ARCHIVE_TOTAL_BYTES: u64 = 16 * 1024 * 1024 * 1024;
const MANIFEST_FILE: &str = "voicebank.json";
const MANIFEST_FORMAT: &str = "vocaloid4-voicebank";
const MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Default, Deserialize)]
struct Manifest {
    #[serde(default)]
    format: String,
    #[serde(default)]
    format_version: u32,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    ddb: Option<String>,
    #[serde(default)]
    ddi: Option<String>,
    #[serde(default)]
    vvd: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    portrait: Option<String>,
}

// ---------------------------------------------------------------------------
// Voicebank metadata and catalog
// ---------------------------------------------------------------------------

/// An installed VOCALOID4 voicebank (usually installed from a converter ZIP).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceBank {
    /// Installed bank root containing `voicebank.json` (or the DDB/DDI files).
    pub root: PathBuf,
    /// Path handed back to the engine when rendering this voice (the `.ddb`).
    pub voice_path: PathBuf,
    pub ddb_path: PathBuf,
    pub ddi_path: PathBuf,
    pub name: String,
    pub bank_id: String,
    pub folder: String,
    /// Square icon shown in the voice picker.
    pub profile: Option<PathBuf>,
    /// Portrait shown in the editor.
    pub portrait: Option<PathBuf>,
}

impl VoiceBank {
    pub fn from_voice_path(voice_path: PathBuf) -> Option<Self> {
        let voice_path = if voice_path.is_absolute() {
            voice_path
        } else {
            std::env::current_dir().ok()?.join(voice_path)
        };
        if voice_path.is_dir() {
            return find_bank_in_dir(&voice_path, 0);
        }
        let dir = voice_path.parent()?.to_path_buf();
        // Prefer the nearest enclosing voicebank.json.
        let mut candidate = Some(dir.as_path());
        for _ in 0..6 {
            let Some(current) = candidate else { break };
            if current.join(MANIFEST_FILE).is_file()
                && let Ok(bank) = bank_from_manifest_dir(current)
                && (voice_path.starts_with(&bank.root) || bank.root.starts_with(&voice_path))
            {
                return Some(bank);
            }
            candidate = current.parent();
        }
        bank_from_sibling_files(&dir, Some(&voice_path))
    }

    pub fn choice(&self, engine_id: &str) -> VoiceChoice {
        VoiceChoice {
            engine_id: engine_id.to_owned(),
            name: self.name.clone(),
            root_path: self.root.clone(),
            voice_path: self.voice_path.clone(),
            subtitle: if self.folder.is_empty() {
                "VOCALOID4 voicebank".to_owned()
            } else {
                self.folder.clone()
            },
            artwork_path: self.portrait.clone().or_else(|| self.profile.clone()),
            default_phonemizer: None,
        }
    }
}

fn safe_relative_path(dir: &Path, rel: &str) -> Option<PathBuf> {
    let rel = rel.trim().replace('\\', "/");
    if rel.is_empty() || rel.starts_with('/') {
        return None;
    }
    let mut out = dir.to_path_buf();
    for part in rel.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') {
            return None;
        }
        out.push(part);
    }
    (out != dir).then_some(out)
}

fn is_image_entry(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    matches!(
        ext,
        "bmp" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "tif" | "tiff" | "ico"
    )
}

fn decode_vvd_meta(path: &Path) -> (Option<String>, Option<String>) {
    let Ok(bytes) = fs::read(path) else {
        return (None, None);
    };
    let decoded: Vec<u8> = bytes.into_iter().map(|byte| byte ^ 0x1a).collect();
    let Ok(text) = String::from_utf8(decoded) else {
        return (None, None);
    };
    let field = |key: &str| -> Option<String> {
        let marker = format!("\"{key}\":=:\"");
        let start = text.find(&marker)? + marker.len();
        let end = text[start..].find('"')?;
        let value = text[start..start + end].trim();
        (!value.is_empty()).then(|| value.to_owned())
    };
    (field("VOICENAME"), field("VOICEIDSTR"))
}

fn find_bank_files(
    dir: &Path,
    preferred: Option<&Path>,
) -> Option<(PathBuf, PathBuf, Option<PathBuf>, String)> {
    let mut ddbs = Vec::new();
    let mut ddis = HashMap::new();
    let mut vvds = HashMap::new();
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase);
        let stem = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_ascii_lowercase());
        match ext.as_deref() {
            Some("ddb") => ddbs.push(path),
            Some("ddi") => {
                if let Some(stem) = stem {
                    ddis.insert(stem, path);
                }
            }
            Some("vvd") => {
                if let Some(stem) = stem {
                    vvds.insert(stem, path);
                }
            }
            _ => {}
        }
    }
    ddbs.sort();
    let ddb_path = preferred
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ddb"))
        })
        .map(Path::to_path_buf)
        .or_else(|| ddbs.first().cloned())?;
    let stem = ddb_path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_ascii_lowercase())?;
    let ddi_path = preferred
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ddi"))
        })
        .map(Path::to_path_buf)
        .or_else(|| ddis.get(&stem).cloned())
        .or_else(|| {
            if ddis.len() == 1 {
                ddis.values().next().cloned()
            } else {
                None
            }
        })?;
    let vvd_path = preferred
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("vvd"))
        })
        .map(Path::to_path_buf)
        .or_else(|| vvds.get(&stem).cloned())
        .or_else(|| {
            if vvds.len() == 1 {
                vvds.values().next().cloned()
            } else {
                None
            }
        });
    Some((ddb_path, ddi_path, vvd_path, stem))
}

fn find_fallback_art(dir: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    let mut icon = None;
    let mut portrait = None;
    let Ok(entries) = fs::read_dir(dir) else {
        return (None, None);
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !is_image_entry(name) {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if icon.is_none()
            && (lower.contains("icon") || lower.contains("logo") || lower.contains("avatar"))
        {
            icon = Some(path.clone());
        }
        if portrait.is_none()
            && (lower.contains("portrait")
                || lower.contains("standing")
                || lower.contains("character")
                || lower.contains("wizard"))
        {
            portrait = Some(path.clone());
        }
    }
    if portrait.is_none() && icon.is_some() {
        portrait = icon.clone();
    }
    if icon.is_none() && portrait.is_some() {
        icon = portrait.clone();
    }
    (icon, portrait)
}

fn load_manifest(dir: &Path) -> Result<Manifest> {
    let path = dir.join(MANIFEST_FILE);
    let text = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let manifest: Manifest =
        serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
    ensure!(
        manifest.format == MANIFEST_FORMAT,
        "unsupported voicebank format {:?}",
        manifest.format
    );
    ensure!(
        manifest.format_version <= MANIFEST_VERSION,
        "unsupported voicebank format version {}",
        manifest.format_version
    );
    Ok(manifest)
}

fn parse_manifest(dir: &Path) -> Result<(Manifest, PathBuf, PathBuf, Option<PathBuf>)> {
    let manifest = load_manifest(dir)?;
    let ddb_rel = manifest
        .ddb
        .as_deref()
        .and_then(|rel| safe_relative_path(dir, rel))
        .filter(|path| path.is_file());
    let ddi_rel = manifest
        .ddi
        .as_deref()
        .and_then(|rel| safe_relative_path(dir, rel))
        .filter(|path| path.is_file());
    let vvd_rel = manifest
        .vvd
        .as_deref()
        .and_then(|rel| safe_relative_path(dir, rel))
        .filter(|path| path.is_file());
    let (ddb_path, ddi_path, found_vvd, _stem) = match (ddb_rel, ddi_rel) {
        (Some(ddb), Some(ddi)) => {
            let vvd = vvd_rel.clone().or_else(|| {
                let stem = ddb
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().to_ascii_lowercase())?;
                let mut vvd = None;
                if let Ok(entries) = fs::read_dir(dir) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        let is_vvd = path
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("vvd"));
                        let same_stem = path
                            .file_stem()
                            .is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case(&stem));
                        if is_vvd && same_stem {
                            vvd = Some(path);
                            break;
                        }
                    }
                }
                vvd
            });
            (ddb, ddi, vvd, String::new())
        }
        _ => find_bank_files(dir, None).context("voicebank.json has no readable ddb/ddi pair")?,
    };
    let vvd_path = vvd_rel.or(found_vvd);
    ensure!(
        ddb_path.is_file(),
        "voicebank ddb is missing: {}",
        ddb_path.display()
    );
    ensure!(
        ddi_path.is_file(),
        "voicebank ddi is missing: {}",
        ddi_path.display()
    );
    Ok((manifest, ddb_path, ddi_path, vvd_path))
}

fn bank_from_manifest_dir(dir: &Path) -> Result<VoiceBank> {
    let (manifest, ddb_path, ddi_path, vvd_path) = parse_manifest(dir)?;
    let (vvd_name, vvd_id) = vvd_path
        .as_deref()
        .map(decode_vvd_meta)
        .unwrap_or((None, None));
    let fallback_name = ddb_path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "VOCALOID4 voice".to_owned());
    let name = manifest
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .or(vvd_name)
        .unwrap_or(fallback_name);
    let bank_id = manifest
        .id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .or(vvd_id)
        .or_else(|| {
            dir.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.starts_with('.'))
        })
        .unwrap_or_default();
    let (fallback_icon, fallback_portrait) = find_fallback_art(dir);
    let icon = manifest
        .icon
        .as_deref()
        .and_then(|rel| safe_relative_path(dir, rel))
        .filter(|path| path.is_file())
        .or(fallback_icon);
    let portrait = manifest
        .portrait
        .as_deref()
        .and_then(|rel| safe_relative_path(dir, rel))
        .filter(|path| path.is_file())
        .or(fallback_portrait);
    let profile = icon.or_else(|| portrait.clone());
    let folder = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(VoiceBank {
        root: dir.to_path_buf(),
        voice_path: ddb_path.clone(),
        ddb_path,
        ddi_path,
        name,
        bank_id,
        folder,
        profile,
        portrait,
    })
}

fn bank_from_sibling_files(dir: &Path, preferred: Option<&Path>) -> Option<VoiceBank> {
    let (ddb_path, ddi_path, vvd_path, stem) = find_bank_files(dir, preferred)?;
    let (vvd_name, vvd_id) = vvd_path
        .as_deref()
        .map(decode_vvd_meta)
        .unwrap_or((None, None));
    let fallback_name = ddb_path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "VOCALOID4 voice".to_owned());
    let name = vvd_name.unwrap_or(fallback_name);
    let bank_id = vvd_id.unwrap_or_else(|| {
        dir.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.starts_with('.'))
            .unwrap_or(stem)
    });
    let (profile, portrait) = find_fallback_art(dir);
    let folder = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    Some(VoiceBank {
        root: dir.to_path_buf(),
        voice_path: ddb_path.clone(),
        ddb_path,
        ddi_path,
        name,
        bank_id,
        folder,
        profile,
        portrait,
    })
}

fn find_bank_in_dir(dir: &Path, depth: usize) -> Option<VoiceBank> {
    if depth > 8 {
        return None;
    }
    if dir.join(MANIFEST_FILE).is_file()
        && let Ok(bank) = bank_from_manifest_dir(dir)
    {
        return Some(bank);
    }
    if let Some(bank) = bank_from_sibling_files(dir, None) {
        return Some(bank);
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    entries.sort();
    for subdir in entries {
        if subdir
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with('.'))
        {
            continue;
        }
        if let Some(bank) = find_bank_in_dir(&subdir, depth + 1) {
            return Some(bank);
        }
    }
    None
}

fn collect_banks(dir: &Path, depth: usize, out: &mut Vec<VoiceBank>) {
    if depth > 8 {
        return;
    }
    if dir.join(MANIFEST_FILE).is_file()
        && let Ok(bank) = bank_from_manifest_dir(dir)
    {
        out.push(bank);
        return;
    }
    if let Some(bank) = bank_from_sibling_files(dir, None) {
        out.push(bank);
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut subdirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    subdirs.sort();
    for subdir in subdirs {
        if subdir
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with('.'))
        {
            continue;
        }
        collect_banks(&subdir, depth + 1, out);
    }
}

pub fn scan_voice_banks(root: &Path) -> Vec<VoiceBank> {
    // A path inside an installed bank resolves to that whole bank.
    let mut ancestor = Some(root);
    for _ in 0..8 {
        let Some(dir) = ancestor else { break };
        if dir.join(MANIFEST_FILE).is_file()
            && let Ok(bank) = bank_from_manifest_dir(dir)
            && (root.starts_with(&bank.root) || bank.root.starts_with(root))
        {
            return vec![bank];
        }
        ancestor = dir.parent();
    }
    let mut banks = Vec::new();
    if root.is_dir() {
        collect_banks(root, 0, &mut banks);
    }
    let mut seen = HashSet::new();
    banks.retain(|bank| seen.insert(bank.voice_path.clone()));
    banks.sort_by_key(|bank| bank.root.clone());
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
                stage: "Indexing VOCALOID4 voices".into(),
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

// ---------------------------------------------------------------------------
// Track settings
// ---------------------------------------------------------------------------

/// Per-track VOCALOID4 settings persisted with the project.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackSettings {
    /// Lyric frontend language (`japanese`, `english`, `chinese`); `None` is auto.
    pub language: Option<String>,
}

fn bank_has_english_symbols(bank: &DdiBank) -> bool {
    bank.phonemes.contains_key("i:")
        && bank.phonemes.contains_key("I")
        && (bank.phonemes.contains_key("{")
            || bank.phonemes.contains_key("V")
            || bank.phonemes.contains_key("aI"))
}

fn bank_has_chinese_symbols(bank: &DdiBank) -> bool {
    bank.phonemes.contains_key("i\\")
        || bank.phonemes.contains_key("@`")
        || (bank.phonemes.contains_key("ei")
            && bank.phonemes.contains_key("ua")
            && bank.phonemes.contains_key("uo"))
}

fn detected_languages(bank: &DdiBank) -> Vec<String> {
    let mut languages = Vec::new();
    if bank_has_english_symbols(bank) {
        languages.push("english".to_owned());
    } else if bank_has_chinese_symbols(bank) {
        languages.push("chinese".to_owned());
    } else {
        languages.push("japanese".to_owned());
    }
    languages
}

pub fn language_label(language: &str) -> &'static str {
    let lower = language.trim().to_ascii_lowercase();
    if lower.contains("english") || lower == "en" {
        "English"
    } else if lower.contains("chinese") || lower.contains("mandarin") || lower == "zh" {
        "Chinese"
    } else if lower.contains("japanese") || lower == "ja" || lower == "jp" {
        "Japanese"
    } else {
        "Voice language"
    }
}

fn load_bank_for_path(path: &Path) -> Result<VoiceBank> {
    VoiceBank::from_voice_path(path.to_path_buf())
        .ok_or_else(|| anyhow::anyhow!("not a VOCALOID4 voicebank: {}", path.display()))
}

pub fn voice_settings(path: &Path) -> Result<EngineVoiceSettings> {
    let bank = load_bank_for_path(path)?;
    let ddi =
        DdiBank::try_load_ddi_file(&bank.ddi_path.to_string_lossy()).map_err(anyhow::Error::msg)?;
    Ok(EngineVoiceSettings {
        languages: detected_languages(&ddi),
        styles: Vec::new(),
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
                .map(|language| (Some(language.clone()), language_label(language).to_owned())),
        )
        .collect();
    vec![EngineSetting {
        id: "v4.language".into(),
        label: "Language".into(),
        value: EngineSettingValue::Choice {
            selected: settings.language.clone(),
            options: language_options,
        },
        help: context
            .scan_pending
            .then(|| "Reading supported languages from this voice…".into()),
        placeholder: None,
    }]
}

pub fn apply_track_setting(
    settings: &mut TrackSettings,
    id: &str,
    value: EngineSettingValue,
) -> bool {
    match (id, value) {
        ("v4.language", EngineSettingValue::Choice { selected, .. }) => {
            if settings.language == selected {
                return false;
            }
            settings.language = selected;
        }
        _ => return false,
    }
    true
}

// ---------------------------------------------------------------------------
// Voicebank ZIP import (voicebank-installer-converter format)
// ---------------------------------------------------------------------------

fn is_voicebank_render_entry(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let base = lower.rsplit('/').next().unwrap_or(&lower);
    if base == MANIFEST_FILE {
        return true;
    }
    let ext = lower.rsplit('.').next().unwrap_or("");
    matches!(
        ext,
        "ddb" | "ddi" | "vvd" | "wav" | "flac" | "aif" | "aiff" | "ogg"
    ) || is_image_entry(name)
}

const XZ_MAGIC: &[u8; 6] = b"\xfd7zXZ\x00";

fn is_xz_archive(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 6];
    file.read_exact(&mut magic).is_ok() && &magic == XZ_MAGIC
}

fn validate_manifest(manifest: Manifest) -> Result<Manifest, String> {
    if manifest.format != MANIFEST_FORMAT {
        return Err(format!(
            "not a VOCALOID4 voicebank archive (format {:?})",
            manifest.format
        ));
    }
    if manifest.format_version > MANIFEST_VERSION {
        return Err(format!(
            "unsupported VOCALOID4 voicebank format version {}",
            manifest.format_version
        ));
    }
    Ok(manifest)
}

fn tar_xz_manifest(archive_path: &Path) -> Result<Manifest, String> {
    let file = File::open(archive_path).map_err(|e| format!("open VOCALOID4 archive: {e}"))?;
    let xz = lzma_rust2::XzReader::new(BufReader::new(file), false);
    let mut archive = tar::Archive::new(xz);
    let entries = archive
        .entries()
        .map_err(|e| format!("invalid tar.xz archive: {e}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("invalid tar.xz entry: {e}"))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path().map_err(|e| format!("invalid tar path: {e}"))?;
        if path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(MANIFEST_FILE))
        {
            let mut text = String::new();
            entry
                .by_ref()
                .take(1024 * 1024 + 1)
                .read_to_string(&mut text)
                .map_err(|e| format!("read {MANIFEST_FILE}: {e}"))?;
            if text.len() > 1024 * 1024 {
                return Err(format!("{MANIFEST_FILE} is too large"));
            }
            let manifest: Manifest =
                serde_json::from_str(&text).map_err(|e| format!("parse {MANIFEST_FILE}: {e}"))?;
            return validate_manifest(manifest);
        }
    }
    Err(format!("archive has no {MANIFEST_FILE}"))
}

fn unpack_v4_tar_xz(
    archive_path: &Path,
    destination: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    ensure!(!destination.exists(), "destination already exists");
    fs::create_dir_all(destination)?;
    let result = (|| -> Result<()> {
        let mut file = File::open(archive_path).context("open VOCALOID4 voicebank tar.xz")?;
        let total = lzma_rust2::xz_uncompressed_size(&mut file).unwrap_or(0);
        file.seek(SeekFrom::Start(0))?;
        let xz = lzma_rust2::XzReader::new(BufReader::new(file), false);
        let mut archive = tar::Archive::new(xz);
        let entries = archive
            .entries()
            .map_err(|e| anyhow::anyhow!("invalid tar.xz archive: {e}"))?;
        let mut written_total = 0u64;
        let mut entry_count = 0usize;
        let mut buffer = vec![0u8; 1024 * 1024];
        progress(0, total);
        for entry in entries {
            let mut entry = entry.map_err(|e| anyhow::anyhow!("invalid tar.xz entry: {e}"))?;
            entry_count += 1;
            ensure!(
                entry_count <= MAX_ARCHIVE_ENTRIES,
                "too many entries in VOCALOID4 voicebank tar.xz"
            );
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let path = entry
                .path()
                .map_err(|e| anyhow::anyhow!("invalid tar path: {e}"))?;
            let path_text = path.to_string_lossy();
            if !is_voicebank_render_entry(&path_text) {
                continue;
            }
            let mut relative = PathBuf::new();
            for component in path.components() {
                match component {
                    std::path::Component::Normal(part) => relative.push(part),
                    std::path::Component::CurDir => {}
                    _ => bail!("unsafe path in VOCALOID4 voicebank archive: {path_text}"),
                }
            }
            ensure!(
                !relative.as_os_str().is_empty(),
                "empty path in VOCALOID4 voicebank archive"
            );
            ensure!(
                entry.size() <= MAX_ARCHIVE_ENTRY_BYTES,
                "VOCALOID4 voicebank entry exceeds size limit"
            );
            let output = destination.join(&relative);
            if let Some(parent) = output.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out = File::create(&output)?;
            loop {
                let read = entry.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                out.write_all(&buffer[..read])?;
                written_total = written_total.saturating_add(read as u64);
                ensure!(
                    written_total <= MAX_ARCHIVE_TOTAL_BYTES,
                    "VOCALOID4 voicebank archive exceeds total size limit"
                );
                progress(
                    if total > 0 {
                        written_total.min(total)
                    } else {
                        written_total
                    },
                    total,
                );
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(destination);
    }
    result
}

fn zip_manifest(archive: &mut zip::ZipArchive<File>) -> Result<Manifest, String> {
    let mut index = None;
    let mut entry_name = String::new();
    let mut names = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().to_string();
        names.push(name.clone());
        if index.is_none()
            && Path::new(&name)
                .file_name()
                .is_some_and(|file| file.eq_ignore_ascii_case(MANIFEST_FILE))
        {
            index = Some(i);
            entry_name = name;
        }
    }
    let index = index.ok_or_else(|| format!("ZIP has no {MANIFEST_FILE}"))?;
    let mut entry = archive.by_index(index).map_err(|e| e.to_string())?;
    let mut text = String::new();
    entry
        .read_to_string(&mut text)
        .map_err(|e| format!("read {MANIFEST_FILE}: {e}"))?;
    let manifest: Manifest =
        serde_json::from_str(&text).map_err(|e| format!("parse {MANIFEST_FILE}: {e}"))?;
    if manifest.format != MANIFEST_FORMAT {
        return Err(format!(
            "not a VOCALOID4 voicebank archive (format {:?})",
            manifest.format
        ));
    }
    if manifest.format_version > MANIFEST_VERSION {
        return Err(format!(
            "unsupported VOCALOID4 voicebank format version {}",
            manifest.format_version
        ));
    }
    let dir = entry_name
        .rsplit_once('/')
        .map(|(dir, _)| dir.to_string())
        .unwrap_or_default();
    let expected = |rel: &str| -> Option<String> {
        let rel = rel.trim().replace('\\', "/");
        if rel.is_empty()
            || rel.starts_with('/')
            || rel
                .split('/')
                .any(|p| p == ".." || p.is_empty() || p == ".")
        {
            return None;
        }
        if dir.is_empty() {
            Some(rel.to_ascii_lowercase())
        } else {
            Some(format!(
                "{}/{}",
                dir.to_ascii_lowercase(),
                rel.to_ascii_lowercase()
            ))
        }
    };
    let name_set: HashSet<String> = names
        .into_iter()
        .map(|name| name.trim_start_matches("./").to_ascii_lowercase())
        .collect();
    let ddb_ok = manifest
        .ddb
        .as_deref()
        .and_then(expected)
        .is_some_and(|name| name_set.contains(&name));
    let ddi_ok = manifest
        .ddi
        .as_deref()
        .and_then(expected)
        .is_some_and(|name| name_set.contains(&name));
    let any_ddb = name_set.iter().any(|name| name.ends_with(".ddb"));
    let any_ddi = name_set.iter().any(|name| name.ends_with(".ddi"));
    if !(ddb_ok && ddi_ok) && !(any_ddb && any_ddi) {
        return Err("archive does not contain ddb/ddi voicebank files".to_owned());
    }
    Ok(manifest)
}

pub fn archive_is_v4(archive_path: &Path) -> bool {
    if is_xz_archive(archive_path) {
        return tar_xz_manifest(archive_path).is_ok();
    }
    let Ok(file) = File::open(archive_path) else {
        return false;
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return false;
    };
    zip_manifest(&mut archive).is_ok()
}

fn unique_staging(banks_directory: &Path) -> PathBuf {
    loop {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = banks_directory.join(format!(".v4-import-{}-{nonce}", std::process::id()));
        if !path.exists() {
            return path;
        }
    }
}

fn safe_folder_name(stem: &str) -> String {
    let cleaned: String = stem
        .chars()
        .filter(|ch| {
            !ch.is_control() && !matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    if cleaned.is_empty() {
        "voicebank".into()
    } else {
        cleaned.to_owned()
    }
}

fn unpack_v4_zip(
    archive_path: &Path,
    destination: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    ensure!(!destination.exists(), "destination already exists");
    fs::create_dir_all(destination)?;
    let result = (|| -> Result<()> {
        let file = File::open(archive_path).context("open VOCALOID4 voicebank ZIP")?;
        let mut archive = zip::ZipArchive::new(file).context("invalid VOCALOID4 voicebank ZIP")?;
        ensure!(
            archive.len() <= MAX_ARCHIVE_ENTRIES,
            "too many entries in VOCALOID4 voicebank ZIP"
        );
        let mut total_written = 0u64;
        let total_size: u64 = (0..archive.len())
            .filter_map(|i| archive.by_index_raw(i).ok().map(|e| e.size()))
            .sum();
        let mut done = 0u64;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            if entry.is_dir() {
                continue;
            }
            let name = entry.name().to_owned();
            if !is_voicebank_render_entry(&name) {
                continue;
            }
            let enclosed = entry
                .enclosed_name()
                .context("unsafe path in VOCALOID4 voicebank ZIP")?
                .to_path_buf();
            ensure!(
                entry.size() <= MAX_ARCHIVE_ENTRY_BYTES,
                "VOCALOID4 voicebank entry exceeds size limit"
            );
            let output = destination.join(&enclosed);
            if let Some(parent) = output.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out = File::create(&output)?;
            let mut limited = (&mut entry).take(MAX_ARCHIVE_ENTRY_BYTES + 1);
            let copied = io::copy(&mut limited, &mut out)?;
            ensure!(
                copied <= MAX_ARCHIVE_ENTRY_BYTES,
                "VOCALOID4 voicebank entry {name} exceeds size limit"
            );
            total_written = total_written.saturating_add(copied);
            ensure!(
                total_written <= MAX_ARCHIVE_TOTAL_BYTES,
                "VOCALOID4 voicebank archive exceeds total size limit"
            );
            done = done.saturating_add(entry.size());
            if total_size > 0 {
                progress(done.min(total_size), total_size);
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(destination);
    }
    result
}

fn install_voice_archive_inner<F: FnMut(u64, u64)>(
    archive: &Path,
    banks_directory: &Path,
    mut progress: F,
) -> std::result::Result<(Vec<VoiceBank>, bool), String> {
    fs::create_dir_all(banks_directory).map_err(|e| format!("create voice directory: {e}"))?;
    let staging = unique_staging(banks_directory);
    let xz = is_xz_archive(archive);
    let result = (|| -> Result<(Vec<VoiceBank>, bool)> {
        if xz {
            tar_xz_manifest(archive).map_err(anyhow::Error::msg)?;
        } else {
            let file = File::open(archive).context("open VOCALOID4 voicebank archive")?;
            let mut zip = zip::ZipArchive::new(file).context("invalid VOCALOID4 voicebank ZIP")?;
            zip_manifest(&mut zip).map_err(anyhow::Error::msg)?;
        }
        if xz {
            unpack_v4_tar_xz(archive, &staging, &mut progress)?;
        } else {
            unpack_v4_zip(archive, &staging, &mut progress)?;
        }
        let staged_banks = scan_voice_banks(&staging);
        ensure!(
            !staged_banks.is_empty(),
            "archive has no renderable VOCALOID4 voicebank"
        );
        let existing = scan_voice_banks(banks_directory);
        if banks_all_already(&staged_banks, &existing) {
            let first = existing
                .into_iter()
                .find(|bank| same_bank(bank, &staged_banks[0]))
                .context("installed VOCALOID4 voicebank disappeared")?;
            return Ok((vec![first], true));
        }
        let stem = archive
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "voicebank".into());
        let base = format!("v4-{}", safe_folder_name(&stem));
        let mut destination = banks_directory.join(&base);
        let mut suffix = 2;
        while destination.exists() {
            destination = banks_directory.join(format!("{base} ({suffix})"));
            suffix += 1;
        }
        fs::rename(&staging, &destination).context("install VOCALOID4 voicebank")?;
        let mut installed = scan_voice_banks(&destination);
        ensure!(
            !installed.is_empty(),
            "installed VOCALOID4 voicebank is not readable"
        );
        installed.sort_by_key(|bank| bank.root.clone());
        Ok((installed, false))
    })();
    if staging.is_dir() {
        let _ = fs::remove_dir_all(&staging);
    }
    result.map_err(|error| format!("{error:#}"))
}

/// Installs a clean VOCALOID4 voicebank archive into `banks_directory`.
pub fn install_voice_archive_with_status(
    archive: &Path,
    banks_directory: &Path,
) -> std::result::Result<(Vec<VoiceBank>, bool), String> {
    install_voice_archive_inner(archive, banks_directory, |_, _| {})
}

fn same_bank(a: &VoiceBank, b: &VoiceBank) -> bool {
    if !a.bank_id.is_empty() && !b.bank_id.is_empty() {
        return a.bank_id == b.bank_id;
    }
    !a.name.is_empty() && a.name.eq_ignore_ascii_case(&b.name)
}

fn banks_all_already(staged: &[VoiceBank], existing: &[VoiceBank]) -> bool {
    !staged.is_empty()
        && staged
            .iter()
            .all(|bank| existing.iter().any(|present| same_bank(bank, present)))
}

/// Engine-neutral voicebank install entry point for Freeloid.
pub fn install_voice_choice(
    archive: &Path,
    banks_directory: &Path,
    progress: &mut VoiceProviderProgressCallback,
) -> std::result::Result<VoiceProviderInstall, String> {
    let (banks, already_installed) = {
        let mut report = |done: u64, total: u64| {
            progress(VoiceProviderProgress {
                completed: done as usize,
                total: total as usize,
                stage: "Unpacking VOCALOID4 voicebank".into(),
            });
        };
        install_voice_archive_inner(archive, banks_directory, &mut report)?
    };
    let first = banks
        .first()
        .context("no VOCALOID4 voicebank installed")
        .map_err(|e| e.to_string())?;
    Ok(VoiceProviderInstall {
        voice: first.choice(ENGINE_ID),
        already_installed,
    })
}

// ---------------------------------------------------------------------------
// Phrase contract and synthesis runtime
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct PhraseNoteInput {
    pub lyric: String,
    pub manual_phones: Option<String>,
    pub start_seconds: f64,
    pub end_seconds: f64,
    pub silence_before_seconds: f64,
    pub pitch: i32,
    pub tuning_cents: i32,
    pub velocity: u8,
    /// Freeloid vibrato tuple: length, period, depth, fade_in, fade_out, shift, drift, vol_link.
    pub vibrato: [f32; 8],
    /// Freeloid note-local pitch curve in (ms, semitones, shape code).
    pub pitch_curve: Vec<(f32, f32, u8)>,
    /// VOCALOID4 note style values from VSQX `<nStyle>`.
    pub note_style: Vec<(String, String)>,
    /// VOCALOID4 part style values from VSQX `<pStyle>`.
    pub part_style: Vec<(String, String)>,
    pub vib_dep: Vec<(i64, i64)>,
    pub vib_rate: Vec<(i64, i64)>,
    /// Absolute score tick of the note (used by V4 vibrato timing).
    pub start_tick: i64,
    pub dur_ticks: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PhraseNote {
    pub lyric: String,
    pub rows: Vec<String>,
    pub seconds: f64,
    pub silence_before_seconds: f64,
    pub start_seconds: f64,
    pub end_seconds: f64,
    pub pitch: i32,
    pub tuning_cents: i32,
    pub velocity: u8,
    pub vibrato: [f32; 8],
    pub pitch_curve: Vec<(f32, f32, u8)>,
    pub style: DseStyle,
    pub vib_dep: Vec<(i64, i64)>,
    pub vib_rate: Vec<(i64, i64)>,
    pub has_vib_type: bool,
    pub start_tick: i64,
    pub dur_ticks: u32,
}

#[derive(Clone, Debug)]
pub struct PreparedPhrase {
    pub language: String,
    pub notes: Vec<PhraseNote>,
    pub warnings: Vec<String>,
    /// Timeline origin (seconds) of sample 0 of the rendered phrase.
    pub origin_seconds: f64,
    /// Part-level CC points as `(absolute_seconds, id, raw_value)`.
    pub cc_points: Vec<(f64, String, i64)>,
    /// Tick-to-seconds timeline matching the standalone engine.
    pub tick_map: V4TickMap,
}

/// Score timeline used by the standalone VOCALOID4 renderer.
#[derive(Clone, Debug, PartialEq)]
pub struct V4TickMap {
    pub resolution: u32,
    /// `(tick, bpm)` entries sorted by tick; the first entry starts the map.
    pub tempos: Vec<(f64, f64)>,
}

impl Default for V4TickMap {
    fn default() -> Self {
        Self {
            resolution: 480,
            tempos: vec![(0.0, 120.0)],
        }
    }
}

impl V4TickMap {
    pub fn tick_to_sec(&self, tick: f64) -> f64 {
        let res = self.resolution.max(1) as f64;
        let mut cur_tick = 0.0f64;
        let mut cur_bpm = self.tempos.first().map(|&(_, bpm)| bpm).unwrap_or(120.0);
        let mut sec = 0.0f64;
        for &(tt, bpm) in &self.tempos {
            if tt > tick {
                break;
            }
            if tt > cur_tick {
                sec += (tt - cur_tick) / res * 60.0 / cur_bpm.max(1e-9);
                cur_tick = tt;
            }
            cur_bpm = bpm;
        }
        if tick > cur_tick {
            sec += (tick - cur_tick) / res * 60.0 / cur_bpm.max(1e-9);
        }
        sec
    }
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

/// Splits tempo-mapped notes into phrases at long gaps or length limits.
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

/// Places a phrase after removing its leading edge silence.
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

/// Frame at which a phrase (including its trailing edge silence) has elapsed.
pub fn phrase_barrier_end_frame(end_frame: u64, sample_rate: u32) -> u64 {
    end_frame.saturating_add((PHRASE_EDGE_SILENCE_SECONDS * f64::from(sample_rate)).round() as u64)
}

fn split_phone_list(text: &str) -> Vec<String> {
    text.split(|ch: char| ch.is_whitespace() || ch == '+' || ch == ',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

fn strip_phone_decoration(phone: &str) -> Option<&str> {
    for separator in ['#', '_'] {
        if let Some((base, suffix)) = phone.rsplit_once(separator)
            && !base.is_empty()
            && !suffix.is_empty()
            && suffix.chars().all(|ch| ch.is_ascii_digit())
        {
            return Some(base);
        }
    }
    None
}

fn bank_has_phone(bank: &DdiBank, phone: &str) -> bool {
    bank.phonemes.contains_key(phone) || bank.sta.contains_key(phone)
}

fn sanitize_phone_rows(bank: &DdiBank, rows: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let phone = row.trim();
        if phone.is_empty() {
            continue;
        }
        if bank_has_phone(bank, phone) {
            out.push(phone.to_owned());
            continue;
        }
        if let Some(base) = strip_phone_decoration(phone)
            && bank_has_phone(bank, base)
        {
            out.push(base.to_owned());
        }
    }
    if out.is_empty() {
        out.push(default_vowel(bank));
    }
    out
}

fn default_vowel(bank: &DdiBank) -> String {
    if bank.sta.contains_key("a") {
        return "a".into();
    }
    if let Some(ids) = bank.phoneme_groups.get("Vowels") {
        for id in ids {
            if let Some(name) = bank.phoneme_name(*id)
                && bank.sta.contains_key(name)
            {
                return name.to_owned();
            }
        }
    }
    if let Some((name, _)) = bank.sta.iter().find(|(_, v)| !v.is_empty()) {
        return name.clone();
    }
    "a".into()
}

fn arpabet_to_v4(bank: &DdiBank, phone: &str) -> Option<String> {
    let phone = phone.trim().to_ascii_uppercase();
    let candidates: &[&str] = match phone.as_str() {
        "AA" => &["a", "O:", "A"],
        "AE" => &["{", "a"],
        "AH" => &["@", "V", "a"],
        "AO" => &["O:", "o:"],
        "AW" => &["aU", "@U"],
        "AY" => &["aI"],
        "B" => &["b"],
        "CH" => &["tS"],
        "D" => &["d"],
        "DH" => &["D", "dh"],
        "EH" => &["e", "E"],
        "ER" => &["@r", "@"],
        "EY" => &["eI"],
        "F" => &["f"],
        "G" => &["g"],
        "HH" => &["h"],
        "IH" => &["I", "i"],
        "IY" => &["i:", "i"],
        "JH" => &["dZ"],
        "K" => &["k"],
        "L" => &["l"],
        "M" => &["m"],
        "N" => &["n"],
        "NG" => &["N"],
        "OW" => &["@U", "oU", "o:"],
        "OY" => &["OI"],
        "P" => &["p"],
        "R" => &["r"],
        "S" => &["s"],
        "SH" => &["S"],
        "T" => &["t"],
        "TH" => &["T", "th"],
        "UH" => &["U", "u"],
        "UW" => &["u:", "u"],
        "V" => &["v"],
        "W" => &["w"],
        "Y" => &["j"],
        "Z" => &["z"],
        "ZH" => &["Z"],
        _ => return None,
    };
    for candidate in candidates {
        if bank.phonemes.contains_key(*candidate) || bank.sta.contains_key(*candidate) {
            return Some((*candidate).to_string());
        }
    }
    None
}

fn english_rows(bank: &DdiBank, word: &str) -> Option<Vec<String>> {
    let pronunciation = freeloid_g2p::english::word_pronunciation(word).ok()?;
    if pronunciation.is_empty() {
        return None;
    }
    let mut rows = Vec::with_capacity(pronunciation.len());
    for phone in pronunciation {
        rows.push(arpabet_to_v4(bank, &phone)?);
    }
    if rows.is_empty() { None } else { Some(rows) }
}

fn rows_for_lyric(
    bank: &DdiBank,
    lyric: &str,
    manual_phones: Option<&str>,
    language: &str,
) -> Vec<String> {
    if let Some(phones) = manual_phones {
        let rows = split_phone_list(phones);
        if !rows.is_empty() {
            return rows;
        }
    }
    let lyric = lyric.trim();
    if lyric.is_empty() {
        return vec![default_vowel(bank)];
    }
    if lyric.contains('+') || lyric.chars().any(char::is_whitespace) {
        let rows = split_phone_list(lyric);
        if !rows.is_empty() {
            return rows;
        }
    }
    if bank.phonemes.contains_key(lyric) || bank.sta.contains_key(lyric) {
        return vec![lyric.to_owned()];
    }
    let language_lower = language.to_ascii_lowercase();
    if language_lower.contains("english") {
        if let Some(rows) = english_rows(bank, lyric) {
            return rows;
        }
        if let Some(rows) = kana_rows_known(lyric) {
            return rows;
        }
        return vec![default_vowel(bank)];
    }
    if let Some(rows) = kana_rows_known(lyric) {
        return rows;
    }
    if !language_lower.contains("japanese")
        && !language_lower.contains("chinese")
        && lyric.chars().all(|ch| ch.is_ascii_alphabetic())
        && let Some(rows) = english_rows(bank, lyric)
    {
        return rows;
    }
    kana_rows(lyric)
}

/// Loaded VOCALOID4 voicebank with a phrase cache.
pub struct V4Engine {
    bank: Arc<DdiBank>,
    #[allow(dead_code)]
    voicebank: VoiceBank,
    breaths: BreathLibrary,
    caches: Mutex<Caches>,
    phrase_cache: Mutex<PhraseCache>,
}

impl V4Engine {
    /// Loads the voicebank referenced by a DDB/DDI path or installed bank folder.
    pub fn load(path: &Path) -> Result<Self> {
        let voicebank = load_bank_for_path(path)?;
        let bank = Arc::new(
            DdiBank::try_load_ddi_file(&voicebank.ddi_path.to_string_lossy())
                .map_err(anyhow::Error::msg)
                .with_context(|| format!("load {}", voicebank.ddi_path.display()))?,
        );
        let caches = Caches::try_new_with_ddb(&voicebank.ddb_path.to_string_lossy())
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("open {}", voicebank.ddb_path.display()))?;
        let mut breath_hints = vec![voicebank.name.clone(), voicebank.folder.clone()];
        if let Some(stem) = voicebank.ddb_path.file_stem().and_then(|s| s.to_str()) {
            breath_hints.push(stem.to_owned());
        }
        let breaths = BreathLibrary::load(&voicebank.root, &breath_hints);
        Ok(Self {
            bank,
            voicebank,
            breaths,
            caches: Mutex::new(caches),
            phrase_cache: Mutex::new(PhraseCache::default()),
        })
    }

    pub fn sample_rate(&self) -> u32 {
        SAMPLE_RATE
    }

    pub fn bank(&self) -> &VoiceBank {
        &self.voicebank
    }

    fn detect_language(
        &self,
        notes: &[PhraseNoteInput],
        preceding_notes: &[PhraseNoteInput],
    ) -> String {
        if bank_has_english_symbols(&self.bank) {
            return "english".into();
        }
        if bank_has_chinese_symbols(&self.bank) {
            return "chinese".into();
        }
        let has_kana = notes.iter().chain(preceding_notes).any(|note| {
            !note.lyric.trim().is_empty() && kana_rows_known(note.lyric.trim()).is_some()
        });
        if has_kana {
            "japanese".into()
        } else if bank_has_english_symbols(&self.bank) {
            "english".into()
        } else {
            "japanese".into()
        }
    }

    /// Validates neutral phrase notes and resolves their phoneme rows.
    pub fn prepare_phrase(&self, notes: &[PhraseNoteInput]) -> Result<PreparedPhrase> {
        self.prepare_phrase_with_language(notes, &[], None)
    }

    pub fn prepare_phrase_with_language(
        &self,
        notes: &[PhraseNoteInput],
        preceding_notes: &[PhraseNoteInput],
        selected_language: Option<&str>,
    ) -> Result<PreparedPhrase> {
        self.prepare_phrase_with_language_and_cc(notes, preceding_notes, selected_language, &[])
    }

    pub fn prepare_phrase_with_language_and_cc(
        &self,
        notes: &[PhraseNoteInput],
        preceding_notes: &[PhraseNoteInput],
        selected_language: Option<&str>,
        cc_points: &[(f64, String, i64)],
    ) -> Result<PreparedPhrase> {
        self.prepare_phrase_with_timeline(
            notes,
            preceding_notes,
            selected_language,
            cc_points,
            &V4TickMap::default(),
        )
    }

    pub fn prepare_phrase_with_timeline(
        &self,
        notes: &[PhraseNoteInput],
        preceding_notes: &[PhraseNoteInput],
        selected_language: Option<&str>,
        cc_points: &[(f64, String, i64)],
        tick_map: &V4TickMap,
    ) -> Result<PreparedPhrase> {
        ensure!(!notes.is_empty(), "VOCALOID4 phrase has no notes");
        let language = match selected_language {
            Some(language) if !language.trim().is_empty() => {
                let lower = language.trim().to_ascii_lowercase();
                if lower.contains("english") || lower == "en" {
                    "english".to_owned()
                } else if lower.contains("chinese") || lower.contains("mandarin") || lower == "zh" {
                    "chinese".to_owned()
                } else {
                    "japanese".to_owned()
                }
            }
            _ => self.detect_language(notes, preceding_notes),
        };
        let mut prepared = Vec::with_capacity(notes.len());
        let mut warnings = Vec::new();
        for (index, note) in notes.iter().enumerate() {
            ensure!(
                note.start_seconds.is_finite()
                    && note.end_seconds.is_finite()
                    && note.end_seconds > note.start_seconds
                    && note.silence_before_seconds.is_finite()
                    && note.silence_before_seconds >= 0.0,
                "VOCALOID4 note {} has invalid tempo-mapped timing",
                index
            );
            ensure!(
                (0..=127).contains(&note.pitch),
                "VOCALOID4 note {} pitch must be 0-127",
                index
            );
            ensure!(
                prepared
                    .last()
                    .is_none_or(|prev: &PhraseNote| note.start_seconds + 1e-6 >= prev.start_seconds),
                "VOCALOID4 phrase notes must be ordered by start time"
            );
            let lyric = note.lyric.trim();
            if lyric.is_empty() && index == 0 {
                warnings.push("empty lyric rendered as the default vowel".to_owned());
            }
            let (rows, is_breath) = if let Some(phones) = note.manual_phones.as_deref() {
                if let Some(variation) = breath_variation(phones) {
                    (vec![format!("br{variation}")], true)
                } else {
                    (split_phone_list(phones), false)
                }
            } else if let Some(variation) = breath_variation(lyric) {
                (vec![format!("br{variation}")], true)
            } else {
                (rows_for_lyric(&self.bank, lyric, None, &language), false)
            };
            if note.manual_phones.is_some() && rows.is_empty() {
                continue;
            }
            let rows = if is_breath {
                rows
            } else {
                sanitize_phone_rows(&self.bank, rows)
            };
            let style = crate::render::style::from_vsqx_style(&note.note_style, &note.part_style)
                .unwrap_or_else(DseStyle::legacy);
            let has_vib_type = note.note_style.iter().any(|(k, _)| k == "vibType")
                || note.part_style.iter().any(|(k, _)| k == "vibType");
            prepared.push(PhraseNote {
                lyric: lyric.to_owned(),
                rows,
                seconds: note.end_seconds - note.start_seconds,
                silence_before_seconds: note.silence_before_seconds,
                start_seconds: note.start_seconds,
                end_seconds: note.end_seconds,
                pitch: note.pitch,
                tuning_cents: note.tuning_cents,
                velocity: note.velocity,
                vibrato: note.vibrato,
                pitch_curve: note.pitch_curve.clone(),
                style,
                vib_dep: note.vib_dep.clone(),
                vib_rate: note.vib_rate.clone(),
                has_vib_type,
                start_tick: note.start_tick,
                dur_ticks: note.dur_ticks,
            });
        }
        Ok(PreparedPhrase {
            language,
            notes: prepared,
            warnings,
            origin_seconds: 0.0,
            cc_points: cc_points.to_vec(),
            tick_map: tick_map.clone(),
        })
    }

    /// Renders phrase notes to mono 44.1 kHz samples on the engine block grid
    /// anchored at timeline zero (matching the standalone renderer).
    pub fn render_phrase(&self, notes: &[PhraseNote]) -> Result<Arc<[f32]>> {
        self.render_phrase_with_cc(notes, &[], &V4TickMap::default())
    }

    pub fn render_prepared_phrase(&self, prepared: &PreparedPhrase) -> Result<Arc<[f32]>> {
        self.render_phrase_with_cc(&prepared.notes, &prepared.cc_points, &prepared.tick_map)
    }

    fn render_phrase_with_cc(
        &self,
        notes: &[PhraseNote],
        cc_points: &[(f64, String, i64)],
        tick_map: &V4TickMap,
    ) -> Result<Arc<[f32]>> {
        ensure!(!notes.is_empty(), "VOCALOID4 phrase has no notes");
        const BLOCK_MS: f64 = 256.0 * 1000.0 / 44_100.0;
        let mut ordered: Vec<&PhraseNote> = notes.iter().collect();
        ordered.sort_by(|a, b| {
            a.start_seconds
                .partial_cmp(&b.start_seconds)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let blocks = note_blocks_all(&ordered);
        let mut is_breath = vec![false; ordered.len()];
        let mut breath_notes: Vec<(usize, u8)> = Vec::new();
        for (index, note) in ordered.iter().enumerate() {
            if note.rows.len() == 1
                && let Some(variation) = breath_variation(&note.rows[0])
            {
                is_breath[index] = true;
                breath_notes.push((index, variation));
            }
        }
        let mut entries: Vec<(u32, u32, u8, DseStyle, &PhraseNote, bool)> =
            Vec::with_capacity(ordered.len().saturating_sub(breath_notes.len()));
        for (index, note) in ordered.iter().enumerate() {
            if is_breath[index] {
                continue;
            }
            let (sb, eb) = blocks[index];
            let after_breath = index > 0 && is_breath[index - 1];
            entries.push((sb, eb, note.pitch as u8, note.style, note, after_breath));
        }
        entries.sort_by_key(|entry| entry.0);
        let mut plan_notes = Vec::with_capacity(entries.len());
        let mut plan_note_indices: Vec<usize> = Vec::with_capacity(entries.len());
        for (idx, &(sb, eb, midi, style, note, after_breath)) in entries.iter().enumerate() {
            let target = (f32::from(midi) - 69.0) * 100.0;
            let mut pn = make_plan_note(sb, eb, midi, note.velocity, target, note.rows.clone());
            pn.style = style;
            if after_breath {
                pn.force_reset = true;
            }
            plan_notes.push(pn);
            plan_note_indices.push(idx);
        }
        // Global pitch-note list in timeline order (matches CLI track_pitch_notes).
        let mut pitch_notes: Vec<(f64, f64, u8, DseStyle)> = ordered
            .iter()
            .enumerate()
            .filter(|(index, _)| !is_breath[*index])
            .map(|(_, note)| {
                (
                    note.start_seconds,
                    note.end_seconds,
                    note.pitch as u8,
                    note.style,
                )
            })
            .collect();
        pitch_notes.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let max_eb = plan_notes.iter().map(|note| note.eb).max().unwrap_or(0);
        let mut total_blocks = max_eb as usize + 8;
        if !breath_notes.is_empty() {
            let max_end_sample = ordered
                .iter()
                .map(|note| seconds_to_sample(note.end_seconds))
                .max()
                .unwrap_or(0);
            total_blocks = total_blocks.max(max_end_sample.div_ceil(256) + 8);
        }
        let cc_len = total_blocks + 16;
        let dyn_global = step_curve_from_cc(cc_points, "D", 0.5, cc_len);
        let g_global = step_curve_from_cc(cc_points, "G", 0.5, cc_len);
        let c_global = step_curve_from_cc(cc_points, "C", 0.0, cc_len);
        let r_global = step_curve_from_cc(cc_points, "R", 0.5, cc_len);
        let t_global = if crate::config::flag("V4_DISABLE_T") {
            vec![0.5f32; cc_len]
        } else {
            step_curve_from_cc(cc_points, "T", 0.5, cc_len)
        };
        // Global vibrato curve (computed from all notes in one timeline).
        let vib_notes: Vec<VibNote> = entries
            .iter()
            .map(|&(sb, eb, _, _, note, _)| VibNote {
                tick: note.start_tick.max(0) as u32,
                dur_ticks: note.dur_ticks,
                sb,
                eb,
                vib_len: note.style.vib_len,
                has_vib_type: note.has_vib_type,
                seq_vib_dep: note.vib_dep.clone(),
                seq_vib_rate: note.vib_rate.clone(),
            })
            .collect();
        let global_vib_curve: Option<Vec<f32>> = if vib_notes.iter().any(|n| {
            n.has_vib_type
                && n.vib_len > 0
                && (!n.seq_vib_dep.is_empty() || !n.seq_vib_rate.is_empty())
        }) {
            let global_flags = pitch_double_flags(&self.bank, &plan_notes);
            let pitch_for_vib = build_native_pitch_curve_styled_t_flags(
                &pitch_notes,
                total_blocks + 8,
                Some(&t_global),
                Some(&global_flags),
            );
            build_vibrato_curve(
                &vib_notes,
                |tick| tick_map.tick_to_sec(tick),
                &pitch_for_vib,
                total_blocks + 8,
            )
        } else {
            None
        };
        let chunk_blocks = if crate::config::flag("V4_SINGLE_CHUNK") {
            total_blocks.max(1) + 1
        } else {
            2048
        };
        let disable_cg = crate::config::flag("V4_DISABLE_CG");
        let mut out = vec![0.0f32; (total_blocks + 8) * 256];
        let mut chunk_start = 0usize;
        let mut caches = self
            .caches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while chunk_start < total_blocks {
            let end = chunk_start + chunk_blocks;
            let base = chunk_start.saturating_sub(512);
            let pre = chunk_start - base;
            let take = (total_blocks - chunk_start).min(chunk_blocks);
            let sel_idx: Vec<usize> = plan_notes
                .iter()
                .enumerate()
                .filter(|(_, n)| {
                    let sb = n.sb as usize;
                    sb >= base && sb < end
                })
                .map(|(i, _)| i)
                .collect();
            let sel: Vec<_> = sel_idx
                .iter()
                .map(|&i| {
                    let mut q = plan_notes[i].clone();
                    q.sb = q.sb.saturating_sub(base as u32);
                    q.eb = q.eb.saturating_sub(base as u32);
                    q
                })
                .collect();
            if !sel.is_empty() {
                let local_max_eb = sel.iter().map(|n| n.eb as usize).max().unwrap_or(0);
                let session_len = (local_max_eb + 220).max(end - base);
                let events = build_native_events_flat(&self.bank, &sel);
                let pn: Vec<(f64, f64, u8, DseStyle)> = sel_idx
                    .iter()
                    .map(|&i| {
                        let (s, e, m, style) = pitch_notes.get(i).copied().unwrap_or((
                            plan_notes[i].sb as f64 * BLOCK_SEC,
                            plan_notes[i].eb as f64 * BLOCK_SEC,
                            plan_notes[i].midi,
                            plan_notes[i].style,
                        ));
                        let gb = plan_notes[i].sb;
                        let srel = gb.saturating_sub(base as u32);
                        let s_ms = ((srel as f64) * BLOCK_MS + 0.5).floor();
                        let dur_ms = ((e - s) * 1000.0).round();
                        (s_ms / 1000.0, (s_ms + dur_ms) / 1000.0, m, style)
                    })
                    .collect();
                let t_slice: Vec<f32> = (0..session_len + 16)
                    .map(|i| t_global.get(base + i).copied().unwrap_or(0.5))
                    .collect();
                let flags = pitch_double_flags(&self.bank, &sel);
                let mut pitch_curve = build_native_pitch_curve_styled_t_flags(
                    &pn,
                    session_len + 8,
                    Some(&t_slice),
                    Some(&flags),
                );
                // Freeloid note-level pitch edits on top of the engine curve.
                for (li, &i) in sel_idx.iter().enumerate() {
                    let note_idx = plan_note_indices[i];
                    let note = entries[note_idx].4;
                    let g_sb = plan_notes[i].sb as i64;
                    let g_eb = plan_notes[i].eb as i64;
                    let _ = li;
                    for b in g_sb..g_eb {
                        let local = b - base as i64;
                        if local < 0 {
                            continue;
                        }
                        let local = local as usize;
                        let Some(slot) = pitch_curve.get(local) else {
                            continue;
                        };
                        let block_time = b as f64 * BLOCK_SEC;
                        let elapsed_ms = ((block_time - note.start_seconds) * 1000.0) as f32;
                        let mut offset = note.tuning_cents as f32;
                        offset += pitch_curve_cents(note, elapsed_ms);
                        offset +=
                            vibrato_cents(note.vibrato, elapsed_ms, (note.seconds * 1000.0) as f32);
                        if offset != 0.0 && slot.is_finite() {
                            pitch_curve[local] += offset;
                        }
                    }
                }
                let scale_curve: Vec<f32> = build_native_level_curve(&sel, session_len)
                    .into_iter()
                    .map(scale_from_level)
                    .collect();
                let dyn_slice: Vec<f32> = (0..session_len + 16)
                    .map(|i| dyn_global.get(base + i).copied().unwrap_or(0.5))
                    .collect();
                let vib_slice: Option<Vec<f32>> = global_vib_curve.as_ref().map(|curve| {
                    (0..session_len + 16)
                        .map(|i| curve.get(base + i).copied().unwrap_or(0.0))
                        .collect()
                });
                let g_slice: Option<Vec<f32>> = if disable_cg {
                    None
                } else {
                    Some(
                        (0..session_len + 16)
                            .map(|i| g_global.get(base + i).copied().unwrap_or(0.5))
                            .collect(),
                    )
                };
                let c_slice: Option<Vec<f32>> = if disable_cg {
                    None
                } else {
                    Some(
                        (0..session_len + 16)
                            .map(|i| c_global.get(base + i).copied().unwrap_or(0.0))
                            .collect(),
                    )
                };
                let r_slice: Option<Vec<f32>> = if disable_cg {
                    None
                } else {
                    Some(
                        (0..session_len + 16)
                            .map(|i| r_global.get(base + i).copied().unwrap_or(0.5))
                            .collect(),
                    )
                };
                let sam = render_track(
                    &self.bank,
                    &mut caches,
                    &events,
                    session_len,
                    false,
                    Some(&scale_curve),
                    Some(&pitch_curve),
                    Some(&dyn_slice),
                    vib_slice.as_deref(),
                    g_slice.as_deref(),
                    c_slice.as_deref(),
                    r_slice.as_deref(),
                );
                let start = pre * 256;
                let n_copy = (take * 256).min(sam.len().saturating_sub(start));
                if n_copy > 0 {
                    out[chunk_start * 256..chunk_start * 256 + n_copy]
                        .copy_from_slice(&sam[start..start + n_copy]);
                }
            }
            chunk_start += chunk_blocks;
        }
        drop(caches);
        for &(index, variation) in &breath_notes {
            let Some(sample) = self.breaths.sample(variation) else {
                continue;
            };
            let note = ordered[index];
            let start = seconds_to_sample(note.start_seconds);
            let end = seconds_to_sample(note.end_seconds).max(start);
            let target_len = end - start;
            if target_len == 0 {
                continue;
            }
            let fitted = fit_to_length(&sample, target_len);
            let velocity_gain = (f32::from(note.velocity) / 64.0).clamp(0.0, 2.0);
            if start >= out.len() {
                continue;
            }
            let copy = fitted.len().min(out.len() - start);
            for (offset, value) in fitted.iter().take(copy).enumerate() {
                out[start + offset] += *value * velocity_gain;
            }
        }
        Ok(Arc::from(out))
    }

    /// Renders a phrase, reusing cached PCM when possible.
    pub fn render_phrase_cached(&self, notes: &[PhraseNote]) -> Result<PhraseRender> {
        self.render_phrase_cached_with_cc(notes, &[], &V4TickMap::default())
    }

    pub fn render_prepared_phrase_cached(&self, prepared: &PreparedPhrase) -> Result<PhraseRender> {
        self.render_phrase_cached_with_cc(&prepared.notes, &prepared.cc_points, &prepared.tick_map)
    }

    fn render_phrase_cached_with_cc(
        &self,
        notes: &[PhraseNote],
        cc_points: &[(f64, String, i64)],
        tick_map: &V4TickMap,
    ) -> Result<PhraseRender> {
        let key = phrase_cache_key(notes, cc_points, tick_map);
        {
            let mut cache = self
                .phrase_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(samples) = cache.get(&key) {
                return Ok(PhraseRender {
                    samples,
                    generated: false,
                });
            }
        }
        let samples = self.render_phrase_with_cc(notes, cc_points, tick_map)?;
        let mut cache = self
            .phrase_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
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
        self.cached_phrase_with_cc(notes, &[], &V4TickMap::default())
    }

    pub fn cached_prepared_phrase(&self, prepared: &PreparedPhrase) -> Result<Option<Arc<[f32]>>> {
        self.cached_phrase_with_cc(&prepared.notes, &prepared.cc_points, &prepared.tick_map)
    }

    fn cached_phrase_with_cc(
        &self,
        notes: &[PhraseNote],
        cc_points: &[(f64, String, i64)],
        tick_map: &V4TickMap,
    ) -> Result<Option<Arc<[f32]>>> {
        let key = phrase_cache_key(notes, cc_points, tick_map);
        let mut cache = self
            .phrase_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(cache.get(&key))
    }

    /// Renders a live phrase for streaming playback.
    pub fn render_live_phrase(&self, notes: &[PhraseNote]) -> Result<LivePhraseRender> {
        let phrase = self.render_phrase_cached(notes)?;
        Ok(LivePhraseRender {
            samples: phrase.samples,
            sample_rate: SAMPLE_RATE,
            generated: phrase.generated,
        })
    }

    pub fn render_live_prepared_phrase(
        &self,
        prepared: &PreparedPhrase,
    ) -> Result<LivePhraseRender> {
        let phrase = self.render_prepared_phrase_cached(prepared)?;
        Ok(LivePhraseRender {
            samples: phrase.samples,
            sample_rate: SAMPLE_RATE,
            generated: phrase.generated,
        })
    }
}

fn step_curve_from_cc(
    points: &[(f64, String, i64)],
    id: &str,
    default: f32,
    len: usize,
) -> Vec<f32> {
    let mut pts: Vec<(i64, f32)> = Vec::new();
    for (sec, point_id, value) in points {
        if point_id != id {
            continue;
        }
        let ms_i = (*sec * 1000.0) as i64;
        let x = (ms_i as f32) * 0.001f32 * SAMPLE_RATE as f32 / 256.0f32;
        let q = (2.0f32 * x + 0.5f32).round_ties_even() as i64;
        let blk = (q >> 1).max(0);
        pts.push((blk, crate::render::style::scale_style_cc(*value)));
    }
    let mut out = vec![default; len];
    if pts.is_empty() {
        return out;
    }
    pts.sort_by_key(|point| point.0);
    let mut uniq: Vec<(i64, f32)> = Vec::with_capacity(pts.len());
    for (block, value) in pts {
        if let Some(last) = uniq.last_mut() {
            if last.0 == block {
                last.1 = value;
                continue;
            }
        }
        uniq.push((block, value));
    }
    let mut pi = 0usize;
    let mut cur = default;
    for (b, slot) in out.iter_mut().enumerate() {
        while pi < uniq.len() && uniq[pi].0 <= b as i64 {
            cur = uniq[pi].1;
            pi += 1;
        }
        *slot = cur;
    }
    out
}

fn plain_start_block(start_seconds: f64) -> u32 {
    let ms_i = (start_seconds * 1000.0) as i64;
    let x = (ms_i as f32) * 0.001f32 * SAMPLE_RATE as f32 / 256.0f32;
    let q = (2.0f32 * x + 0.5f32).round_ties_even() as i64;
    (q >> 1).max(0) as u32
}

fn raw_start_block(start_seconds: f64) -> u32 {
    let ms_i = (start_seconds * 1000.0) as i64;
    let x = (ms_i as f32) * 0.001f32 * SAMPLE_RATE as f32 / 256.0f32;
    let q = (2.0f32 * x + 0.5f32).round_ties_even() as i64;
    let mut sb = (q >> 1).max(0) as u32;
    match crate::config::var("V4_SB_MODE").as_deref() {
        Some("floor") => {
            sb = ((start_seconds / BLOCK_SEC).floor()).max(0.0) as u32;
        }
        Some("round") => {
            sb = ((start_seconds / BLOCK_SEC + 0.5).floor()).max(0.0) as u32;
        }
        Some("floor_ms") => {
            sb = ((ms_i as f64) / (256000.0 / 44_100.0)).floor().max(0.0) as u32;
        }
        Some("trunc") => {
            let qq = ((2.0f64 * (x as f64)) + 0.5f64).floor() as i64;
            sb = (qq >> 1).max(0) as u32;
        }
        Some("thr") => {
            let c = crate::config::parse::<f64>("V4_SB_THR_C").unwrap_or(0.46875);
            sb = ((x as f64) + c).floor().max(0.0) as u32;
        }
        _ => {}
    }
    sb
}

fn note_length(start_seconds: f64, end_seconds: f64, sb: u32) -> u32 {
    if crate::config::flag("V4_END_BLK") {
        let e_ms = (end_seconds * 1000.0) as i64;
        let xe = (e_ms as f32) * 0.001f32 * SAMPLE_RATE as f32 / 256.0f32;
        let qe = (2.0f32 * xe + 0.5f32).round_ties_even() as i64;
        let eb_e = (qe >> 1).max(0) as u32;
        eb_e.saturating_sub(sb).max(1)
    } else if crate::config::flag("V4_LEN_ROUND") {
        let secs_per_block = 256.0 / SAMPLE_RATE as f64;
        ((end_seconds - start_seconds) / secs_per_block)
            .round()
            .max(1.0) as u32
    } else {
        ((end_seconds - start_seconds) / BLOCK_SEC).floor().max(1.0) as u32
    }
}

fn seconds_to_sample(seconds: f64) -> usize {
    if seconds.is_finite() && seconds > 0.0 {
        (seconds * SAMPLE_RATE as f64).round().min(1_000_000_000.0) as usize
    } else {
        0
    }
}

fn note_blocks_all(notes: &[&PhraseNote]) -> Vec<(u32, u32)> {
    let block_ms = 256.0 * 1000.0 / 44_100.0;
    let sched_sbs: Option<Vec<u32>> = match (
        crate::config::parse::<u32>("V4_SCHED_W"),
        crate::config::parse::<u32>("V4_SCHED_PRE").or(Some(512)),
    ) {
        (Some(w), Some(pre)) if w > 0 => {
            let simple: Vec<u32> = notes
                .iter()
                .map(|note| plain_start_block(note.start_seconds))
                .collect();
            let max_s = simple.iter().copied().max().unwrap_or(0);
            let mut out = simple.clone();
            let mut c = 0u32;
            while c <= max_s {
                let end = c.saturating_add(w);
                let base = c.saturating_sub(pre);
                let mut k = 0i64;
                for (idx, note) in notes.iter().enumerate() {
                    let sb = simple[idx];
                    if sb < base || sb >= end {
                        continue;
                    }
                    let ms = note.start_seconds * 1000.0;
                    let st = (ms - base as f64 * block_ms).floor();
                    let adj = st - (k as f64) * block_ms;
                    let sta = (adj + 0.5).floor().max(0.0).min(16383.0) as i64;
                    let xs = (sta as f32) * 0.001f32 * 44_100.0f32 / 256.0f32;
                    let qs = (2.0f32 * xs + 0.5f32).round_ties_even() as i64;
                    if sb >= c {
                        out[idx] = (base as i64 + k + (qs >> 1)).max(0) as u32;
                    }
                    k += 1;
                }
                c = c.saturating_add(w);
            }
            Some(out)
        }
        _ => None,
    };
    let win_base: Option<u32> = crate::config::parse::<u32>("V4_WIN_BASE");
    let mut win_k: i64 = 0;
    let mut out = Vec::with_capacity(notes.len());
    for (idx, note) in notes.iter().enumerate() {
        let ms_i = (note.start_seconds * 1000.0) as i64;
        let mut sb = raw_start_block(note.start_seconds);
        if let Some(wb) = win_base {
            let base_ms = wb as f64 * block_ms;
            if (ms_i as f64) >= base_ms - 1e-9 {
                let st = (ms_i as f64) - base_ms;
                let adj = st - (win_k as f64) * block_ms;
                let sta = (adj + 0.5).floor().max(0.0).min(16383.0) as i64;
                let xs = (sta as f32) * 0.001f32 * 44_100.0f32 / 256.0f32;
                let qs = (2.0f32 * xs + 0.5f32).round_ties_even() as i64;
                sb = (wb as i64 + win_k + (qs >> 1)).max(0) as u32;
                win_k += 1;
            }
        }
        if let Some(ref sched) = sched_sbs
            && idx < sched.len()
        {
            sb = sched[idx];
        }
        let len = note_length(note.start_seconds, note.end_seconds, sb);
        out.push((sb, sb + len));
    }
    out
}

fn pitch_curve_cents(note: &PhraseNote, ms: f32) -> f32 {
    let points = &note.pitch_curve;
    if points.is_empty() {
        return 0.0;
    }
    let i = points.partition_point(|p| p.0 <= ms);
    if i == 0 {
        return points.first().map_or(0.0, |p| p.1 * 10.0);
    }
    let a = &points[i - 1];
    let Some(b) = points.get(i) else {
        return a.1 * 10.0;
    };
    let t = ((ms - a.0) / (b.0 - a.0).max(0.001)).clamp(0.0, 1.0);
    if a.2 == 4 && points.len() > 2 {
        let prev = points[i.saturating_sub(2)];
        let next = points.get(i + 1).unwrap_or(b);
        let dx = b.0 - a.0;
        let m0 = dx * (b.1 - prev.1) / (b.0 - prev.0).max(0.001);
        let m1 = dx * (next.1 - a.1) / (next.0 - a.0).max(0.001);
        let smooth = t * t * (3.0 - 2.0 * t);
        return 10.0 * (a.1 + (b.1 - a.1) * smooth + t * (1.0 - t) * ((1.0 - t) * m0 - t * m1));
    }
    use std::f32::consts::{FRAC_PI_2, PI};
    let t = match a.2 {
        0 | 4 => (1.0 - (t * PI).cos()) * 0.5,
        2 => 1.0 - (t * FRAC_PI_2).cos(),
        3 => (t * FRAC_PI_2).sin(),
        _ => t,
    };
    (a.1 + (b.1 - a.1) * t) * 10.0
}

fn vibrato_cents(vibrato: [f32; 8], elapsed_ms: f32, duration_ms: f32) -> f32 {
    if duration_ms <= 0.0 {
        return 0.0;
    }
    let [
        length,
        period,
        depth,
        fade_in,
        fade_out,
        shift,
        drift,
        _vol_link,
    ] = vibrato;
    let len = length.clamp(0.0, 100.0) / 100.0;
    let t = elapsed_ms / duration_ms;
    if len == 0.0 || t < 1.0 - len {
        return 0.0;
    }
    let u = (t - 1.0 + len) / len;
    let gain = (u * 100.0 / fade_in.max(0.001))
        .min((1.0 - u) * 100.0 / fade_out.max(0.001))
        .clamp(0.0, 1.0);
    let phase = u * duration_ms * len / period.max(5.0) + shift / 100.0;
    let wave = (phase * std::f32::consts::TAU).sin();
    (wave + drift / 100.0) * gain * depth
}

#[derive(Clone, Debug, Default)]
struct PhraseCache {
    entries: HashMap<PhraseCacheKey, Arc<[f32]>>,
    order: VecDeque<(PhraseCacheKey, usize)>,
    bytes: usize,
}

impl PhraseCache {
    fn get(&mut self, key: &PhraseCacheKey) -> Option<Arc<[f32]>> {
        let samples = self.entries.get(key).cloned()?;
        if let Some(index) = self.order.iter().position(|(entry, _)| entry == key)
            && let Some(entry) = self.order.remove(index)
        {
            self.order.push_back(entry);
        }
        Some(samples)
    }

    fn insert(&mut self, key: PhraseCacheKey, samples: Arc<[f32]>) {
        let bytes = samples.len() * std::mem::size_of::<f32>();
        if bytes > PHRASE_CACHE_BYTES {
            return;
        }
        if let Some(previous) = self.entries.remove(&key) {
            self.bytes = self
                .bytes
                .saturating_sub(previous.len() * std::mem::size_of::<f32>());
            self.order.retain(|(entry, _)| entry != &key);
        }
        self.entries.insert(key, samples);
        self.order.push_back((key, bytes));
        self.bytes += bytes;
        while self.bytes > PHRASE_CACHE_BYTES || self.entries.len() > PHRASE_CACHE_ENTRIES {
            if let Some((oldest, oldest_bytes)) = self.order.pop_front() {
                self.entries.remove(&oldest);
                self.bytes = self.bytes.saturating_sub(oldest_bytes);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct PhraseCacheKey {
    first: u64,
    second: u64,
}

fn phrase_cache_key(
    notes: &[PhraseNote],
    cc_points: &[(f64, String, i64)],
    tick_map: &V4TickMap,
) -> PhraseCacheKey {
    let mut first = std::collections::hash_map::DefaultHasher::new();
    let mut second = std::collections::hash_map::DefaultHasher::new();
    0x5634_766f_6963_6534_u64.hash(&mut first);
    0x5634_766f_6963_6535_u64.hash(&mut second);
    for note in notes {
        note.rows.hash(&mut first);
        note.rows.hash(&mut second);
        note.lyric.hash(&mut first);
        note.lyric.hash(&mut second);
        note.start_seconds.to_bits().hash(&mut first);
        note.end_seconds.to_bits().hash(&mut second);
        note.pitch.hash(&mut first);
        note.tuning_cents.hash(&mut second);
        note.velocity.hash(&mut first);
        for value in note.vibrato {
            value.to_bits().hash(&mut first);
            value.to_bits().hash(&mut second);
        }
        note.pitch_curve.len().hash(&mut first);
        note.pitch_curve.len().hash(&mut second);
        for &(x, y, shape) in &note.pitch_curve {
            x.to_bits().hash(&mut first);
            y.to_bits().hash(&mut second);
            shape.hash(&mut first);
            shape.hash(&mut second);
        }
        note.style.accent_field.to_bits().hash(&mut first);
        note.style.decay_field.to_bits().hash(&mut second);
        note.style.opening_field.to_bits().hash(&mut first);
        note.style.bend_dep_field.to_bits().hash(&mut second);
        note.style.bend_len1_field.to_bits().hash(&mut first);
        note.style.bend_len2_field.to_bits().hash(&mut second);
        note.style.reset_bend_len_field.to_bits().hash(&mut first);
        note.style
            .release_base_len_field
            .to_bits()
            .hash(&mut second);
        note.style.reset_offset_field.to_bits().hash(&mut first);
        note.style.transition_amp_field.to_bits().hash(&mut second);
        note.style.tail_fall_field.to_bits().hash(&mut first);
        note.style.rise_port.hash(&mut second);
        note.style.fall_port.hash(&mut first);
        note.vib_dep.hash(&mut second);
        note.vib_rate.hash(&mut first);
        note.has_vib_type.hash(&mut second);
        note.start_tick.hash(&mut first);
        note.dur_ticks.hash(&mut second);
    }
    tick_map.resolution.hash(&mut first);
    tick_map.tempos.len().hash(&mut second);
    for &(tick, bpm) in &tick_map.tempos {
        tick.to_bits().hash(&mut first);
        bpm.to_bits().hash(&mut second);
    }
    cc_points.len().hash(&mut first);
    cc_points.len().hash(&mut second);
    for (sec, id, value) in cc_points {
        sec.to_bits().hash(&mut first);
        id.hash(&mut second);
        value.hash(&mut first);
    }
    PhraseCacheKey {
        first: first.finish(),
        second: second.finish(),
    }
}

// ---------------------------------------------------------------------------
// Engine cache and keyboard preview
// ---------------------------------------------------------------------------

struct EngineCacheEntry {
    stamp: u64,
    engine: Arc<V4Engine>,
}

fn engine_cache() -> &'static Mutex<VecDeque<(PathBuf, EngineCacheEntry)>> {
    static CACHE: OnceLock<Mutex<VecDeque<(PathBuf, EngineCacheEntry)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn path_stamp(path: &Path) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    if let Ok(metadata) = fs::metadata(path) {
        metadata.len().hash(&mut hasher);
        metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|time| time.as_nanos())
            .hash(&mut hasher);
    }
    hasher.finish()
}

fn engine_stamp(bank: &VoiceBank) -> u64 {
    path_stamp(&bank.ddb_path) ^ path_stamp(&bank.ddi_path).rotate_left(17)
}

pub fn load_cached(path: &Path) -> Result<Arc<V4Engine>> {
    let bank = load_bank_for_path(path)?;
    let key = bank.ddb_path.clone();
    let stamp = engine_stamp(&bank);
    {
        let mut cache = engine_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(index) = cache.iter().position(|(path, _)| path == &key) {
            let entry = cache.remove(index).unwrap();
            if entry.1.stamp == stamp {
                let engine = entry.1.engine.clone();
                cache.push_back((key, entry.1));
                return Ok(engine);
            }
        }
    }
    let engine = Arc::new(V4Engine::load(&bank.voice_path)?);
    let mut cache = engine_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.retain(|(path, _)| path != &key);
    cache.push_back((
        key,
        EngineCacheEntry {
            stamp,
            engine: engine.clone(),
        },
    ));
    while cache.len() > ENGINE_CACHE_ENTRIES {
        cache.pop_front();
    }
    Ok(engine)
}

/// Renders a short vowel through the voice for the keyboard preview.
pub fn render_keyboard_preview(
    request: &KeyboardPreviewRequest,
) -> std::result::Result<KeyboardReference, String> {
    render_keyboard_preview_inner(request).map_err(|error| format!("{error:#}"))
}

fn render_keyboard_preview_inner(request: &KeyboardPreviewRequest) -> Result<KeyboardReference> {
    ensure!(
        (0..=127).contains(&request.tone),
        "preview tone must be 0-127"
    );
    let engine = load_cached(&request.voicebank_path)?;
    let language = request.language.clone();
    let vowel = if language
        .as_deref()
        .is_some_and(|value| value.to_ascii_lowercase().contains("english"))
    {
        if engine.bank.phonemes.contains_key("V") {
            "V".to_owned()
        } else {
            default_vowel(&engine.bank)
        }
    } else {
        default_vowel(&engine.bank)
    };
    let input = PhraseNoteInput {
        lyric: vowel,
        manual_phones: None,
        start_seconds: 0.0,
        end_seconds: 0.8,
        silence_before_seconds: 0.0,
        pitch: request.tone,
        tuning_cents: 0,
        velocity: 64,
        vibrato: [0.0; 8],
        pitch_curve: Vec::new(),
        note_style: Vec::new(),
        part_style: Vec::new(),
        vib_dep: Vec::new(),
        vib_rate: Vec::new(),
        start_tick: 0,
        dur_ticks: 0,
    };
    let prepared = engine.prepare_phrase_with_language(&[input], &[], language.as_deref())?;
    let samples = engine.render_prepared_phrase(&prepared)?;
    let end = (1.05 * SAMPLE_RATE as f64).round() as usize;
    let end = end.min(samples.len());
    ensure!(end > 0, "VOCALOID4 keyboard preview rendered no audio");
    Ok(KeyboardReference {
        samples: samples[..end].to_vec(),
        sample_rate: SAMPLE_RATE,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::ddi_vbank::PhonemeInfo;
    use std::io::Write as _;
    use zip::write::SimpleFileOptions;

    fn fixture_tar_xz(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let xz = lzma_rust2::XzWriter::new(
            std::io::BufWriter::new(file),
            lzma_rust2::XzOptions::with_preset(1),
        )
        .unwrap();
        let mut builder = tar::Builder::new(xz);
        for (name, bytes) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_mtime(0);
            header.set_uid(0);
            header.set_gid(0);
            builder.append_data(&mut header, *name, *bytes).unwrap();
        }
        let xz = builder.into_inner().unwrap();
        let mut buf = xz.finish().unwrap();
        use std::io::Write as _;
        buf.flush().unwrap();
    }

    fn fixture_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut archive = zip::ZipWriter::new(file);
        for (name, bytes) in entries {
            archive
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            archive.write_all(bytes).unwrap();
        }
        archive.finish().unwrap();
    }

    #[test]
    fn phrase_ranges_and_origin_match_phrase_contract() {
        let notes = [
            PhraseTiming {
                start_seconds: 0.0,
                end_seconds: 0.2,
            },
            PhraseTiming {
                start_seconds: 0.25,
                end_seconds: 0.4,
            },
            PhraseTiming {
                start_seconds: 0.9,
                end_seconds: 1.0,
            },
        ];
        assert_eq!(phrase_ranges(&notes), [0..2, 2..3]);
        let origin = phrase_audio_origin(1000.0, 44_100, 44_100);
        assert_eq!(origin.output_start_frame, 39_690);
        assert_eq!(origin.source_offset_frames, 0);
        let clipped = phrase_audio_origin(50.0, 44_100, 44_100);
        assert_eq!(clipped.output_start_frame, 0);
        assert_eq!(clipped.source_offset_frames, 2_205);
        assert_eq!(phrase_barrier_end_frame(44_100, 44_100), 48_510);
    }

    #[test]
    fn clean_voicebank_json_zip_is_scanned_installed_and_deduplicated() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("v4-adapter-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let manifest = br#"{
          "format": "vocaloid4-voicebank",
          "format_version": 1,
          "name": "RIN_SP",
          "id": "TESTID",
          "ddb": "CV_RIN.ddb",
          "ddi": "CV_RIN.ddi",
          "vvd": "CV_RIN.vvd",
          "icon": "wizard_image.bmp",
          "portrait": "wizard_image.bmp"
        }"#;
        let archive = root.join("RIN_SP__TESTID.zip");
        fixture_zip(
            &archive,
            &[
                ("RIN_SP/voicebank.json", manifest),
                ("RIN_SP/CV_RIN.ddb", b"DDB!"),
                ("RIN_SP/CV_RIN.ddi", b"DDI!"),
                ("RIN_SP/CV_RIN.vvd", b"VVD!"),
                ("RIN_SP/wizard_image.bmp", b"BMP!"),
                ("RIN_SP/breaths/test.wav", b"WAV!"),
                ("RIN_SP/extras/tmp/junk.exe", b"junk"),
            ],
        );
        assert!(archive_is_v4(&archive));
        let banks_dir = root.join("banks");
        let installed = install_voice_choice(&archive, &banks_dir, &mut |_| {}).expect("install");
        assert!(!installed.already_installed);
        assert_eq!(installed.voice.name, "RIN_SP");
        assert_eq!(installed.voice.engine_id, ENGINE_ID);
        assert!(installed.voice.voice_path.ends_with("CV_RIN.ddb"));
        assert!(Path::new(&installed.voice.voice_path).is_file());
        let bank = VoiceBank::from_voice_path(installed.voice.voice_path.clone()).unwrap();
        assert_eq!(bank.bank_id, "TESTID");
        assert_eq!(bank.name, "RIN_SP");
        assert_eq!(bank.folder, "RIN_SP");
        assert!(
            bank.profile
                .as_ref()
                .is_some_and(|p| p.ends_with("wizard_image.bmp"))
        );
        assert!(
            bank.portrait
                .as_ref()
                .is_some_and(|p| p.ends_with("wizard_image.bmp"))
        );
        assert_eq!(scan_voice_banks(&banks_dir).len(), 1);
        assert!(!bank.root.join("extras/tmp/junk.exe").exists());
        assert!(bank.root.join("breaths/test.wav").is_file());
        let again = install_voice_choice(&archive, &banks_dir, &mut |_| {}).expect("reinstall");
        assert!(again.already_installed);
        assert_eq!(again.voice.voice_path, installed.voice.voice_path);

        let other = root.join("other.zip");
        fixture_zip(&other, &[("readme.txt", b"not a voicebank")]);
        assert!(!archive_is_v4(&other));
        assert!(install_voice_choice(&other, &banks_dir, &mut |_| {}).is_err());
        let old = root.join("old.zip");
        fixture_zip(
            &old,
            &[(
                "manifest.json",
                b"{\"format\":\"vocaloid4-voicebank-archive\"}",
            )],
        );
        assert!(!archive_is_v4(&old));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn clean_voicebank_tar_xz_import_reports_unpack_progress() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("v4-tarxz-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let manifest = br#"{
          "format": "vocaloid4-voicebank",
          "format_version": 1,
          "name": "RIN_SP",
          "id": "TESTID",
          "ddb": "CV_RIN.ddb",
          "ddi": "CV_RIN.ddi",
          "vvd": "CV_RIN.vvd",
          "icon": "wizard_image.bmp",
          "portrait": "wizard_image.bmp"
        }"#;
        let archive = root.join("RIN_SP__TESTID.tar.xz");
        fixture_tar_xz(
            &archive,
            &[
                ("RIN_SP/voicebank.json", manifest),
                ("RIN_SP/CV_RIN.ddb", b"DDB!DDB!DDB!"),
                ("RIN_SP/CV_RIN.ddi", b"DDI!"),
                ("RIN_SP/CV_RIN.vvd", b"VVD!"),
                ("RIN_SP/wizard_image.bmp", b"BMP!"),
                ("RIN_SP/breaths/test.wav", b"WAV!"),
            ],
        );
        assert!(archive_is_v4(&archive));
        let banks_dir = root.join("banks");
        let progress_log = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&progress_log);
        let installed = install_voice_choice(&archive, &banks_dir, &mut move |update| {
            log.lock().unwrap().push((update.completed, update.total));
        })
        .expect("install tar.xz");
        let progress = progress_log.lock().unwrap().clone();
        assert!(!installed.already_installed);
        assert_eq!(installed.voice.name, "RIN_SP");
        let bank = VoiceBank::from_voice_path(installed.voice.voice_path.clone()).unwrap();
        assert_eq!(bank.bank_id, "TESTID");
        assert!(bank.root.join("breaths/test.wav").is_file());
        assert!(
            progress.len() >= 2,
            "expected byte progress updates, got {progress:?}"
        );
        assert!(progress.iter().all(|(_, total)| *total > 0));
        assert!(
            progress.windows(2).all(|pair| pair[0].0 <= pair[1].0),
            "progress must be monotonic: {progress:?}"
        );
        assert!(progress.last().unwrap().0 > 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lyric_frontend_resolves_kana_manual_rows_and_english_words() {
        let mut bank = DdiBank {
            sta: HashMap::new(),
            art: HashMap::new(),
            phonemes: HashMap::new(),
            phoneme_groups: HashMap::new(),
            id_to_phoneme: HashMap::new(),
        };
        for (id, name) in [
            (1, "k"),
            (2, "a"),
            (3, "i:"),
            (4, "I"),
            (5, "{"),
            (6, "h"),
            (7, "e"),
            (8, "l"),
            (9, "@"),
            (10, "V"),
            (11, "w"),
            (12, "d"),
            (13, "n"),
            (14, "t"),
            (15, "s"),
            (16, "u:"),
            (17, "@U"),
            (18, "eI"),
            (19, "aI"),
        ] {
            bank.phonemes.insert(
                name.to_owned(),
                PhonemeInfo {
                    name: name.to_owned(),
                    voiced: true,
                    id: Some(id),
                    group: Some("Vowels".to_owned()),
                },
            );
        }
        assert_eq!(
            rows_for_lyric(&bank, "か", None, "japanese"),
            vec!["k".to_owned(), "a".to_owned()]
        );
        assert_eq!(
            rows_for_lyric(&bank, "ka", Some("k a"), "japanese"),
            vec!["k".to_owned(), "a".to_owned()]
        );
        assert_eq!(
            rows_for_lyric(&bank, "ka", None, "japanese"),
            vec!["k".to_owned(), "a".to_owned()]
        );
        assert_eq!(
            rows_for_lyric(&bank, "a+i:", None, "japanese"),
            vec!["a".to_owned(), "i:".to_owned()]
        );
        assert_eq!(rows_for_lyric(&bank, "", None, "japanese"), vec!["a"]);
        let hello = rows_for_lyric(&bank, "hello", None, "english");
        assert!(hello.len() >= 3, "hello rows: {hello:?}");
        assert!(hello.iter().all(|phone| bank.phonemes.contains_key(phone)));
    }

    #[test]
    fn phone_rows_resolve_evec_and_underscore_suffixes() {
        let mut bank = DdiBank {
            sta: HashMap::new(),
            art: HashMap::new(),
            phonemes: HashMap::new(),
            phoneme_groups: HashMap::new(),
            id_to_phoneme: HashMap::new(),
        };
        for (id, name) in [(1, "a"), (2, "i"), (3, "M"), (4, "N\\")] {
            bank.phonemes.insert(
                name.to_owned(),
                PhonemeInfo {
                    name: name.to_owned(),
                    voiced: true,
                    id: Some(id),
                    group: Some("Vowels".to_owned()),
                },
            );
        }
        assert_eq!(
            sanitize_phone_rows(&bank, vec!["i#2".into(), "M_0".into()]),
            vec!["i", "M"]
        );
        assert_eq!(
            sanitize_phone_rows(&bank, vec!["N\\_0".into(), "a".into()]),
            vec!["N\\", "a"]
        );
        assert_eq!(sanitize_phone_rows(&bank, vec!["unknown".into()]), vec!["a"]);
    }
}
