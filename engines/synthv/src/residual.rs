use crate::{model::Model, network::Network, tensor::Tensor};
use anyhow::{Result, ensure};
use rayon::prelude::*;

struct Noise {
    state: u64,
    spare: Option<f32>,
}
impl Noise {
    fn uniform(&mut self) -> f32 {
        self.state = self.state * 48271 % 2147483647;
        (self.state - 1) as f32 * (1.0 / 1073741824.0) - 1.0
    }
    fn next(&mut self) -> f32 {
        if let Some(v) = self.spare.take() {
            return v;
        }
        loop {
            let a = self.uniform();
            let b = self.uniform();
            let r = b * b + a * a;
            if r > 1.0 || r == 0.0 {
                continue;
            }
            let s = (-2.0 * r.ln() / r).sqrt();
            self.spare = Some(b * s);
            return a * s;
        }
    }
}
pub struct Residual {
    analysis: Vec<Vec<f32>>,
    synthesis: Vec<Vec<f32>>,
    network: Network,
    projection: Network,
    gate: bool,
    hop: usize,
}
impl Residual {
    pub fn load(m: &Model, hop: usize) -> Result<Self> {
        let root = &m.nodes[0];
        let c = &root.children;
        ensure!(c.len() == 13, "vocoder residual child count");
        let read = |i: usize| -> Result<Vec<Vec<f32>>> {
            let v = m.nodes[i]
                .children
                .iter()
                .map(|&j| m.vector(j))
                .collect::<Result<Vec<_>>>()?;
            ensure!(
                !v.is_empty()
                    && v.iter()
                        .all(|x| x.len() == v[0].len() && x.len() >= 3 && x.len() % 2 == 1),
                "invalid FIR filters"
            );
            Ok(v)
        };
        let synthesis = read(c[9])?;
        let analysis = read(c[10])?;
        ensure!(
            analysis.len() == synthesis.len()
                && analysis.len() >= 2
                && hop.is_multiple_of(analysis.len()),
            "invalid subbands"
        );
        Ok(Self {
            analysis,
            synthesis,
            network: Network::load(m, c[11])?,
            projection: Network::load(m, c[12])?,
            gate: root.payload[13] != 0,
            hop,
        })
    }
    pub fn render(&self, features: &Tensor, excitation: &[f32]) -> Result<Vec<f32>> {
        let bands = self.analysis.len();
        let factor = self.hop / bands;
        let frames = features.frames * factor;
        ensure!(
            frames * features.channels <= 64 * 1024 * 1024,
            "residual tensor exceeds limit"
        );
        let len = self.analysis[0].len();
        let first = bands - 1 - (len / 2) % bands;
        let discard = bands / 2 - 1;
        let mut input = Tensor::zeros(frames, bands * 2);
        let mut noise = Noise {
            state: 1,
            spare: None,
        };
        for row in input.data.chunks_exact_mut(bands * 2) {
            for b in 0..bands {
                row[bands + b] = noise.next();
            }
        }
        input
            .data
            .par_chunks_mut(bands * 2)
            .enumerate()
            .for_each(|(f, row)| {
                let start = (first + (f + discard) * bands) as isize - (len - 1) as isize;
                let begin = (-start).max(0) as usize;
                let end = (excitation.len() as isize - start).clamp(0, len as isize) as usize;
                for b in 0..bands {
                    let filter = &self.analysis[b];
                    let mut sum = 0.0;
                    for k in begin..end {
                        sum += filter[k] * excitation[(start + k as isize) as usize];
                    }
                    row[b] = sum;
                }
            });
        let mut condition = Tensor::zeros(frames, features.channels);
        let leading = factor / 2;
        let offset = if factor.is_multiple_of(2) { 0.5 } else { 0.0 };
        let channels = features.channels;
        let middle = (features.frames - 1) * factor;
        condition
            .data
            .par_chunks_mut(channels)
            .enumerate()
            .for_each(|(row_index, row)| {
                if row_index < leading {
                    row.copy_from_slice(features.row(0));
                } else if row_index < leading + middle {
                    let rel = row_index - leading;
                    let f = 1 + rel / factor;
                    let step = rel % factor;
                    let previous = features.row(f - 1);
                    let current = features.row(f);
                    for c in 0..channels {
                        let a = previous[c];
                        let b = current[c];
                        row[c] = (b - a) * (step as f32 + offset) * (1.0 / factor as f32) + a;
                    }
                } else {
                    row.copy_from_slice(features.row(features.frames - 1));
                }
            });
        let hidden = self.network.run(&input, Some(&condition))?;
        let mut sub = self.projection.run(&hidden, None)?;
        ensure!(
            sub.frames == frames && sub.channels == bands,
            "subband shape mismatch"
        );
        if self.gate {
            sub.data
                .par_chunks_mut(bands)
                .enumerate()
                .for_each(|(f, row)| {
                    for b in 0..bands {
                        row[b] = input.data[f * bands * 2 + bands + b] / (1.0 + (-row[b]).exp());
                    }
                });
        }
        let output = synthesize_subbands(&sub, &self.synthesis);
        ensure!(
            output.len() == excitation.len(),
            "residual sample count mismatch"
        );
        Ok(output)
    }
}

fn synthesize_subbands(input: &Tensor, filters: &[Vec<f32>]) -> Vec<f32> {
    let bands = input.channels;
    let len = filters[0].len();
    let latency = (len - 1) / 2;
    let frames = input.frames;
    let mut output = vec![0.0; frames * bands];
    output.par_iter_mut().enumerate().for_each(|(index, out)| {
        let target = index as isize + latency as isize;
        let first_frame =
            ((target - (len as isize - 1)).max(0) + bands as isize - 1) / bands as isize;
        let last_frame = (target / bands as isize).min(frames as isize - 1);
        for f in first_frame..=last_frame {
            let k = target - f * bands as isize;
            if k < 0 || k >= len as isize {
                continue;
            }
            let row = &input.data[f as usize * bands..(f as usize + 1) * bands];
            for b in 0..bands {
                *out += filters[b][k as usize] * row[b];
            }
        }
    });
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subband_delay_is_removed_without_stacking_initial_frames() {
        let input = Tensor::new(4, 2, vec![1.0, 0.0, 2.0, 0.0, 3.0, 0.0, 4.0, 0.0]).unwrap();
        let filters = vec![vec![0.0, 0.0, 1.0, 0.0, 0.0], vec![0.0; 5]];
        assert_eq!(
            synthesize_subbands(&input, &filters),
            [1.0, 0.0, 2.0, 0.0, 3.0, 0.0, 4.0, 0.0]
        );
    }

    #[test]
    fn subbands_match_full_convolution_with_group_delay_trimmed() {
        for bands in [2, 3, 4] {
            for frames in [1, 2, 20] {
                for width in [3, 9, 31] {
                    let input = Tensor::new(
                        frames,
                        bands,
                        (0..frames * bands)
                            .map(|i| (i as f32 * 0.7).sin())
                            .collect(),
                    )
                    .unwrap();
                    let filters: Vec<Vec<f32>> = (0..bands)
                        .map(|b| (0..width).map(|k| ((k + b) as f32 * 0.3).cos()).collect())
                        .collect();
                    let mut full = vec![0.0f64; frames * bands + width];
                    for f in 0..frames {
                        for b in 0..bands {
                            for k in 0..width {
                                full[f * bands + k] +=
                                    input.row(f)[b] as f64 * filters[b][k] as f64;
                            }
                        }
                    }
                    let output = synthesize_subbands(&input, &filters);
                    assert_eq!(output.len(), frames * bands);
                    for (i, actual) in output.iter().enumerate() {
                        assert!((*actual as f64 - full[i + width / 2]).abs() < 2e-5);
                    }
                }
            }
        }
    }
}
