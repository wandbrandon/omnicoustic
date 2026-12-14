//! How urgently a helper thread's results are needed.
//!
//! The audio thread waits for its helpers (voices on other threads, the
//! convolver's tail), and the system runs it at audio priority but them at
//! the ordinary one. On a busy machine anything else can then hold up a
//! helper and, through it, the audio: live, helpers need the audio thread's
//! priority. Offline nothing can be late, and the rest of the machine stays
//! usable.

/// A helper thread's priority.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Priority {
    /// For offline rendering.
    #[default]
    Ordinary,
    /// For an audio thread that must not wait on anything else.
    Audio,
}

/// The audio period the scheduler is told to expect: the live block at the
/// usual rate. It only guides the scheduler, so other rates can share it.
const PERIOD_FRAMES: u32 = 512;
const PERIOD_RATE: u32 = 48_000;

impl Priority {
    /// Gives the calling thread, a helper starting up, this priority. Where
    /// the system refuses, the thread carries on at the ordinary one.
    pub fn apply(self) {
        if self == Priority::Audio
            && let Err(e) = audio_thread_priority::promote_current_thread_to_real_time(PERIOD_FRAMES, PERIOD_RATE)
        {
            eprintln!("no audio priority for a helper thread: {e}");
        }
    }
}
