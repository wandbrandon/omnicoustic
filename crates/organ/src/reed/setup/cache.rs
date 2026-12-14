//! A cache of autotune results keyed by the solver's whole input, so a
//! rebuilt pipe (a registration change, another preset with the same
//! settings) does not solve again.

use super::autotune::{TuneError, TuneInput, TuneResult, run};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

fn key(input: &TuneInput) -> Vec<u64> {
    let mut k = Vec::new();
    let mut push = |x: f64| k.push(x.to_bits());
    push(f64::from(input.model as u32));
    for v in [
        input.start_omega,
        input.q,
        input.softness,
        input.coupling,
        input.opening_gain,
        input.pressure_nominal,
        input.sample_rate,
        input.frequency,
        input.band_limit,
        f64::from(input.flow_filter as u32),
    ] {
        push(v);
    }
    let m = &input.modes;
    for list in [
        &m.pole_re,
        &m.pole_im,
        &m.integral_im,
        &m.integral_re,
        &m.drive_re,
        &m.drive_im,
        &m.radiation_re,
        &m.radiation_im,
    ] {
        push(list.len() as f64);
        for &v in list {
            push(v);
        }
    }
    push(m.feed_through_reed);
    push(m.feed_through_radiated);
    for s in &input.output_sections {
        for &v in s.numerator.iter().chain(&s.denominator) {
            push(f64::from(v));
        }
    }
    if let Some(w) = &input.warm {
        for &v in w {
            push(v);
        }
    }
    k
}

/// The results found so far.
#[derive(Debug, Default)]
pub struct TuneCache {
    results: Mutex<HashMap<Vec<u64>, Arc<Result<Option<TuneResult>, TuneError>>>>,
}

impl TuneCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// The autotune of `input`, from the cache or solved.
    pub fn run(&self, input: &TuneInput) -> Result<Option<TuneResult>, TuneError> {
        let k = key(input);
        if let Some(found) = self.results.lock().unwrap_or_else(PoisonError::into_inner).get(&k) {
            return (**found).clone();
        }
        let result = run(input);
        self.results.lock().unwrap_or_else(PoisonError::into_inner).insert(k, Arc::new(result.clone()));
        result
    }

    pub fn len(&self) -> usize {
        self.results.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
