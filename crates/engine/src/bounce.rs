//! Hammer bounces and the guitar's repeat: re-strikes scheduled after a note.
use super::*;

/// Hammer bounce settings (a preset's Bounce section).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BounceConfig {
    /// Bounce Delay, ms. Tempo sync is not modelled.
    pub(crate) delay_ms: f32,
    /// Bounce Velocity Sensitivity. Unused with Bounce Sync:
    /// the interval is then the note value itself (Syngular Seq Bass: every
    /// 125 ms at 1/16, velocity sensitivity 0.5).
    pub(crate) velocity_sensitivity: f32,
    /// Bounce Delay Loss and Velocity Loss.
    pub(crate) delay_loss: f32,
    pub(crate) velocity_loss: f32,
    /// Bounce Humanization.
    pub(crate) humanization: f32,
    /// The strike point's spread, 0.2·humanisation (computed in double).
    pub(crate) spread: f32,
    /// Copied into each entry as it is armed: past `free_strikes` strikes an
    /// entry needs its key held or sustained, and past `max_strikes` it
    /// stops. A preset's bounce has no cap (its data holds 1 000 000, which
    /// the trial reads as none).
    pub(crate) free_strikes: u32,
    pub(crate) max_strikes: Option<u32>,
}

impl BounceConfig {
    /// A preset's bounce: the spread and strike caps follow.
    pub fn new(
        delay_ms: f32,
        velocity_sensitivity: f32,
        delay_loss: f32,
        velocity_loss: f32,
        humanization: f32,
    ) -> Self {
        BounceConfig {
            delay_ms,
            velocity_sensitivity,
            delay_loss,
            velocity_loss,
            humanization,
            spread: (humanization as f64 * 0.2) as f32,
            free_strikes: 0,
            max_strikes: None,
        }
    }

    /// The guitar's repeat articulation (code 1), with its own settings:
    /// 65 ms, sensitivity 0.6, delay loss 0.26, velocity loss 0.03,
    /// humanisation and spread 0.59, four strikes at most.
    pub const GUITAR_REPEAT: BounceConfig = BounceConfig {
        delay_ms: 65.0,
        velocity_sensitivity: 0.6_f32,
        delay_loss: 0.26_f32,
        velocity_loss: 0.03_f32,
        humanization: 0.59_f32,
        spread: 0.59_f32,
        free_strikes: 0,
        max_strikes: Some(4),
    };
}

/// The pedal that catches bouncing keys (the sostenuto or the super
/// sostenuto), over one block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Catch {
    /// It went down in this block.
    Pressed,
    /// It stays down.
    Down,
    Up,
}

/// One armed key.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BounceEntry {
    pub(crate) key: u8,
    /// The key is down / caught by the sostenuto
    /// ([`AudioEngine::update_bounces`]).
    pub(crate) held: bool,
    pub(crate) sustained: bool,
    /// Event value (velocity / 127).
    pub(crate) value: f32,
    /// Frames until the next strike, from the current block start.
    pub(crate) countdown: u32,
    /// Interval (ms), the delay it was set from, and the humanisation
    /// correction.
    pub(crate) interval: f32,
    pub(crate) base: f32,
    pub(crate) correction: f32,
    /// Strikes so far, and the strike caps it was armed with
    /// ([`BounceConfig::free_strikes`]).
    pub(crate) count: u32,
    pub(crate) free: u32,
    pub(crate) max: Option<u32>,
}

/// What one entry does in a block ([`BounceEntry::step`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum BounceStep {
    /// Not due in this block.
    Wait,
    /// Due, but the entry ends (no strike).
    Stop,
    /// Strikes at `value` (event value) `at` frames into the block, with
    /// the strike point scaled by `point`.
    Strike { value: f32, at: u32, point: f32 },
}

impl BounceEntry {
    /// The sustain update: a held key is caught when the pedal goes down,
    /// and released when it lifts.
    pub(crate) fn sustain(&mut self, pedal: Catch) {
        match pedal {
            Catch::Pressed if self.held => self.sustained = true,
            Catch::Pressed | Catch::Down => {}
            Catch::Up => self.sustained = false,
        }
    }

    /// One entry over a block of `n` frames at `rate`
    /// (after the sustain update): a new Bounce Delay rescales the interval
    /// and countdown; a due entry draws three values (interval jitter in
    /// double, strike jitter fused in double, strike point), schedules the
    /// next strike and ends when it would fall in this block, the interval
    /// was under 9.9 ms, the value is under 0.005, the strike cap is passed
    /// or the key is neither held nor sustained.
    pub(crate) fn step(&mut self, c: &BounceConfig, rng: &mut Xorshift128, n: u32, rate: f32) -> BounceStep {
        if c.delay_ms != self.base {
            let r = c.delay_ms / self.base;
            self.countdown = (r * self.countdown as f32).round() as u32;
            self.interval = (r * self.interval).clamp(10.0, 30000.0);
            self.base = c.delay_ms;
        }
        if n <= self.countdown {
            self.countdown -= n;
            return BounceStep::Wait;
        }
        let at = self.countdown;
        let interval = self.interval;
        let shrunk = interval * (1.0 - c.delay_loss);
        let j = (c.humanization as f64 * 0.8 * centred(rng) * shrunk as f64) as f32;
        let next = self.correction + (interval + j);
        let next = next.clamp(10.0, 30000.0);
        self.correction = -j;
        self.countdown += ((next as f64 * 0.001 * rate as f64) as f32).round() as u32;
        let v = self.value * (1.0 - c.velocity_loss);
        let floor = v / 5.0;
        let strike = centred(rng).mul_add(0.1, v as f64) as f32;
        let strike = strike.max(floor).min(1.0);
        let u3 = centred(rng);
        let mut on = !(self.countdown < n || (interval as f64) < 9.9 || v < 0.005);
        self.interval = shrunk;
        self.count += 1;
        if self.max.is_some_and(|max| self.count > max) {
            on = false;
        }
        if self.count > self.free && !self.held {
            on = on && self.sustained;
        }
        self.countdown -= self.countdown.min(n);
        if !on {
            return BounceStep::Stop;
        }
        self.value = v;
        let spread = c.spread;
        BounceStep::Strike { value: strike, at, point: u3.mul_add(spread as f64, 1.0) as f32 }
    }
}

/// Arms the key at a note-on: its entry is re-armed where it is, or a
/// free one goes to the front of the list (none when the pool is used up).
/// Interval delay · (fma(sensitivity, value, 1) − sensitivity) (with Bounce
/// Sync, `delay_ms` is already the note value's), first strike `offset` +
/// round-half-away((rate · 0.001) · interval) frames on; the strike caps
/// come from the config.
pub(crate) fn arm_bounce(list: &mut Vec<BounceEntry>, c: &BounceConfig, key: u8, value: f32, offset: u32, rate: f32) {
    let s = c.velocity_sensitivity;
    let interval = c.delay_ms * (s.mul_add(value, 1.0) - s);
    let e = BounceEntry {
        key,
        held: true,
        sustained: false,
        value,
        countdown: offset + ((rate * 0.001) * interval).round() as u32,
        interval,
        base: c.delay_ms,
        correction: 0.0,
        count: 0,
        free: c.free_strikes,
        max: c.max_strikes,
    };
    match list.iter().position(|b| b.key == key) {
        Some(j) => list[j] = e,
        None if list.len() < BOUNCE_ENTRIES => list.insert(0, e),
        None => {}
    }
}

/// Bounce pool size.
pub(crate) const BOUNCE_ENTRIES: usize = 100;
