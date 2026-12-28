//! Parallel helpers built on rayon.
//!
//! The reference implementation runs independent frame/vector work on a
//! thread pool. Rayon's work-stealing scheduler provides the same semantics
//! without changing any floating-point results, because every unit of work
//! writes to disjoint outputs.

use rayon::prelude::*;

/// Maps independent indices to results in parallel, preserving order.
pub fn parallel_map<T, F>(count: usize, f: F) -> Vec<T>
where
    T: Send,
    F: Fn(usize) -> T + Sync + Send,
{
    (0..count).into_par_iter().map(f).collect()
}

/// Runs `f(index, row)` over mutable rows in parallel.
pub fn parallel_for_rows<T, F>(rows: &mut [T], f: F)
where
    T: Send,
    F: Fn(usize, &mut T) + Sync + Send,
{
    rows.par_iter_mut()
        .enumerate()
        .for_each(|(index, row)| f(index, row));
}
