//! AVX2 convolution with ordered accumulation.
use super::{
    ConvolutionConfig, ConvolutionError, OUTPUT_BLOCK, PackedWeights, check_cancelled, source_row,
};
use crate::synthesis::execution::Cancellation;
use std::arch::x86_64::*;

#[target_feature(enable = "avx2,fma")]
unsafe fn load(values: &[f32]) -> __m256 {
    if values.len() == 8 {
        return unsafe { _mm256_loadu_ps(values.as_ptr()) };
    }
    let mut padded = [0.0; 8];
    padded[..values.len()].copy_from_slice(values);
    unsafe { _mm256_loadu_ps(padded.as_ptr()) }
}

#[target_feature(enable = "avx2,fma")]
unsafe fn store(value: __m256, target: &mut [f32]) {
    if target.len() == 8 {
        unsafe { _mm256_storeu_ps(target.as_mut_ptr(), value) };
        return;
    }
    let mut padded = [0.0; 8];
    unsafe { _mm256_storeu_ps(padded.as_mut_ptr(), value) };
    target.copy_from_slice(&padded[..target.len()]);
}

#[target_feature(enable = "avx2,fma")]
unsafe fn accumulate_one(weights: &[f32], source: &[f32], sum: &mut __m256) {
    for (weights, &sample) in weights.as_chunks::<8>().0.iter().zip(source) {
        let w = unsafe { _mm256_loadu_ps(weights.as_ptr()) };
        *sum = _mm256_fmadd_ps(w, _mm256_set1_ps(sample), *sum);
    }
}

#[target_feature(enable = "avx2,fma")]
unsafe fn accumulate_four(weights: &[f32], source: [&[f32]; 4], sums: &mut [__m256; 4]) {
    for (i, weights) in weights.as_chunks::<8>().0.iter().enumerate() {
        let w = unsafe { _mm256_loadu_ps(weights.as_ptr()) };
        let a = _mm256_set1_ps(source[0][i]);
        let b = _mm256_set1_ps(source[1][i]);
        let c = _mm256_set1_ps(source[2][i]);
        let d = _mm256_set1_ps(source[3][i]);
        sums[0] = _mm256_fmadd_ps(w, a, sums[0]);
        sums[1] = _mm256_fmadd_ps(w, b, sums[1]);
        sums[2] = _mm256_fmadd_ps(w, c, sums[2]);
        sums[3] = _mm256_fmadd_ps(w, d, sums[3]);
    }
}

#[target_feature(enable = "avx2,fma")]
unsafe fn accumulate_one_pair(
    w0: &[f32],
    w1: &[f32],
    source: &[f32],
    sum0: &mut __m256,
    sum1: &mut __m256,
) {
    for ((w0, w1), &sample) in w0
        .as_chunks::<8>()
        .0
        .iter()
        .zip(w1.as_chunks::<8>().0.iter())
        .zip(source)
    {
        let a = _mm256_set1_ps(sample);
        let v0 = unsafe { _mm256_loadu_ps(w0.as_ptr()) };
        let v1 = unsafe { _mm256_loadu_ps(w1.as_ptr()) };
        *sum0 = _mm256_fmadd_ps(v0, a, *sum0);
        *sum1 = _mm256_fmadd_ps(v1, a, *sum1);
    }
}

#[target_feature(enable = "avx2,fma")]
unsafe fn accumulate_four_pair(
    w0: &[f32],
    w1: &[f32],
    source: [&[f32]; 4],
    sums0: &mut [__m256; 4],
    sums1: &mut [__m256; 4],
) {
    for (i, (w0, w1)) in w0
        .as_chunks::<8>()
        .0
        .iter()
        .zip(w1.as_chunks::<8>().0.iter())
        .enumerate()
    {
        let v0 = unsafe { _mm256_loadu_ps(w0.as_ptr()) };
        let v1 = unsafe { _mm256_loadu_ps(w1.as_ptr()) };
        let a = _mm256_set1_ps(source[0][i]);
        let b = _mm256_set1_ps(source[1][i]);
        let c = _mm256_set1_ps(source[2][i]);
        let d = _mm256_set1_ps(source[3][i]);
        sums0[0] = _mm256_fmadd_ps(v0, a, sums0[0]);
        sums0[1] = _mm256_fmadd_ps(v0, b, sums0[1]);
        sums0[2] = _mm256_fmadd_ps(v0, c, sums0[2]);
        sums0[3] = _mm256_fmadd_ps(v0, d, sums0[3]);
        sums1[0] = _mm256_fmadd_ps(v1, a, sums1[0]);
        sums1[1] = _mm256_fmadd_ps(v1, b, sums1[1]);
        sums1[2] = _mm256_fmadd_ps(v1, c, sums1[2]);
        sums1[3] = _mm256_fmadd_ps(v1, d, sums1[3]);
    }
}

#[target_feature(enable = "avx2,fma")]
unsafe fn store_sum(
    mut sum: __m256,
    bias: Option<__m256>,
    output: &mut [f32],
    outputs: usize,
    frame: usize,
    channel: usize,
    width: usize,
) {
    if let Some(bias) = bias {
        sum = _mm256_add_ps(sum, bias);
    }
    let first = frame * outputs + channel;
    unsafe { store(sum, &mut output[first..first + width]) };
}

#[target_feature(enable = "avx2,fma")]
unsafe fn execute_block_single(
    weights: &[f32],
    block: usize,
    inputs: usize,
    outputs: usize,
    frames: usize,
    config: ConvolutionConfig,
    pending: &[f32],
    first_frame: usize,
    output: &mut [f32],
    bias: Option<&[f32]>,
    cancel: Option<&Cancellation>,
) -> Result<(), ConvolutionError> {
    let channel = block * OUTPUT_BLOCK;
    let width = (outputs - channel).min(OUTPUT_BLOCK);
    let bias = bias.map(|b| unsafe { load(&b[channel..channel + width]) });
    let mut frame = 0;
    while frames - frame >= 4 {
        if frame.is_multiple_of(32) {
            check_cancelled(cancel)?;
        }
        let mut sums = [_mm256_setzero_ps(); 4];
        for (tap, w) in weights.chunks_exact(inputs * OUTPUT_BLOCK).enumerate() {
            let rows: [_; 4] = std::array::from_fn(|row| {
                source_row(pending, first_frame + frame + row, tap, inputs, config)
            });
            if let [Some(a), Some(b), Some(c), Some(d)] = rows {
                unsafe { accumulate_four(w, [a, b, c, d], &mut sums) };
            } else {
                for (sum, row) in sums.iter_mut().zip(rows) {
                    if let Some(row) = row {
                        unsafe { accumulate_one(w, row, sum) };
                    }
                }
            }
        }
        for (row, sum) in sums.into_iter().enumerate() {
            unsafe {
                store_sum(sum, bias, output, outputs, frame + row, channel, width);
            }
        }
        frame += 4;
    }
    for frame in frame..frames {
        let mut sum = _mm256_setzero_ps();
        for (tap, w) in weights.chunks_exact(inputs * OUTPUT_BLOCK).enumerate() {
            if let Some(row) = source_row(pending, first_frame + frame, tap, inputs, config) {
                unsafe { accumulate_one(w, row, &mut sum) };
            }
        }
        unsafe { store_sum(sum, bias, output, outputs, frame, channel, width) };
    }
    Ok(())
}

#[target_feature(enable = "avx2,fma")]
unsafe fn execute_block_pair(
    w0: &[f32],
    w1: &[f32],
    block: usize,
    inputs: usize,
    outputs: usize,
    frames: usize,
    config: ConvolutionConfig,
    pending: &[f32],
    first_frame: usize,
    output: &mut [f32],
    bias: Option<&[f32]>,
    cancel: Option<&Cancellation>,
) -> Result<(), ConvolutionError> {
    let channel = block * OUTPUT_BLOCK;
    let width = (outputs - channel).min(OUTPUT_BLOCK);
    let next_channel = channel + OUTPUT_BLOCK;
    let next_width = (outputs - next_channel).min(OUTPUT_BLOCK);
    let bias0 = bias.map(|b| unsafe { load(&b[channel..channel + width]) });
    let bias1 = bias.map(|b| unsafe { load(&b[next_channel..next_channel + next_width]) });
    let mut frame = 0;
    while frames - frame >= 4 {
        if frame.is_multiple_of(32) {
            check_cancelled(cancel)?;
        }
        let mut sums0 = [_mm256_setzero_ps(); 4];
        let mut sums1 = [_mm256_setzero_ps(); 4];
        for (tap, (w0, w1)) in w0
            .chunks_exact(inputs * OUTPUT_BLOCK)
            .zip(w1.chunks_exact(inputs * OUTPUT_BLOCK))
            .enumerate()
        {
            let rows: [_; 4] = std::array::from_fn(|row| {
                source_row(pending, first_frame + frame + row, tap, inputs, config)
            });
            if let [Some(a), Some(b), Some(c), Some(d)] = rows {
                unsafe {
                    accumulate_four_pair(w0, w1, [a, b, c, d], &mut sums0, &mut sums1);
                }
            } else {
                for (index, row) in rows.iter().enumerate() {
                    if let Some(row) = row {
                        unsafe {
                            accumulate_one_pair(
                                w0,
                                w1,
                                row,
                                &mut sums0[index],
                                &mut sums1[index],
                            );
                        }
                    }
                }
            }
        }
        for row in 0..4 {
            unsafe {
                store_sum(
                    sums0[row],
                    bias0,
                    output,
                    outputs,
                    frame + row,
                    channel,
                    width,
                );
                store_sum(
                    sums1[row],
                    bias1,
                    output,
                    outputs,
                    frame + row,
                    next_channel,
                    next_width,
                );
            }
        }
        frame += 4;
    }
    for frame in frame..frames {
        let mut sum0 = _mm256_setzero_ps();
        let mut sum1 = _mm256_setzero_ps();
        for (tap, (w0, w1)) in w0
            .chunks_exact(inputs * OUTPUT_BLOCK)
            .zip(w1.chunks_exact(inputs * OUTPUT_BLOCK))
            .enumerate()
        {
            if let Some(row) = source_row(pending, first_frame + frame, tap, inputs, config) {
                unsafe { accumulate_one_pair(w0, w1, row, &mut sum0, &mut sum1) };
            }
        }
        unsafe {
            store_sum(sum0, bias0, output, outputs, frame, channel, width);
            store_sum(sum1, bias1, output, outputs, frame, next_channel, next_width);
        }
    }
    Ok(())
}

#[target_feature(enable = "avx2,fma")]
pub(super) unsafe fn execute_frames(
    packed: &PackedWeights,
    config: ConvolutionConfig,
    pending: &[f32],
    first_frame: usize,
    output: &mut [f32],
    bias: Option<&[f32]>,
    cancel: Option<&Cancellation>,
) -> Result<(), ConvolutionError> {
    let inputs = packed.input_channels();
    let outputs = packed.output_channels();
    let frames = output.len() / outputs;
    let blocks: Vec<&[f32]> = packed.blocks().collect();
    let mut block = 0usize;
    while block + 1 < blocks.len() {
        check_cancelled(cancel)?;
        unsafe {
            execute_block_pair(
                blocks[block],
                blocks[block + 1],
                block,
                inputs,
                outputs,
                frames,
                config,
                pending,
                first_frame,
                output,
                bias,
                cancel,
            )?;
        }
        block += 2;
    }
    if block < blocks.len() {
        check_cancelled(cancel)?;
        unsafe {
            execute_block_single(
                blocks[block],
                block,
                inputs,
                outputs,
                frames,
                config,
                pending,
                first_frame,
                output,
                bias,
                cancel,
            )?;
        }
    }
    check_cancelled(cancel)
}

#[target_feature(enable = "avx2,fma")]
pub(super) unsafe fn accumulate(
    packed: &PackedWeights,
    tap: usize,
    source: &[f32],
    target: &mut [f32],
) {
    let first = tap * packed.input_channels() * OUTPUT_BLOCK;
    let end = first + packed.input_channels() * OUTPUT_BLOCK;
    let blocks: Vec<&[f32]> = packed.blocks().collect();
    let outputs = packed.output_channels();
    let mut block = 0usize;
    while block + 1 < blocks.len() {
        let channel0 = block * OUTPUT_BLOCK;
        let channel1 = channel0 + OUTPUT_BLOCK;
        let width0 = (outputs - channel0).min(OUTPUT_BLOCK);
        let width1 = (outputs - channel1).min(OUTPUT_BLOCK);
        let mut sum0 = unsafe { load(&target[channel0..channel0 + width0]) };
        let mut sum1 = unsafe { load(&target[channel1..channel1 + width1]) };
        unsafe {
            accumulate_one_pair(
                &blocks[block][first..end],
                &blocks[block + 1][first..end],
                source,
                &mut sum0,
                &mut sum1,
            );
            store(sum0, &mut target[channel0..channel0 + width0]);
            store(sum1, &mut target[channel1..channel1 + width1]);
        }
        block += 2;
    }
    if block < blocks.len() {
        let channel = block * OUTPUT_BLOCK;
        let width = (outputs - channel).min(OUTPUT_BLOCK);
        let mut sum = unsafe { load(&target[channel..channel + width]) };
        unsafe {
            accumulate_one(&blocks[block][first..end], source, &mut sum);
            store(sum, &mut target[channel..channel + width]);
        }
    }
}
