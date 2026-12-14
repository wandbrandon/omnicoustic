//! The note's pressure schedule for a pipe that takes its pressure from
//! its own schedule (wind source 0): note-on and note-off edit the
//! segments, and the envelope renders them into the block's pressure and
//! modulation. The segments are the flue's ([`crate::flue::Segment`]), and
//! so is the code that edits them.

use super::ReedVoice;
use crate::flue::{SegmentKind, Shape, WindSource};
use dsp::math::lerp;
use dsp::math::{smoothstep_fall, smoothstep_fall_f64, smoothstep_rise, smoothstep_rise_f64};

impl ReedVoice {
    /// Renders the block's pressure and modulation from the schedule, and
    /// records the note-on and note-off times and the samples at which the
    /// gain envelope must start.
    pub fn render_pressure_envelope(&mut self) {
        debug_assert_eq!(self.wind_source, WindSource::Schedule);
        let mut now = self.clock.now;
        let attack_inverse = self.timing.attack_inverse;
        let release_inverse = self.timing.release_inverse;
        let mut current = 0usize;
        for n in 0..self.frames as usize {
            let t = now as f64;
            for (k, s) in self.schedule.segments.iter().enumerate() {
                if !(s.active_from > t) {
                    current = k;
                }
            }
            if current < self.schedule.segments.len() {
                let s = self.schedule.segments[current];
                let since = (t - s.start) as f32;
                let mid = self.pressure_map.nominal;
                let envelope = match s.kind {
                    SegmentKind::Idle => None,
                    SegmentKind::Attack => {
                        if s.start != self.clock.on as f64 {
                            debug_assert!(t - s.start == 0.0, "an attack begun in the past");
                            if now != self.clock.start {
                                self.gain_events.attack_at = Some(n as u32);
                            }
                            self.clock.on = s.start as u64;
                            self.clock.off = self.schedule.unreleased_off;
                        }
                        Some(smoothstep_rise(attack_inverse * since))
                    }
                    SegmentKind::Release => {
                        if s.start != self.clock.off as f64 {
                            debug_assert!(since == 0.0, "a release begun in the past");
                            self.gain_events.release_at = Some(n as u32);
                            self.clock.off = s.start as u64;
                        }
                        Some(smoothstep_fall(release_inverse * since))
                    }
                    SegmentKind::Crossfade { from: shape, from_start: a, to_start: b, .. } => {
                        let x = smoothstep_rise(self.schedule.crossfade_inverse * since);
                        let (from, to) = if shape == Shape::Attack {
                            // The attack's start is the note-on, the release's the note-off.
                            if a != self.clock.on as f64 {
                                debug_assert!(a == t);
                                self.clock.on = a as u64;
                            }
                            if b != self.clock.off as f64 {
                                debug_assert!(b == t);
                                self.gain_events.release_at = Some(n as u32);
                                self.clock.off = b as u64;
                            }
                            (
                                smoothstep_rise_f64((t - a) * f64::from(attack_inverse)),
                                smoothstep_fall_f64((t - b) * f64::from(release_inverse)),
                            )
                        } else {
                            if b != self.clock.on as f64 {
                                self.gain_events.attack_at = Some(n as u32);
                                debug_assert!(b == t);
                                self.clock.on = b as u64;
                                self.clock.off = self.schedule.unreleased_off;
                            }
                            (
                                smoothstep_fall_f64((t - a) * f64::from(release_inverse)),
                                smoothstep_rise_f64((t - b) * f64::from(attack_inverse)),
                            )
                        };
                        Some(lerp(from as f32, to as f32, x))
                    }
                };
                let (pressure, modulation) = match envelope {
                    Some(e) => (mid.mul_add(e, 0.0), e),
                    None => (0.0, 0.0),
                };
                self.pressure[n] = pressure;
                self.modulation[n] = modulation;
            }
            now += 1;
        }
        if current != 0 {
            self.schedule.segments.drain(..current);
        }
        debug_assert!(
            self.schedule
                .segments
                .first()
                .is_some_and(|s| !(s.active_from > now.wrapping_add(u64::from(self.frames)) as f64)),
            "a schedule that starts after the block"
        );
    }
}
