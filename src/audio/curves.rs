use super::*;

pub(super) fn worldline_supports_curve(abbr: &str) -> bool {
    matches!(abbr, "dyn" | "genc" | "brec" | "tenc" | "voic")
}

pub(super) fn sample_phase_graph_curve(values: &[f32], start_tick: i32, tick: i32) -> f32 {
    if values.is_empty() {
        return 0.;
    }
    let offset = tick.saturating_sub(start_tick);
    if offset <= 0 {
        return values[0];
    }
    let index = (offset / 5) as usize;
    if index >= values.len() - 1 {
        return *values.last().unwrap();
    }
    let fraction = (offset % 5) as f32 / 5.;
    values[index] + (values[index + 1] - values[index]) * fraction
}

pub(super) fn sample_phoneme_expression(anchors: &[(i32, f32)], tick: i32, mode: &str) -> f32 {
    if anchors.is_empty() {
        return 0.;
    }
    let mut xs = Vec::with_capacity(anchors.len());
    let mut ys = Vec::with_capacity(anchors.len());
    for &(x, y) in anchors {
        if xs.last() == Some(&x) {
            *ys.last_mut().unwrap() = y;
        } else {
            xs.push(x);
            ys.push(y);
        }
    }
    if tick <= xs[0] {
        return ys[0];
    }
    if tick >= *xs.last().unwrap() {
        return *ys.last().unwrap();
    }
    let right = xs.partition_point(|&x| x < tick);
    if xs[right] == tick {
        return ys[right];
    }
    let left = right - 1;
    if mode == "step" {
        return ys[left];
    }
    let span = (xs[right] - xs[left]) as f64;
    let t = (tick - xs[left]) as f64 / span;
    if mode != "cubic" || xs.len() < 3 {
        return (ys[left] as f64 + t * (ys[right] - ys[left]) as f64) as f32;
    }
    let secants = (0..xs.len() - 1)
        .map(|index| (ys[index + 1] - ys[index]) as f64 / (xs[index + 1] - xs[index]) as f64)
        .collect::<Vec<_>>();
    let mut slopes = vec![0.; xs.len()];
    slopes[0] = secants[0];
    slopes[xs.len() - 1] = *secants.last().unwrap();
    for index in 1..xs.len() - 1 {
        let before = secants[index - 1];
        let after = secants[index];
        slopes[index] = if before * after <= 0. {
            0.
        } else {
            (before + after) * 0.5
        };
    }
    for (index, secant) in secants.iter().copied().enumerate() {
        if secant == 0. {
            slopes[index] = 0.;
            slopes[index + 1] = 0.;
            continue;
        }
        let alpha = slopes[index] / secant;
        let beta = slopes[index + 1] / secant;
        let magnitude = alpha * alpha + beta * beta;
        if magnitude > 9. {
            let scale = 3. / magnitude.sqrt();
            slopes[index] = scale * alpha * secant;
            slopes[index + 1] = scale * beta * secant;
        }
    }
    let m0 = slopes[left];
    let m1 = slopes[right];
    let t2 = t * t;
    let t3 = t2 * t;
    ((2. * t3 - 3. * t2 + 1.) * ys[left] as f64
        + (t3 - 2. * t2 + t) * span * m0
        + (-2. * t3 + 3. * t2) * ys[right] as f64
        + (t3 - t2) * span * m1) as f32
}

pub(super) fn interpolate_pitch_shape(
    start: (i32, f64, PitchPointShape),
    end: (i32, f64, PitchPointShape),
    x: i32,
) -> f64 {
    let t = (x - start.0) as f64 / (end.0 - start.0).max(1) as f64;
    let t = match start.2 {
        PitchPointShape::InOut | PitchPointShape::Spline => {
            (1. - (t * std::f64::consts::PI).cos()) * 0.5
        }
        PitchPointShape::In => 1. - (t * std::f64::consts::FRAC_PI_2).cos(),
        PitchPointShape::Out => (t * std::f64::consts::FRAC_PI_2).sin(),
        PitchPointShape::Linear => t,
    };
    start.1 + (end.1 - start.1) * t
}

pub(super) fn cubic_spline_y(
    previous: (i32, f64, PitchPointShape),
    start: (i32, f64, PitchPointShape),
    end: (i32, f64, PitchPointShape),
    next: (i32, f64, PitchPointShape),
    x: i32,
) -> f64 {
    let span = (end.0 - start.0) as f64;
    let m0 = (end.1 - previous.1) * span / (end.0 - previous.0) as f64;
    let m1 = (next.1 - start.1) * span / (next.0 - start.0) as f64;
    let a = 2. * start.1 - 2. * end.1 + m0 + m1;
    let b = -3. * start.1 + 3. * end.1 - 2. * m0 - m1;
    let t = (x - start.0) as f64 / span;
    ((a * t + b) * t + m0) * t + start.1
}

pub(super) fn render_phrase_vibrato(
    vibrato: Vibrato,
    normalized_position: f32,
    duration_ms: f32,
) -> f32 {
    let start = 1. - vibrato.length / 100.;
    let fade_in = vibrato.length / 100. * vibrato.fade_in / 100.;
    let fade_out_position = 1. - vibrato.length / 100. * vibrato.fade_out / 100.;
    let fade_out = vibrato.length / 100. * vibrato.fade_out / 100.;
    let period = vibrato.period / duration_ms.max(0.001);
    let phase = (normalized_position - start) / period + vibrato.shift / 100.;
    let mut value = (phase * std::f32::consts::TAU).sin() * vibrato.depth
        + vibrato.depth / 100. * vibrato.drift;
    if normalized_position < start {
        value = 0.;
    } else if normalized_position < start + fade_in {
        value *= (normalized_position - start) / fade_in.max(0.001);
    } else if normalized_position > fade_out_position {
        value *= (1. - normalized_position) / fade_out.max(0.001);
    }
    value
}
