//! The reverb's room: a convolution of the send bus with the room's response.
//!
//! The organ's rooms are the vendor's built-in synthesised rooms, the same
//! family as the piano's: nothing is sampled. A room is a definition (time
//! slices of a spectrum, reflections, a noise density and tilt) from which
//! [`effects::reverb_synth::synthesize`] builds one impulse per output
//! channel at the engine rate, shaped by the preset's Room Dimensions,
//! Duration, Pre-delay, Early Reflections and Tone. The trial's synthesis
//! and convolver are the piano's code (research/organ/notes/reverb-noise.md
//! lists the comparison), so the organ calls them as they are.
//!
//! The wet path, per 64-frame block:
//!
//!   send\[c\] = Σ_d bus_B\[d\]\[c\]          (division 0 first, plain sums)
//!   wet\[c\]  = (h_c ∗ send\[c\])           (the convolver, channel c on impulse c)
//!   out\[c\] += wet\[c\]
//!
//! The send bus carries each pipe at its own send gain (the pipe placement
//! sets it from the Reverb Mix and the stop's Reverb Mix), through the
//! division's delay lines, case resonance and EQ like the dry bus. The
//! organ's room has no dry share (its dry gain is 0, its wet gain 1) and,
//! unlike the piano's, no output high-pass. Reverb Resampling and Reverb
//! Envelope are only read for impulse-file rooms, which no preset names.
//!
//! The rooms are the library's ([`library::Library::organ_rooms`]): the
//! organ's list names the piano's rooms it shares and holds the ones it has
//! of its own, converted from the table in the trial's executable by
//! research/otq's `omnicoustic-import-organ`.

use effects::mtconvolver::{Channels, Mix, MtConvolver, Route};
use effects::reverb_synth::{RoomSettings, synthesize};
use library::Room;
use library::preset::organ::OrganPreset;
use library::room::RoomSource;

/// Why the room cannot be set up.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ReverbError {
    #[error("the preset's room {0:?} is not among the organ's rooms")]
    NoRoom(String),
    #[error("room {0:?} is not a synthesised room")]
    NotSynthesised(String),
    #[error("room {room:?}: {source}")]
    Synthesis { room: String, source: effects::Error },
}

/// The room's convolution of the send bus.
#[derive(Debug)]
pub struct OrganRoom {
    /// The room's name, as the preset gives it.
    pub name: String,
    convolver: MtConvolver,
    /// The send bus summed over the divisions, then the room's output.
    pub send: [Vec<f32>; 2],
    /// The room's output for the last block, before it is added in.
    pub wet: [Vec<f32>; 2],
}

impl OrganRoom {
    /// The room the preset's reverb names, or `None` when its reverb is off.
    pub fn new(
        rooms: &[Room],
        preset: &OrganPreset,
        sample_rate: f32,
        block: usize,
    ) -> Result<Option<Self>, ReverbError> {
        let r = &preset.reverb;
        if !r.on {
            return Ok(None);
        }
        let room = rooms.iter().find(|d| d.name == r.room).ok_or_else(|| ReverbError::NoRoom(r.room.clone()))?;
        let RoomSource::Synthesized(definition) = &room.source else {
            return Err(ReverbError::NotSynthesised(room.name.clone()));
        };
        // The proxy hands the manager the output channel count (2) and the
        // engine rate; the variant carries the preset's settings.
        let settings = RoomSettings {
            channels: 2,
            size: r.size_m,
            duration: r.duration_s,
            pre_delay: r.pre_delay_s,
            early_db: r.early_reflections_db,
            tone: r.tone,
        };
        let synthesis = |source| ReverbError::Synthesis { room: room.name.clone(), source };
        let impulses = synthesize(definition, &settings, sample_rate).map_err(synthesis)?;
        let routes: Vec<Route> = (0..impulses.len()).map(|c| (c, c, c, 1.0)).collect();
        let convolver =
            MtConvolver::new(block, &impulses, &routes, impulses.len(), impulses.len()).map_err(synthesis)?;
        Ok(Some(OrganRoom {
            name: room.name.clone(),
            convolver,
            send: [vec![0.0; block], vec![0.0; block]],
            wet: [vec![0.0; block], vec![0.0; block]],
        }))
    }

    /// One block: `send` (already summed) through the room, added to `out`.
    pub fn process(&mut self, out: &mut [Vec<f32>; 2]) {
        {
            let ins: Channels<&[f32]> = self.send.iter().map(Vec::as_slice).collect();
            let mut outs: Channels<&mut [f32]> = self.wet.iter_mut().map(Vec::as_mut_slice).collect();
            self.convolver.process(&ins, &mut outs, Mix::Replace);
        }
        // The room's mix: the send times its dry gain 0,
        // plus the convolution at wet gain 1; then OrganReverb adds it in.
        for (o, w) in out.iter_mut().zip(&self.wet) {
            for (y, x) in o.iter_mut().zip(w) {
                *y += *x;
            }
        }
    }
}
