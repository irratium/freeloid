use super::*;
use serde::Serialize;

pub(crate) fn export_ust(project: &Project) -> Result<Vec<u8>, String> {
    let active_tracks = project
        .tracks
        .iter()
        .filter(|track| track.voice_parts.iter().any(|part| !part.notes.is_empty()))
        .collect::<Vec<_>>();
    if active_tracks.len() != 1 {
        return Err("UST supports exactly one non-empty vocal track".into());
    }
    if project
        .tracks
        .iter()
        .any(|track| !track.audio_parts.is_empty())
    {
        return Err("UST cannot represent audio parts".into());
    }
    if project.time_signature_numerator != 4
        || project.time_signature_denominator != 4
        || !project.meters.is_empty()
    {
        return Err("UST export cannot represent time signature changes".into());
    }
    let track = active_tracks[0];
    let mut notes = Vec::new();
    for part in &track.voice_parts {
        for note in &part.notes {
            if note.position.saturating_add(part.position) < 0 {
                return Err("UST cannot represent notes before tick zero".into());
            }
            let default_pitch = note.pitch_curve.iter().all(|point| point.y == 0.);
            if !default_pitch
                || note.tuning != 0
                || note.vibrato != model::Vibrato::default()
                || !note.expressions.is_empty()
                || !note.phoneme_expressions.is_empty()
                || !note.phoneme_overrides.is_empty()
                || note.phoneme.is_some()
                || note.phonemizer.is_some()
            {
                return Err(
                    "UST export cannot represent this note's pitch or phoneme controls".into(),
                );
            }
            if note.lyric.contains(['\n', '\r']) {
                return Err("UST lyrics cannot contain line breaks".into());
            }
            let lyric = note
                .lyric
                .strip_prefix('[')
                .and_then(|value| value.strip_suffix(']'))
                .map(|alias| format!("!{alias}"))
                .unwrap_or_else(|| note.lyric.clone());
            notes.push((
                part.position.saturating_add(note.position),
                note.duration.max(1),
                note.tone,
                lyric,
            ));
        }
        if !part.curves.is_empty() || !part.masked_curves.is_empty() {
            return Err("UST export cannot represent part expression curves".into());
        }
    }
    notes.sort_by_key(|note| note.0);
    if notes.is_empty() {
        return Err("Project contains no notes to export as UST".into());
    }

    let mut output = String::from("[#SETTING]\nCharset=UTF-8\nTempo=");
    output.push_str(&format!(
        "{:.8}\nProjectName={}\n",
        project.bpm,
        project.name.replace(['\n', '\r'], " ")
    ));
    let mut last_position = 0_i32;
    let mut event_index = 0_u32;
    let mut tempo_events = project
        .tempos
        .iter()
        .filter(|(tick, _)| **tick > 0)
        .peekable();
    let mut note_index = 0;
    loop {
        let next_note = notes.get(note_index).map(|note| note.0);
        let next_tempo = tempo_events.peek().map(|(tick, _)| **tick);
        let Some(position) = next_note.into_iter().chain(next_tempo).min() else {
            break;
        };
        let tempo = if next_tempo == Some(position) {
            tempo_events.next().map(|(_, bpm)| *bpm)
        } else {
            None
        };
        let note = if next_note == Some(position) {
            let note = &notes[note_index];
            note_index += 1;
            Some(note)
        } else {
            None
        };
        output.push_str(&format!("[#{event_index:04}]\n"));
        event_index = event_index.saturating_add(1);
        if let Some(bpm) = tempo {
            output.push_str(&format!("Tempo={bpm:.8}\n"));
        }
        if let Some((_, duration, tone, lyric)) = note {
            output.push_str(&format!(
                "Length={duration}\nDuration={duration}\nDelta={}\nNoteNum={}\nLyric={}\n",
                position.saturating_sub(last_position),
                (*tone).clamp(0, 131),
                if lyric.is_empty() { "la" } else { lyric },
            ));
        } else {
            output.push_str(&format!(
                "Length=0\nDuration=0\nDelta={}\nLyric=r\n",
                position.saturating_sub(last_position),
            ));
        }
        last_position = position;
    }
    output.push_str("[#TRACKEND]\n");
    Ok(output.into_bytes())
}

#[derive(Serialize)]
struct UstxTempo {
    position: i32,
    bpm: f64,
}

#[derive(Serialize)]
struct UstxMeter {
    bar_position: i32,
    beat_per_bar: u8,
    beat_unit: u8,
}

#[derive(Serialize)]
struct UstxTrack {
    track_name: String,
    phonemizer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    engine_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    singer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expression_graph: Option<String>,
    renderer_settings: UstxRendererSettings,
    mute: bool,
    solo: bool,
    volume: f64,
    pan: f32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    track_expressions: Vec<model::ExpressionDescriptor>,
}

#[derive(Serialize)]
struct UstxRendererSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    renderer: Option<String>,
}

#[derive(Serialize)]
struct UstxPart {
    track_no: usize,
    name: String,
    position: i32,
    duration: i32,
    notes: Vec<UstxNote>,
    curves: Vec<UstxCurve>,
    masked_curves: Vec<UstxMaskedCurve>,
}

#[derive(Serialize)]
struct UstxNote {
    id: Uuid,
    position: i32,
    duration: i32,
    tone: i32,
    lyric: String,
    tuning: i32,
    pitch: UstxPitch,
    vibrato: model::Vibrato,
    phoneme_expressions: Vec<UstxExpression>,
    phoneme_overrides: Vec<UstxPhonemeOverride>,
    #[serde(skip_serializing_if = "Option::is_none")]
    phonemizer: Option<String>,
}

#[derive(Serialize)]
struct UstxPitch {
    snap_first: bool,
    data: Vec<model::PitchPoint>,
}

#[derive(Serialize)]
struct UstxExpression {
    index: usize,
    abbr: String,
    value: i32,
}

#[derive(Serialize)]
struct UstxPhonemeOverride {
    index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    phoneme: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    offset: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    preutter_delta: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    overlap_delta: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attack_time_delta: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    release_time_delta: Option<f32>,
}

#[derive(Serialize)]
struct UstxCurve {
    abbr: String,
    xs: Vec<i32>,
    ys: Vec<i32>,
}

#[derive(Serialize)]
struct UstxMaskedCurve {
    abbr: String,
    runs: Vec<model::MaskedCurveRun>,
}

#[derive(Serialize)]
struct UstxDocument {
    name: String,
    ustx_version: &'static str,
    resolution: i32,
    tempos: Vec<UstxTempo>,
    time_signatures: Vec<UstxMeter>,
    expressions: BTreeMap<String, model::ExpressionDescriptor>,
    tracks: Vec<UstxTrack>,
    voice_parts: Vec<UstxPart>,
    expression_graphs: Vec<model::ExpressionGraph>,
    default_expression_graphs: BTreeMap<String, String>,
}

pub(crate) fn export_ustx(project: &Project) -> Result<Vec<u8>, String> {
    if project
        .tracks
        .iter()
        .any(|track| !track.audio_parts.is_empty())
    {
        return Err("USTX export cannot represent audio parts yet".into());
    }
    let mut tempos = vec![UstxTempo {
        position: 0,
        bpm: project.bpm,
    }];
    tempos.extend(
        project
            .tempos
            .iter()
            .filter_map(|(&position, &bpm)| (position > 0).then_some(UstxTempo { position, bpm })),
    );
    let mut time_signatures = vec![UstxMeter {
        bar_position: 0,
        beat_per_bar: project.time_signature_numerator,
        beat_unit: project.time_signature_denominator,
    }];
    time_signatures.extend(project.meters.iter().map(
        |(&bar_position, &(numerator, denominator))| UstxMeter {
            bar_position,
            beat_per_bar: numerator,
            beat_unit: denominator,
        },
    ));

    let mut tracks = Vec::with_capacity(project.tracks.len());
    let mut voice_parts = Vec::new();
    for (track_no, track) in project.tracks.iter().enumerate() {
        tracks.push(UstxTrack {
            track_name: track.name.clone(),
            phonemizer: track.phonemizer.clone(),
            engine_id: (track.engine_id != crate::model::UTAU_ENGINE_ID)
                .then(|| track.engine_id.clone()),
            singer: track.singer_id.clone(),
            expression_graph: track.engine_settings.expression_graph.clone(),
            renderer_settings: UstxRendererSettings {
                renderer: track.engine_settings.renderer.clone(),
            },
            mute: track.mute,
            solo: track.solo,
            volume: 20. * track.volume.max(0.000001).log10() as f64,
            pan: track.pan.clamp(-1., 1.),
            track_expressions: track.expression_descriptors.clone(),
        });
        for part in &track.voice_parts {
            let notes = part
                .notes
                .iter()
                .map(export_ustx_note)
                .collect::<Result<Vec<_>, _>>()?;
            let curves = part
                .curves
                .iter()
                .map(|(abbr, curve)| UstxCurve {
                    abbr: abbr.clone(),
                    xs: curve.0.keys().copied().collect(),
                    ys: curve.0.values().copied().collect(),
                })
                .collect();
            let masked_curves = part
                .masked_curves
                .iter()
                .map(|(abbr, runs)| UstxMaskedCurve {
                    abbr: abbr.clone(),
                    runs: runs.clone(),
                })
                .collect();
            voice_parts.push(UstxPart {
                track_no,
                name: part.name.clone(),
                position: part.position,
                duration: part.duration,
                notes,
                curves,
                masked_curves,
            });
        }
    }
    let document = UstxDocument {
        name: project.name.clone(),
        ustx_version: "0.7",
        resolution: TICKS_PER_QUARTER,
        tempos,
        time_signatures,
        expressions: project.expression_descriptors.clone(),
        tracks,
        voice_parts,
        expression_graphs: project.expression_graphs.clone(),
        default_expression_graphs: project.default_expression_graphs.clone(),
    };
    serde_yaml::to_string(&document)
        .map(String::into_bytes)
        .map_err(|error| error.to_string())
}

fn export_ustx_note(note: &Note) -> Result<UstxNote, String> {
    let mut expressions = BTreeMap::<(usize, String), i32>::new();
    for (&index, values) in &note.phoneme_expressions {
        for (abbr, &value) in values {
            expressions.insert((index, abbr.clone()), value);
        }
    }
    for (abbr, &value) in &note.expressions {
        expressions.entry((0, abbr.clone())).or_insert(value);
    }
    let phoneme_expressions = expressions
        .into_iter()
        .map(|((index, abbr), value)| UstxExpression { index, abbr, value })
        .collect();

    let mut overrides = note
        .phoneme_overrides
        .iter()
        .map(|(&index, value)| {
            (
                index,
                UstxPhonemeOverride {
                    index,
                    phoneme: value.phoneme.clone(),
                    offset: value.offset,
                    preutter_delta: value.preutter_delta,
                    overlap_delta: value.overlap_delta,
                    attack_time_delta: value.attack_time_delta,
                    release_time_delta: value.release_time_delta,
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
    if let Some(phoneme) = &note.phoneme {
        overrides
            .entry(0)
            .or_insert_with(|| UstxPhonemeOverride {
                index: 0,
                phoneme: None,
                offset: None,
                preutter_delta: None,
                overlap_delta: None,
                attack_time_delta: None,
                release_time_delta: None,
            })
            .phoneme = Some(phoneme.clone());
    }
    Ok(UstxNote {
        id: note.id,
        position: note.position,
        duration: note.duration,
        tone: note.tone,
        lyric: note.lyric.clone(),
        tuning: note.tuning,
        pitch: UstxPitch {
            snap_first: note.snap_first,
            data: note.pitch_curve.clone(),
        },
        vibrato: note.vibrato,
        phoneme_expressions,
        phoneme_overrides: overrides.into_values().collect(),
        phonemizer: note.phonemizer.clone(),
    })
}

#[cfg(test)]
pub(crate) fn parse_ustx(text: &str) -> Result<Project, String> {
    parse_ustx_at(text, None)
}

pub(crate) fn parse_ust_bytes(bytes: &[u8]) -> Result<Project, String> {
    let text = if bytes.starts_with(&[0xFF, 0xFE]) {
        let words = bytes[2..]
            .chunks_exact(2)
            .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
            .collect::<Vec<_>>();
        String::from_utf16_lossy(&words)
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        let words = bytes[2..]
            .chunks_exact(2)
            .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
            .collect::<Vec<_>>();
        String::from_utf16_lossy(&words)
    } else {
        let charset = bytes
            .split(|byte| *byte == b'\n')
            .take(10)
            .filter_map(|line| std::str::from_utf8(line).ok())
            .find_map(|line| {
                let (key, value) = line.trim().trim_start_matches('\u{feff}').split_once('=')?;
                key.eq_ignore_ascii_case("charset").then_some(value.trim())
            });
        let encoding = charset
            .and_then(|label| encoding_rs::Encoding::for_label(label.as_bytes()))
            .unwrap_or(encoding_rs::SHIFT_JIS);
        encoding.decode(bytes).0.into_owned()
    };
    parse_ust(&text)
}

pub(crate) fn parse_ust(text: &str) -> Result<Project, String> {
    let mut project = Project {
        tracks: Vec::new(),
        ..Project::default()
    };
    let mut tempo = 120.;
    let mut project_name = None;
    let mut blocks = Vec::<HashMap<String, String>>::new();
    let mut block = HashMap::new();
    let mut in_note = false;
    for raw_line in text.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.starts_with("[#") && line.ends_with(']') {
            if in_note {
                blocks.push(std::mem::take(&mut block));
            }
            in_note = line != "[#SETTING]" && line != "[#TRACKEND]" && line != "[#PREV]";
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim().to_owned();
            if in_note {
                block.insert(key, value);
            } else {
                match key.as_str() {
                    "tempo" => tempo = value.parse::<f64>().unwrap_or(tempo),
                    "projectname" => project_name = Some(value),
                    _ => {}
                }
            }
        }
    }
    if in_note {
        blocks.push(block);
    }
    let mut should_fix_tempo = !tempo.is_finite() || tempo <= 0. || tempo > 1000.;
    if tempo.is_finite() && tempo > 0. {
        project.set_tempo(0, tempo);
    }
    let mut last_position = 0_i32;
    let mut last_end = 0_i32;
    let mut notes = Vec::new();
    for block in blocks {
        let length = block
            .get("length")
            .and_then(|value| value.parse::<i32>().ok());
        let delta = block
            .get("delta")
            .and_then(|value| value.parse::<i32>().ok());
        let explicit_duration = block
            .get("duration")
            .and_then(|value| value.parse::<i32>().ok());
        let position = if delta.is_some() && explicit_duration.is_some() && length.is_some() {
            last_position.saturating_add(delta.unwrap())
        } else {
            last_end
        }
        .max(0);
        let duration = if delta.is_some() && explicit_duration.is_some() && length.is_some() {
            explicit_duration.unwrap().max(0)
        } else {
            length.unwrap_or(0).max(0)
        };
        if let Some(next_tempo) = block
            .get("tempo")
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|value| value.is_finite() && *value > 0.)
        {
            if should_fix_tempo {
                project.set_tempo(0, next_tempo);
                should_fix_tempo = false;
            } else if (next_tempo - project.bpm_at(position)).abs() > f64::EPSILON {
                project.set_tempo(position, next_tempo);
            }
        }
        let lyric = block.get("lyric").map(String::as_str).unwrap_or("la");
        let lyric = lyric.strip_prefix('?').unwrap_or(lyric);
        if !lyric.eq_ignore_ascii_case("r") && duration > 0 {
            let tone = block
                .get("notenum")
                .and_then(|value| value.parse::<i32>().ok())
                .unwrap_or(60)
                .clamp(0, 131);
            let lyric = lyric
                .strip_prefix('!')
                .map(|alias| format!("[{alias}]"))
                .unwrap_or_else(|| lyric.to_owned());
            notes.push(Note::new(position, duration, tone, lyric));
        }
        last_position = position;
        last_end = position.saturating_add(duration);
    }
    if notes.is_empty() {
        return Err("UST file contains no note events".into());
    }
    project.tracks.push(Track::new(
        "Track 1".into(),
        vec![VoicePart {
            name: "Imported Part".into(),
            position: 0,
            notes,
            ..Default::default()
        }],
    ));
    project.name = project_name.unwrap_or_else(|| "UST Import".into());
    project.validate();
    Ok(project)
}

pub(crate) fn parse_ustx_at(text: &str, base: Option<&std::path::Path>) -> Result<Project, String> {
    let document: serde_yaml::Value =
        serde_yaml::from_str(text).map_err(|error| error.to_string())?;
    let mut project = Project {
        tracks: Vec::new(),
        ..Project::default()
    };
    if let Some(name) = yaml_field(&document, "name").and_then(serde_yaml::Value::as_str) {
        project.name = name.to_owned();
    }
    for (abbr, descriptor) in parse_expression_descriptor_map(yaml_field(&document, "expressions"))
    {
        project.expression_descriptors.insert(abbr, descriptor);
    }
    for tempo in document["tempos"].as_sequence().into_iter().flatten() {
        let tick = tempo["position"]
            .as_i64()
            .unwrap_or_default()
            .clamp(0, i32::MAX as i64) as i32;
        if let Some(bpm) = tempo["bpm"].as_f64().filter(|b| b.is_finite() && *b > 0.) {
            project.set_tempo(tick, bpm);
        }
    }
    for signature in document["time_signatures"]
        .as_sequence()
        .into_iter()
        .flatten()
    {
        let bar = signature["bar_position"]
            .as_i64()
            .unwrap_or_default()
            .clamp(0, i32::MAX as i64) as i32;
        let num = yaml_field_any(signature, &["beat_per_bar", "numerator"])
            .and_then(serde_yaml::Value::as_i64)
            .unwrap_or(4)
            .clamp(1, 32) as u8;
        let den = yaml_field_any(signature, &["beat_unit", "denominator"])
            .and_then(serde_yaml::Value::as_i64)
            .unwrap_or(4)
            .clamp(1, 32) as u8;
        if den.is_power_of_two() {
            project.set_meter(bar, num, den);
        }
    }
    if let Some(tracks) = yaml_field(&document, "tracks").and_then(serde_yaml::Value::as_sequence) {
        project.tracks = tracks
            .iter()
            .enumerate()
            .map(|(index, track)| {
                let mut result = Track::new(
                    yaml_field(track, "track_name")
                        .or_else(|| yaml_field(track, "name"))
                        .and_then(serde_yaml::Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("Track {}", index + 1)),
                    Vec::new(),
                );
                if let Some(id) =
                    yaml_field(track, "phonemizer").and_then(serde_yaml::Value::as_str)
                {
                    result.phonemizer = id.to_owned();
                }
                if let Some(id) = yaml_field(track, "engine_id").and_then(serde_yaml::Value::as_str)
                    && crate::engine::find(id).is_some()
                {
                    result.engine_id = id.to_owned();
                    result.engine_selected = true;
                }
                if result.phonemizer == "synthv-phones" {
                    result.engine_id = crate::model::SYNTHV_ENGINE_ID.to_owned();
                    result.engine_selected = true;
                }
                if result.phonemizer == "v4-lyrics" {
                    result.engine_id = crate::model::V4_ENGINE_ID.to_owned();
                    result.engine_selected = true;
                }
                if result.phonemizer == "v6-lyrics" {
                    result.engine_id = crate::model::V6_ENGINE_ID.to_owned();
                    result.engine_selected = true;
                }
                result.mute = yaml_field(track, "mute")
                    .and_then(serde_yaml::Value::as_bool)
                    .unwrap_or(false);
                result.solo = yaml_field(track, "solo")
                    .and_then(serde_yaml::Value::as_bool)
                    .unwrap_or(false);
                result.volume = yaml_field(track, "volume")
                    .and_then(serde_yaml::Value::as_f64)
                    .map(|decibels| 10_f32.powf((decibels as f32 / 20.).clamp(-120., 24.)))
                    .unwrap_or(1.);
                result.pan = yaml_field(track, "pan")
                    .and_then(serde_yaml::Value::as_f64)
                    .unwrap_or(0.)
                    .clamp(-1., 1.) as f32;
                result.expression_descriptors = parse_expression_descriptor_list(yaml_field_any(
                    track,
                    &["track_expressions", "TrackExpressions"],
                ));
                result.engine_settings.utau_resampler = Some("worldline".into());
                result.engine_settings.renderer =
                    yaml_field_any(track, &["renderer_settings", "RendererSettings"])
                        .and_then(|settings| yaml_field(settings, "renderer"))
                        .and_then(serde_yaml::Value::as_str)
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned);
                result.engine_settings.expression_graph =
                    yaml_field_any(track, &["expression_graph", "expressionGraph"])
                        .and_then(serde_yaml::Value::as_str)
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned);
                result.singer_id = yaml_field(track, "singer")
                    .and_then(serde_yaml::Value::as_str)
                    .filter(|id| !id.trim().is_empty())
                    .map(str::to_owned);
                result.voicebank_name = result.singer_id.clone();
                result
            })
            .collect();
    }
    project.default_expression_graphs = yaml_field_any(
        &document,
        &["default_expression_graphs", "defaultExpressionGraphs"],
    )
    .and_then(serde_yaml::Value::as_mapping)
    .into_iter()
    .flatten()
    .filter_map(|(slot, id)| Some((slot.as_str()?.to_owned(), id.as_str()?.to_owned())))
    .collect();
    project.expression_graphs =
        yaml_field_any(&document, &["expression_graphs", "expressionGraphs"])
            .and_then(serde_yaml::Value::as_sequence)
            .into_iter()
            .flatten()
            .filter_map(parse_expression_graph)
            .collect();
    let parts = yaml_field(&document, "voice_parts")
        .and_then(serde_yaml::Value::as_sequence)
        .cloned()
        .unwrap_or_default();
    for source_part in &parts {
        let track_no = yaml_field(source_part, "track_no")
            .and_then(serde_yaml::Value::as_i64)
            .unwrap_or(0)
            .max(0) as usize;
        while project.tracks.len() <= track_no {
            let index = project.tracks.len() + 1;
            project
                .tracks
                .push(Track::new(format!("Track {index}"), Vec::new()));
        }
        let part_position = yaml_field(source_part, "position")
            .and_then(serde_yaml::Value::as_i64)
            .unwrap_or(0)
            .clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        let part_name = yaml_field(source_part, "name")
            .and_then(serde_yaml::Value::as_str)
            .unwrap_or("Voice Part")
            .to_owned();
        let source_notes = yaml_field(source_part, "notes")
            .and_then(serde_yaml::Value::as_sequence)
            .cloned()
            .unwrap_or_default();
        let mut notes: Vec<Note> = source_notes
            .iter()
            .filter_map(|source_note| {
                let position = yaml_field(source_note, "position")?
                    .as_i64()?
                    .clamp(i32::MIN as i64, i32::MAX as i64) as i32;
                let duration = yaml_field(source_note, "duration")?
                    .as_i64()?
                    .clamp(1, i32::MAX as i64) as i32;
                let tone = yaml_field(source_note, "tone")?.as_i64()?.clamp(0, 131) as i32;
                let id = yaml_field(source_note, "id")
                    .and_then(serde_yaml::Value::as_str)
                    .and_then(|id| Uuid::parse_str(id).ok())
                    .unwrap_or_else(new_id);
                let lyric = yaml_lyric(yaml_field(source_note, "lyric"));
                let tuning = yaml_field(source_note, "tuning")
                    .and_then(serde_yaml::Value::as_i64)
                    .unwrap_or(0)
                    .clamp(i32::MIN as i64, i32::MAX as i64) as i32;
                let mut pitch_curve: Vec<model::PitchPoint> = yaml_field(source_note, "pitch")
                    .and_then(|pitch| yaml_field(pitch, "data"))
                    .and_then(serde_yaml::Value::as_sequence)
                    .into_iter()
                    .flatten()
                    .filter_map(|point| {
                        let x = yaml_field_any(point, &["x", "X"])?.as_f64()?;
                        let y = yaml_field_any(point, &["y", "Y"])?.as_f64()?;
                        let shape = yaml_field_any(point, &["shape", "Shape"])
                            .and_then(serde_yaml::Value::as_str)
                            .map(|shape| match shape.to_ascii_lowercase().as_str() {
                                "l" | "linear" => PitchPointShape::Linear,
                                "i" | "in" => PitchPointShape::In,
                                "o" | "out" => PitchPointShape::Out,
                                "sp" | "spline" => PitchPointShape::Spline,
                                _ => PitchPointShape::InOut,
                            })
                            .unwrap_or_default();
                        Some(model::PitchPoint {
                            x: x as f32,
                            y: y as f32,
                            shape,
                        })
                    })
                    .collect();
                pitch_curve.sort_by(|a, b| a.x.total_cmp(&b.x));
                if pitch_curve.is_empty() {
                    pitch_curve = Note::default_pitch();
                }
                let mut vibrato = model::Vibrato::default();
                if let Some(data) = yaml_field(source_note, "vibrato") {
                    vibrato.drift = data["drift"].as_f64().unwrap_or(0.) as f32;
                    vibrato.vol_link = yaml_field_any(data, &["vol_link", "volLink"])
                        .and_then(serde_yaml::Value::as_f64)
                        .unwrap_or(0.) as f32;
                    vibrato.length = yaml_field(data, "length")
                        .and_then(serde_yaml::Value::as_f64)
                        .unwrap_or(0.0) as f32;
                    vibrato.period = yaml_field(data, "period")
                        .and_then(serde_yaml::Value::as_f64)
                        .unwrap_or(175.0) as f32;
                    vibrato.depth = yaml_field(data, "depth")
                        .and_then(serde_yaml::Value::as_f64)
                        .unwrap_or(25.0) as f32;
                    vibrato.fade_in = yaml_field_any(data, &["in", "fade_in"])
                        .and_then(serde_yaml::Value::as_f64)
                        .unwrap_or(10.0) as f32;
                    vibrato.fade_out = yaml_field_any(data, &["out", "fade_out"])
                        .and_then(serde_yaml::Value::as_f64)
                        .unwrap_or(10.0) as f32;
                    vibrato.shift = yaml_field(data, "shift")
                        .and_then(serde_yaml::Value::as_f64)
                        .unwrap_or(0.0) as f32;
                }
                Some(Note {
                    id,
                    position,
                    duration,
                    tone,
                    lyric,
                    tuning,
                    engine_settings: model::SynthVNoteSettings::default(),
                    pitch_curve,
                    snap_first: source_note["pitch"]["snap_first"].as_bool().unwrap_or(true),
                    vibrato,
                    expressions: source_note["phoneme_expressions"]
                        .as_sequence()
                        .into_iter()
                        .flatten()
                        .filter_map(|e| {
                            if e["index"].as_i64().unwrap_or_default() != 0 {
                                return None;
                            }
                            Some((
                                e["abbr"].as_str()?.to_owned(),
                                clamp_ustx_expression(
                                    e["abbr"].as_str()?,
                                    e["value"].as_f64()?.round() as i32,
                                ),
                            ))
                        })
                        .collect(),
                    phoneme_expressions: source_note["phoneme_expressions"]
                        .as_sequence()
                        .into_iter()
                        .flatten()
                        .filter_map(|e| {
                            let index =
                                e["index"].as_i64().unwrap_or_default().clamp(0, i64::MAX) as usize;
                            Some((
                                index,
                                e["abbr"].as_str()?.to_owned(),
                                clamp_ustx_expression(
                                    e["abbr"].as_str()?,
                                    e["value"].as_f64()?.round() as i32,
                                ),
                            ))
                        })
                        .fold(BTreeMap::new(), |mut map, (index, abbr, value)| {
                            map.entry(index)
                                .or_insert_with(BTreeMap::new)
                                .insert(abbr, value);
                            map
                        }),
                    phonemizer_expressions: BTreeMap::new(),
                    phoneme_overrides: source_note["phoneme_overrides"]
                        .as_sequence()
                        .into_iter()
                        .flatten()
                        .filter_map(|e| {
                            Some((
                                e["index"].as_i64().unwrap_or_default().clamp(0, i64::MAX) as usize,
                                model::PhonemeOverride {
                                    phoneme: e["phoneme"].as_str().map(str::to_owned),
                                    offset: e["offset"]
                                        .as_i64()
                                        .and_then(|v| i32::try_from(v).ok()),
                                    preutter_delta: e["preutter_delta"]
                                        .as_f64()
                                        .or_else(|| e["preutterDelta"].as_f64())
                                        .map(|v| v as f32),
                                    overlap_delta: e["overlap_delta"]
                                        .as_f64()
                                        .or_else(|| e["overlapDelta"].as_f64())
                                        .map(|v| v as f32),
                                    attack_time_delta: e["attack_time_delta"]
                                        .as_f64()
                                        .or_else(|| e["attackTimeDelta"].as_f64())
                                        .map(|v| v as f32),
                                    release_time_delta: e["release_time_delta"]
                                        .as_f64()
                                        .or_else(|| e["releaseTimeDelta"].as_f64())
                                        .map(|v| v as f32),
                                },
                            ))
                        })
                        .collect(),
                    phonemizer: source_note["phonemizer"].as_str().map(str::to_owned),
                    phoneme: source_note["phoneme_overrides"]
                        .as_sequence()
                        .and_then(|list| {
                            list.iter()
                                .find(|e| e["index"].as_i64().unwrap_or_default() == 0)
                        })
                        .and_then(|e| e["phoneme"].as_str())
                        .map(str::to_owned),
                })
            })
            .collect();
        notes.sort_by_key(|note| note.position);
        let duration = yaml_field(source_part, "duration")
            .and_then(serde_yaml::Value::as_i64)
            .unwrap_or(0)
            .clamp(0, i32::MAX as i64) as i32;
        let curves = yaml_field(source_part, "curves")
            .and_then(serde_yaml::Value::as_sequence)
            .into_iter()
            .flatten()
            .filter_map(|curve| {
                let name = yaml_field(curve, "abbr")?.as_str()?;
                let xs = yaml_field(curve, "xs")?.as_sequence()?;
                let ys = yaml_field(curve, "ys")?.as_sequence()?;
                let values = xs
                    .iter()
                    .zip(ys)
                    .filter_map(|(x, y)| {
                        Some((
                            i32::try_from(x.as_i64()?).ok()?,
                            i32::try_from(y.as_i64()?).ok()?,
                        ))
                    })
                    .collect();
                Some((name.to_owned(), model::Curve(values)))
            })
            .collect();
        let masked_curves = yaml_field(source_part, "masked_curves")
            .or_else(|| yaml_field(source_part, "maskedCurves"))
            .and_then(serde_yaml::Value::as_sequence)
            .into_iter()
            .flatten()
            .filter_map(|curve| {
                let abbr = yaml_field(curve, "abbr")?.as_str()?.to_owned();
                let runs = yaml_field(curve, "runs")?
                    .as_sequence()?
                    .iter()
                    .filter_map(|run| {
                        let x = i32::try_from(yaml_field(run, "x")?.as_i64()?).ok()?;
                        let ys = yaml_field(run, "ys")?
                            .as_sequence()?
                            .iter()
                            .filter_map(|value| value.as_f64().map(|value| value as f32))
                            .collect();
                        Some(model::MaskedCurveRun { x, ys })
                    })
                    .collect();
                Some((abbr, runs))
            })
            .collect();
        project.tracks[track_no].voice_parts.push(VoicePart {
            name: part_name,
            position: part_position,
            notes,
            duration,
            curves,
            masked_curves,
            engine_settings: model::SynthVPartSettings::default(),
        });
    }
    for source in document["wave_parts"].as_sequence().into_iter().flatten() {
        let track_no = source["track_no"].as_i64().unwrap_or(0).max(0) as usize;
        while project.tracks.len() <= track_no {
            let index = project.tracks.len() + 1;
            project
                .tracks
                .push(Track::new(format!("Track {index}"), Vec::new()));
        }
        let position = source["position"]
            .as_i64()
            .unwrap_or(0)
            .clamp(0, i32::MAX as i64) as i32;
        let skip = source["skip"]
            .as_i64()
            .unwrap_or(0)
            .clamp(0, i32::MAX as i64) as i32;
        let trim = source["trim"]
            .as_i64()
            .unwrap_or(0)
            .clamp(0, i32::MAX as i64) as i32;
        let duration_ms = source["file_duration_ms"]
            .as_f64()
            .or_else(|| source["fileDurationMs"].as_f64())
            .unwrap_or(0.)
            .max(0.);
        let axis = project.axis();
        let source_start_ms = axis.ms(position.saturating_sub(skip) as f64);
        let file_end = axis.tick(source_start_ms + duration_ms).round() as i32;
        let end = file_end.saturating_sub(trim);
        let trim_ms = axis.elapsed(end, file_end).max(0.) as f64;
        let relative = source["relative_path"]
            .as_str()
            .or_else(|| source["relativePath"].as_str())
            .unwrap_or_default();
        let wave_path = base
            .map(|base| base.join(relative))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| relative.to_owned());
        let fade_in = source["fadein"]
            .as_i64()
            .unwrap_or(0)
            .clamp(0, i32::MAX as i64) as i32;
        let fade_out = source["fadeout"]
            .as_i64()
            .unwrap_or(0)
            .clamp(0, i32::MAX as i64) as i32;
        let name = std::path::Path::new(relative)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Audio".into());
        let waveform = audio::inspect_audio(std::path::Path::new(&wave_path))
            .map(|(_, waveform)| waveform)
            .unwrap_or_default();
        project.tracks[track_no].audio_parts.push(model::AudioPart {
            name,
            path: wave_path,
            position,
            duration: end.saturating_sub(position).max(1),
            source_duration_ms: duration_ms,
            source_offset_ms: (axis.ms(position as f64) - source_start_ms).max(0.),
            trim_end_ms: trim_ms,
            fade_in,
            fade_out,
            peaks: Vec::new(),
            waveform,
        });
    }
    if project.tracks.iter().all(|track| {
        track.voice_parts.iter().all(|part| part.notes.is_empty()) && track.audio_parts.is_empty()
    }) {
        return Err("project contains no readable voice notes".into());
    }
    project.validate();
    Ok(project)
}

fn yaml_field<'a>(value: &'a serde_yaml::Value, key: &str) -> Option<&'a serde_yaml::Value> {
    value
        .as_mapping()?
        .get(&serde_yaml::Value::String(key.to_owned()))
}

fn yaml_lyric(value: Option<&serde_yaml::Value>) -> String {
    match value {
        Some(serde_yaml::Value::String(value)) => value.clone(),
        // YAML 1.1 treats the common romaji lyric "no" as boolean false.
        // Keep it as lyric text instead of silently replacing it with "la".
        Some(serde_yaml::Value::Bool(false)) => "no".into(),
        Some(serde_yaml::Value::Bool(true)) => "yes".into(),
        Some(serde_yaml::Value::Number(value)) => value.to_string(),
        _ => "la".into(),
    }
}

fn yaml_field_any<'a>(
    value: &'a serde_yaml::Value,
    keys: &[&str],
) -> Option<&'a serde_yaml::Value> {
    keys.iter().find_map(|key| yaml_field(value, key))
}

fn parse_expression_graph(value: &serde_yaml::Value) -> Option<model::ExpressionGraph> {
    let scalar_text = |value: &serde_yaml::Value| {
        value
            .as_str()
            .map(str::to_owned)
            .or_else(|| value.as_f64().map(|number| number.to_string()))
            .or_else(|| value.as_bool().map(|boolean| boolean.to_string()))
            .unwrap_or_default()
    };
    let nodes = yaml_field(value, "nodes")
        .and_then(serde_yaml::Value::as_sequence)
        .into_iter()
        .flatten()
        .filter_map(|node| {
            let id = i32::try_from(yaml_field(node, "id")?.as_i64()?).ok()?;
            let node_type = yaml_field_any(node, &["type", "node_type"])?.as_str()?;
            let mut parameters = BTreeMap::new();
            if let Some(mapping) = node.as_mapping() {
                for (key, value) in mapping {
                    let Some(key) = key.as_str() else { continue };
                    if matches!(key, "id" | "type" | "node_type" | "x" | "y") {
                        continue;
                    }
                    parameters.insert(key.to_owned(), scalar_text(value));
                }
            }
            Some(model::ExpressionGraphNode {
                id,
                node_type: node_type.to_owned(),
                parameters,
                x: yaml_field(node, "x")
                    .and_then(serde_yaml::Value::as_f64)
                    .unwrap_or(0.) as f32,
                y: yaml_field(node, "y")
                    .and_then(serde_yaml::Value::as_f64)
                    .unwrap_or(0.) as f32,
            })
        })
        .collect();
    let links = yaml_field(value, "links")
        .and_then(serde_yaml::Value::as_sequence)
        .into_iter()
        .flatten()
        .filter_map(|link| {
            Some(model::ExpressionGraphLink {
                from: i32::try_from(yaml_field(link, "from")?.as_i64()?).ok()?,
                from_port: yaml_field_any(link, &["from_port", "fromPort"])
                    .and_then(serde_yaml::Value::as_str)
                    .map(str::to_owned),
                to: i32::try_from(yaml_field(link, "to")?.as_i64()?).ok()?,
                to_port: yaml_field_any(link, &["to_port", "toPort"])
                    .and_then(serde_yaml::Value::as_str)
                    .map(str::to_owned),
            })
        })
        .collect();
    Some(model::ExpressionGraph {
        id: yaml_field(value, "id")?.as_str()?.to_owned(),
        name: yaml_field(value, "name")
            .and_then(serde_yaml::Value::as_str)
            .map(str::to_owned),
        renderer: yaml_field(value, "renderer")
            .and_then(serde_yaml::Value::as_str)
            .map(str::to_owned),
        preferred_pitch_curve: yaml_field_any(
            value,
            &["preferred_pitch_curve", "preferredPitchCurve"],
        )
        .and_then(serde_yaml::Value::as_str)
        .map(str::to_owned),
        nodes,
        links,
    })
}

fn clamp_ustx_expression(abbr: &str, value: i32) -> i32 {
    let range = match abbr {
        "dyn" => Some(-240..=120),
        "pitd" => Some(-1200..=1200),
        "vel" | "vol" | "atk" => Some(0..=200),
        "dec" | "mod" | "modp" => Some(0..=100),
        "alt" => Some(0..=16),
        "shft" => Some(-36..=36),
        _ => None,
    };
    range.map_or(value, |range| value.clamp(*range.start(), *range.end()))
}

fn parse_expression_descriptor_map(
    value: Option<&serde_yaml::Value>,
) -> Vec<(String, model::ExpressionDescriptor)> {
    let Some(mapping) = value.and_then(serde_yaml::Value::as_mapping) else {
        return Vec::new();
    };
    mapping
        .iter()
        .filter_map(|(key, descriptor)| {
            let abbr = key.as_str()?.to_ascii_lowercase();
            parse_expression_descriptor(descriptor, &abbr).map(|descriptor| (abbr, descriptor))
        })
        .collect()
}

fn parse_expression_descriptor_list(
    value: Option<&serde_yaml::Value>,
) -> Vec<model::ExpressionDescriptor> {
    value
        .and_then(serde_yaml::Value::as_sequence)
        .into_iter()
        .flatten()
        .filter_map(|descriptor| {
            let abbr = yaml_field(descriptor, "abbr")?
                .as_str()?
                .to_ascii_lowercase();
            parse_expression_descriptor(descriptor, &abbr)
        })
        .collect()
}

fn parse_expression_descriptor(
    value: &serde_yaml::Value,
    abbr: &str,
) -> Option<model::ExpressionDescriptor> {
    let number = |keys: &[&str], default: f32| {
        yaml_field_any(value, keys)
            .and_then(serde_yaml::Value::as_f64)
            .filter(|number| number.is_finite())
            .map(|number| number as f32)
            .unwrap_or(default)
    };
    let type_code = yaml_field_any(value, &["type", "type_code", "typeCode"])
        .and_then(|value| {
            value
                .as_i64()
                .map(|code| code.clamp(0, 3) as u8)
                .or_else(|| {
                    value
                        .as_str()
                        .map(|name| match name.to_ascii_lowercase().as_str() {
                            "options" => 1,
                            "curve" => 2,
                            "maskedcurve" | "masked_curve" => 3,
                            _ => 0,
                        })
                })
        })
        .unwrap_or(0);
    let options = yaml_field(value, "options")
        .and_then(serde_yaml::Value::as_sequence)
        .into_iter()
        .flatten()
        .filter_map(serde_yaml::Value::as_str)
        .map(str::to_owned)
        .collect();
    Some(model::ExpressionDescriptor {
        name: yaml_field(value, "name")
            .and_then(serde_yaml::Value::as_str)
            .unwrap_or(abbr)
            .to_owned(),
        abbr: abbr.to_owned(),
        type_code,
        min: number(&["min"], 0.),
        max: number(&["max"], 0.),
        default_value: number(&["default_value", "defaultValue"], 0.),
        options,
        flag: yaml_field(value, "flag")
            .and_then(serde_yaml::Value::as_str)
            .filter(|flag| !flag.is_empty())
            .map(str::to_owned),
        skip_output_if_default: yaml_field_any(
            value,
            &["skipOutputIfDefault", "skip_output_if_default"],
        )
        .and_then(serde_yaml::Value::as_bool)
        .unwrap_or(false),
        is_flag: yaml_field_any(value, &["isFlag", "is_flag"])
            .and_then(serde_yaml::Value::as_bool)
            .unwrap_or(false),
    })
}
