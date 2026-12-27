use super::*;

pub(crate) fn export_midi(project: &Project) -> Result<Vec<u8>, String> {
    use midly::{
        Format, Header, MetaMessage, MidiMessage, Smf, Timing, TrackEventKind,
        num::{u4, u7, u15, u24},
    };

    if project
        .tracks
        .iter()
        .any(|track| !track.audio_parts.is_empty())
    {
        return Err("MIDI export cannot represent audio parts".into());
    }
    let mut tracks = Vec::new();
    let mut conductor = Vec::new();
    let mut tempo_events = vec![(0_u64, project.bpm)];
    tempo_events.extend(
        project
            .tempos
            .iter()
            .map(|(&tick, &bpm)| (tick.max(0) as u64, bpm)),
    );
    tempo_events.sort_by_key(|(tick, _)| *tick);
    for (tick, bpm) in tempo_events {
        let micros = (60_000_000. / bpm.clamp(1., 10_000.)).round() as u32;
        conductor.push((
            tick,
            TrackEventKind::Meta(MetaMessage::Tempo(u24::new(micros.min(0xFF_FFFF)))),
        ));
    }
    let mut meters = vec![(
        0_u64,
        project.time_signature_numerator,
        project.time_signature_denominator,
    )];
    let axis = project.axis();
    for (&bar, &(numerator, denominator)) in &project.meters {
        if !denominator.is_power_of_two() {
            return Err(format!(
                "MIDI cannot represent time signature denominator {denominator}"
            ));
        }
        let tick = axis
            .meters
            .iter()
            .find(|meter| meter.bar == bar)
            .map_or(0, |meter| meter.tick);
        meters.push((tick.max(0) as u64, numerator, denominator));
    }
    for (tick, numerator, denominator) in meters {
        if !denominator.is_power_of_two() {
            return Err(format!(
                "MIDI cannot represent time signature denominator {denominator}"
            ));
        }
        let power = denominator.trailing_zeros().min(7) as u8;
        conductor.push((
            tick,
            TrackEventKind::Meta(MetaMessage::TimeSignature(numerator.max(1), power, 24, 8)),
        ));
    }
    conductor.sort_by_key(|(tick, _)| *tick);
    tracks.push(encode_midi_events(conductor)?);

    let mut channel = 0_u8;
    for track in &project.tracks {
        if !track.voice_parts.iter().any(|part| !part.notes.is_empty()) {
            continue;
        }
        let mut events = vec![(
            0_u64,
            TrackEventKind::Meta(MetaMessage::TrackName(track.name.as_bytes())),
        )];
        for part in &track.voice_parts {
            let offset = part.position.max(0) as u64;
            for note in &part.notes {
                let start = offset.saturating_add(note.position.max(0) as u64);
                let end = start.saturating_add(note.duration.max(1) as u64);
                let key = note.tone.clamp(0, 127) as u8;
                events.push((
                    start,
                    TrackEventKind::Midi {
                        channel: u4::new(channel),
                        message: MidiMessage::NoteOn {
                            key: u7::new(key),
                            vel: u7::new(100),
                        },
                    },
                ));
                events.push((
                    end,
                    TrackEventKind::Midi {
                        channel: u4::new(channel),
                        message: MidiMessage::NoteOff {
                            key: u7::new(key),
                            vel: u7::new(0),
                        },
                    },
                ));
                if !note.lyric.is_empty() {
                    events.push((
                        start,
                        TrackEventKind::Meta(MetaMessage::Lyric(note.lyric.as_bytes())),
                    ));
                }
            }
        }
        tracks.push(encode_midi_events(events)?);
        channel = channel.saturating_add(1).min(15);
    }
    if tracks.len() == 1 {
        return Err("Project contains no notes to export as MIDI".into());
    }
    let smf = Smf {
        header: Header {
            format: Format::Parallel,
            timing: Timing::Metrical(u15::new(TICKS_PER_QUARTER as u16)),
        },
        tracks,
    };
    let mut bytes = Vec::new();
    smf.write_std(&mut bytes)
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}

pub(crate) fn export_vsq(project: &Project) -> Result<Vec<u8>, String> {
    use midly::{MetaMessage, Smf, TrackEvent, TrackEventKind, num::u28};

    if project.metronome
        || !project.expression_graphs.is_empty()
        || !project.default_expression_graphs.is_empty()
        || project.expression_descriptors != Project::default().expression_descriptors
    {
        return Err(
            "VSQ cannot represent the metronome, custom expressions, or expression graphs".into(),
        );
    }
    if project.tempos.keys().any(|tick| *tick < 0) || project.meters.keys().any(|bar| *bar <= 0) {
        return Err("VSQ cannot represent tempo changes before the start or time-signature changes at/before bar 0".into());
    }
    if !project.bpm.is_finite()
        || !(1.0..=10_000.0).contains(&project.bpm)
        || project
            .tempos
            .values()
            .any(|bpm| !bpm.is_finite() || !(1.0..=10_000.0).contains(bpm))
    {
        return Err("VSQ tempo values must be finite and between 1 and 10,000 BPM".into());
    }
    if project.time_signature_numerator == 0
        || !project.time_signature_denominator.is_power_of_two()
        || project.time_signature_denominator > 32
        || project.meters.values().any(|(numerator, denominator)| {
            *numerator == 0 || !denominator.is_power_of_two() || *denominator > 32
        })
    {
        return Err("VSQ requires positive time-signature numerators and power-of-two denominators up to 32".into());
    }
    let mut metadata = Vec::new();
    for track in &project.tracks {
        let mut normalized_track = track.clone();
        normalized_track.voice_parts.clear();
        normalized_track.audio_parts.clear();
        if normalized_track != Track::new(track.name.clone(), Vec::new())
            || !track.audio_parts.is_empty()
        {
            return Err(format!(
                "VSQ cannot represent engine, singer, mix, or audio settings on track '{}'",
                track.name
            ));
        }
        let mut notes = Vec::new();
        for part in &track.voice_parts {
            if part.position < 0 {
                return Err(format!(
                    "VSQ cannot represent negative part position in '{}'",
                    part.name
                ));
            }
            if part.duration != 0 || !part.curves.is_empty() || !part.masked_curves.is_empty() {
                return Err(format!(
                    "VSQ cannot represent fixed duration or curves in part '{}'",
                    part.name
                ));
            }
            for note in &part.notes {
                if note.position < 0 || note.duration <= 0 || !(0..=127).contains(&note.tone) {
                    return Err("VSQ requires non-negative note positions, positive durations, and MIDI keys 0–127".into());
                }
                if note
                    .lyric
                    .chars()
                    .any(|character| matches!(character, ',' | '"' | '\n' | '\r'))
                    || note.tuning != 0
                    || note.engine_settings.synthv_pitch_seed.is_some()
                    || note.engine_settings.synthv_expression_x != 0.
                    || note.engine_settings.synthv_expression_y != 0.
                    || (note.engine_settings.synthv_vibrato_modulation - 1.).abs() > f32::EPSILON
                    || note.pitch_curve != Note::default_pitch()
                    || !note.snap_first
                    || note.vibrato != model::Vibrato::default()
                    || !note.expressions.is_empty()
                    || !note.phoneme_expressions.is_empty()
                    || note.phoneme.is_some()
                    || !note.phoneme_overrides.is_empty()
                    || note.phonemizer.is_some()
                {
                    return Err(format!(
                        "VSQ cannot represent lyric delimiters or pitch/phoneme settings on note '{}'",
                        note.lyric
                    ));
                }
                let position = part
                    .position
                    .checked_add(note.position)
                    .ok_or_else(|| "VSQ note position exceeds the supported range".to_owned())?;
                notes.push((position, note));
            }
        }
        if notes.is_empty() {
            continue;
        }
        if track.name.contains(['\n', '\r']) {
            return Err("VSQ track names cannot contain line breaks".into());
        }
        notes.sort_by_key(|(position, _)| *position);
        let mut event_list = String::new();
        let mut note_sections = String::new();
        for (index, (position, note)) in notes.into_iter().enumerate() {
            let id = format!("ID{index:04}");
            let lyric_id = format!("LYR{index:04}");
            event_list.push_str(&format!("{position}={id}\n"));
            note_sections.push_str(&format!(
                "\n[{id}]\nType=Anote\nLength={}\nNote#={}\nLyricHandle={lyric_id}\n",
                note.duration, note.tone
            ));
            note_sections.push_str(&format!("\n[{lyric_id}]\nL0=\"{}\",\n", note.lyric));
        }
        let text = format!(
            "[Common]\nVersion=DSB301\nName={}\n\n[EventList]\n{event_list}{note_sections}",
            track.name
        );
        let (encoded, _, had_errors) = encoding_rs::SHIFT_JIS.encode(&text);
        if had_errors {
            return Err(format!(
                "VSQ cannot encode track '{}' in Shift-JIS",
                track.name
            ));
        }
        metadata.push(encoded.into_owned());
    }
    if metadata.is_empty() {
        return Err("Project contains no notes to export as VSQ".into());
    }
    let payloads = metadata
        .iter()
        .map(|encoded| {
            encoded
                .chunks(1000)
                .enumerate()
                .map(|(chunk_index, bytes)| {
                    let mut payload = format!("DM:{chunk_index}:").into_bytes();
                    payload.extend_from_slice(bytes);
                    payload
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();

    let midi_bytes = export_midi(project)?;
    let parsed = Smf::parse(&midi_bytes).map_err(|error| error.to_string())?;
    let mut smf = Smf {
        header: parsed.header,
        tracks: parsed.tracks.iter().map(|track| track.to_vec()).collect(),
    };
    if smf.tracks.len() != metadata.len() + 1 {
        return Err("VSQ MIDI track layout did not match the project".into());
    }
    for (track_index, chunks) in payloads.iter().enumerate() {
        let events = chunks.iter().map(|payload| TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::Text(payload)),
        });
        smf.tracks[track_index + 1].splice(0..0, events);
    }
    let mut bytes = Vec::new();
    smf.write_std(&mut bytes)
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}

fn encode_midi_events<'a>(
    mut events: Vec<(u64, midly::TrackEventKind<'a>)>,
) -> Result<midly::Track<'a>, String> {
    use midly::{TrackEvent, num::u28};
    events.sort_by_key(|(tick, _)| *tick);
    let mut previous = 0_u64;
    let mut output = Vec::with_capacity(events.len() + 1);
    for (tick, kind) in events {
        let delta = tick.saturating_sub(previous);
        if delta > 0x0FFF_FFFF {
            return Err("MIDI event spacing exceeds the format limit".into());
        }
        previous = tick;
        output.push(TrackEvent {
            delta: u28::new(delta as u32),
            kind,
        });
    }
    output.push(TrackEvent {
        delta: u28::new(0),
        kind: midly::TrackEventKind::Meta(midly::MetaMessage::EndOfTrack),
    });
    Ok(output)
}

pub(crate) fn import_midi_bytes(bytes: &[u8]) -> Result<Project, String> {
    let smf = Smf::parse(bytes).map_err(|error| error.to_string())?;
    let ppq = match smf.header.timing {
        Timing::Metrical(ticks) => ticks.as_int() as u32,
        Timing::Timecode(_, _) => return Err("SMPTE timecode MIDI is not supported yet".into()),
    };
    if ppq == 0 {
        return Err("MIDI file has an invalid tick resolution".into());
    }

    let mut project = Project {
        tracks: Vec::new(),
        ..Project::default()
    };
    let project_tick = |t: u64| (t.saturating_mul(480) / ppq as u64).min(i32::MAX as u64) as i32;
    let mut signatures = std::collections::BTreeMap::new();
    for (track_index, events) in smf.tracks.iter().enumerate() {
        let mut tick = 0_u64;
        let mut name = format!("Track {}", track_index + 1);
        let mut open: HashMap<(u8, u8), VecDeque<u64>> = HashMap::new();
        let mut lyrics: HashMap<u64, String> = HashMap::new();
        let mut notes = Vec::new();
        for event in events {
            tick = tick.saturating_add(event.delta.as_int() as u64);
            match event.kind {
                TrackEventKind::Meta(MetaMessage::TrackName(track_name)) => {
                    name = String::from_utf8_lossy(track_name).trim().to_owned();
                    if name.is_empty() {
                        name = format!("Track {}", track_index + 1);
                    }
                }
                TrackEventKind::Meta(MetaMessage::Lyric(lyric)) => {
                    lyrics
                        .entry(tick)
                        .or_insert_with(|| String::from_utf8_lossy(lyric).trim().to_owned());
                }
                TrackEventKind::Meta(MetaMessage::Tempo(tempo)) => {
                    let tempo = tempo.as_int().max(1);
                    project.set_tempo(project_tick(tick), 60_000_000. / tempo as f64);
                }
                TrackEventKind::Meta(MetaMessage::TimeSignature(
                    numerator,
                    denominator_pow,
                    _,
                    _,
                )) => {
                    signatures.insert(
                        project_tick(tick),
                        (
                            numerator.max(1),
                            1_u8.checked_shl(denominator_pow.into())
                                .unwrap_or(4)
                                .min(32),
                        ),
                    );
                }
                TrackEventKind::Midi { channel, message } => match message {
                    MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
                        open.entry((channel.as_int(), key.as_int()))
                            .or_default()
                            .push_back(tick);
                    }
                    MidiMessage::NoteOff { key, .. } | MidiMessage::NoteOn { key, vel: _ } => {
                        if let Some(starts) = open.get_mut(&(channel.as_int(), key.as_int())) {
                            if let Some(start) = starts.pop_front() {
                                let position = (start.saturating_mul(TICKS_PER_QUARTER as u64)
                                    / ppq as u64)
                                    .min(i32::MAX as u64)
                                    as i32;
                                let end = (tick.saturating_mul(TICKS_PER_QUARTER as u64)
                                    / ppq as u64)
                                    .min(i32::MAX as u64)
                                    as i32;
                                let lyric =
                                    lyrics.get(&start).cloned().unwrap_or_else(default_lyric);
                                let lyric = if lyric == "-" { "+~".to_owned() } else { lyric };
                                notes.push(Note::new(
                                    position,
                                    (end - position).max(1),
                                    key.as_int() as i32,
                                    lyric,
                                ));
                            }
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        if !notes.is_empty() {
            notes.sort_by_key(|note| note.position);
            project.tracks.push(Track::new(
                name,
                vec![VoicePart {
                    name: "Imported Part".into(),
                    position: 0,
                    notes,
                    ..Default::default()
                }],
            ));
        }
    }
    if project.tracks.is_empty() {
        return Err("MIDI file contains no note events".into());
    }
    for (tick, (num, den)) in signatures {
        let m = project.axis().meter(tick);
        let (bar, beat, rest) = m.at(tick);
        project.set_meter(bar + i32::from(beat != 0 || rest != 0), num, den);
    }
    project.name = "MIDI Import".into();
    project.validate();
    Ok(project)
}

pub(super) fn import_meter_bars(signatures: &BTreeMap<i32, (u8, u8)>) -> BTreeMap<i32, (u8, u8)> {
    let mut timing = Project::default();
    let mut bars = BTreeMap::new();
    for (&tick, &(numerator, denominator)) in signatures {
        let (bar, beat, remainder) = timing.axis().meter(tick).at(tick);
        let bar = bar.saturating_add(i32::from(beat > 0 || remainder > 0));
        timing.set_meter(bar, numerator, denominator);
        bars.insert(bar, (numerator, denominator));
    }
    bars
}

pub(super) fn import_meters_with_prefix(
    project: &mut Project,
    signatures: &BTreeMap<i32, (u8, u8)>,
    measure_prefix: i32,
) -> i32 {
    let mut timing = Project::default();
    for (&bar, &(numerator, denominator)) in signatures {
        timing.set_meter(bar, numerator, denominator);
    }
    let axis = timing.axis();
    let prefix_ticks = axis
        .meters
        .iter()
        .rev()
        .find(|meter| meter.bar <= measure_prefix)
        .unwrap()
        .bar_tick(measure_prefix);
    for (&bar, &(numerator, denominator)) in signatures {
        project.set_meter(
            bar.saturating_sub(measure_prefix).max(0),
            numerator,
            denominator,
        );
    }
    prefix_ticks
}

pub(super) fn parse_vsq_midi(bytes: &[u8]) -> Result<Project, String> {
    let smf = Smf::parse(bytes).map_err(|error| error.to_string())?;
    let ppq = match smf.header.timing {
        Timing::Metrical(ticks) => ticks.as_int() as u64,
        Timing::Timecode(_, _) => return Err("SMPTE timecode VSQ MIDI is not supported".into()),
    };
    if ppq == 0 {
        return Err("VSQ MIDI has an invalid tick resolution".into());
    }
    let to_tick = |tick: u64| {
        tick.saturating_mul(480)
            .checked_div(ppq)
            .unwrap_or(0)
            .min(i32::MAX as u64) as i32
    };
    let mut project = Project {
        tracks: Vec::new(),
        ..Project::default()
    };
    let mut text_tracks = Vec::new();
    let mut signatures = BTreeMap::new();
    let mut raw_tempos = BTreeMap::new();
    for (track_index, events) in smf.tracks.iter().enumerate() {
        let mut absolute = 0_u64;
        let mut text = Vec::new();
        for event in events {
            absolute = absolute.saturating_add(event.delta.as_int() as u64);
            match event.kind {
                TrackEventKind::Meta(MetaMessage::Text(data)) => {
                    if data.starts_with(b"DM:") {
                        if let Some(chunk) = data.splitn(3, |byte| *byte == b':').nth(2) {
                            text.extend_from_slice(chunk);
                        }
                    }
                }
                TrackEventKind::Meta(MetaMessage::Tempo(value)) => {
                    let micros = value.as_int().max(1);
                    raw_tempos.insert(to_tick(absolute), 60_000_000. / micros as f64);
                }
                TrackEventKind::Meta(MetaMessage::TimeSignature(num, den_pow, _, _)) => {
                    let den = 1_u8.checked_shl(den_pow.into()).unwrap_or(4).min(32);
                    signatures.insert(to_tick(absolute), (num.max(1), den));
                }
                _ => {}
            }
        }
        if !text.is_empty() {
            text_tracks.push((
                track_index,
                encoding_rs::SHIFT_JIS.decode(&text).0.into_owned(),
            ));
        }
    }
    let mut master = HashMap::<String, String>::new();
    for (_, text) in &text_tracks {
        let sections = vsq_sections(text);
        if let Some(values) = sections.get("Master") {
            master = values.clone();
            break;
        }
    }
    let measure_prefix = master
        .get("PreMeasure")
        .and_then(|v| v.parse::<i32>().ok())
        .unwrap_or(0)
        .max(0);
    let signature_bars = import_meter_bars(&signatures);
    let prefix_ticks = import_meters_with_prefix(&mut project, &signature_bars, measure_prefix);
    let mut tempo_before_prefix = None;
    for (tick, bpm) in raw_tempos {
        if tick <= prefix_ticks {
            tempo_before_prefix = Some(bpm);
        } else {
            project.set_tempo(tick.saturating_sub(prefix_ticks), bpm);
        }
    }
    if let Some(bpm) = tempo_before_prefix {
        project.set_tempo(0, bpm);
    }
    for (_, text) in text_tracks {
        let sections = vsq_sections(&text);
        let Some(common) = sections.get("Common") else {
            continue;
        };
        let mut note_by_id = HashMap::<String, Note>::new();
        for (name, values) in &sections {
            if values.get("Type").map(String::as_str) != Some("Anote") {
                continue;
            }
            let Some(position) = values.get("__pos").and_then(|v| v.parse::<i32>().ok()) else {
                continue;
            };
            let Some(duration) = values.get("Length").and_then(|v| v.parse::<i32>().ok()) else {
                continue;
            };
            let Some(tone) = values.get("Note#").and_then(|v| v.parse::<i32>().ok()) else {
                continue;
            };
            let lyric = values
                .get("LyricHandle")
                .and_then(|handle| sections.get(handle))
                .and_then(|lyric| lyric.get("L0"))
                .and_then(|value| value.split(',').next())
                .map(|value| value.trim_matches('"').to_owned())
                .unwrap_or_else(|| "la".into());
            note_by_id.insert(
                name.clone(),
                Note::new(
                    position.saturating_sub(prefix_ticks).max(0),
                    duration.max(1),
                    tone.clamp(0, 131),
                    lyric,
                ),
            );
        }
        let Some(events) = sections.get("EventList") else {
            continue;
        };
        let mut notes = Vec::new();
        for (position, id) in events {
            let Ok(position) = position.parse::<i32>() else {
                continue;
            };
            if let Some(note) = note_by_id.get(id) {
                let mut note = note.clone();
                note.position = position.saturating_sub(prefix_ticks).max(0);
                notes.push(note);
            }
        }
        notes.sort_by_key(|note| note.position);
        if !notes.is_empty() {
            project.tracks.push(Track::new(
                common
                    .get("Name")
                    .cloned()
                    .unwrap_or_else(|| format!("Track {}", project.tracks.len() + 1)),
                vec![VoicePart {
                    name: "Imported Part".into(),
                    notes,
                    ..Default::default()
                }],
            ));
        }
    }
    if project.tracks.is_empty() {
        return Err("VSQ MIDI file contains no vocal notes".into());
    }
    project.name = "VSQ Import".into();
    project.validate();
    Ok(project)
}

fn vsq_sections(text: &str) -> HashMap<String, HashMap<String, String>> {
    let mut sections = HashMap::<String, HashMap<String, String>>::new();
    let mut section = String::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            section = name.to_owned();
        } else if let Some((key, value)) = line.split_once('=') {
            sections
                .entry(section.clone())
                .or_default()
                .insert(key.trim().to_owned(), value.trim().to_owned());
        }
    }
    if let Some(events) = sections.get("EventList").cloned() {
        for (tick, id) in events {
            if tick.parse::<i32>().is_ok() {
                sections
                    .entry(id.clone())
                    .or_default()
                    .insert("__pos".into(), tick);
            }
        }
    }
    sections
}
