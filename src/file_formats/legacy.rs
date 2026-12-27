use super::xml::{XmlNode, parse_xml_tree};
use super::*;

pub(crate) fn export_dv(project: &Project) -> Result<Vec<u8>, String> {
    fn write_i32(value: i32, output: &mut Vec<u8>) {
        output.extend_from_slice(&value.to_le_bytes());
    }
    fn write_bytes(value: &[u8], output: &mut Vec<u8>) -> Result<(), String> {
        let length = i32::try_from(value.len()).map_err(|_| "DV field exceeds supported size")?;
        write_i32(length, output);
        output.extend_from_slice(value);
        Ok(())
    }
    fn write_string(value: &str, output: &mut Vec<u8>) -> Result<(), String> {
        write_bytes(value.as_bytes(), output)
    }

    if project.metronome
        || !project.expression_graphs.is_empty()
        || !project.default_expression_graphs.is_empty()
        || project.expression_descriptors != Project::default().expression_descriptors
    {
        return Err(
            "DV cannot represent the metronome, custom expressions, or expression graphs".into(),
        );
    }
    if !project.bpm.is_finite()
        || project.bpm <= 0.
        || project.tempos.keys().any(|tick| *tick < 0)
        || project
            .tempos
            .values()
            .any(|bpm| !bpm.is_finite() || *bpm <= 0.)
    {
        return Err(
            "DV tempo values must be finite and positive, with changes at or after project start"
                .into(),
        );
    }
    if project.time_signature_numerator == 0
        || project.time_signature_numerator > 32
        || !project.time_signature_denominator.is_power_of_two()
        || project.time_signature_denominator > 32
        || project.meters.keys().any(|bar| *bar < 0)
        || project.meters.values().any(|(numerator, denominator)| {
            *numerator == 0
                || *numerator > 32
                || !denominator.is_power_of_two()
                || *denominator > 32
        })
    {
        return Err("DV requires non-negative measure positions, numerators 1–32, and power-of-two denominators up to 32".into());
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
                "DV cannot represent engine, singer, mix, or audio settings on track '{}'",
                track.name
            ));
        }
        let mut notes = Vec::new();
        for part in &track.voice_parts {
            if part.position < 0 {
                return Err(format!(
                    "DV cannot represent negative part position in '{}'",
                    part.name
                ));
            }
            if part.duration != 0 || !part.curves.is_empty() || !part.masked_curves.is_empty() {
                return Err(format!(
                    "DV cannot represent fixed duration or curves in part '{}'",
                    part.name
                ));
            }
            for note in &part.notes {
                if note.position < 0 || note.duration <= 0 || !(0..=131).contains(&note.tone) {
                    return Err("DV requires non-negative note positions, positive durations, and MIDI keys 0–131".into());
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
                        "DV cannot represent pitch or phoneme settings on note '{}'",
                        note.lyric
                    ));
                }
                let position = part
                    .position
                    .checked_add(note.position)
                    .ok_or_else(|| "DV note position exceeds the supported range".to_owned())?;
                notes.push((position, note));
            }
        }
        if !notes.is_empty() {
            if track.name.contains('\0') {
                return Err("DV track names cannot contain NUL characters".into());
            }
            notes.sort_by_key(|(position, _)| *position);
            tracks.push((track.name.as_str(), notes));
        }
    }
    if tracks.is_empty() {
        return Err("Project contains no notes to export as DV".into());
    }

    // The importer removes a four-measure Dreamtonics lead-in from event positions.
    let prefix = 4_i32
        .checked_mul(1920)
        .ok_or_else(|| "DV lead-in exceeds supported position range".to_owned())?;
    let mut output = vec![0_u8; 48];
    let mut tempos = vec![(prefix, project.bpm)];
    tempos.extend(project.tempos.iter().filter_map(|(&tick, &bpm)| {
        (tick > 0).then_some((tick.checked_add(prefix).unwrap_or(i32::MAX), bpm))
    }));
    if tempos
        .iter()
        .any(|(tick, bpm)| *tick == i32::MAX || !bpm.is_finite() || *bpm > i32::MAX as f64 / 100.)
    {
        return Err("DV tempo position or value exceeds the supported range".into());
    }
    write_i32(
        i32::try_from(tempos.len()).map_err(|_| "Too many DV tempo events")?,
        &mut output,
    );
    for (tick, bpm) in tempos {
        write_i32(tick, &mut output);
        write_i32((bpm * 100.).round() as i32, &mut output);
    }
    write_i32(0, &mut output);
    let mut meters = vec![(
        0_i32,
        project.time_signature_numerator,
        project.time_signature_denominator,
    )];
    meters.extend(
        project
            .meters
            .iter()
            .filter_map(|(&bar, &(numerator, denominator))| {
                (bar > 0).then_some((bar, numerator, denominator))
            }),
    );
    write_i32(
        i32::try_from(meters.len()).map_err(|_| "Too many DV meter events")?,
        &mut output,
    );
    for (bar, numerator, denominator) in meters {
        write_i32(
            bar.checked_add(1)
                .ok_or("DV measure position exceeds supported range")?,
            &mut output,
        );
        write_i32(i32::from(numerator), &mut output);
        write_i32(i32::from(denominator), &mut output);
    }
    write_i32(
        i32::try_from(tracks.len()).map_err(|_| "Too many DV tracks")?,
        &mut output,
    );
    for (name, notes) in tracks {
        write_i32(0, &mut output);
        write_string(name, &mut output)?;
        output.extend_from_slice(&[0; 14]);
        write_i32(1, &mut output);
        write_i32(prefix, &mut output);
        write_i32(0, &mut output);
        write_string("", &mut output)?;
        write_string("", &mut output)?;
        write_i32(0, &mut output);
        write_i32(
            i32::try_from(notes.len()).map_err(|_| "Too many DV notes")?,
            &mut output,
        );
        for (position, note) in notes {
            let local_position = position
                .checked_add(prefix)
                .and_then(|value| value.checked_sub(prefix))
                .ok_or_else(|| "DV note position exceeds the supported range".to_owned())?;
            write_i32(local_position, &mut output);
            write_i32(note.duration, &mut output);
            write_i32(115 - note.tone, &mut output);
            write_i32(0, &mut output);
            write_string(&note.lyric, &mut output)?;
            write_string("", &mut output)?;
            output.push(0);
            write_i32(0, &mut output);
            write_bytes(&[], &mut output)?;
            write_bytes(&[], &mut output)?;
            write_i32(0, &mut output);
            write_i32(0, &mut output);
            write_bytes(&[], &mut output)?;
            output.extend_from_slice(&[0; 18]);
            output.extend_from_slice(&[0; 16]);
            write_i32(0, &mut output);
            write_bytes(&[], &mut output)?;
            write_i32(0, &mut output);
        }
        write_bytes(&[], &mut output)?;
        write_i32(0, &mut output);
        write_i32(0, &mut output);
        for _ in 0..5 {
            write_bytes(&[], &mut output)?;
        }
    }
    Ok(output)
}

pub(super) fn parse_dv(bytes: &[u8]) -> Result<Project, String> {
    struct Reader<'a> {
        bytes: &'a [u8],
        offset: usize,
    }
    impl Reader<'_> {
        fn i32(&mut self) -> Result<i32, String> {
            let end = self.offset.checked_add(4).ok_or("Corrupt .dv file")?;
            let raw: [u8; 4] = self
                .bytes
                .get(self.offset..end)
                .ok_or("Corrupt .dv file: unexpected end")?
                .try_into()
                .unwrap();
            self.offset = end;
            Ok(i32::from_le_bytes(raw))
        }
        fn skip(&mut self, count: usize) -> Result<(), String> {
            self.offset = self
                .offset
                .checked_add(count)
                .filter(|end| *end <= self.bytes.len())
                .ok_or("Corrupt .dv file: unexpected end")?;
            Ok(())
        }
        fn bytes(&mut self) -> Result<&[u8], String> {
            let count = self.i32()?;
            if !(0..=64 * 1024 * 1024).contains(&count) {
                return Err("Corrupt .dv string length".into());
            }
            let start = self.offset;
            self.skip(count as usize)?;
            Ok(&self.bytes[start..self.offset])
        }
        fn string(&mut self) -> Result<String, String> {
            Ok(String::from_utf8_lossy(self.bytes()?).into_owned())
        }
    }
    let mut reader = Reader { bytes, offset: 0 };
    reader.skip(48)?;
    let tempo_count = reader.i32()?.clamp(0, 100_000);
    let mut raw_tempos = Vec::new();
    for _ in 0..tempo_count {
        raw_tempos.push((reader.i32()?, reader.i32()? as f64 / 100.));
    }
    reader.skip(4)?;
    let meter_count = reader.i32()?.clamp(0, 100_000);
    let mut meters = Vec::new();
    for _ in 0..meter_count {
        meters.push((
            reader.i32()?.saturating_add(3),
            reader.i32()?,
            reader.i32()?,
        ));
    }
    meters.sort_by_key(|meter| meter.0);
    let (mut prefix, mut measure, mut numerator, mut denominator) = (0_i32, 0_i32, 4_i32, 4_i32);
    for &(at, num, den) in &meters {
        if at >= 4 {
            break;
        }
        let length = 1920_i32.saturating_mul(numerator) / denominator.max(1);
        prefix = prefix.saturating_add(at.saturating_sub(measure).saturating_mul(length));
        measure = at;
        numerator = num;
        denominator = den;
    }
    prefix = prefix.saturating_add(
        4_i32
            .saturating_sub(measure)
            .saturating_mul(1920_i32.saturating_mul(numerator) / denominator.max(1)),
    );
    let mut project = Project {
        tracks: Vec::new(),
        ..Project::default()
    };
    let mut active_bpm = 120.;
    for (tick, bpm) in raw_tempos.iter().copied() {
        if tick <= prefix {
            active_bpm = bpm;
        }
    }
    project.set_tempo(0, active_bpm);
    for (tick, bpm) in raw_tempos {
        if tick > prefix && bpm.is_finite() && bpm > 0. {
            project.set_tempo(tick.saturating_sub(prefix), bpm);
        }
    }
    for (bar, num, den) in meters {
        if den > 0 && den <= 32 && (den as u32).is_power_of_two() {
            project.set_meter(bar.saturating_sub(4), num.clamp(1, 32) as u8, den as u8);
        }
    }
    let track_count = reader.i32()?.clamp(0, 10_000);
    for track_index in 0..track_count {
        let kind = reader.i32()?;
        if kind != 0 {
            reader.bytes()?;
            reader.skip(14)?;
            if reader.i32()? > 0 {
                reader.skip(8)?;
                reader.bytes()?;
                reader.bytes()?;
            }
            continue;
        }
        let name = reader.string()?;
        reader.skip(14)?;
        let segment_count = reader.i32()?.clamp(0, 100_000);
        let mut notes = Vec::new();
        for _ in 0..segment_count {
            let segment_start = reader.i32()?;
            reader.skip(4)?;
            reader.string()?;
            reader.string()?;
            reader.skip(4)?;
            let note_count = reader.i32()?.clamp(0, 1_000_000);
            for _ in 0..note_count {
                let start = reader
                    .i32()?
                    .saturating_add(segment_start)
                    .saturating_sub(prefix);
                let duration = reader.i32()?;
                let key = 115 - reader.i32()?;
                reader.skip(4)?;
                let lyric = reader.string()?;
                reader.string()?;
                reader.skip(1)?;
                reader.i32()?;
                reader.bytes()?;
                reader.bytes()?;
                reader.i32()?;
                let vibrato_count = reader.i32()?.clamp(0, 100_000);
                reader.skip(vibrato_count as usize * 8)?;
                reader.bytes()?;
                reader.skip(18)?;
                reader.skip(16)?;
                reader.i32()?;
                reader.bytes()?;
                reader.i32()?;
                if start >= 0 && duration > 0 {
                    notes.push(Note::new(start, duration, key.clamp(0, 131), lyric));
                }
            }
            reader.bytes()?;
            reader.i32()?;
            let pitch_count = reader.i32()?.clamp(0, 1_000_000);
            reader.skip(pitch_count as usize * 8)?;
            for _ in 0..5 {
                reader.bytes()?;
            }
        }
        notes.sort_by_key(|note| note.position);
        if !notes.is_empty() {
            project.tracks.push(Track::new(
                if name.is_empty() {
                    format!("Track {}", track_index + 1)
                } else {
                    name
                },
                vec![VoicePart {
                    name: "Imported Part".into(),
                    notes,
                    ..Default::default()
                }],
            ));
        }
    }
    if project.tracks.is_empty() {
        return Err("DV file contains no vocal notes".into());
    }
    project.name = "Dreamtonics Import".into();
    project.validate();
    Ok(project)
}

#[derive(Default)]
struct JuceNode {
    kind: String,
    properties: HashMap<String, serde_json::Value>,
    children: Vec<JuceNode>,
}

struct JuceReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl JuceReader<'_> {
    fn byte(&mut self) -> Result<u8, String> {
        let value = *self
            .bytes
            .get(self.offset)
            .ok_or("Corrupt VoiSona ValueTree")?;
        self.offset += 1;
        Ok(value)
    }
    fn cint(&mut self) -> Result<i64, String> {
        let marker = self.byte()?;
        let count = (marker & 127) as usize;
        if count > 4 {
            return Err("Corrupt VoiSona integer".into());
        }
        let mut value = 0_i64;
        for index in 0..count {
            value |= (self.byte()? as i64) << (index * 8);
        }
        Ok(if marker & 128 != 0 { -value } else { value })
    }
    fn string(&mut self) -> Result<String, String> {
        let start = self.offset;
        while self.byte()? != 0 {}
        Ok(String::from_utf8_lossy(&self.bytes[start..self.offset - 1]).into_owned())
    }
    fn variant(&mut self) -> Result<serde_json::Value, String> {
        let size = self.cint()?;
        if size <= 0 {
            return Ok(serde_json::Value::Null);
        }
        let end = self
            .offset
            .checked_add(size as usize)
            .filter(|end| *end <= self.bytes.len())
            .ok_or("Corrupt VoiSona property")?;
        let marker = self.byte()?;
        let value = match marker {
            1 => serde_json::Value::from(i32::from_le_bytes(
                self.bytes
                    .get(self.offset..self.offset + 4)
                    .ok_or("Corrupt VoiSona int")?
                    .try_into()
                    .unwrap(),
            )),
            2 => serde_json::Value::Bool(true),
            3 => serde_json::Value::Bool(false),
            4 => serde_json::Number::from_f64(f64::from_le_bytes(
                self.bytes
                    .get(self.offset..self.offset + 8)
                    .ok_or("Corrupt VoiSona double")?
                    .try_into()
                    .unwrap(),
            ))
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
            5 => serde_json::Value::String(
                String::from_utf8_lossy(&self.bytes[self.offset..end.saturating_sub(1)])
                    .into_owned(),
            ),
            6 => serde_json::Value::from(i64::from_le_bytes(
                self.bytes
                    .get(self.offset..self.offset + 8)
                    .ok_or("Corrupt VoiSona int64")?
                    .try_into()
                    .unwrap(),
            )),
            8 => serde_json::Value::Array(
                self.bytes[self.offset..end]
                    .iter()
                    .map(|byte| serde_json::Value::from(*byte))
                    .collect(),
            ),
            _ => serde_json::Value::Null,
        };
        self.offset = end;
        Ok(value)
    }
    fn node(&mut self, depth: usize) -> Result<JuceNode, String> {
        if depth > 128 {
            return Err("VoiSona ValueTree nesting is too deep".into());
        }
        let kind = self.string()?;
        let property_count = self.cint().unwrap_or(-1);
        if !(0..=100_000).contains(&property_count) {
            return Err("Corrupt VoiSona property count".into());
        }
        let mut node = JuceNode {
            kind,
            ..Default::default()
        };
        for _ in 0..property_count {
            let key = self.string()?;
            node.properties.insert(key, self.variant()?);
        }
        let child_count = self.cint()?;
        if !(0..=1_000_000).contains(&child_count) {
            return Err("Corrupt VoiSona child count".into());
        }
        for _ in 0..child_count {
            node.children.push(self.node(depth + 1)?);
        }
        Ok(node)
    }
}

pub(crate) fn export_tssln(project: &Project) -> Result<Vec<u8>, String> {
    if project.metronome
        || !project.expression_graphs.is_empty()
        || !project.default_expression_graphs.is_empty()
        || project.expression_descriptors != Project::default().expression_descriptors
    {
        return Err(
            "TSSln cannot represent the metronome, custom expressions, or expression graphs".into(),
        );
    }
    if project.time_signature_numerator != 4
        || project.time_signature_denominator != 4
        || !project.meters.is_empty()
    {
        return Err(
            "TSSln importer does not preserve time signatures; export is limited to unchanged 4/4"
                .into(),
        );
    }
    if !project.bpm.is_finite()
        || project.bpm <= 0.
        || project
            .tempos
            .values()
            .any(|bpm| !bpm.is_finite() || *bpm <= 0.)
        || project.tempos.keys().any(|tick| *tick < 0)
    {
        return Err("TSSln tempo values must be finite and positive, with changes at or after project start".into());
    }

    fn property_node(
        kind: &str,
        properties: Vec<(&str, serde_json::Value)>,
        children: Vec<JuceNode>,
    ) -> JuceNode {
        JuceNode {
            kind: kind.to_owned(),
            properties: properties
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value))
                .collect(),
            children,
        }
    }
    fn encode_cint(value: usize, output: &mut Vec<u8>) -> Result<(), String> {
        if value > u32::MAX as usize {
            return Err("TSSln document is too large".into());
        }
        let value = value as u32;
        let count = if value <= 0xFF {
            1
        } else if value <= 0xFFFF {
            2
        } else if value <= 0xFF_FFFF {
            3
        } else {
            4
        };
        output.push(count);
        output.extend_from_slice(&value.to_le_bytes()[..count as usize]);
        Ok(())
    }
    fn encode_string(value: &str, output: &mut Vec<u8>) -> Result<(), String> {
        if value.contains('\0') {
            return Err("TSSln strings cannot contain NUL characters".into());
        }
        output.extend_from_slice(value.as_bytes());
        output.push(0);
        Ok(())
    }
    fn encode_variant(value: &serde_json::Value, output: &mut Vec<u8>) -> Result<(), String> {
        match value {
            serde_json::Value::Null => output.push(0),
            serde_json::Value::Bool(value) => {
                encode_cint(1, output)?;
                output.push(if *value { 2 } else { 3 });
            }
            serde_json::Value::Number(value) => {
                if let Some(value) = value
                    .as_i64()
                    .filter(|value| i32::MIN as i64 <= *value && *value <= i32::MAX as i64)
                {
                    encode_cint(5, output)?;
                    output.push(1);
                    output.extend_from_slice(&(value as i32).to_le_bytes());
                } else if let Some(value) = value.as_f64() {
                    encode_cint(9, output)?;
                    output.push(4);
                    output.extend_from_slice(&value.to_le_bytes());
                } else {
                    return Err("TSSln property number is unsupported".into());
                }
            }
            serde_json::Value::String(value) => {
                encode_cint(value.len() + 2, output)?;
                output.push(5);
                output.extend_from_slice(value.as_bytes());
                output.push(0);
            }
            serde_json::Value::Array(values) => {
                let mut bytes = Vec::with_capacity(values.len());
                for value in values {
                    let byte = value
                        .as_u64()
                        .filter(|value| *value <= 255)
                        .ok_or("TSSln byte-array property has an invalid value")?;
                    bytes.push(byte as u8);
                }
                encode_cint(bytes.len() + 1, output)?;
                output.push(8);
                output.extend_from_slice(&bytes);
            }
            _ => return Err("TSSln property type is unsupported".into()),
        }
        Ok(())
    }
    fn encode_node(node: &JuceNode, output: &mut Vec<u8>, depth: usize) -> Result<(), String> {
        if depth > 128 || node.properties.len() > 100_000 || node.children.len() > 1_000_000 {
            return Err("TSSln tree exceeds supported size limits".into());
        }
        encode_string(&node.kind, output)?;
        encode_cint(node.properties.len(), output)?;
        let mut properties = node.properties.iter().collect::<Vec<_>>();
        properties.sort_by(|left, right| left.0.cmp(right.0));
        for (key, value) in properties {
            encode_string(key, output)?;
            encode_variant(value, output)?;
        }
        encode_cint(node.children.len(), output)?;
        for child in &node.children {
            encode_node(child, output, depth + 1)?;
        }
        Ok(())
    }
    fn plugin_data(state: JuceNode) -> Result<serde_json::Value, String> {
        let mut bytes = Vec::new();
        encode_node(&state, &mut bytes, 0)?;
        Ok(serde_json::Value::Array(
            bytes.into_iter().map(serde_json::Value::from).collect(),
        ))
    }

    let mut tempo_events = vec![(0_i32, project.bpm)];
    tempo_events.extend(project.tempos.iter().map(|(&tick, &bpm)| (tick, bpm)));
    tempo_events.sort_by_key(|(tick, _)| *tick);
    tempo_events.dedup_by_key(|(tick, _)| *tick);
    let tempo_children = tempo_events
        .into_iter()
        .map(|(tick, bpm)| {
            property_node(
                "Tempo",
                vec![
                    ("Clock", serde_json::Value::from(i64::from(tick) * 2)),
                    ("Tempo", serde_json::json!(bpm)),
                ],
                Vec::new(),
            )
        })
        .collect();
    let master_state = property_node(
        "PluginState",
        Vec::new(),
        vec![property_node(
            "Song",
            Vec::new(),
            vec![property_node("Tempo", Vec::new(), tempo_children)],
        )],
    );
    let mut tracks = vec![property_node(
        "Track",
        vec![
            ("Type", serde_json::Value::from(0)),
            ("Name", serde_json::Value::from("Tempo")),
            ("PluginData", plugin_data(master_state)?),
        ],
        Vec::new(),
    )];
    let mut vocal_track_count = 0;
    for track in &project.tracks {
        let mut normalized_track = track.clone();
        normalized_track.voice_parts.clear();
        normalized_track.audio_parts.clear();
        if normalized_track != Track::new(track.name.clone(), Vec::new())
            || !track.audio_parts.is_empty()
        {
            return Err(format!(
                "TSSln cannot represent engine, singer, mix, or audio settings on track '{}'",
                track.name
            ));
        }
        let mut notes = Vec::new();
        for part in &track.voice_parts {
            if part.position < 0 {
                return Err(format!(
                    "TSSln cannot represent negative part position in '{}'",
                    part.name
                ));
            }
            if part.duration != 0 || !part.curves.is_empty() || !part.masked_curves.is_empty() {
                return Err(format!(
                    "TSSln cannot represent fixed duration or curves in part '{}'",
                    part.name
                ));
            }
            for note in &part.notes {
                if note.position < 0 || note.duration <= 0 || !(0..=131).contains(&note.tone) {
                    return Err("TSSln requires non-negative note positions, positive durations, and MIDI keys 0–131".into());
                }
                if note
                    .lyric
                    .chars()
                    .any(|character| matches!(character, '[' | ']'))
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
                        "TSSln cannot represent bracketed lyrics or pitch/phoneme settings on note '{}'",
                        note.lyric
                    ));
                }
                let clock =
                    i64::from(part.position.checked_add(note.position).ok_or_else(|| {
                        "TSSln note position exceeds the supported range".to_owned()
                    })?) * 2;
                let duration = i64::from(note.duration) * 2;
                let octave = note.tone.div_euclid(12) - 1;
                let step = note.tone.rem_euclid(12);
                notes.push(property_node(
                    "Note",
                    vec![
                        ("Clock", serde_json::Value::from(clock)),
                        ("Duration", serde_json::Value::from(duration)),
                        ("PitchOctave", serde_json::Value::from(octave)),
                        ("PitchStep", serde_json::Value::from(step)),
                        ("Lyric", serde_json::Value::from(note.lyric.clone())),
                    ],
                    Vec::new(),
                ));
            }
        }
        if notes.is_empty() {
            continue;
        }
        if track.name.contains('\0') {
            return Err("TSSln track names cannot contain NUL characters".into());
        }
        let state = property_node(
            "PluginState",
            Vec::new(),
            vec![property_node(
                "Song",
                Vec::new(),
                vec![property_node("Score", Vec::new(), notes)],
            )],
        );
        tracks.push(property_node(
            "Track",
            vec![
                ("Type", serde_json::Value::from(0)),
                ("Name", serde_json::Value::from(track.name.clone())),
                ("PluginData", plugin_data(state)?),
            ],
            Vec::new(),
        ));
        vocal_track_count += 1;
    }
    if vocal_track_count == 0 {
        return Err("Project contains no notes to export as TSSln".into());
    }
    let root = property_node(
        "TSSolution",
        Vec::new(),
        vec![property_node("Tracks", Vec::new(), tracks)],
    );
    let mut output = Vec::new();
    encode_node(&root, &mut output, 0)?;
    Ok(output)
}

pub(super) fn parse_tssln(bytes: &[u8]) -> Result<Project, String> {
    fn find<'a>(node: &'a JuceNode, kind: &str) -> Option<&'a JuceNode> {
        if node.kind == kind {
            return Some(node);
        }
        node.children.iter().find_map(|child| find(child, kind))
    }
    fn children<'a>(node: Option<&'a JuceNode>, kind: &str) -> impl Iterator<Item = &'a JuceNode> {
        node.into_iter()
            .flat_map(|node| node.children.iter())
            .filter(move |child| child.kind == kind)
    }
    fn number(node: &JuceNode, key: &str) -> f64 {
        node.properties
            .get(key)
            .and_then(|value| value.as_f64().or_else(|| value.as_str()?.parse().ok()))
            .unwrap_or(0.)
    }
    let mut reader = JuceReader { bytes, offset: 0 };
    let mut root = reader.node(0)?;
    if root.kind.starts_with("VST") {
        let start = 48.min(bytes.len());
        reader = JuceReader {
            bytes: &bytes[start..],
            offset: 0,
        };
        root = reader.node(0)?;
    }
    if root.kind != "TSSolution" {
        return Err("Not a VoiSona .tssln project".into());
    }
    let tracks_node = root.children.iter().find(|node| node.kind == "Tracks");
    let song_track = tracks_node
        .into_iter()
        .flat_map(|node| node.children.iter())
        .find(|node| number(node, "Type") == 0.)
        .ok_or("VoiSona project has no song track")?;
    let plugin = song_track
        .properties
        .get("PluginData")
        .and_then(serde_json::Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(|value| value.as_u64().map(|value| value as u8))
                .collect::<Vec<_>>()
        })
        .ok_or("VoiSona song track has no plugin data")?;
    let mut plugin_reader = JuceReader {
        bytes: &plugin,
        offset: 0,
    };
    let mut state = plugin_reader.node(0)?;
    if state.kind.starts_with("VST") {
        plugin_reader = JuceReader {
            bytes: plugin.get(48..).ok_or("Invalid VoiSona plugin data")?,
            offset: 0,
        };
        state = plugin_reader.node(0)?;
    }
    let song = find(&state, "Song").ok_or("VoiSona song data is missing")?;
    let tempo_node = song.children.iter().find(|node| node.kind == "Tempo");
    let mut project = Project {
        tracks: Vec::new(),
        ..Project::default()
    };
    let mut tempos = children(tempo_node, "Tempo")
        .map(|event| (number(event, "Clock") / 2., number(event, "Tempo")))
        .filter(|(_, bpm)| *bpm > 0.)
        .collect::<Vec<_>>();
    tempos.sort_by(|a, b| a.0.total_cmp(&b.0));
    if let Some((_, bpm)) = tempos.first() {
        project.set_tempo(0, *bpm);
    }
    for (tick, bpm) in tempos.into_iter().skip(1) {
        project.set_tempo(tick.round().clamp(1., i32::MAX as f64) as i32, bpm);
    }
    let tracks = tracks_node
        .into_iter()
        .flat_map(|node| node.children.iter())
        .filter(|node| number(node, "Type") == 0.)
        .collect::<Vec<_>>();
    for (index, track) in tracks.iter().enumerate() {
        let Some(plugin_data) = track
            .properties
            .get("PluginData")
            .and_then(serde_json::Value::as_array)
        else {
            continue;
        };
        let data = plugin_data
            .iter()
            .filter_map(|value| value.as_u64().map(|value| value as u8))
            .collect::<Vec<_>>();
        let mut plugin_reader = JuceReader {
            bytes: &data,
            offset: 0,
        };
        let state = if let Ok(mut state) = plugin_reader.node(0) {
            if state.kind.starts_with("VST") {
                let mut nested = JuceReader {
                    bytes: data.get(48..).unwrap_or_default(),
                    offset: 0,
                };
                nested.node(0).unwrap_or_else(|_| {
                    state.kind.clear();
                    state
                })
            } else {
                state
            }
        } else {
            continue;
        };
        let Some(song) = find(&state, "Song") else {
            continue;
        };
        let score = song.children.iter().find(|node| node.kind == "Score");
        let mut notes = Vec::new();
        for source in children(score, "Note") {
            let start = number(source, "Clock") / 2.;
            let duration = number(source, "Duration") / 2.;
            let pitch = number(source, "PitchOctave") * 12. + number(source, "PitchStep") + 12.;
            if start >= 0. && duration > 0. && (0. ..=131.).contains(&pitch) {
                let lyric = source
                    .properties
                    .get("Lyric")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .replace(|character: char| character == '[' || character == ']', "");
                notes.push(Note::new(
                    start.round() as i32,
                    duration.round() as i32,
                    pitch.round() as i32,
                    lyric,
                ));
            }
        }
        if !notes.is_empty() {
            project.tracks.push(Track::new(
                track
                    .properties
                    .get("Name")
                    .and_then(serde_json::Value::as_str)
                    .filter(|name| !name.is_empty())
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
        return Err("VoiSona project contains no supported notes".into());
    }
    project.name = "VoiSona Import".into();
    project.validate();
    Ok(project)
}

pub(super) fn decode_vspx(bytes: &[u8]) -> Result<String, String> {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Ok(text.trim_start_matches('\u{feff}').to_owned());
    }
    Ok(encoding_rs::SHIFT_JIS.decode(bytes).0.into_owned())
}

pub(crate) fn export_vspx(project: &Project) -> Result<Vec<u8>, String> {
    if project.metronome
        || !project.expression_graphs.is_empty()
        || !project.default_expression_graphs.is_empty()
        || project.expression_descriptors != Project::default().expression_descriptors
    {
        return Err(
            "VSPX cannot represent the metronome, custom expressions, or expression graphs".into(),
        );
    }
    if project.time_signature_numerator != 4
        || project.time_signature_denominator != 4
        || !project.meters.is_empty()
    {
        return Err(
            "VSPX importer does not preserve time signatures; export is limited to unchanged 4/4"
                .into(),
        );
    }
    if !project.bpm.is_finite()
        || project.bpm <= 0.
        || project
            .tempos
            .values()
            .any(|bpm| !bpm.is_finite() || *bpm <= 0.)
        || project.tempos.keys().any(|tick| *tick < 0)
    {
        return Err(
            "VSPX tempo values must be finite and positive, with changes at or after project start"
                .into(),
        );
    }
    let mut output = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Vocaloid><Project><Resolution>1920</Resolution>",
    );
    output.push_str(&format!(
        "<Tempo><pos>0</pos><bpm>{}</bpm></Tempo>",
        project.bpm
    ));
    for (&tick, &bpm) in &project.tempos {
        if tick > 0 {
            output.push_str(&format!(
                "<Tempo><pos>{}</pos><bpm>{}</bpm></Tempo>",
                i64::from(tick) * 4,
                bpm
            ));
        }
    }
    let mut exported_tracks = 0;
    for track in &project.tracks {
        let mut normalized_track = track.clone();
        normalized_track.voice_parts.clear();
        normalized_track.audio_parts.clear();
        if normalized_track != Track::new(track.name.clone(), Vec::new())
            || !track.audio_parts.is_empty()
        {
            return Err(format!(
                "VSPX cannot represent engine, singer, mix, or audio settings on track '{}'",
                track.name
            ));
        }
        let mut notes = Vec::new();
        for part in &track.voice_parts {
            if part.position < 0 {
                return Err(format!(
                    "VSPX cannot represent negative part position in '{}'",
                    part.name
                ));
            }
            if part.duration != 0 || !part.curves.is_empty() || !part.masked_curves.is_empty() {
                return Err(format!(
                    "VSPX cannot represent fixed duration or curves in part '{}'",
                    part.name
                ));
            }
            for note in &part.notes {
                if note.position < 0 || note.duration <= 0 || !(0..=131).contains(&note.tone) {
                    return Err("VSPX requires non-negative note positions, positive durations, and MIDI keys 0–131".into());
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
                        "VSPX cannot represent pitch or phoneme settings on note '{}'",
                        note.lyric
                    ));
                }
                let start = part
                    .position
                    .checked_add(note.position)
                    .ok_or_else(|| "VSPX note position exceeds the supported range".to_owned())?;
                let end = start
                    .checked_add(note.duration)
                    .ok_or_else(|| "VSPX note end exceeds the supported range".to_owned())?;
                notes.push((start, end, note));
            }
        }
        notes.sort_by_key(|(start, end, _)| (*start, *end));
        if notes.windows(2).any(|pair| pair[1].0 < pair[0].1) {
            return Err(format!(
                "VSPX cannot represent overlapping notes on track '{}'",
                track.name
            ));
        }
        if notes.is_empty() {
            continue;
        }
        output.push_str("<NoteTrack><Name>");
        output.push_str(&escape_vspx_xml(&track.name));
        output.push_str("</Name>");
        for (start, end, note) in notes {
            let pitch = vspx_pitch_name(note.tone);
            output.push_str(&format!(
                "<Note><pitch>{pitch}</pitch><pos>{}</pos><duration>{}</duration><lyric>{}</lyric></Note>",
                i64::from(start) * 4,
                i64::from(end - start) * 4,
                escape_vspx_xml(&note.lyric)
            ));
        }
        output.push_str("</NoteTrack>");
        exported_tracks += 1;
    }
    if exported_tracks == 0 {
        return Err("Project contains no notes to export as VSPX".into());
    }
    output.push_str("</Project></Vocaloid>");
    Ok(output.into_bytes())
}

fn escape_vspx_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn vspx_pitch_name(tone: i32) -> String {
    let pitch_class = tone.rem_euclid(12);
    let step = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ][pitch_class as usize];
    format!("{step}{}", tone.div_euclid(12) - 1)
}

pub(super) fn parse_vspx(xml_text: &str) -> Result<Project, String> {
    fn children<'a>(node: &'a XmlNode, name: &str) -> impl Iterator<Item = &'a XmlNode> {
        node.children.iter().filter(move |child| child.name == name)
    }
    fn text<'a>(node: &'a XmlNode, name: &str) -> Option<&'a str> {
        node.child_text(name)
    }
    fn number(node: &XmlNode, name: &str, default: f64) -> f64 {
        text(node, name)
            .and_then(|value| value.parse().ok())
            .filter(|value: &f64| value.is_finite())
            .unwrap_or(default)
    }
    fn pitch(value: &str) -> Option<i32> {
        let value = value.trim();
        let mut chars = value.chars();
        let letter = chars.next()?.to_ascii_uppercase();
        let base = match letter {
            'C' => 0,
            'D' => 2,
            'E' => 4,
            'F' => 5,
            'G' => 7,
            'A' => 9,
            'B' => 11,
            _ => return None,
        };
        let rest = chars.as_str();
        let (accidental, octave) =
            if let Some(rest) = rest.strip_prefix('#').or_else(|| rest.strip_prefix('♯')) {
                (1, rest)
            } else if let Some(rest) = rest.strip_prefix('b').or_else(|| rest.strip_prefix('♭')) {
                (-1, rest)
            } else {
                (0, rest)
            };
        Some((octave.parse::<i32>().ok()? + 1) * 12 + base + accidental)
    }
    let root = parse_xml_tree(xml_text)?;
    let project_node = root
        .children
        .iter()
        .find(|child| child.name == "Project")
        .ok_or("Project not found in .vspx file")?;
    let ppq = number(project_node, "Resolution", 1920.).max(1.);
    let scale = 480. / ppq;
    let mut tempo_events = children(project_node, "Tempo")
        .map(|tempo| (number(tempo, "pos", 0.) * scale, number(tempo, "bpm", 120.)))
        .filter(|(_, bpm)| *bpm > 0.)
        .collect::<Vec<_>>();
    tempo_events.sort_by(|a, b| a.0.total_cmp(&b.0));
    if tempo_events.is_empty() {
        tempo_events.push((0., 120.));
    }
    let mut project = Project {
        tracks: Vec::new(),
        ..Project::default()
    };
    if tempo_events[0].0 > 0. {
        project.set_tempo(0, tempo_events[0].1);
    }
    for (tick, bpm) in &tempo_events {
        project.set_tempo(tick.round().max(0.) as i32, *bpm);
    }
    let axis = project.axis();
    for (index, track) in children(project_node, "NoteTrack").enumerate() {
        let mut source_notes = Vec::new();
        for source in children(track, "Note") {
            let Some(key) = text(source, "pitch").and_then(pitch) else {
                continue;
            };
            let start = number(source, "pos", -1.) * scale;
            let duration = number(source, "duration", 0.) * scale;
            if start >= 0. && duration > 0. {
                source_notes.push((
                    start.round() as i32,
                    (start + duration).round() as i32,
                    key,
                    text(source, "lyric").unwrap_or("").to_owned(),
                ));
            }
        }
        source_notes.sort_by_key(|note| note.0);
        let mut notes = Vec::new();
        for note_index in 0..source_notes.len() {
            let (start, mut end, key, lyric) = source_notes[note_index].clone();
            if let Some(next) = source_notes.get(note_index + 1) {
                end = end.min(next.0);
            }
            if end > start {
                notes.push(Note::new(start, end - start, key, lyric));
            }
        }
        if !notes.is_empty() {
            let name = text(track, "Name")
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Track {}", index + 1));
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
        return Err("VSPX file contains no supported musical notes".into());
    }
    project.name = "Vocaloid Import".into();
    let _ = axis;
    project.validate();
    Ok(project)
}
