//! The effects rack and its anti-click correction.
//!
//! * Setup: the slots come from the instrument model (type, enabled,
//!   tempo sync, params). A slot whose effect is missing or of another type
//!   gets a new one from the factory, bypassed, with a fade toward `enabled`
//!   and an arming pending; every effect is prepared; a slot whose enable
//!   flag changed gets a fade pending, one whose channel count changed an
//!   arming. The anti-click data is rebuilt unless the rate and every
//!   slot's channel count are unchanged.
//! * Process, for each slot in order, first what is pending:
//!   * A chain reset settles the slot at `enabled`, clears the anti-click
//!     and resets the effect; any pending fade or arming is dropped.
//!   * Otherwise a fade ramps the activity toward `enabled` over
//!     `round(fs·0.05)` samples, and an arming arms every anti-click
//!     channel of the slot.
//!
//!   Then a bypassed slot leaves the block alone and an active one
//!   processes it in place. A fading one copies the block, scales the copy
//!   by the ramp, processes the copy (unless the ramp starts the block at 0)
//!   and then per frame writes `out = fma(1 − s, dry, s·wet)`, stepping the
//!   ramp. Last the anti-click runs, forward.
//!
//! The anti-click is a 2nd-order decaying resonator, armed on layout changes.
//! On arming, it extrapolates the last two output samples linearly and adds
//! `extrapolation - new` as a correction that rings down with
//! `e[n+2] = fma(e[n+1], 2r cos(w), −r²·e[n])`, where `r = exp(-2500/fs)`
//! and `w = 2*pi*1200/fs`. Each block it applies the correction for as long
//! as `ceil(fs*0.0026667)` samples remain.

use crate::{AudioEffect, EffectKind, EffectSetup, ProcessContext, WahModel, create_effect};
use dsp::math::lerp;
use dsp::signal::ramp::Linear;
use dsp::signal::ramped::mul;

/// Where an anti-click channel's correction stands.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Correction {
    Idle,
    /// Starts on the next block of 2 samples or more.
    Armed,
    /// The correction's next two values and the samples still to run.
    Ringing {
        e1: f32,
        e2: f32,
        remaining: u32,
    },
}

/// One anti-click channel: the last two output samples, the coefficients
/// −r² and 2r·cos w, the correction's duration and where it stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AntiClick {
    prev2: f32,
    prev1: f32,
    c_r2: f32,
    c_2rcos: f32,
    duration: u32,
    correction: Correction,
}

impl AntiClick {
    /// A fresh record for sample rate `fs`.
    pub fn new(fs: f32) -> Self {
        let inv = 1.0 / fs;
        let r = (-inv * 2500.0).exp();
        let c = ((inv as f64 * 7539.822368615503) as f32).cos();
        let duration = ((fs as f64 * 0.0026666666666666666) as f32).ceil() as i64 as i32 as u32;
        Self { prev2: 0.0, prev1: 0.0, c_r2: -r * r, c_2rcos: (c + c) * r, duration, correction: Correction::Idle }
    }

    /// Forgets the history and any running correction.
    pub fn clear(&mut self) {
        self.prev2 = 0.0;
        self.prev1 = 0.0;
        self.correction = Correction::Idle;
    }

    /// Requests a correction on the next block, replacing a running one.
    pub fn arm(&mut self) {
        self.correction = Correction::Armed;
    }

    /// Applies the correction forward over the block. A block of fewer than
    /// 2 samples is left alone (an armed correction keeps waiting).
    pub fn process(&mut self, x: &mut [f32]) {
        let n = x.len();
        if n < 2 {
            return;
        }
        if self.correction == Correction::Armed {
            let d = self.prev1 - self.prev2;
            let e1 = (d + self.prev1) - x[0];
            let e2 = (d + d + self.prev1) - x[1];
            self.correction = Correction::Ringing { e1, e2, remaining: self.duration };
        }
        if let Correction::Ringing { e1, e2, remaining } = self.correction {
            // The whole block is corrected, even past `remaining`.
            let (mut a, mut b) = (e1, e2);
            for v in x.iter_mut() {
                *v += a;
                let next = b.mul_add(self.c_2rcos, a * self.c_r2);
                a = b;
                b = next;
            }
            let flush = |e: f32| if (e.abs() as f64) <= 1.0e-10 { 0.0 } else { e };
            let remaining = remaining - remaining.min(n as u32);
            self.correction = if remaining == 0 {
                Correction::Idle
            } else {
                Correction::Ringing { e1: flush(a), e2: flush(b), remaining }
            };
        }
        self.prev2 = x[n - 2];
        self.prev1 = x[n - 1];
    }
}

/// One slot request.
#[derive(Clone, Debug, PartialEq)]
pub struct SlotConfig {
    pub kind: EffectKind,
    pub(crate) enabled: bool,
    /// `Some(mode)` when the slot has tempo sync (when the slot has it).
    pub tempo_sync: Option<crate::tempo::NoteValue>,
    pub(crate) params: Vec<f32>,
}

impl SlotConfig {
    pub fn new(kind: EffectKind, enabled: bool, params: Vec<f32>) -> Self {
        Self { kind, enabled, tempo_sync: None, params }
    }
}

/// A slot's share of the effect in its output.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Activity {
    Bypassed,
    Active,
    /// The share ramps toward 0 or 1.
    Fading(Linear),
}

impl Activity {
    fn settled(on: bool) -> Self {
        if on { Self::Active } else { Self::Bypassed }
    }

    fn value(self) -> f32 {
        match self {
            Self::Bypassed => 0.0,
            Self::Active => 1.0,
            Self::Fading(ramp) => ramp.value,
        }
    }

    /// Toward `on` over `steps` samples, from where it stands; a ramp too
    /// short to move settles at once.
    fn fade_to(self, on: bool, steps: f32) -> Self {
        let mut ramp = Linear::new(self.value());
        ramp.set(if on { 1.0 } else { 0.0 }, steps);
        if ramp.is_ramping() { Self::Fading(ramp) } else { Self::settled(on) }
    }
}

/// What a slot's next block applies first, unless a chain reset overrides it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Pending {
    /// Fade toward `enabled`.
    fade: bool,
    /// Arm every anti-click channel.
    arm: bool,
}

struct Slot {
    /// None for an empty slot ([`EffectKind::None`]).
    effect: Option<Box<dyn AudioEffect>>,
    enabled: bool,
    channels: usize,
    activity: Activity,
    pending: Pending,
    anti_click: Vec<AntiClick>,
    /// The copy of the block the effect runs on while the slot fades.
    wet: Vec<Vec<f32>>,
}

impl Slot {
    fn kind(&self) -> EffectKind {
        self.effect.as_ref().map_or(EffectKind::None, |e| e.kind())
    }

    /// The pending requests, or the chain reset in their place: it settles
    /// the activity, clears the anti-click and resets the effect.
    fn start_block(&mut self, sample_rate: f32, reset: bool) {
        let pending = std::mem::take(&mut self.pending);
        if reset {
            self.activity = Activity::settled(self.enabled);
            self.anti_click.iter_mut().for_each(AntiClick::clear);
            if let Some(effect) = &mut self.effect {
                effect.reset();
            }
            return;
        }
        if pending.fade {
            let steps = ((sample_rate as f64 * 0.05) as f32).round() as u32 as f32;
            self.activity = self.activity.fade_to(self.enabled, steps);
        }
        if pending.arm {
            self.anti_click.iter_mut().for_each(AntiClick::arm);
        }
    }

    /// The effect at the slot's activity, then the anti-click.
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "the context is passed on as `AudioEffect::process` takes it"
    )]
    fn process(&mut self, buf: &mut [Vec<f32>], ctx: &ProcessContext) {
        match &mut self.activity {
            Activity::Bypassed => {}
            Activity::Active => {
                if let Some(effect) = &mut self.effect {
                    effect.process(buf, ctx);
                }
            }
            Activity::Fading(ramp) => {
                let wet = &mut self.wet;
                wet.resize_with(buf.len(), Vec::new);
                for (w, b) in wet.iter_mut().zip(buf.iter()) {
                    w.clear();
                    w.extend_from_slice(b);
                }
                mul(wet, &mut ramp.clone());
                // A fade-in's first block starts at 0, and the effect sits it out.
                if let Some(effect) = self.effect.as_mut().filter(|_| ramp.value != 0.0) {
                    effect.process(wet, ctx);
                }
                let frames = buf.first().map_or(0, std::vec::Vec::len);
                for i in 0..frames {
                    let s = ramp.next();
                    for (c, w) in buf.iter_mut().zip(wet.iter()) {
                        c[i] = lerp(c[i], w[i], s);
                    }
                }
                if !ramp.is_ramping() {
                    self.activity = Activity::settled(ramp.target != 0.0);
                }
            }
        }
        for (ac, c) in self.anti_click.iter_mut().zip(buf.iter_mut()) {
            ac.process(c);
        }
    }
}

/// The three-slot effects rack.
pub struct AudioEffectChain {
    sample_rate: f32,
    slots: Vec<Slot>,
    /// Requested for the next process.
    reset: bool,
    /// The rate the anti-click records were built for.
    anti_click_rate: f32,
}

impl std::fmt::Debug for AudioEffectChain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioEffectChain").finish_non_exhaustive()
    }
}

impl Default for AudioEffectChain {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioEffectChain {
    pub fn new() -> Self {
        Self { sample_rate: 44100.0, slots: Vec::new(), reset: false, anti_click_rate: 0.0 }
    }

    /// Setup and install of the slots.
    pub fn configure(
        &mut self,
        sample_rate: f32,
        channels: usize,
        block_size: usize,
        channel_offsets: &[f32],
        wah: WahModel,
        slots: &[SlotConfig],
    ) {
        self.sample_rate = sample_rate;
        self.slots.truncate(slots.len());
        for (i, cfg) in slots.iter().enumerate() {
            let setup = EffectSetup {
                sample_rate,
                channels,
                block_size,
                enabled: cfg.enabled,
                tempo_sync: cfg.tempo_sync,
                channel_offsets: channel_offsets.to_vec(),
                wah,
            };
            match self.slots.get_mut(i).filter(|s| s.kind() == cfg.kind) {
                Some(slot) => {
                    if let Some(effect) = &mut slot.effect {
                        effect.prepare(&setup, &cfg.params);
                    }
                }
                None => {
                    let s = Slot {
                        effect: create_effect(cfg.kind, &setup, &cfg.params),
                        enabled: cfg.enabled,
                        channels,
                        activity: Activity::Bypassed,
                        pending: Pending { fade: true, arm: true },
                        anti_click: Vec::new(),
                        wet: Vec::new(),
                    };
                    if i < self.slots.len() {
                        self.slots[i] = s;
                    } else {
                        self.slots.push(s);
                    }
                }
            }
            let slot = &mut self.slots[i];
            slot.pending.fade |= slot.enabled != cfg.enabled;
            slot.pending.arm |= slot.channels != channels;
            slot.enabled = cfg.enabled;
            slot.channels = channels;
        }
        // Fresh records unless the rate and every count match.
        if self.anti_click_rate != sample_rate || self.slots.iter().any(|s| s.anti_click.len() != s.channels) {
            for slot in &mut self.slots {
                slot.anti_click = vec![AntiClick::new(sample_rate); slot.channels];
            }
            self.anti_click_rate = sample_rate;
        }
    }

    /// Resets every slot at the start of the next process.
    pub fn request_reset(&mut self) {
        self.reset = true;
    }

    pub fn effect(&self, slot: usize) -> Option<&dyn AudioEffect> {
        self.slots.get(slot).and_then(|s| s.effect.as_deref())
    }

    pub fn activity(&self, slot: usize) -> Option<f32> {
        self.slots.get(slot).map(|s| s.activity.value())
    }

    pub fn process(&mut self, buf: &mut [Vec<f32>], ctx: &ProcessContext) {
        let reset = std::mem::take(&mut self.reset);
        for slot in &mut self.slots {
            slot.start_block(self.sample_rate, reset);
            slot.process(buf, ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    fn chain(slots: &[SlotConfig]) -> AudioEffectChain {
        let mut c = AudioEffectChain::new();
        c.configure(48000.0, 2, 256, &[], WahModel::default(), slots);
        c
    }

    fn run(c: &mut AudioEffectChain, b: &mut [Vec<f32>]) {
        let n = b[0].len();
        for start in (0..n).step_by(256) {
            let end = (start + 256).min(n);
            let mut blk: Vec<Vec<f32>> = b.iter().map(|ch| ch[start..end].to_vec()).collect();
            c.process(&mut blk, &ProcessContext::default());
            for (ch, o) in b.iter_mut().zip(blk) {
                ch[start..end].copy_from_slice(&o);
            }
        }
    }

    #[test]
    fn anticlick_decays_and_matches_coefficients() {
        let mut ac = AntiClick::new(48000.0);
        assert_eq!(ac.duration, 128);
        let r = (-2500.0f32 / 48000.0).exp();
        assert!((ac.c_r2 + r * r).abs() < 1e-6);
        let mut a = vec![1.0f32; 64];
        ac.process(&mut a);
        ac.arm();
        // Jump from 1.0 to 0.0: the correction starts at +1 and rings down.
        let mut z = vec![0.0f32; 256];
        ac.process(&mut z);
        assert!((z[0] - 1.0).abs() < 1e-6);
        assert!(z[255].abs() < 1e-3);
        assert!(z.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn slot_order_and_bypass() {
        // A disabled compressor and a disabled tremolo stay inaudible once the
        // fade-out has finished.
        let mut c = chain(&[
            SlotConfig::new(EffectKind::Compressor, false, vec![0.0, 1.0, 10.0, 0.0, -40.0, 1.0, 50.0, 0.0]),
            SlotConfig::new(EffectKind::Tremolo, false, vec![0.0, 5.0, 30.0, 0.0, 1.0, 0.0]),
            SlotConfig::new(EffectKind::None, true, vec![]),
        ]);
        // New slots arm their anti-click, so start with silence:
        // the arming correction is then exactly zero.
        let mut b = vec![vec![0.0f32; 512]; 2];
        for (ch, s) in b.iter_mut().zip(sine(2, 4800, 440.0, 48000.0, 0.5)) {
            ch.extend(s);
        }
        let r = b.clone();
        run(&mut c, &mut b);
        // The enabled pass-through slot fades in over 2400 samples. The
        // original pre-scales the effect input by the ramp, so a pass-through
        // dips to `s^2 + 1 - s` (min 0.75) during the fade, then is exact.
        let fade_end = 512 + 2400;
        for i in 0..b[0].len() {
            if i >= fade_end + 256 {
                assert_eq!(b[0][i], r[0][i], "{i}");
            } else {
                assert!(b[0][i].abs() <= r[0][i].abs() + 1e-6 && b[0][i].abs() >= 0.75 * r[0][i].abs() - 1e-6, "{i}");
            }
        }
    }

    #[test]
    fn enable_fades_in_over_50ms_and_changes_signal() {
        let mut c = chain(&[SlotConfig::new(EffectKind::Tremolo, true, vec![0.0, 6.0, 40.0, 1.0, 0.5, 0.0])]);
        let mut b = vec![vec![1.0f32; 9600]; 2];
        run(&mut c, &mut b);
        assert!(all_finite(&b));
        assert_eq!(c.activity(0), Some(1.0));
        assert!(b[0][4800..].iter().any(|v| *v < 0.5));
        // Toggle off: after the 2400-sample fade the output is dry again.
        c.configure(
            48000.0,
            2,
            256,
            &[],
            WahModel::default(),
            &[SlotConfig::new(EffectKind::Tremolo, false, vec![0.0, 6.0, 40.0, 1.0, 0.5, 0.0])],
        );
        let mut b = vec![vec![1.0f32; 9600]; 2];
        run(&mut c, &mut b);
        assert!(b[0][4000..].iter().all(|v| (*v - 1.0).abs() < 1e-6));
    }

    #[test]
    fn all_effect_kinds_in_chain_are_finite() {
        use EffectKind::*;
        for kinds in [
            [Tremolo, Wah, Chorus],
            [ChorusB, Fuzz, Delay],
            [ComboAmp, Compressor, ParametricEq],
            [Phaser, Compressor2, None],
        ] {
            let slots: Vec<SlotConfig> = kinds.iter().map(|k| SlotConfig::new(*k, true, vec![0.5; 32])).collect();
            let mut c = chain(&slots);
            let mut b = sine(2, 9600, 330.0, 48000.0, 0.5);
            run(&mut c, &mut b);
            assert!(all_finite(&b), "{kinds:?}");
            assert!(peak(&b) < 100.0, "{kinds:?}");
        }
    }
}
