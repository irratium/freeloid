//! Neural vocoder frame synthesizer: harmonic excitation ring, spectral
//! envelope/noise decoder, overlap-add, feedback analysis and control-mix.

use std::array::from_fn;
use std::f64::consts::PI as PI64;

use crate::error::Result;
use crate::fft::{Complex, RealFourierTransform};
use crate::frame_driver::HOP;
use crate::json::Json;
use crate::model_file::ModelFile;
use crate::networks::{native_math, CausalStack, GatedStack};
use crate::pitch_model::Xorshift128;
use crate::types::V6Frame;

const FS: f32 = 32000.0;
const PI: f32 = 3.1415927;
const TWO_PI: f32 = 6.2831855;
const FLOAT_TINY: f32 = 1.1754944e-38;
const FRAME: usize = 512;
const BINS: usize = 257;
const WARMUP: usize = 77;
const FEATURE_DELAY: i32 = 2;
const DECODE_DELAY: i32 = 6;
const MASK: i32 = (1 << 20) - 1;

const FRONTEND_KEY: &str = "a4ba655a061e6151f80574e6088492a0";
const ANALYSIS_KEY: &str = "a6d8c9aaef6372d25b26a8d1924776aa";
const RANGE_KEY: &str = "7a90c360132d8ebf6f4d4a6f7a002ba6";
const BANDS_KEY: &str = "81580c0610f9cab4a99e1254028175e6";
const LOW_KEY: &str = "597abe5c91fad4df0ac43693d3c1dffe";
const HIGH_KEY: &str = "11752ac1d5abcf1d58c585e0e02aee8c";
const WARP_KEY: &str = "de62ed5a302c6d0248b600effc6919eb";
const WINDOW_KEY: &str = "23d0c1bc1cc7a4017306e8ec01cc5286";
const HANN_WINDOW: &str = "b8421b2df71c2003122543a863983ff6";

fn sin_d(x: f32) -> f64 {
    (x as f64).sin()
}

fn cos_d(x: f32) -> f64 {
    (x as f64).cos()
}

/// 32-lane xorshift noise generator used for decoder noise and dithering.
struct Lanes32 {
    state: [u32; 32],
}

impl Lanes32 {
    fn new() -> Self {
        let mut state = [0u32; 32];
        for (i, slot) in state.iter_mut().enumerate() {
            *slot = (i as u32).wrapping_add(0x92d68ca2);
        }
        Self { state }
    }

    fn draw(&mut self, n: usize, result: &mut Vec<f32>) {
        let blocks = (n + 31) / 32;
        result.resize(blocks * 32, 0.0);
        for b in (0..blocks * 32).step_by(32) {
            let mut acc = [0.0f32; 32];
            for _ in 0..12 {
                for i in 0..32 {
                    let mut s = self.state[i];
                    s ^= s << 13;
                    s ^= s >> 17;
                    s ^= s << 5;
                    self.state[i] = s;
                    acc[i] += (s as i32) as f32;
                }
            }
            for i in 0..32 {
                result[b + i] = acc[i] / 4294967296.0f32;
            }
        }
        result.resize(n, 0.0);
    }
}

/// Compression / jitter stage applied to the analysis feedback features.
struct ArInput {
    maxima: Vec<Vec<f32>>,
    minima: Vec<Vec<f32>>,
    noisy: bool,
    total: usize,
    rng: Xorshift128,
    countdown: i32,
}

impl ArInput {
    fn new(maxima: Vec<Vec<f32>>, minima: Vec<Vec<f32>>, noise: f32) -> Self {
        let total = maxima.iter().map(|m| m.len()).sum();
        Self {
            maxima,
            minima,
            noisy: noise - 0.59900004f32 > 0.0,
            total,
            rng: Xorshift128::default(),
            countdown: 0,
        }
    }

    fn run(&mut self, source: &[f32], output: &mut Vec<f32>) {
        output.resize(self.total, 0.0);
        let mut start = 0usize;
        for g in 0..self.maxima.len() {
            let n = self.maxima[g].len();
            let floor_db = if self.noisy {
                self.rng.gauss(0.0, 1.0).abs() * 12.0 - 140.0
            } else {
                -140.0
            };
            let floor = 10.0f32.powf(floor_db as f32 * 0.1f32);
            for i in 0..n {
                let mut v = 10.0f32.powf(source[start + i] * 0.1f32) + floor;
                v = ((v.max(FLOAT_TINY) as f64).log10() as f32) * 10.0f32 - self.minima[g][i];
                output[start + i] = (((v + v) / (self.maxima[g][i] - self.minima[g][i])) - 1.0f32)
                    .clamp(-1.0f32, 1.0f32);
            }
            if self.countdown < 1 {
                for _ in 0..12 {
                    self.rng.next();
                }
                self.countdown = (self.rng.next() % 30 + 10) as i32;
            } else {
                self.countdown -= 1;
            }
            let jitter = if self.noisy {
                0.6000000238418579f64
            } else {
                0.10000000149011612f64
            };
            for i in 0..n {
                output[start + i] =
                    (self.rng.gauss(0.0, 1.0) * jitter + output[start + i] as f64) as f32;
            }
            start += n;
        }
    }
}

/// Ring buffer of 4096 harmonic waveform rows of 192 samples each.
struct HarmonicRing {
    rows: Vec<f32>,
    phase: f64,
}

impl HarmonicRing {
    const SIZE: usize = 4096;
    const WIDTH: usize = 192;

    fn new() -> Self {
        Self {
            rows: vec![0.0f32; Self::SIZE * Self::WIDTH],
            phase: 0.0,
        }
    }

    fn advance(&mut self, t: i32, f_hz: f32) {
        const POLY: [f32; 4] = [0.004333095, -0.07943434, 0.64589286, -1.570791];
        let blocks = 24i32.min((32000.0f32 * 0.5f32 / f_hz * 0.125f32 + 1.0f32) as i32);
        let n = 8 * blocks;
        let q = crate::util::round_even_f32(self.phase as f32 * 16777216.0f32) as i32 as u32;
        let base = (t & (Self::SIZE as i32 - 1)) as usize * Self::WIDTH;
        let row = unsafe { self.rows.as_mut_ptr().add(base) };
        // blocks is clamped to 24, so n <= 8 * 24 == WIDTH; row writes are in bounds.
        for k in 0..n as usize {
            let v = (k as u32 + 1).wrapping_mul(q);
            let x = ((v & 0x7fffff) as i32) as f32 * 2.3841858e-07f32 + -1.0f32;
            let x2 = x * x;
            let y = (((x2 * POLY[0] + POLY[1]) * x2 + POLY[2]) * x2 + POLY[3]) * x;
            unsafe {
                *row.add(k) = f32::from_bits(y.to_bits() ^ ((v >> 23) << 31));
            }
        }
        self.phase += f_hz as f64 / 32000.0;
        if self.phase > 1.0 {
            self.phase -= 1.0;
        }
    }

    fn row(&self, t: i32) -> &[f32] {
        let base = (t & (Self::SIZE as i32 - 1)) as usize * Self::WIDTH;
        &self.rows[base..base + Self::WIDTH]
    }
}

fn catmull_rom(t: f32, p0: f32, p1: f32, p2: f32, p3: f32) -> f32 {
    ((((p3 - p0) * 0.5f32 + (p1 - p2) * 1.5f32) * t + (p0 - p1 * 2.5f32 + p2 + p2 - p3 * 0.5f32))
        * t
        + (p2 - p0) * 0.5f32)
        * t
        + p1
}

fn all_pass_hz(f: f32) -> f32 {
    let w = f * TWO_PI / FS;
    let inner = (sin_d(w) as f32 * 0.0f32) / (1.0f32 - cos_d(w) as f32 * 0.0f32);
    let a = (inner as f64).atan() as f32;
    (a + a + w) * FS / TWO_PI
}

fn magnitude(c: Complex) -> f64 {
    c.magnitude()
}

fn band_analysis(
    spectrum: &[f32],
    edges: &[f32],
    fft: i32,
    add_floor: bool,
    output: &mut [f32],
    floor: f32,
) {
    for b in 0..edges.len() - 2 {
        let e0 = edges[b];
        let e1 = edges[b + 1];
        let e2 = edges[b + 2];
        let x0 = fft as f32 * e0 / FS;
        let x1 = fft as f32 * e1 / FS;
        let x2 = fft as f32 * e2 / FS;
        let norm = 2.0f32 / (e2 - e0);
        let mut s = 0.0f32;
        let start = x0.ceil() as i32;
        let end = x2 as i32;
        let mut k = start;
        while k <= end {
            let w = ((k as f32 - x0) / (x1 - x0)).min(1.0f32 - (k as f32 - x1) / (x2 - x1));
            s += w * norm * spectrum[k as usize];
            k += 1;
        }
        let v = if add_floor { floor + s } else { floor.max(s) };
        output[b] = ((v as f64).log10() as f32) * 20.0f32;
    }
}

struct DecoderOutput {
    shaped: Vec<f32>,
    noise: Vec<f32>,
    feedback: Vec<f32>,
}

/// Spectral decoder: envelope curves -> harmonic amplitudes, noise shaping,
/// phase advance, FFT resynthesis and feedback band analysis.
struct FrameDecoder {
    scale_by_pitch: bool,
    width_a: usize,
    width_b: usize,
    harmonics: usize,
    alpha: f32,
    warp_low: f32,
    warp_high: f32,
    edges16: Vec<f32>,
    fft: RealFourierTransform,
    curve_a: Vec<f32>,
    curve_b: Vec<f32>,
    phase: [f32; 7],
    decay: [f32; 7],
    window512: [f32; FRAME],
    buffer: Vec<f64>,
    spectrum: [Complex; BINS],
    harm_db: [f32; BINS],
    noise_db: [f32; BINS],
    bin_warp: [f32; BINS],
    env: [f32; BINS],
    theta: [f32; BINS],
    frame_warp: [f32; FRAME],
    amps: Vec<f32>,
    white: Vec<f32>,
    dither: Vec<f32>,
    peak_low: f32,
    peak_high: f32,
    first: bool,
}

impl FrameDecoder {
    #[allow(clippy::too_many_arguments)]
    fn new(
        width_a: i32,
        width_b: i32,
        harmonics: i32,
        alpha: f32,
        low: f32,
        high: f32,
        edges16: Vec<f32>,
        hann: bool,
        scale_by_pitch: bool,
    ) -> Result<Self> {
        let mut decoder = Self {
            scale_by_pitch,
            width_a: width_a as usize,
            width_b: width_b as usize,
            harmonics: harmonics as usize,
            alpha,
            warp_low: 0.0,
            warp_high: 0.0,
            edges16,
            fft: RealFourierTransform::new(FRAME as i32)?,
            curve_a: vec![0.0f32; width_a as usize + 3],
            curve_b: vec![0.0f32; width_b as usize + 3],
            phase: [0.0f32; 7],
            decay: [0.0f32; 7],
            window512: [0.0f32; FRAME],
            buffer: vec![0.0f64; FRAME + 2],
            spectrum: [Complex::default(); BINS],
            harm_db: [0.0f32; BINS],
            noise_db: [0.0f32; BINS],
            bin_warp: [0.0f32; BINS],
            env: [0.0f32; BINS],
            theta: [0.0f32; BINS],
            frame_warp: [0.0f32; FRAME],
            amps: Vec::new(),
            white: Vec::new(),
            dither: Vec::new(),
            peak_low: 0.0,
            peak_high: 0.0,
            first: true,
        };
        decoder.warp_low = decoder.warp(low);
        decoder.warp_high = decoder.warp(high);
        let mut sum = 0.0f32;
        let mut h = vec![0.0f32; 320];
        for (k, slot) in h.iter_mut().enumerate() {
            *slot = if hann {
                (0.5 - 0.5 * (2.0 * PI64 * k as f64 / 320.0).cos()) as f32
            } else {
                1.0
            };
            sum += *slot;
        }
        for k in 0..320 {
            decoder.window512[96 + k] = h[k] * 2.0f32 / sum;
        }
        for j in 0..BINS {
            decoder.bin_warp[j] = decoder.warp(all_pass_hz(j as f32 * FS / FRAME as f32));
        }
        for u in 0..FRAME {
            decoder.frame_warp[u] = decoder.warp(u as f32 * FS / FRAME as f32);
        }
        decoder.peak_low = decoder.warp(1500.0f32);
        decoder.peak_high = decoder.warp(4000.0f32);
        Ok(decoder)
    }

    fn warp(&self, f: f32) -> f32 {
        let w = f * TWO_PI / FS;
        let s = sin_d(w) as f32;
        let c = cos_d(w) as f32;
        let a = ((s * self.alpha / (1.0f32 - c * self.alpha)) as f64).atan() as f32;
        (a + a + w) / PI
    }

    fn run(
        &mut self,
        head: &[f32],
        cents: f32,
        ring: &HarmonicRing,
        start: i32,
        noise_rng: &mut Lanes32,
    ) -> Result<DecoderOutput> {
        let f0 = 440.0f32 * 2.0f32.powf(cents / 1200.0f32);
        self.update_curves(head);
        self.harmonic_amplitudes(f0);
        for j in 0..BINS {
            let a = self.curve_value(&self.curve_a, self.bin_warp[j]);
            self.harm_db[j] = a;
            self.noise_db[j] = a + self
                .curve_value(&self.curve_b, self.bin_warp[j])
                .min(140.0f32);
        }
        let mut out = DecoderOutput {
            shaped: Vec::new(),
            noise: Vec::new(),
            feedback: Vec::new(),
        };
        self.noise_frame(noise_rng, &mut out.noise);
        let top = (self.harmonics as i32 - 1).min((FS * 0.5f32 / f0) as i32) as usize;
        let mut harm = vec![0.0f32; FRAME];
        let amps_span = &self.amps[..top];
        for i in 0..FRAME {
            harm[i] = native_math::dot(
                &ring.row(start - FRAME as i32 / 2 + i as i32)[..top],
                amps_span,
            );
        }
        let noise = &mut out.noise;
        let mut power = 0.0f64;
        for i in 0..FRAME {
            let s = harm[i] + noise[i];
            power += (s as f64) * (s as f64);
        }
        let p = 10.0 * (power / FRAME as f64).max(FLOAT_TINY as f64).log10();
        if p > -6.02 {
            harm.fill(0.0);
            noise.fill(0.0);
        } else if p > -12.04 {
            let exponent = (-(p + 12.04) * 0.75 * 0.05) as f32;
            let a = 10.0f32.powf(exponent);
            for i in 0..FRAME {
                harm[i] *= a;
                noise[i] *= a;
            }
        }
        self.envelope(f0);
        self.phase_angles(f0);
        self.forward(&harm, FRAME as i32 / 2);
        for j in 0..BINS {
            let angle = self.theta[j] as f64;
            let rotation = Complex::new(angle.cos(), angle.sin());
            let v = self.spectrum[j];
            self.spectrum[j] = Complex::new(
                v.re * rotation.re - v.im * rotation.im,
                v.im * rotation.re + v.re * rotation.im,
            );
        }
        self.inverse(FRAME as i32 / 2, &mut out.shaped);
        noise_rng.draw(FRAME, &mut self.dither);
        let level = if self.first { 1e-4f32 } else { 5e-5f32 };
        self.first = false;
        let mut windowed = [0.0f32; FRAME];
        for i in 0..FRAME {
            windowed[i] = (noise[i] + out.shaped[i] + level * self.dither[i]) * self.window512[i];
        }
        self.forward(&windowed, 0);
        let mut mag = [0.0f32; BINS];
        for j in 0..BINS {
            let m = magnitude(self.spectrum[j]);
            mag[j] = ((m * m + 1e-14).sqrt()) as f32;
        }
        out.feedback.resize(self.edges16.len() - 2, 0.0);
        band_analysis(
            &mag,
            &self.edges16,
            FRAME as i32,
            true,
            &mut out.feedback,
            1e-7f32,
        );
        Ok(out)
    }

    fn curve_index(&self, warped: f32, width: usize) -> (usize, f32) {
        let x = (warped.clamp(self.warp_low, self.warp_high) - self.warp_low)
            * (width as f32 - 1.0f32)
            / (self.warp_high - self.warp_low);
        let i = x as i32;
        (i as usize, x - i as f32)
    }

    fn curve_value(&self, curve: &[f32], warped: f32) -> f32 {
        let width = curve.len() - 3;
        let (i, t) = self.curve_index(warped, width);
        let v = catmull_rom(t, curve[i], curve[i + 1], curve[i + 2], curve[i + 3]);
        v.min(curve[i + 1].max(curve[i + 2]) + 3.01f32)
    }

    fn pad_curve(curve: &mut [f32]) {
        let width = curve.len() - 3;
        curve[0] = curve[1];
        curve[width + 1] = curve[width];
        curve[width + 2] = curve[width];
    }

    fn suppress_peaks(a: &mut [f32], peak_low: f32, peak_high: f32, warp_low: f32, warp_high: f32) {
        let width = a.len() - 3;
        let last = width - 1;
        let lo = peak_low;
        let hi = peak_high;
        let span = warp_high - warp_low;
        for floor in [-60.0f32, -45.0f32] {
            let src = a.to_vec();
            let mut mask = vec![0.0f32; a.len()];
            for i in 1..last {
                let pos = i as f32 * span / last as f32 + warp_low;
                let c = src[i + 1];
                let left = if floor == -60.0f32 {
                    src[i]
                } else {
                    src[i - 1]
                };
                let right = if floor == -60.0f32 {
                    src[i + 2]
                } else {
                    src[i + 3]
                };
                if !(lo < pos && floor < c && left + 3.0f32 < c && right + 3.0f32 < c) {
                    continue;
                }
                let shoulder = left.max(right) + 3.0f32;
                let mut gain =
                    (1.0f32).min((c - shoulder) / 3.0f32) * (1.0f32).min((c - floor) / 12.0f32);
                gain = (1.0f32).min((pos - lo) / (hi - lo) * 4.0f32 * gain);
                if floor == -60.0f32 {
                    a[i + 1] -= (1.0f32 - mask[i]) * (c - shoulder) * gain;
                    mask[i + 1] = 1.0f32;
                } else {
                    for j in i..i + 3 {
                        a[j] -= (1.0f32 - mask[j]) * (src[j] - shoulder).max(0.0f32) * gain;
                    }
                    mask[i] = 1.0f32;
                    mask[i + 1] = 1.0f32;
                    mask[i + 2] = 1.0f32;
                }
            }
        }
    }

    fn update_curves(&mut self, head: &[f32]) {
        for i in 0..self.width_a {
            self.curve_a[i + 1] =
                1.0f32 / (native_math::exp(head[i] * -2.0f32) + 1.0f32) * 160.0f32 - 140.0f32;
        }
        let peak_low = self.peak_low;
        let peak_high = self.peak_high;
        let warp_low = self.warp_low;
        let warp_high = self.warp_high;
        Self::suppress_peaks(&mut self.curve_a, peak_low, peak_high, warp_low, warp_high);
        Self::pad_curve(&mut self.curve_a);
        for i in 0..self.width_b {
            self.curve_b[i + 1] =
                1.0f32 / (native_math::exp(head[self.width_a + i] * -2.0f32) + 1.0f32) * 240.0f32
                    - 120.0f32;
        }
        Self::pad_curve(&mut self.curve_b);
        let o = self.width_a + self.width_b;
        let mut p = [0.0f32; 4];
        let mut d = [0.0f32; 4];
        for i in 0..4 {
            p[i] = 1.0f32 / (native_math::exp(-head[o + i]) + 1.0f32) * TWO_PI;
            d[i] = PI / ((head[o + 4 + i].exp() * 400.0f32).max(1e-6f32));
        }
        const MAP: [usize; 7] = [0, 0, 1, 2, 3, 3, 3];
        for i in 0..7 {
            self.phase[i] = p[MAP[i]];
            self.decay[i] = d[MAP[i]];
        }
    }

    fn harmonic_amplitudes(&mut self, f0: f32) {
        let harmonics = self.harmonics;
        self.amps.clear();
        self.amps.resize(harmonics, 0.0f32);
        let scale = if self.scale_by_pitch {
            (f0 / FS).sqrt()
        } else {
            1.0f32
        };
        let mut peak = -300.0f32;
        for k in 1..harmonics {
            let fk = all_pass_hz(k as f32 * f0);
            if FS * 0.5f32 < fk {
                break;
            }
            let v = 10.0f32.powf(self.curve_value(&self.curve_a, self.warp(fk)) * 0.05f32) * scale;
            if fk < 4000.0f32 {
                peak = peak.max(v);
            }
            self.amps[k - 1] = if fk <= 10000.0f32 { v } else { v.min(peak) };
        }
    }

    fn forward(&mut self, x: &[f32], roll: i32) {
        let Self {
            fft,
            buffer,
            spectrum,
            ..
        } = self;
        for i in 0..FRAME {
            buffer[i] = x
                [(((i as i32 + roll) % FRAME as i32 + FRAME as i32) % FRAME as i32) as usize]
                as f64;
        }
        fft.forward(&buffer[..FRAME], spectrum);
    }

    fn inverse(&mut self, roll: i32, result: &mut Vec<f32>) {
        let Self {
            fft,
            buffer,
            spectrum,
            ..
        } = self;
        fft.inverse(spectrum, &mut buffer[..FRAME]);
        result.resize(FRAME, 0.0);
        for i in 0..FRAME {
            result[(((i as i32 + roll) % FRAME as i32 + FRAME as i32) % FRAME as i32) as usize] =
                buffer[i] as f32;
        }
    }

    fn noise_frame(&mut self, noise_rng: &mut Lanes32, result: &mut Vec<f32>) {
        let mut guard = f32::MIN;
        for j in 0..(7000.0f32 / FS * FRAME as f32) as i32 {
            guard = guard.max(self.harm_db[j as usize].max(self.noise_db[j as usize]));
        }
        for j in (15000.0f32 / FS * FRAME as f32) as i32..BINS as i32 {
            let v = self.noise_db[j as usize];
            if v > -32.0f32 || (v > -44.0f32 && v > guard + 12.0f32) {
                self.noise_db.fill(-140.0f32);
                break;
            }
        }
        noise_rng.draw(FRAME, &mut self.white);
        let white = std::mem::take(&mut self.white);
        self.forward(&white, FRAME as i32 / 2);
        self.white = white;
        let mut mean = 0.0f64;
        let mut count = 0i32;
        for j in 0..BINS {
            let f = j as f32 * FS / FRAME as f32;
            if f >= 4000.0f32 && f < 10000.0f32 {
                mean += 10.0f32.powf(self.noise_db[j] * 0.1f32) as f64;
                count += 1;
            }
        }
        let m = ((mean / count as f64) as f32).max(FLOAT_TINY);
        let high = (m as f64).log10() as f32 * 10.0f32 + 12.0f32;
        for j in 0..BINS {
            let cap = if j as f32 * FS / FRAME as f32 <= 12000.0f32 {
                0.0f32
            } else {
                high
            };
            let factor = 10.0f32.powf(self.noise_db[j].min(cap) * 0.05f32) as f64;
            self.spectrum[j] = self.spectrum[j].scale(factor);
        }
        self.spectrum[0] = Complex::default();
        self.spectrum[1] = Complex::default();
        self.inverse(FRAME as i32 / 2, result);
    }

    fn envelope(&mut self, f0: f32) {
        let mut full = [0.0f32; FRAME];
        let width = self.curve_a.len() - 3;
        for u in 0..FRAME {
            let (i, _t) = self.curve_index(self.frame_warp[u], width);
            full[u] = self
                .curve_value(&self.curve_a, self.frame_warp[u])
                .min(self.curve_a[i + 1].max(self.curve_a[i + 2]) + 3.0f32);
        }
        let pos = (FRAME as f32 * f0 / FS) as f64;
        let lo = (pos as i32).min(BINS as i32 - 2);
        let at_f0 = if pos >= (BINS - 1) as f64 {
            self.harm_db[BINS - 1] as f64
        } else {
            let diff = (self.harm_db[lo as usize + 1] - self.harm_db[lo as usize]) as f64;
            self.harm_db[lo as usize] as f64 + diff * (pos - lo as f64)
        };
        let half = crate::util::round_even_f64(256000.0 / FS as f64) as i32;
        let mut w = vec![0.0f32; (2 * half + 1) as usize];
        let mut wsum = 0.0f64;
        for t in -half..=half {
            let value = (0.54 + 0.46 * (2.0 * PI64 * t as f64 / (2 * half) as f64).cos()) as f32;
            w[(t + half) as usize] = value;
            wsum += value as f64;
        }
        let w_count = (2 * half + 1) as usize;
        let full_ptr = full.as_ptr();
        let w_ptr = w.as_ptr();
        let f0_64 = f0 as f64;
        for u in 0..BINS {
            let mut sum = 0.0f64;
            let u_i = u as i32;
            for off in 0..w_count {
                let t = off as i32 - half;
                let idx = (u_i + t).unsigned_abs() as usize;
                let v = if (idx as f64 * FS as f64 / FRAME as f64) < f0_64 {
                    at_f0
                } else {
                    unsafe { *full_ptr.add(idx.min(FRAME - 1)) as f64 }
                };
                sum += v * unsafe { *w_ptr.add(off) as f64 };
            }
            self.env[u] = (sum / wsum) as f32;
        }
    }

    fn phase_angles(&mut self, f0: f32) {
        let lim = (f0 * 512.0f32 / FS) as i32;
        let lim = lim.clamp(1, 256);
        for u in 0..BINS {
            let x = (self.frame_warp[u].clamp(self.warp_low, self.warp_high) - self.warp_low)
                * 3.0f32
                / (self.warp_high - self.warp_low);
            let i = x as i32;
            let t = x - i as i32 as f32;
            let ph = (self.phase[(i + 2) as usize] - self.phase[(i + 1) as usize]) * t
                + self.phase[(i + 1) as usize];
            let dc = (self.decay[(i + 2) as usize] - self.decay[(i + 1) as usize]) * t
                + self.decay[(i + 1) as usize];
            let slope = if u < lim as usize {
                let hi = (lim + 1) as usize;
                let lo = (lim - 1).max(0) as usize;
                self.env[hi.min(BINS - 1)] - self.env[lo]
            } else if u < 0xf6 {
                self.env[(u + 1).min(256)] - self.env[u.saturating_sub(1)]
            } else {
                self.env[0xf6] - self.env[0xf4]
            };
            self.theta[u] = slope * dc * FS / 512.0f32 + ph;
        }
    }
}

#[inline]
fn pitch_norm(cents: f32) -> f32 {
    let p = (cents as f64).clamp(-4800.0, 3600.0);
    ((p - -4800.0) * 2.0 / (3000.0 - -4800.0) - 1.0) as f32
}

#[inline]
fn interpolate(prev: &V6Frame, cur: &V6Frame, s: i32) -> f32 {
    (cur.f0 - prev.f0) * (s as f32 / HOP as f32) + prev.f0
}

struct Segment {
    present: bool,
    start: i32,
    samples: Vec<f32>,
}

impl Default for Segment {
    fn default() -> Self {
        Self {
            present: false,
            start: 0,
            samples: Vec::new(),
        }
    }
}

struct FrameSynthImpl {
    controls: GatedStack,
    bf8: CausalStack,
    ar: ArInput,
    decoder: FrameDecoder,
    edges80: Vec<f32>,
    speaker: i32,
    jitter: Xorshift128,
    noise_rng: Lanes32,
    ring: HarmonicRing,
    window: [f32; 2 * HOP],
    analysis_window: [f32; 1024],
    harm_out: Vec<f32>,
    noise_out: Vec<f32>,
    ola: [[Segment; 2]; 3],
    analysis_fft: RealFourierTransform,
    analysis_buffer: Vec<f64>,
    spectrum: [Complex; 513],
    warped_bins: [f64; 513],
    warped_alpha: f32,
}

impl FrameSynthImpl {
    fn hann(config: &Json) -> Result<bool> {
        Ok(config.get_property(WINDOW_KEY)?.get_string()? == HANN_WINDOW)
    }

    fn tensors(list: &Json) -> Result<Vec<Vec<f32>>> {
        let mut result = Vec::new();
        for v in list.array_items()? {
            result.push(ModelFile::floats(v)?);
        }
        Ok(result)
    }

    fn make_decoder(model: &Json) -> Result<FrameDecoder> {
        let cfg = model.get_property(FRONTEND_KEY)?;
        let analysis = model.get_property(ANALYSIS_KEY)?.index(0)?;
        FrameDecoder::new(
            cfg.get_property("cc02b901802a2dab4ad6a87db7381441")?
                .get_int32()?,
            cfg.get_property("cfbf47bb45b089531ff1876a3672d224")?
                .get_int32()?,
            cfg.get_property("ccd641e3a663fb48b75f0a3b54bd3235")?
                .get_int32()?,
            cfg.get_property("b378321d3911b8fa49ea0e7fb52b043c")?
                .get_single()?,
            cfg.get_property("01e3713136ef99dd5282f837d41d0d27")?
                .get_single()?,
            cfg.get_property("b76820dc488f421fd0cf6ae6a280ecc1")?
                .get_single()?,
            FrameSynth::edges(analysis)?,
            Self::hann(analysis)?,
            cfg.get_property("08626dfefe919f108fb4ba6002db1b23")?
                .get_boolean()?,
        )
    }

    fn new(model: &Json, speaker: i32) -> Result<Self> {
        let controls = GatedStack::new(
            model.get_property("ab464905e3eb532d4ba956c7464f5773")?,
            36,
            128,
            128,
        )?;
        let bf8 = CausalStack::new(model.get_property("6b46ed7b862f0e89a13164f3f8658380")?)?;
        let ar = ArInput::new(
            Self::tensors(model.get_property(RANGE_KEY)?.index(1)?)?,
            Self::tensors(model.get_property(RANGE_KEY)?.index(0)?)?,
            model
                .get_property("2e24c75e83acd7307571ebfcf965cb26")?
                .get_property("75ffe1f947489bf0c52a4fb6a0c27ee7")?
                .get_single()?,
        );
        let decoder = Self::make_decoder(model)?;
        let analyses = model.get_property(ANALYSIS_KEY)?;
        let edges80 = FrameSynth::edges(analyses.index(1)?)?;
        let mut window = [0.0f32; 2 * HOP];
        for k in 0..2 * HOP {
            window[k] = (0.5 - 0.5 * (2.0 * PI64 * k as f64 / (2 * HOP) as f64).cos()) as f32;
        }
        let mut analysis_window = [0.0f32; 1024];
        let mut sum = 0.0f32;
        for k in 0..1024 {
            analysis_window[k] = (0.5 - 0.5 * (2.0 * PI64 * k as f64 / 1024.0).cos()) as f32;
            sum += analysis_window[k];
        }
        for value in analysis_window.iter_mut() {
            *value /= sum * 0.5f32;
        }
        Ok(Self {
            controls,
            bf8,
            ar,
            decoder,
            edges80,
            speaker,
            jitter: Xorshift128::default(),
            noise_rng: Lanes32::new(),
            ring: HarmonicRing::new(),
            window,
            analysis_window,
            harm_out: vec![0.0f32; 1 << 20],
            noise_out: vec![0.0f32; 1 << 20],
            ola: from_fn(|_| [Segment::default(), Segment::default()]),
            analysis_fft: RealFourierTransform::new(1024)?,
            analysis_buffer: vec![0.0f64; 1026],
            spectrum: [Complex::default(); 513],
            warped_bins: [0.0f64; 513],
            warped_alpha: f32::NAN,
        })
    }

    fn pitch_ring_value(initial: &V6Frame, frames: &[V6Frame], k: i32) -> f32 {
        let t = k * HOP as i32 - 2 * HOP as i32;
        if t < 0 {
            return initial.f0;
        }
        let j = (t / HOP as i32) as usize;
        let s = t % HOP as i32;
        let prev = if j == 0 { initial } else { &frames[j - 1] };
        (frames[j].f0 - prev.f0) * (s as f32 / HOP as f32) + prev.f0
    }

    fn push(&mut self, which: usize, start: i32, samples: Vec<f32>) {
        let slot = (start / HOP as i32) & 1;
        self.ola[which][slot as usize] = Segment {
            present: true,
            start,
            samples,
        };
    }

    fn pop(&self, which: usize, t: i32) -> f32 {
        let mut s = 0.0f32;
        for slot in &self.ola[which] {
            if slot.present && t - slot.start >= 0 && t - slot.start < slot.samples.len() as i32 {
                s += slot.samples[(t - slot.start) as usize];
            }
        }
        s
    }

    #[allow(clippy::too_many_arguments)]
    fn frame(
        &mut self,
        k: i32,
        t: i32,
        pitch: f32,
        cond: &[f32],
        source: &mut Vec<f32>,
        pitches: &mut Vec<f32>,
        ar_input: &mut Vec<f32>,
    ) -> Result<()> {
        self.ar.run(source, ar_input);
        let head = self.bf8.step(ar_input, cond, self.speaker)?;
        pitches.push(pitch);
        let cents = if k >= DECODE_DELAY {
            pitches[(k - DECODE_DELAY) as usize]
        } else {
            0.0f32
        };
        let out = self.decoder.run(
            &head,
            cents,
            &self.ring,
            t - (FEATURE_DELAY + DECODE_DELAY) * HOP as i32,
            &mut self.noise_rng,
        )?;
        source[..16].copy_from_slice(&out.feedback[..16]);
        for v in source[16..96].iter_mut() {
            *v = -140.0f32;
        }
        let mut seg_h = vec![0.0f32; 2 * HOP];
        let mut seg_n = vec![0.0f32; 2 * HOP];
        let mut seg_w = vec![0.0f32; 2 * HOP];
        for i in 0..2 * HOP {
            let idx = 256 - HOP + i;
            seg_h[i] = out.shaped[idx] * self.window[i];
            seg_n[i] = out.noise[idx] * self.window[i];
            seg_w[i] = self.window[i] * self.window[i];
        }
        self.push(0, t, seg_h);
        self.push(1, t, seg_n);
        self.push(2, t, seg_w);
        for i in 0..HOP as i32 {
            let u = t + i;
            let write = ((u - HOP as i32) & MASK) as usize;
            self.harm_out[write] = self.pop(0, u);
            let norm = self.pop(2, u).sqrt().max(0.01f32);
            self.noise_out[write] = self.pop(1, u) / norm;
        }
        Ok(())
    }

    fn analyse(&mut self, t: i32, source: &mut [f32], alpha: f32) {
        for i in 0..1024 {
            let idx = ((i as i32 + t - 512 - 4 * HOP as i32) & MASK) as usize;
            self.analysis_buffer[i] =
                ((self.harm_out[idx] + self.noise_out[idx]) * self.analysis_window[i]) as f64;
        }
        self.analysis_fft
            .forward(&self.analysis_buffer[..1024], &mut self.spectrum);
        let mut db = [0.0f64; 513];
        for u in 0..513 {
            db[u] = 20.0 * magnitude(self.spectrum[u]).max(FLOAT_TINY as f64).log10();
        }
        if alpha != self.warped_alpha {
            for u in 0..513 {
                let w = u as f64 * 2.0 * PI64 / 1024.0;
                let a = (w.sin() * alpha as f64 / (1.0 - w.cos() * alpha as f64)).atan();
                self.warped_bins[u] = (2.0 * a + w) / (2.0 * PI64) * 1024.0;
            }
            self.warped_alpha = alpha;
        }
        let mut lin = [0.0f32; 513];
        for u in 0..513 {
            let pos = self.warped_bins[u];
            let i = (pos.floor() as i32).min(511) as usize;
            lin[u] = 10.0f64.powf(((db[i + 1] - db[i]) * (pos - i as f64) + db[i]) * 0.05) as f32;
        }
        band_analysis(
            &lin,
            &self.edges80,
            1024,
            false,
            &mut source[16..96],
            1e-7f32,
        );
    }

    fn fade(harm: &mut [f32], noise: &mut [f32], vec: &[f32]) {
        if crate::util::round_even_f32(vec[0]) != 0.0f32 || !(vec[5] > 0.2f32) {
            return;
        }
        let end = vec[5] - 0.1f32;
        let h6 = vec[6];
        enum Gain {
            Falling,
            HalfFalling,
            Zero,
            Rising,
        }
        let kind = if h6 >= 0.09f32 && h6 < 0.095f32 {
            Gain::Falling
        } else if h6 >= 0.095f32 && h6 < 0.1f32 {
            Gain::HalfFalling
        } else if h6 >= 0.1f32 && h6 < end {
            Gain::Zero
        } else if h6 >= end && h6 < 0.11f32 && !(h6 < 0.09f32) {
            Gain::Rising
        } else {
            return;
        };
        for s in 0..HOP {
            let sf = s as f32;
            let g = match kind {
                Gain::Falling => 1.0f32 - sf * 0.5f32 / HOP as f32,
                Gain::HalfFalling => 0.5f32 - sf * 0.5f32 / HOP as f32,
                Gain::Zero => 0.0f32,
                Gain::Rising => sf * 0.5f32 / HOP as f32 + 0.5f32,
            };
            harm[s] *= g;
            noise[s] *= g;
        }
    }

    fn run(&mut self, frames: &[V6Frame]) -> Result<FrameSynthOutput> {
        let n = frames.len() as i32;
        let mut initial = frames[0].clone();
        initial.control = 0.0;
        let mut x9 = vec![0.0f32; (WARMUP as i32 + n) as usize * 36];
        for w in 0..WARMUP {
            x9[w * 36..w * 36 + 32].copy_from_slice(&initial.vec[7..39]);
        }
        let mut features = vec![0.0f32; (n + 2) as usize * 40];
        features[2 * 40..2 * 40 + 40].copy_from_slice(&initial.vec[7..47]);
        for j in 1..n as usize {
            let src = &frames[j - 1].vec;
            features[(j + 2) * 40..(j + 3) * 40].copy_from_slice(&src[7..47]);
        }
        let mut plan = vec![0.0f32; n as usize];
        let mut prev_control = initial.control;
        for k in 0..n {
            let p = Self::pitch_ring_value(&initial, frames, k);
            let o = (WARMUP + k as usize) * 36;
            x9[o..o + 32].copy_from_slice(&features[k as usize * 40..k as usize * 40 + 32]);
            x9[o + 32] = pitch_norm(p);
            x9[o + 33] = 1.0;
            x9[o + 35] = prev_control.clamp(-1.5f32, 1.5f32);
            plan[k as usize] = p;
            prev_control = frames[k as usize].control;
        }
        let y9 = self.controls.run(&x9, WARMUP as i32 + n);
        let mut source = vec![-140.0f32; 96];
        let mut ar_input: Vec<f32> = Vec::new();
        for w in 0..WARMUP {
            self.ar.run(&source, &mut ar_input);
            let _ = self
                .bf8
                .step(&ar_input, &y9[w * 128..(w + 1) * 128], self.speaker)?;
        }
        let mut output = FrameSynthOutput {
            harmonic: vec![0.0f32; n as usize * HOP],
            noise: vec![0.0f32; n as usize * HOP],
        };
        let mut pitches: Vec<f32> = Vec::new();
        for k in 0..n {
            let cur = &frames[k as usize];
            let prev_ref: &V6Frame = if k == 0 {
                &initial
            } else {
                &frames[k as usize - 1]
            };
            let t0 = k * HOP as i32;
            for s in 0..HOP as i32 {
                let t = t0 + s;
                let cents = interpolate(prev_ref, cur, s);
                let g = (self.jitter.gauss(0.0, 1.0) as f32).clamp(-2.0f32, 2.0f32);
                let f_hz = 2.0f32.powf((g + cents) / 1200.0f32) * 440.0f32;
                self.ring.advance(t, f_hz);
                if s == 0 {
                    let cond = &y9[(WARMUP + k as usize) * 128..(WARMUP + k as usize + 1) * 128];
                    self.frame(
                        k,
                        t,
                        plan[k as usize],
                        cond,
                        &mut source,
                        &mut pitches,
                        &mut ar_input,
                    )?;
                    self.analyse(t, &mut source, cur.alpha);
                }
                let read = ((t - HOP as i32) & MASK) as usize;
                output.harmonic[t as usize] = self.harm_out[read];
                output.noise[t as usize] = self.noise_out[read];
            }
            Self::fade(
                &mut output.harmonic[t0 as usize..t0 as usize + HOP],
                &mut output.noise[t0 as usize..t0 as usize + HOP],
                &prev_ref.vec,
            );
        }
        Ok(output)
    }
}

pub struct FrameSynthOutput {
    pub harmonic: Vec<f32>,
    pub noise: Vec<f32>,
}

pub struct FrameSynth {
    inner: FrameSynthImpl,
}

impl FrameSynth {
    pub fn new(model: &Json, speaker: i32) -> Result<Self> {
        Ok(Self {
            inner: FrameSynthImpl::new(model, speaker)?,
        })
    }

    pub fn run(&mut self, frames: &[V6Frame]) -> Result<FrameSynthOutput> {
        self.inner.run(frames)
    }

    /// Computes band edges from an analysis/decoder configuration object.
    pub fn edges(config: &Json) -> Result<Vec<f32>> {
        let bands = config.get_property(BANDS_KEY)?.get_int32()?;
        let low = config.get_property(LOW_KEY)?.get_single()?;
        let high = config.get_property(HIGH_KEY)?.get_single()?;
        let warp = config.get_property(WARP_KEY)?;
        let allpass = warp.is_number();
        let alpha = if allpass { warp.get_single()? } else { 0.0f32 };
        let forward = |f: f32| -> f32 {
            if allpass {
                let w = f * TWO_PI / FS;
                let a = ((sin_d(w) as f32 * alpha / (1.0f32 - cos_d(w) as f32 * alpha)) as f64)
                    .atan() as f32;
                (a + a + w) / PI
            } else if f < 1000.0f32 {
                (f - 0.0f32) / 66.666664f32
            } else {
                (f / 1000.0f32).ln() / ((6.4f32).ln() / 27.0f32) + 15.000001f32
            }
        };
        let inverse = |m: f32| -> f32 {
            if allpass {
                let w = m * PI;
                let a = ((sin_d(w) as f32 * -alpha / (1.0f32 - cos_d(w) as f32 * -alpha)) as f64)
                    .atan() as f32;
                (a + a + w) * FS * 0.5f32 / PI
            } else if m < 15.000001f32 {
                m * 66.666664f32 + 0.0f32
            } else {
                ((6.4f32).ln() / 27.0f32 * (m - 15.000001f32)).exp() * 1000.0f32
            }
        };
        let lo = forward(low);
        let hi = forward(high);
        let mut edges = vec![0.0f32; (bands + 2) as usize];
        for i in 0..bands + 2 {
            edges[i as usize] = inverse(i as f32 * (hi - lo) / (bands + 1) as f32 + lo);
        }
        Ok(edges)
    }
}
