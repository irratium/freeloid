use rustfft::{Fft, FftPlanner};
use std::{cell::RefCell, collections::HashMap, sync::Arc};

thread_local! {
    static PLANS: RefCell<HashMap<usize, (Arc<dyn Fft<f32>>, Arc<dyn Fft<f32>>)>> =
        RefCell::new(HashMap::new());
}

pub(crate) fn plans(size: usize) -> (Arc<dyn Fft<f32>>, Arc<dyn Fft<f32>>) {
    PLANS.with(|plans| {
        let mut plans = plans.borrow_mut();
        if let Some((forward, inverse)) = plans.get(&size) {
            return (Arc::clone(forward), Arc::clone(inverse));
        }
        let mut planner = FftPlanner::<f32>::new();
        let forward = planner.plan_fft_forward(size);
        let inverse = planner.plan_fft_inverse(size);
        plans.insert(size, (Arc::clone(&forward), Arc::clone(&inverse)));
        (forward, inverse)
    })
}
