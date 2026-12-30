//! Parallelize independent frames, retaining the reduction order of every dot.

use super::{Affine, MatrixError, baseline_dot};
use crate::synthesis::{
    execution::{self, Cancellation},
    inference::parallel,
};
use rayon::prelude::*;

const MIN_PARALLEL_MACS: usize = 2 * 1024 * 1024;
const MIN_TASK_MACS: usize = 256 * 1024;

impl Affine {
    pub(super) fn execute_frames(
        &self,
        input: &[f32],
        output: &mut [f32],
        frames: usize,
    ) -> Result<(), MatrixError> {
        // GRU/sample loops call one frame at a time. Keep them free of pool
        // dispatch and per-call TLS cloning; their outer loops check cancellation.
        if frames < 8 {
            return self.execute_block(input, output, None);
        }
        let cancellation = execution::current();
        let macs = self.input_channels().saturating_mul(self.output_channels());
        if frames.saturating_mul(macs) < MIN_PARALLEL_MACS {
            return self.execute_block(input, output, cancellation.as_ref());
        }
        let pool = parallel::pool().map_err(MatrixError::Parallel)?;
        let grain = frames
            .div_ceil(pool.current_num_threads() * 2)
            .max(MIN_TASK_MACS.div_ceil(macs))
            .min(frames);
        if pool.current_num_threads() == 1 || grain == frames {
            return self.execute_block(input, output, cancellation.as_ref());
        }
        #[cfg(feature = "synth-profile")]
        let work = crate::synthesis::profiling::parallel_work("kernel.affine.blocks");
        pool.install(|| {
            output
                .par_chunks_mut(grain * self.output_channels())
                .enumerate()
                .try_for_each(|(index, target)| {
                    let first = index * grain * self.input_channels();
                    let count = target.len() / self.output_channels() * self.input_channels();
                    #[cfg(feature = "synth-profile")]
                    return work.measure(|| {
                        self.execute_block(
                            &input[first..first + count],
                            target,
                            cancellation.as_ref(),
                        )
                    });
                    #[cfg(not(feature = "synth-profile"))]
                    self.execute_block(&input[first..first + count], target, cancellation.as_ref())
                })
        })
    }

    fn execute_block(
        &self,
        input: &[f32],
        output: &mut [f32],
        cancellation: Option<&Cancellation>,
    ) -> Result<(), MatrixError> {
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma") {
            // SAFETY: the feature check above guarantees AVX2 and FMA support.
            unsafe {
                return self.execute_block_avx2(input, output, cancellation);
            }
        }
        self.execute_block_scalar(input, output, cancellation)
    }

    fn execute_block_scalar(
        &self,
        input: &[f32],
        output: &mut [f32],
        cancellation: Option<&Cancellation>,
    ) -> Result<(), MatrixError> {
        for (input, output) in input
            .chunks_exact(self.input_channels())
            .zip(output.chunks_exact_mut(self.output_channels()))
        {
            if cancellation.is_some_and(Cancellation::is_cancelled) {
                return Err(MatrixError::Cancelled);
            }
            for (channel, target) in output.iter_mut().enumerate() {
                let mut value = baseline_dot(self.matrix.row(channel), input);
                // Bias remains after the dot product, matching the scalar path.
                if let Some(bias) = &self.bias {
                    value += bias[channel];
                }
                *target = value;
            }
        }
        Ok(())
    }

    #[cfg(target_arch = "x86_64")]
    #[allow(unsafe_op_in_unsafe_fn)]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn execute_block_avx2(
        &self,
        input: &[f32],
        output: &mut [f32],
        cancellation: Option<&Cancellation>,
    ) -> Result<(), MatrixError> {
        use std::arch::x86_64::*;

        #[target_feature(enable = "avx2,fma")]
        #[allow(unsafe_op_in_unsafe_fn)]
        unsafe fn dot(weights: &[f32], input: &[f32]) -> f32 {
            let mut acc0 = _mm256_setzero_ps();
            let mut acc1 = _mm256_setzero_ps();
            let mut acc2 = _mm256_setzero_ps();
            let mut acc3 = _mm256_setzero_ps();
            let chunks = weights.len() / 32;
            let mut offset = 0usize;
            for _ in 0..chunks {
                let w = weights.as_ptr().add(offset);
                let x = input.as_ptr().add(offset);
                acc0 = _mm256_fmadd_ps(
                    _mm256_loadu_ps(w),
                    _mm256_loadu_ps(x),
                    acc0,
                );
                acc1 = _mm256_fmadd_ps(
                    _mm256_loadu_ps(w.add(8)),
                    _mm256_loadu_ps(x.add(8)),
                    acc1,
                );
                acc2 = _mm256_fmadd_ps(
                    _mm256_loadu_ps(w.add(16)),
                    _mm256_loadu_ps(x.add(16)),
                    acc2,
                );
                acc3 = _mm256_fmadd_ps(
                    _mm256_loadu_ps(w.add(24)),
                    _mm256_loadu_ps(x.add(24)),
                    acc3,
                );
                offset += 32;
            }
            let mut acc = _mm256_add_ps(_mm256_add_ps(acc0, acc1), _mm256_add_ps(acc2, acc3));
            while offset + 8 <= weights.len() {
                acc = _mm256_fmadd_ps(
                    _mm256_loadu_ps(weights.as_ptr().add(offset)),
                    _mm256_loadu_ps(input.as_ptr().add(offset)),
                    acc,
                );
                offset += 8;
            }
            let mut lanes = [0.0_f32; 8];
            _mm256_storeu_ps(lanes.as_mut_ptr(), acc);
            let mut sum = ((lanes[0] + lanes[1]) + (lanes[2] + lanes[3]))
                + ((lanes[4] + lanes[5]) + (lanes[6] + lanes[7]));
            for index in offset..weights.len() {
                sum += weights[index] * input[index];
            }
            sum
        }

        let inputs = self.input_channels();
        let outputs = self.output_channels();
        let frames = input.len() / inputs;
        for channel in 0..outputs {
            if cancellation.is_some_and(Cancellation::is_cancelled) {
                return Err(MatrixError::Cancelled);
            }
            let weights = self.matrix.row(channel);
            let bias = self.bias.as_ref().map_or(0.0, |bias| bias[channel]);
            for frame in 0..frames {
                let source = &input[frame * inputs..(frame + 1) * inputs];
                output[frame * outputs + channel] = dot(weights, source) + bias;
            }
        }
        Ok(())
    }
}
