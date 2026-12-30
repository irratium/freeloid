#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app_assets;
mod app_banks;
mod app_files;
mod app_keyboard;
mod app_ui;
mod arrangement;
mod audio;
mod cli;
mod controls;
mod engine;
mod file_formats;
mod i18n;
mod model;
mod piano;
mod platform;
mod render_hash;
mod single_instance;
#[cfg(test)]
mod tests;
mod updates;
mod voice_catalog;

use app_assets::{save_cropped_bank_icon, save_cropped_bank_portrait};
use eframe::egui::{self, Align, Color32, Layout, Pos2, Rect, Sense, Stroke, Vec2};
use file_formats::{LoadedFile, export_for_extension, load_file};
#[cfg(test)]
use file_formats::{
    import_midi_bytes, parse_ust, parse_ust_bytes, parse_ustx, parse_ustx_at, parse_vsqx,
};
use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
use model::{
    EngineTrackState, Note, PitchPointShape, Project, TICKS_PER_QUARTER, Track, UTAU_ENGINE_ID,
    VoicePart, default_lyric, new_id,
};
use single_instance::SingleInstance;
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

const AUDIO_VIDEO_EXTENSIONS: &[&str] = &[
    "wav", "wave", "mp1", "mp2", "mp3", "ogg", "oga", "flac", "aac", "m4a", "mp4", "aiff", "aif",
    "caf", "webm", "mkv", "mov", "m4v",
];
const RIGHT_PANEL_WIDTH: f32 = 320.0;
pub(crate) const SINGER_PICKER_WINDOW_HEIGHT: f32 = 684.0;

fn accent_primary() -> Color32 {
    Color32::from_rgb(0xE2, 0x2F, 0x4C)
}
fn accent_hover() -> Color32 {
    Color32::from_rgb(0xEA, 0x60, 0x7A)
}

pub(crate) fn format_data_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ProgressEta {
    last_sample: Option<(Instant, f32)>,
    rate: f32,
}

impl ProgressEta {
    pub(crate) fn update(&mut self, fraction: f32, now: Instant) -> Option<Duration> {
        let fraction = fraction.clamp(0., 1.);
        if fraction >= 1. {
            return Some(Duration::ZERO);
        }
        if let Some((last_time, last_fraction)) = self.last_sample {
            if fraction + 0.001 < last_fraction {
                self.rate = 0.;
                self.last_sample = Some((now, fraction));
                return None;
            }
            let elapsed = now.saturating_duration_since(last_time).as_secs_f32();
            let advance = fraction - last_fraction;
            if elapsed >= 0.25 && advance > 0.0001 {
                let instant_rate = advance / elapsed;
                self.rate = if self.rate > 0. {
                    self.rate * 0.8 + instant_rate * 0.2
                } else {
                    instant_rate
                };
                self.last_sample = Some((now, fraction));
            }
        } else {
            self.last_sample = Some((now, fraction));
        }
        if self.rate <= 0. {
            return None;
        }
        let remaining = (1. - fraction) / self.rate;
        remaining
            .is_finite()
            .then(|| Duration::from_secs_f32(remaining.clamp(0., 30. * 24. * 60. * 60.)))
    }
}

pub(crate) fn format_eta(duration: Duration) -> String {
    let total_secs = duration.as_secs_f64().ceil().max(0.) as u64;
    format!("{}:{:02}", total_secs / 60, total_secs % 60)
}

fn track_color(index: usize) -> Color32 {
    [
        accent_primary(),
        accent_hover(),
        Color32::from_rgb(179, 48, 69),
        Color32::from_rgb(132, 59, 73),
        Color32::from_rgb(101, 53, 65),
    ][index % 5]
}

fn report_slow_ui_frame(
    enabled: bool,
    started: Instant,
    background: Duration,
    arrangement: Duration,
    piano: Duration,
    project: &Project,
) {
    let elapsed = started.elapsed();
    if !enabled || elapsed < Duration::from_millis(18) {
        return;
    }
    static LAST_REPORT: std::sync::OnceLock<std::sync::Mutex<Instant>> = std::sync::OnceLock::new();
    let last_report = LAST_REPORT.get_or_init(|| std::sync::Mutex::new(Instant::now()));
    let Ok(mut last_report) = last_report.lock() else {
        return;
    };
    if last_report.elapsed() < Duration::from_secs(1) {
        return;
    }
    *last_report = Instant::now();
    let (parts, notes) = project
        .tracks
        .iter()
        .fold((0usize, 0usize), |totals, track| {
            track
                .voice_parts
                .iter()
                .fold(totals, |(parts, notes), part| {
                    (parts + 1, notes + part.notes.len())
                })
        });
    let other = elapsed.saturating_sub(background + arrangement + piano);
    eprintln!(
        "Freeloid slow UI frame: total={:.1}ms background={:.1}ms arrangement={:.1}ms piano={:.1}ms other={:.1}ms tracks={} parts={} notes={}",
        elapsed.as_secs_f64() * 1000.,
        background.as_secs_f64() * 1000.,
        arrangement.as_secs_f64() * 1000.,
        piano.as_secs_f64() * 1000.,
        other.as_secs_f64() * 1000.,
        project.tracks.len(),
        parts,
        notes,
    );
}

fn is_empty_voice_track(track: &Track) -> bool {
    track.voicebank_path.is_none()
        && track.audio_parts.is_empty()
        && track.voice_parts.iter().all(|part| part.notes.is_empty())
}

fn is_unassigned_voice_track(track: &Track) -> bool {
    track.voicebank_path.as_deref().is_none_or(str::is_empty) && track.audio_parts.is_empty()
}

pub(crate) fn accent_checkbox(
    ui: &mut egui::Ui,
    checked: &mut bool,
    label: &str,
) -> egui::Response {
    ui.checkbox(checked, label)
}

#[derive(Clone, Debug)]
struct AccentCheckboxTheme;

impl egui::theme::StyleProvider<egui::widget_style::CheckboxStyle> for AccentCheckboxTheme {
    fn style(
        &mut self,
        args: &egui::widget_style::StyleArgs<'_>,
    ) -> egui::widget_style::CheckboxStyle {
        let mut default_theme = egui::theme::DefaultStyle;
        let mut checkbox_style: egui::widget_style::CheckboxStyle =
            egui::theme::StyleProvider::style(&mut default_theme, args);
        if args.state != egui::widget_style::WidgetState::Noninteractive {
            checkbox_style.check_stroke.color = accent_primary();
        }
        checkbox_style
    }
}

struct FreeloidApp {
    audio: audio::AudioEngine,
    project: Project,
    file_path: Option<PathBuf>,
    window_file_name: String,
    pending_project_import: Option<(PathBuf, Project)>,
    single_instance: Option<SingleInstance>,
    status: String,
    playing: bool,
    playhead: f32,
    selected_track: usize,
    selected_part: usize,
    selected_audio: Option<usize>,
    selected_note: Option<Uuid>,
    selected_notes: Vec<Uuid>,
    undo_stack: Vec<Project>,
    redo_stack: Vec<Project>,
    runtime_engine_states: HashMap<usize, BTreeMap<String, EngineTrackState>>,
    undo_captured_this_frame: bool,
    undo_gesture_active: bool,
    undo_gesture_snapshot: Option<Project>,
    piano_scroll: f32,
    arrangement_scroll: f32,
    pitch_scroll: f32,
    pitch_follow_target: Option<f32>,
    show_singer_picker: bool,
    show_export_picker: bool,
    creating_track_from_singer_picker: bool,
    engine_picker_notice: Option<String>,
    singer_target_track: Option<usize>,
    new_track_engine_id: String,
    last_selected_engine_id: String,
    assign_singer_to_all_tracks: bool,
    override_singer_engine: bool,
    voicebanks: Vec<freeloid_engine_utau::Voicebank>,
    voicebank_images: HashMap<PathBuf, egui::TextureHandle>,
    voicebank_image_requests: HashMap<PathBuf, Receiver<Option<(egui::ColorImage, Color32)>>>,
    voicebank_image_failures: HashSet<PathBuf>,
    voicebank_theme_colors: HashMap<PathBuf, Color32>,
    keyboard_voice_samples: HashMap<String, BTreeMap<i32, Arc<audio::KeyboardReference>>>,
    keyboard_sample_order: VecDeque<(String, i32)>,
    keyboard_sample_failures: HashSet<(String, i32)>,
    keyboard_sample_request: Option<(
        String,
        i32,
        Receiver<Result<Arc<audio::KeyboardReference>, String>>,
    )>,
    keyboard_requested_tone: Option<i32>,
    keyboard_preview_tone: Option<i32>,
    voicebank_import: Option<Receiver<VoicebankImportMessage>>,
    voicebank_install_started: Option<Instant>,
    voicebank_install_result: Option<Result<(freeloid_engine_utau::Voicebank, bool), String>>,
    voicebank_delete: Option<Receiver<(PathBuf, Result<(), String>)>>,
    voicebank_scan_warnings: Vec<String>,
    synthv_import: Option<Receiver<SynthVImportMessage>>,
    synthv_import_started: Option<Instant>,
    synthv_import_result: Option<Result<PathBuf, String>>,
    synthv_import_progress: f32,
    v4_import: Option<Receiver<V4ImportMessage>>,
    v4_import_result: Option<Result<PathBuf, String>>,
    v4_import_progress: f32,
    v4_import_bytes: Option<(u64, u64)>,
    v4_import_eta: Option<Duration>,
    v4_import_eta_tracker: ProgressEta,
    v6_import: Option<Receiver<V6ImportMessage>>,
    v6_import_started: Option<Instant>,
    v6_import_result: Option<Result<PathBuf, String>>,
    v6_import_progress: f32,
    v7_import: Option<Receiver<V7ImportMessage>>,
    v7_import_started: Option<Instant>,
    v7_import_result: Option<Result<PathBuf, String>>,
    v7_import_progress: f32,
    synthv_render: Option<Receiver<SynthVRenderMessage>>,
    updates: updates::UpdateChecker,
    voice_catalog: voice_catalog::VoiceCatalog,
    show_bounce: bool,
    bounce_path_text: String,
    bounce_track_selection: Vec<bool>,
    workspace_panel_order: Vec<WorkspacePanel>,
    bounce_progress: f32,
    bounce_export: Option<Receiver<BounceUpdate>>,
    file_load: Option<Receiver<(PathBuf, Result<LoadedFile, String>)>>,
    dropped_file_queue: VecDeque<PathBuf>,
    drop_queue_active: bool,
    pending_picker_engine: Option<String>,
    pending_synthv_playback: bool,
    synthv_render_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    voicebank_import_progress: (f32, String),
    utau_logo: Option<egui::TextureHandle>,
    synthv_logo: Option<egui::TextureHandle>,
    vocaloid4_logo: Option<egui::TextureHandle>,
    vocaloid6_logo: Option<egui::TextureHandle>,
    vocaloid7_logo: Option<egui::TextureHandle>,
    fallback_logo: Option<egui::TextureHandle>,
    synthv_banks: Vec<SynthVBank>,
    synthv_banks_scanned: bool,
    synthv_bank_scan: Option<Receiver<Vec<SynthVBank>>>,
    v4_banks: Vec<V4Bank>,
    v4_banks_scanned: bool,
    v4_bank_scan: Option<Receiver<Vec<V4Bank>>>,
    v6_banks: Vec<V6Bank>,
    v6_banks_scanned: bool,
    v6_bank_scan: Option<Receiver<Vec<V6Bank>>>,
    v7_banks: Vec<V7Bank>,
    v7_banks_scanned: bool,
    v7_bank_scan: Option<Receiver<Vec<V7Bank>>>,
    voice_settings: HashMap<String, freeloid_engine_api::EngineVoiceSettings>,
    voice_settings_scan: Option<
        Receiver<(
            String,
            Result<freeloid_engine_api::EngineVoiceSettings, String>,
        )>,
    >,
    selected_voicebank: Option<usize>,
    voicebanks_scanned: bool,
    alias_filter: String,
    show_inspector: bool,
    editor: piano::Editor,
    phoneme_cache: Option<piano::PhonemeCache>,
    arrangement_view: arrangement::View,
    piano_tool: PianoTool,
    snap_ticks: i32,
    arrangement_ratio: f32,
    arrangement_resize_origin: Option<(f32, f32)>,
    piano_tick_width: f32,
    arrangement_tick_width: f32,
    row_height: f32,
    show_vibrato: bool,
    show_pitch: bool,
    show_final_pitch: bool,
    pitch_overwrite: bool,
    show_phonemes: bool,
    show_expressions: bool,
    show_ghost_notes: bool,
    loop_playback: bool,
    playback_follow_notes: bool,
}

type SynthVBank = freeloid_engine_synthv::VoiceBank;
type V4Bank = freeloid_engine_v4::VoiceBank;
type V6Bank = freeloid_engine_v6::VoiceBank;
type V7Bank = freeloid_engine_v7::VoiceBank;

enum BounceUpdate {
    Progress(f32),
    Finished(Result<PathBuf, String>),
}

fn bank_install_time(path: &Path) -> std::time::SystemTime {
    path.metadata()
        .and_then(|metadata| metadata.modified())
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
}

fn sort_synthv_banks(banks: &mut [SynthVBank]) {
    banks.sort_by_key(|bank| bank_install_time(&bank.root));
}

fn sort_v4_banks(banks: &mut [V4Bank]) {
    banks.sort_by_key(|bank| bank_install_time(&bank.root));
}

fn sort_v6_banks(banks: &mut [V6Bank]) {
    banks.sort_by_key(|bank| bank_install_time(&bank.root));
}

fn sort_v7_banks(banks: &mut [V7Bank]) {
    banks.sort_by_key(|bank| bank_install_time(&bank.root));
}

fn open_folder_in_file_manager(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let mut command = std::process::Command::new("xdg-open");
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(target_os = "windows")]
    let mut command = std::process::Command::new("explorer");
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    return Err(tr!(
        "app.open_folder_unsupported",
        "Opening folders is not supported on this platform"
    ));

    command
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

enum VoicebankImportMessage {
    Progress(usize, usize, String),
    Finished(Result<(freeloid_engine_utau::Voicebank, bool), String>),
    Scanned(Vec<freeloid_engine_utau::Voicebank>, Vec<String>),
    Loaded(
        Result<freeloid_engine_utau::Voicebank, String>,
        Uuid,
        Option<Track>,
    ),
}

enum SynthVRenderMessage {
    Update(audio::SynthVRenderUpdate),
    Finished(Result<(), String>, render_hash::RenderKey),
}

enum SynthVImportMessage {
    Finished(Result<PathBuf, String>),
}

enum V4ImportMessage {
    Progress { completed: u64, total: u64 },
    Finished(Result<PathBuf, String>),
}

enum V6ImportMessage {
    Finished(Result<PathBuf, String>),
}

enum V7ImportMessage {
    Finished(Result<PathBuf, String>),
}

enum VoicebankContextAction {
    OpenFolder(PathBuf),
    Delete(PathBuf),
}

fn accept_synthv_phrase(pending: bool, playing: bool) -> bool {
    pending && playing
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PianoTool {
    Select,
    Draw,
    Erase,
    Knife,
    PitchPoint,
    DrawPitch,
    PitchLine,
    PitchSCurve,
    PitchSineWave,
    PitchSmoothen,
    DrawPlus,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkspacePanel {
    Inspector,
    Bounce,
}

impl Default for FreeloidApp {
    fn default() -> Self {
        Self {
            audio: audio::AudioEngine::default(),
            project: Project::demo(),
            file_path: None,
            window_file_name: tr!("app.default_document_name", "New Project.loid"),
            pending_project_import: None,
            single_instance: None,
            status: tr!(
                "app.initial_status",
                "Create a track or select a singer for an existing track"
            ),
            playing: false,
            playhead: 0.0,
            selected_track: 0,
            selected_part: 0,
            selected_audio: None,
            selected_note: None,
            selected_notes: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            runtime_engine_states: HashMap::new(),
            undo_captured_this_frame: false,
            undo_gesture_active: false,
            undo_gesture_snapshot: None,
            piano_scroll: 0.0,
            arrangement_scroll: 0.0,
            pitch_scroll: 71.,
            pitch_follow_target: None,
            show_singer_picker: false,
            show_export_picker: false,
            creating_track_from_singer_picker: false,
            engine_picker_notice: None,
            singer_target_track: None,
            new_track_engine_id: UTAU_ENGINE_ID.into(),
            last_selected_engine_id: UTAU_ENGINE_ID.into(),
            assign_singer_to_all_tracks: false,
            override_singer_engine: false,
            voicebanks: Vec::new(),
            voicebank_images: HashMap::new(),
            voicebank_image_requests: HashMap::new(),
            voicebank_image_failures: HashSet::new(),
            voicebank_theme_colors: HashMap::new(),
            keyboard_voice_samples: HashMap::new(),
            keyboard_sample_order: VecDeque::new(),
            keyboard_sample_failures: HashSet::new(),
            keyboard_sample_request: None,
            keyboard_requested_tone: None,
            keyboard_preview_tone: None,
            voicebank_import: None,
            voicebank_install_started: None,
            voicebank_install_result: None,
            voicebank_delete: None,
            synthv_import: None,
            synthv_import_started: None,
            synthv_import_result: None,
            synthv_import_progress: 0.,
            v4_import: None,
            v4_import_result: None,
            v4_import_progress: 0.,
            v4_import_bytes: None,
            v4_import_eta: None,
            v4_import_eta_tracker: ProgressEta::default(),
            v6_import: None,
            v6_import_started: None,
            v6_import_result: None,
            v6_import_progress: 0.,
            v7_import: None,
            v7_import_started: None,
            v7_import_result: None,
            v7_import_progress: 0.,
            synthv_render: None,
            updates: updates::UpdateChecker::default(),
            voice_catalog: voice_catalog::VoiceCatalog::default(),
            show_bounce: false,
            bounce_path_text: String::new(),
            bounce_track_selection: Vec::new(),
            workspace_panel_order: vec![WorkspacePanel::Inspector, WorkspacePanel::Bounce],
            bounce_progress: 0.,
            bounce_export: None,
            file_load: None,
            dropped_file_queue: VecDeque::new(),
            drop_queue_active: false,
            pending_picker_engine: None,
            pending_synthv_playback: false,
            synthv_render_cancel: None,
            voicebank_import_progress: (0., String::new()),
            utau_logo: None,
            synthv_logo: None,
            vocaloid4_logo: None,
            vocaloid6_logo: None,
            vocaloid7_logo: None,
            fallback_logo: None,
            synthv_banks: Vec::new(),
            synthv_banks_scanned: false,
            synthv_bank_scan: None,
            v4_banks: Vec::new(),
            v4_banks_scanned: false,
            v4_bank_scan: None,
            v6_banks: Vec::new(),
            v6_banks_scanned: false,
            v6_bank_scan: None,
            v7_banks: Vec::new(),
            v7_banks_scanned: false,
            v7_bank_scan: None,
            voice_settings: HashMap::new(),
            voice_settings_scan: None,
            selected_voicebank: None,
            voicebank_scan_warnings: Vec::new(),
            voicebanks_scanned: false,
            alias_filter: String::new(),
            show_inspector: false,
            editor: Default::default(),
            phoneme_cache: None,
            arrangement_view: Default::default(),
            piano_tool: PianoTool::Draw,
            snap_ticks: 120,
            arrangement_ratio: 0.28,
            arrangement_resize_origin: None,
            piano_tick_width: 128.0 / 480.0,
            arrangement_tick_width: 24.0 / 480.0,
            row_height: 24.0,
            show_vibrato: true,
            show_pitch: true,
            show_final_pitch: false,
            pitch_overwrite: false,
            show_phonemes: true,
            show_expressions: true,
            show_ghost_notes: false,
            loop_playback: false,
            playback_follow_notes: true,
        }
    }
}

impl FreeloidApp {
    fn resolve_scanned_singers_for_engine(&mut self, engine_id: &str) {
        match engine::backend(engine_id) {
            Ok(engine::Backend::Utau) if self.voicebanks_scanned => {
                self.resolve_project_singers();
            }
            Ok(engine::Backend::SynthV) if self.synthv_banks_scanned => {
                self.resolve_project_synthv();
            }
            Ok(engine::Backend::V4) if self.v4_banks_scanned => {
                self.resolve_project_v4();
            }
            Ok(engine::Backend::V6) if self.v6_banks_scanned => {
                self.resolve_project_v6();
            }
            Ok(engine::Backend::V7) if self.v7_banks_scanned => {
                self.resolve_project_v7();
            }
            _ => {}
        }
    }

    fn open_voicebank_catalog(&mut self) {
        if !self.show_singer_picker {
            self.show_singer_picker = true;
            self.creating_track_from_singer_picker = false;
            self.singer_target_track = Some(self.selected_track);
            self.assign_singer_to_all_tracks = false;
            self.override_singer_engine = false;
            self.engine_picker_notice = None;
            self.refresh_voicebanks();
        }
        self.voice_catalog.open_window();
    }

    fn apply_voice_catalog_event(&mut self, event: voice_catalog::CatalogEvent) {
        let new_root = event.new_root.to_string_lossy().into_owned();
        if let Some(old_root) = event
            .old_root
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
        {
            for track in &mut self.project.tracks {
                if track.voicebank_path.as_deref() == Some(old_root.as_str()) {
                    track.voicebank_path = Some(new_root.clone());
                    track.voicebank_name = Some(event.name.clone());
                    track.singer_name = Some(event.name.clone());
                    track.singer_id = Some(event.name.clone());
                }
            }
            self.voice_settings.remove(&old_root);
        }
        self.voice_settings.remove(&new_root);
        match event.engine.as_str() {
            UTAU_ENGINE_ID => {
                // Keep the old bank list until the fresh scan completes so UI
                // windows do not collapse to zero height mid-rescan.
                self.voicebank_images.clear();
                self.voicebank_image_requests.clear();
                self.voicebank_image_failures.clear();
                self.voicebank_theme_colors.clear();
                self.voicebanks_scanned = false;
            }
            model::SYNTHV_ENGINE_ID => {
                self.synthv_bank_scan = None;
                self.synthv_banks_scanned = false;
            }
            model::V4_ENGINE_ID => {
                self.v4_bank_scan = None;
                self.v4_banks_scanned = false;
                self.voicebank_images.clear();
                self.voicebank_image_requests.clear();
                self.voicebank_image_failures.clear();
                self.voicebank_theme_colors.clear();
            }
            model::V6_ENGINE_ID => {
                self.v6_bank_scan = None;
                self.v6_banks_scanned = false;
            }
            model::V7_ENGINE_ID => {
                self.v7_bank_scan = None;
                self.v7_banks_scanned = false;
            }
            _ => {}
        }
    }

    fn reset_document(&mut self) {
        self.audio.stop();
        self.playing = false;
        self.playhead = 0.;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.undo_captured_this_frame = true;
        self.undo_gesture_active = false;
        self.undo_gesture_snapshot = None;
        self.editor = Default::default();
        self.arrangement_view = Default::default();
        self.arrangement_scroll = 0.;
        self.piano_scroll = 0.;
        self.open_part(0, 0);
    }
    fn new_project(&mut self) {
        self.project = Project::default();
        self.runtime_engine_states.clear();
        self.file_path = None;
        self.window_file_name = tr!("app.default_document_name", "New Project.loid");
        self.reset_document();
        self.status = tr!("menu.new", "New project");
    }

    fn window_title(&self) -> String {
        format!("Freeloid ⋅ '{}'", self.window_file_name)
    }

    fn update_window_title(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(self.window_title()));
    }

    fn poll_single_instance_messages(&mut self, ctx: &egui::Context) {
        let messages = match self.single_instance.as_mut() {
            Some(single_instance) => single_instance.drain_messages(),
            None => return,
        };
        if messages.is_empty() {
            return;
        }
        let mut activation_token = None;
        for message in messages {
            if activation_token.is_none() {
                activation_token = message.activation_token;
            }
            if let Some(path) = message.path {
                self.open_or_import_path(&path);
            }
        }
        single_instance::set_pending_activation_token(activation_token);
        single_instance::activate_window();
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn seek(&mut self, tick: f32) {
        self.playhead = tick;
        self.arrangement_view.follow_suspended = false;
        if self.playing && self.audio.is_playing() {
            self.audio.seek(tick);
        }
    }
    fn snapshot(&mut self) {
        self.undo_stack.push(self.project.clone());
        if self.undo_stack.len() > 100 {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
        self.undo_captured_this_frame = true;
    }

    fn select_engine_for_track(
        &mut self,
        track_index: usize,
        engine_id: &str,
    ) -> Result<(), String> {
        let Some(track) = self.project.tracks.get(track_index) else {
            return Err(tr!("app.track_unavailable", "Track is not available"));
        };
        if track.engine_id == engine_id {
            self.resolve_scanned_singers_for_engine(engine_id);
            return Ok(());
        }
        let old_engine_id = track.engine_id.clone();
        let old_state = track.engine_state();
        let restored_state = self
            .runtime_engine_states
            .get(&track_index)
            .and_then(|states| states.get(engine_id))
            .cloned();
        let track = self
            .project
            .tracks
            .get_mut(track_index)
            .ok_or_else(|| tr!("app.track_unavailable", "Track is not available"))?;
        engine::select(track, engine_id)?;
        self.runtime_engine_states
            .entry(track_index)
            .or_default()
            .insert(old_engine_id, old_state);
        if let Some(state) = restored_state {
            track.restore_engine_state(&state);
        }
        self.resolve_scanned_singers_for_engine(engine_id);
        Ok(())
    }

    fn undo(&mut self) {
        if let Some(previous) = self.undo_stack.pop() {
            self.redo_stack.push(self.project.clone());
            self.project = previous;
            self.selected_note = None;
            self.selected_notes.clear();
            self.status = tr!("menu.undo", "Undo");
            self.undo_captured_this_frame = true;
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.redo_stack.pop() {
            self.undo_stack.push(self.project.clone());
            self.project = next;
            self.selected_note = None;
            self.selected_notes.clear();
            self.status = tr!("menu.redo", "Redo");
            self.undo_captured_this_frame = true;
        }
    }

    #[cfg(test)]
    fn create_track_with_part(&mut self, part_position: Option<(i32, i32)>) {
        let engine_id = if part_position.is_some() {
            self.last_selected_engine_id.clone()
        } else {
            self.new_track_engine_id.clone()
        };
        let Some(engine) = engine::find(&engine_id) else {
            self.status = tr!(
                "app.engine_not_installed",
                "Voice engine is not installed: {engine_id}",
                engine_id = engine_id
            );
            return;
        };
        let mut track = Track::new(
            tr!(
                "common.track_number",
                "Track {number}",
                number = self.project.tracks.len() + 1
            ),
            vec![VoicePart {
                name: tr!("model.voice_part", "Voice Part"),
                position: part_position.map_or(0, |(position, _)| position),
                duration: part_position.map_or(0, |(_, duration)| duration),
                notes: Vec::new(),
                ..Default::default()
            }],
        );
        if let Err(error) = engine::select(&mut track, &engine_id) {
            self.status = error;
            return;
        }
        self.snapshot();
        self.project.tracks.push(track);
        self.open_part(self.project.tracks.len() - 1, 0);
        self.status = tr!(
            "app.track_created",
            "Track created with {engine}",
            engine = engine.name
        );
    }

    fn start_new_track_flow(&mut self) {
        self.singer_target_track = None;
        self.creating_track_from_singer_picker = true;
        self.new_track_engine_id = self.last_selected_engine_id.clone();
        self.assign_singer_to_all_tracks = false;
        self.override_singer_engine = false;
        self.engine_picker_notice = None;
        self.refresh_voicebanks();
        self.show_singer_picker = true;
    }

    fn create_track_with_voice(&mut self, voice: &freeloid_engine_api::VoiceChoice) {
        let Some(engine) = engine::find(&voice.engine_id) else {
            self.status = tr!(
                "app.engine_not_installed",
                "Voice engine is not installed: {engine_id}",
                engine_id = voice.engine_id
            );
            return;
        };
        let mut track = Track::new(
            tr!(
                "common.track_number",
                "Track {number}",
                number = self.project.tracks.len() + 1
            ),
            vec![VoicePart {
                name: tr!("model.voice_part", "Voice Part"),
                ..Default::default()
            }],
        );
        if let Err(error) = engine::select(&mut track, &voice.engine_id) {
            self.status = error;
            return;
        }
        if let Err(error) = engine::assign_voice(
            &mut track,
            engine::VoiceAssignment {
                path: &voice.voice_path.to_string_lossy(),
                name: &voice.name,
                default_phonemizer: voice.default_phonemizer.as_deref(),
            },
        ) {
            self.status = error;
            return;
        }
        self.snapshot();
        self.project.tracks.push(track);
        self.open_part(self.project.tracks.len() - 1, 0);
        self.creating_track_from_singer_picker = false;
        self.show_singer_picker = false;
        self.status = tr!(
            "app.track_created",
            "Track created with {engine}",
            engine = engine.name
        );
    }

    fn select_catalog_voice(&mut self, selection: voice_catalog::CatalogSelection) {
        let root = selection.root.clone();
        let engine_id = selection.engine.clone();
        let choice = match engine::backend(&engine_id) {
            Ok(engine::Backend::Utau) => self
                .voicebanks
                .iter()
                .find(|bank| bank.root == root)
                .map(|bank| freeloid_engine_api::VoiceChoice {
                    engine_id: engine_id.clone(),
                    name: bank.info.name.clone(),
                    root_path: bank.root.clone(),
                    voice_path: bank.root.clone(),
                    subtitle: bank.info.display_name().to_owned(),
                    artwork_path: bank.info.image.as_ref().map(|image| {
                        if image.is_absolute() {
                            image.clone()
                        } else {
                            bank.root.join(image)
                        }
                    }),
                    default_phonemizer: bank.info.default_phonemizer.clone(),
                }),
            Ok(engine::Backend::SynthV) => self
                .synthv_banks
                .iter()
                .find(|bank| bank.root == root || bank.voice_path == root)
                .map(|bank| freeloid_engine_api::VoiceChoice {
                    engine_id: engine_id.clone(),
                    name: bank.name.clone(),
                    root_path: bank.root.clone(),
                    voice_path: bank.voice_path.clone(),
                    subtitle: tr!("picker.synthv_voice_model", "SynthV voice model"),
                    artwork_path: bank.profile.clone().or(bank.portrait.clone()),
                    default_phonemizer: None,
                }),
            Ok(engine::Backend::V4) => self
                .v4_banks
                .iter()
                .find(|bank| bank.root == root || bank.voice_path == root)
                .map(|bank| freeloid_engine_api::VoiceChoice {
                    engine_id: engine_id.clone(),
                    name: bank.name.clone(),
                    root_path: bank.root.clone(),
                    voice_path: bank.voice_path.clone(),
                    subtitle: tr!("picker.v4_voicebank", "VOCALOID4 voicebank"),
                    artwork_path: bank.profile.clone().or(bank.portrait.clone()),
                    default_phonemizer: None,
                }),
            Ok(engine::Backend::V6) => self
                .v6_banks
                .iter()
                .find(|bank| bank.root == root || bank.voice_path == root)
                .map(|bank| freeloid_engine_api::VoiceChoice {
                    engine_id: engine_id.clone(),
                    name: bank.name.clone(),
                    root_path: bank.root.clone(),
                    voice_path: bank.voice_path.clone(),
                    subtitle: tr!("picker.v6_voicebank", "VOCALOID6 voicebank"),
                    artwork_path: bank.profile.clone().or(bank.portrait.clone()),
                    default_phonemizer: None,
                }),
            Ok(engine::Backend::V7) => self
                .v7_banks
                .iter()
                .find(|bank| bank.root == root || bank.voice_path == root)
                .map(|bank| freeloid_engine_api::VoiceChoice {
                    engine_id: engine_id.clone(),
                    name: bank.name.clone(),
                    root_path: bank.root.clone(),
                    voice_path: bank.voice_path.clone(),
                    subtitle: tr!("picker.v7_voicebank", "VOCALOID7 voicebank"),
                    artwork_path: bank.profile.clone().or(bank.portrait.clone()),
                    default_phonemizer: None,
                }),
            Err(_) => None,
        }
        .or_else(|| {
            let scan = engine::scan_voice_choices(&engine_id, &self.voicebank_dir(), &mut |_| {}).ok()?;
            scan.voices
                .into_iter()
                .find(|voice| voice.root_path == root || voice.voice_path == root)
        });
        let Some(voice) = choice else {
            self.status = tr!(
                "catalog.select_missing",
                "Installed voicebank could not be found"
            );
            return;
        };
        self.new_track_engine_id = voice.engine_id.clone();
        self.last_selected_engine_id = voice.engine_id.clone();
        self.engine_picker_notice = None;
        let selected_track = self.singer_target_track.unwrap_or(self.selected_track);
        let Some(track) = self.project.tracks.get(selected_track) else {
            self.status = tr!("app.track_unavailable", "Track is not available");
            return;
        };
        if !track.audio_parts.is_empty() {
            self.status = tr!(
                "app.audio_no_voice",
                "Audio tracks cannot have a voice assigned"
            );
            return;
        }
        self.assign_voice_to_tracks(
            std::iter::once(selected_track),
            &voice.engine_id,
            &voice.voice_path.to_string_lossy(),
            &voice.name,
            voice.default_phonemizer.as_deref(),
        );
        self.status = tr!(
            "app.assigned_selected_track",
            "Assigned {voice} to the selected track",
            voice = voice.name
        );
    }

    fn apply_voice_choice(&mut self, voice: &freeloid_engine_api::VoiceChoice) {
        let Some(engine) = engine::find(&voice.engine_id) else {
            self.status = tr!(
                "app.engine_not_installed",
                "Voice engine is not installed: {engine_id}",
                engine_id = voice.engine_id
            );
            return;
        };
        let selected_track = self.singer_target_track.unwrap_or(self.selected_track);
        let Some(track) = self.project.tracks.get(selected_track) else {
            self.status = tr!("app.track_unavailable", "Track is not available");
            return;
        };
        if !track.audio_parts.is_empty() {
            self.status = tr!(
                "app.audio_no_voice",
                "Audio tracks cannot have a voice assigned"
            );
            return;
        }
        let targets = if self.assign_singer_to_all_tracks {
            self.project
                .tracks
                .iter()
                .enumerate()
                .filter_map(|(index, track)| {
                    (track.audio_parts.is_empty()
                        && (self.override_singer_engine
                            || engine::backend(&track.engine_id) == Ok(engine.backend)
                            || engine::may_replace_unassigned_track(&voice.engine_id, track)))
                    .then_some(index)
                })
                .collect::<Vec<_>>()
        } else {
            vec![selected_track]
        };
        self.assign_voice_to_tracks(
            targets,
            &voice.engine_id,
            &voice.voice_path.to_string_lossy(),
            &voice.name,
            voice.default_phonemizer.as_deref(),
        );
        self.status = if self.assign_singer_to_all_tracks {
            tr!(
                "app.assigned_all_tracks",
                "Assigned {voice} to all {engine} tracks",
                voice = voice.name,
                engine = engine.name
            )
        } else {
            tr!(
                "app.assigned_selected_track",
                "Assigned {voice} to the selected track",
                voice = voice.name
            )
        };
    }

    fn assign_voice_to_tracks(
        &mut self,
        track_indices: impl IntoIterator<Item = usize>,
        engine_id: &str,
        path: &str,
        name: &str,
        default_phonemizer: Option<&str>,
    ) {
        let track_indices = track_indices.into_iter().collect::<Vec<_>>();
        if track_indices.is_empty() {
            return;
        }
        self.snapshot();
        for index in track_indices {
            if self
                .project
                .tracks
                .get(index)
                .is_none_or(|track| !track.audio_parts.is_empty())
            {
                continue;
            }
            if self
                .project
                .tracks
                .get(index)
                .is_some_and(|track| track.engine_id != engine_id)
                && let Err(error) = self.select_engine_for_track(index, engine_id)
            {
                self.status = error;
                continue;
            }
            let Some(track) = self.project.tracks.get_mut(index) else {
                continue;
            };
            if let Err(error) = engine::assign_voice(
                track,
                engine::VoiceAssignment {
                    path,
                    name,
                    default_phonemizer,
                },
            ) {
                self.status = error;
            }
        }
    }

    fn add_note(&mut self) {
        self.snapshot();
        if let Some(part) = self
            .project
            .tracks
            .get_mut(self.selected_track)
            .and_then(|track| track.voice_parts.get_mut(self.selected_part))
        {
            let position = part.notes.iter().map(Note::end).max().unwrap_or_default();
            let note = Note::new(position, 480, 60, default_lyric());
            let id = note.id;
            part.notes.push(note);
            part.notes.sort_by_key(|note| note.position);
            self.select_notes(vec![id]);
        }
    }

    fn delete_selected_note(&mut self) {
        if self.selected_note.is_none() && self.selected_notes.is_empty() {
            return;
        }
        self.snapshot();
        if let Some(track) = self.project.tracks.get_mut(self.selected_track) {
            for part in &mut track.voice_parts {
                part.notes.retain(|note| {
                    !self.selected_notes.contains(&note.id) && Some(note.id) != self.selected_note
                });
            }
        }
        self.selected_note = None;
        self.selected_notes.clear();
    }

    fn toggle_playback(&mut self) {
        if self.playing {
            self.playhead = self.audio.position();
            self.audio.stop();
            self.playing = false;
            self.pending_synthv_playback = false;
            self.status = tr!("app.playback_stopped", "Playback stopped");
        } else if self.synthv_render.is_some() {
            if self
                .synthv_render_cancel
                .as_ref()
                .is_some_and(|cancel| cancel.load(std::sync::atomic::Ordering::Relaxed))
            {
                self.status = tr!("app.stopping_render", "Stopping outdated voice render…");
                return;
            }
            self.start_audio_playback();
            self.pending_synthv_playback = self.playing;
        } else if self.project.tracks.iter().any(|track| {
            matches!(
                engine::backend(&track.engine_id),
                Ok(engine::Backend::SynthV
                    | engine::Backend::V4
                    | engine::Backend::V6
                    | engine::Backend::V7)
            ) && track.voicebank_path.is_some()
        }) {
            let project = self.project.clone();
            let signature = audio::project_render_signature(&project);
            let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let worker_cancel = Arc::clone(&cancel);
            let (sender, receiver) = mpsc::channel();
            platform::spawn_worker("voice-render", move || {
                let (updates_sender, updates_receiver) = mpsc::channel();
                let render_project = project.clone();
                let render_cancel = Arc::clone(&worker_cancel);
                let render_thread = std::thread::spawn(move || {
                    audio::render_native_phrases(&render_project, &render_cancel, updates_sender)
                });
                for update in updates_receiver {
                    if sender.send(SynthVRenderMessage::Update(update)).is_err() {
                        break;
                    }
                }
                let result = render_thread
                    .join()
                    .map_err(|_| {
                        tr!(
                            "app.voice_render_worker_panicked",
                            "Voice render worker panicked"
                        )
                    })
                    .and_then(|result| result);
                let _ = sender.send(SynthVRenderMessage::Finished(result, signature));
            });
            self.synthv_render = Some(receiver);
            self.synthv_render_cancel = Some(cancel);
            self.start_audio_playback();
            if !self.playing {
                if let Some(cancel) = &self.synthv_render_cancel {
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                self.synthv_render = None;
                self.synthv_render_cancel = None;
                return;
            }
            self.pending_synthv_playback = true;
            self.status = tr!("app.rendering_phrases", "Rendering voice phrases…");
        } else {
            self.start_audio_playback();
        }
    }

    fn start_audio_playback(&mut self) {
        if self.playhead >= self.project.end() as f32 {
            self.playhead = 0.;
        }
        self.arrangement_view.follow_suspended = false;
        match self.audio.play(&self.project, self.playhead) {
            Ok(report) => {
                self.playing = true;
                self.status = if report.unresolved_aliases == 0 {
                    tr!(
                        "app.playing_samples",
                        "Playing • {samples} voicebank samples",
                        samples = report.bank_samples
                    )
                } else {
                    let detail = if report.failed_samples > 0 {
                        let first_error =
                            report.sample_errors.first().cloned().unwrap_or_else(|| {
                                tr!("app.check_voicebank_wavs", "check the voicebank WAV files")
                            });
                        tr!(
                            "app.sample_read_errors",
                            "{count} sample read errors: {error}",
                            count = report.failed_samples,
                            error = first_error
                        )
                    } else {
                        tr!(
                            "app.unmatched_lyric",
                            "unmatched lyric: {lyrics}",
                            lyrics = report.unresolved_lyrics.join(", ")
                        )
                    };
                    tr!(
                        "app.playing_with_detail",
                        "Playing • {samples} bank samples • {detail} • preview on {notes} notes",
                        samples = report.bank_samples,
                        detail = detail,
                        notes = report.unresolved_aliases
                    )
                };
            }
            Err(error) => {
                self.playing = false;
                self.status = error;
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn show_startup_error(message: &str) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(
            hwnd: *mut core::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            box_type: u32,
        ) -> i32;
    }

    let text: Vec<u16> = OsStr::new(message)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let caption: Vec<u16> = OsStr::new("Freeloid")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            0x10 | 0x10000,
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn show_startup_error(_message: &str) {}

#[cfg(target_os = "windows")]
fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default_hook(info);
        show_startup_error(&tr!(
            "app.crashed",
            "Freeloid crashed:\n{info}",
            info = info
        ));
    }));
}

#[cfg(not(target_os = "windows"))]
fn install_panic_hook() {}

pub(crate) fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "freeloid-inter".into(),
        Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/fonts/InterVariable.ttf"
        ))),
    );
    let mut cjk_id = None;
    if let Some((name, bytes, index)) = i18n::cjk_font(i18n::current()) {
        let mut data = egui::FontData::from_owned(bytes);
        data.index = index;
        fonts.font_data.insert(name.into(), Arc::new(data));
        cjk_id = Some(name.to_owned());
    }
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, "freeloid-inter".into());
    if let Some(name) = cjk_id {
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .push(name.clone());
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .push(name);
    }
    ctx.set_fonts(fonts);
}

fn main() -> eframe::Result<()> {
    platform::configure_startup();
    platform::trace_startup("main-entry");
    install_panic_hook();
    i18n::init();
    if let Some(exit_code) = cli::run_if_requested() {
        if exit_code != 0 {
            std::process::exit(exit_code);
        }
        return Ok(());
    }
    platform::trace_startup("cli-scan-done");
    let startup_path = std::env::args_os().nth(1).map(PathBuf::from);
    let activation_token = single_instance::launch_activation_token();
    let single_instance = match single_instance::try_create_single_instance() {
        Some(single_instance) => Some(single_instance),
        None => {
            if single_instance::send_to_existing_instance(
                startup_path.as_deref(),
                activation_token.as_deref(),
            ) {
                return Ok(());
            }
            None
        }
    };
    let decoded_logo =
        image::load_from_memory(include_bytes!("../assets/freeloid-logo-cropped.png"))
            .expect("cropped logo image should decode")
            .into_rgba8();
    let app_icon = egui::IconData {
        width: decoded_logo.width(),
        height: decoded_logo.height(),
        rgba: decoded_logo.into_raw(),
    };
    let default_title = format!(
        "Freeloid ⋅ '{}'",
        tr!("app.default_document_name", "New Project.loid")
    );
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 600.0])
            .with_app_id("Freeloid")
            .with_title(default_title.clone())
            .with_icon(app_icon)
            .with_drag_and_drop(true),
        ..Default::default()
    };
    let result = eframe::run_native(
        &default_title,
        options,
        Box::new(move |cc| {
            install_fonts(&cc.egui_ctx);
            platform::trace_startup("fonts-ready");
            cc.egui_ctx
                .replace_widget_theme::<egui::widget_style::CheckboxStyle>(AccentCheckboxTheme);
            cc.egui_ctx.all_styles_mut(|style| {
                style.interaction.selectable_labels = false;
            });
            let mut app = FreeloidApp::default();
            app.updates.start(false);
            app.single_instance = single_instance;
            if let Some(path) = startup_path {
                app.open_or_import_path(&path);
            }
            platform::trace_startup("app-constructed");
            Ok(Box::new(app))
        }),
    );
    platform::trace_startup("run-native-returned");
    if let Err(error) = &result {
        eprintln!(
            "{}",
            tr!(
                "app.failed_to_start_log",
                "Freeloid failed to start: {error}",
                error = error
            )
        );
        show_startup_error(&tr!(
            "app.failed_to_start",
            "Freeloid failed to start:\n{error}",
            error = error
        ));
    }
    result
}
