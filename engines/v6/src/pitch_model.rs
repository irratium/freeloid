//! Pitch model: causal stack over VpitFeatures rows plus smoothing, vowel
//! adaptation and residual mixing.

use std::collections::VecDeque;

use crate::error::Result;
use crate::json::Json;
use crate::networks::CausalStack;
use crate::score_features::PERIOD;

pub(crate) const NET_KEY: &str = "20b8dac0362664a54f087204590292d1";
const CONFIG: &str = "a4ba655a061e6151f80574e6088492a0";
const LOW: &str = "205192c4ec6717232a8e5e2515841a42";
const HIGH: &str = "f98f2b4f4eab060dad241d3e4fb1c4dc";
const DERIVATIVE_WIDTH: &str = "4736d5027136dcf78ab9c95afeb80c60";

/// xorshift128 PRNG used for pitch noise and dithering.
#[derive(Clone, Debug)]
pub struct Xorshift128 {
    x: u32,
    y: u32,
    z: u32,
    w: u32,
}

impl Default for Xorshift128 {
    fn default() -> Self {
        Self {
            x: 0xa1d31f49,
            y: 0x857194d4,
            z: 0x4a82ab01,
            w: 0xe3b21af0,
        }
    }
}

impl Xorshift128 {
    pub fn next(&mut self) -> u32 {
        let t = self.x ^ (self.x << 11);
        self.x = self.y;
        self.y = self.z;
        self.z = self.w;
        self.w = self.w ^ (self.w >> 19) ^ t ^ (t >> 8);
        self.w
    }

    /// Approximate standard normal via sum of 12 uniform words.
    pub fn gauss(&mut self, mean: f64, scale: f64) -> f64 {
        let mut s = 0.0f64;
        for _ in 0..12 {
            s += self.next() as f64;
        }
        (s - 25769803770.0) * scale / 4294967295.0 + mean
    }
}

pub struct PitchStep {
    pub f0: f32,
    pub residual: f32,
}

#[inline]
fn norm(v: f32, lo: f32, hi: f32) -> f32 {
    ((v - lo) * 2.0f32 / (hi - lo) - 1.0f32).clamp(-1.0, 1.0)
}

fn derivative_taps(width: f32, period: f32) -> Vec<f32> {
    let half = (width / period) as i32 / 2;
    let n = 2 * half;
    if n + 1 < 2 {
        return vec![1.0f32];
    }
    let mut t = Vec::with_capacity((2 * half + 1) as usize);
    for k in (-half..=half).rev() {
        let kf = k as f32;
        let angle = kf * 6.2831855f32 / n as f32;
        t.push((angle.cos() * 0.46f32 + 0.54f32) * kf);
    }
    let mut sum = 0.0f32;
    for &v in &t {
        sum += v.abs();
    }
    for v in &mut t {
        *v /= sum * 2.0f32;
    }
    t
}

#[derive(Clone, Copy)]
struct BiquadCoefficients {
    b0: f32,
    b1: f32,
    a1: f32,
    a2: f32,
}

impl BiquadCoefficients {
    fn compute() -> Self {
        let k = (1.2566371f32).tan() * 2.0f32;
        let k2 = k * k;
        let den = k * 4.0f32 + k2 + 4.0f32;
        Self {
            b0: k2 / den,
            b1: (k2 + k2) / den,
            a1: -(k2 + k2 - 8.0f32) / den,
            a2: -(k2 - k * 4.0f32 + 4.0f32) / den,
        }
    }
}

struct Biquad {
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
    c: BiquadCoefficients,
}

impl Biquad {
    fn new(c: BiquadCoefficients) -> Self {
        Self {
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
            c,
        }
    }

    fn run(&mut self, x: f32) -> f32 {
        let y = self.x1 * self.c.b1
            + x * self.c.b0
            + self.c.b0 * self.x2
            + self.y1 * self.c.a1
            + self.c.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// Reproduces GCC's `__builtin_powi` expansion for a double base and integer
/// exponent (binary exponentiation with squaring).
fn powi_double(base: f64, exp: i32) -> f64 {
    base.powi(exp)
}

pub struct PitchModel {
    net: CausalStack,
    lo: f32,
    hi: f32,
    noise_scale: f32,
    speaker: i32,
    taps: Vec<f32>,
    tap_history: Vec<f32>,
    rng: Xorshift128,
    pitch_ring: VecDeque<Vec<f32>>,
    residual_ring: VecDeque<Vec<f32>>,
    smooth: [Biquad; 2],
    hp0: f32,
    hp1: f32,
    hp2: f32,
    steps: i32,
    hp_x: f32,
    hp_y: f32,
    prev: f32,
    hold: i32,
}

impl PitchModel {
    pub fn new(model: &Json, first_row: &[f32], noise: f32, speaker: i32) -> Result<Self> {
        let net = CausalStack::new(model.get_property(NET_KEY)?)?;
        let cfg = model.get_property(CONFIG)?;
        let lo = cfg.get_property(LOW)?.get_single()?;
        let hi = cfg.get_property(HIGH)?.get_single()?;
        let taps = derivative_taps(cfg.get_property(DERIVATIVE_WIDTH)?.get_single()?, PERIOD);
        let tap_history = vec![0.0f32; taps.len()];
        let t = (0.25132743f32).tan();
        let g = 1.0f32 / (t + 1.0f32);
        let hp0 = g;
        let hp1 = -g;
        let hp2 = (1.0f32 - t) * g;
        let coeff = BiquadCoefficients::compute();
        let receptive = net.receptive_field();
        let mut pitch = Self {
            net,
            lo,
            hi,
            noise_scale: noise,
            speaker,
            taps,
            tap_history,
            rng: Xorshift128::default(),
            pitch_ring: VecDeque::new(),
            residual_ring: VecDeque::new(),
            smooth: [Biquad::new(coeff), Biquad::new(coeff)],
            hp0,
            hp1,
            hp2,
            steps: 0,
            hp_x: 0.0,
            hp_y: 0.0,
            prev: 0.0,
            hold: 0,
        };
        let mut last = 0.0f32;
        for _ in 0..receptive {
            last = pitch.network_step(first_row, first_row[0], 0.0)?.0;
        }
        pitch.prev = last;
        Ok(pitch)
    }

    fn derivative(&mut self, x: f32) -> f32 {
        for i in (1..self.tap_history.len()).rev() {
            self.tap_history[i] = self.tap_history[i - 1];
        }
        self.tap_history[0] = x;
        let mut sum = 0.0f64;
        for i in 0..self.taps.len() {
            sum += self.taps[i] as f64 * self.tap_history[i] as f64;
        }
        sum as f32
    }

    fn network_step(&mut self, row: &[f32], previous: f32, noise: f32) -> Result<(f32, f32)> {
        let derived = self.derivative(previous);
        let ar = [norm(previous, self.lo, self.hi), derived.tanh() + noise];
        let mut cond = [0.0f32; 65];
        cond[..64].copy_from_slice(&row[29..93]);
        let y = self.net.step(&ar, &cond, self.speaker)?;
        let n = y.len() / 2;
        let mut pitch = vec![0.0f32; n];
        let mut residual = vec![0.0f32; n];
        for k in 0..n {
            residual[k] = (y[2 * k + 1] + 1.0f32) * 0.5f32 * 1200.0f32 - 600.0f32;
            pitch[k] = (y[2 * k] + 1.0f32) * 0.5f32 * (self.hi - self.lo) + self.lo + residual[k];
        }
        self.pitch_ring.push_back(pitch);
        self.residual_ring.push_back(residual);
        let u = (self.steps & 15) as usize;
        let s = self.pitch_ring.len() as i32 - 1 - u as i32;
        let mut p = self.pitch_ring[s as usize][u];
        let mut r = self.residual_ring[s as usize][u];
        if u < 8 {
            let w = u as f32 * 0.125f32;
            let (old_p, old_r) = if s >= 16 {
                (
                    self.pitch_ring[(s - 16) as usize][u + 16],
                    self.residual_ring[(s - 16) as usize][u + 16],
                )
            } else {
                (0.0f32, 0.0f32)
            };
            p = (1.0f32 - w) * old_p + w * p;
            r = (1.0f32 - w) * old_r + w * r;
        }
        self.steps += 1;
        if self.pitch_ring.len() > 64 {
            self.pitch_ring.pop_front();
            self.residual_ring.pop_front();
        }
        Ok((p, r))
    }

    pub fn step(&mut self, row: &[f32]) -> Result<PitchStep> {
        let scale = self.noise_scale.clamp(0.0, 1.0) * 5.0f32;
        let noise = (self.rng.gauss(0.0, 1.0) * scale as f64) as f32;
        let (p, residual) = self.network_step(row, self.prev, noise)?;
        let note = row[0];
        let mut bas = p - residual;
        let cat = crate::util::round_even_f32(row[10]) as i32;
        let next_vowel = row[15];
        let prev_vowel = row[23];
        let pos = row[11].max(0.0);
        let dur = row[12];
        let attack = ((0.6f32 - (0.2f32 - dur).max(0.0f32) * 0.2f32 / 0.2f32) * dur)
            .max(0.1f32)
            .min(dur * 0.6f32);
        let release = (dur * 0.65f32).max((dur - 0.1f32).min(dur * 0.8f32));
        if !(cat == 1 || cat == 2) || pos < 0.0 || dur <= pos {
            if note < bas {
                bas -= (bas - note) * 0.7f32;
            }
        } else {
            if pos < 0.005f32 {
                self.hp_x = bas;
                self.hp_y = bas;
                self.hold = 0;
            }
            let hp = self.hp_x * self.hp1 + self.hp0 * bas + self.hp_y * self.hp2;
            self.hp_x = bas;
            self.hp_y = hp;
            let mut w: f32;
            if pos < attack {
                w = pos / attack * (pos / attack);
                if note < bas && prev_vowel <= 0.5f32 {
                    w = (w + 0.6f32).min(1.0f32);
                }
            } else if pos < release {
                w = 1.0f32;
            } else {
                w = (1.0f32 - (pos - release) / (dur - release))
                    .max(0.0f32)
                    .sqrt();
            }
            if dur < 0.25f32 && next_vowel > 0.5f32 && self.hold > 1 {
                w *= powi_double(0.8999999761581421, self.hold) as f32;
            }
            bas = bas - w * (bas - note) + hp * w.min(pos);
        }
        let first_smooth = self.smooth[0].run(bas);
        let smoothed = self.smooth[1].run(first_smooth);
        let output = smoothed + residual;
        if (smoothed - note).abs() < 10.0f32 {
            self.hold += 1;
        }
        self.prev = output;
        Ok(PitchStep {
            f0: output,
            residual,
        })
    }
}
