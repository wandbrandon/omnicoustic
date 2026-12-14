//! From the division buses to the output, after the division render: the
//! reverb stage, the
//! mixer, the master gain, the limiter, then metering and the safety
//! clip. For a host rate above 48 kHz the engine runs at a fraction of it
//! and the [`Upsampler`] comes between the master gain and the limiter,
//! which then works at the host's rate with the metering and the clip.

use dsp::math::db_to_gain;
use dsp::signal::ramp::{Exp, Linear};
use effects::peak_limiter::{PeakLimiter, PeakLimiterConfig};
use library::instrument::organ::Organ;
use library::preset::organ::OrganPreset;

use super::division::DivisionBuffers;
use super::reverb::OrganRoom;
use super::setup::SetupError;
use super::upsample::Upsampler;

/// The reverb stage. Its dry path sums the divisions; with the preset's
/// reverb on and a room given, the room convolves the send bus's sum and
/// adds it.
#[derive(Debug)]
pub enum ReverbStage {
    /// The preset's reverb is off: the stage is the dry sum, as in the
    /// original.
    Off,
    /// The preset's reverb is on but no room was given: the dry sum only.
    WetBypassed,
    /// The preset's reverb is on and its room plays.
    Room(OrganRoom),
}

/// How long the master gain takes to reach a new volume, seconds.
const VOLUME_GLIDE_S: f32 = 0.02;
/// Peak above which the safety gain drops.
const SAFETY_PEAK: f32 = 4.0;
/// Limiter gain below which it drops too.
const SAFETY_LIMITER: f32 = 0.25;
/// The safety gain's recovery, samples.
const SAFETY_RECOVERY: f32 = 60000.0;
/// While the safety gain is not 1 the output is clipped to ±this.
const SAFETY_CLIP: f32 = 0.1;

/// The output stage.
#[derive(Debug)]
pub struct OutputStage {
    pub reverb: ReverbStage,
    /// The mixer's gain (output mode 1: the organ's level of that mode).
    pub mixer_gain: f32,
    /// The master gain (the preset's volume), an exponential ramp.
    pub master: Exp,
    /// The instrument's own level, which the preset's volume adds to, dB.
    level_db: f32,
    pub limiter: PeakLimiter,
    /// Running peak and the limiter's running minimum gain, as metered.
    pub peak: f32,
    pub limiter_floor: f32,
    /// The safety gain.
    pub safety: Linear,
    /// The block at the engine's rate, up to the master gain.
    mix: [Vec<f32>; 2],
    /// The interpolator to the host's rate, when that is above the engine's.
    upsampler: Option<Upsampler>,
    /// The block at the host's rate.
    pub out: [Vec<f32>; 2],
}

impl OutputStage {
    /// The stage for engine blocks of `block` frames, played at
    /// `host_rate`: `upsampling` times the engine's.
    pub fn new(
        organ: &Organ,
        preset: &OrganPreset,
        host_rate: f32,
        block: usize,
        upsampling: u32,
    ) -> Result<Self, SetupError> {
        if preset.output.mode != 1 {
            return Err(SetupError::OutputMode(preset.output.mode));
        }
        let limiter = &preset.output.limiter;
        let config = PeakLimiterConfig::from_preset(
            host_rate,
            2,
            u32::from(limiter.on),
            limiter.sharpness,
            limiter.threshold_db,
            limiter.gain_db,
            organ.master.limiter_shelf_db,
            organ.master.limiter_order,
        );
        // The master gain, from the data built when the instrument loads: the
        // instrument's level (-32 dB for the church organ) plus the preset's
        // volume, in dB.
        let mut master = Exp::new(1.0);
        master.set(db_to_gain(organ.master.level_db + preset.volume_db), 0.0);
        Ok(OutputStage {
            reverb: if preset.reverb.on { ReverbStage::WetBypassed } else { ReverbStage::Off },
            mixer_gain: db_to_gain(organ.master.mixer_levels_db[1]),
            master,
            level_db: organ.master.level_db,
            limiter: PeakLimiter::new(config),
            peak: 0.0,
            limiter_floor: 1.0,
            safety: Linear::new(1.0),
            mix: [vec![0.0; block], vec![0.0; block]],
            upsampler: (upsampling > 1).then(|| Upsampler::new(upsampling, 2)),
            out: std::array::from_fn(|_| vec![0.0; block * upsampling as usize]),
        })
    }

    /// Plays `room` on the send bus (none: the dry sum only).
    pub fn set_room(&mut self, room: Option<OrganRoom>) {
        if !matches!(self.reverb, ReverbStage::Off) {
            self.reverb = room.map_or(ReverbStage::WetBypassed, ReverbStage::Room);
        }
    }

    /// Glides the master gain to the preset volume `db` over `VOLUME_GLIDE_S`;
    /// a volume that is not finite is left out.
    pub fn set_volume(&mut self, db: f32, engine_rate: f32) {
        if db.is_finite() {
            self.master.set(db_to_gain(self.level_db + db), VOLUME_GLIDE_S * engine_rate);
        }
    }

    /// Starts the peak and the limiter's minimum gain over, as the meter
    /// does once it is read after each host block.
    pub fn reset_meter(&mut self) {
        self.peak = 0.0;
        self.limiter_floor = 1.0;
    }

    /// One block from the division buses into `out`.
    pub fn render(&mut self, divisions: &DivisionBuffers) {
        // The reverb stage's dry path: the divisions summed, division 0 first.
        for (c, out) in self.mix.iter_mut().enumerate() {
            out.fill(0.0);
            for d in 0..divisions.divisions {
                for (y, x) in out.iter_mut().zip(divisions.channel(d, c)) {
                    *y += *x;
                }
            }
        }
        // The wet path: the send bus summed the same way, through the room,
        // added in.
        if let ReverbStage::Room(room) = &mut self.reverb {
            for (c, send) in room.send.iter_mut().enumerate() {
                send.fill(0.0);
                for d in 0..divisions.divisions {
                    for (y, x) in send.iter_mut().zip(divisions.send_channel(d, c).unwrap_or_default()) {
                        *y += *x;
                    }
                }
            }
            room.process(&mut self.mix);
        }
        // Mode 1: in place by its gain, the
        // channels copied through (its anti-clicks idle).
        if self.mixer_gain != 1.0 {
            for v in self.mix.iter_mut().flatten() {
                *v *= self.mixer_gain;
            }
        }
        // The master ramp.
        if self.master.count == 0 {
            let g = self.master.value;
            if g != 1.0 {
                for v in self.mix.iter_mut().flatten() {
                    *v *= g;
                }
            }
        } else {
            for n in 0..self.mix[0].len() {
                let g = self.master.next();
                for out in &mut self.mix {
                    out[n] *= g;
                }
            }
        }
        // To the host's rate: interpolated, or as it is.
        match &mut self.upsampler {
            Some(upsampler) => {
                for (c, out) in self.out.iter_mut().enumerate() {
                    upsampler.process(c, &self.mix[c], out);
                }
            }
            None => std::mem::swap(&mut self.out, &mut self.mix),
        }
        self.limiter.process(&mut self.out);
        let meter = self.limiter.meter();
        if meter < self.limiter_floor {
            self.limiter_floor = meter;
        }
        for out in &self.out {
            for &v in out {
                let a = v.abs();
                if a > self.peak {
                    self.peak = a;
                }
            }
        }
        // The safety gain and clip.
        if SAFETY_PEAK < self.peak || self.limiter_floor < SAFETY_LIMITER {
            let g = 1.0 / (self.peak + self.peak);
            let g = if self.safety.value <= g { self.safety.value } else { g };
            self.safety.set_frames(g, 0.0);
            self.safety.set_frames(1.0, SAFETY_RECOVERY);
        }
        if self.safety.value != 1.0 {
            if self.peak < 0.1 && self.safety.target != 1.0 {
                self.safety.set_frames(1.0, 1000.0);
            }
            apply_ramp(&mut self.out, &mut self.safety);
            for v in self.out.iter_mut().flatten() {
                *v = v.clamp(-SAFETY_CLIP, SAFETY_CLIP);
            }
        }
    }
}

/// Applies the ramp on the output: by the ramp's value
/// before each step, or, idle, by its value unless that is 1.
fn apply_ramp(out: &mut [Vec<f32>; 2], ramp: &mut Linear) {
    if ramp.count == 0 {
        let g = ramp.value;
        if g != 1.0 {
            for v in out.iter_mut().flatten() {
                *v *= g;
            }
        }
        return;
    }
    for n in 0..out[0].len() {
        let g = ramp.next();
        for channel in out.iter_mut() {
            channel[n] *= g;
        }
    }
}
