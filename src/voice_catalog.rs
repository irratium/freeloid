use crate::app_assets::IMAGE_TEXTURE_OPTIONS;
use crate::{format_data_size, tr, trn};
use eframe::egui;
use eframe::egui::{Color32, Sense, Stroke};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const DEFAULT_CATALOG_URL: &str = "https://freeloid.com/api/v1/voices";
const PUBLIC_ORIGIN: &str = "https://freeloid.com";
const LOCAL_ORIGIN: &str = "http://127.0.0.1:60404";
const LOCAL_CATALOG_URL: &str = "http://127.0.0.1:60404/api/v1/voices";
const AUTO_CHECK_INTERVAL_SECS: u64 = 6 * 60 * 60;
const RETRY_INTERVAL: Duration = Duration::from_secs(10 * 60);
const ENGINE_NAMES: &[(&str, &str)] = &[
    ("utau", "UTAU"),
    ("synthv", "SynthV"),
    ("v4", "VOCALOID4"),
    ("v6", "VOCALOID6"),
    ("v7", "VOCALOID7"),
];
const CATALOG_CARD_HEIGHT: f32 = 116.;
const CATALOG_ICON_SIZE: f32 = 96.;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CatalogVoice {
    pub engine: String,
    pub id: String,
    pub name: String,
    pub revision: u64,
    pub downloads: u64,
    pub archive_url: String,
    pub archive_file: String,
    pub archive_size: Option<u64>,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub gender: Option<String>,
    #[serde(default)]
    pub engine_version: Option<String>,
    #[serde(default)]
    pub voicebank_version: Option<String>,
    #[serde(default)]
    pub icon_url: Option<String>,
}

#[derive(Default)]
pub struct CatalogLogos {
    pub utau: Option<egui::TextureHandle>,
    pub synthv: Option<egui::TextureHandle>,
    pub v4: Option<egui::TextureHandle>,
    pub v6: Option<egui::TextureHandle>,
    pub v7: Option<egui::TextureHandle>,
    pub fallback: Option<egui::TextureHandle>,
}

impl CatalogLogos {
    fn for_engine(&self, engine: &str) -> Option<&egui::TextureHandle> {
        match engine {
            "utau" => self.utau.as_ref().or(self.fallback.as_ref()),
            "synthv" => self.synthv.as_ref().or(self.fallback.as_ref()),
            "v4" => self.v4.as_ref().or(self.fallback.as_ref()),
            "v6" => self.v6.as_ref().or(self.fallback.as_ref()),
            "v7" => self.v7.as_ref().or(self.fallback.as_ref()),
            _ => self.fallback.as_ref(),
        }
    }
}

impl CatalogVoice {
    fn key(&self) -> String {
        voice_key(&self.engine, &self.id)
    }

    fn matches_search(&self, needle: &str) -> bool {
        needle.is_empty()
            || self.name.to_lowercase().contains(needle)
            || self.id.to_lowercase().contains(needle)
            || self
                .tags
                .iter()
                .any(|tag| tag.to_lowercase().contains(needle))
    }
}

fn voice_key(engine: &str, id: &str) -> String {
    format!("{engine}/{id}")
}

fn engine_name(engine: &str) -> &str {
    ENGINE_NAMES
        .iter()
        .find(|(id, _)| *id == engine)
        .map_or(engine, |(_, name)| name)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn data_root() -> PathBuf {
    crate::app_assets::freeloid_data_dir()
}

fn state_file() -> PathBuf {
    data_root().join("voice-catalog-state.json")
}

#[derive(Deserialize)]
struct RawArchive {
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Deserialize)]
struct RawVoice {
    engine: String,
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    archive_url: Option<String>,
    #[serde(default)]
    archive: Option<RawArchive>,
    #[serde(default)]
    engine_params: Option<serde_json::Value>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    icon_url: Option<String>,
}

#[derive(Deserialize)]
struct RawCatalog {
    #[serde(default)]
    voices: Vec<RawVoice>,
}

fn canonical_public_url(url: &str) -> String {
    for prefix in [LOCAL_ORIGIN, "http://localhost:60404"] {
        if let Some(rest) = url.strip_prefix(prefix) {
            return format!("{PUBLIC_ORIGIN}{rest}");
        }
    }
    url.to_owned()
}

fn normalize_cached_voices(voices: &mut [CatalogVoice]) -> bool {
    let mut changed = false;
    for voice in voices {
        let archive_url = canonical_public_url(&voice.archive_url);
        if archive_url != voice.archive_url {
            voice.archive_url = archive_url;
            changed = true;
        }
        if let Some(icon_url) = voice.icon_url.as_deref() {
            let icon_url = canonical_public_url(icon_url);
            if icon_url != voice.icon_url.as_deref().unwrap_or_default() {
                voice.icon_url = Some(icon_url);
                changed = true;
            }
        }
    }
    changed
}

fn local_server_reachable() -> bool {
    use std::net::{SocketAddr, TcpStream};
    TcpStream::connect_timeout(
        &SocketAddr::from(([127, 0, 0, 1], 60404)),
        Duration::from_millis(150),
    )
    .is_ok()
}

fn request_transport_url(url: &str) -> String {
    if let Some(rest) = url.strip_prefix(PUBLIC_ORIGIN)
        && local_server_reachable()
    {
        return format!("{LOCAL_ORIGIN}{rest}");
    }
    url.to_owned()
}

fn parse_catalog(base_url: &str, body: &str) -> Result<Vec<CatalogVoice>, String> {
    let base = reqwest::Url::parse(base_url).map_err(|error| {
        tr!(
            "catalog.invalid_url",
            "invalid voicebank catalog URL: {error}",
            error = error
        )
    })?;
    let payload: RawCatalog = serde_json::from_str(body).map_err(|error| {
        tr!(
            "catalog.invalid_response",
            "invalid voicebank catalog response: {error}",
            error = error
        )
    })?;
    let mut voices = Vec::new();
    for raw in payload.voices {
        let Some(raw_url) = raw.archive_url.as_deref().map(str::trim) else {
            continue;
        };
        if raw_url.is_empty() || raw.engine.trim().is_empty() || raw.id.trim().is_empty() {
            continue;
        }
        let archive_url = match base.join(raw_url) {
            Ok(url) => canonical_public_url(&url.to_string()),
            Err(_) => continue,
        };
        if !(archive_url.starts_with("https://") || archive_url.starts_with("http://")) {
            continue;
        }
        let archive_file = raw
            .archive
            .as_ref()
            .and_then(|archive| archive.file.as_deref())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .and_then(|name| Path::new(name).file_name())
            .and_then(|name| name.to_str())
            .unwrap_or("voicebank.zip")
            .to_owned();
        let revision = if raw.revision == 0 { 1 } else { raw.revision };
        let name = if raw.name.trim().is_empty() {
            raw.id.clone()
        } else {
            raw.name.trim().to_owned()
        };
        let mut languages = Vec::new();
        let mut gender = None;
        let mut engine_version = None;
        let mut voicebank_version = None;
        let icon_url = raw
            .icon_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .and_then(|value| base.join(value).ok())
            .map(|url| canonical_public_url(&url.to_string()))
            .filter(|url| url.starts_with("https://") || url.starts_with("http://"));
        if let Some(params) = raw
            .engine_params
            .as_ref()
            .and_then(|value| value.as_object())
        {
            if let Some(language) = params.get("language").and_then(|value| value.as_str()) {
                if !language.is_empty() {
                    languages.push(language.to_owned());
                }
            }
            if let Some(items) = params.get("languages").and_then(|value| value.as_array()) {
                for item in items {
                    if let Some(language) = item.as_str()
                        && !language.is_empty()
                        && !languages.iter().any(|existing| existing == language)
                    {
                        languages.push(language.to_owned());
                    }
                }
            }
            gender = params
                .get("gender")
                .and_then(|value| value.as_str())
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
            engine_version = params
                .get("engine_version")
                .and_then(|value| value.as_str())
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
            voicebank_version = params
                .get("voicebank_version")
                .or_else(|| params.get("package_version"))
                .and_then(|value| value.as_str())
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
        }
        voices.push(CatalogVoice {
            engine: raw.engine.trim().to_owned(),
            id: raw.id.trim().to_owned(),
            name,
            revision,
            downloads: raw.downloads,
            archive_url,
            archive_file,
            archive_size: raw.archive.and_then(|archive| archive.size),
            languages,
            tags: raw
                .tags
                .into_iter()
                .map(|tag| tag.trim().to_owned())
                .filter(|tag| !tag.is_empty())
                .collect(),
            gender,
            engine_version,
            voicebank_version,
            icon_url,
        });
    }
    voices.sort_by(|left, right| {
        right
            .downloads
            .cmp(&left.downloads)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
            .then_with(|| left.engine.cmp(&right.engine))
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(voices)
}

fn catalog_urls() -> Vec<String> {
    if let Ok(value) = std::env::var("FREELOID_VOICEBANK_CATALOG_URL") {
        let value = value.trim();
        if !value.is_empty() {
            return vec![value.to_owned()];
        }
    }
    vec![LOCAL_CATALOG_URL.to_owned(), DEFAULT_CATALOG_URL.to_owned()]
}

fn canonical_catalog_base() -> String {
    if let Ok(value) = std::env::var("FREELOID_VOICEBANK_CATALOG_URL") {
        let value = value.trim();
        if !value.is_empty() {
            return value.to_owned();
        }
    }
    DEFAULT_CATALOG_URL.to_owned()
}

fn fetch_catalog() -> Result<Vec<CatalogVoice>, String> {
    let mut last_error = tr!("catalog.no_url", "no voicebank catalog URL available");
    let canonical_base = canonical_catalog_base();
    for url in catalog_urls() {
        let local = url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost");
        let timeout = if local {
            Duration::from_secs(4)
        } else {
            Duration::from_secs(30)
        };
        let client = match reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(if local { 1 } else { 8 }))
            .timeout(timeout)
            .build()
        {
            Ok(client) => client,
            Err(error) => {
                last_error = tr!(
                    "common.http_client_failed",
                    "could not create HTTP client: {error}",
                    error = error
                );
                continue;
            }
        };
        let response = match client
            .get(&url)
            .header("Accept", "application/json")
            .header("Accept-Encoding", "identity")
            .header(
                "User-Agent",
                format!("Freeloid/{}", crate::updates::app_version()),
            )
            .send()
        {
            Ok(response) => response,
            Err(error) => {
                last_error = tr!(
                    "common.network_error",
                    "network error: {error}",
                    error = error
                );
                continue;
            }
        };
        if !response.status().is_success() {
            last_error = tr!(
                "common.http_error",
                "server returned HTTP {status}",
                status = response.status()
            );
            continue;
        }
        let body = match response.text() {
            Ok(body) => body,
            Err(error) => {
                last_error = tr!(
                    "common.read_response_failed",
                    "could not read response: {error}",
                    error = error
                );
                continue;
            }
        };
        match parse_catalog(&canonical_base, &body) {
            Ok(voices) => return Ok(voices),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct InstalledBank {
    engine: String,
    id: String,
    name: String,
    revision: u64,
    root: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct InstalledState {
    #[serde(default)]
    banks: BTreeMap<String, InstalledBank>,
    #[serde(default)]
    last_check_unix: u64,
    #[serde(default)]
    cached_voices: Vec<CatalogVoice>,
    #[serde(default)]
    cached_at_unix: u64,
}

fn load_installed_state() -> InstalledState {
    let path = state_file();
    fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<InstalledState>(&text).ok())
        .unwrap_or_default()
}

fn save_installed_state(state: &InstalledState) {
    let path = state_file();
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(text) = serde_json::to_string_pretty(state) else {
        return;
    };
    let temporary = path.with_extension("json.tmp");
    if fs::write(&temporary, text).is_ok() {
        let _ = fs::rename(temporary, path);
    }
}

fn bank_root_present(bank: &InstalledBank) -> bool {
    let root = Path::new(&bank.root);
    match fs::read_dir(root) {
        Ok(mut entries) => entries.next().is_some(),
        Err(_) => false,
    }
}

fn prune_missing_banks(state: &mut InstalledState) -> bool {
    let before = state.banks.len();
    state.banks.retain(|_, bank| bank_root_present(bank));
    state.banks.len() != before
}

#[derive(Clone, Debug)]
struct InstallProgress {
    key: String,
    name: String,
    stage: String,
    progress: f32,
    eta: Option<Duration>,
    amount: Option<(String, String)>,
    indeterminate: bool,
}

#[derive(Clone, Debug)]
pub struct CatalogEvent {
    pub engine: String,
    pub name: String,
    pub old_root: Option<PathBuf>,
    pub new_root: PathBuf,
}

#[derive(Clone, Debug)]
pub struct CatalogSelection {
    pub engine: String,
    pub root: PathBuf,
}

#[derive(Clone, Debug)]
struct InstallOutcome {
    key: String,
    engine: String,
    id: String,
    name: String,
    revision: u64,
    old_root: Option<PathBuf>,
    new_root: PathBuf,
}

enum InstallMessage {
    Progress {
        key: String,
        stage: String,
        progress: f32,
        eta: Option<Duration>,
        amount: Option<(String, String)>,
        indeterminate: bool,
    },
    Finished {
        result: Result<InstallOutcome, String>,
    },
}

pub struct VoiceCatalog {
    installed: InstalledState,
    voices: Vec<CatalogVoice>,
    loaded: bool,
    loading: bool,
    manual_loading: bool,
    fetch_receiver: Option<Receiver<Result<Vec<CatalogVoice>, String>>>,
    fetch_error: Option<String>,
    last_attempt: Option<Instant>,
    pub window_open: bool,
    picker_open: bool,
    reopen_with_picker: bool,
    search: String,
    engine_filter: String,
    install_queue: VecDeque<CatalogVoice>,
    install_receiver: Option<Receiver<InstallMessage>>,
    install_active: Option<InstallProgress>,
    install_error: Option<String>,
    selection_request: Option<CatalogSelection>,
    picker_rect: Option<egui::Rect>,
    last_picker_size: Option<egui::Vec2>,
    textures: HashMap<String, egui::TextureHandle>,
    icon_failures: HashSet<String>,
    icon_queue: VecDeque<(String, String)>,
    icon_queued: HashSet<String>,
    icon_inflight: Option<String>,
    icon_receiver: Option<Receiver<(String, Result<Vec<u8>, String>)>>,
    #[cfg(test)]
    last_action_rect: Option<egui::Rect>,
    #[cfg(test)]
    last_window_rect: Option<egui::Rect>,
    #[cfg(test)]
    last_card_rect: Option<egui::Rect>,
    #[cfg(test)]
    last_close_rect: Option<egui::Rect>,
    #[cfg(test)]
    last_refresh_rect: Option<egui::Rect>,
    #[cfg(test)]
    last_engine_rects: Vec<egui::Rect>,
    #[cfg(test)]
    suppress_install_threads: bool,
    #[cfg(test)]
    suppress_fetch_threads: bool,
    last_prune_check: Option<Instant>,
}

impl Default for VoiceCatalog {
    fn default() -> Self {
        Self::new()
    }
}

impl VoiceCatalog {
    pub fn new() -> Self {
        migrate_legacy_icon_cache();
        let mut installed = load_installed_state();
        let mut state_changed = prune_missing_banks(&mut installed);
        state_changed |= normalize_cached_voices(&mut installed.cached_voices);
        if state_changed {
            save_installed_state(&installed);
        }
        let cached_voices = installed.cached_voices.clone();
        let loaded = !cached_voices.is_empty();
        Self {
            installed,
            voices: cached_voices,
            loaded,
            loading: false,
            manual_loading: false,
            fetch_receiver: None,
            fetch_error: None,
            last_attempt: None,
            window_open: false,
            picker_open: false,
            reopen_with_picker: false,
            search: String::new(),
            engine_filter: String::new(),
            install_queue: VecDeque::new(),
            install_receiver: None,
            install_active: None,
            install_error: None,
            selection_request: None,
            picker_rect: None,
            last_picker_size: None,
            textures: HashMap::new(),
            icon_failures: HashSet::new(),
            icon_queue: VecDeque::new(),
            icon_queued: HashSet::new(),
            icon_inflight: None,
            icon_receiver: None,
            #[cfg(test)]
            last_action_rect: None,
            #[cfg(test)]
            last_window_rect: None,
            #[cfg(test)]
            last_card_rect: None,
            #[cfg(test)]
            last_close_rect: None,
            #[cfg(test)]
            last_refresh_rect: None,
            #[cfg(test)]
            last_engine_rects: Vec::new(),
            #[cfg(test)]
            suppress_install_threads: false,
            #[cfg(test)]
            suppress_fetch_threads: false,
            last_prune_check: None,
        }
    }

    pub fn set_picker_rect(&mut self, rect: Option<egui::Rect>) {
        self.picker_rect = rect;
    }

    fn request_icons(&mut self, ctx: &egui::Context, voices: &[CatalogVoice]) {
        let cache_dir = icon_cache_dir();
        for voice in voices {
            let Some(url) = voice.icon_url.as_deref() else {
                continue;
            };
            let key = icon_key(voice);
            if self.textures.contains_key(&key)
                || self.icon_failures.contains(&key)
                || self.icon_queued.contains(&key)
                || self.icon_inflight.as_deref() == Some(key.as_str())
            {
                continue;
            }
            if let Some(bytes) = read_cached_icon(&cache_dir, &key)
                && let Some(texture) = texture_from_bytes(ctx, &key, &bytes)
            {
                self.textures.insert(key, texture);
                continue;
            }
            self.icon_queued.insert(key.clone());
            self.icon_queue.push_back((key, url.to_owned()));
        }
        self.start_next_icon();
    }

    fn start_next_icon(&mut self) {
        if self.icon_receiver.is_some() {
            return;
        }
        let Some((key, url)) = self.icon_queue.pop_front() else {
            return;
        };
        self.icon_queued.remove(&key);
        self.icon_inflight = Some(key.clone());
        let (sender, receiver) = mpsc::channel();
        self.icon_receiver = Some(receiver);
        crate::platform::spawn_worker("voice-catalog-worker", move || {
            let result = fetch_icon_bytes(&url);
            if let Ok(bytes) = &result {
                write_cached_icon(&icon_cache_dir(), &key, bytes);
            }
            let _ = sender.send((key, result));
        });
    }

    pub fn update_count(&self) -> usize {
        self.voices
            .iter()
            .filter(|voice| {
                self.installed
                    .banks
                    .get(&voice.key())
                    .is_some_and(|bank| voice.revision > bank.revision)
            })
            .count()
    }

    fn outdated_voices(&self) -> Vec<CatalogVoice> {
        self.voices
            .iter()
            .filter(|voice| {
                self.installed
                    .banks
                    .get(&voice.key())
                    .is_some_and(|bank| voice.revision > bank.revision)
            })
            .cloned()
            .collect()
    }

    fn auto_check_due(&self) -> bool {
        if self.installed.banks.is_empty() {
            return false;
        }
        if self.loading || self.fetch_receiver.is_some() {
            return false;
        }
        let now = now_unix();
        if self.installed.last_check_unix != 0
            && now.saturating_sub(self.installed.last_check_unix) < AUTO_CHECK_INTERVAL_SECS
        {
            return false;
        }
        if self
            .last_attempt
            .is_some_and(|attempt| attempt.elapsed() < RETRY_INTERVAL)
        {
            return false;
        }
        true
    }

    fn auto_check(&mut self) {
        if std::env::var_os("FREELOID_DISABLE_VOICEBANK_CHECK").is_some() {
            return;
        }
        if self.auto_check_due() {
            self.start_fetch(false);
        }
    }

    fn start_fetch(&mut self, manual: bool) {
        if self.fetch_receiver.is_some() {
            return;
        }
        self.loading = true;
        self.manual_loading = manual;
        self.fetch_error = None;
        self.last_attempt = Some(Instant::now());
        #[cfg(test)]
        if self.suppress_fetch_threads {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        self.fetch_receiver = Some(receiver);
        crate::platform::spawn_worker("voice-catalog-worker", move || {
            let _ = sender.send(fetch_catalog());
        });
    }

    fn prune_missing_installed(&mut self) -> bool {
        if self.install_active.is_some() || self.install_receiver.is_some() {
            return false;
        }
        if prune_missing_banks(&mut self.installed) {
            save_installed_state(&self.installed);
            true
        } else {
            false
        }
    }

    pub fn take_selection_request(&mut self) -> Option<CatalogSelection> {
        self.selection_request.take()
    }

    pub fn refresh_installed_state(&mut self) {
        self.last_prune_check = Some(Instant::now());
        self.prune_missing_installed();
    }

    pub fn open_window(&mut self) {
        self.refresh_installed_state();
        self.window_open = true;
        self.reopen_with_picker = true;
        self.start_fetch(true);
    }

    pub fn set_singer_picker_open(&mut self, open: bool) {
        if self.picker_open == open {
            return;
        }
        self.picker_open = open;
        if open {
            if self.reopen_with_picker {
                self.open_window();
            }
        } else if self.window_open {
            self.window_open = false;
            self.reopen_with_picker = true;
        }
    }

    fn close_window(&mut self) {
        self.window_open = false;
        self.reopen_with_picker = false;
    }

    pub fn start_update_all(&mut self) {
        let voices = self.outdated_voices();
        if voices.is_empty() {
            return;
        }
        self.window_open = true;
        self.reopen_with_picker = true;
        for voice in voices {
            self.enqueue_install(voice);
        }
    }

    fn enqueue_install(&mut self, voice: CatalogVoice) {
        let key = voice.key();
        if self
            .install_active
            .as_ref()
            .is_some_and(|active| active.key == key)
            || self.install_queue.iter().any(|queued| queued.key() == key)
        {
            return;
        }
        self.install_queue.push_back(voice);
        self.start_next_install();
    }

    fn start_next_install(&mut self) {
        if self.install_receiver.is_some() {
            return;
        }
        let Some(voice) = self.install_queue.pop_front() else {
            return;
        };
        #[cfg(test)]
        if self.suppress_install_threads {
            self.install_queue.push_front(voice);
            return;
        }
        let key = voice.key();
        let old_root = self
            .installed
            .banks
            .get(&key)
            .map(|bank| PathBuf::from(&bank.root));
        self.install_error = None;
        self.install_active = Some(InstallProgress {
            key,
            name: voice.name.clone(),
            stage: tr!("catalog.starting_download", "Starting download…"),
            progress: 0.,
            eta: None,
            amount: None,
            indeterminate: true,
        });
        let (sender, receiver) = mpsc::channel();
        self.install_receiver = Some(receiver);
        crate::platform::spawn_worker("voice-catalog-worker", move || {
            let result = perform_install(&voice, old_root, &sender);
            let _ = sender.send(InstallMessage::Finished { result });
        });
    }

    pub fn poll(&mut self, ctx: &egui::Context, status: &mut String) -> Vec<CatalogEvent> {
        if self.install_active.is_none()
            && self.install_receiver.is_none()
            && self
                .last_prune_check
                .is_none_or(|checked| checked.elapsed() >= Duration::from_secs(1))
        {
            self.refresh_installed_state();
        }
        self.auto_check();
        let mut events = Vec::new();
        if let Some(receiver) = self.fetch_receiver.take() {
            match receiver.try_recv() {
                Ok(result) => {
                    self.loading = false;
                    let manual = std::mem::take(&mut self.manual_loading);
                    match result {
                        Ok(voices) => {
                            self.voices = voices;
                            self.loaded = true;
                            self.fetch_error = None;
                            self.installed.last_check_unix = now_unix();
                            self.installed.cached_voices = self.voices.clone();
                            self.installed.cached_at_unix = self.installed.last_check_unix;
                            save_installed_state(&self.installed);
                            let updates = self.update_count();
                            if updates > 0 {
                                *status = tr!(
                                    "catalog.updates_status",
                                    "Voicebank updates available: {updates}. Use Tools → Voicebank catalog…",
                                    updates = updates
                                );
                            } else if manual {
                                *status =
                                    tr!("catalog.up_to_date", "Voicebank catalog is up to date");
                            }
                        }
                        Err(error) => {
                            self.fetch_error = Some(error.clone());
                            if manual {
                                *status = if self.loaded {
                                    tr!(
                                        "catalog.refresh_cached",
                                        "Voicebank catalog refresh failed; showing cached list"
                                    )
                                } else {
                                    tr!(
                                        "catalog.check_failed",
                                        "Voicebank catalog check failed: {error}",
                                        error = error
                                    )
                                };
                            }
                        }
                    }
                }
                Err(TryRecvError::Empty) => {
                    self.fetch_receiver = Some(receiver);
                    ctx.request_repaint_after(Duration::from_millis(100));
                }
                Err(TryRecvError::Disconnected) => {
                    self.loading = false;
                    self.fetch_error = Some(tr!(
                        "catalog.fetch_worker_stopped",
                        "voicebank catalog worker stopped"
                    ));
                }
            }
        }
        if let Some(receiver) = self.install_receiver.take() {
            let mut finished = None;
            for _ in 0..32 {
                match receiver.try_recv() {
                    Ok(InstallMessage::Progress {
                        key,
                        stage,
                        progress,
                        eta,
                        amount,
                        indeterminate,
                    }) => {
                        if let Some(active) = self.install_active.as_mut()
                            && active.key == key
                        {
                            active.stage = stage;
                            active.progress = progress.clamp(0., 1.);
                            active.eta = eta;
                            active.amount = amount;
                            active.indeterminate = indeterminate;
                        }
                    }
                    Ok(InstallMessage::Finished { result }) => {
                        finished = Some(result);
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        finished = Some(Err(tr!(
                            "catalog.install_worker_stopped",
                            "voicebank install worker stopped"
                        )));
                        break;
                    }
                }
            }
            if let Some(result) = finished {
                self.install_active = None;
                match result {
                    Ok(outcome) => {
                        self.installed.banks.insert(
                            outcome.key.clone(),
                            InstalledBank {
                                engine: outcome.engine.clone(),
                                id: outcome.id.clone(),
                                name: outcome.name.clone(),
                                revision: outcome.revision,
                                root: outcome.new_root.to_string_lossy().into_owned(),
                            },
                        );
                        save_installed_state(&self.installed);
                        *status = tr!(
                            "catalog.installed_status",
                            "Installed voicebank: {name}",
                            name = outcome.name
                        );
                        events.push(CatalogEvent {
                            engine: outcome.engine,
                            name: outcome.name,
                            old_root: outcome.old_root,
                            new_root: outcome.new_root,
                        });
                    }
                    Err(error) => {
                        self.install_error = Some(error.clone());
                        *status = tr!(
                            "catalog.install_failed",
                            "Voicebank install failed: {error}",
                            error = error
                        );
                    }
                }
                self.start_next_install();
            } else {
                self.install_receiver = Some(receiver);
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }
        if let Some(receiver) = self.icon_receiver.take() {
            match receiver.try_recv() {
                Ok((key, result)) => {
                    self.icon_inflight = None;
                    match result {
                        Ok(bytes) => {
                            if let Some(texture) = texture_from_bytes(ctx, &key, &bytes) {
                                self.textures.insert(key, texture);
                            } else {
                                self.icon_failures.insert(key);
                            }
                        }
                        Err(_) => {
                            self.icon_failures.insert(key);
                        }
                    }
                    self.start_next_icon();
                }
                Err(TryRecvError::Empty) => {
                    self.icon_receiver = Some(receiver);
                    ctx.request_repaint_after(Duration::from_millis(80));
                }
                Err(TryRecvError::Disconnected) => {
                    self.icon_inflight = None;
                    self.start_next_icon();
                }
            }
        }
        if self.install_receiver.is_some()
            || self.fetch_receiver.is_some()
            || self.icon_receiver.is_some()
            || !self.icon_queue.is_empty()
        {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        events
    }

    pub fn show_window(&mut self, ctx: &egui::Context, status: &mut String, logos: &CatalogLogos) {
        if !self.window_open {
            return;
        }
        let voices = self.voices.clone();
        let installed = self.installed.banks.clone();
        let update_count = self.update_count();
        let active_key = self
            .install_active
            .as_ref()
            .map(|active| active.key.clone());
        let queued_keys = self
            .install_queue
            .iter()
            .map(CatalogVoice::key)
            .collect::<HashSet<_>>();
        let picker_rect = self.picker_rect;
        if let Some(rect) = picker_rect
            && rect.width() > 200.
            && rect.height() > 200.
        {
            self.last_picker_size = Some(rect.size());
        }
        let base_size = picker_rect
            .filter(|rect| rect.width() > 200. && rect.height() > 200.)
            .map(|rect| rect.size())
            .or(self.last_picker_size)
            .unwrap_or_else(|| egui::vec2(560., 640.));
        let desired_size = egui::vec2(
            (base_size.x + 44.).max(420.),
            crate::SINGER_PICKER_WINDOW_HEIGHT,
        );
        self.request_icons(ctx, &voices);
        let textures = self.textures.clone();
        let mut close_requested = false;
        let mut refresh = false;
        #[cfg(test)]
        {
            self.last_close_rect = None;
            self.last_refresh_rect = None;
            self.last_engine_rects.clear();
        }
        let mut install_voice: Option<CatalogVoice> = None;
        let mut select_voice: Option<CatalogVoice> = None;
        let mut update_all = false;

        let mut window = egui::Window::new(tr!("catalog.title", "Voicebank catalog"))
            .id(egui::Id::unique("voicebank_catalog_modal"))
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Foreground)
            .fixed_size(desired_size);
        if let Some(rect) = picker_rect {
            let viewport = ctx.viewport_rect();
            let mut x = rect.right() + 12.;
            let max_x = viewport.right() - desired_size.x - 10.;
            if x > max_x {
                x = max_x;
            }
            let x = x.max(viewport.left() + 10.);
            let y = rect.top().clamp(
                viewport.top() + 8.,
                (viewport.bottom() - desired_size.y - 8.).max(viewport.top() + 8.),
            );
            window = window.fixed_pos(egui::pos2(x, y));
        } else {
            window = window.anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO);
        }

        let accent = egui::Color32::from_rgb(0xE2, 0x2F, 0x4C);
        let accent_bright = egui::Color32::from_rgb(0xEA, 0x60, 0x7A);
        let text = egui::Color32::from_gray(235);
        let muted = egui::Color32::from_gray(160);
        let line = egui::Color32::from_gray(68);
        let card_fill = egui::Color32::from_rgb(43, 44, 51);
        let card_hover = egui::Color32::from_rgb(50, 51, 59);

        let _show_result = window.show(ctx, |ui| {
            let outer_size = desired_size;
            ui.set_min_size(egui::vec2(
                outer_size.x - 16.,
                crate::SINGER_PICKER_WINDOW_HEIGHT - 14.,
            ));
            ui.set_max_size(egui::vec2(
                outer_size.x - 16.,
                crate::SINGER_PICKER_WINDOW_HEIGHT - 14.,
            ));
            ui.spacing_mut().item_spacing.y = 10.;

            ui.horizontal(|ui| {
                let spacing = ui.spacing().item_spacing.x;
                let buttons_width = 190.0;
                let title_width = (ui.available_width() - buttons_width - spacing).max(160.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(title_width, 42.),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.set_width(title_width);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(tr!("catalog.title", "Voicebank catalog"))
                                    .size(21.)
                                    .strong()
                                    .color(text),
                            )
                            .truncate(),
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(tr!(
                                    "catalog.subtitle",
                                    "Download and update voices from freeloid.com"
                                ))
                                .size(11.5)
                                .color(muted),
                            )
                            .truncate(),
                        );
                    },
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 42.),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        let button_size = egui::vec2(32., 32.);
                        let close_response = ui
                            .push_id("catalog-close-button", |ui| {
                                ui.add(
                                    egui::Button::new(
                                        egui::RichText::new("×").size(23.).color(text),
                                    )
                                    .fill(egui::Color32::TRANSPARENT)
                                    .stroke(Stroke::new(1., line))
                                    .corner_radius(egui::CornerRadius::same(8))
                                    .min_size(button_size),
                                )
                                .on_hover_text(tr!("common.close", "Close"))
                            })
                            .inner;
                        #[cfg(test)]
                        {
                            self.last_close_rect = Some(close_response.rect);
                        }
                        if close_response.clicked() {
                            close_requested = true;
                        }
                        ui.add_space(4.);
                        let refresh_button = egui::Button::new(
                            egui::RichText::new(if self.loading {
                                tr!("catalog.loading", "Loading…")
                            } else {
                                tr!("catalog.refresh", "Refresh")
                            })
                            .size(12.5)
                            .color(if self.loading {
                                muted
                            } else {
                                text
                            }),
                        )
                        .fill(egui::Color32::from_rgb(53, 54, 62))
                        .stroke(Stroke::new(1., line))
                        .corner_radius(egui::CornerRadius::same(8))
                        .min_size(egui::vec2(92., 30.));
                        let refresh_response = ui
                            .push_id("catalog-refresh-button", |ui| {
                                ui.add_enabled(!self.loading, refresh_button)
                            })
                            .inner;
                        #[cfg(test)]
                        {
                            self.last_refresh_rect = Some(refresh_response.rect);
                        }
                        if refresh_response.clicked() {
                            refresh = true;
                        }
                        if self.loading {
                            ui.spinner();
                        }
                    },
                );
            });

            if let Some(error) = &self.fetch_error {
                egui::Frame::new()
                    .fill(egui::Color32::from_rgb(64, 34, 34))
                    .stroke(Stroke::new(1., egui::Color32::from_rgb(150, 66, 66)))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            egui::RichText::new(tr!(
                                "catalog.refresh_failed",
                                "Could not refresh catalog: {error}",
                                error = error
                            ))
                            .size(11.5)
                            .color(egui::Color32::from_rgb(255, 190, 170)),
                        );
                    });
            }

            if let Some(progress) = &self.install_active {
                egui::Frame::new()
                    .fill(egui::Color32::from_rgb(34, 35, 42))
                    .stroke(Stroke::new(1., line))
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(&progress.name).strong().color(text));
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&progress.stage).size(11.5).color(muted),
                                )
                                .truncate(),
                            );
                            if !self.install_queue.is_empty() {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            egui::RichText::new(tr!(
                                                "catalog.queued",
                                                "+{count} queued",
                                                count = self.install_queue.len()
                                            ))
                                            .size(11.5)
                                            .color(muted),
                                        );
                                    },
                                );
                            }
                        });
                        let amount = progress.amount.as_ref().map(|(done, total)| {
                            if total.is_empty() {
                                done.clone()
                            } else {
                                format!("{done} / {total}")
                            }
                        });
                        let status = (!progress.indeterminate).then(|| {
                            let percent = (progress.progress.clamp(0., 1.) * 100.).round() as u32;
                            match progress.eta {
                                Some(eta) if progress.progress < 1. => tr!(
                                    "catalog.progress_eta",
                                    "{percent}% · ~{eta} left",
                                    percent = percent,
                                    eta = crate::format_eta(eta)
                                ),
                                _ => tr!(
                                    "catalog.progress_percent",
                                    "{percent}%",
                                    percent = percent
                                ),
                            }
                        });
                        let bar_text = match (amount, status) {
                            (Some(amount), Some(status)) => format!("{amount} · {status}"),
                            (Some(amount), None) => amount,
                            (None, Some(status)) => status,
                            (None, None) => String::new(),
                        };
                        ui.add(
                            egui::ProgressBar::new(progress.progress)
                                .fill(accent)
                                .text(bar_text)
                                .animate(progress.indeterminate)
                                .desired_width(ui.available_width().max(0.)),
                        );
                    });
            }
            if let Some(error) = &self.install_error {
                ui.colored_label(egui::Color32::from_rgb(255, 150, 140), error);
            }

            if update_count > 0 {
                egui::Frame::new()
                    .fill(egui::Color32::from_rgb(61, 30, 39))
                    .stroke(Stroke::new(1., egui::Color32::from_rgb(160, 57, 79)))
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(trn!(
                                    "catalog.updates_available",
                                    update_count,
                                    "{count} voicebank update available",
                                    "{count} voicebank updates available"
                                ))
                                .strong()
                                .color(egui::Color32::from_rgb(255, 210, 190)),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let update_all_clicked = ui
                                        .push_id("catalog-update-all", |ui| {
                                            ui.add(
                                                egui::Button::new(
                                                    egui::RichText::new(tr!(
                                                        "catalog.update_all",
                                                        "Update all"
                                                    ))
                                                    .strong()
                                                    .color(egui::Color32::WHITE),
                                                )
                                                .fill(accent)
                                                .stroke(Stroke::NONE)
                                                .corner_radius(egui::CornerRadius::same(7))
                                                .min_size(egui::vec2(86., 28.)),
                                            )
                                        })
                                        .inner
                                        .clicked();
                                    if update_all_clicked {
                                        update_all = true;
                                    }
                                },
                            );
                        });
                    });
            }

            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text(tr!("catalog.search_placeholder", "Search voices…"))
                    .desired_width(ui.available_width())
                    .margin(egui::Margin::symmetric(9, 6)),
            );
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.;
                let all_label = tr!("common.all", "All");
                for (id, label) in [
                    ("", all_label.as_str()),
                    ("utau", "UTAU"),
                    ("synthv", "SynthV"),
                    ("v4", "VOCALOID4"),
                    ("v6", "VOCALOID6"),
                    ("v7", "VOCALOID7"),
                ] {
                    let selected = self.engine_filter == id;
                    let button =
                        egui::Button::new(egui::RichText::new(label).size(12.).strong().color(
                            if selected {
                                egui::Color32::WHITE
                            } else {
                                muted
                            },
                        ))
                        .fill(if selected {
                            accent
                        } else {
                            egui::Color32::from_rgb(47, 48, 55)
                        })
                        .corner_radius(egui::CornerRadius::same(12))
                        .min_size(egui::vec2(0., 26.));
                    let response = ui
                        .push_id(("catalog-engine", id), |ui| ui.add(button))
                        .inner;
                    #[cfg(test)]
                    self.last_engine_rects.push(response.rect);
                    if response.clicked() {
                        self.engine_filter = id.to_owned();
                    }
                }
            });

            if !self.loaded && self.loading {
                ui.add_space(20.);
                ui.vertical_centered(|ui| {
                    ui.spinner();
                    ui.label(
                        egui::RichText::new(tr!(
                            "catalog.loading_list",
                            "Loading voicebank catalog…"
                        ))
                        .color(muted),
                    );
                });
                return;
            }
            if !self.loaded && !self.loading {
                if self.fetch_error.is_none() {
                    ui.label(
                        egui::RichText::new(tr!(
                            "catalog.not_loaded",
                            "Catalog has not been loaded yet."
                        ))
                        .color(muted),
                    );
                }
                return;
            }

            let needle = self.search.trim().to_lowercase();
            let filtered = voices
                .iter()
                .filter(|voice| {
                    (self.engine_filter.is_empty() || voice.engine == self.engine_filter)
                        && voice.matches_search(&needle)
                })
                .cloned()
                .collect::<Vec<_>>();
            if filtered.is_empty() {
                ui.add_space(12.);
                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new(tr!(
                            "catalog.no_matches",
                            "No voicebanks match the current filter."
                        ))
                        .color(muted),
                    );
                });
                return;
            }
            let list_height = (ui.available_height() - 4.).max(120.);
            egui::ScrollArea::vertical()
                .max_height(list_height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (row_index, voice) in filtered.iter().enumerate() {
                        let key = voice.key();
                        let installed_revision = installed.get(&key).map(|bank| bank.revision);
                        let active = active_key.as_deref() == Some(key.as_str());
                        let busy = active || queued_keys.contains(&key);
                        let needs_update =
                            installed_revision.is_some_and(|rev| voice.revision > rev);
                        let fill = if row_index % 2 == 0 {
                            card_fill
                        } else {
                            card_hover
                        };
                        let stroke_color = if needs_update {
                            egui::Color32::from_rgb(145, 53, 73)
                        } else {
                            egui::Color32::from_gray(58)
                        };
                        let card_width = ui.available_width();
                        let card_height = CATALOG_CARD_HEIGHT;
                        let (card_rect, _) = ui.allocate_exact_size(
                            egui::vec2(card_width, card_height),
                            Sense::hover(),
                        );
                        #[cfg(test)]
                        {
                            self.last_card_rect = Some(card_rect);
                        }
                        let painter = ui.painter();
                        painter.rect_filled(card_rect, 10.0, fill);
                        painter.rect_stroke(
                            card_rect,
                            10.0,
                            Stroke::new(1., stroke_color),
                            egui::StrokeKind::Inside,
                        );
                        if let Some(texture) = logos.for_engine(&voice.engine) {
                            let wm_size = 84.;
                            let wm_rect = egui::Rect::from_min_size(
                                egui::pos2(
                                    card_rect.right() - wm_size - 6.,
                                    card_rect.center().y - wm_size / 2.,
                                ),
                                egui::vec2(wm_size, wm_size),
                            );
                            painter.image(
                                texture.id(),
                                wm_rect,
                                egui::Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)),
                                Color32::from_white_alpha(40),
                            );
                        }
                        let mut content_ui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(card_rect.shrink2(egui::vec2(12., 9.)))
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        );
                        content_ui.spacing_mut().item_spacing.y = 2.;
                        content_ui.horizontal_centered(|ui| {
                            let icon_size = egui::vec2(CATALOG_ICON_SIZE, CATALOG_ICON_SIZE);
                            let key = icon_key(voice);
                            if let Some(texture) = textures.get(&key) {
                                ui.add_sized(
                                    [CATALOG_ICON_SIZE, CATALOG_ICON_SIZE],
                                    egui::Image::new((texture.id(), icon_size))
                                        .fit_to_exact_size(icon_size)
                                        .corner_radius(egui::CornerRadius::same(16)),
                                );
                            } else {
                                let (rect, _) = ui.allocate_exact_size(icon_size, Sense::hover());
                                ui.painter().circle_filled(
                                    rect.center(),
                                    CATALOG_ICON_SIZE * 0.46,
                                    if logos.for_engine(&voice.engine).is_some() {
                                        egui::Color32::from_rgb(54, 55, 64)
                                    } else {
                                        accent
                                    },
                                );
                                ui.painter().text(
                                    rect.center(),
                                    egui::Align2::CENTER_CENTER,
                                    voice.name.chars().next().unwrap_or('?'),
                                    egui::FontId::proportional(CATALOG_ICON_SIZE * 0.4),
                                    Color32::WHITE,
                                );
                            }
                            ui.add_space(4.);
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.;
                                    ui.label(
                                        egui::RichText::new(&voice.name)
                                            .size(15.5)
                                            .strong()
                                            .color(text),
                                    );
                                    if !busy && installed_revision.is_some() && !needs_update {
                                        ui.label(
                                            egui::RichText::new(tr!(
                                                "catalog.installed",
                                                "Installed"
                                            ))
                                            .size(12.)
                                            .color(egui::Color32::from_rgb(120, 205, 150)),
                                        );
                                    }
                                });
                                ui.label(
                                    egui::RichText::new(engine_name(&voice.engine))
                                        .size(10.5)
                                        .strong()
                                        .color(accent_bright),
                                );
                                let mut meta = vec![
                                    tr!("catalog.rev", "rev {rev}", rev = voice.revision),
                                    trn!(
                                        "catalog.downloads",
                                        voice.downloads,
                                        "{count} download",
                                        "{count} downloads"
                                    ),
                                ];
                                if let Some(version) = &voice.engine_version {
                                    meta.push(version.clone());
                                }
                                if let Some(version) = &voice.voicebank_version {
                                    meta.push(format!("v{}", version.trim_start_matches('v')));
                                }
                                if let Some(size) = voice.archive_size {
                                    meta.push(format!("{:.1} MB", size as f64 / (1024. * 1024.)));
                                }
                                ui.label(
                                    egui::RichText::new(meta.join(" · "))
                                        .size(11.5)
                                        .color(muted),
                                );
                                if !voice.languages.is_empty() || voice.gender.is_some() {
                                    ui.horizontal(|ui| {
                                        for language in &voice.languages {
                                            ui.label(
                                                egui::RichText::new(language)
                                                    .size(10.5)
                                                    .color(egui::Color32::from_rgb(240, 160, 178)),
                                            );
                                        }
                                        if let Some(gender) = &voice.gender {
                                            ui.label(
                                                egui::RichText::new(gender)
                                                    .size(10.5)
                                                    .color(egui::Color32::from_rgb(180, 185, 200)),
                                            );
                                        }
                                    });
                                }
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if busy {
                                        ui.label(
                                            egui::RichText::new(if active {
                                                tr!("catalog.installing_button", "Installing…")
                                            } else {
                                                tr!("catalog.queued_button", "Queued…")
                                            })
                                            .size(12.)
                                            .color(muted),
                                        );
                                    } else if let Some(installed_rev) = installed_revision {
                                        if needs_update {
                                            let button = egui::Button::new(
                                                egui::RichText::new(tr!(
                                                    "catalog.update_button",
                                                    "Update"
                                                ))
                                                .strong()
                                                .color(egui::Color32::WHITE),
                                            )
                                            .fill(accent_bright)
                                            .stroke(Stroke::NONE)
                                            .corner_radius(egui::CornerRadius::same(7))
                                            .min_size(egui::vec2(76., 28.));
                                            let response = ui
                                                .push_id(("catalog-action", &key), |ui| {
                                                    ui.add(button)
                                                })
                                                .inner;
                                            #[cfg(test)]
                                            {
                                                self.last_action_rect = Some(response.rect);
                                            }
                                            if response.clicked() {
                                                install_voice = Some(voice.clone());
                                            }
                                            ui.label(
                                                egui::RichText::new(tr!(
                                                    "catalog.installed_rev",
                                                    "installed rev {rev}",
                                                    rev = installed_rev
                                                ))
                                                .size(11.)
                                                .color(muted),
                                            );
                                        } else {
                                            let button = egui::Button::new(
                                                egui::RichText::new(tr!(
                                                    "catalog.select_button",
                                                    "Select"
                                                ))
                                                .strong()
                                                .color(egui::Color32::WHITE),
                                            )
                                            .fill(egui::Color32::from_rgb(53, 54, 62))
                                            .stroke(Stroke::new(1., line))
                                            .corner_radius(egui::CornerRadius::same(7))
                                            .min_size(egui::vec2(76., 28.));
                                            let response = ui
                                                .push_id(("catalog-select", &key), |ui| {
                                                    ui.add(button)
                                                })
                                                .inner;
                                            #[cfg(test)]
                                            {
                                                self.last_action_rect = Some(response.rect);
                                            }
                                            if response.clicked() {
                                                select_voice = Some(voice.clone());
                                            }
                                        }
                                    } else {
                                        let button = egui::Button::new(
                                            egui::RichText::new(tr!(
                                                "catalog.install_button",
                                                "Install"
                                            ))
                                            .strong()
                                            .color(egui::Color32::WHITE),
                                        )
                                        .fill(accent)
                                        .stroke(Stroke::NONE)
                                        .corner_radius(egui::CornerRadius::same(7))
                                        .min_size(egui::vec2(76., 28.));
                                        let response = ui
                                            .push_id(("catalog-action", &key), |ui| ui.add(button))
                                            .inner;
                                        #[cfg(test)]
                                        {
                                            self.last_action_rect = Some(response.rect);
                                        }
                                        if response.clicked() {
                                            install_voice = Some(voice.clone());
                                        }
                                    }
                                },
                            );
                        });
                        ui.add_space(6.);
                    }
                });
        });
        #[cfg(test)]
        {
            self.last_window_rect = _show_result.as_ref().map(|r| r.response.rect);
        }

        if close_requested {
            self.close_window();
        }
        if refresh {
            self.start_fetch(true);
        }
        if let Some(voice) = select_voice {
            if let Some(bank) = self.installed.banks.get(&voice.key()) {
                self.selection_request = Some(CatalogSelection {
                    engine: bank.engine.clone(),
                    root: PathBuf::from(&bank.root),
                });
            }
        }
        if let Some(voice) = install_voice {
            *status = tr!(
                "catalog.installing_status",
                "Installing voicebank: {name}",
                name = voice.name
            );
            self.enqueue_install(voice);
        }
        if update_all {
            self.start_update_all();
            *status = tr!("status.updating_voicebanks", "Updating voicebanks…");
        }
    }
}

fn icon_cache_dir() -> PathBuf {
    data_root().join("voicebank-catalog").join("icons")
}

fn icon_cache_extension(bytes: &[u8]) -> &'static str {
    match image::guess_format(bytes) {
        Ok(image::ImageFormat::Png) => "png",
        Ok(image::ImageFormat::Jpeg) => "jpg",
        Ok(image::ImageFormat::Bmp) => "bmp",
        Ok(image::ImageFormat::WebP) => "webp",
        Ok(image::ImageFormat::Gif) => "gif",
        _ => "img",
    }
}

fn migrate_legacy_icon_cache() {
    let dir = icon_cache_dir();
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("img") {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let extension = icon_cache_extension(&bytes);
        if extension == "img" {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let target = dir.join(format!("{stem}.{extension}"));
        if fs::rename(&path, &target).is_err() {
            let _ = fs::write(&target, &bytes);
            let _ = fs::remove_file(&path);
        }
    }
}

fn read_cached_icon(cache_dir: &Path, key: &str) -> Option<Vec<u8>> {
    const EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "bmp", "webp", "gif", "img"];
    for extension in EXTENSIONS {
        let path = cache_dir.join(format!("{key}.{extension}"));
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if *extension == "img" {
            let detected = icon_cache_extension(&bytes);
            if detected != "img" {
                let target = cache_dir.join(format!("{key}.{detected}"));
                if fs::rename(&path, &target).is_err() {
                    let _ = fs::write(&target, &bytes);
                    let _ = fs::remove_file(&path);
                }
            }
        }
        return Some(bytes);
    }
    None
}

fn write_cached_icon(cache_dir: &Path, key: &str, bytes: &[u8]) {
    if fs::create_dir_all(cache_dir).is_err() {
        return;
    }
    let extension = icon_cache_extension(bytes);
    let path = cache_dir.join(format!("{key}.{extension}"));
    if fs::write(&path, bytes).is_ok() {
        for old_extension in ["png", "jpg", "jpeg", "bmp", "webp", "gif", "img"] {
            if old_extension != extension {
                let old = cache_dir.join(format!("{key}.{old_extension}"));
                if old.exists() {
                    let _ = fs::remove_file(old);
                }
            }
        }
    }
}

fn icon_key(voice: &CatalogVoice) -> String {
    let engine = voice
        .engine
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    let id = voice
        .id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    format!("{engine}-{id}-rev{}", voice.revision)
}

fn texture_from_bytes(ctx: &egui::Context, key: &str, bytes: &[u8]) -> Option<egui::TextureHandle> {
    let decoded = image::load_from_memory(bytes).ok()?.to_rgba8();
    let color = egui::ColorImage::from_rgba_unmultiplied(
        [decoded.width() as usize, decoded.height() as usize],
        decoded.as_raw(),
    );
    Some(ctx.load_texture(format!("catalog-icon:{key}"), color, IMAGE_TEXTURE_OPTIONS))
}

fn fetch_icon_bytes(url: &str) -> Result<Vec<u8>, String> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|error| error.to_string())?;
    let response = client
        .get(request_transport_url(url))
        .header("Accept-Encoding", "identity")
        .header("Accept", "image/*")
        .header(
            "User-Agent",
            format!("Freeloid/{}", crate::updates::app_version()),
        )
        .send()
        .map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    response
        .bytes()
        .map(|bytes| bytes.to_vec())
        .map_err(|error| error.to_string())
}

fn staged_top_and_inner(staging: &Path, root: &Path) -> Result<(PathBuf, PathBuf), String> {
    let staging = fs::canonicalize(staging).map_err(|error| error.to_string())?;
    let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let relative = root.strip_prefix(&staging).map_err(|_| {
        tr!(
            "catalog.outside_staging",
            "installed voicebank is outside the staging folder"
        )
    })?;
    let first = relative
        .components()
        .next()
        .ok_or_else(|| tr!("catalog.no_folder", "installed voicebank has no folder"))?;
    let staged_top = staging.join(first.as_os_str());
    let inner = relative
        .strip_prefix(first.as_os_str())
        .map(Path::to_path_buf)
        .unwrap_or_default();
    Ok((staged_top, inner))
}

fn storage_root(voicebanks_dir: &Path, installed_root: &Path) -> Option<PathBuf> {
    let relative = installed_root.strip_prefix(voicebanks_dir).ok()?;
    let first = relative.components().next()?;
    Some(voicebanks_dir.join(first.as_os_str()))
}

fn unique_folder_name(parent: &Path, base: &str) -> String {
    if !parent.join(base).exists() {
        return base.to_owned();
    }
    for index in 2..10000 {
        let candidate = format!("{base} ({index})");
        if !parent.join(&candidate).exists() {
            return candidate;
        }
    }
    format!("{base}-{}", uuid::Uuid::new_v4())
}

fn progress_fraction(progress: &freeloid_engine_api::VoiceProviderProgress) -> f32 {
    if progress.total == 0 {
        return 0.;
    }
    (progress.completed as f32 / progress.total as f32).clamp(0., 1.)
}

fn send_install_progress(
    sender: &mpsc::Sender<InstallMessage>,
    key: &str,
    stage: &str,
    progress: f32,
    eta: Option<Duration>,
    amount: Option<(String, String)>,
    indeterminate: bool,
) {
    let _ = sender.send(InstallMessage::Progress {
        key: key.to_owned(),
        stage: stage.to_owned(),
        progress: progress.clamp(0., 1.),
        eta,
        amount,
        indeterminate,
    });
}

fn perform_install(
    voice: &CatalogVoice,
    old_root: Option<PathBuf>,
    sender: &mpsc::Sender<InstallMessage>,
) -> Result<InstallOutcome, String> {
    perform_install_in(data_root(), voice, old_root, sender)
}

fn perform_install_in(
    data_root: PathBuf,
    voice: &CatalogVoice,
    old_root: Option<PathBuf>,
    sender: &mpsc::Sender<InstallMessage>,
) -> Result<InstallOutcome, String> {
    let key = voice.key();
    let work_root = data_root.join("voicebank-catalog");
    let download_dir = work_root
        .join("downloads")
        .join(uuid::Uuid::new_v4().to_string());
    let staging_dir = work_root
        .join("staging")
        .join(uuid::Uuid::new_v4().to_string());
    let backup_dir = work_root.join("backups");
    let voicebanks_dir = data_root.join("voicebanks");

    let result = (|| -> Result<InstallOutcome, String> {
        fs::create_dir_all(&download_dir).map_err(|error| error.to_string())?;
        fs::create_dir_all(&staging_dir).map_err(|error| error.to_string())?;
        fs::create_dir_all(&voicebanks_dir).map_err(|error| error.to_string())?;

        let download_stage = tr!(
            "catalog.stage_downloading",
            "Downloading {name}",
            name = voice.name
        );
        send_install_progress(sender, &key, &download_stage, 0., None, None, true);
        let archive_path = download_dir.join(&voice.archive_file);
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(900))
            .build()
            .map_err(|error| {
                tr!(
                    "common.http_client_failed",
                    "could not create HTTP client: {error}",
                    error = error
                )
            })?;
        let mut response = client
            .get(request_transport_url(&voice.archive_url))
            .header("Accept-Encoding", "identity")
            .header(
                "User-Agent",
                format!("Freeloid/{}", crate::updates::app_version()),
            )
            .send()
            .map_err(|error| {
                tr!(
                    "common.download_failed",
                    "download failed: {error}",
                    error = error
                )
            })?;
        if !response.status().is_success() {
            return Err(tr!(
                "common.download_http_failed",
                "download failed: HTTP {status}",
                status = response.status()
            ));
        }
        let expected_size = response
            .content_length()
            .filter(|size| *size > 0)
            .or_else(|| voice.archive_size.filter(|size| *size > 0));
        let mut file = fs::File::create(&archive_path).map_err(|error| error.to_string())?;
        let mut downloaded = 0u64;
        let mut buffer = [0u8; 64 * 1024];
        let mut download_eta = crate::ProgressEta::default();
        let mut last_download_emit = Instant::now();
        loop {
            let read = response.read(&mut buffer).map_err(|error| {
                tr!(
                    "common.download_failed",
                    "download failed: {error}",
                    error = error
                )
            })?;
            if read == 0 {
                break;
            }
            file.write_all(&buffer[..read])
                .map_err(|error| error.to_string())?;
            downloaded += read as u64;
            let ratio = expected_size
                .map(|size| (downloaded as f32 / size as f32).clamp(0., 1.));
            let now = Instant::now();
            let reached_end = expected_size.is_some_and(|size| downloaded >= size);
            if last_download_emit.elapsed() >= Duration::from_millis(100) || reached_end {
                let fraction = ratio.unwrap_or(0.);
                let eta = ratio.and_then(|fraction| download_eta.update(fraction, now));
                let amount = match expected_size {
                    Some(size) => Some((
                        format_data_size(downloaded),
                        format_data_size(size),
                    )),
                    None => Some((format_data_size(downloaded), String::new())),
                };
                send_install_progress(
                    sender,
                    &key,
                    &download_stage,
                    fraction,
                    eta,
                    amount,
                    ratio.is_none(),
                );
                last_download_emit = now;
            }
        }
        drop(file);
        if let Some(expected) = voice.archive_size
            && downloaded != expected
        {
            return Err(tr!(
                "catalog.download_size_mismatch",
                "downloaded size {downloaded} does not match expected {expected}",
                downloaded = downloaded,
                expected = expected
            ));
        }
        match expected_size {
            Some(size) => {
                let fraction = (downloaded as f32 / size as f32).clamp(0., 1.);
                send_install_progress(
                    sender,
                    &key,
                    &download_stage,
                    fraction,
                    Some(Duration::ZERO),
                    Some((format_data_size(downloaded), format_data_size(size))),
                    false,
                );
            }
            None => send_install_progress(
                sender,
                &key,
                &download_stage,
                0.,
                None,
                Some((format_data_size(downloaded), String::new())),
                true,
            ),
        }

        let install_stage = tr!("catalog.stage_installing", "Installing voicebank");
        send_install_progress(sender, &key, &install_stage, 0., None, None, true);
        let is_v4 = voice.engine == crate::model::V4_ENGINE_ID;
        let progress_sender = sender.clone();
        let progress_key = key.clone();
        let progress_stage = install_stage.clone();
        let mut unpack_eta = crate::ProgressEta::default();
        let mut last_unpack_emit = Instant::now();
        let mut progress = move |event: freeloid_engine_api::VoiceProviderProgress| {
            let has_total = event.total > 0;
            let fraction = if has_total {
                progress_fraction(&event)
            } else {
                0.
            };
            let now = Instant::now();
            let eta = has_total
                .then(|| unpack_eta.update(fraction, now))
                .flatten();
            let finished = has_total && event.completed >= event.total;
            if last_unpack_emit.elapsed() >= Duration::from_millis(100) || finished {
                let amount = if has_total && is_v4 {
                    Some((
                        format_data_size(event.completed as u64),
                        format_data_size(event.total as u64),
                    ))
                } else if event.total > 1 {
                    Some((event.completed.to_string(), event.total.to_string()))
                } else {
                    None
                };
                send_install_progress(
                    &progress_sender,
                    &progress_key,
                    &progress_stage,
                    fraction,
                    eta,
                    amount,
                    !has_total,
                );
                last_unpack_emit = now;
            }
        };
        let installed = crate::engine::install_voice_choice(
            &voice.engine,
            &archive_path,
            &staging_dir,
            &mut progress,
        )?;
        let (staged_top, inner_relative) =
            staged_top_and_inner(&staging_dir, &installed.voice.root_path)?;
        if voice.engine == crate::model::V4_ENGINE_ID
            && let Some(bank) =
                freeloid_engine_v4::VoiceBank::from_voice_path(installed.voice.voice_path.clone())
        {
            let _ = crate::save_cropped_bank_portrait(
                &bank.root,
                bank.portrait.as_deref().or(bank.profile.as_deref()),
            );
            let _ = crate::save_cropped_bank_icon(
                &bank.root,
                bank.profile.as_deref().or(bank.portrait.as_deref()),
            );
        }

        let old_storage = old_root
            .as_ref()
            .and_then(|root| storage_root(&voicebanks_dir, root));
        let mut backup_path = None;
        let final_name = if let Some(old_storage) = old_storage.as_ref() {
            if old_storage.exists() {
                fs::create_dir_all(&backup_dir).map_err(|error| error.to_string())?;
                let backup = backup_dir.join(uuid::Uuid::new_v4().to_string());
                fs::rename(old_storage, &backup).map_err(|error| {
                    tr!(
                        "catalog.backup_failed",
                        "could not back up old voicebank: {error}",
                        error = error
                    )
                })?;
                backup_path = Some(backup);
            }
            old_storage
                .file_name()
                .ok_or_else(|| tr!("catalog.invalid_old_folder", "invalid old voicebank folder"))?
                .to_string_lossy()
                .into_owned()
        } else {
            let staged_name = staged_top
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("voicebank");
            unique_folder_name(&voicebanks_dir, staged_name)
        };
        let destination = voicebanks_dir.join(&final_name);
        if let Err(error) = fs::rename(&staged_top, &destination) {
            if let (Some(backup), Some(old_storage)) = (backup_path.as_ref(), old_storage.as_ref())
            {
                let _ = fs::rename(backup, old_storage);
            }
            return Err(tr!(
                "catalog.install_io_failed",
                "could not install voicebank: {error}",
                error = error
            ));
        }
        if let Some(backup) = backup_path {
            let _ = fs::remove_dir_all(backup);
        }
        let new_root = destination.join(inner_relative);
        send_install_progress(
            sender,
            &key,
            &tr!("catalog.stage_installed", "Installed"),
            1.,
            None,
            None,
            false,
        );
        Ok(InstallOutcome {
            key,
            engine: voice.engine.clone(),
            id: voice.id.clone(),
            name: voice.name.clone(),
            revision: voice.revision,
            old_root,
            new_root,
        })
    })();
    let _ = fs::remove_dir_all(&download_dir);
    let _ = fs::remove_dir_all(&staging_dir);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_response_parses_vocaloid4_tar_xz_entries() {
        let body = r#"{
            "voices": [
                {"engine":"v4","id":"miku-v4x","name":"MIKU_V4X","revision":2,"downloads":7,
                 "archive_url":"/api/v1/voices/v4/miku-v4x/archive",
                 "icon_url":"/api/v1/voices/v4/miku-v4x/icon?rev=2",
                 "archive":{"file":"MIKU_V4X__ID.tar.xz","size":845124724}}
            ]
        }"#;
        let voices = parse_catalog("https://freeloid.com/api/v1/voices", body).unwrap();
        assert_eq!(voices.len(), 1);
        let voice = &voices[0];
        assert_eq!(voice.engine, "v4");
        assert_eq!(voice.archive_file, "MIKU_V4X__ID.tar.xz");
        assert_eq!(voice.archive_size, Some(845124724));
        assert_eq!(
            voice.archive_url,
            "https://freeloid.com/api/v1/voices/v4/miku-v4x/archive"
        );
        assert_eq!(
            voice.icon_url.as_deref(),
            Some("https://freeloid.com/api/v1/voices/v4/miku-v4x/icon?rev=2")
        );
        assert_eq!(engine_name("v4"), "VOCALOID4");
    }

    #[test]
    fn vocaloid4_catalog_install_downloads_then_unpacks_and_crops_art() {
        let manifest: &[u8] = br#"{
          "format": "vocaloid4-voicebank",
          "format_version": 1,
          "name": "RIN_SP",
          "id": "TESTID",
          "ddb": "CV_RIN.ddb",
          "ddi": "CV_RIN.ddi",
          "vvd": "CV_RIN.vvd",
          "icon": "icon.png",
          "portrait": "portrait.png"
        }"#;
        let mut image_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            48,
            96,
            image::Rgba([210, 70, 90, 255]),
        ))
        .write_to(
            &mut std::io::Cursor::new(&mut image_bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
        let entries: [(&str, &[u8]); 7] = [
            ("RIN_SP/voicebank.json", manifest),
            ("RIN_SP/CV_RIN.ddb", b"DDB!DDB!"),
            ("RIN_SP/CV_RIN.ddi", b"DDI!"),
            ("RIN_SP/CV_RIN.vvd", b"VVD!"),
            ("RIN_SP/icon.png", &image_bytes),
            ("RIN_SP/portrait.png", &image_bytes),
            ("RIN_SP/breaths/test.wav", b"WAV!"),
        ];
        let mut archive_bytes = Vec::new();
        {
            let cursor = std::io::Cursor::new(&mut archive_bytes);
            let xz = lzma_rust2::XzWriter::new(cursor, lzma_rust2::XzOptions::with_preset(1))
                .unwrap();
            let mut builder = tar::Builder::new(xz);
            for (name, bytes) in entries {
                let mut header = tar::Header::new_gnu();
                header.set_size(bytes.len() as u64);
                header.set_mode(0o644);
                header.set_mtime(0);
                header.set_uid(0);
                header.set_gid(0);
                builder.append_data(&mut header, name, bytes).unwrap();
            }
            let xz = builder.into_inner().unwrap();
            let mut cursor = xz.finish().unwrap();
            cursor.flush().unwrap();
        }

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let body = archive_bytes.clone();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            loop {
                let read = stream.read(&mut buffer).unwrap_or(0);
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(header.as_bytes()).unwrap();
            stream.write_all(&body).unwrap();
            stream.flush().unwrap();
        });

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("test-voice-catalog-v4-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let voice = CatalogVoice {
            engine: "v4".into(),
            id: "testid".into(),
            name: "RIN_SP".into(),
            revision: 1,
            downloads: 0,
            archive_url: format!("http://{address}/RIN_SP__TESTID.tar.xz"),
            archive_file: "RIN_SP__TESTID.tar.xz".into(),
            archive_size: Some(archive_bytes.len() as u64),
            languages: Vec::new(),
            tags: Vec::new(),
            gender: None,
            engine_version: None,
            voicebank_version: None,
            icon_url: None,
        };
        let (sender, receiver) = mpsc::channel();
        let outcome = perform_install_in(root.clone(), &voice, None, &sender);
        server.join().unwrap();
        let outcome = outcome.expect("VOCALOID4 catalog install should succeed");
        assert_eq!(outcome.engine, "v4");
        assert_eq!(outcome.key, "v4/testid");
        assert!(outcome.new_root.join("voicebank.json").is_file());
        assert!(outcome.new_root.join("CV_RIN.ddb").is_file());
        assert!(outcome.new_root.join("breaths/test.wav").is_file());
        assert!(outcome.new_root.join("freeloid-portrait.png").is_file());
        assert!(outcome.new_root.join("freeloid-icon.png").is_file());
        let messages = receiver.try_iter().collect::<Vec<_>>();
        let mut final_progress = None;
        for message in messages {
            if let InstallMessage::Progress {
                key,
                progress,
                eta,
                indeterminate,
                ..
            } = message
            {
                assert_eq!(key, "v4/testid");
                assert!((0. ..=1.).contains(&progress));
                final_progress = Some((progress, eta, indeterminate));
            }
        }
        assert_eq!(final_progress.map(|(progress, _, _)| progress), Some(1.));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn catalog_response_parsing_resolves_urls_and_sorts_by_downloads() {
        let body = r#"{
            "voices": [
                {"engine":"utau","id":"one","name":"One","revision":2,"downloads":3,
                 "archive_url":"/api/v1/voices/utau/one/archive",
                 "icon_url":"/api/v1/voices/utau/one/icon?rev=2",
                 "archive":{"file":"voicebank.zip","size":123}},
                {"engine":"v6","id":"two","name":"Two","downloads":9,
                 "archive_url":"https://cdn.example/two.zip",
                 "archive":{"file":"../bad/two.zip","size":50}},
                {"engine":"synthv","id":"missing","name":"Missing"},
                {"engine":"v7","id":"tagged","name":"Tagged","tags":["megpoid","  Vocaloid  "],
                 "archive_url":"/api/v1/voices/v7/tagged/archive"}
            ]
        }"#;
        let voices = parse_catalog("https://freeloid.com/api/v1/voices", body).unwrap();
        assert_eq!(voices.len(), 3);
        assert_eq!(voices[0].id, "two");
        assert_eq!(voices[0].archive_url, "https://cdn.example/two.zip");
        assert_eq!(voices[0].archive_file, "two.zip");
        assert_eq!(voices[1].id, "one");
        assert_eq!(
            voices[1].archive_url,
            "https://freeloid.com/api/v1/voices/utau/one/archive"
        );
        assert_eq!(voices[1].revision, 2);
        assert_eq!(voices[1].archive_size, Some(123));
        let tagged = voices.iter().find(|voice| voice.id == "tagged").unwrap();
        assert_eq!(tagged.tags, vec!["megpoid", "Vocaloid"]);
        assert!(tagged.matches_search("megpoid"));
        assert!(tagged.matches_search("vocaloid"));
        assert!(!tagged.matches_search("nonexistent"));
        assert_eq!(
            voices[1].icon_url.as_deref(),
            Some("https://freeloid.com/api/v1/voices/utau/one/icon?rev=2")
        );
    }

    #[test]
    fn update_detection_uses_installed_revision() {
        let mut catalog = VoiceCatalog {
            installed: InstalledState::default(),
            voices: Vec::new(),
            loaded: true,
            loading: false,
            manual_loading: false,
            fetch_receiver: None,
            fetch_error: None,
            last_attempt: None,
            window_open: false,
            picker_open: false,
            reopen_with_picker: false,
            search: String::new(),
            engine_filter: String::new(),
            install_queue: VecDeque::new(),
            install_receiver: None,
            install_active: None,
            install_error: None,
            selection_request: None,
            picker_rect: None,
            last_picker_size: None,
            textures: HashMap::new(),
            icon_failures: HashSet::new(),
            icon_queue: VecDeque::new(),
            icon_queued: HashSet::new(),
            icon_inflight: None,
            icon_receiver: None,
            #[cfg(test)]
            last_action_rect: None,
            #[cfg(test)]
            last_window_rect: None,
            #[cfg(test)]
            last_card_rect: None,
            #[cfg(test)]
            last_close_rect: None,
            #[cfg(test)]
            last_refresh_rect: None,
            #[cfg(test)]
            last_engine_rects: Vec::new(),
            #[cfg(test)]
            suppress_install_threads: false,
            #[cfg(test)]
            suppress_fetch_threads: true,
            last_prune_check: None,
        };
        catalog.installed.banks.insert(
            "utau/one".into(),
            InstalledBank {
                engine: "utau".into(),
                id: "one".into(),
                name: "One".into(),
                revision: 2,
                root: "/tmp/one".into(),
            },
        );
        catalog.voices = vec![
            CatalogVoice {
                engine: "utau".into(),
                id: "one".into(),
                name: "One".into(),
                revision: 2,
                downloads: 0,
                archive_url: "https://example.test/one.zip".into(),
                archive_file: "one.zip".into(),
                archive_size: None,
                languages: Vec::new(),
                tags: Vec::new(),
                gender: None,
                engine_version: None,
                voicebank_version: None,
                icon_url: None,
            },
            CatalogVoice {
                engine: "utau".into(),
                id: "two".into(),
                name: "Two".into(),
                revision: 5,
                downloads: 0,
                archive_url: "https://example.test/two.zip".into(),
                archive_file: "two.zip".into(),
                archive_size: None,
                languages: Vec::new(),
                tags: Vec::new(),
                gender: None,
                engine_version: None,
                voicebank_version: None,
                icon_url: None,
            },
        ];
        assert_eq!(catalog.update_count(), 0);
        catalog.voices[0].revision = 3;
        assert_eq!(catalog.update_count(), 1);
        assert_eq!(catalog.outdated_voices()[0].id, "one");
    }

    #[test]
    fn local_catalog_urls_are_canonicalized_to_public_server() {
        assert_eq!(
            canonical_public_url("http://127.0.0.1:60404/api/v1/voices/utau/one/archive"),
            "https://freeloid.com/api/v1/voices/utau/one/archive"
        );
        assert_eq!(
            canonical_public_url("http://localhost:60404/api/v1/voices/utau/one/icon?rev=2"),
            "https://freeloid.com/api/v1/voices/utau/one/icon?rev=2"
        );
        assert_eq!(
            canonical_public_url("https://freeloid.com/x"),
            "https://freeloid.com/x"
        );
        assert_eq!(
            canonical_public_url("https://cdn.example/a.zip"),
            "https://cdn.example/a.zip"
        );
    }

    #[test]
    fn icon_cache_migrates_legacy_img_file_to_real_extension() {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-icon-cache")
            .join(std::process::id().to_string());
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let legacy = base.join("utau-one-rev1.img");
        fs::write(&legacy, [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]).unwrap();
        let bytes = read_cached_icon(&base, "utau-one-rev1").expect("cached icon should load");
        assert_eq!(bytes.len(), 8);
        assert!(base.join("utau-one-rev1.png").is_file());
        assert!(!legacy.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn pruning_installed_banks_removes_missing_and_empty_roots() {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-voicebank-prune")
            .join(std::process::id().to_string());
        let _ = fs::remove_dir_all(&base);
        let present = base.join("present");
        let empty = base.join("empty");
        let missing = base.join("missing");
        fs::create_dir_all(&present).unwrap();
        fs::create_dir_all(&empty).unwrap();
        fs::write(present.join("voice.nofs"), b"voicebank").unwrap();

        let mut state = InstalledState::default();
        for (key, root) in [
            ("utau/present", &present),
            ("utau/empty", &empty),
            ("utau/missing", &missing),
        ] {
            state.banks.insert(
                key.into(),
                InstalledBank {
                    engine: "utau".into(),
                    id: key.split('/').nth(1).unwrap().into(),
                    name: key.into(),
                    revision: 1,
                    root: root.to_string_lossy().into_owned(),
                },
            );
        }
        assert!(prune_missing_banks(&mut state));
        assert_eq!(
            state.banks.keys().cloned().collect::<Vec<_>>(),
            vec!["utau/present".to_owned()]
        );
        assert!(!prune_missing_banks(&mut state));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn folder_helpers_pick_top_level_and_unique_names() {
        let root = std::path::Path::new("/data/voicebanks/bank-1/inner");
        assert_eq!(
            storage_root(std::path::Path::new("/data/voicebanks"), root),
            Some(std::path::PathBuf::from("/data/voicebanks/bank-1"))
        );
        assert_eq!(storage_root(std::path::Path::new("/other"), root), None);
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;

    fn catalog_with_voice() -> VoiceCatalog {
        let mut catalog = VoiceCatalog {
            installed: InstalledState::default(),
            voices: vec![CatalogVoice {
                engine: "utau".into(),
                id: "one".into(),
                name: "One".into(),
                revision: 1,
                downloads: 0,
                archive_url: "http://127.0.0.1:1/one.zip".into(),
                archive_file: "one.zip".into(),
                archive_size: None,
                languages: Vec::new(),
                tags: Vec::new(),
                gender: None,
                engine_version: None,
                voicebank_version: None,
                icon_url: None,
            }],
            loaded: true,
            loading: false,
            manual_loading: false,
            fetch_receiver: None,
            fetch_error: None,
            last_attempt: None,
            window_open: true,
            picker_open: true,
            reopen_with_picker: true,
            search: String::new(),
            engine_filter: String::new(),
            install_queue: VecDeque::new(),
            install_receiver: None,
            install_active: None,
            install_error: None,
            selection_request: None,
            picker_rect: None,
            last_picker_size: None,
            textures: HashMap::new(),
            icon_failures: HashSet::new(),
            icon_queue: VecDeque::new(),
            icon_queued: HashSet::new(),
            icon_inflight: None,
            icon_receiver: None,
            last_action_rect: None,
            last_window_rect: None,
            last_card_rect: None,
            last_close_rect: None,
            last_refresh_rect: None,
            last_engine_rects: Vec::new(),
            suppress_install_threads: true,
            suppress_fetch_threads: true,
            last_prune_check: None,
        };
        catalog.picker_rect = Some(egui::Rect::from_min_size(
            egui::pos2(20., 20.),
            egui::vec2(420., 500.),
        ));
        catalog
    }

    #[test]
    fn catalog_height_is_fixed_regardless_of_voice_count() {
        let ctx = egui::Context::default();
        let logos = CatalogLogos::default();
        let screen = egui::Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(1200., 900.));
        let render = |voice_count: usize, picker_height: f32| {
            let mut catalog = catalog_with_voice();
            catalog.picker_rect = Some(egui::Rect::from_min_size(
                egui::pos2(20., 20.),
                egui::vec2(420., picker_height),
            ));
            let template = catalog.voices[0].clone();
            catalog.voices.clear();
            for index in 0..voice_count {
                let mut voice = template.clone();
                voice.id = format!("voice-{index}");
                voice.name = format!("Voice {index}");
                catalog.voices.push(voice);
            }
            catalog.icon_failures.clear();
            for index in 0..voice_count {
                catalog.icon_failures.insert(format!("utau/voice-{index}"));
            }
            let mut status = String::new();
            let mut rect = None;
            for frame in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(frame as f64 / 60.),
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    catalog.show_window(ui.ctx(), &mut status, &logos);
                });
                output.textures_delta.clear();
                rect = catalog.last_window_rect;
            }
            rect.expect("window rect")
        };
        let small = render(1, 460.);
        let large = render(30, 700.);
        assert!(
            (small.height() - large.height()).abs() < 0.5,
            "height changed with content/picker: small={small:?} large={large:?}"
        );
        assert!(
            (small.height() - 684.).abs() < 0.5,
            "catalog height should match the 684px singer picker: {small:?}"
        );
    }

    #[test]
    fn header_buttons_are_right_aligned_and_hover_does_not_resize_window() {
        let ctx = egui::Context::default();
        let mut catalog = catalog_with_voice();
        let mut status = String::new();
        let logos = CatalogLogos::default();
        let screen = egui::Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(1200., 900.));
        let mut frame_time = 0.0f64;
        let mut frame = |catalog: &mut VoiceCatalog, events: Vec<egui::Event>| {
            frame_time += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(frame_time),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                catalog.show_window(ui.ctx(), &mut status, &logos);
            });
            output.textures_delta.clear();
        };
        frame(&mut catalog, Vec::new());
        frame(&mut catalog, Vec::new());
        let window = catalog.last_window_rect.expect("window rect");
        let close = catalog.last_close_rect.expect("close button rect");
        let refresh = catalog.last_refresh_rect.expect("refresh button rect");
        assert!(
            close.right() <= window.right() && close.right() >= window.right() - 32.,
            "close button should sit near the right edge: window={window:?} close={close:?}"
        );
        assert!(
            refresh.right() <= close.left() && refresh.right() >= close.left() - 16.,
            "refresh button should sit next to close on the right: close={close:?} refresh={refresh:?}"
        );
        let engine = catalog.last_engine_rects[2];
        assert!(
            engine.right() <= window.right(),
            "engine row should fit inside the window: window={window:?} engine={engine:?}"
        );
        let pos = engine.center();
        frame(&mut catalog, vec![egui::Event::PointerMoved(pos)]);
        frame(&mut catalog, vec![egui::Event::PointerMoved(pos)]);
        let hovered = catalog.last_window_rect.expect("hovered window rect");
        assert!(
            (hovered.width() - window.width()).abs() < 0.5
                && (hovered.height() - window.height()).abs() < 0.5,
            "hovering engine buttons must not resize the window: before={window:?} after={hovered:?}"
        );
    }

    #[test]
    fn clicking_install_keeps_catalog_window_open() {
        let ctx = egui::Context::default();
        let mut catalog = catalog_with_voice();
        let mut status = String::new();
        let logos = CatalogLogos::default();
        let screen = egui::Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(1200., 900.));
        let mut frame_time = 0.0f64;
        let mut frame = |catalog: &mut VoiceCatalog, events: Vec<egui::Event>| {
            frame_time += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(frame_time),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                catalog.show_window(ui.ctx(), &mut status, &logos);
            });
            output.textures_delta.clear();
        };
        frame(&mut catalog, Vec::new());
        frame(&mut catalog, Vec::new());
        let rect = catalog
            .last_action_rect
            .expect("install button should exist");
        let pos = rect.center();
        frame(
            &mut catalog,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        frame(
            &mut catalog,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        frame(&mut catalog, Vec::new());
        assert!(
            catalog.window_open,
            "clicking Install closed the catalog window"
        );
        assert_eq!(catalog.install_queue.len(), 1);
        assert_eq!(catalog.install_queue[0].id, "one");
    }

    #[test]
    fn card_action_stays_inside_card_vertical_bounds() {
        let ctx = egui::Context::default();
        let mut catalog = catalog_with_voice();
        let logos = CatalogLogos::default();
        let screen = egui::Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(1200., 900.));
        let mut status = String::new();
        for frame_index in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(frame_index as f64 / 60.0),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                catalog.show_window(ui.ctx(), &mut status, &logos);
            });
            output.textures_delta.clear();
        }
        let card = catalog.last_card_rect.expect("card should be rendered");
        let action = catalog
            .last_action_rect
            .expect("install button should be rendered");
        assert!(
            action.top() >= card.top() && action.bottom() <= card.bottom(),
            "action button {action:?} escaped card {card:?}"
        );
        assert!(
            (action.center().y - card.center().y).abs() <= 8.,
            "action button is vertically offset from card content: action={action:?} card={card:?}"
        );
    }

    #[test]
    fn opening_catalog_always_starts_refresh() {
        let mut catalog = catalog_with_voice();
        catalog.loaded = true;
        catalog.loading = false;
        catalog.open_window();
        assert!(catalog.loading);
        assert!(catalog.manual_loading);
        catalog.loading = false;
        catalog.open_window();
        assert!(catalog.loading);
        assert!(catalog.manual_loading);
    }

    #[test]
    fn catalog_hides_with_singer_picker_and_reopens_if_not_closed_by_user() {
        let mut catalog = catalog_with_voice();
        catalog.voices[0].icon_url = Some("https://freeloid.com/icon.png".into());
        catalog.picker_open = true;
        catalog.open_window();
        assert!(catalog.window_open);

        catalog.set_singer_picker_open(false);
        assert!(!catalog.window_open);
        assert!(catalog.reopen_with_picker);

        catalog.set_singer_picker_open(true);
        assert!(catalog.window_open);
    }

    #[test]
    fn catalog_stays_closed_after_user_closed_it_before_picker_reopen() {
        let mut catalog = catalog_with_voice();
        catalog.voices[0].icon_url = Some("https://freeloid.com/icon.png".into());
        catalog.picker_open = true;
        catalog.open_window();
        catalog.close_window();
        assert!(!catalog.window_open);
        assert!(!catalog.reopen_with_picker);

        catalog.set_singer_picker_open(false);
        assert!(!catalog.window_open);
        catalog.set_singer_picker_open(true);
        assert!(!catalog.window_open);
    }

    #[test]
    fn install_progress_keeps_catalog_window_rect_finite() {
        let ctx = egui::Context::default();
        let mut catalog = catalog_with_voice();
        catalog.install_active = Some(InstallProgress {
            key: "utau/one".into(),
            name: "One".into(),
            stage: "Downloading One".into(),
            progress: 0.25,
            eta: Some(Duration::from_secs(75)),
            amount: Some(("10.0 MiB".into(), "40.0 MiB".into())),
            indeterminate: false,
        });
        catalog.install_queue.push_back(catalog.voices[0].clone());
        let logos = CatalogLogos::default();
        let screen = egui::Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(1200., 900.));
        let mut status = String::new();
        for frame_index in 0..4 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(frame_index as f64 / 60.0),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                catalog.show_window(ui.ctx(), &mut status, &logos);
            });
            output.textures_delta.clear();
            let rect = catalog
                .last_window_rect
                .expect("catalog window should be shown while installing");
            assert!(
                rect.min.x.is_finite()
                    && rect.min.y.is_finite()
                    && rect.width().is_finite()
                    && rect.height().is_finite()
                    && rect.width() > 0.
                    && rect.height() > 0.,
                "catalog window rect became invalid on frame {frame_index}: {rect:?}"
            );
            assert!(catalog.window_open);
        }
    }
}
