//! The sympathetic string network (the harp stage, which pianos use too), its
//! pedal reverb and the glissando.
use super::*;
use crate::Error;

/// The sustain threshold, and how long, in seconds, the network floor
/// follows the sustain after it falls through.
pub(crate) const HARP_FLOOR_THRESHOLD: f32 = 0.5;

pub(crate) const HARP_FLOOR_FOLLOW: f32 = 0.3;

/// A soft re-take (a note under the damper velocity threshold, see
/// `AudioEngine::damps_softly`) holds the network's pedal floor at most
/// at this value, for [`RETAKE_SECONDS`].
pub(crate) const RETAKE_FLOOR: f32 = 0.1;
pub(crate) const RETAKE_SECONDS: f32 = 0.4;
/// A re-taken voice's note-off ends the hold once this much of it has run.
pub(crate) const RETAKE_CLEAR_SECONDS: f32 = 0.5;

/// One 64-frame block of the pedals as the string network takes them.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct NetworkPedals {
    /// max(sustain, harmonic pedal): the damper woosh's pedal.
    pub(crate) pedal: f32,
    /// The pedal floor, which the reverb's smoother follows.
    pub(crate) floor: f32,
    /// The floor the network itself takes: [`floor`](Self::floor), at most
    /// [`RETAKE_FLOOR`] while a soft re-take's hold runs.
    pub(crate) network_floor: f32,
    /// Whether the hold still runs after this block, which caps the
    /// reverb's pedal measure at [`RETAKE_FLOOR`] too.
    pub(crate) held_after: bool,
    /// The celeste pedal, which the damper woosh's gain follows.
    pub(crate) celeste: f32,
    /// Whether the block starts a 64-frame grid block (the host block's
    /// first one may finish a grid block begun in the previous host block):
    /// the reverb's smoother steps once per grid block.
    pub(crate) starts_grid: bool,
}

/// The sympathetic-string / soundboard network of the harp stage, built
/// off the audio thread.
#[derive(Debug, Clone)]
pub struct HarpSetup {
    pub description: HarpDescription,
    /// Damper position → lift factor, also the pedal floor curve.
    pub damper_curve: (Vec<f32>, Vec<f32>),
    /// Per MIDI key: the string index in the description, the three sends
    /// into the network's buses, and whether the key has a damper.
    pub strings: Vec<Option<usize>>,
    pub sends: Vec<[f32; 3]>,
    pub has_damper: Vec<bool>,
    /// `prepare::note::resonance::HarpData::floor_held`: the pedal
    /// floor is max(sustain, 1) instead of max(sustain, harmonic pedal).
    pub floor_held: bool,
    /// The guitar's string driver, when the model has one.
    pub guitar: Option<GuitarSetup>,
    /// The guitar's hand noises, when the model has their samples.
    pub hand_noises: Option<std::sync::Arc<HandNoises>>,
    /// The pedal reverb, present when some key's reverb send is nonzero.
    pub reverb: Option<HarpReverbSetup>,
    /// The damper woosh, when the model uses it.
    pub woosh: Option<damper_woosh::DamperWooshSetup>,
}

/// The harp reverb inputs of the harp stage.
#[derive(Debug, Clone)]
pub struct HarpReverbSetup {
    /// Up to two channels; the engine keeps min(mics, 2).
    pub params: effects::harp_reverb::HarpReverbParams,
    /// Per MIDI key: the voice's reverb send.
    pub sends: Vec<f32>,
    /// The harp network output's reverb send.
    pub harp_return: f32,
    /// The input gain and feedback gain curves of the pedal measure.
    pub input_curve: (Vec<f32>, Vec<f32>),
    pub feedback_curve: (Vec<f32>, Vec<f32>),
    /// min(mean of the keys' reverb levels, 1).
    pub level: f32,
    /// The kernel of the pedal measure's floor smoother
    /// ([`physics::pedal_smoother`]).
    pub smoother: physics::pedal_smoother::Kernel,
    /// The keys the pedal measure averages over: every playable key, the
    /// rebuilt (demo-muted) ones too, as the trial's network keeps a damper
    /// record for each whether it has strings or not (0x100757b24 averages
    /// 88 records on the S. Erard, 80 of them with strings).
    pub measured_keys: Vec<u8>,
}

pub(crate) struct HarpReverbStage {
    pub(crate) net: effects::harp_reverb::HarpReverb,
    pub(crate) sends: Vec<f32>,
    pub(crate) harp_return: f32,
    pub(crate) input_curve: library::Curve,
    pub(crate) feedback_curve: library::Curve,
    pub(crate) level: f32,
    pub(crate) smoother: physics::pedal_smoother::Smoother,
    pub(crate) measured_keys: Vec<u8>,
    pub(crate) input: Vec<f32>,
    /// The woosh's share of the reverb input, aligned with the harp queue.
    pub(crate) woosh: Vec<f32>,
    pub(crate) out: [Vec<f32>; 2],
}

/// The most the harp path can fall behind: the network runs on multiples
/// of four samples (the self-response step of `physics::soundboard`
/// requires it), so with a block size that is
/// not one, up to three input samples wait for the next block. The engine's
/// 64-frame blocks never leave any, and neither do blocks that are
/// multiples of four here: the output is delayed (once, by the shortfall)
/// only when a block's samples are not all processed.
pub(crate) const HARP_LATENCY: usize = 3;

/// The glissando's settings, on a preset whose Glissando switch is on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlissandoSetup {
    /// Keyswitch mode (or model kind 6 / 7): every key on the way;
    /// otherwise, unless the notes mix white and black keys, only the keys
    /// of the start's colour.
    pub chromatic: bool,
    /// Set as `chromatic` / for model kind 4 (the harps): the strokes
    /// speed up, each step 1 + c·e^−i times the base (c = 1.4 / 0.6 up,
    /// 0.7 / 0.3 down), the level falling by 0.9 a note.
    pub fast: bool,
    pub harp: bool,
    /// Strokes per second at velocity 0 and 1.
    pub rate: [f32; 2],
}

/// A queued glissando event of `key` at `time` (engine seconds), with the
/// step `dt` after it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct GlissEntry {
    pub(crate) action: GlissAction,
    pub(crate) key: u8,
    pub(crate) time: f64,
    pub(crate) dt: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum GlissAction {
    /// A note-on at `value`. `last` is the stroke's last note-on, whose
    /// level becomes the played note's while a key of the chord it left is
    /// still down.
    On {
        value: f32,
        last: bool,
    },
    Off,
}

/// A key's sounding note-on, at its engine time (s), by who played it:
/// the glissando's held notes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Held {
    Key(f64),
    Glissando(f64),
}

impl Held {
    pub(crate) fn time(self) -> f64 {
        match self {
            Self::Key(t) | Self::Glissando(t) => t,
        }
    }
}

/// The glissando's state: the queued events (preallocated), the stroke
/// they play and the side the next stroke starts from.
#[derive(Debug, Clone)]
pub(crate) struct Glissando {
    pub(crate) queue: Vec<GlissEntry>,
    pub(crate) stroke: Stroke,
    pub(crate) side: StrokeSide,
}

/// The queued stroke. The queue is empty exactly while it is idle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Stroke {
    Idle,
    /// `played` of the queue's events are played. It ends on the note
    /// `target` (`target_value` its level) and left the `chord` (a key
    /// crossed out at its note-off).
    Playing {
        played: usize,
        target: u8,
        target_value: f32,
        chord: [Option<u8>; GLISS_HELD],
    },
    /// Every event played. The queue stays until the next stroke releases
    /// it, and keeps the 40 ms chord test off until then.
    PlayedOut,
}

/// The held key a stroke's interval counts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StrokeSide {
    Highest,
    Lowest,
    /// Once the target's note-off ended a stroke: the next takes the lowest
    /// when its key is at most the highest held key, else the highest, and
    /// keeps that side.
    ByKey,
}

/// The held notes a glissando starts from (twelve at most).
pub(crate) const GLISS_HELD: usize = 12;

/// Queue capacity: twelve strokes of a full keyboard, note-ons and offs.
pub(crate) const GLISS_QUEUE: usize = 12 * 2 * 128 + 12;

/// Where a harp pedal sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum PedalPosition {
    Flat,
    #[default]
    Natural,
    Sharp,
}

impl PedalPosition {
    /// The bend it gives its strings, in semitones.
    fn semitones(self) -> f32 {
        match self {
            PedalPosition::Flat => -1.0,
            PedalPosition::Natural => 0.0,
            PedalPosition::Sharp => 1.0,
        }
    }
}

/// The harp's seven pedals, C, D, E, F, G, A, B.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct HarpPedals(pub(crate) [PedalPosition; 7]);

impl HarpPedals {
    /// The pedal of pitch class `pc`, `None` on a black key.
    pub(crate) fn at(self, pc: usize) -> Option<PedalPosition> {
        const PC_PEDAL: [Option<usize>; 12] =
            [Some(0), None, Some(1), None, Some(2), Some(3), None, Some(4), None, Some(5), None, Some(6)];
        PC_PEDAL[pc].map(|p| self.0[p])
    }

    /// The bend (cents) of `key`: ±100 or 0 on a white key by its pedal,
    /// none on a black key.
    pub(crate) fn cents(self, key: u8) -> f32 {
        self.at(key as usize % 12).map_or(0.0, |p| p.semitones() * 100.0)
    }

    pub(crate) fn all_natural(self) -> bool {
        self == HarpPedals::default()
    }
}

/// The diatonic driver's value of key `k`: the largest damper value
/// (`value` of a key, `None` without one) among its own key with its pedal
/// natural, the key below with its pedal sharp and the key above with its
/// pedal flat (white keys only); `None` when none of them reaches it.
pub(crate) fn diatonic_value(pedals: HarpPedals, k: usize, value: impl Fn(usize) -> Option<f32>) -> Option<f32> {
    let mut best: Option<f32> = None;
    let mut take = |v: Option<f32>| {
        if let Some(v) = v
            && best.is_none_or(|b| !(v <= b))
        {
            best = Some(v);
        }
    };
    if k > 0 && pedals.at((k - 1) % 12) == Some(PedalPosition::Sharp) {
        take(value(k - 1));
    }
    if pedals.at((k + 1) % 12) == Some(PedalPosition::Flat) {
        take(value(k + 1));
    }
    if pedals.at(k % 12) == Some(PedalPosition::Natural) {
        take(value(k));
    }
    best
}

/// The diatonic driver, after the strings' dampers: each key's string
/// takes its [`diatonic_value`] over the strings' values (`strings` per
/// MIDI key, from key 0). A string none reaches is damped: value 0, flag
/// set.
pub(crate) fn diatonic_dampers(
    pedals: HarpPedals,
    strings: &[Option<usize>],
    values: &mut [f32],
    flags: &mut [bool],
    out: &mut [f32],
) {
    // Below any damper value: no key reaches the string.
    const NONE: f32 = -99.0;
    out.fill(NONE);
    let string = |k: usize| strings.get(k).copied().flatten();
    for k in 0..strings.len().min(128) {
        let Some(j) = string(k) else { continue };
        if let Some(v) = diatonic_value(pedals, k, |i| string(i).map(|s| values[s])) {
            out[j] = v;
        }
    }
    for (j, &o) in out.iter().enumerate() {
        values[j] = if o != NONE { o } else { 0.0 };
        if o == NONE {
            flags[j] = true;
        }
    }
}

pub(crate) struct Harp {
    pub(crate) net: HarpNetwork,
    pub(crate) curve: library::Curve,
    pub(crate) strings: Vec<Option<usize>>,
    pub(crate) sends: Vec<[f32; 3]>,
    pub(crate) key_of_string: Vec<u8>,
    pub(crate) has_damper: Vec<bool>,
    pub(crate) floor_held: bool,
    /// Samples left while the floor follows the sustain after it fell
    /// through the threshold, and whether it was above.
    pub(crate) floor_countdown: u32,
    pub(crate) sustain_above: bool,
    /// Samples left of a soft re-take's hold on the floor, and its length
    /// ([`RETAKE_SECONDS`] at the engine's rate).
    pub(crate) retake_left: u32,
    pub(crate) retake_length: u32,
    pub(crate) guitar: Option<Guitar>,
    /// Staged inputs (carry + current block): the three buses and one
    /// self-cancel input per string, with an activity flag.
    pub(crate) buses: [Vec<f32>; 3],
    pub(crate) keys: Vec<Vec<f32>>,
    pub(crate) active: Vec<bool>,
    pub(crate) carry: usize,
    pub(crate) out: Vec<f32>,
    pub(crate) queue: Vec<f32>,
    pub(crate) queued: usize,
    pub(crate) values: Vec<f32>,
    pub(crate) flags: Vec<bool>,
    /// The harp pedals when the diatonic driver runs (the Diatonic
    /// presets), with its scratch.
    pub(crate) diatonic: Option<HarpPedals>,
    pub(crate) diatonic_out: Vec<f32>,
    pub(crate) reverb: Option<HarpReverbStage>,
    /// The damper woosh and its staged output (carry + current block).
    pub(crate) woosh: Option<damper_woosh::DamperWoosh>,
    pub(crate) woosh_buf: Vec<f32>,
    /// The pedal thumps' share of the network output, staged alike.
    pub(crate) thump_buf: Vec<f32>,
    /// The damper lift per MIDI key, as the woosh detector reads it.
    pub(crate) woosh_lifts: Vec<f32>,
    /// The network banks' jobs, kept with their buffers between blocks.
    pub(crate) bank_jobs: Vec<Job>,
}

impl Harp {
    pub(crate) fn new(setup: HarpSetup, max_block: usize, channels: usize, sample_rate: f32) -> Result<Self, Error> {
        let ns = setup.description.string_modes.len();
        let strings = setup.strings.iter().flatten();
        if setup.strings.len() != 128
            || setup.sends.len() != 128
            || setup.has_damper.len() != 128
            || strings.clone().count() != ns
            || strings.clone().any(|&j| j >= ns)
        {
            return Err(Error::HarpKeys);
        }
        let reverb = match setup.reverb {
            None => None,
            Some(r) => {
                let mut params = r.params;
                params.channels.truncate(channels.max(1));
                let curve = |c: &(Vec<f32>, Vec<f32>)| library::Curve { knots: c.0.clone(), values: c.1.clone() };
                Some(HarpReverbStage {
                    net: effects::harp_reverb::HarpReverb::new(&params, lc::GLIDE_BLOCK as usize)?,
                    sends: r.sends,
                    harp_return: r.harp_return,
                    input_curve: curve(&r.input_curve),
                    feedback_curve: curve(&r.feedback_curve),
                    level: r.level,
                    smoother: physics::pedal_smoother::Smoother::new(r.smoother),
                    measured_keys: r.measured_keys,
                    input: vec![0.; max_block],
                    woosh: vec![0.; max_block + HARP_LATENCY + 8],
                    out: [vec![0.; max_block], vec![0.; max_block]],
                })
            }
        };
        let net = HarpNetwork::new(&setup.description).map_err(Error::HarpNetwork)?;
        let (banks, block) = (net.banks.len(), lc::GLIDE_BLOCK as usize);
        let curve = library::Curve { knots: setup.damper_curve.0.clone(), values: setup.damper_curve.1.clone() };
        let mut key_of_string = vec![0u8; ns];
        for (k, s) in setup.strings.iter().enumerate() {
            if let Some(j) = s {
                key_of_string[*j] = k as u8;
            }
        }
        let n = max_block + 4;
        let guitar = setup.guitar.map(|g| {
            let mut guitar = Guitar::new(g, &key_of_string);
            if let Some(noises) = setup.hand_noises.clone() {
                guitar.set_hand_noises(noises);
            }
            guitar
        });
        Ok(Self {
            net,
            curve,
            strings: setup.strings,
            sends: setup.sends,
            key_of_string,
            has_damper: setup.has_damper,
            floor_held: setup.floor_held,
            floor_countdown: 0,
            sustain_above: false,
            retake_left: 0,
            retake_length: (sample_rate * RETAKE_SECONDS) as u32,
            guitar,
            buses: [vec![0.; n], vec![0.; n], vec![0.; n]],
            keys: vec![vec![0.; n]; ns],
            active: vec![false; ns],
            carry: 0,
            out: vec![0.; n],
            queue: vec![0.; n + HARP_LATENCY + 4],
            queued: 0,
            values: vec![0.; ns],
            flags: vec![false; ns],
            diatonic: None,
            diatonic_out: vec![0.; ns],
            reverb,
            woosh: setup.woosh.map(|w| damper_woosh::DamperWoosh::new(w, sample_rate, max_block)),
            woosh_buf: vec![0.; n],
            thump_buf: vec![0.; n],
            woosh_lifts: vec![0.; 128],
            bank_jobs: (0..banks)
                .map(|_| {
                    Job::Bank(BankJob {
                        input: Vec::with_capacity(block),
                        output: Vec::with_capacity(block),
                        ..Default::default()
                    })
                })
                .collect(),
        })
    }

    /// Adds one voice's output (span starting at `start` in the block) at
    /// the key's sends, or at `sends` when the voice has its own; the second
    /// send grows with the voice's strike value `strike`
    /// ([`physics::resonance::second_send_strike_gain`]).
    pub(crate) fn send(&mut self, key: u8, sends: Option<[f32; 3]>, strike: f32, start: usize, out: &[f32]) {
        let Some(j) = self.strings[key as usize] else { return };
        let [a, b, c] = sends.unwrap_or(self.sends[key as usize]);
        let b = b * physics::resonance::second_send_strike_gain(strike);
        let o = self.carry + start;
        for (i, x) in out.iter().enumerate() {
            self.buses[0][o + i] += x * a;
            self.buses[1][o + i] += x * b;
            self.buses[2][o + i] += x * c;
            self.keys[j][o + i] += x * a;
        }
        if a != 0.0 {
            self.active[j] = true;
        }
        if let Some(r) = self.reverb.as_mut() {
            let d = r.sends[key as usize];
            if d != 0.0 {
                for (x, o) in out.iter().zip(&mut r.input[start..]) {
                    *o += x * d;
                }
            }
        }
    }

    /// Before a network block: the strings' dampers
    /// ([`Harp::string_dampers`]), then the network's damper update.
    pub(crate) fn load_dampers(&mut self, keys: &[KeyState]) {
        self.string_dampers(keys);
        let _ = self.net.update_dampers(&self.values, &self.flags, &self.curve);
    }

    /// Each string's damper value (its key's lift, 1 for a key without a
    /// damper, struck or not) and flag, with the guitar
    /// and diatonic drivers' overrides. The flag (the string damped by its
    /// own value alone, below the pedal floor) is clear for every string
    /// before the drivers: 0x100904138 clears it each block, and only the
    /// drivers set it.
    pub(crate) fn string_dampers(&mut self, keys: &[KeyState]) {
        for (j, v) in self.values.iter_mut().enumerate() {
            let k = self.key_of_string[j] as usize;
            *v = if self.has_damper[k] { keys[k].limits.lift } else { 1.0 };
        }
        self.flags.fill(false);
        if let Some(g) = self.guitar.as_ref() {
            g.apply(&self.strings, &mut self.values, &mut self.flags);
        }
        if let Some(p) = self.diatonic {
            diatonic_dampers(p, &self.strings, &mut self.values, &mut self.flags, &mut self.diatonic_out);
        }
    }

    /// The harp reverb over `n` samples into `reverb.out`. The pedal
    /// measure runs over the playable keys ([`HarpReverbSetup::measured_keys`]):
    /// Σ max(floor, damper value) over the keys whose string's damper flag is
    /// clear, divided by all of them, the value being the key's string's (its
    /// lift, 1 for a key without damper, as the drivers leave it; the lift
    /// itself for a key without strings, S. Erard's demo-muted ones) and
    /// `floor` the first sample of the pedal smoother's block (stepped with
    /// the network's pedal floor as its target). Every flag is cleared
    /// except the guitar driver's damped strings. The gains are the input
    /// and feedback curves there times the reverb level.
    /// While a soft re-take's hold runs the measure is at most
    /// [`RETAKE_FLOOR`].
    pub(crate) fn process_reverb(&mut self, n: usize, origin: u64, floors: &[NetworkPedals], blocks: &[Vec<KeyState>]) {
        let Some(r) = self.reverb.as_mut() else { return };
        r.out[0][..n].fill(0.);
        r.out[1][..n].fill(0.);
        let grid = GridBlocks::at(origin);
        for (j, p) in floors.iter().enumerate() {
            let target = p.floor;
            let span = grid.range(j, n);
            let (a, b) = (span.start, span.end);
            // The measure reads the strings' dampers of this block.
            if let Some(keys) = blocks.get(j) {
                self.string_dampers(keys);
            }
            let Some(r) = self.reverb.as_mut() else { return };
            let [o0, o1] = &mut r.out;
            // Once per grid block.
            if p.starts_grid {
                r.smoother.step(target);
            }
            let floor = r.smoother.value();
            let (mut sum, mut count) = (0f32, 0f32);
            let drivers = self.guitar.is_some() || self.diatonic.is_some();
            let keys = blocks.get(j).or(blocks.last());
            let has_damper = &self.has_damper;
            // A key's damper value before the drivers (as `string_dampers`).
            let own = |k: usize| if has_damper[k] { keys.map_or(0.0, |keys| keys[k].limits.lift) } else { 1.0 };
            for &k in &r.measured_keys {
                let k = k as usize;
                // A key without strings in the network keeps its record: its
                // own value, or the diatonic driver's over the records.
                let (v, flagged) = match (self.strings[k], self.diatonic) {
                    (Some(string), _) => (self.values[string], drivers && self.flags[string]),
                    (None, Some(p)) => {
                        match diatonic_value(p, k, |i| r.measured_keys.contains(&(i as u8)).then(|| own(i))) {
                            Some(v) => (v, false),
                            None => (0.0, true),
                        }
                    }
                    (None, None) => (own(k), false),
                };
                if !flagged {
                    sum += floor.max(v);
                }
                count += 1.0;
            }
            let mut x = sum / count.max(1.0);
            if p.held_after {
                x = x.min(RETAKE_FLOOR);
            }
            let gains = (
                r.input_curve.at_divided(x, library::Boundary::Clamp) * r.level,
                r.feedback_curve.at_divided(x, library::Boundary::Clamp) * r.level,
            );
            // The gains are reached at the grid block's end.
            let left = lc::GLIDE_BLOCK as usize - grid_phase(origin + a as u64) as usize;
            r.net.process(&r.input[a..b], gains, left, &mut [&mut o0[a..b], &mut o1[a..b]]);
        }
        if let Some(r) = self.reverb.as_mut() {
            r.input[..n].fill(0.);
        }
    }

    /// One block of the network into `self.out[s..e]`: every bank's
    /// response to its bus, less each key's response to its own send. With
    /// a pool the banks run on the workers while this thread does the keys.
    fn run_network(&mut self, s: usize, e: usize, pool: Option<&pool::Pool<Job>>) {
        let Some(pool) = pool.filter(|_| self.net.banks.len() > 1) else {
            self.net.process([&self.buses[0][s..e], &self.buses[1][s..e], &self.buses[2][s..e]], &mut self.out[s..e]);
            self.cancel_keys(s, e);
            return;
        };
        let mut jobs = std::mem::take(&mut self.bank_jobs);
        jobs.resize_with(self.net.banks.len(), || Job::Bank(BankJob::default()));
        for (slot, (job, bank)) in jobs.iter_mut().zip(self.net.banks.iter_mut()).enumerate() {
            let Job::Bank(job) = job else { unreachable!("only banks are kept here") };
            job.slot = slot;
            job.bank = std::mem::take(bank);
            job.input.clear();
            job.input.extend_from_slice(&self.buses[job.bank.bus][s..e]);
        }
        let started = pool.start(&mut jobs);
        self.cancel_keys(s, e);
        pool.finish(started, &mut jobs);
        let slot = |job: &Job| if let Job::Bank(b) = job { b.slot } else { usize::MAX };
        jobs.sort_unstable_by_key(slot);
        for job in &mut jobs {
            let Job::Bank(job) = job else { continue };
            for (o, v) in self.out[s..e].iter_mut().zip(&job.output) {
                *o += v;
            }
            self.net.banks[job.slot] = std::mem::take(&mut job.bank);
        }
        self.bank_jobs = jobs;
    }

    /// Subtracts each sounding key's response to its own send.
    fn cancel_keys(&mut self, s: usize, e: usize) {
        for j in 0..self.keys.len() {
            let input = if self.active[j] { Some(&self.keys[j][s..e]) } else { None };
            let _ = self.net.key_self_cancel(j, input, &mut self.out[s..e]);
        }
    }

    /// The player's stop: the floor countdown ends and the
    /// pedal smoother resets.
    pub(crate) fn stop(&mut self) {
        self.floor_countdown = 0;
        self.sustain_above = false;
        self.retake_left = 0;
        if let Some(r) = self.reverb.as_mut() {
            r.smoother.reset();
        }
    }

    /// The reverb's channels for the last block (`None` without a reverb).
    pub(crate) fn reverb_out(&self, n: usize) -> Option<(&[f32], &[f32], usize)> {
        self.reverb.as_ref().map(|r| (&r.out[0][..n], &r.out[1][..n], r.net.channels()))
    }

    /// Runs the network over the staged block of `n` new samples and adds
    /// `n` output samples (behind by at most [`HARP_LATENCY`]) into `mix`.
    /// The host block starts at absolute frame `origin`; `floors` holds per
    /// grid block ([`GridBlocks`]) max(sustain, harmonic pedal) and the
    /// network's pedal floor, `blocks` the key states.
    pub(crate) fn process(
        &mut self,
        n: usize,
        origin: u64,
        blocks: &[Vec<KeyState>],
        floors: &[NetworkPedals],
        mix: &mut [f32],
        pool: Option<&pool::Pool<Job>>,
    ) {
        let grid = GridBlocks::at(origin);
        let floor_at = |s: usize| floors.get(grid.index(s)).or(floors.last()).copied().unwrap_or_default();
        let last = grid.index(n.saturating_sub(1));
        let keys_at = |s: usize| &blocks[grid.index(s).min(last)];
        // The woosh and the pedal thumps join the first input bus before the
        // network runs; the thumps also join its output.
        if let Some(w) = self.woosh.as_mut() {
            // The detector runs at the start of every grid block of its
            // length (64 frames), seeing the dampers and pedal after the
            // block's events; the synth runs on.
            let frames = ((w.setup().block_seconds * w.rate()).round() as usize).max(1);
            let c = self.carry;
            let mut at = 0;
            while at < n {
                let phase = ((origin + at as u64) % frames as u64) as usize;
                let len = (frames - phase).min(n - at);
                if phase == 0 {
                    let keys = keys_at(at);
                    for (k, l) in self.woosh_lifts.iter_mut().enumerate() {
                        *l = match keys.get(k) {
                            Some(_) if k < self.has_damper.len() && !self.has_damper[k] => 1.0,
                            Some(s) => s.limits.lift,
                            None => 0.0,
                        };
                    }
                    let lifts = &self.woosh_lifts;
                    w.detect(floor_at(at).pedal, |k| lifts[k]);
                }
                if w.process(len, floor_at(at).celeste) {
                    for i in 0..len {
                        self.buses[0][c + at + i] += w.out[i] + w.thump_in[i];
                        self.woosh_buf[c + at + i] = w.out[i];
                        self.thump_buf[c + at + i] = w.thump_out[i];
                    }
                }
                at += len;
            }
        }
        let t = self.carry + n;
        let m = t - t % 4;
        if m != 0 {
            self.out[..m].fill(0.);
            // The network runs in pieces cut at the 64-frame grid and
            // steps the damping ramps (max_step is per update_frames) at the
            // start of each grid block. Its sample `s` is `carry` frames
            // behind the host block's, at absolute frame `first + s`.
            let first = origin - self.carry as u64;
            let mut s = 0;
            while s < m {
                let phase = grid_phase(first + s as u64) as usize;
                let e = m.min(s + lc::GLIDE_BLOCK as usize - phase);
                if phase == 0 {
                    let at = s.saturating_sub(self.carry);
                    self.load_dampers(keys_at(at));
                    self.net.set_floor(floor_at(at).network_floor, &self.curve);
                }
                self.run_network(s, e, pool);
                s = e;
            }
            let q = self.queued;
            let to_output = self.woosh.as_ref().map_or(0., |w| w.setup().to_output);
            for i in 0..m {
                self.out[i] += self.thump_buf[i];
                self.queue[q + i] = self.out[i] + self.woosh_buf[i] * to_output;
            }
            // The reverb takes the network output · its send and the woosh
            // · its own send (not the share that joined the network input).
            if let (Some(r), Some(w)) = (self.reverb.as_mut(), self.woosh.as_ref()) {
                let g = w.setup().to_reverb - to_output * r.harp_return;
                for (o, v) in r.woosh[q..q + m].iter_mut().zip(&self.woosh_buf[..m]) {
                    *o = v * g;
                }
            }
            self.queued += m;
        }
        if self.queued < n {
            // A block left samples for the next one: the harp output falls
            // behind by the shortfall from here on.
            let pad = n - self.queued;
            self.queue.copy_within(..self.queued, pad);
            self.queue[..pad].fill(0.);
            if let Some(r) = self.reverb.as_mut() {
                r.woosh.copy_within(..self.queued, pad);
                r.woosh[..pad].fill(0.);
            }
            self.queued = n;
        }
        let take = n;
        for (x, h) in mix[..take].iter_mut().zip(&self.queue[..take]) {
            *x += h;
        }
        // The reverb input += harp output · harp return, then the
        // reverb runs on it.
        if let Some(r) = self.reverb.as_mut() {
            for ((o, h), w) in r.input[..take].iter_mut().zip(&self.queue[..take]).zip(&r.woosh[..take]) {
                *o += h * r.harp_return + w;
            }
            let q = self.queued;
            r.woosh.copy_within(take..q, 0);
            r.woosh[q - take..].fill(0.);
        }
        self.process_reverb(n, origin, floors, blocks);
        self.queue.copy_within(take..self.queued, 0);
        self.queued -= take;
        // Carry the unprocessed tail and clear the staging for the next block.
        let r = t - m;
        for b in self.buses.iter_mut().chain([&mut self.woosh_buf, &mut self.thump_buf]) {
            b.copy_within(m..t, 0);
            b[r..].fill(0.);
        }
        for (j, k) in self.keys.iter_mut().enumerate() {
            k.copy_within(m..t, 0);
            k[r..].fill(0.);
            self.active[j] = r != 0 && k[..r].iter().any(|x| *x != 0.);
        }
        self.carry = r;
    }
}
