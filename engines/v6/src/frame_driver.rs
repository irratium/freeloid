//! Frame driver: gains, amp/expression ramps, silence gating, breath
//! harmonics and final harmonic/noise mixing.

use crate::types::{V6Note, V6Phoneme};
use crate::util::{lerp, round_away_f64};

pub const HOP: usize = 160;
pub const LATENCY: i32 = 9;
const AIR_MAX: f32 = 1.5873016;

fn frame_of(seconds: f64) -> i32 {
    round_away_f64(seconds * 200.0) as i32
}

pub fn noise_gain(v: f32) -> f32 {
    let db = if v <= 1.0f32 {
        if v <= 0.0f32 {
            v * 24.0f32
        } else {
            v * 12.0f32
        }
    } else {
        12.0f32 - (v - 1.0f32) * 6.0f32 / (AIR_MAX - 1.0f32)
    };
    10.0f32.powf(db * 0.05f32)
}

pub fn harmonic_gain(v: f32) -> f32 {
    let knee = AIR_MAX * 0.95f32;
    if v < knee {
        return 10.0f32.powf((((v - 1.0f32) * -12.0f32 / (knee - 1.0f32)).min(0.0f32)) * 0.05f32);
    }
    (AIR_MAX - v) * 10.0f32.powf(-0.6f32) / (AIR_MAX - knee)
}

pub fn dynamics_gain(dynamics: i32, offset_db: f32) -> f32 {
    let mut db = offset_db.clamp(-24.0f32, 24.0f32);
    if dynamics < 64 {
        db = ((dynamics as f32 * 0.015625f32).log10() * 14.8f32 - 0.0778f32 + db) / 20.0f32;
    } else if dynamics == 64 {
        db /= 20.0f32;
    } else {
        db = ((dynamics - 64) as f32 / 63.0f32 * 7.6542f32 + db) / 20.0f32;
    }
    10.0f32.powf(db)
}

pub fn bipolar(value: i32, min: i32, max: i32) -> f32 {
    let v = value.clamp(min, max);
    if v < 1 {
        v as f32 * 0.015625f32
    } else {
        v as f32 / 63.0f32
    }
}

#[derive(Clone, Copy, Debug)]
pub struct AmplitudeSpan {
    pub first: i32,
    pub last: i32,
    pub whole: f32,
    pub start: f32,
    pub end: f32,
}

pub fn amplitude_spans(notes: &[V6Note], timed: &[V6Phoneme]) -> Vec<AmplitudeSpan> {
    let mut spans = Vec::new();
    for (i, note) in notes.iter().enumerate() {
        if note.rest() {
            continue;
        }
        let mut first: Option<&V6Phoneme> = None;
        let mut last: Option<&V6Phoneme> = None;
        for p in timed {
            if p.note != i as i32 {
                continue;
            }
            if first.is_none() {
                first = Some(p);
            }
            last = Some(p);
        }
        let first = first.expect("note has timed phonemes");
        let last = last.expect("note has timed phonemes");
        let e = &note.expression;
        spans.push(AmplitudeSpan {
            first: frame_of(first.start),
            last: frame_of(last.end),
            whole: e.amplitude_whole,
            start: e.amplitude_start,
            end: e.amplitude_end,
        });
    }
    spans
}

pub fn expression_ramps(spans: &[AmplitudeSpan], frames: i32) -> Vec<f32> {
    let mut ramps = vec![0.0f32; frames as usize];
    for span in spans {
        let first = span.first.clamp(0, frames - 1);
        let end = span.last.clamp(0, frames - 1);
        let whole = (span.whole - 0.5f32) * 2.0f32;
        let start = (span.start - 0.5f32) * 2.0f32;
        let finish = (span.end - 0.5f32) * 2.0f32;
        let half = (end - first) / 2;
        let mid = first + half;
        for f in first..end {
            let v = if f < mid {
                lerp(start, whole, (f - mid + half) as f32 / half as f32)
            } else {
                lerp(whole, finish, (f - mid) as f32 / (end - mid) as f32)
            };
            ramps[f as usize] = v.clamp(-1.0f32, 1.0f32);
        }
    }
    ramps
}

pub fn control(expression: i32, k: i32, ramp: f32) -> f32 {
    let mut x = (expression - 50) as f32 / 50.0f32;
    if ramp != 0.0f32 {
        x = (ramp + x).clamp(-1.0f32, 1.0f32);
    }
    let kk = k as f32 / 3000.0f32;
    (x - kk * x * x + kk).clamp(-1.0f32, 1.0f32)
}

pub fn gate(timed: &[V6Phoneme], frames: i32, breaths: bool, exhalation: i32) -> Vec<f32> {
    let silent = |p: &V6Phoneme| p.name == "sil" || (!breaths && p.name == "br");
    let mut gate = vec![1.0f32; frames.max(0) as usize];
    let count = timed.len() as i32;
    let mut first = 0i32;
    while first < count {
        if !silent(&timed[first as usize]) {
            first += 1;
            continue;
        }
        let mut last = first;
        while last + 1 < count && silent(&timed[(last + 1) as usize]) {
            last += 1;
        }
        let s = frame_of(timed[first as usize].start);
        let e = frame_of(timed[last as usize].end);
        let followed = last < count - 1 && !(breaths && timed[(last + 1) as usize].name == "br");
        if e - s > 13 {
            let mut f = s.max(0);
            while f < e && f < frames {
                let index = f as usize;
                if f < s + 8 {
                    if first == 0 {
                        gate[index] = 0.0;
                    } else if f > s + 2 {
                        gate[index] = 1.0f32 - (f - s - 2) as f32 / 6.0f32;
                    }
                } else if !followed || f < e - 7 {
                    gate[index] = 0.0;
                } else if f < e - 3 {
                    gate[index] = (f - (e - 7)) as f32 * 0.25f32;
                }
                f += 1;
            }
        }
        first = last + 1;
    }
    if breaths {
        let db = (exhalation - 5) as f32 * 4.8f32;
        for p in timed {
            if p.name != "br" {
                continue;
            }
            let s = frame_of(p.start);
            let e = frame_of(p.end);
            let mut f = s.max(0);
            while f < e && f < frames {
                let k = if f < s + 12 {
                    f - s
                } else if f < e - 13 {
                    12
                } else {
                    e - f - 1
                };
                gate[f as usize] = 10.0f32.powf(k as f32 / 12.0f32 * db / 20.0f32);
                f += 1;
            }
        }
    }
    gate
}

pub fn breath_harmonics(timed: &[V6Phoneme], frames: i32) -> Vec<f32> {
    let mut gain = vec![1.0f32; frames.max(0) as usize];
    for p in timed {
        if p.name != "br" {
            continue;
        }
        let s = frame_of(p.start);
        let e = frame_of(p.end);
        let half = (e - s).clamp(2, 12) / 2;
        let mut f = s.max(0);
        while f < e && f < frames {
            let k = if f < s + half {
                f - s
            } else if f > e - half {
                e - f
            } else {
                -1
            };
            gain[f as usize] = if k < 0 {
                0.0
            } else {
                10.0f32.powf(((k as f64 * -120.0 / half as f64) as f32) * 0.05f32)
            };
            f += 1;
        }
    }
    gain
}

/// Mixes harmonic and noise channels with per-frame interpolation of gains.
pub fn mix<A, D, G, H>(
    ch0: &[f32],
    ch1: &[f32],
    frames: i32,
    air: A,
    dynamics: D,
    gate_fn: G,
    harmonics: H,
) -> Vec<f32>
where
    A: Fn(i32) -> f32,
    D: Fn(i32) -> f32,
    G: Fn(i32) -> f32,
    H: Fn(i32) -> f32,
{
    let mut output = vec![0.0f32; frames as usize * HOP];
    let calls = ch0.len() / HOP;
    let mut prev_h = 0.0f32;
    let mut prev_n = 0.0f32;
    let mut prev_d = 0.0f32;
    let mut prev_g = 0.0f32;
    for c in 0..calls {
        let clamped = (c as i32 - LATENCY).clamp(0, frames - 1);
        let v = air(clamped);
        let h = harmonic_gain(v) * harmonics(clamped);
        let n = noise_gain(v);
        let d = dynamics(clamped);
        let g = gate_fn(clamped);
        for i in 0..HOP {
            let idx = HOP as i64 * c as i64 - LATENCY as i64 * HOP as i64 + i as i64;
            if idx < 0 || idx >= output.len() as i64 {
                continue;
            }
            let t = i as f32 / HOP as f32;
            let hg = if prev_h != h { lerp(prev_h, h, t) } else { h };
            let ng = if prev_n != n { lerp(prev_n, n, t) } else { n };
            let mut y = hg * ch0[c * HOP + i] + ng * ch1[c * HOP + i];
            let dg = if prev_d != d { lerp(prev_d, d, t) } else { d };
            if dg != 1.0f32 {
                y *= dg;
            }
            let gg = if prev_g != g { lerp(prev_g, g, t) } else { g };
            if gg != 1.0f32 {
                y *= gg;
            }
            output[idx as usize] = y;
        }
        prev_h = h;
        prev_n = n;
        prev_d = d;
        prev_g = g;
    }
    output
}
