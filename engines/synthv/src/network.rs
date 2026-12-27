use crate::{
    model::{Model, f32_at, u32_at},
    tensor::{Matrix, Tensor},
};
use anyhow::{Result, bail, ensure};
use rayon::prelude::*;

#[derive(Clone, Debug)]
struct Packed {
    rows: usize,
    cols: usize,
    data: Vec<f32>,
}
impl Packed {
    fn new(m: Matrix) -> Self {
        let mut data = vec![0.0; m.data.len()];
        for c in 0..m.cols {
            for r in 0..m.rows {
                data[c * m.rows + r] = m.data[r * m.cols + c];
            }
        }
        Self {
            rows: m.rows,
            cols: m.cols,
            data,
        }
    }
    fn add(&self, x: &[f32], y: &mut [f32]) {
        for (column, &v) in x.iter().enumerate() {
            let w = &self.data[column * self.rows..(column + 1) * self.rows];
            for (out, weight) in y.iter_mut().zip(w) {
                *out += *weight * v;
            }
        }
    }
    fn batch_add(
        &self,
        x: &[f32],
        a_offset: usize,
        rsa: usize,
        m: usize,
        y: &mut [f32],
        c_offset: usize,
        c_row_stride: usize,
        beta: f32,
    ) {
        debug_assert!(m > 0 && self.cols > 0 && self.rows > 0);
        debug_assert!(a_offset + (m - 1) * rsa + self.cols <= x.len());
        debug_assert!(c_offset + (m - 1) * c_row_stride + self.rows <= y.len());
        unsafe {
            matrixmultiply::sgemm(
                m,
                self.cols,
                self.rows,
                1.0,
                x.as_ptr().add(a_offset),
                rsa as isize,
                1,
                self.data.as_ptr(),
                self.rows as isize,
                1,
                beta,
                y.as_mut_ptr().add(c_offset),
                c_row_stride as isize,
                1,
            );
        }
    }
}

#[cfg(test)]
mod matrix_tests {
    use super::*;

    #[test]
    fn batch_add_matches_scalar_columns() {
        let packed = Packed {
            rows: 3,
            cols: 2,
            data: vec![1.0, 2.0, 3.0, -1.0, 0.5, 4.0],
        };
        let x = vec![2.0, 3.0, -1.0, 5.0, 0.0, 0.0];
        let mut out = vec![0.25; 9];
        let mut expected = out.clone();
        for frame in 0..3 {
            packed.add(
                &x[frame * 2..frame * 2 + 2],
                &mut expected[frame * 3..frame * 3 + 3],
            );
        }
        packed.batch_add(&x, 0, 2, 3, &mut out, 0, 3, 1.0);
        for (actual, expected) in out.iter().zip(expected) {
            assert!((actual - expected).abs() < 2e-5);
        }
    }
}

#[derive(Clone, Debug)]
pub struct Network {
    op: Op,
}
#[derive(Clone, Debug)]
enum Op {
    Sequence(Vec<Network>),
    Linear {
        kernels: Vec<Packed>,
        bias: Vec<f32>,
        stride: usize,
        padding: usize,
        dilation: usize,
    },
    Gru {
        weights: Vec<Packed>,
        biases: Vec<Vec<f32>>,
    },
    BiGru(Box<Network>, Box<Network>),
    Gate {
        input: usize,
        hidden: usize,
        condition: usize,
        parts: Vec<Network>,
    },
    Residual {
        input: usize,
        hidden: usize,
        condition: usize,
        stages: Vec<(Network, Network, Network)>,
        projection: Option<Box<Network>>,
    },
    Activation(String, f32),
}
// Empirical parallel thresholds: small tensors amortize poorly over rayon
// scheduling, while large tensors benefit from ~4 output chunks per worker.
const LINEAR_PARALLEL_WORK: u128 = 4_000_000;
const LINEAR_PARALLEL_MIN_FRAMES: usize = 32;
const LINEAR_CHUNKS_PER_THREAD: usize = 4;
const ELEMENTWISE_PARALLEL_ELEMENTS: usize = 64 * 1024;

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

impl Network {
    pub fn load(model: &Model, index: usize) -> Result<Self> {
        let node = model
            .nodes
            .get(index)
            .ok_or_else(|| anyhow::anyhow!("network root out of range"))?;
        let p = &node.payload;
        let c = &node.children;
        let op =
            match node.kind.as_str() {
                "modm0" => Op::Sequence(
                    c.iter()
                        .map(|i| Self::load(model, *i))
                        .collect::<Result<_>>()?,
                ),
                "modl0" | "modl1" => {
                    let (kernel, stride, padding, dilation) = if node.kind == "modl1" {
                        ensure!(
                            p.len() == 20 && u32_at(p, 16)? == 1,
                            "unsupported convolution"
                        );
                        (
                            u32_at(p, 0)? as usize,
                            u32_at(p, 4)? as usize,
                            u32_at(p, 8)? as usize,
                            u32_at(p, 12)? as usize,
                        )
                    } else {
                        ensure!(p.is_empty(), "dense payload unexpected");
                        (1, 1, 0, 1)
                    };
                    ensure!(
                        kernel > 0 && stride > 0 && dilation > 0 && padding < 1000000,
                        "invalid convolution dimensions"
                    );
                    let mut kernels = Vec::new();
                    let mut bias = Vec::new();
                    for &child in c {
                        if model.nodes[child].kind == "prim1" {
                            ensure!(bias.is_empty(), "duplicate bias");
                            bias = model.vector(child)?;
                        } else {
                            kernels.push(Packed::new(model.matrix(child)?));
                        }
                    }
                    ensure!(
                        kernels.len() == kernel
                            && kernels
                                .iter()
                                .all(|m| m.rows == kernels[0].rows && m.cols == kernels[0].cols),
                        "kernel count/shape mismatch"
                    );
                    ensure!(
                        bias.is_empty() || bias.len() == kernels[0].rows,
                        "bias size mismatch"
                    );
                    if bias.is_empty() {
                        bias.resize(kernels[0].rows, 0.0);
                    }
                    Op::Linear {
                        kernels,
                        bias,
                        stride,
                        padding,
                        dilation,
                    }
                }
                "modl3" => {
                    ensure!(p.is_empty() && c.len() == 12, "unsupported GRU");
                    let mut weights = Vec::new();
                    let mut biases = Vec::new();
                    for pair in c.chunks_exact(2) {
                        weights.push(Packed::new(model.matrix(pair[0])?));
                        biases.push(model.vector(pair[1])?);
                    }
                    let hidden = weights[0].rows;
                    let input = weights[0].cols;
                    ensure!(
                        weights.iter().enumerate().all(|(i, w)| w.rows == hidden
                            && w.cols == if i < 3 { input } else { hidden })
                            && biases.iter().all(|b| b.len() == hidden),
                        "GRU shape mismatch"
                    );
                    Op::Gru { weights, biases }
                }
                "modl6" => {
                    ensure!(
                        p.is_empty()
                            && c.len() == 2
                            && c.iter().all(|i| model.nodes[*i].kind == "modl3"),
                        "invalid BiGRU"
                    );
                    Op::BiGru(
                        Box::new(Self::load(model, c[0])?),
                        Box::new(Self::load(model, c[1])?),
                    )
                }
                "_gnc1v0" | "_ncwnv0" => {
                    ensure!(p.len() == 12, "invalid conditional network");
                    let input = u32_at(p, 0)? as usize;
                    let hidden = u32_at(p, 4)? as usize;
                    let condition = u32_at(p, 8)? as usize;
                    ensure!(input > 0 && hidden > 0, "invalid channels");
                    if node.kind == "_gnc1v0" {
                        ensure!(
                            c.len() == if condition > 0 { 2 } else { 1 },
                            "gate child count"
                        );
                        Op::Gate {
                            input,
                            hidden,
                            condition,
                            parts: c
                                .iter()
                                .map(|i| Self::load(model, *i))
                                .collect::<Result<_>>()?,
                        }
                    } else {
                        ensure!(
                            c.len() == if condition > 0 { 4 } else { 3 },
                            "residual child count"
                        );
                        let groups: Vec<_> = c[..3].iter().map(|i| &model.nodes[*i]).collect();
                        let count = groups[0].children.len();
                        ensure!(
                            count > 0
                                && groups
                                    .iter()
                                    .all(|g| g.kind == "cmpg1" && g.children.len() == count),
                            "invalid residual groups"
                        );
                        let mut stages = Vec::new();
                        for i in 0..count {
                            stages.push((
                                Self::load(model, groups[0].children[i])?,
                                Self::load(model, groups[1].children[i])?,
                                Self::load(model, groups[2].children[i])?,
                            ));
                        }
                        let projection = if condition > 0 {
                            Some(Box::new(Self::load(model, c[3])?))
                        } else {
                            None
                        };
                        Op::Residual {
                            input,
                            hidden,
                            condition,
                            stages,
                            projection,
                        }
                    }
                }
                "moda0" | "moda1" | "moda2" | "moda3" | "moda4" | "moda5" | "moda7" => {
                    ensure!(c.is_empty(), "activation children unexpected");
                    let alpha = if node.kind == "moda3" || node.kind == "moda4" {
                        ensure!(p.len() == 4, "activation parameter");
                        f32_at(p, 0)?
                    } else {
                        ensure!(p.is_empty(), "activation payload");
                        0.0
                    };
                    Op::Activation(node.kind.clone(), alpha)
                }
                _ => bail!("unsupported operator {} at node {index}", node.kind),
            };
        Ok(Self { op })
    }
    pub fn run(&self, x: &Tensor, condition: Option<&Tensor>) -> Result<Tensor> {
        self.run_inner(x, condition, true)
    }
    fn run_inner(&self, x: &Tensor, condition: Option<&Tensor>, validate: bool) -> Result<Tensor> {
        if validate {
            x.validate()?;
        }
        let y = match &self.op {
            Op::Sequence(parts) => {
                let Some((first, rest)) = parts.split_first() else {
                    return Ok(x.clone());
                };
                let mut out = first.run_inner(x, condition, false)?;
                for p in rest {
                    out = p.run_inner(&out, condition, false)?;
                }
                out
            }
            Op::Linear {
                kernels,
                bias,
                stride,
                padding,
                dilation,
            } => {
                ensure!(
                    x.channels == kernels[0].cols,
                    "linear input channels mismatch"
                );
                let extent = dilation * (kernels.len() - 1) + 1;
                let frames = if x.frames + 2 * padding < extent {
                    0
                } else {
                    (x.frames + 2 * padding - extent) / stride + 1
                };
                ensure!(
                    frames
                        .checked_mul(bias.len())
                        .is_some_and(|n| n <= 128 * 1024 * 1024),
                    "convolution output limit"
                );
                let out_channels = bias.len();
                let input_stride = *stride * x.channels;
                let mut active = Vec::new();
                for (k, _) in kernels.iter().enumerate() {
                    let offset = k as isize * *dilation as isize - *padding as isize;
                    let first = if offset >= 0 {
                        0
                    } else {
                        ((-offset + *stride as isize - 1) / *stride as isize) as usize
                    };
                    let remaining = x.frames as isize - 1 - offset;
                    if remaining < 0 || first >= frames {
                        continue;
                    }
                    let end = ((remaining / *stride as isize + 1) as usize).min(frames);
                    if end <= first {
                        continue;
                    }
                    let a_offset = ((first * *stride) as isize + offset) as usize * x.channels;
                    active.push((k, first, end, a_offset));
                }
                let work = frames as u128
                    * out_channels as u128
                    * x.channels as u128
                    * active.len() as u128;
                let fully_written = active.len() == 1
                    && active[0].0 == 0
                    && active[0].1 == 0
                    && active[0].2 == frames
                    && active[0].3 == 0;
                debug_assert!(!fully_written || frames == active[0].2);
                let mut y = if fully_written {
                    // SAFETY: the single active kernel covers every output
                    // row, and the parallel/non-parallel branches below write
                    // each row with beta = 0 before adding the bias.
                    unsafe { Tensor::uninitialized(frames, out_channels) }
                } else {
                    Tensor::zeros(frames, out_channels)
                };
                if work >= LINEAR_PARALLEL_WORK
                    && frames >= LINEAR_PARALLEL_MIN_FRAMES
                    && active.len() > 0
                {
                    let threads = rayon::current_num_threads().max(1);
                    let chunk_rows = frames.div_ceil(threads * LINEAR_CHUNKS_PER_THREAD).max(1);
                    y.data
                        .par_chunks_mut(chunk_rows * out_channels)
                        .enumerate()
                        .for_each(|(block, chunk)| {
                            let block_start = block * chunk_rows;
                            let block_end = block_start + chunk.len() / out_channels;
                            for &(kernel, first, end, a_offset) in &active {
                                let start = first.max(block_start);
                                let stop = end.min(block_end);
                                if start >= stop {
                                    continue;
                                }
                                let rows = stop - start;
                                let a = a_offset + (start - first) * input_stride;
                                let c = (start - block_start) * out_channels;
                                kernels[kernel].batch_add(
                                    &x.data,
                                    a,
                                    input_stride,
                                    rows,
                                    chunk,
                                    c,
                                    out_channels,
                                    if fully_written { 0.0 } else { 1.0 },
                                );
                            }
                            for row in chunk.chunks_exact_mut(out_channels) {
                                for (v, b) in row.iter_mut().zip(bias) {
                                    *v += *b;
                                }
                            }
                        });
                } else {
                    for &(kernel, first, end, a_offset) in &active {
                        let rows = end - first;
                        let c_offset = first * out_channels;
                        kernels[kernel].batch_add(
                            &x.data,
                            a_offset,
                            input_stride,
                            rows,
                            &mut y.data,
                            c_offset,
                            out_channels,
                            if fully_written { 0.0 } else { 1.0 },
                        );
                    }
                    for frame in 0..frames {
                        for (v, b) in y.row_mut(frame).iter_mut().zip(bias) {
                            *v += *b;
                        }
                    }
                }
                y
            }
            Op::Gru { .. } => self.run_gru(x, false)?,
            Op::BiGru(a, b) => {
                let a = a.run_gru(x, false)?;
                let b = b.run_gru(x, true)?;
                let mut y = Tensor::zeros(x.frames, a.channels + b.channels);
                for f in 0..x.frames {
                    let row = y.row_mut(f);
                    row[..a.channels].copy_from_slice(a.row(f));
                    row[a.channels..].copy_from_slice(b.row(f));
                }
                y
            }
            Op::Gate {
                input,
                hidden,
                condition: channels,
                parts,
            } => {
                ensure!(x.channels == *input, "gate channels mismatch");
                let raw = parts[0].run_inner(x, None, false)?;
                ensure!(raw.channels == hidden * 2, "gate output mismatch");
                let q = if *channels > 0 {
                    let c = condition.ok_or_else(|| anyhow::anyhow!("condition required"))?;
                    ensure!(c.channels == *channels, "condition channels mismatch");
                    let q = parts[1].run_inner(c, None, false)?;
                    ensure!(
                        q.frames == raw.frames && q.channels == raw.channels,
                        "condition shape mismatch"
                    );
                    Some(q)
                } else {
                    None
                };
                let width = *hidden;
                debug_assert!(width > 0);
                debug_assert_eq!(raw.data.len(), raw.frames * raw.channels);
                // SAFETY: each of the loops below assigns every element of
                // every output row (`out[h]` for every frame and h < width).
                let mut y = unsafe { Tensor::uninitialized(raw.frames, width) };
                let parallel = raw.frames * width >= ELEMENTWISE_PARALLEL_ELEMENTS;
                if let Some(q) = q {
                    if parallel {
                        y.data
                            .par_chunks_mut(width)
                            .zip(raw.data.par_chunks(width * 2))
                            .zip(q.data.par_chunks(width * 2))
                            .for_each(|((out, raw_row), q_row)| {
                                for h in 0..width {
                                    out[h] = (raw_row[h] + q_row[h]).tanh()
                                        * sigmoid(raw_row[width + h] + q_row[width + h]);
                                }
                            });
                    } else {
                        for ((out, raw_row), q_row) in y
                            .data
                            .chunks_exact_mut(width)
                            .zip(raw.data.chunks_exact(width * 2))
                            .zip(q.data.chunks_exact(width * 2))
                        {
                            for h in 0..width {
                                out[h] = (raw_row[h] + q_row[h]).tanh()
                                    * sigmoid(raw_row[width + h] + q_row[width + h]);
                            }
                        }
                    }
                } else if parallel {
                    y.data
                        .par_chunks_mut(width)
                        .zip(raw.data.par_chunks(width * 2))
                        .for_each(|(out, raw_row)| {
                            for h in 0..width {
                                out[h] = raw_row[h].tanh() * sigmoid(raw_row[width + h]);
                            }
                        });
                } else {
                    for (out, raw_row) in y
                        .data
                        .chunks_exact_mut(width)
                        .zip(raw.data.chunks_exact(width * 2))
                    {
                        for h in 0..width {
                            out[h] = raw_row[h].tanh() * sigmoid(raw_row[width + h]);
                        }
                    }
                }
                y
            }
            Op::Residual {
                input,
                hidden,
                condition: channels,
                stages,
                projection,
            } => {
                ensure!(x.channels == *input, "residual input channels mismatch");
                let mut y = if let Some(p) = projection {
                    let c = condition.ok_or_else(|| anyhow::anyhow!("condition required"))?;
                    ensure!(c.channels == *channels, "condition channels mismatch");
                    p.run_inner(c, None, false)?
                } else {
                    Tensor::zeros(x.frames, *hidden)
                };
                let mut current = x.clone();
                for (gate, skip, residual) in stages {
                    let mut gated = gate.run_inner(&current, condition, false)?;
                    let r = residual.run_inner(&current, None, false)?;
                    let s = skip.run_inner(&gated, None, false)?;
                    ensure!(
                        gated.frames == y.frames
                            && gated.channels == y.channels
                            && r.frames == y.frames
                            && r.channels == y.channels
                            && s.frames == y.frames
                            && s.channels == y.channels,
                        "residual branch mismatch"
                    );
                    if y.data.len() >= ELEMENTWISE_PARALLEL_ELEMENTS {
                        y.data
                            .par_iter_mut()
                            .zip(s.data.par_iter())
                            .for_each(|(a, b)| *a += *b);
                        gated
                            .data
                            .par_iter_mut()
                            .zip(r.data.par_iter())
                            .for_each(|(a, b)| *a += *b);
                    } else {
                        for (a, b) in y.data.iter_mut().zip(s.data) {
                            *a += b;
                        }
                        for (a, b) in gated.data.iter_mut().zip(r.data) {
                            *a += b;
                        }
                    }
                    current = gated;
                }
                y
            }
            Op::Activation(kind, alpha) => {
                // SAFETY: both paths below write every element of `y.data`
                // exactly once by zipping it with the complete `x.data`.
                let mut y = unsafe { Tensor::uninitialized(x.frames, x.channels) };
                debug_assert_eq!(y.data.len(), x.data.len());
                let alpha = *alpha;
                let apply = |v: f32| match kind.as_str() {
                    "moda0" => v.max(0.0),
                    "moda1" => v.tanh(),
                    "moda2" => sigmoid(v),
                    "moda3" => {
                        if v > 0.0 {
                            v
                        } else {
                            alpha * v
                        }
                    }
                    "moda4" => v.max(0.0) + (alpha * v.exp_m1()).min(0.0),
                    "moda7" => v * sigmoid(v),
                    _ => v,
                };
                if y.data.len() >= ELEMENTWISE_PARALLEL_ELEMENTS {
                    y.data
                        .par_iter_mut()
                        .zip(&x.data)
                        .for_each(|(out, value)| *out = apply(*value));
                } else {
                    for (out, value) in y.data.iter_mut().zip(&x.data) {
                        *out = apply(*value);
                    }
                }
                y
            }
        };
        if validate {
            y.validate()?;
        }
        Ok(y)
    }
    fn run_gru(&self, x: &Tensor, reverse: bool) -> Result<Tensor> {
        let Op::Gru { weights, biases } = &self.op else {
            bail!("expected GRU")
        };
        ensure!(x.channels == weights[0].cols, "GRU input channels mismatch");
        let hidden = weights[0].rows;
        let mut state = vec![0.0; hidden];
        let mut output = Tensor::zeros(x.frames, hidden);
        let mut input_gates = vec![0.0; x.frames * 3 * hidden];
        for gate in 0..3 {
            weights[gate].batch_add(
                &x.data,
                0,
                x.channels,
                x.frames,
                &mut input_gates,
                gate * hidden,
                3 * hidden,
                0.0,
            );
        }
        let mut q = vec![vec![0.0; hidden]; 3];
        for t in 0..x.frames {
            let f = if reverse { x.frames - 1 - t } else { t };
            let input = &input_gates[f * 3 * hidden..(f + 1) * 3 * hidden];
            for i in 0..3 {
                q[i].fill(0.0);
                weights[i + 3].add(&state, &mut q[i]);
            }
            for h in 0..hidden {
                let reset = sigmoid(biases[0][h] + biases[3][h] + input[h] + q[0][h]);
                let update = sigmoid(biases[1][h] + biases[4][h] + input[hidden + h] + q[1][h]);
                let candidate =
                    (reset * (biases[5][h] + q[2][h]) + input[2 * hidden + h] + biases[2][h])
                        .tanh();
                state[h] = update * state[h] + (1.0 - update) * candidate;
            }
            output.row_mut(f).copy_from_slice(&state);
        }
        Ok(output)
    }
}
