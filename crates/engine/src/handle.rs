//! The control side: sends events and banks to the audio thread and collects
//! retired banks for dropping.
use super::*;

#[derive(Debug, PartialEq, Eq)]
pub enum SendError {
    QueueFull,
    /// A note's key or velocity above 127.
    OutOfRange,
}

/// Control-side handle.
#[derive(Debug)]
pub struct EngineHandle {
    pub(crate) events: Arc<ArrayQueue<Event>>,
    pub(crate) retired: Arc<ArrayQueue<Arc<VoiceBank>>>,
}

impl EngineHandle {
    /// Queues `event`. Keys and velocities are MIDI's 0..=127; the engine
    /// indexes its 128 keys by them.
    ///
    /// # Errors
    ///
    /// [`SendError::OutOfRange`] for a note whose key or velocity is above 127;
    /// [`SendError::QueueFull`] when the audio thread has not yet taken the
    /// events already queued.
    pub fn send(&self, event: Event) -> Result<(), SendError> {
        if let Event::NoteOn { key, velocity, .. } = event
            && (key > 127 || velocity > 127)
        {
            return Err(SendError::OutOfRange);
        }
        if let Event::NoteOff { key, .. } = event
            && key > 127
        {
            return Err(SendError::OutOfRange);
        }
        self.events.push(event).map_err(|_| SendError::QueueFull)
    }

    /// Queues a note-on for `key` at `velocity`, to sound at the start of the
    /// next block.
    ///
    /// # Errors
    ///
    /// As [`Self::send`]: a key or velocity above 127, or a full event queue.
    pub fn note_on(&self, key: u8, velocity: u8) -> Result<(), SendError> {
        self.send(Event::NoteOn { key, velocity, channel: 0, offset: 0 })
    }

    /// Queues a note-off for `key`, to act at the start of the next block.
    ///
    /// # Errors
    ///
    /// As [`Self::send`]: a key above 127, or a full event queue.
    pub fn note_off(&self, key: u8) -> Result<(), SendError> {
        self.send(Event::NoteOff { key, velocity: 0, offset: 0 })
    }

    /// Moves the pedal input; what it plays is the preset's assignment.
    ///
    /// # Errors
    ///
    /// [`SendError::QueueFull`] when the audio thread has not yet taken the
    /// events already queued.
    pub fn pedal(&self, input: PedalInput, value: f32) -> Result<(), SendError> {
        self.send(Event::Pedal { input, value, offset: 0 })
    }

    /// Hands the audio thread a new bank of voices to play from.
    ///
    /// # Errors
    ///
    /// [`SendError::QueueFull`] when the audio thread has not yet taken the
    /// events already queued.
    pub fn set_bank(&self, bank: Arc<VoiceBank>) -> Result<(), SendError> {
        self.send(Event::SetBank(bank))
    }

    /// Drop banks the audio thread has finished with (call periodically).
    pub fn collect_garbage(&self) -> usize {
        let mut n = 0;
        while self.retired.pop().is_some() {
            n += 1;
        }
        n
    }
}
