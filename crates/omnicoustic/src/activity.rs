//! What the sound side tells an editor: written from the audio thread without
//! waiting, read on the editor's.
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

const KEYS: usize = 128;

/// For each key, its newest strike's velocity (taken once) and whether it is
/// down; the output's peak level on each side and the slowest block since they
/// were last read; and how often the device has reported trouble.
#[derive(Debug)]
pub struct Activity {
    strikes: [AtomicU32; KEYS],
    down: [AtomicBool; KEYS],
    peaks: [AtomicU32; 2],
    stream_errors: AtomicU32,
    slowest_block: AtomicU32,
}

impl Default for Activity {
    fn default() -> Self {
        Activity {
            strikes: std::array::from_fn(|_| AtomicU32::new(0)),
            down: std::array::from_fn(|_| AtomicBool::new(false)),
            peaks: Default::default(),
            stream_errors: AtomicU32::new(0),
            slowest_block: AtomicU32::new(0),
        }
    }
}

impl Activity {
    pub fn note_on(&self, key: u8, velocity: f32) {
        self.strikes[key as usize % KEYS].store(velocity.to_bits(), Ordering::Relaxed);
        self.set_down(key, true);
    }

    pub fn note_off(&self, key: u8) {
        self.set_down(key, false);
    }

    pub fn set_down(&self, key: u8, down: bool) {
        self.down[key as usize % KEYS].store(down, Ordering::Relaxed);
    }

    /// One block's peak on one side (0 left, 1 right), from the audio thread.
    pub fn report_peak(&self, side: usize, peak: f32) {
        // One writer: a read landing in between loses one block's peak at worst.
        if peak > f32::from_bits(self.peaks[side].load(Ordering::Relaxed)) {
            self.peaks[side].store(peak.to_bits(), Ordering::Relaxed);
        }
    }

    /// The device reported trouble with the stream, such as a buffer it could not fill in time.
    pub fn report_stream_error(&self) {
        self.stream_errors.fetch_add(1, Ordering::Relaxed);
    }

    /// How many times the device has reported trouble.
    pub fn stream_errors(&self) -> u32 {
        self.stream_errors.load(Ordering::Relaxed)
    }

    /// How long one block took to render, from the audio thread.
    pub fn report_block(&self, seconds: f32) {
        if seconds > f32::from_bits(self.slowest_block.load(Ordering::Relaxed)) {
            self.slowest_block.store(seconds.to_bits(), Ordering::Relaxed);
        }
    }

    /// The slowest block since the last call, in seconds.
    pub fn take_slowest_block(&self) -> f32 {
        f32::from_bits(self.slowest_block.swap(0, Ordering::Relaxed))
    }

    /// The highest peak on one side since the last call.
    pub fn take_peak(&self, side: usize) -> f32 {
        f32::from_bits(self.peaks[side].swap(0, Ordering::Relaxed))
    }
}
