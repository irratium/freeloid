use super::super::PreparedRenderAcoustics;
use crate::synthesis::{
    stages::timbre::records::FrameControl,
    voice::{Result, VoiceError},
};

struct Phone {
    begin: f64,
    end: f64,
    strength: f32,
}

#[derive(Clone, Copy)]
struct Point {
    time: f64,
    value: f32,
}

pub(super) fn apply(
    acoustic: &PreparedRenderAcoustics,
    frame_seconds: f64,
    frames: usize,
    controls: &mut Option<Vec<FrameControl>>,
) -> Result<()> {
    let phrase = &acoustic.prepared.phrase;
    if !frame_seconds.is_finite()
        || frame_seconds <= 0.0
        || !phrase.start_seconds.is_finite()
        || (frames > 0 && !(phrase.start_seconds + (frames - 1) as f64 * frame_seconds).is_finite())
        || controls
            .as_ref()
            .is_some_and(|values| values.len() != frames)
    {
        return Err(VoiceError::new("Phoneme strength timeline does not match the timbre frame timeline."));
    }
    let points = prepare(acoustic)?;
    if points.iter().all(|point| point.value == 0.0) {
        return Ok(());
    }
    if controls.is_none() {
        let mut values = Vec::new();
        values
            .try_reserve_exact(frames)
            .map_err(|_| VoiceError::new("Too many phoneme strength frames."))?;
        values.resize(frames, FrameControl::default());
        *controls = Some(values);
    }
    let values = controls.as_mut().expect("allocated phoneme frame controls");
    for (index, control) in values.iter_mut().enumerate() {
        let time = phrase.start_seconds + index as f64 * frame_seconds;
        let value = sample(&points, time);
        if !value.is_finite() {
            return Err(VoiceError::new("Phoneme strength curve produced an invalid value."));
        }
        control.scalars[1] = if value < -0.01 || value >= 0.01 {
            value * 0.25
        } else {
            0.0
        };
    }
    Ok(())
}

fn prepare(acoustic: &PreparedRenderAcoustics) -> Result<Vec<Point>> {
    let phrase = &acoustic.prepared.phrase;
    let duration = &acoustic.duration;
    let mut phones = Vec::new();
    phones
        .try_reserve_exact(duration.durations.len())
        .map_err(|_| VoiceError::new("Too many phoneme strengths."))?;
    let mut predicted_begin = phrase.start_seconds;
    for (index, allocation) in duration.durations.iter().enumerate() {
        let source = phrase
            .records
            .get(allocation.record_index)
            .and_then(|record| record.phones.get(allocation.phone_index))
            .ok_or_else(|| VoiceError::new("Phoneme strength has no corresponding source note."))?;
        let predicted_end = predicted_begin + allocation.duration_seconds;
        if !predicted_begin.is_finite()
            || !predicted_end.is_finite()
            || allocation.duration_seconds < 0.0
        {
            return Err(VoiceError::new("Invalid original duration for phoneme strength."));
        }
        let begin = match source.attributes.left_offset {
            Some(offset) => {
                source
                    .source_note_onset_seconds
                    .filter(|value| value.is_finite())
                    .ok_or_else(|| VoiceError::new("Phoneme boundary is missing the original note start."))?
                    + offset
            }
            None => predicted_begin,
        };
        let is_source = source.source.is_some()
            || source.source_note_onset_seconds.is_some()
            || !matches!(source.token.as_str(), "sil" | "pau");
        predicted_begin = predicted_end;
        if !is_source {
            continue;
        }
        source.attributes.validate().map_err(VoiceError::new)?;
        let mut strength = source.attributes.strength.unwrap_or(0.0) as f32;
        if !duration.supports_strength && strength != 0.0 {
            return Err(VoiceError::new("This voice does not support phoneme strength adjustment yet."));
        }
        if let Some(activity) = source.attributes.activity {
            let predicted = duration
                .prediction
                .default_impulse_values
                .get(index)
                .copied()
                .ok_or_else(|| VoiceError::new("Phoneme strength is missing its default activity."))?;
            if !predicted.is_finite() {
                return Err(VoiceError::new("Invalid default activity for phoneme strength."));
            }
            if activity < predicted {
                strength =
                    (f64::from(strength) + ((activity + 0.1) / (predicted + 0.1)).ln()) as f32;
            }
        }
        if !begin.is_finite() || !strength.is_finite() {
            return Err(VoiceError::new("Phoneme strength contains an invalid boundary or value."));
        }
        phones.push(Phone {
            begin,
            end: predicted_end,
            strength,
        });
    }
    let count = phones
        .len()
        .checked_mul(2)
        .ok_or_else(|| VoiceError::new("Too many phoneme strength control points."))?;
    let mut points = Vec::new();
    points
        .try_reserve_exact(count)
        .map_err(|_| VoiceError::new("Too many phoneme strength control points."))?;
    for (index, phone) in phones.iter().enumerate() {
        let end = phones.get(index + 1).map_or(phone.end, |next| next.begin);
        points.push(Point {
            time: phone.begin + 0.001,
            value: phone.strength,
        });
        points.push(Point {
            time: end - 0.001,
            value: phone.strength,
        });
    }
    points.sort_by(|left, right| {
        left.time
            .total_cmp(&right.time)
            .then_with(|| left.value.total_cmp(&right.value))
    });
    Ok(points)
}

fn sample(points: &[Point], time: f64) -> f32 {
    let right = points
        .partition_point(|point| point.time < time || (point.time == time && point.value < 0.0));
    if right == 0 {
        return points.first().map_or(0.0, |point| point.value);
    }
    if right == points.len() {
        return points[right - 1].value;
    }
    let left = points[right - 1];
    let right = points[right];
    let span = right.time - left.time;
    if span <= 0.0 {
        return right.value;
    }
    (f64::from(right.value - left.value) * (time - left.time) / span + f64::from(left.value)) as f32
}
