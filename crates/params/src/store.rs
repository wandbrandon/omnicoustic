//! Lock-free parameter store for the host-visible parameters.
//!
//! Not a translation: the original keeps values in its user-state object
//! behind its own synchronisation. This store gives the plugin, UI and
//! audio threads a shared view without locks or allocation after
//! construction:
//!
//! * values are `f32` bits in `AtomicU32` (relaxed loads/stores; each
//!   parameter is independent, as in a host automation lane);
//! * every write sets a bit in an `AtomicU64` dirty bitmap and bumps a
//!   generation counter (release), so a UI can poll cheaply and drain the
//!   changed indices (acquire);
//! * normalized ⇄ value conversion uses interpolators built once at
//!   construction from the recovered table.
use crate::curve::Interpolator;
use crate::table::{ParamRef, public_params};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[derive(Debug)]
pub struct ParamInfo {
    pub(crate) param_ref: ParamRef,
    pub(crate) identifier: String,
    pub(crate) interpolator: Option<Interpolator>,
    pub(crate) default: f32,
}

#[derive(Debug)]
pub struct ParamStore {
    info: Vec<ParamInfo>,
    values: Vec<AtomicU32>,
    dirty: Vec<AtomicU64>,
    generation: AtomicU64,
}

impl Default for ParamStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ParamStore {
    /// One entry per public parameter, in host order, at its default value.
    pub fn new() -> Self {
        let info: Vec<ParamInfo> = public_params()
            .iter()
            .map(|p| {
                let r = p.param_ref();
                let slot = r.slot();
                let interpolator = slot.and_then(|s| s.interpolator().ok());
                ParamInfo {
                    param_ref: r,
                    identifier: p.identifier(),
                    default: slot.map_or(0.0, |s| s.default),
                    interpolator,
                }
            })
            .collect();
        let values = info.iter().map(|i| AtomicU32::new(i.default.to_bits())).collect();
        let dirty = (0..info.len().div_ceil(64)).map(|_| AtomicU64::new(0)).collect();
        ParamStore { info, values, dirty, generation: AtomicU64::new(0) }
    }

    pub fn len(&self) -> usize {
        self.info.len()
    }

    pub fn is_empty(&self) -> bool {
        self.info.is_empty()
    }

    pub fn info(&self, index: usize) -> &ParamInfo {
        &self.info[index]
    }

    pub fn index_of_identifier(&self, identifier: &str) -> Option<usize> {
        self.info.iter().position(|i| i.identifier == identifier)
    }

    /// Audio-thread safe. An index past the end reads 0.
    pub fn value(&self, index: usize) -> f32 {
        self.values.get(index).map_or(0.0, |v| f32::from_bits(v.load(Ordering::Relaxed)))
    }

    /// Audio-thread safe; marks the parameter changed. An index past the end is ignored.
    pub fn set_value(&self, index: usize, value: f32) {
        let Some(slot) = self.values.get(index) else { return };
        let old = slot.swap(value.to_bits(), Ordering::Relaxed);
        if old != value.to_bits() {
            self.dirty[index / 64].fetch_or(1 << (index % 64), Ordering::Release);
            self.generation.fetch_add(1, Ordering::Release);
        }
    }

    /// The value's position in 0..=1; a value outside its range reads as the nearer end.
    pub fn normalized(&self, index: usize) -> f32 {
        let v = self.value(index);
        match &self.info[index].interpolator {
            Some(i) => i.to_normalized(v).unwrap_or(0.0).clamp(0.0, 1.0),
            None => v,
        }
    }

    /// Sets the value at a position, kept to 0..=1; a NaN is ignored.
    pub fn set_normalized(&self, index: usize, normalized: f32) {
        if normalized.is_nan() {
            return;
        }
        let normalized = normalized.clamp(0.0, 1.0);
        let v = match &self.info[index].interpolator {
            Some(i) => i.from_normalized(normalized).unwrap_or(normalized),
            None => normalized,
        };
        self.set_value(index, v);
    }

    pub fn reset(&self, index: usize) {
        self.set_value(index, self.info[index].default);
    }

    /// Display text ([`crate::format_value`]) for the current value.
    pub fn text(&self, index: usize, unit: crate::format::UnitText) -> String {
        crate::format::format_value(&self.info[index].param_ref, self.value(index) as f64, unit)
    }

    /// Changes counter; compare with a remembered value to skip polling.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Calls `f` for each parameter changed since the previous drain.
    pub fn drain_changes(&self, mut f: impl FnMut(usize)) {
        for (w, word) in self.dirty.iter().enumerate() {
            let mut bits = word.swap(0, Ordering::Acquire);
            while bits != 0 {
                let b = bits.trailing_zeros() as usize;
                f(w * 64 + b);
                bits &= bits - 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn defaults_and_change_notification() {
        let s = ParamStore::new();
        assert_eq!(s.len(), public_params().len());
        let vol = s.index_of_identifier("volume").expect("volume is public");
        assert_eq!(s.value(vol), 0.0);
        let g = s.generation();
        s.set_value(vol, -6.0);
        assert!(s.generation() > g);
        let mut seen = Vec::new();
        s.drain_changes(|i| seen.push(i));
        assert_eq!(seen, [vol]);
        s.drain_changes(|_| panic!("drained twice"));
        s.set_value(vol, -6.0);
        s.drain_changes(|_| panic!("unchanged writes do not notify"));
    }

    #[test]
    fn normalized_round_trip_through_curves() {
        let s = ParamStore::new();
        for i in 0..s.len() {
            if s.info(i).interpolator.is_none() {
                continue;
            }
            for n in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
                s.set_normalized(i, n);
                let back = s.normalized(i);
                let discrete = matches!(s.info(i).interpolator, Some(Interpolator::Discrete(_)));
                if !discrete {
                    assert!((back - n).abs() < 2e-3, "{} {n} {back}", s.info(i).identifier);
                }
            }
        }
    }

    #[test]
    fn concurrent_writers_and_reader() {
        let s = Arc::new(ParamStore::new());
        let threads: Vec<_> = (0..4)
            .map(|t| {
                let s = s.clone();
                std::thread::spawn(move || {
                    for k in 0..1000 {
                        let i = (t * 7 + k) % s.len();
                        s.set_normalized(i, (k % 10) as f32 / 10.0);
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let mut n = 0;
        s.drain_changes(|_| n += 1);
        assert!(n > 0 && n <= s.len());
    }
}
