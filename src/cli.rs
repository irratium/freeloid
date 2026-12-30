use crate::engine::{self, ENGINES, EngineDescriptor, VoiceAssignment};
use crate::file_formats::{self, LoadedFile};
use crate::model::Track;
use crate::tr;
use freeloid_engine_api::VoiceChoice;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Runs Freeloid's command-line interface when the first argument requests it.
/// Returns `None` for normal GUI startup.
pub fn run_if_requested() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next()?;
    let first_text = first.to_string_lossy();
    if !first_text.starts_with('-') {
        return None;
    }
    attach_parent_console();
    let rest = args.collect::<Vec<_>>();
    let result = match first_text.as_ref() {
        "--help" | "-h" => {
            print_help();
            Ok(())
        }
        "--version" | "-V" => {
            println!("Freeloid {}", env!("FREELOID_VERSION"));
            Ok(())
        }
        "--render" | "--render-ustx" => run_render(&rest),
        "--list-voices" => run_list_voices(&rest),
        _ => Err(tr!(
            "cli.unknown_option",
            "Unknown option: {option}\n{usage}",
            option = first_text,
            usage = usage_hint()
        )),
    };
    match result {
        Ok(()) => Some(0),
        Err(error) => {
            eprintln!("{error}");
            Some(1)
        }
    }
}

#[cfg(target_os = "windows")]
fn attach_parent_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
    }
    // ATTACH_PARENT_PROCESS is -1 as a DWORD.
    unsafe {
        AttachConsole(u32::MAX);
    }
}

#[cfg(not(target_os = "windows"))]
fn attach_parent_console() {}

fn usage_hint() -> String {
    tr!("cli.usage_hint", "Run `freeloid --help` for usage.")
}

struct RenderArgs {
    project: PathBuf,
    output: PathBuf,
    engine: Option<String>,
    voice: Option<String>,
    track: Option<usize>,
    force_audible: bool,
}

fn run_render(rest: &[OsString]) -> Result<(), String> {
    let args = parse_render_args(rest)?;
    render(args)
}

fn parse_render_args(rest: &[OsString]) -> Result<RenderArgs, String> {
    let legacy = rest
        .iter()
        .all(|argument| !argument.to_string_lossy().starts_with('-'));
    if legacy {
        if rest.len() != 3 && rest.len() != 4 {
            return Err(tr!(
                "cli.expected_args",
                "Expected 3 or 4 positional arguments.\n{usage}",
                usage = usage_hint()
            ));
        }
        let project = PathBuf::from(rest[0].clone());
        let voice = rest[1].to_string_lossy().into_owned();
        let output = PathBuf::from(rest[2].clone());
        let track = rest.get(3).map(parse_track).transpose()?;
        return Ok(RenderArgs {
            project,
            output,
            engine: None,
            voice: Some(voice),
            track,
            force_audible: true,
        });
    }

    let mut project = None;
    let mut positional_project = None;
    let mut output = None;
    let mut engine = None;
    let mut voice = None;
    let mut track = None;
    let mut index = 0;
    while index < rest.len() {
        let argument = &rest[index];
        let text = argument.to_string_lossy();
        if let Some(option) = text.strip_prefix("--") {
            let (name, inline) = match option.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (option, None),
            };
            match name {
                "project" => {
                    project = Some(PathBuf::from(option_value(rest, &mut index, inline, name)?));
                }
                "output" => {
                    output = Some(PathBuf::from(option_value(rest, &mut index, inline, name)?));
                }
                "engine" => {
                    engine = Some(
                        option_value(rest, &mut index, inline, name)?
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
                "voice" | "voicebank" => {
                    voice = Some(
                        option_value(rest, &mut index, inline, name)?
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
                "track" => {
                    track = Some(parse_track(&option_value(rest, &mut index, inline, name)?)?);
                }
                _ => {
                    return Err(tr!(
                        "cli.unknown_option",
                        "Unknown option: {option}\n{usage}",
                        option = format!("--{name}"),
                        usage = usage_hint()
                    ));
                }
            }
        } else if positional_project.is_some() {
            return Err(tr!(
                "cli.unexpected_arg",
                "Unexpected argument: {arg}\n{usage}",
                arg = text,
                usage = usage_hint()
            ));
        } else {
            positional_project = Some(argument.clone());
        }
        index += 1;
    }

    let project = project
        .or_else(|| positional_project.map(PathBuf::from))
        .ok_or_else(|| {
            tr!(
                "cli.missing_project",
                "Missing --project.\n{usage}",
                usage = usage_hint()
            )
        })?;
    let output = output.ok_or_else(|| {
        tr!(
            "cli.missing_output",
            "Missing --output.\n{usage}",
            usage = usage_hint()
        )
    })?;
    Ok(RenderArgs {
        project,
        output,
        engine,
        voice,
        track,
        force_audible: false,
    })
}

fn option_value(
    rest: &[OsString],
    index: &mut usize,
    inline: Option<&str>,
    option: &str,
) -> Result<OsString, String> {
    if let Some(value) = inline {
        return Ok(OsString::from(value));
    }
    *index += 1;
    rest.get(*index).cloned().ok_or_else(|| {
        tr!(
            "cli.option_requires_value",
            "Option --{option} requires a value.\n{usage}",
            option = option,
            usage = usage_hint()
        )
    })
}

fn parse_track(value: &OsString) -> Result<usize, String> {
    let text = value
        .to_str()
        .ok_or_else(|| tr!("cli.invalid_track_number", "Invalid track number"))?;
    let track = text.parse::<usize>().map_err(|_| {
        tr!(
            "cli.invalid_track_number_value",
            "Invalid track number: {text}",
            text = text
        )
    })?;
    if track == 0 {
        return Err(tr!("cli.track_starts_at_one", "Track number starts at 1"));
    }
    Ok(track)
}

fn render(args: RenderArgs) -> Result<(), String> {
    let mut project = match file_formats::load_file(&args.project).map_err(|error| {
        tr!(
            "cli.load_project_failed",
            "Could not load project {path}: {error}",
            path = args.project.display(),
            error = error
        )
    })? {
        LoadedFile::Project(project) => project,
        LoadedFile::Audio { .. } => {
            return Err(tr!(
                "cli.audio_not_project",
                "{path} is an audio file, not a project",
                path = args.project.display()
            ));
        }
    };
    if project.tracks.is_empty() {
        return Err(tr!("cli.no_tracks", "Project has no tracks"));
    }
    if let Some(track_number) = args.track {
        if track_number > project.tracks.len() {
            return Err(tr!(
                "cli.track_range",
                "Track number must be between 1 and {max}",
                max = project.tracks.len()
            ));
        }
        let selected = project.tracks.remove(track_number - 1);
        project.tracks = vec![selected];
    }
    let voice_track_indices = project
        .tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| track.voice_parts.iter().any(|part| !part.notes.is_empty()))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if voice_track_indices.is_empty() {
        return Err(tr!("cli.no_notes", "Project has no notes to render"));
    }
    let engine_filter = args.engine.as_deref().map(resolve_engine_id).transpose()?;
    let mut selected_voice = None;
    match args.voice.as_deref() {
        Some(query) => {
            let voice = resolve_voice(engine_filter, query)?;
            selected_voice = Some(format!(
                "{} · {}",
                engine_display_name(voice.engine_id),
                voice.name
            ));
            for &index in &voice_track_indices {
                apply_voice_to_track(&mut project.tracks[index], &voice)?;
            }
        }
        None => {
            for &index in &voice_track_indices {
                let engine_id = match engine_filter {
                    Some(engine_id) => engine_id,
                    None => {
                        engine::find(&project.tracks[index].engine_id)
                            .ok_or_else(|| {
                                tr!(
                                    "cli.track_unavailable_engine",
                                    "Track \"{track}\" uses an unavailable engine: {engine}",
                                    track = project.tracks[index].name,
                                    engine = project.tracks[index].engine_id
                                )
                            })?
                            .id
                    }
                };
                let voice = resolve_track_voice(&project.tracks[index], engine_id)?
                    .ok_or_else(|| {
                        tr!(
                            "cli.track_no_voice",
                            "Track \"{track}\" has no installed {engine} voice matching {voice}. Pass --voice <name>.",
                            track = project.tracks[index].name,
                            engine = engine_display_name(engine_id),
                            voice = describe_track_voice(&project.tracks[index])
                        )
                    })?;
                apply_voice_to_track(&mut project.tracks[index], &voice)?;
            }
        }
    }
    if args.force_audible || args.track.is_some() {
        for track in &mut project.tracks {
            track.mute = false;
            track.solo = false;
        }
    }
    if let Some(parent) = args
        .output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(|error| {
            tr!(
                "cli.create_output_dir_failed",
                "Could not create output directory {path}: {error}",
                path = parent.display(),
                error = error
            )
        })?;
    }
    if let Some(voice) = selected_voice {
        eprintln!("{}", tr!("cli.voice_line", "Voice: {voice}", voice = voice));
    }
    eprintln!(
        "{}",
        tr!(
            "cli.rendering_line",
            "Rendering {project} → {output}",
            project = args.project.display(),
            output = args.output.display()
        )
    );
    let mut last_percent = 0u8;
    crate::audio::export_wav_with_progress(&project, &args.output, |progress| {
        let percent = (progress.clamp(0., 1.) * 100.).round() as u8;
        if percent == 100 || percent >= last_percent.saturating_add(10) {
            last_percent = percent;
            eprintln!("  {percent}%");
        }
    })
    .map_err(|error| tr!("cli.render_failed", "Render failed: {error}", error = error))?;
    eprintln!(
        "{}",
        tr!("cli.saved", "Saved {path}", path = args.output.display())
    );
    Ok(())
}

fn apply_voice_to_track(track: &mut Track, voice: &ResolvedVoice) -> Result<(), String> {
    let path = voice.voice_path.to_string_lossy().into_owned();
    let same_voice = track.engine_id == voice.engine_id
        && [
            track.singer_name.as_deref(),
            track.voicebank_name.as_deref(),
            track.singer_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|name| name.trim().eq_ignore_ascii_case(voice.name.trim()));
    if same_voice {
        // Loading a project and rendering its existing voice must keep the
        // saved per-track/per-note settings. assign_voice is for changing the
        // selected voice and intentionally clears voice-specific parameters.
        track.engine_selected = true;
        track.voicebank_path = Some(path);
        track.voicebank_name = Some(voice.name.clone());
        track.singer_name = Some(voice.name.clone());
        track.singer_id = Some(voice.name.clone());
        return Ok(());
    }
    if track.engine_id != voice.engine_id {
        engine::select(track, voice.engine_id)?;
    }
    track.engine_selected = true;
    engine::assign_voice(
        track,
        VoiceAssignment {
            path: &path,
            name: &voice.name,
            default_phonemizer: voice.default_phonemizer.as_deref(),
        },
    )
}

fn describe_track_voice(track: &Track) -> String {
    let mut names = Vec::new();
    for value in [
        track.voicebank_name.as_deref(),
        track.singer_name.as_deref(),
        track.singer_id.as_deref(),
    ] {
        if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty())
            && !names.contains(&value)
        {
            names.push(value);
        }
    }
    if names.is_empty() {
        tr!("cli.no_voice_name", "(no voice name)")
    } else {
        names
            .iter()
            .map(|name| format!("\"{name}\""))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[derive(Clone, Debug)]
struct ResolvedVoice {
    engine_id: &'static str,
    name: String,
    root_path: PathBuf,
    voice_path: PathBuf,
    default_phonemizer: Option<String>,
}

impl ResolvedVoice {
    fn from_choice(engine_id: &'static str, choice: &VoiceChoice) -> Self {
        Self {
            engine_id,
            name: choice.name.clone(),
            root_path: choice.root_path.clone(),
            voice_path: choice.voice_path.clone(),
            default_phonemizer: choice.default_phonemizer.clone(),
        }
    }
}

fn engine_display_name(engine_id: &str) -> &str {
    engine::find(engine_id).map_or(engine_id, |engine| engine.name)
}

fn normalize_identity(value: &str) -> String {
    value
        .chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn resolve_engine_id(query: &str) -> Result<&'static str, String> {
    let needle = normalize_identity(query);
    if needle.is_empty() {
        return Err(tr!(
            "cli.empty_engine_name",
            "Engine name is empty. Available engines: {engines}",
            engines = available_engines()
        ));
    }
    let matches = |exact: bool| {
        ENGINES
            .iter()
            .filter(|engine| {
                let id = normalize_identity(engine.id);
                let name = normalize_identity(engine.name);
                if exact {
                    id == needle || name == needle
                } else {
                    id.contains(&needle) || name.contains(&needle)
                }
            })
            .collect::<Vec<_>>()
    };
    let exact = matches(true);
    if exact.len() == 1 {
        return Ok(exact[0].id);
    }
    if exact.len() > 1 {
        return Err(tr!(
            "cli.ambiguous_engine",
            "Engine \"{query}\" is ambiguous. Available engines: {engines}",
            query = query,
            engines = available_engines()
        ));
    }
    let partial = matches(false);
    match partial.len() {
        1 => Ok(partial[0].id),
        0 => Err(tr!(
            "cli.unknown_engine",
            "Unknown engine \"{query}\". Available engines: {engines}",
            query = query,
            engines = available_engines()
        )),
        _ => Err(tr!(
            "cli.ambiguous_engine",
            "Engine \"{query}\" is ambiguous. Available engines: {engines}",
            query = query,
            engines = available_engines()
        )),
    }
}

fn available_engines() -> String {
    ENGINES
        .iter()
        .map(|engine| format!("{} ({})", engine.id, engine.name))
        .collect::<Vec<_>>()
        .join(", ")
}

fn installed_voices(engine_id: &str) -> Result<Vec<VoiceChoice>, String> {
    static CACHE: OnceLock<Mutex<HashMap<String, Vec<VoiceChoice>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(cache) = cache.lock()
        && let Some(voices) = cache.get(engine_id)
    {
        return Ok(voices.clone());
    }
    let root = crate::app_assets::default_voicebank_dir();
    let scan = engine::scan_voice_choices(engine_id, &root, &mut |_| {})?;
    if let Ok(mut cache) = cache.lock() {
        cache.insert(engine_id.to_owned(), scan.voices.clone());
    }
    Ok(scan.voices)
}

fn choice_identity_keys(choice: &VoiceChoice, installed_root: &Path) -> Vec<String> {
    let mut keys = Vec::new();
    let mut push = |value: &str| {
        let key = normalize_identity(value);
        if !key.is_empty() && !keys.contains(&key) {
            keys.push(key);
        }
    };
    push(&choice.name);
    push(&choice.subtitle);
    for path in [&choice.root_path, &choice.voice_path] {
        if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
            push(name);
        }
        if let Some(name) = path.file_stem().and_then(|name| name.to_str()) {
            push(name);
        }
        if let Ok(relative) = path.strip_prefix(installed_root) {
            push(&relative.to_string_lossy());
        }
    }
    keys
}

fn match_voice_choices(
    choices: &[VoiceChoice],
    installed_root: &Path,
    query: &str,
    partial: bool,
) -> Vec<VoiceChoice> {
    let needle = normalize_identity(query);
    if needle.is_empty() {
        return Vec::new();
    }
    let mut matches = Vec::new();
    let mut seen = HashSet::new();
    for choice in choices {
        let keys = choice_identity_keys(choice, installed_root);
        let hit = keys.iter().any(|key| {
            if partial {
                key.contains(&needle)
            } else {
                key == &needle
            }
        });
        if hit && seen.insert((choice.engine_id.clone(), choice.voice_path.clone())) {
            matches.push(choice.clone());
        }
    }
    matches
}

fn resolve_voice(
    engine_filter: Option<&'static str>,
    query: &str,
) -> Result<ResolvedVoice, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err(tr!("cli.empty_voice_query", "Voice name or path is empty"));
    }
    let path = Path::new(query);
    if path.exists() {
        return resolve_voice_from_path(engine_filter, path)?.ok_or_else(|| {
            tr!(
                "cli.no_voice_at_path",
                "No installed {engine} voice was found at {path}",
                engine = engine_filter.map_or("", engine_display_name),
                path = path.display()
            )
        });
    }
    resolve_voice_by_name(engine_filter, query)?.ok_or_else(|| {
        let scope = engine_filter.map_or_else(
            || tr!("cli.installed_voice_scope", "installed voice"),
            |id| {
                tr!(
                    "cli.installed_engine_voice_scope",
                    "installed {engine} voice",
                    engine = engine_display_name(id)
                )
            },
        );
        tr!(
            "cli.no_voice_matches",
            "No {scope} matches \"{query}\". Run `freeloid --list-voices` to see installed voices.",
            scope = scope,
            query = query
        )
    })
}

fn resolve_voice_by_name(
    engine_filter: Option<&'static str>,
    query: &str,
) -> Result<Option<ResolvedVoice>, String> {
    let engines = engines_for(engine_filter)?;
    let installed_root = crate::app_assets::default_voicebank_dir();
    let catalogs = engines
        .iter()
        .map(|engine| installed_voices(engine.id).map(|voices| (*engine, voices)))
        .collect::<Result<Vec<_>, _>>()?;
    let exact = catalogs
        .iter()
        .flat_map(|(engine, choices)| {
            match_voice_choices(choices, &installed_root, query, false)
                .into_iter()
                .map(|choice| (*engine, choice))
        })
        .collect::<Vec<_>>();
    match exact.len() {
        0 => {}
        1 => {
            let (engine, choice) = &exact[0];
            return Ok(Some(ResolvedVoice::from_choice(engine.id, choice)));
        }
        _ => return Err(ambiguous_voice_error(query, &exact)),
    }
    if normalize_identity(query).chars().count() < 2 {
        return Ok(None);
    }
    let partial = catalogs
        .iter()
        .flat_map(|(engine, choices)| {
            match_voice_choices(choices, &installed_root, query, true)
                .into_iter()
                .map(|choice| (*engine, choice))
        })
        .collect::<Vec<_>>();
    match partial.len() {
        0 => Ok(None),
        1 => {
            let (engine, choice) = &partial[0];
            Ok(Some(ResolvedVoice::from_choice(engine.id, choice)))
        }
        _ => Err(ambiguous_voice_error(query, &partial)),
    }
}

fn engines_for(
    engine_filter: Option<&'static str>,
) -> Result<Vec<&'static EngineDescriptor>, String> {
    match engine_filter {
        Some(engine_id) => Ok(vec![engine::find(engine_id).ok_or_else(|| {
            tr!(
                "app.engine_not_installed",
                "Voice engine is not installed: {engine_id}",
                engine_id = engine_id
            )
        })?]),
        None => Ok(ENGINES.iter().collect()),
    }
}

fn ambiguous_voice_error(query: &str, matches: &[(&EngineDescriptor, VoiceChoice)]) -> String {
    let mut message = tr!(
        "cli.voice_ambiguous",
        "Voice \"{query}\" is ambiguous. Matches:",
        query = query
    );
    for (engine, choice) in matches {
        message.push_str(&tr!(
            "cli.match_line",
            "\n  {engine}: {name} — {path}",
            engine = engine.name,
            name = choice.name,
            path = choice.root_path.display()
        ));
    }
    message.push_str(&tr!(
        "cli.pass_engine_voice_hint",
        "\nPass --engine or a more specific voice name/path."
    ));
    message
}

fn resolve_voice_from_path(
    engine_filter: Option<&'static str>,
    path: &Path,
) -> Result<Option<ResolvedVoice>, String> {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let installed_root = fs::canonicalize(crate::app_assets::default_voicebank_dir()).ok();
    let inside_installed = installed_root
        .as_deref()
        .is_some_and(|root| target.starts_with(root));
    let mut matches = Vec::new();
    let mut seen = HashSet::new();
    if inside_installed {
        for engine in engines_for(engine_filter)? {
            for choice in installed_voices(engine.id)? {
                if choice_matches_path(&choice, &target)
                    && seen.insert((choice.engine_id.clone(), choice.voice_path.clone()))
                {
                    matches.push(ResolvedVoice::from_choice(engine.id, &choice));
                }
            }
        }
    } else {
        let roots = path_scan_roots(&target);
        for engine in engines_for(engine_filter)? {
            for root in &roots {
                let Ok(scan) = engine::scan_voice_choices(engine.id, root, &mut |_| {}) else {
                    continue;
                };
                for choice in scan.voices {
                    if choice_matches_path(&choice, &target)
                        && seen.insert((choice.engine_id.clone(), choice.voice_path.clone()))
                    {
                        matches.push(ResolvedVoice::from_choice(engine.id, &choice));
                    }
                }
            }
        }
    }
    match matches.len() {
        0 => Ok(None),
        1 => Ok(matches.into_iter().next()),
        _ => {
            let mut message = tr!(
                "cli.voice_path_ambiguous",
                "Voice path \"{path}\" is ambiguous. Matches:",
                path = path.display()
            );
            for voice in &matches {
                message.push_str(&tr!(
                    "cli.match_line",
                    "\n  {engine}: {name} — {path}",
                    engine = engine_display_name(voice.engine_id),
                    name = voice.name,
                    path = voice.root_path.display()
                ));
            }
            message.push_str(&tr!(
                "cli.pass_engine_path_hint",
                "\nPass --engine or a more specific path."
            ));
            Err(message)
        }
    }
}

fn path_scan_roots(target: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut current = if target.is_file() {
        target.parent().map(Path::to_path_buf)
    } else {
        Some(target.to_path_buf())
    };
    for _ in 0..2 {
        let Some(path) = current else {
            break;
        };
        if path.as_os_str().is_empty() {
            break;
        }
        if !roots.contains(&path) {
            roots.push(path.clone());
        }
        current = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf);
    }
    roots
}

fn choice_matches_path(choice: &VoiceChoice, target: &Path) -> bool {
    let root = fs::canonicalize(&choice.root_path).unwrap_or_else(|_| choice.root_path.clone());
    let voice = fs::canonicalize(&choice.voice_path).unwrap_or_else(|_| choice.voice_path.clone());
    root == target || voice == target || target.starts_with(&root) || root.starts_with(target)
}

fn resolve_track_voice(
    track: &Track,
    engine_id: &'static str,
) -> Result<Option<ResolvedVoice>, String> {
    if track.engine_id == engine_id
        && let Some(path) = track.voicebank_path.as_deref()
    {
        let path = Path::new(path);
        if path.exists()
            && let Some(voice) = resolve_voice_from_path(Some(engine_id), path)?
        {
            return Ok(Some(voice));
        }
    }
    let mut names = Vec::new();
    for value in [
        track.voicebank_name.as_deref(),
        track.singer_name.as_deref(),
        track.singer_id.as_deref(),
    ] {
        if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty())
            && !names.contains(&value)
        {
            names.push(value);
        }
    }
    let mut ambiguous = None;
    for name in names {
        match resolve_voice_by_name(Some(engine_id), name) {
            Ok(Some(voice)) => return Ok(Some(voice)),
            Ok(None) => {}
            Err(error) => ambiguous = Some(error),
        }
    }
    if let Some(error) = ambiguous {
        return Err(error);
    }
    Ok(None)
}

fn run_list_voices(rest: &[OsString]) -> Result<(), String> {
    let mut engine = None;
    let mut index = 0;
    while index < rest.len() {
        let argument = &rest[index];
        let text = argument.to_string_lossy();
        if let Some(option) = text.strip_prefix("--") {
            let (name, inline) = match option.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (option, None),
            };
            match name {
                "engine" => {
                    if engine.is_some() {
                        return Err(tr!(
                            "cli.engine_given_twice",
                            "Option --engine was given more than once"
                        ));
                    }
                    engine = Some(
                        option_value(rest, &mut index, inline, name)?
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
                _ => {
                    return Err(tr!(
                        "cli.unknown_option",
                        "Unknown option: {option}\n{usage}",
                        option = format!("--{name}"),
                        usage = usage_hint()
                    ));
                }
            }
        } else if text.starts_with('-') {
            return Err(tr!(
                "cli.unknown_option",
                "Unknown option: {option}\n{usage}",
                option = text,
                usage = usage_hint()
            ));
        } else if engine.is_some() {
            return Err(tr!(
                "cli.engine_specified_twice",
                "Engine was specified more than once"
            ));
        } else {
            engine = Some(text.into_owned());
        }
        index += 1;
    }
    let filter = engine.as_deref().map(resolve_engine_id).transpose()?;
    let engines = match filter {
        Some(engine_id) => vec![engine::find(engine_id).expect("resolved engine id")],
        None => ENGINES.iter().collect(),
    };
    let installed_root = crate::app_assets::default_voicebank_dir();
    for (position, descriptor) in engines.into_iter().enumerate() {
        if position > 0 {
            println!();
        }
        println!("{} ({})", descriptor.name, descriptor.id);
        let mut voices = installed_voices(descriptor.id)?;
        if voices.is_empty() {
            println!(
                "{}",
                tr!(
                    "cli.none_installed",
                    "  (none installed in {path})",
                    path = installed_root.display()
                )
            );
            continue;
        }
        voices.sort_by_key(|voice| voice.name.to_lowercase());
        for voice in voices {
            let folder = voice
                .root_path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            if folder.eq_ignore_ascii_case(&voice.name) {
                println!("  {} — {}", voice.name, voice.root_path.display());
            } else {
                println!(
                    "  {} [{}] — {}",
                    voice.name,
                    folder,
                    voice.root_path.display()
                );
            }
        }
    }
    Ok(())
}

fn print_help() {
    let engine_list = ENGINES
        .iter()
        .map(|engine| format!("{} ({})", engine.id, engine.name))
        .collect::<Vec<_>>()
        .join(", ");
    let format_list = file_formats::FORMAT_REGISTRY
        .iter()
        .flat_map(|format| format.extensions.iter().copied())
        .collect::<Vec<_>>()
        .join(", ");
    println!("Freeloid {}\n", env!("FREELOID_VERSION"));
    println!("{}", tr!("cli.help.usage", "Usage:"));
    println!("  freeloid --render --project <FILE> --output <WAV> [options]");
    println!("  freeloid --render <FILE> <VOICEBANK> <WAV> [TRACK]");
    println!("  freeloid --list-voices [--engine <ENGINE>]");
    println!("  freeloid --help");
    println!("  freeloid --version\n");
    println!("{}", tr!("cli.help.render_options", "Render options:"));
    println!(
        "{}",
        tr!(
            "cli.help.project",
            "  --project <FILE>     Project file in any supported format"
        )
    );
    println!(
        "{}",
        tr!("cli.help.output", "  --output <WAV>       Output WAV path")
    );
    println!(
        "{}",
        tr!(
            "cli.help.engine",
            "  --engine <ENGINE>    Voice engine id or name: {engines}",
            engines = engine_list
        )
    );
    println!(
        "{}",
        tr!(
            "cli.help.voice",
            "  --voice <VOICE>      Installed voice name, folder name, or path to a voice folder/model"
        )
    );
    println!(
        "{}",
        tr!(
            "cli.help.voicebank",
            "  --voicebank <VOICE>  Alias for --voice"
        )
    );
    println!(
        "{}",
        tr!(
            "cli.help.track",
            "  --track <N>          Render only the 1-based track number"
        )
    );
    println!(
        "{}",
        tr!(
            "cli.help.notes",
            "When --voice is omitted, voices are resolved from the project's saved singer names."
        )
    );
    println!(
        "{}",
        tr!(
            "cli.help.legacy",
            "Legacy positional form resolves the voicebank from its path or name (--render-ustx is accepted as an alias)."
        )
    );
    println!("{}", tr!("cli.help.formats", "Supported project formats:"));
    println!("  {format_list}\n");
    println!("{}", tr!("cli.help.examples", "Examples:"));
    println!(
        "  freeloid --render --engine <engine> --voice <voice> --project <project> --output out.wav"
    );
    println!("  freeloid --render --project <project> --output out.wav --track 2");
    println!("  freeloid --list-voices --engine <engine>");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_flags_are_parsed_with_equals_and_spaces() {
        let args = [
            "--project",
            "song.vsqx",
            "--output=out.wav",
            "--engine",
            "VOCALOID6",
            "--voice=My Voice",
            "--track",
            "2",
        ]
        .into_iter()
        .map(OsString::from)
        .collect::<Vec<_>>();
        let parsed = parse_render_args(&args).unwrap();
        assert_eq!(parsed.project, PathBuf::from("song.vsqx"));
        assert_eq!(parsed.output, PathBuf::from("out.wav"));
        assert_eq!(parsed.engine.as_deref(), Some("VOCALOID6"));
        assert_eq!(parsed.voice.as_deref(), Some("My Voice"));
        assert_eq!(parsed.track, Some(2));
        assert!(!parsed.force_audible);
    }

    #[test]
    fn legacy_positional_form_still_uses_utau() {
        let args = ["song.ustx", "/banks/teto", "out.wav", "1"]
            .into_iter()
            .map(OsString::from)
            .collect::<Vec<_>>();
        let parsed = parse_render_args(&args).unwrap();
        assert_eq!(parsed.engine, None);
        assert_eq!(parsed.voice.as_deref(), Some("/banks/teto"));
        assert_eq!(parsed.track, Some(1));
        assert!(parsed.force_audible);
    }

    #[test]
    fn engine_queries_resolve_against_the_engine_registry() {
        for engine in ENGINES {
            assert_eq!(resolve_engine_id(engine.id).unwrap(), engine.id);
            assert_eq!(resolve_engine_id(engine.name).unwrap(), engine.id);
            let upper = engine.name.to_uppercase();
            assert_eq!(resolve_engine_id(&upper).unwrap(), engine.id);
        }
        assert!(resolve_engine_id("definitely-not-an-engine").is_err());
    }

    #[test]
    fn voice_identity_matching_uses_names_folders_and_relative_paths() {
        let root = Path::new("/data/voicebanks");
        let choice = VoiceChoice {
            engine_id: "test".into(),
            name: "My Singer".into(),
            root_path: root.join("vendor-My_Singer"),
            voice_path: root.join("vendor-My_Singer"),
            subtitle: "Display Name".into(),
            artwork_path: None,
            default_phonemizer: None,
        };
        assert_eq!(
            match_voice_choices(&[choice.clone()], root, "my singer", false).len(),
            1
        );
        assert_eq!(
            match_voice_choices(&[choice.clone()], root, "My_Singer", false).len(),
            1
        );
        assert_eq!(
            match_voice_choices(&[choice.clone()], root, "vendor-My_Singer", false).len(),
            1
        );
        assert_eq!(
            match_voice_choices(&[choice], root, "Display Name", false).len(),
            1
        );
    }
    #[test]
    fn cli_voice_render_preserves_settings_for_the_same_project_voice() {
        let mut track = crate::model::Track::new("Lead".into(), Vec::new());
        track.engine_id = crate::model::SYNTHV_ENGINE_ID.into();
        track.singer_name = Some("Kasane Teto".into());
        track.engine_settings.synthv_language = Some("japanese".into());
        track
            .engine_settings
            .synthv_style_weights
            .insert("Cute".into(), 0.5);
        track.engine_settings.synthv_loudness = 2.0;
        let voice = ResolvedVoice {
            engine_id: crate::model::SYNTHV_ENGINE_ID,
            name: "Kasane Teto".into(),
            root_path: PathBuf::from("/banks/teto"),
            voice_path: PathBuf::from("/banks/teto/voice.nofs"),
            default_phonemizer: None,
        };
        apply_voice_to_track(&mut track, &voice).unwrap();
        assert_eq!(
            track.voicebank_path.as_deref(),
            Some("/banks/teto/voice.nofs")
        );
        assert_eq!(
            track.engine_settings.synthv_language.as_deref(),
            Some("japanese")
        );
        assert_eq!(track.engine_settings.synthv_style_weights["Cute"], 0.5);
        assert_eq!(track.engine_settings.synthv_loudness, 2.0);

        let other = ResolvedVoice {
            name: "GUMI AI".into(),
            ..voice
        };
        apply_voice_to_track(&mut track, &other).unwrap();
        assert_eq!(track.singer_name.as_deref(), Some("GUMI AI"));
        assert_eq!(track.engine_settings.synthv_language, None);
        assert!(track.engine_settings.synthv_style_weights.is_empty());
        assert_eq!(track.engine_settings.synthv_loudness, 0.0);
    }
}
