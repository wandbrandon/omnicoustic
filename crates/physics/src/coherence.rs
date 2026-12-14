//! Phase coherence between strikes.
//!
//! The instrument keeps a ring of the last eight strikes: for each, up to
//! twelve partials below 2 kHz (component 0 of the first rows of its merged
//! table: frequency, amplitude, phase), its key and its start time. A new
//! strike (strike value above 0.01) is recorded, then compared with every
//! other recorded strike of another key that started at most 50 ms ago:
//! a partial within ±0.72 % of one of the other's, both louder than 1e−5
//! and within a factor four of each other, has every component of its row
//! (and of its row in the second array) turned by
//! `Δ = φ_other + 2π·f_other·(t_other − t_new) − φ_new + π/3`, so it starts
//! in step with the other's; one side of the pair is then silenced in the
//! ring so it is not matched again.

/// Where a strike enters the ring: the ring, the strike's offset in its
/// block (unrounded) and its register's start delay, which the note-on
/// adds into the generator start offset.
#[derive(Debug)]
pub struct Timing<'a> {
    pub ring: &'a mut Coherence,
    pub offset: u32,
    pub register: Option<crate::note_on::RegisterDelay>,
}

const SLOTS: usize = 8;
const PARTIALS: usize = 12;

#[derive(Debug, Clone, Copy, Default)]
struct Slot {
    count: usize,
    freq: [f32; PARTIALS],
    amp: [f32; PARTIALS],
    phase: [f32; PARTIALS],
    /// Seconds since the strike (negative: its offset in the block).
    time: f32,
    key: i32,
}

#[derive(Debug, Clone)]
pub struct Coherence {
    slots: [Slot; SLOTS],
    current: usize,
    /// 1 / max(rate, 1000), seconds per sample.
    dt: f32,
}

impl Coherence {
    pub fn new(sample_rate: f32) -> Self {
        Self { slots: [Slot::default(); SLOTS], current: 0, dt: 1.0 / sample_rate.max(1000.0) }
    }

    /// Every slot's clock advances by a block.
    pub fn advance(&mut self, frames: u32) {
        let step = self.dt * frames as f32;
        for s in &mut self.slots {
            s.time += step;
        }
    }

    /// Records a strike of `key` at `offset` samples into its block and
    /// aligns it with recent strikes. Its merged table `freq`, `amp`,
    /// `phase` is row-major with `comps` components and `rows` rows, the
    /// second array's rows starting at `second`.
    #[expect(
        clippy::too_many_arguments,
        reason = "the routine's inputs, passed one by one as the trial's routine takes them"
    )]
    pub fn strike(
        &mut self,
        key: i32,
        offset: u32,
        freq: &[f32],
        amp: &[f32],
        phase: &mut [f32],
        comps: usize,
        rows: usize,
        second: usize,
    ) {
        let now = -(offset as f32 * self.dt);
        self.current = if self.current != SLOTS - 1 { self.current + 1 } else { 0 };
        let c = self.current;
        let slot = &mut self.slots[c];
        slot.count = 0;
        slot.key = key;
        let mut k = 0;
        let mut n = 0;
        while n < rows {
            let f = freq[k];
            if 2000.0 <= f {
                break;
            }
            slot.freq[n] = f;
            slot.amp[n] = amp[k];
            slot.phase[n] = phase[k];
            slot.time = now;
            n += 1;
            slot.count = n;
            if PARTIALS - 1 < n {
                break;
            }
            k += comps;
        }
        for o in 0..SLOTS {
            if o != c && self.slots[o].time <= 0.05 && self.slots[o].key != key {
                self.align(c, o, phase, comps, rows, second);
            }
        }
    }

    /// The new strike `c` against the recorded strike `o`.
    fn align(&mut self, c: usize, o: usize, phase: &mut [f32], comps: usize, rows: usize, second: usize) {
        let (nc, no) = (self.slots[c].count, self.slots[o].count);
        if nc == 0 || no == 0 {
            return;
        }
        let mut i = 0;
        let mut fc = self.slots[c].freq[0];
        for j in 0..no {
            let fo = self.slots[o].freq[j];
            let hi = fo * 1.0072;
            loop {
                if fo * 0.9928 < fc && fc < hi {
                    let (ac, ao) = (self.slots[c].amp[i], self.slots[o].amp[j]);
                    if 1e-5 < ac && 1e-5 < ao && ao * 0.25 < ac && ac < ao * 4.0 {
                        let (to, tc) = (self.slots[o].time, self.slots[c].time);
                        let pc = self.slots[c].phase[i];
                        let d = ((self.slots[o].phase[j] + fo * (to - tc) * std::f32::consts::TAU) - pc)
                            + std::f32::consts::FRAC_PI_3;
                        for v in &mut phase[i * comps..(i + 1) * comps] {
                            *v += d;
                        }
                        if second < rows && second + i < rows {
                            for v in &mut phase[(second + i) * comps..(second + i + 1) * comps] {
                                *v += d;
                            }
                        }
                        self.slots[c].phase[i] = pc + d;
                        if to - tc < 0.01 && ac < ao {
                            self.slots[c].amp[i] = 0.0;
                        } else {
                            self.slots[o].amp[j] = 0.0;
                        }
                    }
                }
                if fc < fo {
                    i += 1;
                    if i == nc {
                        return;
                    }
                    fc = self.slots[c].freq[i];
                    continue;
                }
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_partial_starts_in_step() {
        let mut c = Coherence::new(48000.0);
        // C3 (one component): partials 1..4.
        let f1 = [130.8, 261.6, 392.4, 523.2];
        let a = [1.0, 0.5, 0.3, 0.2];
        let mut p1 = [0.1, 0.2, 0.3, 0.4];
        c.strike(48, 0, &f1, &a, &mut p1, 1, 4, 4);
        assert_eq!(p1, [0.1, 0.2, 0.3, 0.4]);
        // G3 in the same block: its partial 2 (392 Hz) meets C3's partial 3.
        let f2 = [196.0, 392.0, 588.0];
        let mut p2 = [1.0, 2.0, 3.0];
        c.strike(55, 0, &f2, &[1.0, 0.3, 0.2], &mut p2, 1, 3, 3);
        assert_eq!(p2[0], 1.0);
        assert!((p2[1] - (0.3 + std::f32::consts::FRAC_PI_3)).abs() < 1e-6);
        assert_eq!(p2[2], 3.0);
    }
}
