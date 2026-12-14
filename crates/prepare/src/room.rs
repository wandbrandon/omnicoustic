//! Room reverb setup: the library's rooms, the preset's reverb settings and
//! the impulse synthesis of `effects::reverb_synth`.
//!
//! The preset names its room and gives it a mix (dB), size (m), duration
//! (s), pre-delay (s), early reflections (dB), tone and the output
//! high-pass (Hz). Synthesis reads size, duration, pre-delay, early
//! reflections and tone.
//!
//! The mix (dB) and the room's scale feed the per-mic dry/wet law
//! (`effects::reverb::mix_gains`).
//!
//! An instrument without the keyed engine's mics (a violin) plays in the
//! same rooms: [`RoomSetup::plain`] is the room on its plain stereo output.
use crate::Error;
use effects::reverb::{MicMix, RoomReverb, mix_gains};
use effects::reverb_synth::RoomSettings;
use library::Room;
use library::preset::Reverb;
use library::room::RoomSource;

/// The reverb a preset asks for, ready for the engine.
#[derive(Debug, Clone)]
pub struct RoomSetup {
    pub(crate) name: String,
    /// One impulse per mic channel, at the engine rate.
    pub(crate) impulses: Vec<Vec<f32>>,
    pub(crate) mix_db: f32,
    /// The k of `effects::reverb::mix_gains`.
    pub(crate) scale: f32,
    pub(crate) highpass_hz: f32,
}

impl RoomSetup {
    /// The engine's reverb configuration.
    pub(crate) fn config(&self) -> engine::RoomReverbConfig {
        engine::RoomReverbConfig { impulses: std::sync::Arc::new(self.impulses.clone()), highpass_hz: self.highpass_hz }
    }

    /// The room's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The room on a plain output at `sample_rate`, one channel per
    /// impulse, each heard as an omnidirectional mic at unit gain is: the
    /// preset's mix sets its dry and wet shares.
    ///
    /// # Errors
    ///
    /// The mix law's or the convolver's own ([`Error::Effect`]).
    pub fn plain(&self, sample_rate: u32, priority: engine::Priority) -> Result<RoomReverb, Error> {
        let mic = MicMix { gain: 1.0, compensated: false, pattern: 0.0 };
        let gains = mix_gains(Some((self.mix_db, self.scale)), &vec![mic; self.impulses.len()])?;
        Ok(RoomReverb::new(
            sample_rate as f32,
            engine::CONVOLVER_BLOCK,
            &self.impulses,
            self.highpass_hz,
            &gains,
            priority,
        )?)
    }
}

/// The room `r` asks for, for `channels` channels at `sample_rate`, or
/// `None` when it is off.
///
/// # Errors
///
/// A room the library's rooms lack ([`Error::NoRoom`]), one that is not synthesised
/// ([`Error::LegacyRoom`], [`Error::ImpulseRoom`]), or the synthesis' own failure.
pub fn room_setup(rooms: &[Room], r: &Reverb, channels: usize, sample_rate: u32) -> Result<Option<RoomSetup>, Error> {
    if !r.on {
        return Ok(None);
    }
    let room = rooms.iter().find(|d| d.name == r.room).ok_or_else(|| Error::NoRoom(r.room.clone()))?;
    let synth = match &room.source {
        RoomSource::Synthesized(s) => s,
        RoomSource::Legacy => return Err(Error::LegacyRoom(room.name.clone())),
        RoomSource::ImpulseFile => return Err(Error::ImpulseRoom(room.name.clone())),
    };
    let set = RoomSettings {
        channels,
        size: r.size,
        duration: r.duration,
        pre_delay: r.pre_delay,
        early_db: r.early_reflections_db,
        tone: r.tone,
    };
    let impulses = effects::reverb_synth::synthesize(synth, &set, sample_rate as f32)?;
    Ok(Some(RoomSetup {
        name: room.name.clone(),
        impulses,
        mix_db: r.mix_db,
        scale: room.mix_scale,
        highpass_hz: r.highpass_hz,
    }))
}
