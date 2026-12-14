//! The combination logic, from keys and switches to the pipes that should
//! sound (the trial's `KeyboardAction`: a `KeyState` and a `PipeMatrix`).
//!
//! * [`KeyState`] turns the keys held on each keyboard into the keys each
//!   division sounds: the couplers (each keyboard to its own division, then
//!   the preset's couplers, with transposition, a key range and a
//!   transitive flag), the mono couplers and the pedals.
//! * [`PipeMatrix`] turns the division keys into one bit per (rank, key):
//!   a rank sounds a key when its slot's stop is drawn, Tutti is on or the
//!   crescendo pedal's stage draws it.
//!
//! Every change ends in [`KeyState::recompute`] (when keys or couplers
//! moved) and [`PipeMatrix::update`]; the engine diffs the matrix against
//! the pipes sounding.

use library::preset::organ::{OrganPreset, Recall};

use super::setup::{COMPASS, KEYBOARDS, Rank, SLOTS};
use super::tremulant::TREMULANTS;

/// The crescendo pedal's stages.
pub const CRESCENDO_STAGES: usize = 24;

/// How far below (or above) the sounding note a mono coupler remembers
/// keys to fall back to, semitones.
const MONO_FALLBACK: u32 = 15;

/// The crescendo pedal's stage at `value` ∈ [0, 1]: ⌊24·value⌋, at most 23
/// (`fmul`, `fcvtms`, `csel`). `None` outside
/// [0, 1] or for a NaN, where the original takes its error path.
pub fn crescendo_stage(value: f32) -> Option<usize> {
    if !(0.0..=1.0).contains(&value) {
        return None;
    }
    let stage = (value * 24.0).floor() as i32;
    Some(stage.min(CRESCENDO_STAGES as i32 - 1) as usize)
}

/// One coupler record: keys of keyboard `from` (in its key range) also
/// sound division `to`, `transpose` semitones away.
#[derive(Debug, Clone, PartialEq)]
pub struct CouplerRecord {
    pub from: usize,
    pub to: usize,
    pub transpose: i32,
    /// Keys it reaches pass on through the couplers once more.
    pub transitive: bool,
    /// Its key range as key indices of the source keyboard, inclusive.
    pub low: i32,
    pub high: i32,
    /// On at each crescendo stage (empty for the unison records).
    pub crescendo: Vec<bool>,
}

/// A key held on a keyboard, and the latches that hold it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyInput {
    pub pressed: bool,
    pub held: bool,
    pub sostenuto: bool,
    pub sustained: bool,
}

impl KeyInput {
    fn sounding(self) -> bool {
        self.pressed || self.held || self.sostenuto || self.sustained
    }
}

/// A key a division sounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyOutput {
    pub on: bool,
    /// Reached through a transitive coupler.
    pub transitive: bool,
    /// Still to pass on through the couplers.
    pub propagate: bool,
}

/// Which note a mono coupler takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonoMode {
    Lowest,
    Highest,
}

/// The keys row `row` (a keyboard, or a division on the transitive pass)
/// sends on from key index `key`, coupler by coupler:
/// (division, key index, transitive).
fn fan_out<'a>(
    couplers: &'a [CouplerRecord],
    on: &'a [bool],
    crescendo: &'a [bool],
    row: usize,
    key: usize,
) -> impl Iterator<Item = (usize, usize, bool)> + 'a {
    couplers.iter().enumerate().filter_map(move |(i, rec)| {
        let drawn = on[i] || (i >= KEYBOARDS && crescendo[i - KEYBOARDS]);
        if !drawn || rec.from != row || !(rec.low <= key as i32 && key as i32 <= rec.high) {
            return None;
        }
        if rec.from >= KEYBOARDS || rec.to >= KEYBOARDS {
            return None;
        }
        let t = (COMPASS[rec.from].0 as i32 + key as i32) - COMPASS[rec.to].0 as i32 + rec.transpose;
        (0 <= t && t < keyboard_keys(rec.to) as i32).then_some((rec.to, t as usize, rec.transitive))
    })
}

/// The console's mono couplers (Bass I, Bass II, Récit, Positif): which
/// note each takes, the keyboard whose stops it plays, and the keyboards it
/// listens to.
pub const MONO_COUPLERS: [(MonoMode, usize, &[usize]); 4] = [
    (MonoMode::Lowest, 0, &[2]),
    (MonoMode::Lowest, 0, &[2, 3, 1]),
    (MonoMode::Highest, 3, &[2]),
    (MonoMode::Highest, 1, &[2]),
];

/// A mono coupler: the lowest (or highest) note held on its source
/// keyboards also sounds its target division.
#[derive(Debug, Clone, PartialEq)]
pub struct MonoCoupler {
    pub enabled: bool,
    pub mode: MonoMode,
    pub target: usize,
    pub sources: Vec<usize>,
    /// The highest key index it takes.
    pub max_key: u32,
    /// How long after the last note-off a fallback key still takes over,
    /// samples (200 ms).
    pub window: i32,
    /// (key index, time) sounding, and pending for the next recompute.
    pub current: Option<(u32, i32)>,
    pub pending: Option<(u32, i32)>,
    /// Keys to fall back to, sorted towards the note it prefers last.
    pub stack: Vec<(u32, i32)>,
}

impl MonoCoupler {
    fn takes(&self, source: usize, key: u32, forced: bool) -> bool {
        (forced || self.enabled) && key <= self.max_key && self.sources.contains(&source)
    }

    /// A note on a mono keyboard, from `source`, when the source takes it.
    fn note_on(&mut self, source: usize, key: u32, forced: bool, time: i32) {
        if !self.takes(source, key, forced) {
            return;
        }
        let Some((current, _)) = self.current else {
            self.pending = Some((key, time));
            return;
        };
        let (better, fallback) = match self.mode {
            MonoMode::Highest => (key > current, key < current && current - key <= MONO_FALLBACK),
            MonoMode::Lowest => (key < current, key > current && key - current <= MONO_FALLBACK),
        };
        if better {
            self.pending = Some((key, time));
            self.stack.clear();
        } else if fallback {
            if !self.stack.iter().any(|&(k, _)| k == key) {
                self.stack.push((key, time));
            }
            // The preferred fallback last: the highest for Highest, the lowest for Lowest.
            match self.mode {
                MonoMode::Highest => self.stack.sort_by_key(|&(k, _)| k),
                MonoMode::Lowest => self.stack.sort_by_key(|&(k, _)| std::cmp::Reverse(k)),
            }
        }
    }

    /// A note off on a mono keyboard, from `source`.
    fn note_off(&mut self, source: usize, key: u32, forced: bool, time: i32) {
        if !(self.enabled || forced) || (self.mode == MonoMode::Lowest && key > self.max_key) {
            return;
        }
        if !self.sources.contains(&source) {
            return;
        }
        if self.current.is_some_and(|(k, _)| k == key) {
            if let Some(&last) = self.stack.last()
                && time - last.1 < self.window
            {
                self.pending = Some(last);
            }
            self.stack.clear();
            self.current = None;
        } else {
            self.stack.retain(|&(k, _)| k != key);
        }
    }

    fn release(&mut self) {
        self.current = None;
        self.pending = None;
        self.stack.clear();
    }
}

/// The keys held and the keys each division sounds.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyState {
    /// 0–3 each keyboard to its own division, then the preset's couplers.
    pub couplers: Vec<CouplerRecord>,
    /// Per record: switched on.
    pub coupler_on: Vec<bool>,
    /// Per preset coupler: drawn by the crescendo pedal's stage.
    pub coupler_crescendo: Vec<bool>,
    pub mono: Vec<MonoCoupler>,
    pub mono_crescendo: Vec<bool>,
    /// Per keyboard, per key index.
    pub keys: Vec<Vec<KeyInput>>,
    /// Per division, per key index.
    pub sounding: Vec<Vec<KeyOutput>>,
    pub sustain: f32,
    pub sostenuto: f32,
    pub hold: bool,
    /// The sample clock at the block's start.
    pub clock: i32,
    pub last_note_on: Vec<i32>,
    one_second: i32,
}

/// The pedals' switching point.
const PEDAL_THRESHOLD: f32 = 0.5;

fn keyboard_keys(k: usize) -> usize {
    (COMPASS[k].1 - COMPASS[k].0 + 1) as usize
}

impl KeyState {
    /// From the preset's couplers and registration.
    pub fn new(preset: &OrganPreset, sample_rate: f32) -> Self {
        let max_index = |k: usize| keyboard_keys(k) as i32 - 1;
        let mut couplers: Vec<CouplerRecord> = (0..KEYBOARDS)
            .map(|k| CouplerRecord {
                from: k,
                to: k,
                transpose: 0,
                transitive: false,
                low: 0,
                high: max_index(k),
                crescendo: Vec::new(),
            })
            .collect();
        for c in &preset.couplers {
            let from = c.from as usize;
            let low_key = COMPASS.get(from).map_or(0, |r| r.0 as i32);
            couplers.push(CouplerRecord {
                from,
                to: c.to as usize,
                transpose: c.transpose,
                transitive: c.transitive,
                low: (c.low_key as i32 - low_key).max(0),
                high: (c.high_key as i32 - low_key).min(if from < KEYBOARDS { max_index(from) } else { -1 }),
                crescendo: c.crescendo_stages.clone(),
            });
        }
        let mut coupler_on = vec![true; KEYBOARDS];
        for (i, record) in couplers.iter().enumerate().skip(KEYBOARDS) {
            let valid = record.from < KEYBOARDS && record.to < KEYBOARDS;
            coupler_on.push(valid && preset.registration.couplers.get(i - KEYBOARDS).copied().unwrap_or(false));
        }
        let window = (sample_rate * 0.2) as i32;
        let mono_enabled = |i: usize| preset.registration.mono_couplers.get(i).copied().unwrap_or(false);
        let mono_max = |d: usize| max_index(d) as u32;
        let mono = MONO_COUPLERS
            .into_iter()
            .enumerate()
            .map(|(i, (mode, target, sources))| MonoCoupler {
                enabled: mono_enabled(i),
                mode,
                target,
                sources: sources.to_vec(),
                max_key: mono_max(target),
                window,
                current: None,
                pending: None,
                stack: Vec::new(),
            })
            .collect();
        let preset_couplers = couplers.len() - KEYBOARDS;
        KeyState {
            couplers,
            coupler_on,
            coupler_crescendo: vec![false; preset_couplers],
            mono,
            mono_crescendo: vec![false; MONO_COUPLERS.len()],
            keys: (0..KEYBOARDS).map(|k| vec![KeyInput::default(); keyboard_keys(k)]).collect(),
            sounding: (0..KEYBOARDS).map(|k| vec![KeyOutput::default(); keyboard_keys(k)]).collect(),
            sustain: 0.0,
            sostenuto: 0.0,
            hold: false,
            clock: 0,
            last_note_on: vec![0; KEYBOARDS],
            one_second: sample_rate as i32,
        }
    }

    /// The division keys from the keyboards.
    pub fn recompute(&mut self) {
        let Self { couplers, coupler_on, coupler_crescendo, keys, sounding, mono, mono_crescendo, .. } = self;
        let fan_out = |row: usize, key: usize| fan_out(couplers, coupler_on, coupler_crescendo, row, key);
        for division in sounding.iter_mut() {
            division.fill(KeyOutput::default());
        }
        for row in 0..KEYBOARDS {
            for key in 0..keys[row].len() {
                if !keys[row][key].sounding() {
                    continue;
                }
                for (d, t, transitive) in fan_out(row, key) {
                    let out = &mut sounding[d][t];
                    out.on = true;
                    out.transitive |= transitive;
                    out.propagate = out.transitive;
                }
            }
        }
        for i in 0..mono.len() {
            if !(mono[i].enabled || mono_crescendo[i]) {
                continue;
            }
            let mc = &mut mono[i];
            if let Some(pending) = mc.pending.take() {
                mc.current = Some(pending);
            }
            if let Some((key, _)) = mc.current {
                let out = &mut sounding[mc.target][key as usize];
                out.on = true;
                out.propagate = true;
            }
        }
        // Transitive couplers: keys marked to propagate pass on once more.
        loop {
            let mut changed = false;
            for d in 0..KEYBOARDS {
                for t in 0..sounding[d].len() {
                    if !(sounding[d][t].on && sounding[d][t].propagate) {
                        continue;
                    }
                    for (d2, t2, transitive) in fan_out(d, t) {
                        if (d2, t2) == (d, t) {
                            continue;
                        }
                        let target = &mut sounding[d2][t2];
                        target.on = true;
                        target.transitive = target.transitive || transitive;
                        sounding[d][t].propagate = false;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn key_index(keyboard: usize, key: u32) -> Option<usize> {
        let (low, high) = *COMPASS.get(keyboard)?;
        (low..=high).contains(&key).then(|| (key - low) as usize)
    }

    /// Note on. `offset` is the event's sample offset
    /// in the block.
    pub fn note_on(&mut self, keyboard: usize, key: u32, offset: i32) {
        let Some(k) = Self::key_index(keyboard, key) else { return };
        let time = self.clock + offset;
        let was = self.keys[keyboard][k].pressed;
        self.keys[keyboard][k].pressed = true;
        if self.hold {
            if time - self.last_note_on[keyboard] > self.one_second {
                for input in &mut self.keys[keyboard] {
                    input.held = false;
                }
            }
            self.keys[keyboard][k].held = true;
            self.last_note_on[keyboard] = time;
        }
        if PEDAL_THRESHOLD < self.sustain {
            self.keys[keyboard][k].sustained = true;
        }
        if !was {
            for i in 0..self.mono.len() {
                let forced = self.mono_crescendo[i];
                self.mono[i].note_on(keyboard, k as u32, forced, time);
            }
        }
        self.recompute();
    }

    /// Note off.
    pub fn note_off(&mut self, keyboard: usize, key: u32, offset: i32) {
        let Some(k) = Self::key_index(keyboard, key) else { return };
        let time = self.clock + offset;
        self.keys[keyboard][k].pressed = false;
        for i in 0..self.mono.len() {
            let forced = self.mono_crescendo[i];
            self.mono[i].note_off(keyboard, k as u32, forced, time);
        }
        // A key that was down under the sustain is latched already (at its
        // note-on, or when the pedal went down); a note-off latches nothing,
        // so one for a key that is not down starts no pipe.
        self.recompute();
    }

    /// The sustain pedal: down latches every pressed key, up
    /// clears the latches; it acts only on crossing 0.5.
    pub fn set_sustain(&mut self, value: f32) {
        let (was, now) = (PEDAL_THRESHOLD < self.sustain, PEDAL_THRESHOLD < value);
        self.sustain = value;
        if was == now {
            return;
        }
        for input in self.keys.iter_mut().flatten() {
            input.sustained = now && input.pressed;
        }
        self.recompute();
    }

    /// The sostenuto pedal.
    pub fn set_sostenuto(&mut self, value: f32) {
        let (was, now) = (PEDAL_THRESHOLD < self.sostenuto, PEDAL_THRESHOLD < value);
        self.sostenuto = value;
        if was == now {
            return;
        }
        for input in self.keys.iter_mut().flatten() {
            input.sostenuto = now && input.pressed;
        }
        self.recompute();
    }

    /// Hold.
    pub fn set_hold(&mut self, on: bool) {
        self.hold = on;
        for input in self.keys.iter_mut().flatten() {
            input.held = on && input.pressed;
        }
        self.recompute();
    }

    /// A preset coupler switched.
    pub fn set_coupler(&mut self, index: usize, on: bool) {
        let i = index + KEYBOARDS;
        let Some(rec) = self.couplers.get(i) else { return };
        if rec.from >= KEYBOARDS || rec.to >= KEYBOARDS {
            return;
        }
        self.coupler_on[i] = on;
        self.recompute();
    }

    /// A mono coupler switched.
    pub fn set_mono_coupler(&mut self, index: usize, on: bool) {
        let Some(mc) = self.mono.get_mut(index) else { return };
        mc.enabled = on;
        if !on {
            mc.release();
        }
        self.recompute();
    }

    /// Every key of one keyboard released, its latches with it; the other
    /// keyboards' keys stay as they are.
    pub fn release_keyboard(&mut self, keyboard: usize, offset: i32) {
        let time = self.clock + offset;
        for k in 0..self.keys.get(keyboard).map_or(0, Vec::len) {
            if std::mem::take(&mut self.keys[keyboard][k]).pressed {
                for i in 0..self.mono.len() {
                    let forced = self.mono_crescendo[i];
                    self.mono[i].note_off(keyboard, k as u32, forced, time);
                }
            }
        }
        self.recompute();
    }

    /// Every key released.
    pub fn release_all(&mut self) {
        for input in self.keys.iter_mut().flatten() {
            *input = KeyInput::default();
        }
        for mc in &mut self.mono {
            mc.release();
        }
        self.recompute();
    }

    /// The crescendo pedal's coupler and mono coupler stages.
    fn crescendo(&mut self, stage: usize) {
        for (i, rec) in self.couplers.iter().enumerate().skip(KEYBOARDS) {
            if rec.crescendo.iter().any(|&s| s) {
                self.coupler_crescendo[i - KEYBOARDS] = rec.crescendo.get(stage).copied().unwrap_or(false);
            }
        }
        self.recompute();
    }
}

/// A rank's compass as key indices of its division.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RankSpan {
    low: usize,
    high: usize,
}

/// One bit per (rank, key) and the switches that set them.
#[derive(Debug, Clone, PartialEq)]
pub struct PipeMatrix {
    /// Per rank, per key of its compass: should sound.
    pub bits: Vec<Vec<bool>>,
    /// Per rank: its compass as key indices of its division.
    ranks: Vec<RankSpan>,
    /// Per division, per slot: the slot's ranks, and whether it has a stop.
    slot_ranks: Vec<Vec<Vec<usize>>>,
    slot_filled: Vec<Vec<bool>>,
    /// Per division, per slot: the stop switch, the crescendo's draw, and
    /// whether the crescendo has stages for it.
    pub stop_on: Vec<Vec<bool>>,
    pub crescendo_on: Vec<Vec<bool>>,
    slot_stages: Vec<Vec<Vec<bool>>>,
    pub tutti: bool,
    /// Per tremulant: drawn by the crescendo stage, and its stages.
    pub tremulant_crescendo: Vec<bool>,
    tremulant_stages: Vec<Vec<bool>>,
}

impl PipeMatrix {
    /// Configures the pipe matrix with the registration's switches.
    pub fn new(preset: &OrganPreset, ranks: &[Rank]) -> Self {
        let mut slot_ranks: Vec<Vec<Vec<usize>>> = SLOTS.iter().map(|&n| vec![Vec::new(); n]).collect();
        for (r, rank) in ranks.iter().enumerate() {
            slot_ranks[rank.division][rank.slot].push(r);
        }
        let slot = |d: usize, s: usize| preset.keyboards.get(d).and_then(|k| k.slots.get(s));
        let per_slot = |f: &dyn Fn(usize, usize) -> bool| -> Vec<Vec<bool>> {
            SLOTS.iter().enumerate().map(|(d, &n)| (0..n).map(|s| f(d, s)).collect()).collect()
        };
        let slot_filled = per_slot(&|d, s| slot(d, s).is_some_and(|x| x.stop.is_some()));
        let stop_on = per_slot(&|d, s| slot(d, s).is_some_and(|x| x.drawn));
        let slot_stages = SLOTS
            .iter()
            .enumerate()
            .map(|(d, &n)| (0..n).map(|s| slot(d, s).map(|x| x.crescendo_stages.clone()).unwrap_or_default()).collect())
            .collect();
        let tremulant_stages =
            (0..TREMULANTS).map(|i| preset.crescendo.tremulant_stages.get(i).cloned().unwrap_or_default()).collect();
        let mut matrix = PipeMatrix {
            bits: ranks.iter().map(|r| vec![false; r.len()]).collect(),
            ranks: ranks
                .iter()
                .map(|r| {
                    let low = COMPASS[r.division].0;
                    RankSpan { low: (r.low - low) as usize, high: (r.high - low) as usize }
                })
                .collect(),
            slot_ranks,
            slot_filled,
            stop_on,
            crescendo_on: per_slot(&|_, _| false),
            slot_stages,
            tutti: preset.registration.tutti,
            tremulant_crescendo: vec![false; TREMULANTS],
            tremulant_stages,
        };
        if let Some(stage) = crescendo_stage(preset.registration.crescendo_pedal)
            && preset.registration.crescendo_pedal > 0.0
        {
            matrix.crescendo(stage);
        }
        matrix
    }

    /// The bits from the division keys.
    pub fn update(&mut self, keys: &KeyState) {
        for row in &mut self.bits {
            row.fill(false);
        }
        for (d, division) in keys.sounding.iter().enumerate() {
            for (k, out) in division.iter().enumerate() {
                if !out.on {
                    continue;
                }
                for s in 0..SLOTS[d] {
                    if !self.slot_filled[d][s] || !(self.tutti || self.stop_on[d][s] || self.crescendo_on[d][s]) {
                        continue;
                    }
                    for &r in &self.slot_ranks[d][s] {
                        let RankSpan { low, high } = self.ranks[r];
                        if low <= k && k <= high {
                            self.bits[r][k - low] = true;
                        }
                    }
                }
            }
        }
    }

    /// A stop switch: keyboard < 4,
    /// slot within its keyboard's count and not empty.
    pub fn set_stop(&mut self, keyboard: usize, slot: usize, on: bool) -> bool {
        if keyboard >= KEYBOARDS || slot >= SLOTS[keyboard] || !self.slot_filled[keyboard][slot] {
            return false;
        }
        self.stop_on[keyboard][slot] = on;
        true
    }

    /// The crescendo pedal's slot and tremulant stages.
    fn crescendo(&mut self, stage: usize) {
        for d in 0..KEYBOARDS {
            for s in 0..SLOTS[d] {
                let stages = &self.slot_stages[d][s];
                if stages.iter().any(|&x| x) {
                    self.crescendo_on[d][s] = stages.get(stage).copied().unwrap_or(false);
                }
            }
        }
        for i in 0..TREMULANTS {
            if self.tremulant_stages[i].iter().any(|&x| x) {
                self.tremulant_crescendo[i] = self.tremulant_stages[i].get(stage).copied().unwrap_or(false);
            }
        }
    }
}

/// The console: keys, couplers and the pipe matrix together.
#[derive(Debug, Clone, PartialEq)]
pub struct Console {
    pub keys: KeyState,
    pub matrix: PipeMatrix,
}

/// What a recalled combination does to the tremulants: per tremulant,
/// switch on, off, or leave.
pub type TremulantRecall = [Option<bool>; TREMULANTS];

impl Console {
    pub fn new(preset: &OrganPreset, ranks: &[Rank], sample_rate: f32) -> Self {
        let mut keys = KeyState::new(preset, sample_rate);
        if let Some(stage) = crescendo_stage(preset.registration.crescendo_pedal)
            && preset.registration.crescendo_pedal > 0.0
        {
            keys.crescendo(stage);
        }
        keys.recompute();
        let mut matrix = PipeMatrix::new(preset, ranks);
        matrix.update(&keys);
        Console { keys, matrix }
    }

    pub fn refresh(&mut self) {
        self.matrix.update(&self.keys);
    }

    /// The crescendo pedal moved. Returns the crescendo's draw of each
    /// tremulant that has stages; one without is left as it runs (a
    /// command to it, even to stay on, starts its shape over: with the
    /// pedal moved under a running tremulant the 2.1.2 trial plays on as
    /// if it had been there from the start, measured 2026-11-24 on
    /// Baroque Church - Solo).
    pub fn set_crescendo(&mut self, value: f32) -> Option<TremulantRecall> {
        let stage = crescendo_stage(value)?;
        self.keys.crescendo(stage);
        self.matrix.crescendo(stage);
        self.refresh();
        let matrix = &self.matrix;
        Some(std::array::from_fn(|i| {
            matrix.tremulant_stages[i].iter().any(|&staged| staged).then_some(matrix.tremulant_crescendo[i])
        }))
    }

    /// Recalls combination (`bank`, `combination`) of the preset
    /// (the pipe matrix, then the key state).
    pub fn recall(&mut self, preset: &OrganPreset, bank: usize, combination: usize) -> TremulantRecall {
        let mut tremulants = [None; TREMULANTS];
        let Some(items) = preset.combinations.get(bank).and_then(|b| b.combinations.get(combination)) else {
            return tremulants;
        };
        let state = |r: Recall| match r {
            Recall::On => Some(true),
            Recall::Off => Some(false),
            Recall::Leave => None,
        };
        for item in items {
            let Some(on) = state(item.state) else { continue };
            if let (Some(k), Some(s)) = (item.keyboard, item.slot) {
                self.matrix.set_stop(k as usize, s as usize, on);
            } else if let Some(t) = item.tremulant.filter(|&t| (t as usize) < TREMULANTS) {
                tremulants[t as usize] = Some(on);
            }
        }
        for item in items {
            let Some(on) = state(item.state) else { continue };
            if let Some(c) = item.coupler.filter(|&c| c < 6) {
                self.keys.set_coupler(c as usize, on);
            }
            if let Some(m) = item.mono_coupler.filter(|&m| (m as usize) < MONO_COUPLERS.len()) {
                self.keys.set_mono_coupler(m as usize, on);
            }
        }
        self.refresh();
        tremulants
    }

    /// General cancel: every stop switch, Tutti and the
    /// crescendo's draw off.
    pub fn general_cancel(&mut self) {
        for row in self.matrix.stop_on.iter_mut().chain(self.matrix.crescendo_on.iter_mut()) {
            row.fill(false);
        }
        self.matrix.tutti = false;
        self.matrix.tremulant_crescendo.fill(false);
        self.refresh();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crescendo_stages_floor_and_cap() {
        assert_eq!(crescendo_stage(0.0), Some(0));
        assert_eq!(crescendo_stage(1.0 / 24.0 - 1e-7), Some(0));
        assert_eq!(crescendo_stage(1.0 / 24.0), Some(1));
        assert_eq!(crescendo_stage(0.999), Some(23));
        assert_eq!(crescendo_stage(1.0), Some(23));
        assert_eq!(crescendo_stage(-0.01), None);
        assert_eq!(crescendo_stage(f32::NAN), None);
    }
}
