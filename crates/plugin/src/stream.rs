//! The engine behind the plugin, independent of the plugin format.
//!
//! A [`Session`] prepares instruments on its own thread and hands them to the
//! [`HostOutput`], where the audio thread takes them up: notes sounding at
//! the handover ring on with the old setup until released; new notes play
//! the new one. Whatever the audio thread is done with goes back to another
//! thread to be dropped, so it never frees memory.
//!
//! The sound comes from Omnicoustic's instrument library
//! ([`omnicoustic::library`]); without it the plugin is silent.
use crate::instruments::INSTRUMENTS;
use crate::params::Values;
use crate::{HARDNESS, INSTRUMENT, REVERB};
use crossbeam_queue::ArrayQueue;
use omnicoustic::session::{Chosen, Heard, Output, Session, heard};
use omnicoustic::{Activity, Controls, Keyboards, MAX_STREAM_BLOCK, MidiMessage, Player, Renderer};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

/// How often the host's parameters and the window's settings are compared.
const WATCH_EVERY: Duration = Duration::from_millis(20);

/// The settings the host's parameters ask for, as hosts see them.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Setup {
    /// Index into [`INSTRUMENTS`].
    pub instrument: usize,
    /// Hammer hardness, rounded to 0.01 so automation does not prepare on every step.
    pub hardness: i32,
    pub reverb: bool,
}

type Engine = (Controls, Renderer);

/// What the audio thread is done with, held only to be dropped on another thread.
#[expect(dead_code, reason = "held only to be dropped on another thread")]
enum Spent {
    Controls(Controls),
    Renderer(Renderer),
}

/// The output the session plays on: the host's, through its audio thread.
pub(crate) struct HostOutput {
    /// The host's rate while the plugin is active, 0 while it is not ([`HostOutput::active_rate`]).
    rate: AtomicU32,
    /// Engines ready to take over, with the rate each was prepared for; a
    /// newer one pushes out one that wasn't taken up.
    ready: ArrayQueue<(u32, Engine)>,
    /// Notes and pedals from the window, for the audio thread.
    from_window: ArrayQueue<MidiMessage>,
    /// Notes and pedals from the host, for the window.
    pub(crate) heard: Heard,
    /// How the host's channels play the instrument.
    pub(crate) keyboards: Keyboards,
    activity: Arc<Activity>,
    retired: ArrayQueue<Spent>,
    closing: AtomicBool,
}

impl HostOutput {
    pub(crate) fn new(activity: Arc<Activity>) -> Self {
        HostOutput {
            rate: AtomicU32::new(0),
            ready: ArrayQueue::new(2),
            from_window: ArrayQueue::new(256),
            heard: heard(),
            keyboards: Keyboards::default(),
            activity,
            retired: ArrayQueue::new(16),
            closing: AtomicBool::new(false),
        }
    }

    /// The plugin was activated: engines are prepared for this rate from
    /// now on (one prepared for another rate is refused when it arrives),
    /// and what the window played meanwhile is not played late.
    pub(crate) fn activate(&self, rate: u32) {
        self.rate.store(rate, Ordering::SeqCst);
        while self.ready.pop().is_some() {}
        while self.from_window.pop().is_some() {}
    }

    /// The plugin was deactivated: nothing is prepared until it is active again.
    pub(crate) fn deactivate(&self) {
        self.rate.store(0, Ordering::SeqCst);
    }

    /// Ends [`watch`].
    pub(crate) fn close(&self) {
        self.closing.store(true, Ordering::SeqCst);
    }

    /// The rate engines are prepared for, while the plugin is active.
    fn active_rate(&self) -> Option<u32> {
        Some(self.rate.load(Ordering::SeqCst)).filter(|r| *r > 0)
    }
}

impl Output for HostOutput {
    fn rate(&self) -> omnicoustic::Result<Option<u32>> {
        Ok(self.active_rate())
    }

    fn play(&self, player: &Player) -> omnicoustic::Result<()> {
        self.ready.force_push((player.sample_rate(), player.stream()));
        Ok(())
    }

    fn apply(&self, message: MidiMessage) {
        self.from_window.force_push(message);
    }

    fn keyboards(&self) -> &Keyboards {
        &self.keyboards
    }

    fn activity(&self) -> &Activity {
        &self.activity
    }
}

/// Keeps the host's parameters and the session in step, and frees what the
/// audio thread retired, until the plugin closes. The parameters arrive on the
/// audio thread, which can't ask for anything that takes time.
#[expect(clippy::needless_pass_by_value, reason = "the watching thread owns its shares")]
pub(crate) fn watch(values: Arc<Values>, session: Session, host: Arc<HostOutput>) {
    let mut last = values.setup();
    while !host.closing.load(Ordering::SeqCst) {
        std::thread::sleep(WATCH_EVERY);
        while host.retired.pop().is_some() {}
        let asked = values.setup();
        if asked != last {
            let id = INSTRUMENTS[asked.instrument].1;
            if asked.instrument != last.instrument && session.read(|now| now.wanted_id() != id) {
                session.load(id, Chosen::First);
            }
            if asked.hardness != last.hardness {
                session.edit("hammer_hardness", asked.hardness as f32 / 100.);
            }
            if asked.reverb != last.reverb {
                session.edit("reverb_switch", if asked.reverb { 1. } else { 0. });
            }
            last = asked;
            continue;
        }
        // Nothing asked for and everything prepared: what the window set shows in the host.
        let latest = session.latest();
        let shown = session.read(|now| {
            let preset = now.preset.as_ref().filter(|_| now.generation == latest)?;
            let value = |id| preset.parameter(id).ok().map(|p| p.value);
            let instrument = INSTRUMENTS.iter().position(|i| i.1 == now.id)?;
            Some(Setup {
                instrument,
                hardness: (value("hammer_hardness").unwrap_or(asked.hardness as f32 / 100.) * 100.).round() as i32,
                reverb: value("reverb_switch").map_or(asked.reverb, |v| v >= 0.5),
            })
        });
        if let Some(shown) = shown.filter(|s| *s != asked) {
            values.set(INSTRUMENT, shown.instrument as f64);
            values.set(HARDNESS, shown.hardness as f64 / 100.);
            values.set(REVERB, if shown.reverb { 1. } else { 0. });
            last = values.setup();
        }
    }
}

/// The plugin's engine on the audio thread: notes and pedals in, stereo out.
pub(crate) struct Stream {
    host: Arc<HostOutput>,
    engine: Option<Engine>,
    /// The output gain, smoothed towards the Volume parameter.
    gain: f32,
    smoothing: f32,
    left: Vec<f32>,
    right: Vec<f32>,
}

impl Stream {
    /// Allocates: call when the plugin is activated.
    pub(crate) fn start(host: Arc<HostOutput>, sample_rate: f64) -> Self {
        Stream {
            host,
            engine: None,
            gain: 1.,
            // A 5 ms exponential glide.
            smoothing: (-1. / (0.005 * sample_rate)).exp() as f32,
            left: vec![0.; MAX_STREAM_BLOCK],
            right: vec![0.; MAX_STREAM_BLOCK],
        }
    }

    /// Hands over to a newly prepared engine, if one is ready, returns what
    /// has stopped ringing, and plays what the window played.
    pub(crate) fn swap(&mut self) {
        let host = &self.host;
        let rate = host.active_rate();
        while let Some((prepared_for, (controls, renderer))) = host.ready.pop() {
            if Some(prepared_for) != rate {
                // Prepared before the host changed the rate (or deactivated): the next one comes at this rate.
                let _ = host.retired.push(Spent::Controls(controls));
                let _ = host.retired.push(Spent::Renderer(renderer));
                continue;
            }
            match self.engine.as_mut() {
                Some((c, r)) => {
                    // A full retire queue drops here rather than block; it holds sixteen.
                    let _ = host.retired.push(Spent::Controls(c.take_over(controls)));
                    r.take_over(renderer);
                }
                None => self.engine = Some((controls, renderer)),
            }
        }
        if let Some((c, r)) = self.engine.as_mut() {
            while let Some(done) = r.retired() {
                let _ = host.retired.push(Spent::Renderer(done));
            }
            while let Some(message) = host.from_window.pop() {
                c.apply(message, 0);
            }
        }
    }

    /// The controls of the engine playing, for notes and pedals `offset`
    /// frames into the next [`Stream::render`] (at most [`MAX_STREAM_BLOCK`]).
    pub(crate) fn controls(&self) -> Option<&Controls> {
        self.engine.as_ref().map(|(c, _)| c)
    }

    /// Renders the next block (at most [`MAX_STREAM_BLOCK`] frames) at
    /// `gain`, gliding to it; silence until an engine is ready.
    pub(crate) fn render(&mut self, left: &mut [f32], right: &mut [f32], gain: f32) {
        let n = left.len().min(right.len()).min(MAX_STREAM_BLOCK);
        let Some((_, renderer)) = self.engine.as_mut() else {
            left.fill(0.);
            right.fill(0.);
            return;
        };
        let (l, r) = (&mut self.left[..n], &mut self.right[..n]);
        renderer.render(l, r);
        for i in 0..n {
            self.gain = gain + (self.gain - gain) * self.smoothing;
            left[i] = l[i] * self.gain;
            right[i] = r[i] * self.gain;
        }
    }
}
