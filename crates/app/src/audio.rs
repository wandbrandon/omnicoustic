//! The default audio device: the standalone app's [`Output`]. A player's
//! stream plays on it, and later streams take over from it without
//! stopping the notes sounding.
use omnicoustic::session::{Output, Target};
use omnicoustic::{Activity, Controls, LIVE_BLOCK, MidiMessage, Player, Renderer};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Why the default audio output could not play.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("no audio output device")]
    NoDevice,
    #[error(transparent)]
    Device(#[from] cpal::Error),
    #[error("unsupported device sample format {0:?}")]
    SampleFormat(cpal::SampleFormat),
    #[error("player prepared at {prepared} Hz but the output device runs at {device} Hz")]
    DeviceRate { prepared: u32, device: u32 },
    #[error("player prepared at {prepared} Hz but the output runs at {output} Hz")]
    OutputRate { prepared: u32, output: u32 },
    #[error("the audio output is not taking new streams")]
    NotTaking,
}

type Result<T> = std::result::Result<T, Error>;

/// How many replaced streams can be on their way to the device's callback,
/// or back from it, at once.
const IN_FLIGHT: usize = 2;

/// The lock, also after a holder panicked. Poisoning is not passed on: the
/// window and the audio output share this state, and one thread's panic
/// should not become a panic in each of the others. Every holder makes a
/// few assignments or one call, so the state is used as it was left.
fn locked<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The default output device and its configuration, if it takes 32-bit floats.
fn default_output() -> Result<(cpal::Device, cpal::StreamConfig)> {
    use cpal::traits::{DeviceTrait, HostTrait};
    let device = cpal::default_host().default_output_device().ok_or(Error::NoDevice)?;
    let supported = device.default_output_config()?;
    if supported.sample_format() != cpal::SampleFormat::F32 {
        return Err(Error::SampleFormat(supported.sample_format()));
    }
    Ok((device, supported.into()))
}

/// Sample rate of the default audio output device.
pub(crate) fn default_output_rate() -> Result<u32> {
    Ok(default_output()?.1.sample_rate)
}

/// A [`Player`] on the default audio output, playing what its [`Controls`]
/// send (events start at the next block, at most [`LIVE_BLOCK`] frames
/// later). The output stops when this is dropped.
pub(crate) struct Live {
    controls: Arc<Mutex<Controls>>,
    /// Renderers taking over, to the device's callback.
    swaps: SyncSender<Renderer>,
    /// Renderers done ringing, back from it.
    spent: Receiver<Renderer>,
    sample_rate: u32,
    _stream: cpal::Stream,
}

impl Live {
    /// Opens the default audio output on `player`'s stream; the player's
    /// sample rate must match the device's ([`default_output_rate`]).
    /// `activity` hears what the audio thread reports.
    pub(crate) fn start(player: &Player, activity: Arc<Activity>, sounding: Sounding) -> Result<Live> {
        use cpal::traits::{DeviceTrait, StreamTrait};
        let (device, config) = default_output()?;
        if config.sample_rate != player.sample_rate() {
            return Err(Error::DeviceRate { prepared: player.sample_rate(), device: config.sample_rate });
        }
        let channels = config.channels as usize;
        let (controls, mut renderer) = player.stream();
        // Streams that take over, in; streams that have finished ringing, out
        // (freed on the caller's thread, not the device's).
        let (swaps, arriving) = sync_channel::<Renderer>(IN_FLIGHT);
        let (leaving, spent) = sync_channel::<Renderer>(IN_FLIGHT + 2);
        let (mut l, mut r) = (vec![0f32; LIVE_BLOCK], vec![0f32; LIVE_BLOCK]);
        let mut used = LIVE_BLOCK;
        let troubled = activity.clone();
        let stream = device.build_output_stream(
            config,
            move |data: &mut [f32], _| {
                for frame in data.chunks_mut(channels) {
                    if used == LIVE_BLOCK {
                        let start = std::time::Instant::now();
                        while let Ok(next) = arriving.try_recv() {
                            renderer.take_over(next);
                        }
                        renderer.render(&mut l, &mut r);
                        while let Some(done) = renderer.retired() {
                            // A full queue frees it here rather than wait.
                            let _ = leaving.try_send(done);
                        }
                        activity.report_block(start.elapsed().as_secs_f32());
                        for (side, samples) in [&l, &r].into_iter().enumerate() {
                            activity.report_peak(side, samples.iter().fold(0., |peak, s| s.abs().max(peak)));
                        }
                        used = 0;
                    }
                    for (c, s) in frame.iter_mut().enumerate() {
                        *s = match sounding {
                            Sounding::Heard if c % 2 == 0 => l[used],
                            Sounding::Heard => r[used],
                            Sounding::Muted => 0.0,
                        };
                    }
                    used += 1;
                }
            },
            move |e| {
                troubled.report_stream_error();
                eprintln!("audio stream error: {e}");
            },
            None,
        )?;
        stream.play()?;
        Ok(Live {
            controls: Arc::new(Mutex::new(controls)),
            swaps,
            spent,
            sample_rate: player.sample_rate(),
            _stream: stream,
        })
    }

    /// Plays a player's [`Player::stream`] from now on without stopping:
    /// notes sounding keep ringing with the old setup until released, new
    /// notes play the new one ([`Controls::take_over`]). It must run at the
    /// same rate. Making a stream takes a while, so it is best made on a
    /// thread where that doesn't matter.
    pub(crate) fn take_over(&mut self, (controls, renderer): (Controls, Renderer)) -> Result<()> {
        if renderer.sample_rate() != self.sample_rate {
            return Err(Error::OutputRate { prepared: renderer.sample_rate(), output: self.sample_rate });
        }
        self.collect();
        self.swaps.try_send(renderer).map_err(|_| Error::NotTaking)?;
        drop(self.controls().take_over(controls));
        Ok(())
    }

    /// The notes and pedals of the stream playing. The audio thread never
    /// takes this lock, so another thread (a MIDI device's) can share them.
    pub(crate) fn controls(&self) -> MutexGuard<'_, Controls> {
        locked(&self.controls)
    }

    /// The output's sample rate.
    pub(crate) fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Frees streams that have finished ringing (call now and then).
    pub(crate) fn collect(&self) {
        while self.spent.try_recv().is_ok() {}
    }
}

/// Whether the device gets what is rendered or silence. Muted, everything
/// still runs and is measured (blocks, peaks, underruns); only the samples
/// written to the device are zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sounding {
    Heard,
    Muted,
}

/// The default audio device as the session's output.
pub(crate) struct Device {
    live: Mutex<Option<Live>>,
    activity: Arc<Activity>,
    /// Where MIDI devices send: the controls of the stream playing.
    target: Target,
    sounding: Sounding,
}

impl Device {
    pub(crate) fn new(target: Target, sounding: Sounding) -> Self {
        Device { live: Mutex::new(None), activity: Arc::default(), target, sounding }
    }
}

impl Output for Device {
    /// The rate of the output playing; with none (not started yet, or
    /// dropped after a failure) the device's rate as it is now, so a device
    /// that changed its rate is followed by the next preset prepared.
    fn rate(&self) -> omnicoustic::Result<Option<u32>> {
        if let Some(live) = locked(&self.live).as_ref() {
            return Ok(Some(live.sample_rate()));
        }
        default_output_rate().map(Some).map_err(|e| omnicoustic::Error::Output(Box::new(e)))
    }

    fn play(&self, player: &Player) -> omnicoustic::Result<()> {
        let playing = locked(&self.live).is_some();
        // Made before taking the lock: notes keep going while it takes tens of milliseconds.
        let result = if playing {
            let stream = player.stream();
            locked(&self.live).as_mut().map_or(Ok(()), |live| live.take_over(stream))
        } else {
            Live::start(player, self.activity.clone(), self.sounding).map(|live| *locked(&self.live) = Some(live))
        };
        // An output that refuses streams has stopped (its callback no
        // longer takes them) or changed rate: it is dropped, and the next
        // preset starts a new one.
        if result.is_err() {
            *locked(&self.live) = None;
        }
        self.target.point_at(locked(&self.live).as_ref().map(|live| live.controls.clone()));
        result.map_err(|e| omnicoustic::Error::Output(Box::new(e)))
    }

    fn apply(&self, message: MidiMessage) {
        if let Some(live) = locked(&self.live).as_ref() {
            live.controls().apply(message, 0);
        }
    }

    fn keyboards(&self) -> &omnicoustic::Keyboards {
        self.target.keyboards()
    }

    fn activity(&self) -> &Activity {
        &self.activity
    }

    fn collect(&self) {
        if let Some(live) = locked(&self.live).as_ref() {
            live.collect();
        }
    }
}
