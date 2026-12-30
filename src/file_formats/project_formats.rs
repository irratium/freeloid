use super::midi::{import_meter_bars, import_meters_with_prefix};
use super::xml::parse_xml_tree;
use super::*;

pub(crate) fn export_vsqx(project: &Project) -> Result<Vec<u8>, String> {
    if project.metronome
        || !project.expression_graphs.is_empty()
        || !project.default_expression_graphs.is_empty()
        || project.expression_descriptors != Project::default().expression_descriptors
    {
        return Err(
            "VSQX cannot represent the metronome, custom expressions, or expression graphs".into(),
        );
    }
    if project.tempos.keys().any(|tick| *tick < 0) || project.meters.keys().any(|bar| *bar < 0) {
        return Err(
            "VSQX cannot represent tempo or time-signature changes before the project start".into(),
        );
    }
    if project.time_signature_numerator == 0
        || project
            .meters
            .values()
            .any(|(numerator, _)| *numerator == 0)
    {
        return Err("VSQX time-signature numerators must be positive".into());
    }
    let mut output =
        String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<vsq3><masterTrack>");
    let mut tempos = vec![(0_i32, project.bpm)];
    tempos.extend(
        project
            .tempos
            .iter()
            .filter_map(|(&tick, &bpm)| (tick > 0).then_some((tick, bpm))),
    );
    tempos.sort_by_key(|(tick, _)| *tick);
    for (tick, bpm) in tempos {
        if !bpm.is_finite() || !(1.0..=999.0).contains(&bpm) {
            return Err(format!(
                "VSQX tempo {bpm} BPM is outside the supported range"
            ));
        }
        let centi_bpm = (bpm * 100.0).round() as u32;
        output.push_str(&format!(
            "<tempo><posTick>{tick}</posTick><bpm>{centi_bpm}</bpm></tempo>"
        ));
    }
    if !project.time_signature_denominator.is_power_of_two() {
        return Err(format!(
            "VSQX cannot represent time signature denominator {}",
            project.time_signature_denominator
        ));
    }
    output.push_str(&format!(
        "<timeSig><m>0</m><nu>{}</nu><de>{}</de></timeSig>",
        project.time_signature_numerator, project.time_signature_denominator
    ));
    for (&bar, &(numerator, denominator)) in &project.meters {
        if numerator == 0 {
            return Err("VSQX time-signature numerators must be positive".into());
        }
        if !denominator.is_power_of_two() {
            return Err(format!(
                "VSQX cannot represent time signature denominator {denominator}"
            ));
        }
        output.push_str(&format!(
            "<timeSig><m>{bar}</m><nu>{numerator}</nu><de>{denominator}</de></timeSig>"
        ));
    }
    output.push_str("</masterTrack>");
    let mut exported_tracks = 0;
    for track in &project.tracks {
        let mut normalized_track = track.clone();
        normalized_track.voice_parts.clear();
        normalized_track.audio_parts.clear();
        if normalized_track != Track::new(track.name.clone(), Vec::new()) {
            return Err(format!(
                "VSQX cannot represent engine, singer, or mix settings on track '{}'",
                track.name
            ));
        }
        if !track.audio_parts.is_empty() {
            return Err(format!(
                "VSQX cannot represent audio parts on track '{}'",
                track.name
            ));
        }
        if !track.voice_parts.iter().any(|part| !part.notes.is_empty()) {
            continue;
        }
        output.push_str("<vsTrack><name>");
        output.push_str(&xml_escape(&track.name));
        output.push_str("</name>");
        for part in &track.voice_parts {
            if part.duration != 0 || !part.curves.is_empty() || !part.masked_curves.is_empty() {
                return Err(format!(
                    "VSQX cannot represent duration or curves in part '{}'",
                    part.name
                ));
            }
            if part.notes.is_empty() {
                continue;
            }
            if part.position < 0 {
                return Err(format!(
                    "VSQX cannot represent negative part position in '{}'",
                    part.name
                ));
            }
            output.push_str("<musicalPart><posTick>");
            output.push_str(&part.position.to_string());
            output.push_str("</posTick><name>");
            output.push_str(&xml_escape(&part.name));
            output.push_str("</name>");
            for note in &part.notes {
                if note.position < 0 || note.duration <= 0 || !(0..=127).contains(&note.tone) {
                    return Err("VSQX requires non-negative note positions, positive durations, and MIDI keys 0–127".into());
                }
                if note.tuning != 0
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
                        "VSQX cannot represent pitch or phoneme settings on note '{}'",
                        note.lyric
                    ));
                }
                output.push_str("<note><posTick>");
                output.push_str(&note.position.to_string());
                output.push_str("</posTick><durTick>");
                output.push_str(&note.duration.to_string());
                output.push_str("</durTick><noteNum>");
                output.push_str(&note.tone.to_string());
                output.push_str("</noteNum><lyric>");
                output.push_str(&xml_escape(&note.lyric));
                output.push_str("</lyric></note>");
            }
            output.push_str("</musicalPart>");
        }
        output.push_str("</vsTrack>");
        exported_tracks += 1;
    }
    if exported_tracks == 0 {
        return Err("Project contains no notes to export as VSQX".into());
    }
    output.push_str("</vsq3>");
    Ok(output.into_bytes())
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub(crate) fn export_musicxml(project: &Project) -> Result<Vec<u8>, String> {
    if project.metronome
        || !project.expression_graphs.is_empty()
        || !project.default_expression_graphs.is_empty()
        || project.expression_descriptors != Project::default().expression_descriptors
    {
        return Err(
            "MusicXML cannot represent the metronome, custom expressions, or expression graphs"
                .into(),
        );
    }
    if project.tempos.keys().any(|tick| *tick < 0) || project.meters.keys().any(|bar| *bar < 0) {
        return Err(
            "MusicXML cannot represent tempo or time-signature changes before the project start"
                .into(),
        );
    }
    if project.time_signature_numerator == 0
        || !project.time_signature_denominator.is_power_of_two()
        || project
            .meters
            .values()
            .any(|(numerator, denominator)| *numerator == 0 || !denominator.is_power_of_two())
    {
        return Err(
            "MusicXML requires positive time-signature numerators and power-of-two denominators"
                .into(),
        );
    }
    let axis = project.axis();
    let mut musical_tracks = Vec::new();
    let mut final_tick = 0_i32;
    for track in &project.tracks {
        let mut normalized_track = track.clone();
        normalized_track.voice_parts.clear();
        normalized_track.audio_parts.clear();
        if normalized_track != Track::new(track.name.clone(), Vec::new()) {
            return Err(format!(
                "MusicXML cannot represent engine, singer, or mix settings on track '{}'",
                track.name
            ));
        }
        if !track.audio_parts.is_empty() {
            return Err(format!(
                "MusicXML cannot represent audio parts on track '{}'",
                track.name
            ));
        }
        let mut notes = Vec::new();
        for part in &track.voice_parts {
            if part.duration != 0 || !part.curves.is_empty() || !part.masked_curves.is_empty() {
                return Err(format!(
                    "MusicXML cannot represent fixed duration or curves in part '{}'",
                    part.name
                ));
            }
            for note in &part.notes {
                if note.position < 0 || note.duration <= 0 || !(0..=131).contains(&note.tone) {
                    return Err("MusicXML requires non-negative note positions, positive durations, and MIDI keys 0–131".into());
                }
                if note.tuning != 0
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
                        "MusicXML cannot represent pitch or phoneme settings on note '{}'",
                        note.lyric
                    ));
                }
                let start = part.position.checked_add(note.position).ok_or_else(|| {
                    "MusicXML note position exceeds the supported range".to_owned()
                })?;
                let end = start
                    .checked_add(note.duration)
                    .ok_or_else(|| "MusicXML note end exceeds the supported range".to_owned())?;
                final_tick = final_tick.max(end);
                notes.push((start, end, note));
            }
        }
        notes.sort_by_key(|(start, end, _)| (*start, *end));
        if notes.windows(2).any(|window| window[1].0 < window[0].1) {
            return Err(format!(
                "MusicXML export currently requires non-overlapping notes on track '{}'",
                track.name
            ));
        }
        if !notes.is_empty() {
            musical_tracks.push((track.name.as_str(), notes));
        }
    }
    if musical_tracks.is_empty() {
        return Err("Project contains no notes to export as MusicXML".into());
    }
    if project
        .tempos
        .values()
        .any(|bpm| !bpm.is_finite() || *bpm <= 0.)
    {
        return Err("MusicXML tempo values must be finite and positive".into());
    }
    let last_bar = axis.meter(final_tick).at(final_tick).0.max(0);
    let mut output = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<score-partwise version=\"3.1\"><work><work-title>",
    );
    output.push_str(&xml_escape(&project.name));
    output.push_str("</work-title></work><part-list>");
    for (index, (name, _)) in musical_tracks.iter().enumerate() {
        output.push_str(&format!(
            "<score-part id=\"P{}\"><part-name>{}</part-name></score-part>",
            index + 1,
            xml_escape(name)
        ));
    }
    output.push_str("</part-list>");
    let tempos = std::iter::once((0, project.bpm))
        .chain(
            project
                .tempos
                .iter()
                .filter_map(|(&tick, &bpm)| (tick > 0).then_some((tick, bpm))),
        )
        .collect::<Vec<_>>();
    for (track_index, (track_name, notes)) in musical_tracks.iter().enumerate() {
        output.push_str(&format!("<part id=\"P{}\">", track_index + 1));
        let mut note_index = 0;
        for bar in 0..=last_bar {
            let meter = axis
                .meters
                .iter()
                .rev()
                .find(|meter| meter.bar <= bar)
                .copied()
                .unwrap_or(axis.meters[0]);
            let start_tick = meter.bar_tick(bar);
            let end_tick = start_tick.saturating_add(meter.length());
            let number = bar + 1;
            output.push_str(&format!("<measure number=\"{number}\">"));
            if bar == 0 || axis.meters.iter().any(|change| change.bar == bar) {
                output.push_str(&format!(
                    "<attributes><divisions>480</divisions><time><beats>{}</beats><beat-type>{}</beat-type></time></attributes>",
                    meter.numerator, meter.denominator
                ));
            }
            if track_index == 0 {
                for &(tick, bpm) in tempos
                    .iter()
                    .filter(|(tick, _)| *tick >= start_tick && *tick < end_tick)
                {
                    output.push_str(&format!(
                        "<direction><direction-type><metronome><beat-unit>quarter</beat-unit><per-minute>{bpm:.6}</per-minute></metronome></direction-type><offset>{}</offset><sound tempo=\"{bpm:.6}\"/></direction>",
                        tick - start_tick,
                    ));
                }
            }
            let mut cursor = 0_i32;
            while note_index < notes.len() && notes[note_index].0 < end_tick {
                let (start, end, note) = notes[note_index];
                if start < start_tick || end > end_tick {
                    return Err(format!(
                        "MusicXML cannot represent note '{}' crossing a measure boundary",
                        note.lyric
                    ));
                }
                let relative_start = start - start_tick;
                if relative_start < cursor {
                    return Err(format!("MusicXML notes overlap in track '{track_name}'"));
                }
                if relative_start > cursor {
                    output.push_str(&format!(
                        "<forward><duration>{}</duration></forward>",
                        relative_start - cursor
                    ));
                }
                let midi_key = note.tone;
                let pitch_class = midi_key.rem_euclid(12);
                let step = ["C", "C", "D", "D", "E", "F", "F", "G", "G", "A", "A", "B"]
                    [pitch_class as usize];
                let alter = if [1, 3, 6, 8, 10].contains(&pitch_class) {
                    "<alter>1</alter>"
                } else {
                    ""
                };
                let octave = midi_key.div_euclid(12) - 1;
                output.push_str(&format!(
                    "<note><pitch><step>{step}</step>{alter}<octave>{octave}</octave></pitch><duration>{}</duration><lyric><text>{}</text></lyric></note>",
                    note.duration,
                    xml_escape(&note.lyric)
                ));
                cursor = end - start_tick;
                note_index += 1;
            }
            output.push_str("</measure>");
        }
        output.push_str("</part>");
    }
    output.push_str("</score-partwise>");
    Ok(output.into_bytes())
}

pub(crate) fn export_ufdata(project: &Project) -> Result<Vec<u8>, String> {
    if project.metronome
        || !project.expression_graphs.is_empty()
        || !project.default_expression_graphs.is_empty()
        || project.expression_descriptors != Project::default().expression_descriptors
    {
        return Err("UFData cannot represent custom project expressions, the metronome, or expression graphs".into());
    }
    let mut tracks = Vec::with_capacity(project.tracks.len());
    for track in &project.tracks {
        if !track.audio_parts.is_empty() {
            return Err("UFData cannot represent audio parts".into());
        }
        if track.mute
            || track.solo
            || (track.volume - 1.).abs() > f32::EPSILON
            || track.pan.abs() > f32::EPSILON
        {
            return Err(format!(
                "UFData cannot represent mix settings on track '{}'",
                track.name
            ));
        }
        let mut normalized_track = track.clone();
        normalized_track.voice_parts.clear();
        normalized_track.audio_parts.clear();
        if normalized_track != Track::new(track.name.clone(), Vec::new()) {
            return Err(format!(
                "UFData cannot represent engine, singer, or other track settings on track '{}'",
                track.name
            ));
        }
        let mut notes = Vec::new();
        for part in &track.voice_parts {
            if part.duration != 0 {
                return Err(format!(
                    "UFData cannot represent a fixed duration on part '{}'",
                    part.name
                ));
            }
            if !part.curves.is_empty() || !part.masked_curves.is_empty() {
                return Err(format!(
                    "UFData cannot represent curves in part '{}'",
                    part.name
                ));
            }
            for note in &part.notes {
                if note.position < 0 || note.duration <= 0 || !(0..=131).contains(&note.tone) {
                    return Err("UFData requires non-negative note positions, positive durations, and MIDI keys 0–131".into());
                }
                if note.tuning != 0
                    || note.pitch_curve != Note::default_pitch()
                    || note.snap_first != true
                    || note.vibrato != model::Vibrato::default()
                    || !note.expressions.is_empty()
                    || !note.phoneme_expressions.is_empty()
                    || note.phoneme.is_some()
                    || !note.phoneme_overrides.is_empty()
                    || note.phonemizer.is_some()
                {
                    return Err(format!(
                        "UFData cannot represent pitch or phoneme settings on note '{}'",
                        note.lyric
                    ));
                }
                let tick_on = part
                    .position
                    .checked_add(note.position)
                    .ok_or_else(|| "UFData note position exceeds the supported range".to_owned())?;
                let tick_off = tick_on
                    .checked_add(note.duration)
                    .ok_or_else(|| "UFData note end exceeds the supported range".to_owned())?;
                notes.push(serde_json::json!({
                    "tickOn": tick_on,
                    "tickOff": tick_off,
                    "key": note.tone,
                    "lyric": note.lyric,
                }));
            }
        }
        if notes.is_empty() {
            return Err(format!(
                "UFData requires at least one note on track '{}'",
                track.name
            ));
        }
        tracks.push(serde_json::json!({ "name": track.name, "notes": notes }));
    }
    if tracks.is_empty() {
        return Err("UFData requires at least one non-empty track".into());
    }
    let mut tempos = vec![serde_json::json!({ "tickPosition": 0, "bpm": project.bpm })];
    tempos.extend(project.tempos.iter().filter_map(|(&tick, &bpm)| {
        (tick > 0).then(|| serde_json::json!({ "tickPosition": tick, "bpm": bpm }))
    }));
    let mut time_signatures = vec![serde_json::json!({
        "measurePosition": 0,
        "numerator": project.time_signature_numerator,
        "denominator": project.time_signature_denominator,
    })];
    time_signatures.extend(project.meters.iter().map(|(&measure, &(numerator, denominator))| {
        serde_json::json!({ "measurePosition": measure, "numerator": numerator, "denominator": denominator })
    }));
    let document = serde_json::json!({
        "formatVersion": "1.0",
        "project": {
            "name": project.name,
            "tempos": tempos,
            "timeSignatures": time_signatures,
            "tracks": tracks,
        }
    });
    serde_json::to_vec_pretty(&document).map_err(|error| error.to_string())
}

pub(crate) fn export_s5p(project: &Project) -> Result<Vec<u8>, String> {
    // SynthV blicks: 705,600,000 per quarter note.
    const S5P_TICKS_PER_QUARTER: i64 = 705_600_000;
    const MODEL_TICKS_PER_QUARTER: i64 = TICKS_PER_QUARTER as i64;
    if project.metronome
        || !project.expression_graphs.is_empty()
        || !project.default_expression_graphs.is_empty()
        || project.expression_descriptors != Project::default().expression_descriptors
    {
        return Err(
            "S5P cannot represent the metronome, custom expressions, or expression graphs".into(),
        );
    }
    if project.tempos.keys().any(|tick| *tick < 0) || project.meters.keys().any(|bar| *bar < 0) {
        return Err(
            "S5P cannot represent tempo or time-signature changes before the project start".into(),
        );
    }
    if !project.bpm.is_finite()
        || project.bpm <= 0.
        || project
            .tempos
            .values()
            .any(|bpm| !bpm.is_finite() || *bpm <= 0.)
    {
        return Err("S5P tempo values must be finite and positive".into());
    }
    if project.time_signature_numerator == 0
        || !project.time_signature_denominator.is_power_of_two()
        || project
            .meters
            .values()
            .any(|(numerator, denominator)| *numerator == 0 || !denominator.is_power_of_two())
    {
        return Err(
            "S5P requires positive time-signature numerators and power-of-two denominators".into(),
        );
    }
    let mut tracks = Vec::with_capacity(project.tracks.len());
    for track in &project.tracks {
        let mut normalized_track = track.clone();
        normalized_track.voice_parts.clear();
        normalized_track.audio_parts.clear();
        if normalized_track != Track::new(track.name.clone(), Vec::new()) {
            return Err(format!(
                "S5P cannot represent engine, singer, or mix settings on track '{}'",
                track.name
            ));
        }
        if !track.audio_parts.is_empty() {
            return Err(format!(
                "S5P cannot represent audio parts on track '{}'",
                track.name
            ));
        }
        let mut notes = Vec::new();
        for part in &track.voice_parts {
            if part.duration != 0 || !part.curves.is_empty() || !part.masked_curves.is_empty() {
                return Err(format!(
                    "S5P cannot represent fixed duration or curves in part '{}'",
                    part.name
                ));
            }
            for note in &part.notes {
                if note.position < 0 || note.duration <= 0 || !(0..=131).contains(&note.tone) {
                    return Err("S5P requires non-negative note positions, positive durations, and MIDI keys 0–131".into());
                }
                if note.tuning != 0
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
                        "S5P cannot represent pitch or phoneme settings on note '{}'",
                        note.lyric
                    ));
                }
                let tick = part
                    .position
                    .checked_add(note.position)
                    .ok_or_else(|| "S5P note position exceeds the supported range".to_owned())?;
                if tick < 0 {
                    return Err("S5P cannot represent notes before the project start".into());
                }
                let onset = (i64::from(tick) * S5P_TICKS_PER_QUARTER + MODEL_TICKS_PER_QUARTER / 2)
                    / MODEL_TICKS_PER_QUARTER;
                let duration = (i64::from(note.duration) * S5P_TICKS_PER_QUARTER
                    + MODEL_TICKS_PER_QUARTER / 2)
                    / MODEL_TICKS_PER_QUARTER;
                notes.push(serde_json::json!({
                    "onset": onset,
                    "duration": duration,
                    "pitch": note.tone,
                    "lyric": note.lyric,
                }));
            }
        }
        if notes.is_empty() {
            return Err(format!(
                "S5P requires at least one note on track '{}'",
                track.name
            ));
        }
        tracks.push(serde_json::json!({ "name": track.name, "notes": notes }));
    }
    if tracks.is_empty() {
        return Err("S5P requires at least one non-empty track".into());
    }
    let mut tempos = vec![serde_json::json!({ "position": 0, "beatPerMinute": project.bpm })];
    tempos.extend(project.tempos.iter().filter_map(|(&tick, &bpm)| {
        (tick > 0).then(|| {
            serde_json::json!({
                "position": (i64::from(tick) * S5P_TICKS_PER_QUARTER + MODEL_TICKS_PER_QUARTER / 2)
                    / MODEL_TICKS_PER_QUARTER,
                "beatPerMinute": bpm,
            })
        })
    }));
    let mut meters = vec![serde_json::json!({
        "measure": 0,
        "beatPerMeasure": project.time_signature_numerator,
        "beatGranularity": project.time_signature_denominator,
    })];
    meters.extend(
        project
            .meters
            .iter()
            .filter_map(|(&measure, &(numerator, denominator))| {
                (measure > 0).then(|| {
                    serde_json::json!({
                        "measure": measure,
                        "beatPerMeasure": numerator,
                        "beatGranularity": denominator,
                    })
                })
            }),
    );
    let document = serde_json::json!({ "tempo": tempos, "meter": meters, "tracks": tracks });
    serde_json::to_vec_pretty(&document).map_err(|error| error.to_string())
}

pub(crate) fn export_svp(project: &Project) -> Result<Vec<u8>, String> {
    const SVP_TICKS_PER_QUARTER: i64 = 705_600_000;
    const MODEL_TICKS_PER_QUARTER: i64 = TICKS_PER_QUARTER as i64;
    if project.metronome
        || !project.expression_graphs.is_empty()
        || !project.default_expression_graphs.is_empty()
        || project.expression_descriptors != Project::default().expression_descriptors
    {
        return Err(
            "SVP cannot represent the metronome, custom expressions, or expression graphs".into(),
        );
    }
    if project.tempos.keys().any(|tick| *tick < 0) || project.meters.keys().any(|bar| *bar < 0) {
        return Err(
            "SVP cannot represent tempo or time-signature changes before the project start".into(),
        );
    }
    if !project.bpm.is_finite()
        || project.bpm <= 0.
        || project
            .tempos
            .values()
            .any(|bpm| !bpm.is_finite() || *bpm <= 0.)
    {
        return Err("SVP tempo values must be finite and positive".into());
    }
    if project.time_signature_numerator == 0
        || !project.time_signature_denominator.is_power_of_two()
        || project
            .meters
            .values()
            .any(|(numerator, denominator)| *numerator == 0 || !denominator.is_power_of_two())
    {
        return Err(
            "SVP requires positive time-signature numerators and power-of-two denominators".into(),
        );
    }
    let mut tracks = Vec::with_capacity(project.tracks.len());
    for track in &project.tracks {
        let mut normalized_track = track.clone();
        normalized_track.voice_parts.clear();
        normalized_track.audio_parts.clear();
        if normalized_track != Track::new(track.name.clone(), Vec::new()) {
            return Err(format!(
                "SVP cannot represent engine, singer, or mix settings on track '{}'",
                track.name
            ));
        }
        if !track.audio_parts.is_empty() {
            return Err(format!(
                "SVP cannot represent audio parts on track '{}'",
                track.name
            ));
        }
        let mut notes = Vec::new();
        for part in &track.voice_parts {
            if part.duration != 0 || !part.curves.is_empty() || !part.masked_curves.is_empty() {
                return Err(format!(
                    "SVP cannot represent fixed duration or curves in part '{}'",
                    part.name
                ));
            }
            for note in &part.notes {
                if note.position < 0 || note.duration <= 0 || !(0..=131).contains(&note.tone) {
                    return Err("SVP requires non-negative note positions, positive durations, and MIDI keys 0–131".into());
                }
                if note.tuning != 0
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
                        "SVP cannot represent pitch or phoneme settings on note '{}'",
                        note.lyric
                    ));
                }
                let tick = part
                    .position
                    .checked_add(note.position)
                    .ok_or_else(|| "SVP note position exceeds the supported range".to_owned())?;
                if tick < 0 {
                    return Err("SVP cannot represent notes before the project start".into());
                }
                let onset = (i64::from(tick) * SVP_TICKS_PER_QUARTER + MODEL_TICKS_PER_QUARTER / 2)
                    / MODEL_TICKS_PER_QUARTER;
                let duration = (i64::from(note.duration) * SVP_TICKS_PER_QUARTER
                    + MODEL_TICKS_PER_QUARTER / 2)
                    / MODEL_TICKS_PER_QUARTER;
                let mut attributes = serde_json::Map::new();
                attributes.insert(
                    "evenSyllableDuration".into(),
                    serde_json::Value::Bool(false),
                );
                let mut system_attributes = attributes.clone();
                if let Some(language) = note
                    .engine_settings
                    .synthv_language_override
                    .as_deref()
                    .map(str::trim)
                    .filter(|language| !language.is_empty())
                {
                    attributes.insert(
                        "languageOverride".into(),
                        serde_json::Value::String(language.to_owned()),
                    );
                    system_attributes.insert(
                        "languageOverride".into(),
                        serde_json::Value::String(language.to_owned()),
                    );
                }
                if let Some(phoneset) = note
                    .engine_settings
                    .synthv_phoneset_override
                    .as_deref()
                    .map(str::trim)
                    .filter(|phoneset| !phoneset.is_empty())
                {
                    attributes.insert(
                        "phonesetOverride".into(),
                        serde_json::Value::String(phoneset.to_owned()),
                    );
                    system_attributes.insert(
                        "phonesetOverride".into(),
                        serde_json::Value::String(phoneset.to_owned()),
                    );
                }
                notes.push(serde_json::json!({
                    "musicalType": "singing",
                    "onset": onset,
                    "duration": duration,
                    "pitch": note.tone,
                    "phonemes": "",
                    "lyrics": note.lyric,
                    "accent": "",
                    "detune": 0,
                    "instantMode": false,
                    "attributes": attributes,
                    "systemAttributes": system_attributes,
                    "pitchTakes": {},
                    "timbreTakes": {},
                }));
            }
        }
        if notes.is_empty() {
            return Err(format!(
                "SVP requires at least one note on track '{}'",
                track.name
            ));
        }
        let group_id = Uuid::new_v4().to_string();
        let group = serde_json::json!({
            "name": "main",
            "uuid": group_id,
            "parameters": {},
            "vocalModes": {},
            "notes": notes,
        });
        tracks.push(serde_json::json!({
            "name": track.name,
            "dispColor": "#ffffff",
            "dispOrder": tracks.len(),
            "renderEnabled": true,
            "mixer": {
                "gainDecibel": 0.0,
                "pan": 0.0,
                "mute": false,
                "solo": false,
                "display": true,
            },
            "mainGroup": group,
            "mainRef": {
                "groupID": group_id,
                "blickAbsoluteBegin": 0,
                "blickAbsoluteEnd": -1,
                "blickOffset": 0,
                "pitchOffset": 0,
                "isInstrumental": false,
                "dictionary": "",
            },
            "groups": [],
        }));
    }
    if tracks.is_empty() {
        return Err("SVP requires at least one non-empty track".into());
    }
    let mut tempos = vec![serde_json::json!({ "position": 0, "bpm": project.bpm })];
    tempos.extend(project.tempos.iter().filter_map(|(&tick, &bpm)| {
        (tick > 0).then(|| {
            serde_json::json!({
                "position": (i64::from(tick) * SVP_TICKS_PER_QUARTER + MODEL_TICKS_PER_QUARTER / 2)
                    / MODEL_TICKS_PER_QUARTER,
                "bpm": bpm,
            })
        })
    }));
    let mut meters = vec![serde_json::json!({
        "index": 0,
        "numerator": project.time_signature_numerator,
        "denominator": project.time_signature_denominator,
    })];
    meters.extend(
        project
            .meters
            .iter()
            .filter_map(|(&index, &(numerator, denominator))| {
                (index > 0).then(|| {
                    serde_json::json!({
                        "index": index,
                        "numerator": numerator,
                        "denominator": denominator,
                    })
                })
            }),
    );
    let document = serde_json::json!({
        "version": 120,
        "time": { "tempo": tempos, "meter": meters },
        "tracks": tracks,
        "library": [],
        "renderConfig": {
            "destination": "",
            "filename": "",
            "numChannels": 2,
            "aspirationFormat": "",
            "bitDepth": 16,
            "sampleRate": 44100,
            "exportMixDown": true,
            "exportPitch": false,
        },
    });
    serde_json::to_vec_pretty(&document).map_err(|error| error.to_string())
}

pub(crate) fn export_tlp(project: &Project) -> Result<Vec<u8>, String> {
    if project.metronome
        || !project.expression_graphs.is_empty()
        || !project.default_expression_graphs.is_empty()
        || project.expression_descriptors != Project::default().expression_descriptors
    {
        return Err(
            "TLP cannot represent the metronome, custom expressions, or expression graphs".into(),
        );
    }
    if project.tempos.keys().any(|tick| *tick < 0) || project.meters.keys().any(|bar| *bar < 0) {
        return Err(
            "TLP cannot represent tempo or time-signature changes before the project start".into(),
        );
    }
    if !project.bpm.is_finite()
        || project.bpm <= 0.
        || project
            .tempos
            .values()
            .any(|bpm| !bpm.is_finite() || *bpm <= 0.)
    {
        return Err("TLP tempo values must be finite and positive".into());
    }
    if project.time_signature_numerator == 0
        || !project.time_signature_denominator.is_power_of_two()
        || project
            .meters
            .values()
            .any(|(numerator, denominator)| *numerator == 0 || !denominator.is_power_of_two())
    {
        return Err(
            "TLP requires positive time-signature numerators and power-of-two denominators".into(),
        );
    }
    let mut tracks = Vec::with_capacity(project.tracks.len());
    for track in &project.tracks {
        let mut normalized_track = track.clone();
        normalized_track.voice_parts.clear();
        normalized_track.audio_parts.clear();
        if normalized_track != Track::new(track.name.clone(), Vec::new()) {
            return Err(format!(
                "TLP cannot represent engine, singer, or mix settings on track '{}'",
                track.name
            ));
        }
        if !track.audio_parts.is_empty() {
            return Err(format!(
                "TLP cannot represent audio parts on track '{}'",
                track.name
            ));
        }
        let mut parts = Vec::new();
        for part in &track.voice_parts {
            if part.position < 0 {
                return Err(format!(
                    "TLP cannot represent negative part position in '{}'",
                    part.name
                ));
            }
            if part.duration != 0 || !part.curves.is_empty() || !part.masked_curves.is_empty() {
                return Err(format!(
                    "TLP cannot represent fixed duration or curves in part '{}'",
                    part.name
                ));
            }
            let mut notes = Vec::new();
            for note in &part.notes {
                if note.position < 0 || note.duration <= 0 || !(0..=131).contains(&note.tone) {
                    return Err("TLP requires non-negative note positions, positive durations, and MIDI keys 0–131".into());
                }
                if note.tuning != 0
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
                        "TLP cannot represent pitch or phoneme settings on note '{}'",
                        note.lyric
                    ));
                }
                notes.push(serde_json::json!({
                    "pos": note.position,
                    "dur": note.duration,
                    "pitch": note.tone,
                    "lyric": note.lyric,
                }));
            }
            if !notes.is_empty() {
                parts.push(serde_json::json!({
                    "type": "midi",
                    "pos": part.position,
                    "notes": notes,
                }));
            }
        }
        if parts.is_empty() {
            return Err(format!(
                "TLP requires at least one note on track '{}'",
                track.name
            ));
        }
        tracks.push(serde_json::json!({ "name": track.name, "parts": parts }));
    }
    if tracks.is_empty() {
        return Err("TLP requires at least one non-empty track".into());
    }
    let mut tempos = vec![serde_json::json!({ "pos": 0, "bpm": project.bpm })];
    tempos.extend(project.tempos.iter().filter_map(|(&pos, &bpm)| {
        (pos > 0).then(|| serde_json::json!({ "pos": pos, "bpm": bpm }))
    }));
    let mut meters = vec![serde_json::json!({
        "barIndex": 0,
        "numerator": project.time_signature_numerator,
        "denominator": project.time_signature_denominator,
    })];
    meters.extend(
        project
            .meters
            .iter()
            .filter_map(|(&bar_index, &(numerator, denominator))| {
                (bar_index > 0).then(|| {
                    serde_json::json!({
                        "barIndex": bar_index,
                        "numerator": numerator,
                        "denominator": denominator,
                    })
                })
            }),
    );
    let document = serde_json::json!({
        "tempos": tempos,
        "timeSignatures": meters,
        "tracks": tracks,
    });
    serde_json::to_vec_pretty(&document).map_err(|error| error.to_string())
}

pub(crate) fn export_ccs(project: &Project) -> Result<Vec<u8>, String> {
    const CCS_CLOCKS_PER_TICK: i64 = 2;
    if project.metronome
        || !project.expression_graphs.is_empty()
        || !project.default_expression_graphs.is_empty()
        || project.expression_descriptors != Project::default().expression_descriptors
    {
        return Err(
            "CCS cannot represent the metronome, custom expressions, or expression graphs".into(),
        );
    }
    if project.tempos.keys().any(|tick| *tick < 0) || project.meters.keys().any(|bar| *bar <= 0) {
        return Err("CCS cannot represent tempo changes before the start or time-signature changes at/before bar 0".into());
    }
    if !project.bpm.is_finite()
        || project.bpm <= 0.
        || project
            .tempos
            .values()
            .any(|bpm| !bpm.is_finite() || *bpm <= 0.)
    {
        return Err("CCS tempo values must be finite and positive".into());
    }
    if project.time_signature_numerator == 0
        || project.time_signature_numerator > 32
        || !project.time_signature_denominator.is_power_of_two()
        || project.time_signature_denominator > 32
        || project.meters.values().any(|(numerator, denominator)| {
            *numerator == 0
                || *numerator > 32
                || !denominator.is_power_of_two()
                || *denominator > 32
        })
    {
        return Err(
            "CCS requires positive time-signature numerators and power-of-two denominators".into(),
        );
    }
    let prefix_ticks = i64::from(project.time_signature_numerator)
        * (1920 / i64::from(project.time_signature_denominator));
    let source_clock = |tick: i64| -> Result<i64, String> {
        prefix_ticks
            .checked_add(tick)
            .and_then(|value| value.checked_mul(CCS_CLOCKS_PER_TICK))
            .ok_or_else(|| "CCS clock position exceeds the supported range".to_owned())
    };
    let axis = project.axis();
    let mut output = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<CeVIO><Groups>");
    for (index, track) in project.tracks.iter().enumerate() {
        let mut normalized_track = track.clone();
        normalized_track.voice_parts.clear();
        normalized_track.audio_parts.clear();
        if normalized_track != Track::new(track.name.clone(), Vec::new())
            || !track.audio_parts.is_empty()
        {
            return Err(format!(
                "CCS cannot represent engine, singer, mix, or audio settings on track '{}'",
                track.name
            ));
        }
        output.push_str(&format!(
            "<Group Id=\"g{index}\" Name=\"{}\" />",
            xml_escape(&track.name)
        ));
    }
    output.push_str("</Groups><Units>");
    let mut exported_tracks = 0;
    for (index, track) in project.tracks.iter().enumerate() {
        let mut notes = Vec::new();
        for part in &track.voice_parts {
            if part.duration != 0 || !part.curves.is_empty() || !part.masked_curves.is_empty() {
                return Err(format!(
                    "CCS cannot represent fixed duration or curves in part '{}'",
                    part.name
                ));
            }
            for note in &part.notes {
                if note.position < 0 || note.duration <= 0 || !(0..=131).contains(&note.tone) {
                    return Err("CCS requires non-negative note positions, positive durations, and MIDI keys 0–131".into());
                }
                if note.tuning != 0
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
                        "CCS cannot represent pitch or phoneme settings on note '{}'",
                        note.lyric
                    ));
                }
                let absolute_tick = part
                    .position
                    .checked_add(note.position)
                    .ok_or_else(|| "CCS note position exceeds the supported range".to_owned())?;
                if absolute_tick < 0 {
                    return Err("CCS cannot represent notes before the project start".into());
                }
                let clock = source_clock(i64::from(absolute_tick))?;
                let duration = i64::from(note.duration)
                    .checked_mul(CCS_CLOCKS_PER_TICK)
                    .ok_or_else(|| "CCS note duration exceeds the supported range".to_owned())?;
                let step = note.tone.rem_euclid(12);
                let octave = note.tone.div_euclid(12) - 1;
                notes.push(format!(
                    "<Note Clock=\"{clock}\" Duration=\"{duration}\" PitchStep=\"{step}\" PitchOctave=\"{octave}\" Lyric=\"{}\" />",
                    xml_escape(&note.lyric)
                ));
            }
        }
        if notes.is_empty() {
            continue;
        }
        output.push_str(&format!(
            "<Unit Category=\"SingerSong\" Group=\"g{index}\"><Song>"
        ));
        output.push_str(&format!(
            "<Time Clock=\"0\" Beats=\"{}\" BeatType=\"{}\" />",
            project.time_signature_numerator, project.time_signature_denominator
        ));
        for (&bar, &(numerator, denominator)) in &project.meters {
            let meter = axis
                .meters
                .iter()
                .rev()
                .find(|meter| meter.bar <= bar)
                .ok_or_else(|| format!("CCS could not resolve meter at bar {bar}"))?;
            let tick = meter.bar_tick(bar);
            let clock = source_clock(i64::from(tick))?;
            output.push_str(&format!(
                "<Time Clock=\"{clock}\" Beats=\"{numerator}\" BeatType=\"{denominator}\" />"
            ));
        }
        output.push_str(&format!(
            "<Sound Clock=\"{}\" Tempo=\"{}\" />",
            source_clock(0)?,
            project.bpm
        ));
        for (&tick, &bpm) in &project.tempos {
            if tick > 0 {
                output.push_str(&format!(
                    "<Sound Clock=\"{}\" Tempo=\"{}\" />",
                    source_clock(i64::from(tick))?,
                    bpm
                ));
            }
        }
        for note in notes {
            output.push_str(&note);
        }
        output.push_str("</Song></Unit>");
        exported_tracks += 1;
    }
    if exported_tracks == 0 {
        return Err("Project contains no notes to export as CCS".into());
    }
    output.push_str("</Units></CeVIO>");
    Ok(output.into_bytes())
}

pub(crate) fn export_vpr(project: &Project) -> Result<Vec<u8>, String> {
    if project.metronome
        || !project.expression_graphs.is_empty()
        || !project.default_expression_graphs.is_empty()
        || project.expression_descriptors != Project::default().expression_descriptors
    {
        return Err(
            "VPR cannot represent the metronome, custom expressions, or expression graphs".into(),
        );
    }
    if project.tempos.keys().any(|tick| *tick < 0) || project.meters.keys().any(|bar| *bar < 0) {
        return Err(
            "VPR cannot represent tempo or time-signature changes before the project start".into(),
        );
    }
    if !project.bpm.is_finite()
        || !(1.0..=999.0).contains(&project.bpm)
        || project
            .tempos
            .values()
            .any(|bpm| !bpm.is_finite() || !(1.0..=999.0).contains(bpm))
    {
        return Err("VPR tempo values must be finite and between 1 and 999 BPM".into());
    }
    if project.time_signature_numerator == 0
        || project.time_signature_numerator > 32
        || !project.time_signature_denominator.is_power_of_two()
        || project.time_signature_denominator > 32
        || project.meters.values().any(|(numerator, denominator)| {
            *numerator == 0
                || *numerator > 32
                || !denominator.is_power_of_two()
                || *denominator > 32
        })
    {
        return Err(
            "VPR requires time-signature numerators 1–32 and power-of-two denominators up to 32"
                .into(),
        );
    }
    let mut tracks = Vec::new();
    for track in &project.tracks {
        let mut normalized_track = track.clone();
        normalized_track.voice_parts.clear();
        normalized_track.audio_parts.clear();
        if normalized_track != Track::new(track.name.clone(), Vec::new())
            || !track.audio_parts.is_empty()
        {
            return Err(format!(
                "VPR cannot represent engine, singer, mix, or audio settings on track '{}'",
                track.name
            ));
        }
        let mut parts = Vec::new();
        for part in &track.voice_parts {
            if part.position < 0 {
                return Err(format!(
                    "VPR cannot represent negative part position in '{}'",
                    part.name
                ));
            }
            if part.duration != 0 || !part.curves.is_empty() || !part.masked_curves.is_empty() {
                return Err(format!(
                    "VPR cannot represent fixed duration or curves in part '{}'",
                    part.name
                ));
            }
            let mut notes = Vec::new();
            for note in &part.notes {
                if note.position < 0 || note.duration <= 0 || !(0..=131).contains(&note.tone) {
                    return Err("VPR requires non-negative note positions, positive durations, and MIDI keys 0–131".into());
                }
                if note.tuning != 0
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
                        "VPR cannot represent pitch or phoneme settings on note '{}'",
                        note.lyric
                    ));
                }
                notes.push(serde_json::json!({
                    "pos": note.position,
                    "duration": note.duration,
                    "number": note.tone,
                    "lyric": note.lyric,
                }));
            }
            if !notes.is_empty() {
                parts.push(serde_json::json!({
                    "pos": part.position,
                    "notes": notes,
                }));
            }
        }
        if !parts.is_empty() {
            tracks.push(serde_json::json!({ "name": track.name, "parts": parts }));
        }
    }
    if tracks.is_empty() {
        return Err("VPR requires at least one track containing notes".into());
    }
    let mut tempos =
        vec![serde_json::json!({ "pos": 0, "value": (project.bpm * 100.).round() as u32 })];
    tempos.extend(project.tempos.iter().filter_map(|(&pos, &bpm)| {
        (pos > 0).then(|| serde_json::json!({ "pos": pos, "value": (bpm * 100.).round() as u32 }))
    }));
    let mut meters = vec![serde_json::json!({
        "bar": 0,
        "numer": project.time_signature_numerator,
        "denom": project.time_signature_denominator,
    })];
    meters.extend(
        project
            .meters
            .iter()
            .filter_map(|(&bar, &(numerator, denominator))| {
                (bar > 0).then(
                    || serde_json::json!({ "bar": bar, "numer": numerator, "denom": denominator }),
                )
            }),
    );
    let sequence = serde_json::json!({
        "title": project.name,
        "masterTrack": {
            "tempo": { "events": tempos },
            "timeSig": { "events": meters },
        },
        "tracks": tracks,
    });
    let sequence = serde_json::to_vec_pretty(&sequence).map_err(|error| error.to_string())?;
    let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    archive
        .start_file(
            "Project/sequence.json",
            zip::write::SimpleFileOptions::default(),
        )
        .map_err(|error| error.to_string())?;
    std::io::Write::write_all(&mut archive, &sequence).map_err(|error| error.to_string())?;
    archive
        .finish()
        .map(|cursor| cursor.into_inner())
        .map_err(|error| error.to_string())
}

pub(crate) fn export_ppsf(project: &Project) -> Result<Vec<u8>, String> {
    const PPSF_BPM_SCALE: f64 = 10_000.0;
    if project.metronome
        || !project.expression_graphs.is_empty()
        || !project.default_expression_graphs.is_empty()
        || project.expression_descriptors != Project::default().expression_descriptors
    {
        return Err(
            "PPSF cannot represent the metronome, custom expressions, or expression graphs".into(),
        );
    }
    if project.tempos.keys().any(|tick| *tick < 0) || project.meters.keys().any(|bar| *bar <= 0) {
        return Err(
            "PPSF cannot represent tempo or time-signature changes before the project start".into(),
        );
    }
    if !project.bpm.is_finite()
        || project.bpm <= 0.
        || project
            .tempos
            .values()
            .any(|bpm| !bpm.is_finite() || *bpm <= 0.)
    {
        return Err("PPSF tempo values must be finite and positive".into());
    }
    if project.time_signature_numerator == 0
        || project.time_signature_numerator > 32
        || !project.time_signature_denominator.is_power_of_two()
        || project.time_signature_denominator > 32
        || project.meters.values().any(|(numerator, denominator)| {
            *numerator == 0
                || *numerator > 32
                || !denominator.is_power_of_two()
                || *denominator > 32
        })
    {
        return Err(
            "PPSF requires time-signature numerators 1–32 and power-of-two denominators up to 32"
                .into(),
        );
    }
    let mut tracks = Vec::new();
    for track in &project.tracks {
        let mut normalized_track = track.clone();
        normalized_track.voice_parts.clear();
        normalized_track.audio_parts.clear();
        if normalized_track != Track::new(track.name.clone(), Vec::new())
            || !track.audio_parts.is_empty()
        {
            return Err(format!(
                "PPSF cannot represent engine, singer, mix, or audio settings on track '{}'",
                track.name
            ));
        }
        let mut events = Vec::new();
        for part in &track.voice_parts {
            if part.position < 0 {
                return Err(format!(
                    "PPSF cannot represent negative part position in '{}'",
                    part.name
                ));
            }
            if part.duration != 0 || !part.curves.is_empty() || !part.masked_curves.is_empty() {
                return Err(format!(
                    "PPSF cannot represent fixed duration or curves in part '{}'",
                    part.name
                ));
            }
            for note in &part.notes {
                if note.position < 0 || note.duration <= 0 || !(0..=131).contains(&note.tone) {
                    return Err("PPSF requires non-negative note positions, positive durations, and MIDI keys 0–131".into());
                }
                if note.lyric.is_empty()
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
                        "PPSF cannot represent empty lyrics or pitch/phoneme settings on note '{}'",
                        note.lyric
                    ));
                }
                let position = part
                    .position
                    .checked_add(note.position)
                    .ok_or_else(|| "PPSF note position exceeds the supported range".to_owned())?;
                events.push(serde_json::json!({
                    "enabled": true,
                    "pos": position,
                    "length": note.duration,
                    "note_number": note.tone,
                    "lyric": note.lyric,
                }));
            }
        }
        if !events.is_empty() {
            tracks.push(serde_json::json!({
                "name": track.name,
                "enabled": true,
                "events": events,
            }));
        }
    }
    if tracks.is_empty() {
        return Err("PPSF requires at least one track containing notes".into());
    }
    let mut tempo_sequence =
        vec![serde_json::json!({ "tick": 0, "value": project.bpm * PPSF_BPM_SCALE })];
    tempo_sequence.extend(project.tempos.iter().filter_map(|(&tick, &bpm)| {
        (tick > 0).then(|| serde_json::json!({ "tick": tick, "value": bpm * PPSF_BPM_SCALE }))
    }));
    let mut meter_sequence = vec![serde_json::json!({
        "measure": 0,
        "nume": project.time_signature_numerator,
        "denomi": project.time_signature_denominator,
    })];
    meter_sequence.extend(
        project
            .meters
            .iter()
            .filter_map(|(&measure, &(nume, denomi))| {
                (measure > 0).then(
                    || serde_json::json!({ "measure": measure, "nume": nume, "denomi": denomi }),
                )
            }),
    );
    let document = serde_json::json!({
        "ppsf": {
            "project": {
                "name": project.name,
                "tempo": {
                    "use_sequence": true,
                    "const": project.bpm * PPSF_BPM_SCALE,
                    "sequence": tempo_sequence,
                },
                "meter": {
                    "use_sequence": true,
                    "const": {
                        "nume": project.time_signature_numerator,
                        "denomi": project.time_signature_denominator,
                    },
                    "sequence": meter_sequence,
                },
                "dvl_track": tracks,
            }
        }
    });
    let payload = serde_json::to_vec_pretty(&document).map_err(|error| error.to_string())?;
    let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    archive
        .start_file("ppsf.json", zip::write::SimpleFileOptions::default())
        .map_err(|error| error.to_string())?;
    std::io::Write::write_all(&mut archive, &payload).map_err(|error| error.to_string())?;
    archive
        .finish()
        .map(|cursor| cursor.into_inner())
        .map_err(|error| error.to_string())
}

pub(super) fn parse_ufdata(bytes: &[u8]) -> Result<Project, String> {
    let document: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let source = &document["project"];
    let mut project = Project {
        tracks: Vec::new(),
        ..Project::default()
    };
    project.name = source["name"]
        .as_str()
        .unwrap_or("UFData Import")
        .to_owned();
    if let Some(tempos) = source["tempos"].as_array() {
        for tempo in tempos {
            let tick = tempo["tickPosition"]
                .as_i64()
                .unwrap_or(0)
                .clamp(0, i32::MAX as i64) as i32;
            if let Some(bpm) = tempo["bpm"]
                .as_f64()
                .filter(|bpm| bpm.is_finite() && *bpm > 0.)
            {
                project.set_tempo(tick, bpm);
            }
        }
    }
    if let Some(meters) = source["timeSignatures"].as_array() {
        for meter in meters {
            let bar = meter["measurePosition"]
                .as_i64()
                .unwrap_or(0)
                .clamp(0, i32::MAX as i64) as i32;
            let numerator = meter["numerator"].as_u64().unwrap_or(4).clamp(1, 32) as u8;
            let denominator = meter["denominator"].as_u64().unwrap_or(4).clamp(1, 32) as u8;
            if denominator.is_power_of_two() {
                project.set_meter(bar, numerator, denominator);
            }
        }
    }
    for track in source["tracks"].as_array().into_iter().flatten() {
        let notes = track["notes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|note| {
                let start = note["tickOn"].as_i64()?;
                let end = note["tickOff"].as_i64()?;
                if end <= start {
                    return None;
                }
                Some(Note::new(
                    start.clamp(0, i32::MAX as i64) as i32,
                    (end - start).clamp(1, i32::MAX as i64) as i32,
                    note["key"].as_i64().unwrap_or(60).clamp(0, 131) as i32,
                    note["lyric"].as_str().unwrap_or("la").to_owned(),
                ))
            })
            .collect::<Vec<_>>();
        if !notes.is_empty() {
            project.tracks.push(Track::new(
                track["name"].as_str().unwrap_or("Track").to_owned(),
                vec![VoicePart {
                    name: "Imported Part".into(),
                    notes,
                    ..Default::default()
                }],
            ));
        }
    }
    if project.tracks.is_empty() {
        return Err("UFData file contains no notes".into());
    }
    project.validate();
    Ok(project)
}

pub(super) fn parse_ppsf(bytes: &[u8]) -> Result<Project, String> {
    use std::io::{Cursor, Read};

    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|error| error.to_string())?;
    let mut entry = archive
        .by_name("ppsf.json")
        .map_err(|error| format!("PPSF archive has no ppsf.json: {error}"))?;
    let mut content = String::new();
    entry
        .read_to_string(&mut content)
        .map_err(|error| error.to_string())?;
    let document: serde_json::Value =
        serde_json::from_str(&content).map_err(|error| error.to_string())?;
    let source = &document["ppsf"]["project"];
    let mut project = Project {
        tracks: Vec::new(),
        ..Project::default()
    };
    project.name = source["name"].as_str().unwrap_or("PPSF Import").to_owned();
    let tempo = &source["tempo"];
    let bpm_rate = 10_000.0;
    if tempo["use_sequence"].as_bool().unwrap_or(false) {
        let constant_bpm = tempo["const"].as_f64().map(|value| value / bpm_rate);
        let mut has_zero_tempo = false;
        for event in tempo["sequence"].as_array().into_iter().flatten() {
            let tick = event["tick"]
                .as_i64()
                .unwrap_or(0)
                .clamp(0, i32::MAX as i64) as i32;
            if let Some(bpm) = event["value"]
                .as_f64()
                .map(|value| value / bpm_rate)
                .filter(|bpm| bpm.is_finite() && *bpm > 0.)
            {
                has_zero_tempo |= tick == 0;
                project.set_tempo(tick, bpm);
            }
        }
        if !has_zero_tempo {
            if let Some(bpm) = constant_bpm.filter(|bpm| bpm.is_finite() && *bpm > 0.) {
                project.set_tempo(0, bpm);
            }
        }
    } else if let Some(bpm) = tempo["const"]
        .as_f64()
        .map(|value| value / bpm_rate)
        .filter(|bpm| bpm.is_finite() && *bpm > 0.)
    {
        project.set_tempo(0, bpm);
    }
    let meter = &source["meter"];
    let numerator = meter["const"]["nume"].as_u64().unwrap_or(4).clamp(1, 32) as u8;
    let denominator = meter["const"]["denomi"].as_u64().unwrap_or(4).clamp(1, 32) as u8;
    if meter["use_sequence"].as_bool().unwrap_or(false) {
        let mut has_zero_meter = false;
        for event in meter["sequence"].as_array().into_iter().flatten() {
            let bar = event["measure"]
                .as_i64()
                .unwrap_or(0)
                .clamp(0, i32::MAX as i64) as i32;
            let num = event["nume"]
                .as_u64()
                .unwrap_or(numerator as u64)
                .clamp(1, 32) as u8;
            let den = event["denomi"]
                .as_u64()
                .unwrap_or(denominator as u64)
                .clamp(1, 32) as u8;
            if den.is_power_of_two() {
                has_zero_meter |= bar == 0;
                project.set_meter(bar, num, den);
            }
        }
        if !has_zero_meter && denominator.is_power_of_two() {
            project.set_meter(0, numerator, denominator);
        }
    } else if denominator.is_power_of_two() {
        project.set_meter(0, numerator, denominator);
    }
    for (index, track) in source["dvl_track"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let notes = track["events"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|note| {
                if note["enabled"] == false || track["enabled"] == false {
                    return None;
                }
                let position = note["pos"].as_i64()?;
                let duration = note["length"].as_i64()?;
                (position >= 0 && duration > 0).then(|| {
                    Note::new(
                        position.min(i32::MAX as i64) as i32,
                        duration.min(i32::MAX as i64) as i32,
                        note["note_number"].as_i64().unwrap_or(60).clamp(0, 131) as i32,
                        note["lyric"]
                            .as_str()
                            .filter(|lyric| !lyric.is_empty())
                            .unwrap_or("la")
                            .to_owned(),
                    )
                })
            })
            .collect::<Vec<_>>();
        if !notes.is_empty() {
            project.tracks.push(Track::new(
                track["name"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Track {}", index + 1)),
                vec![VoicePart {
                    name: "Imported Part".into(),
                    notes,
                    ..Default::default()
                }],
            ));
        }
    }
    if project.tracks.is_empty() {
        return Err("PPSF archive contains no enabled vocal notes".into());
    }
    project.validate();
    Ok(project)
}

pub(super) fn parse_vpr(bytes: &[u8]) -> Result<Project, String> {
    use std::io::{Cursor, Read};

    let cursor = Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(cursor).map_err(|error| error.to_string())?;
    let entry_name = ["Project/sequence.json", "Project\\sequence.json"]
        .into_iter()
        .find(|name| archive.file_names().any(|entry| entry == *name))
        .ok_or_else(|| "VPR archive has no Project/sequence.json".to_owned())?;
    let mut entry = archive
        .by_name(entry_name)
        .map_err(|error| error.to_string())?;
    let mut content = String::new();
    entry
        .read_to_string(&mut content)
        .map_err(|error| error.to_string())?;
    let document: serde_json::Value =
        serde_json::from_str(&content).map_err(|error| error.to_string())?;
    let mut project = Project {
        tracks: Vec::new(),
        ..Project::default()
    };
    project.name = document["title"]
        .as_str()
        .unwrap_or("VPR Import")
        .to_owned();
    if let Some(events) = document["masterTrack"]["tempo"]["events"].as_array() {
        for event in events {
            let tick = event["pos"].as_i64().unwrap_or(0).clamp(0, i32::MAX as i64) as i32;
            if let Some(bpm) = event["value"]
                .as_f64()
                .map(|value| value / 100.)
                .filter(|bpm| bpm.is_finite() && *bpm > 0.)
            {
                project.set_tempo(tick, bpm);
            }
        }
    }
    if let Some(events) = document["masterTrack"]["timeSig"]["events"].as_array() {
        for event in events {
            let bar = event["bar"].as_i64().unwrap_or(0).clamp(0, i32::MAX as i64) as i32;
            let numerator = event["numer"].as_u64().unwrap_or(4).clamp(1, 32) as u8;
            let denominator = event["denom"].as_u64().unwrap_or(4).clamp(1, 32) as u8;
            if denominator.is_power_of_two() {
                project.set_meter(bar, numerator, denominator);
            }
        }
    }
    for source_track in document["tracks"].as_array().into_iter().flatten() {
        let mut notes = Vec::new();
        for part in source_track["parts"].as_array().into_iter().flatten() {
            let part_position = part["pos"].as_i64().unwrap_or(0);
            for note in part["notes"].as_array().into_iter().flatten() {
                let position = part_position.saturating_add(note["pos"].as_i64().unwrap_or(0));
                let duration = note["duration"].as_i64().unwrap_or(0);
                if position < 0 || duration <= 0 {
                    continue;
                }
                notes.push(Note::new(
                    position.min(i32::MAX as i64) as i32,
                    duration.min(i32::MAX as i64) as i32,
                    note["number"].as_i64().unwrap_or(60).clamp(0, 131) as i32,
                    note["lyric"].as_str().unwrap_or("la").to_owned(),
                ));
            }
        }
        notes.sort_by_key(|note| note.position);
        if !notes.is_empty() {
            project.tracks.push(Track::new(
                source_track["name"].as_str().unwrap_or("Track").to_owned(),
                vec![VoicePart {
                    name: "Imported Part".into(),
                    notes,
                    ..Default::default()
                }],
            ));
        }
    }
    if project.tracks.is_empty() {
        return Err("VPR file contains no notes".into());
    }
    project.validate();
    Ok(project)
}

pub(super) fn parse_s5p(bytes: &[u8]) -> Result<Project, String> {
    // SynthV blicks: 705,600,000 per quarter note.
    const S5P_TICKS_PER_QUARTER: i64 = 705_600_000;
    let text = decode_text_file(bytes)?;
    let document: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| error.to_string())?;
    let mut project = Project {
        tracks: Vec::new(),
        ..Project::default()
    };
    project.name = "Synthesizer V Studio Import".into();
    for tempo in document["tempo"].as_array().into_iter().flatten() {
        let source_position = tempo["position"].as_i64().unwrap_or(0);
        let tick = ((i128::from(source_position) * i128::from(TICKS_PER_QUARTER)
            + i128::from(S5P_TICKS_PER_QUARTER / 2))
            / i128::from(S5P_TICKS_PER_QUARTER))
        .clamp(0, i128::from(i32::MAX)) as i32;
        if let Some(bpm) = tempo["beatPerMinute"]
            .as_f64()
            .filter(|bpm| bpm.is_finite() && *bpm > 0.)
        {
            project.set_tempo(tick, bpm);
        }
    }
    for meter in document["meter"].as_array().into_iter().flatten() {
        let bar = meter["measure"]
            .as_i64()
            .unwrap_or(0)
            .clamp(0, i32::MAX as i64) as i32;
        let numerator = meter["beatPerMeasure"].as_u64().unwrap_or(4).clamp(1, 32) as u8;
        let denominator = meter["beatGranularity"].as_u64().unwrap_or(4).clamp(1, 32) as u8;
        if denominator.is_power_of_two() {
            project.set_meter(bar, numerator, denominator);
        }
    }
    for (index, track) in document["tracks"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let notes = track["notes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|note| {
                let onset = note["onset"].as_i64()?;
                let source_duration = note["duration"].as_i64()?;
                let start = (i128::from(onset) * i128::from(TICKS_PER_QUARTER)
                    + i128::from(S5P_TICKS_PER_QUARTER / 2))
                    / i128::from(S5P_TICKS_PER_QUARTER);
                let duration = (i128::from(source_duration) * i128::from(TICKS_PER_QUARTER)
                    + i128::from(S5P_TICKS_PER_QUARTER / 2))
                    / i128::from(S5P_TICKS_PER_QUARTER);
                (start >= 0 && duration > 0).then(|| {
                    Note::new(
                        start.min(i128::from(i32::MAX)) as i32,
                        duration.min(i128::from(i32::MAX)) as i32,
                        note["pitch"].as_i64().unwrap_or(60).clamp(0, 131) as i32,
                        note["lyric"].as_str().unwrap_or("la").to_owned(),
                    )
                })
            })
            .collect::<Vec<_>>();
        if !notes.is_empty() {
            project.tracks.push(Track::new(
                track["name"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Track {}", index + 1)),
                vec![VoicePart {
                    name: "Imported Part".into(),
                    notes,
                    ..Default::default()
                }],
            ));
        }
    }
    if project.tracks.is_empty() {
        return Err("S5P file contains no notes".into());
    }
    project.validate();
    Ok(project)
}

pub(super) fn parse_musicxml(text: &str) -> Result<Project, String> {
    let document = parse_xml_tree(text)?;
    if document.name != "score-partwise" {
        return Err("MusicXML import currently requires a score-partwise document".into());
    }
    let mut project = Project {
        tracks: Vec::new(),
        ..Project::default()
    };
    let mut title = Vec::new();
    document.descendants("movement-title", &mut title);
    if title.is_empty() {
        document.descendants("work-title", &mut title);
    }
    project.name = title
        .first()
        .map(|node| node.text.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or("MusicXML Import")
        .to_owned();
    let mut part_names = Vec::new();
    let mut part_list = Vec::new();
    document.descendants("part-list", &mut part_list);
    if let Some(list) = part_list.first() {
        list.descendants("part-name", &mut part_names);
    }
    let mut parts = Vec::new();
    document.descendants("part", &mut parts);
    let mut parsed_tracks = Vec::new();
    for (part_index, part) in parts.into_iter().enumerate() {
        let mut notes = Vec::new();
        let mut measures = Vec::new();
        part.descendants("measure", &mut measures);
        let mut part_measure_start = 0_i32;
        let mut part_num = 4_u8;
        let mut part_den = 4_u8;
        let mut divisions = 1_i32;
        for (measure_index, measure) in measures.into_iter().enumerate() {
            let mut cursor = 0_i32;
            for child in &measure.children {
                match child.name.as_str() {
                    "attributes" => {
                        if let Some(value) = child
                            .child_text("divisions")
                            .and_then(|v| v.parse::<i32>().ok())
                            .filter(|v| *v > 0)
                        {
                            divisions = value;
                        }
                        if let Some(time) = child.children.iter().find(|node| node.name == "time") {
                            part_num = time
                                .child_text("beats")
                                .and_then(|v| v.parse().ok())
                                .unwrap_or(part_num)
                                .clamp(1, 32);
                            part_den = time
                                .child_text("beat-type")
                                .and_then(|v| v.parse().ok())
                                .unwrap_or(part_den)
                                .clamp(1, 32);
                            if part_den.is_power_of_two() {
                                project.set_meter(measure_index as i32, part_num, part_den);
                            }
                        }
                    }
                    "sound" | "direction" => {
                        let mut sounds = Vec::new();
                        child.descendants("sound", &mut sounds);
                        if child.name == "sound" {
                            sounds.push(child);
                        }
                        let offset = child
                            .child_text("offset")
                            .and_then(|v| v.parse::<i32>().ok())
                            .unwrap_or(0);
                        for sound in sounds {
                            if let Some(bpm) = sound
                                .attribute("tempo")
                                .or_else(|| sound.child_text("tempo"))
                                .and_then(|v| v.parse::<f64>().ok())
                                .filter(|bpm| bpm.is_finite() && *bpm > 0.)
                            {
                                let delta = ((offset as i64 * 480 + divisions as i64 / 2)
                                    / divisions as i64)
                                    as i32;
                                project.set_tempo(
                                    part_measure_start
                                        .saturating_add(cursor)
                                        .saturating_add(delta)
                                        .max(0),
                                    bpm,
                                );
                            }
                        }
                    }
                    "note" => {
                        let raw_duration = child
                            .child_text("duration")
                            .and_then(|v| v.parse::<i32>().ok())
                            .unwrap_or(0)
                            .max(0);
                        let duration =
                            ((raw_duration as i64 * 480 + divisions as i64 / 2) / divisions as i64)
                                .clamp(0, i32::MAX as i64) as i32;
                        let chord = child.children.iter().any(|node| node.name == "chord");
                        let rest = child.children.iter().any(|node| node.name == "rest");
                        if !rest && duration > 0 {
                            if let Some(pitch) =
                                child.children.iter().find(|node| node.name == "pitch")
                            {
                                let step = pitch.child_text("step").unwrap_or("C");
                                let semitone = match step {
                                    "C" => 0,
                                    "D" => 2,
                                    "E" => 4,
                                    "F" => 5,
                                    "G" => 7,
                                    "A" => 9,
                                    "B" => 11,
                                    _ => 0,
                                };
                                let alter = pitch
                                    .child_text("alter")
                                    .and_then(|v| v.parse::<i32>().ok())
                                    .unwrap_or(0);
                                let octave = pitch
                                    .child_text("octave")
                                    .and_then(|v| v.parse::<i32>().ok())
                                    .unwrap_or(4);
                                let lyric = child
                                    .children
                                    .iter()
                                    .find(|node| node.name == "lyric")
                                    .and_then(|node| node.child_text("text"))
                                    .unwrap_or("la");
                                notes.push(Note::new(
                                    part_measure_start.saturating_add(cursor),
                                    duration,
                                    ((octave + 1) * 12 + semitone + alter).clamp(0, 131),
                                    lyric.to_owned(),
                                ));
                            }
                        }
                        if !chord {
                            cursor = cursor.saturating_add(duration);
                        }
                    }
                    "backup" | "forward" => {
                        let raw_delta = child
                            .child_text("duration")
                            .and_then(|v| v.parse::<i32>().ok())
                            .unwrap_or(0)
                            .max(0);
                        let delta = ((raw_delta as i64 * 480 + divisions as i64 / 2)
                            / divisions as i64)
                            .clamp(0, i32::MAX as i64) as i32;
                        cursor = if child.name == "backup" {
                            cursor.saturating_sub(delta)
                        } else {
                            cursor.saturating_add(delta)
                        };
                    }
                    _ => {}
                }
            }
            let measure_ticks = if part_den.is_power_of_two() {
                part_num as i32 * 4 * 480 / part_den as i32
            } else {
                1920
            };
            part_measure_start = part_measure_start.saturating_add(measure_ticks.max(cursor));
        }
        notes.sort_by_key(|note| note.position);
        if !notes.is_empty() {
            let name = part_names
                .get(part_index)
                .map(|node| node.text.trim().to_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| format!("Track {}", part_index + 1));
            parsed_tracks.push(Track::new(
                name,
                vec![VoicePart {
                    name: "Imported Part".into(),
                    notes,
                    ..Default::default()
                }],
            ));
        }
    }
    project.tracks = parsed_tracks;
    if project.tracks.is_empty() {
        return Err("MusicXML file contains no pitched notes".into());
    }
    project.validate();
    Ok(project)
}

pub(super) fn parse_svp(bytes: &[u8]) -> Result<Project, String> {
    const SVP_TICKS_PER_QUARTER: i64 = 705_600_000;
    let text = decode_text_file(bytes)?;
    let document = text
        .split('\0')
        .filter_map(|chunk| {
            let chunk = chunk.trim();
            (!chunk.is_empty())
                .then(|| serde_json::from_str::<serde_json::Value>(chunk).ok())
                .flatten()
        })
        .max_by_key(|document| document["version"].as_i64().unwrap_or_default())
        .ok_or_else(|| "SVP file contains no valid project data".to_owned())?;
    let mut project = Project {
        tracks: Vec::new(),
        ..Project::default()
    };
    project.name = "Synthesizer V Import".into();
    if let Some(tempos) = document["time"]["tempo"].as_array() {
        for tempo in tempos {
            let source_position = tempo["position"].as_i64().unwrap_or(0);
            let tick = ((i128::from(source_position) * i128::from(TICKS_PER_QUARTER)
                + i128::from(SVP_TICKS_PER_QUARTER / 2))
                / i128::from(SVP_TICKS_PER_QUARTER))
            .clamp(0, i128::from(i32::MAX)) as i32;
            if let Some(bpm) = tempo["bpm"]
                .as_f64()
                .filter(|bpm| bpm.is_finite() && *bpm > 0.)
            {
                project.set_tempo(tick, bpm);
            }
        }
    }
    if let Some(meters) = document["time"]["meter"].as_array() {
        for meter in meters {
            let bar = meter["index"]
                .as_i64()
                .unwrap_or(0)
                .clamp(0, i32::MAX as i64) as i32;
            let numerator = meter["numerator"].as_u64().unwrap_or(4).clamp(1, 32) as u8;
            let denominator = meter["denominator"].as_u64().unwrap_or(4).clamp(1, 32) as u8;
            if denominator.is_power_of_two() {
                project.set_meter(bar, numerator, denominator);
            }
        }
    }
    let mut library_groups = Vec::new();
    for groups in [&document["library"], &document["groups"]] {
        for group in groups.as_array().into_iter().flatten() {
            if let Some(uuid) = group["uuid"].as_str() {
                library_groups.push((uuid.to_owned(), group));
            }
        }
    }
    for (track_index, source_track) in document["tracks"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let mut notes = Vec::new();
        let mut seen_groups = Vec::new();
        let inline_main = source_track.get("mainGroup");
        let mut references: Vec<(&serde_json::Value, bool)> = Vec::new();
        if let Some(reference) = source_track
            .get("mainRef")
            .filter(|value| value.is_object())
        {
            references.push((reference, true));
        }
        if let Some(reference) = source_track
            .get("mainGroupSV2")
            .filter(|value| value.is_object())
        {
            references.push((reference, false));
        }
        if let Some(groups) = source_track["groups"].as_array() {
            references.extend(groups.iter().map(|reference| (reference, false)));
        }
        if references.is_empty()
            && let Some(group) = inline_main
        {
            append_svp_notes(group, 0, 0, &mut notes);
        }
        for (reference, is_main) in references {
            if reference["isInstrumental"].as_bool() == Some(true) {
                continue;
            }
            let group_id = reference["groupID"].as_str();
            let group = group_id
                .and_then(|group_id| {
                    library_groups
                        .iter()
                        .rev()
                        .find(|(uuid, _)| uuid == group_id)
                        .map(|(_, group)| *group)
                })
                .or_else(|| {
                    let inline = inline_main?;
                    let inline_uuid = inline["uuid"].as_str();
                    ((is_main && group_id.is_none())
                        || group_id.is_some() && group_id == inline_uuid)
                        .then_some(inline)
                });
            let Some(group) = group else {
                continue;
            };
            if let Some(uuid) = group["uuid"].as_str() {
                if seen_groups.iter().any(|seen| seen == uuid) {
                    continue;
                }
                seen_groups.push(uuid.to_owned());
            }
            append_svp_notes(
                group,
                reference["blickOffset"].as_i64().unwrap_or(0),
                reference["pitchOffset"].as_i64().unwrap_or(0),
                &mut notes,
            );
        }
        notes.sort_by_key(|note| note.position);
        if !notes.is_empty() {
            let name = source_track["name"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Track {}", track_index + 1));
            project.tracks.push(Track::new(
                name,
                vec![VoicePart {
                    name: "Imported Part".into(),
                    notes,
                    ..Default::default()
                }],
            ));
        }
    }
    if project.tracks.is_empty() {
        return Err("SVP file contains no supported notes".into());
    }
    project.validate();
    Ok(project)
}

fn append_svp_notes(
    group: &serde_json::Value,
    offset: i64,
    pitch_offset: i64,
    output: &mut Vec<Note>,
) {
    const SVP_TICKS_PER_QUARTER: i64 = 705_600_000;
    const MODEL_TICKS_PER_QUARTER: i128 = TICKS_PER_QUARTER as i128;
    for note in group["notes"].as_array().into_iter().flatten() {
        let musical_type = note["musicalType"].as_str().unwrap_or("");
        if !musical_type.is_empty() && musical_type != "singing" && musical_type != "rap" {
            continue;
        }
        let source_start = i128::from(note["onset"].as_i64().unwrap_or(0)) + i128::from(offset);
        let source_duration = i128::from(note["duration"].as_i64().unwrap_or(0));
        let start = (source_start * MODEL_TICKS_PER_QUARTER
            + i128::from(SVP_TICKS_PER_QUARTER / 2))
            / i128::from(SVP_TICKS_PER_QUARTER);
        let duration = (source_duration * MODEL_TICKS_PER_QUARTER
            + i128::from(SVP_TICKS_PER_QUARTER / 2))
            / i128::from(SVP_TICKS_PER_QUARTER);
        if start < 0 || duration <= 0 {
            continue;
        }
        let raw_lyric = note["lyrics"]
            .as_str()
            .filter(|lyric| !lyric.is_empty())
            .unwrap_or("la");
        let lyric = if raw_lyric == "-" {
            "+~".to_owned()
        } else if let Some(rest) = raw_lyric.strip_prefix('.') {
            format!("[{rest}]")
        } else if freeloid_engine_utau::phonemizer::is_continuation_lyric(raw_lyric) {
            "+~".to_owned()
        } else {
            raw_lyric.to_owned()
        };
        let attributes = note
            .get("attributes")
            .and_then(serde_json::Value::as_object);
        let system_attributes = note
            .get("systemAttributes")
            .and_then(serde_json::Value::as_object);
        let override_value = |key: &str| {
            attributes
                .and_then(|attributes| attributes.get(key))
                .or_else(|| system_attributes.and_then(|attributes| attributes.get(key)))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        let mut model_note = Note::new(
            start.clamp(0, i128::from(i32::MAX)) as i32,
            duration.clamp(1, i128::from(i32::MAX)) as i32,
            note["pitch"]
                .as_i64()
                .unwrap_or(60)
                .saturating_add(pitch_offset)
                .clamp(0, 131) as i32,
            lyric,
        );
        model_note.engine_settings.synthv_language_override = override_value("languageOverride");
        model_note.engine_settings.synthv_phoneset_override = override_value("phonesetOverride");
        output.push(model_note);
    }
}

pub(super) fn parse_ccs(text: &str) -> Result<Project, String> {
    const CCS_CLOCKS_PER_TICK: i64 = 2;
    let document = parse_xml_tree(text)?;
    let mut project = Project {
        tracks: Vec::new(),
        ..Project::default()
    };
    project.name = "CeVIO Import".into();
    let mut units = Vec::new();
    document.descendants("Unit", &mut units);
    let mut groups = Vec::new();
    document.descendants("Group", &mut groups);
    for (index, unit) in units
        .into_iter()
        .filter(|unit| unit.attribute("Category") == Some("SingerSong"))
        .enumerate()
    {
        let group_name = groups
            .iter()
            .find(|group| group.attribute("Id") == unit.attribute("Group"))
            .and_then(|group| group.attribute("Name"))
            .map(str::to_owned);
        let mut song_nodes = Vec::new();
        unit.descendants("Song", &mut song_nodes);
        let Some(song) = song_nodes.first() else {
            continue;
        };
        let mut signatures = Vec::new();
        song.descendants("Time", &mut signatures);
        let mut signature_ticks = BTreeMap::new();
        for signature in signatures {
            let numerator = signature
                .attribute("Beats")
                .and_then(|v| v.parse::<u8>().ok())
                .unwrap_or(4)
                .clamp(1, 32);
            let denominator = signature
                .attribute("BeatType")
                .and_then(|v| v.parse::<u8>().ok())
                .unwrap_or(4)
                .clamp(1, 32);
            let tick = signature
                .attribute("Clock")
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(0)
                / CCS_CLOCKS_PER_TICK;
            if denominator.is_power_of_two() {
                signature_ticks.insert(
                    tick.clamp(0, i32::MAX as i64) as i32,
                    (numerator, denominator),
                );
            }
        }
        let signature_bars = import_meter_bars(&signature_ticks);
        let prefix = i64::from(import_meters_with_prefix(&mut project, &signature_bars, 1));
        let mut tempos = Vec::new();
        song.descendants("Sound", &mut tempos);
        for tempo in tempos {
            let tick = tempo
                .attribute("Clock")
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(0)
                / CCS_CLOCKS_PER_TICK
                - prefix;
            if let Some(bpm) = tempo
                .attribute("Tempo")
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite() && *v > 0.)
            {
                project.set_tempo(tick.clamp(0, i32::MAX as i64) as i32, bpm);
            }
        }
        let mut source_notes = Vec::new();
        song.descendants("Note", &mut source_notes);
        let notes = source_notes
            .into_iter()
            .filter_map(|note| {
                let position =
                    note.attribute("Clock")?.parse::<i64>().ok()? / CCS_CLOCKS_PER_TICK - prefix;
                let duration =
                    note.attribute("Duration")?.parse::<i64>().ok()? / CCS_CLOCKS_PER_TICK;
                if position < 0 || duration <= 0 {
                    return None;
                }
                let step = note
                    .attribute("PitchStep")
                    .and_then(|v| v.parse::<i32>().ok())
                    .unwrap_or(0);
                let octave = note
                    .attribute("PitchOctave")
                    .and_then(|v| v.parse::<i32>().ok())
                    .unwrap_or(4);
                let lyric = note.attribute("Lyric").unwrap_or("a");
                Some(Note::new(
                    position.min(i32::MAX as i64) as i32,
                    duration.min(i32::MAX as i64) as i32,
                    ((octave + 1) * 12 + step).clamp(0, 131),
                    lyric.to_owned(),
                ))
            })
            .collect::<Vec<_>>();
        if !notes.is_empty() {
            project.tracks.push(Track::new(
                group_name.unwrap_or_else(|| format!("Track {}", index + 1)),
                vec![VoicePart {
                    name: "Imported Part".into(),
                    notes,
                    ..Default::default()
                }],
            ));
        }
    }
    if project.tracks.is_empty() {
        return Err("CCS file contains no singer notes".into());
    }
    project.validate();
    Ok(project)
}

pub(super) fn parse_tlp(bytes: &[u8]) -> Result<Project, String> {
    let document: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let mut project = Project {
        tracks: Vec::new(),
        ..Project::default()
    };
    project.name = "TuneLab Import".into();
    for tempo in document["tempos"].as_array().into_iter().flatten() {
        let tick = tempo["pos"]
            .as_f64()
            .unwrap_or(0.)
            .round()
            .clamp(0., i32::MAX as f64) as i32;
        if let Some(bpm) = tempo["bpm"]
            .as_f64()
            .filter(|bpm| bpm.is_finite() && *bpm > 0.)
        {
            project.set_tempo(tick, bpm);
        }
    }
    for meter in document["timeSignatures"].as_array().into_iter().flatten() {
        let bar = meter["barIndex"]
            .as_i64()
            .unwrap_or(0)
            .clamp(0, i32::MAX as i64) as i32;
        let numerator = meter["numerator"].as_u64().unwrap_or(4).clamp(1, 32) as u8;
        let denominator = meter["denominator"].as_u64().unwrap_or(4).clamp(1, 32) as u8;
        if denominator.is_power_of_two() {
            project.set_meter(bar, numerator, denominator);
        }
    }
    for (index, track) in document["tracks"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let mut notes = Vec::new();
        for part in track["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|part| part["type"].as_str().unwrap_or("midi") == "midi")
        {
            let part_position = part["pos"].as_f64().unwrap_or(0.);
            for note in part["notes"].as_array().into_iter().flatten() {
                let start = (part_position + note["pos"].as_f64().unwrap_or(0.)).round();
                let duration = note["dur"].as_f64().unwrap_or(0.).round();
                if start < 0. || duration <= 0. {
                    continue;
                }
                notes.push(Note::new(
                    start.min(i32::MAX as f64) as i32,
                    duration.min(i32::MAX as f64) as i32,
                    note["pitch"].as_i64().unwrap_or(60).clamp(0, 131) as i32,
                    note["lyric"]
                        .as_str()
                        .filter(|lyric| !lyric.is_empty())
                        .unwrap_or("a")
                        .to_owned(),
                ));
            }
        }
        notes.sort_by_key(|note| note.position);
        if !notes.is_empty() {
            project.tracks.push(Track::new(
                track["name"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Track {}", index + 1)),
                vec![VoicePart {
                    name: "Imported Part".into(),
                    notes,
                    ..Default::default()
                }],
            ));
        }
    }
    if project.tracks.is_empty() {
        return Err("TLP file contains no MIDI notes".into());
    }
    project.validate();
    Ok(project)
}

fn parse_style_values(node: &super::xml::XmlNode) -> Vec<(String, String)> {
    node.children
        .iter()
        .filter(|child| child.name == "v")
        .filter_map(|child| {
            child
                .attribute("id")
                .map(|id| (id.to_owned(), child.text.trim().to_owned()))
        })
        .collect()
}

fn parse_v4_seq(node: &super::xml::XmlNode) -> Vec<(i64, i64)> {
    node.children
        .iter()
        .filter(|child| child.name == "cc")
        .filter_map(|child| {
            let pos = child
                .child_text("p")
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(0);
            let elv = child
                .child_text("v")
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(0);
            Some((pos, elv))
        })
        .collect()
}

fn parse_v4_seq_attr(node: &super::xml::XmlNode) -> Vec<(i64, i64)> {
    node.children
        .iter()
        .filter(|child| child.name == "elem")
        .filter_map(|child| {
            let pos = child
                .child_text("posNrm")
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(0);
            let elv = child
                .child_text("elv")
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(0);
            Some((pos, elv))
        })
        .collect()
}

fn close_vsqx_micro_gaps(notes: &mut [Note], resolution: u32) {
    let limit = ((resolution as i32) / 24).max(1);
    for index in 0..notes.len().saturating_sub(1) {
        let start = notes[index].position;
        let end = start.saturating_add(notes[index].duration);
        let next_start = notes[index + 1].position;
        let gap = next_start.saturating_sub(end);
        if gap > 0 && gap <= limit {
            notes[index].duration = next_start.saturating_sub(start).max(1);
        }
    }
}

pub(crate) fn parse_vsqx(text: &str) -> Result<Project, String> {
    let document = parse_xml_tree(text)?;
    let mut project = Project {
        tracks: Vec::new(),
        ..Project::default()
    };
    let mut resolutions = Vec::new();
    document.descendants("resolution", &mut resolutions);
    let resolution = resolutions
        .first()
        .and_then(|node| node.text.trim().parse::<u32>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(480);
    let mut pre_measures = Vec::new();
    document.descendants("preMeasure", &mut pre_measures);
    let measure_prefix = pre_measures
        .first()
        .and_then(|node| node.text.trim().parse::<i32>().ok())
        .unwrap_or(0)
        .max(0);
    let mut tempos = Vec::new();
    document.descendants("tempo", &mut tempos);
    let mut raw_tempos = BTreeMap::new();
    for tempo in tempos {
        let tick = tempo
            .child_text("posTick")
            .or_else(|| tempo.child_text("t"))
            .and_then(|value| value.parse::<i32>().ok())
            .unwrap_or(0)
            .max(0);
        let bpm = tempo
            .child_text("bpm")
            .or_else(|| tempo.child_text("v"))
            .and_then(|value| value.parse::<f64>().ok())
            .map(|value| if value > 1000. { value / 100. } else { value });
        if let Some(bpm) = bpm.filter(|value| value.is_finite() && *value > 0.) {
            raw_tempos.insert(tick, bpm);
        }
    }
    let mut signatures = Vec::new();
    document.descendants("timeSig", &mut signatures);
    let raw_signatures = signatures
        .into_iter()
        .filter_map(|signature| {
            let bar = signature
                .child_text("m")
                .and_then(|value| value.parse::<i32>().ok())
                .filter(|bar| *bar >= 0)?;
            let numerator = signature
                .child_text("nu")
                .or_else(|| signature.child_text("numerator"))
                .and_then(|value| value.parse::<u8>().ok())
                .unwrap_or(4)
                .clamp(1, 32);
            let denominator = signature
                .child_text("de")
                .or_else(|| signature.child_text("denominator"))
                .and_then(|value| value.parse::<u8>().ok())
                .unwrap_or(4)
                .clamp(1, 32);
            denominator
                .is_power_of_two()
                .then_some((bar, numerator, denominator))
        })
        .collect::<Vec<_>>();
    let initial_meter = raw_signatures
        .iter()
        .filter(|(bar, _, _)| *bar <= 0)
        .last()
        .map(|(_, numerator, denominator)| (*numerator, *denominator))
        .unwrap_or((4, 4));
    // Keep the raw VSQX tick timeline (matches the VOCALOID4 engine and the
    // editor's pre-measure layout). The first tempo also applies at tick 0.
    if let Some(&first_bpm) = raw_tempos.values().next() {
        project.set_tempo(0, first_bpm);
    }
    for (tick, bpm) in raw_tempos {
        if tick > 0 {
            project.set_tempo(tick, bpm);
        }
    }
    if raw_signatures.is_empty() {
        project.set_meter(0, 4, 4);
    } else {
        let mut before_prefix = None;
        for (bar, numerator, denominator) in raw_signatures {
            if bar <= measure_prefix {
                before_prefix = Some((numerator, denominator));
            } else {
                project.set_meter(bar - measure_prefix, numerator, denominator);
            }
        }
        let (numerator, denominator) = before_prefix.unwrap_or(initial_meter);
        project.set_meter(0, numerator, denominator);
    }
    let mut mixer_gains: std::collections::HashMap<i64, i64> = std::collections::HashMap::new();
    let mut units = Vec::new();
    document.descendants("vsUnit", &mut units);
    for unit in units {
        let Some(t_no) = unit
            .child_text("tNo")
            .and_then(|value| value.parse::<i64>().ok())
        else {
            continue;
        };
        let gain_db = unit
            .child_text("iGin")
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(0);
        mixer_gains.insert(t_no, gain_db);
    }
    let mut vvoices = Vec::new();
    document.descendants("vVoice", &mut vvoices);
    let mut voices_by_pc: std::collections::HashMap<i64, (String, String)> =
        std::collections::HashMap::new();
    for voice in vvoices {
        let Some(pc) = voice
            .child_text("pc")
            .and_then(|value| value.parse::<i64>().ok())
        else {
            continue;
        };
        let name = voice.child_text("name").unwrap_or("").trim().to_owned();
        let id = voice.child_text("id").unwrap_or("").trim().to_owned();
        if !name.is_empty() || !id.is_empty() {
            voices_by_pc.insert(pc, (name, id));
        }
    }
    let mut tracks = Vec::new();
    document.descendants("vsTrack", &mut tracks);
    for (track_index, track_node) in tracks.into_iter().enumerate() {
        let name = track_node
            .child_text("name")
            .filter(|name| !name.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Track {}", track_index + 1));
        let track_tno = track_node
            .child_text("tNo")
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(-1);
        let mut voice_parts = Vec::new();
        let mut track_singer: Option<(String, String)> = None;
        let mut musical_parts = Vec::new();
        track_node.descendants("musicalPart", &mut musical_parts);
        track_node.descendants("vsPart", &mut musical_parts);
        for part_node in musical_parts {
            if track_singer.is_none()
                && let Some(pc) = part_node
                    .children
                    .iter()
                    .find(|child| child.name == "singer")
                    .and_then(|singer| singer.child_text("pc"))
                    .and_then(|value| value.parse::<i64>().ok())
            {
                track_singer = voices_by_pc.get(&pc).cloned();
            }
            let part_position = part_node
                .child_text("posTick")
                .or_else(|| part_node.child_text("t"))
                .and_then(|value| value.parse::<i32>().ok())
                .unwrap_or(0)
                .max(0);
            let part_style = part_node
                .children
                .iter()
                .find(|child| child.name == "pStyle")
                .map(parse_style_values)
                .unwrap_or_default();
            let mut part_cc = Vec::new();
            for cc in part_node.children.iter().filter(|child| child.name == "cc") {
                let tick = cc
                    .child_text("t")
                    .and_then(|value| value.parse::<i32>().ok())
                    .unwrap_or(0);
                let Some(value_node) = cc.children.iter().find(|child| child.name == "v") else {
                    continue;
                };
                let Some(id) = value_node.attribute("id") else {
                    continue;
                };
                let value = value_node.text.trim().parse::<i64>().unwrap_or(64);
                part_cc.push((tick, id.to_owned(), value));
            }
            let mut notes = Vec::new();
            let mut note_nodes = Vec::new();
            part_node.descendants("note", &mut note_nodes);
            for note_node in note_nodes {
                let position = note_node
                    .child_text("posTick")
                    .or_else(|| note_node.child_text("t"))
                    .and_then(|value| value.parse::<i32>().ok())
                    .unwrap_or(0)
                    .max(0);
                let duration = note_node
                    .child_text("durTick")
                    .or_else(|| note_node.child_text("dur"))
                    .and_then(|value| value.parse::<i32>().ok())
                    .unwrap_or(0)
                    .max(1);
                let tone = note_node
                    .child_text("noteNum")
                    .or_else(|| note_node.child_text("n"))
                    .and_then(|value| value.parse::<i32>().ok())
                    .unwrap_or(60)
                    .clamp(0, 131);
                let lyric = note_node
                    .child_text("lyric")
                    .or_else(|| note_node.child_text("y"))
                    .unwrap_or("la")
                    .to_owned();
                let mut note = Note::new(position, duration, tone, lyric);
                let phonemes = note_node
                    .child_text("p")
                    .unwrap_or("")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                note.engine_settings.v4_phonemes = Some(phonemes);
                note.engine_settings.v4_velocity = Some(
                    note_node
                        .child_text("v")
                        .and_then(|value| value.parse::<u8>().ok())
                        .unwrap_or(64),
                );
                let mut note_style = Vec::new();
                if let Some(style_node) = note_node
                    .children
                    .iter()
                    .find(|child| child.name == "nStyle")
                {
                    note_style = parse_style_values(style_node);
                    for child in &style_node.children {
                        match child.name.as_str() {
                            "seq" => {
                                let id = child.attribute("id").unwrap_or("");
                                let points = parse_v4_seq(child);
                                if id == "vibDep" {
                                    note.engine_settings.v4_vib_dep = points;
                                } else if id == "vibRate" {
                                    note.engine_settings.v4_vib_rate = points;
                                }
                            }
                            "seqAttr" => {
                                let id = child.attribute("id").unwrap_or("");
                                let points = parse_v4_seq_attr(child);
                                if id == "vibDep" {
                                    note.engine_settings.v4_vib_dep = points;
                                } else if id == "vibRate" {
                                    note.engine_settings.v4_vib_rate = points;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                note.engine_settings.v4_style = note_style;
                notes.push(note);
            }
            if !notes.is_empty() {
                notes.sort_by_key(|note| note.position);
                close_vsqx_micro_gaps(&mut notes, resolution);
                voice_parts.push(VoicePart {
                    name: format!("Part {}", voice_parts.len() + 1),
                    position: part_position,
                    notes,
                    engine_settings: crate::model::SynthVPartSettings {
                        v4_style: part_style,
                        v4_cc: part_cc,
                        ..Default::default()
                    },
                    ..Default::default()
                });
            }
        }
        if !voice_parts.is_empty() {
            // VOCALOID tie/extension notes carry `-` in `<p>`: inherit the
            // last phoneme of the preceding note in absolute track order.
            let mut order: Vec<(i32, usize, usize)> = Vec::new();
            for (part_index, part) in voice_parts.iter().enumerate() {
                for (note_index, note) in part.notes.iter().enumerate() {
                    order.push((
                        part.position.saturating_add(note.position),
                        part_index,
                        note_index,
                    ));
                }
            }
            order.sort_by_key(|(tick, _, _)| *tick);
            let mut prev_last: Option<String> = None;
            for (_, part_index, note_index) in order {
                let note = &mut voice_parts[part_index].notes[note_index];
                let raw = note.engine_settings.v4_phonemes.clone().unwrap_or_default();
                let tokens: Vec<&str> = raw.split_whitespace().collect();
                if tokens.iter().any(|token| *token == "-") {
                    let mut out: Vec<String> = Vec::with_capacity(tokens.len());
                    for token in tokens {
                        if token == "-" {
                            if let Some(previous) = &prev_last {
                                out.push(previous.clone());
                            }
                        } else {
                            out.push(token.to_owned());
                        }
                    }
                    note.engine_settings.v4_phonemes = Some(out.join(" "));
                    if let Some(last) = out.last() {
                        prev_last = Some(last.clone());
                    }
                } else if let Some(last) = tokens.last() {
                    prev_last = Some((*last).to_owned());
                }
            }
            let mut track = Track::new(name, voice_parts);
            if let Some(gain_db) = mixer_gains.get(&track_tno) {
                track.volume = (10.0_f64).powf(*gain_db as f64 / 20.0) as f32;
            }
            track.engine_id = crate::model::V4_ENGINE_ID.to_owned();
            track.engine_selected = true;
            track.phonemizer = "v4-lyrics".to_owned();
            track.engine_settings.v4_resolution = Some(resolution);
            if let Some((singer_name, singer_id)) = track_singer {
                if !singer_name.is_empty() {
                    track.singer_name = Some(singer_name);
                }
                if !singer_id.is_empty() {
                    track.singer_id = Some(singer_id);
                }
            }
            project.tracks.push(track);
        }
    }
    if project.tracks.is_empty() {
        return Err("VSQX file contains no supported musical parts".into());
    }
    project.name = "VSQX Import".into();
    project.validate();
    Ok(project)
}
