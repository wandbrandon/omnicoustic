//! A cache of autotune results, keyed by the solver's whole input (the
//! original's `Cache::Leaf` does the same on its parameter block): the same
//! stop, key, slot settings and tuning give the same result, so a second
//! preset that keeps a stop's settings, a registration change and the
//! second brightness run of identical pipes cost nothing.
//!
//! The key is the input's bits, so only identical inputs share a result and
//! the result is what [`autotune::run`] would give. Threads may solve the
//! same key at once; they get the same answer, the first stored wins.

use super::autotune::{self, AutoTuneError, AutoTuneInput, AutoTuneResult};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

/// The bits of an [`AutoTuneInput`]: every field in order, floats by their
/// bit patterns, vectors prefixed by their length.
fn key(q: &AutoTuneInput) -> Vec<u64> {
    let mut k = Vec::with_capacity(32 + 12 * q.modes.frequency.len());
    let f = |k: &mut Vec<u64>, x: f64| k.push(x.to_bits());
    let v = |k: &mut Vec<u64>, xs: &[f64]| {
        k.push(xs.len() as u64);
        k.extend(xs.iter().map(|x| x.to_bits()));
    };
    for x in [q.air_density, q.windway, q.cutup, q.mouth_width, q.bore_area, q.jet_offset] {
        f(&mut k, x);
    }
    k.push(u64::from(q.jet_model));
    for x in [q.spreading, q.velocity_factor, q.jet_speed, q.bernoulli, q.jet_gain, q.drive_scale] {
        f(&mut k, x);
    }
    v(&mut k, &q.mouth_weight);
    for x in [q.nominal_pressure, q.host_rate, q.sample_rate, q.band_limit, q.fundamental] {
        f(&mut k, x);
    }
    k.push(u64::from(q.mouth_filter as u32));
    let m = &q.modes;
    for xs in [&m.frequency, &m.quality, &m.mouth_a, &m.mouth_b, &m.end_c, &m.end_d, &m.start_weight] {
        v(&mut k, xs);
    }
    f(&mut k, m.length);
    v(&mut k, &q.mode_frequencies);
    k.push(u64::from(q.output_channels));
    k.push(q.output_stages.len() as u64);
    for s in &q.output_stages {
        k.push(u64::from(s.gain.to_bits()));
        k.extend(s.coefficients.iter().map(|c| u64::from(c.to_bits())));
    }
    k
}

type Solved = Arc<Result<AutoTuneResult, AutoTuneError>>;

/// Autotune results by input.
#[derive(Debug, Default)]
pub struct AutoTuneCache {
    solved: Mutex<HashMap<Vec<u64>, Solved>>,
}

impl AutoTuneCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// [`autotune::run`], from the cache when this input was solved before.
    pub fn run(&self, input: &AutoTuneInput) -> Result<AutoTuneResult, AutoTuneError> {
        let key = key(input);
        let lock = || self.solved.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(hit) = lock().get(&key) {
            return (**hit).clone();
        }
        let result = autotune::run(input);
        lock().entry(key).or_insert_with(|| Arc::new(result.clone()));
        result
    }

    /// How many distinct inputs are held.
    pub fn len(&self) -> usize {
        self.solved.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
