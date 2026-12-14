//! The note's pressure schedule: note-on and note-off build segments, and
//! the pressure envelope renders them into the block's pressure.
//!
//! The schedule is a list of segments on the internal-sample clock: idle,
//! attack (a smoothstep up over the attack time), release (a smoothstep
//! down over the release time) and crossfade (a smoothstep over the
//! crossfade length from one of those shapes to the other, when a note-on
//! or note-off arrives while the other is still running). Each segment has
//! its span `[start, end]` and the window `[active_from, active_until]` in
//! which it is the one that sounds.
//!
//! Each block, the envelope picks the sounding segment per sample, writes
//! pressure[n] = low + env·(ramp − low) and env[n] into the wind factor
//! buffer, records the note-on and note-off times as the segments reach
//! them, and arms a transient jet at a note-on, with its own small schedule
//! for its pressure (the trial's `FlueSynthesis` note-on, note-off and
//! pressure envelope, classic jet models only).

use dsp::math::db_to_gain;
use dsp::rng::Xorshift128;

use super::{Clock, FlueVoice, JetKind, JetPhase, WindSource};
use crate::generator::trial_muted;
use crate::ramp::SCurveRamp;
use dsp::math::lerp;
use dsp::math::{smoothstep_fall, smoothstep_fall_f64, smoothstep_rise, smoothstep_rise_f64};

/// One of the two shapes a crossfade moves between.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Attack,
    Release,
}

/// What a segment does.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum SegmentKind {
    #[default]
    Idle,
    Attack,
    Release,
    /// A smoothstep from one shape to the other, which follows it: `from`
    /// began at `from_start` and `to` at `to_start`.
    Crossfade {
        from: Shape,
        to: Shape,
        from_start: f64,
        to_start: f64,
    },
}

/// One segment of a schedule, in internal samples.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment {
    pub kind: SegmentKind,
    pub start: f64,
    pub end: f64,
    /// The window in which this segment sounds.
    pub active_from: f64,
    pub active_until: f64,
}

/// 2^64, the "never" of a fresh segment.
const NEVER: f64 = 18_446_744_073_709_551_616.0;

impl Default for Segment {
    /// A fresh segment as the schedule appends it: idle over all time.
    fn default() -> Self {
        Self { kind: SegmentKind::Idle, start: 0.0, end: NEVER, active_from: 0.0, active_until: NEVER }
    }
}

impl Segment {
    fn new(kind: SegmentKind, start: f64, end: f64, active_from: f64, active_until: f64) -> Self {
        Self { kind, start, end, active_from, active_until }
    }

    /// The schedule's own check: start <= end and start <= active_from <=
    /// active_until <= end (a NaN passes each test).
    fn is_valid(&self) -> bool {
        !(self.start > self.end)
            && !(self.active_until > self.end)
            && !(self.active_from < self.start)
            && !(self.active_from > self.active_until)
    }
}

/// The blowing-pressure map the wind sets: pressure at no wind, at half
/// and at full wind, the current target and the raw wind value.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PressureMap {
    pub low: f32,
    pub nominal: f32,
    pub high: f32,
    pub current: f32,
    pub wind: f32,
}

/// How an armed transient jet's level and pressure are drawn and shaped.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TransientArming {
    /// Each jet's pressure schedule (idle, attack, release).
    pub schedules: [Vec<Segment>; 2],
    /// The generator its level is drawn from.
    pub random: [u32; 4],
    /// Level in dB: base + (draw − 0.5)·spread.
    pub level_db: f32,
    pub level_spread_db: f32,
    /// The draw's distribution: 0 uniform, 1 zero, 2 half, 3 one, 4
    /// triangular with its mode at `distribution_mode`.
    pub distribution: i32,
    pub distribution_mode: f32,
    /// Fade-in and fade-out of the level, in samples.
    pub fade_in: u32,
    pub fade_out: u32,
    /// The pressure's attack and release, in samples and inverted, and the
    /// delay from the note-on to the release.
    pub attack: u32,
    pub release: u32,
    pub release_delay: u32,
    pub attack_inverse: f32,
    pub release_inverse: f32,
    /// Pressure at rest, at the attack's peak, and after the release.
    pub rest_pressure: f32,
    pub peak_pressure: f32,
    pub final_pressure: f32,
}

/// The schedule's state.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PressureEnvelope {
    pub segments: Vec<Segment>,
    /// 1/crossfade length and the crossfade length in samples.
    pub crossfade_inverse: f32,
    pub crossfade_length: u64,
    pub map: PressureMap,
    /// The pressure the envelope scales, gliding to the map's current value.
    pub pressure_ramp: SCurveRamp,
    /// The sample of this block at which the glide restarts, and the
    /// glide's length in samples.
    pub pending_change: Option<u32>,
    pub change_length: u32,
    /// The note-off time while no release is scheduled.
    pub unreleased_off: u64,
    /// The table jet's pending note-on and note-off offsets.
    pub pending_on: Option<u32>,
    pub pending_off: Option<u32>,
    pub transient_arming: TransientArming,
}

/// Starts the note events a time-driven wind left pending for this block:
/// the clock's note-on or note-off moves to the event's offset into the
/// block (a note-on also clears the note-off time to `unreleased_off`).
/// Returns the offsets taken, on then off.
pub(crate) fn take_pending(
    pending_on: &mut Option<u32>,
    pending_off: &mut Option<u32>,
    clock: &mut Clock,
    unreleased_off: u64,
) -> (Option<u32>, Option<u32>) {
    let on = pending_on.take();
    if let Some(offset) = on {
        clock.on = clock.now + u64::from(offset);
        clock.off = unreleased_off;
    }
    let off = pending_off.take();
    if let Some(offset) = off {
        clock.off = clock.now + u64::from(offset);
    }
    (on, off)
}

/// The first segment whose window has begun at `t` (a NaN window counts).
fn sounding_from_start(segments: &[Segment], t: f64) -> Option<usize> {
    segments.iter().position(|s| !(s.active_from > t))
}

/// `a` when below `b`, else `b` (a NaN gives `b`).
#[inline]
fn earlier(a: f64, b: f64) -> f64 {
    if a < b { a } else { b }
}

/// What a note-on or note-off reads and edits: the pressure schedule, the
/// clock and the note's timing. The flue and the reed run the same code
/// over their own fields.
pub(crate) struct NoteSchedule<'a> {
    pub segments: &'a mut Vec<Segment>,
    pub crossfade_length: u64,
    /// The note's attack and release, in internal samples.
    pub attack: u64,
    pub release: u64,
    pub oversampling: u32,
    pub clock: &'a mut Clock,
    pub pending_on: &'a mut Option<u32>,
    pub pending_off: &'a mut Option<u32>,
    /// The events arrive as pending offsets that the wind applies (a
    /// started pipe with a time-driven excitation) instead of editing the
    /// schedule.
    pub timed: bool,
    pub key: i32,
    pub demo_mute: bool,
}

impl NoteSchedule<'_> {
    /// Note-on at `offset` host samples; see [`FlueVoice::note_on`].
    pub(crate) fn note_on(self, offset: u32, retrigger: bool) {
        if self.demo_mute && trial_muted(self.key) {
            return;
        }
        let offset = self.oversampling.wrapping_mul(offset);
        let now = if retrigger {
            self.clock.now
        } else {
            self.clock.now = 0;
            self.clock.start = offset as u64;
            0
        };
        if self.timed {
            if self.pending_off.is_some_and(|pending| offset >= pending) {
                *self.pending_off = None;
            }
            *self.pending_on = Some(offset);
            return;
        }
        let at = now.wrapping_add(offset as u64);
        let at_f = at as f64;
        let attack = self.attack;
        let crossfade = self.crossfade_length;
        let s = &mut *self.segments;
        let Some(i) = sounding_from_start(s, now as f64) else {
            debug_assert!(false, "no sounding segment");
            return;
        };
        let attack_from = |start: f64| Segment::new(SegmentKind::Attack, start, 0.0, 0.0, 0.0);
        match s[i].kind {
            SegmentKind::Idle => {
                s.truncate(i + 1);
                s[i].active_until = at_f;
                let end = attack.wrapping_add(at) as f64;
                s.push(Segment { end, active_from: at_f, active_until: end, ..attack_from(at_f) });
            }
            SegmentKind::Attack => {
                s.truncate(i + 1);
                s[i].active_until = s[i].end;
            }
            SegmentKind::Release => {
                s.truncate(i + 1);
                s[i].active_until = s[i].end;
                let end = attack.wrapping_add(at) as f64;
                if !(s[i].active_until > at_f) {
                    s.push(Segment { end, active_from: at_f, active_until: end, ..attack_from(at_f) });
                } else {
                    // The release still runs: crossfade from it into the attack.
                    s[i].active_until = at_f;
                    let faded = crossfade.wrapping_add(at) as f64;
                    let release_start = s[i].start;
                    let fade = SegmentKind::Crossfade {
                        from: Shape::Release,
                        to: Shape::Attack,
                        from_start: release_start,
                        to_start: at_f,
                    };
                    s.push(Segment::new(fade, at_f, faded, at_f, faded));
                    s.push(Segment { end, active_from: faded, active_until: end, ..attack_from(at_f) });
                }
            }
            SegmentKind::Crossfade { to, .. } => {
                if s.len() <= i + 1 {
                    debug_assert!(false, "a crossfade with nothing after it");
                    return;
                }
                s.truncate(i + 2);
                match to {
                    Shape::Release => {
                        // Crossfade from the release into a new attack where the old crossfade ends.
                        let from = s[i].end;
                        let r = i + 1;
                        s[r].active_until = earlier(from, s[r].end);
                        let faded = from + crossfade as f64;
                        let release_start = s[r].start;
                        let fade = SegmentKind::Crossfade {
                            from: Shape::Release,
                            to: Shape::Attack,
                            from_start: release_start,
                            to_start: from,
                        };
                        s.push(Segment::new(fade, from, faded, from, faded));
                        let end = from + attack as f64;
                        s.push(Segment { end, active_from: faded, active_until: end, ..attack_from(from) });
                    }
                    Shape::Attack => {
                        let last = i + 1;
                        s[last].active_until = s[last].end;
                    }
                }
            }
        }
        debug_assert!(s.iter().all(Segment::is_valid), "an invalid schedule");
    }

    /// Note-off at `offset` host samples; see [`FlueVoice::note_off`].
    pub(crate) fn note_off(self, offset: u32) -> bool {
        let offset = self.oversampling.wrapping_mul(offset);
        if self.timed {
            if self.pending_on.is_some_and(|pending| offset >= pending) {
                *self.pending_on = None;
            }
            *self.pending_off = Some(offset);
            return true;
        }
        if self.demo_mute && trial_muted(self.key) {
            return true;
        }
        let now = self.clock.now;
        let at = now.wrapping_add(offset as u64);
        let release = self.release;
        let crossfade = self.crossfade_length;
        let s = &mut *self.segments;
        let Some(i) = sounding_from_start(s, now as f64) else {
            debug_assert!(false, "no sounding segment");
            return true;
        };
        let release_from = |start: f64| Segment::new(SegmentKind::Release, start, 0.0, 0.0, 0.0);
        match s[i].kind {
            SegmentKind::Attack => {
                s.truncate(i + 1);
                s[i].active_until = s[i].end;
                let at_f = at as f64;
                if !(s[i].active_until > at_f) {
                    let end = release.wrapping_add(at) as f64;
                    s.push(Segment { end, active_from: at_f, active_until: end, ..release_from(at_f) });
                } else {
                    // The attack still runs: crossfade from it into the release.
                    s[i].active_until = at_f;
                    let faded_at = crossfade.wrapping_add(at);
                    let faded = faded_at as f64;
                    let attack_start = s[i].start;
                    let fade = SegmentKind::Crossfade {
                        from: Shape::Attack,
                        to: Shape::Release,
                        from_start: attack_start,
                        to_start: at_f,
                    };
                    s.push(Segment::new(fade, at_f, faded, at_f, faded));
                    // The release's window opens at the crossfade's end rounded through float.
                    let end = at_f + release as f64;
                    let opens = faded_at as f32 as f64;
                    s.push(Segment { end, active_from: opens, active_until: end, ..release_from(at_f) });
                }
            }
            SegmentKind::Idle | SegmentKind::Release => {
                s.truncate(i + 1);
                s[i].active_until = s[i].end;
            }
            SegmentKind::Crossfade { to, .. } => {
                if s.len() <= i + 1 {
                    debug_assert!(false, "a crossfade with nothing after it");
                    return true;
                }
                s.truncate(i + 2);
                match to {
                    Shape::Attack => {
                        let from = s[i].end;
                        let a = i + 1;
                        s[a].active_until = earlier(from, s[a].end);
                        let faded = from + crossfade as f64;
                        let attack_start = s[a].start;
                        let fade = SegmentKind::Crossfade {
                            from: Shape::Attack,
                            to: Shape::Release,
                            from_start: attack_start,
                            to_start: from,
                        };
                        s.push(Segment::new(fade, from, faded, from, faded));
                        let end = from + release as f64;
                        s.push(Segment { end, active_from: faded, active_until: end, ..release_from(from) });
                    }
                    Shape::Release => {
                        let last = i + 1;
                        s[last].active_until = s[last].end;
                    }
                }
            }
        }
        debug_assert!(s.iter().all(Segment::is_valid), "an invalid schedule");
        s.len() != 1 || s[0].kind != SegmentKind::Idle
    }
}

impl FlueVoice {
    /// The fields a note event edits.
    pub(super) fn schedule(&mut self) -> NoteSchedule<'_> {
        let e = &mut self.envelope;
        NoteSchedule {
            segments: &mut e.segments,
            crossfade_length: e.crossfade_length,
            attack: self.timing.attack,
            release: self.timing.release,
            oversampling: self.oversampling.factor(),
            clock: &mut self.clock,
            pending_on: &mut e.pending_on,
            pending_off: &mut e.pending_off,
            timed: self.wind_source != WindSource::Schedule && self.jet.model == JetKind::Table,
            key: self.key,
            demo_mute: self.demo_mute.0,
        }
    }

    /// Renders the block's pressure and envelope from the schedule
    /// (the trial's `FlueSynthesis` pressure envelope), for a classic-jet
    /// pipe that has not started.
    pub fn render_pressure_envelope(&mut self) {
        debug_assert!(self.wind_source == WindSource::Schedule && self.jet.model != JetKind::Table);
        let frames = self.frames;
        let mut now = self.clock.now;
        let mut released = false;
        let mut onset_frame = u32::MAX;
        if frames != 0 {
            let mut current = 0usize;
            for n in 0..frames {
                let e = &mut self.envelope;
                if e.pending_change == Some(n) {
                    restart_glide(&mut e.pressure_ramp, e.map.current, e.change_length);
                    e.pending_change = None;
                }
                e.pressure_ramp.step();

                let t = now as f64;
                let count = e.segments.len();
                for (k, s) in e.segments.iter().enumerate() {
                    if !(s.active_from > t) {
                        current = k;
                    }
                }
                if current < count {
                    let s = e.segments[current];
                    let since = t - s.start;
                    let since_f = since as f32;
                    let env = match s.kind {
                        SegmentKind::Idle => None,
                        SegmentKind::Attack => {
                            if s.start != self.clock.on as f64 {
                                debug_assert!(since == 0.0, "an attack begun in the past");
                                self.clock.on = s.start as u64;
                                self.clock.off = e.unreleased_off;
                                if now != self.clock.start {
                                    self.regime.start_time = Some(self.clock.on);
                                }
                                onset_frame = n;
                            }
                            Some(smoothstep_rise(self.timing.attack_inverse * since_f))
                        }
                        SegmentKind::Release => {
                            if s.start != self.clock.off as f64 {
                                debug_assert!(since == 0.0, "a release begun in the past");
                                self.clock.off = s.start as u64;
                                released = true;
                            }
                            Some(smoothstep_fall(self.timing.release_inverse * since_f))
                        }
                        SegmentKind::Crossfade { from: shape, from_start, to_start, .. } => {
                            let attack_inverse = self.timing.attack_inverse as f64;
                            let release_inverse = self.timing.release_inverse as f64;
                            let (from, to) = if shape == Shape::Attack {
                                if from_start != self.clock.on as f64 {
                                    debug_assert!(from_start == t);
                                    self.clock.on = from_start as u64;
                                }
                                if to_start != self.clock.off as f64 {
                                    debug_assert!(to_start == t);
                                    self.clock.off = to_start as u64;
                                    released = true;
                                }
                                (
                                    smoothstep_rise_f64((t - from_start) * attack_inverse),
                                    smoothstep_fall_f64((t - to_start) * release_inverse),
                                )
                            } else {
                                if to_start != self.clock.on as f64 {
                                    self.regime.start_time = Some(now);
                                    debug_assert!(to_start == t);
                                    self.clock.on = to_start as u64;
                                    self.clock.off = e.unreleased_off;
                                    onset_frame = n;
                                }
                                (
                                    smoothstep_fall_f64((t - from_start) * release_inverse),
                                    smoothstep_rise_f64((t - to_start) * attack_inverse),
                                )
                            };
                            let c = smoothstep_rise(e.crossfade_inverse * since_f);
                            Some(lerp(from as f32, to as f32, c))
                        }
                    };
                    let low = e.map.low;
                    let (pressure, env) = match env {
                        Some(env) => ((e.pressure_ramp.value - low).mul_add(env, low), env),
                        None => (low, 0.0),
                    };
                    self.drive.pressure[n as usize] = pressure;
                    self.drive.wind_factor[n as usize] = env;
                }
                now += 1;
            }
            if current != 0 {
                self.envelope.segments.drain(..current);
            }
        }
        debug_assert!(
            self.envelope.segments.first().is_some_and(|s| !(s.active_from > now.wrapping_add(frames as u64) as f64)),
            "a schedule that starts after the block"
        );
        if !self.chiff.enabled {
            return;
        }
        if onset_frame != u32::MAX {
            self.arm_transient(onset_frame);
        }
        if released {
            let fade = self.envelope.transient_arming.fade_out as f32;
            for jet in &mut self.chiff.jets {
                match jet.phase {
                    JetPhase::Active => jet.level.set_frames(0.0, fade),
                    JetPhase::Armed { .. } => jet.phase = JetPhase::Idle,
                    JetPhase::Idle => {}
                }
            }
        }
        for j in 0..2 {
            let jet = &self.chiff.jets[j];
            if jet.phase != JetPhase::Idle {
                self.render_transient_pressure(j);
            }
        }
    }

    /// Arms a transient jet at sample `frame` of the block: the first if it
    /// is free, else the second if that is free, fading the other out.
    fn arm_transient(&mut self, frame: u32) {
        let j = match (self.chiff.jets[0].is_active(), self.chiff.jets[1].is_active()) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => return,
        };
        let on = self.clock.on;
        let a = &mut self.envelope.transient_arming;
        let jet = &mut self.chiff.jets[j];
        jet.phase = JetPhase::Armed { at: frame };
        jet.onset_time = on as f32;
        let draw = Xorshift128::step(&mut a.random) as f32 * (1.0 / 4_294_967_296.0);
        let position = match a.distribution {
            0 => draw,
            1 => 0.0,
            2 => 0.5,
            3 => 1.0,
            4 => {
                let mode = a.distribution_mode;
                if draw == mode {
                    1.0
                } else if draw < mode {
                    (draw * mode).sqrt()
                } else {
                    1.0 - (draw.mul_add(mode, 1.0 - draw) - mode).sqrt()
                }
            }
            _ => {
                debug_assert!(false, "an unknown level distribution");
                return;
            }
        };
        let db = a.level_db + (position - 0.5) * a.level_spread_db;
        let gain = db_to_gain(db);
        jet.level.set_frames(0.0, 0.0);
        jet.level.set_frames(gain, a.fade_in as f32);

        let on_f = on as f64;
        let peak = on.wrapping_add(a.attack as u64) as f64;
        let falls = on.wrapping_add(a.release_delay as u64) as f64;
        let rests = falls + a.release as f64;
        a.schedules[j].clear();
        a.schedules[j].extend([
            Segment::default(),
            Segment::new(SegmentKind::Attack, on_f, peak, on_f, peak),
            Segment::new(SegmentKind::Release, falls, rests, falls, rests),
        ]);
        let other = &mut self.chiff.jets[1 - j];
        let fade = a.fade_out as f32;
        if (j == 1 || other.is_active()) && other.level.target != 0.0 {
            other.level.set_frames(0.0, fade);
        }
    }

    /// Transient jet `j`'s pressure input for the block, from its schedule.
    fn render_transient_pressure(&mut self, j: usize) {
        let frames = self.frames;
        if frames == 0 {
            return;
        }
        let a = &mut self.envelope.transient_arming;
        let rest = a.rest_pressure;
        let peak = a.peak_pressure;
        let last = a.final_pressure;
        let schedule = &mut a.schedules[j];
        let input = &mut self.chiff.jets[j].pressure_input;
        let count = schedule.len();
        let mut current = 0usize;
        // The clock as 32 bits, as the original counts it here.
        let mut time = self.clock.now as u32;
        for n in 0..frames as usize {
            if current < count {
                let s = &schedule[current];
                let since = time as f64 - s.start;
                match s.kind {
                    SegmentKind::Idle => input[n] = rest,
                    SegmentKind::Attack => {
                        let rise = smoothstep_rise_f64(since * a.attack_inverse as f64);
                        input[n] = ((peak - rest) as f64).mul_add(rise, rest as f64) as f32;
                    }
                    SegmentKind::Release => {
                        let fall = smoothstep_fall_f64(since * a.release_inverse as f64);
                        input[n] = ((peak - last) as f64).mul_add(fall, last as f64) as f32;
                    }
                    SegmentKind::Crossfade { .. } => debug_assert!(false, "a crossfade in a transient schedule"),
                }
            }
            if current + 1 < count && schedule[current + 1].active_from < time as f64 {
                current += 1;
            }
            time = time.wrapping_add(1);
        }
        if current != 0 {
            schedule.drain(..current);
        }
    }
}

/// Aims the pressure glide at `target` over `length` samples (the length
/// passes through float); at once when it is 0 or the glide is within 1e-6
/// of the target (compared in double).
fn restart_glide(ramp: &mut SCurveRamp, target: f32, length: u32) {
    let samples = length as f32 as u32;
    ramp.target = target;
    ramp.remaining = samples;
    ramp.start = ramp.value;
    ramp.length = samples;
    if samples == 0 || (((target - ramp.value).abs()) as f64) < 1e-6 {
        ramp.remaining = 0;
        ramp.value = target;
        ramp.increment = 0.0;
    }
}
