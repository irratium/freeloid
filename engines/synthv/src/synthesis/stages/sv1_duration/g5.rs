//! Newer SV1 duration program (`_pdcnv0`..`_pdcnv2`): per-phone categorical
//! features, optional style and language conditioning, then a sigmoid scalar
//! head normalized per note with learned consonant limits.

use std::ops::Range;

use super::{Sv1DurationResult, frontend};
use crate::synthesis::{
    inference::{ModelRuntime, Sequence},
    stages::duration::{
        DurationPrediction, DurationRecord, DurationResult, PhoneDuration, PhoneFeatures,
    },
    voice::{
        PhoneSet, PreparedModule, PreparedTree, Result, VoiceError, embedded::types,
        resolve_explicit,
    },
};

pub(super) struct Program {
    modules: Vec<usize>,
    format_children: Vec<usize>,
    width: usize,
}

impl Program {
    pub fn prepare(tree: &PreparedTree) -> Result<Self> {
        let root = tree.node(tree.root_index())?;
        if root.type_id != types::DURATION_TYPE_ID {
            return Err(VoiceError::new("Not an SV1 duration model"));
        }
        let version = root
            .children
            .len()
            .checked_sub(2)
            .filter(|value| *value <= 2)
            .ok_or_else(|| VoiceError::new("Unsupported SV1 duration model layout"))?;
        let format = root.children[0];
        let format_node = tree.node(format)?;
        if format_node.type_id != types::DURATION_FRONTEND_TYPE_ID
            || !matches!(format_node.children.len(), 5 | 6)
        {
            return Err(VoiceError::new("Unsupported SV1 duration formatter layout"));
        }
        let payload = tree.payload(format)?;
        if payload.len() < 4 {
            return Err(VoiceError::new(
                "SV1 duration formatter configuration is truncated",
            ));
        }
        let width = u32::from_le_bytes(payload[..4].try_into().unwrap()) as usize;
        if width < 4 {
            return Err(VoiceError::new("SV1 duration feature width is too small"));
        }
        let fields = &format_node.children;
        let (inventories, operators) = fields.split_at(fields.len() - 4);
        match inventories {
            [single] => {
                phone_set(tree, *single)?;
            }
            [list, unified] => {
                for &child in &tree.node(*list)?.children {
                    phone_set(tree, child)?;
                }
                phone_set(tree, *unified)?;
            }
            _ => return Err(VoiceError::new("SV1 duration phone inventories are invalid")),
        }
        let input_normalizer = tree.range_normalizer(operators[0])?;
        let output_normalizer = tree.range_normalizer(operators[1])?;
        if input_normalizer.channels() != width || output_normalizer.channels() != 1 {
            return Err(VoiceError::new(
                "SV1 duration normalizer widths differ from the formatter",
            ));
        }
        let minimum = tree
            .tensor(operators[2])?
            .vector()
            .ok_or_else(|| VoiceError::new("SV1 duration minimum limits are not a vector"))?;
        let maximum = tree
            .tensor(operators[3])?
            .vector()
            .ok_or_else(|| VoiceError::new("SV1 duration maximum limits are not a vector"))?;
        if minimum.is_empty() || minimum.len() != maximum.len() || maximum.len() != width - 3 {
            return Err(VoiceError::new(
                "SV1 duration consonant limits differ from the formatter",
            ));
        }
        if let Some(&style) = root.children.get(2) {
            let values = tree
                .tensor(style)?
                .vector()
                .ok_or_else(|| VoiceError::new("SV1 duration style is not a vector"))?;
            if values.is_empty() {
                return Err(VoiceError::new("SV1 duration style is empty"));
            }
        }
        if let Some(&language) = root.children.get(3)
            && !matches!(tree.node(language)?.module, PreparedModule::Embedding(_))
        {
            return Err(VoiceError::new(
                "SV1 duration language conditioning is not an embedding",
            ));
        }
        if !matches!(version, 0..=2) || root.children.get(1).is_none() {
            return Err(VoiceError::new("SV1 duration model has no scalar network"));
        }
        Ok(Self {
            modules: root.children.clone(),
            format_children: fields.clone(),
            width,
        })
    }
}

fn phone_set(tree: &PreparedTree, index: usize) -> Result<&PhoneSet> {
    match &tree.node(index)?.module {
        PreparedModule::PhoneSet(set) => Ok(set),
        _ => Err(VoiceError::new("SV1 duration inventory is not a phone set")),
    }
}

pub(super) fn predict(
    tree: &PreparedTree,
    program: &Program,
    records: &[DurationRecord],
) -> Result<Sv1DurationResult> {
    let fields = &program.format_children;
    let (inventories, operators) = fields.split_at(fields.len() - 4);
    let (languages, unified): (Vec<&PhoneSet>, &PhoneSet) = match inventories {
        [single] => {
            let table = phone_set(tree, *single)?;
            (vec![table], table)
        }
        [list, unified] => {
            let languages = tree
                .node(*list)?
                .children
                .iter()
                .map(|&child| phone_set(tree, child))
                .collect::<Result<Vec<_>>>()?;
            (languages, phone_set(tree, *unified)?)
        }
        _ => return Err(VoiceError::new("SV1 duration phone inventories are invalid")),
    };
    let first_limit = tree
        .tensor(operators[2])?
        .vector()
        .ok_or_else(|| VoiceError::new("SV1 duration limit vector is missing"))?;
    let second_limit = tree
        .tensor(operators[3])?
        .vector()
        .ok_or_else(|| VoiceError::new("SV1 duration limit vector is missing"))?;
    let forward_invalid = first_limit
        .iter()
        .zip(second_limit)
        .filter(|(low, high)| !(**low <= **high))
        .count();
    let reverse_invalid = first_limit
        .iter()
        .zip(second_limit)
        .filter(|(high, low)| !(**low <= **high))
        .count();
    let (minimum, maximum) = if reverse_invalid < forward_invalid {
        (second_limit, first_limit)
    } else {
        (first_limit, second_limit)
    };
    let width = program.width;
    let phone_count: usize = records.iter().map(|record| record.phones.len()).sum();
    let capacity = width
        .checked_mul(phone_count)
        .filter(|count| *count <= 32_000_000)
        .ok_or_else(|| VoiceError::new("SV1 duration feature storage exceeds its bound"))?;
    let mut input = vec![0.0_f32; capacity];
    let mut language_ids = Vec::with_capacity(phone_count);
    let mut bounds = Vec::with_capacity(phone_count);
    let mut packets: Vec<(Range<usize>, f32)> = Vec::with_capacity(records.len());
    let mut phones = Vec::with_capacity(phone_count);
    let mut record_seconds = Vec::with_capacity(records.len());
    let mut start = 0_usize;
    for (record_index, record) in records.iter().enumerate() {
        let (_, seconds) = frontend::timing(record)?;
        let count = record.phones.len();
        if count == 0 {
            return Err(VoiceError::new("SV1 duration empty phone packet"));
        }
        let duration = seconds as f32;
        if !duration.is_finite() {
            return Err(VoiceError::new("SV1 duration record interval is invalid"));
        }
        for (phone_index, phone) in record.phones.iter().enumerate() {
            if phone.attributes.left_offset.is_some() {
                return Err(VoiceError::new(
                    "SV1 synthesis does not yet support phoneme onset offsets",
                ));
            }
            if phone.attributes.strength.is_some_and(|value| value != 0.0) {
                return Err(VoiceError::new(
                    "SV1 synthesis does not yet support phoneme strength controls",
                ));
            }
            let resolved =
                resolve_explicit(&languages, unified, &phone.language, &phone.token)?;
            let id = resolved.unified_phone_index;
            if id >= width - 3 {
                return Err(VoiceError::new("SV1 duration phoneme index exceeds width"));
            }
            let flat = start + phone_index;
            let row = &mut input[flat * width..(flat + 1) * width];
            row[id] = 1.0;
            row[width - 3] = phone_index as f32 / (count - 1).max(1) as f32;
            row[width - 2] = count as f32;
            row[width - 1] = (duration + 0.01).ln();
            let limit = if matches!(
                resolved.source_class,
                Some("vowel" | "diphthong" | "silence")
            ) {
                None
            } else {
                let low = *minimum
                    .get(id)
                    .ok_or_else(|| VoiceError::new("SV1 duration minimum phone limit is missing"))?;
                let high = *maximum
                    .get(id)
                    .ok_or_else(|| VoiceError::new("SV1 duration maximum phone limit is missing"))?;
                if !low.is_finite() || !high.is_finite() || low > high {
                    return Err(VoiceError::new(
                        "SV1 duration consonant limits are invalid",
                    ));
                }
                Some((low, high))
            };
            bounds.push(limit);
            language_ids.push(resolved.language_index as f32);
            phones.push(PhoneFeatures {
                unified_phone_index: id,
                language_index: resolved.language_index,
                left_index: phone_index,
                right_index: count - phone_index - 1,
                pitch: record.note.pitch + record.pitch_offset,
                duration: (duration + 0.01).ln(),
                record_index,
                used_silence_fallback: resolved.used_silence_fallback,
            });
        }
        packets.push((start..start + count, duration));
        record_seconds.push(seconds);
        start += count;
    }
    let mut normalized = vec![0.0_f32; input.len()];
    tree.range_normalizer(operators[0])?.normalize_native(&input, &mut normalized, true)
        .map_err(|error| VoiceError::new(error.to_string()))?;
    let mut normalized = Sequence::new(start, width, normalized)?;
    let mut runtime = ModelRuntime::new(tree);
    if let Some(&style) = program.modules.get(2) {
        let vector = tree
            .tensor(style)?
            .vector()
            .ok_or_else(|| VoiceError::new("SV1 duration style is not a vector"))?;
        let repeated = Sequence::new(start, vector.len(), vector.repeat(start))?;
        normalized = Sequence::concat_channels(&[&normalized, &repeated])?;
    }
    if let Some(&language) = program.modules.get(3) {
        let ids = Sequence::new(start, 1, language_ids)?;
        let embedding = runtime.execute(language, &ids, true)?;
        if embedding.frames != start {
            return Err(VoiceError::new(
                "SV1 duration language embedding changed frame count",
            ));
        }
        normalized = Sequence::concat_channels(&[&normalized, &embedding])?;
    }
    let output = runtime.execute(program.modules[1], &normalized, true)?;
    if output.frames != start || output.channels != 1 {
        return Err(VoiceError::new("SV1 duration prediction shape is invalid"));
    }
    let scalars = output.values;
    let mut values = scalars.clone();
    let normalizer = tree.range_normalizer(operators[1])?;
    for (range, duration) in &packets {
        let row = &mut values[range.clone()];
        for value in row.iter_mut() {
            let denormalized = normalizer
                .denormalize_scalar(0, *value)
                .map_err(|error| VoiceError::new(error.to_string()))?;
            *value = denormalized.exp();
        }
        distribute(row, *duration)?;
        for (value, limit) in row.iter_mut().zip(&bounds[range.clone()]) {
            if let Some((low, high)) = *limit {
                *value = value.clamp(low, high);
            }
        }
        distribute(row, *duration)?;
    }
    let mut durations = Vec::with_capacity(start);
    for (record_index, record) in records.iter().enumerate() {
        for phone_index in 0..record.phones.len() {
            durations.push(PhoneDuration {
                record_index,
                phone_index,
                duration_seconds: f64::from(values[durations.len()]),
                frames: 0,
            });
        }
    }
    if let Some(first) = records.first() {
        let reciprocal_step = frontend::timing(first)?.0.recip();
        let mut accumulated = 0.0_f64;
        let mut previous = 0_usize;
        for phone in &mut durations {
            accumulated += phone.duration_seconds;
            let boundary = (accumulated * reciprocal_step).trunc();
            if !boundary.is_finite() || boundary < 0.0 || boundary >= f64::from(i32::MAX) {
                return Err(VoiceError::new(
                    "SV1 acoustic phone boundary exceeds its frame range",
                ));
            }
            let end = (boundary as usize).max(previous + 1);
            phone.frames = end - previous;
            previous = end;
        }
    }
    let prediction = DurationPrediction {
        phones,
        scalars,
        impulse_values: Vec::new(),
        impulse_positions: Vec::new(),
        default_impulse_values: Vec::new(),
        default_impulse_positions: Vec::new(),
    };
    let mut result = DurationResult::new(
        records,
        prediction,
        durations.clone(),
        durations,
    )?;
    result.supports_timing = false;
    result.supports_strength = false;
    Ok(Sv1DurationResult {
        result,
        record_seconds,
    })
}

fn distribute(row: &mut [f32], duration: f32) -> Result<()> {
    let total = row.iter().fold(0.0_f32, |sum, value| sum + value);
    if !total.is_finite() || total <= 0.0 {
        return Err(VoiceError::new("SV1 duration packet allocation is invalid"));
    }
    let reciprocal = total.recip();
    for value in row {
        *value = reciprocal * *value * duration;
    }
    Ok(())
}
