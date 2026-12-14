//! Action noises and bounces: the noise players, hammer bounces and the
//! damper woosh.
use super::*;

impl AudioEngine {
    /// Starts a noise one-shot at `scale` times its bank gain.
    pub(crate) fn start_noise(&mut self, source: NoiseSource, bus: usize, scale: f32) {
        let Some(bank) = self.bank.as_ref() else { return };
        let Some(n) = bank.noises.as_ref() else { return };
        let gain = bank.gain
            * scale
            * match source {
                NoiseSource::Percussion(_) => n.hammer_gain,
                NoiseSource::PedalDown | NoiseSource::PedalUp => 1.,
            };
        if gain == 0. || noise_samples(n, source).is_none() {
            return;
        }
        let p = NoisePlayer { source, pos: 0, gain, bus, decay: 1. };
        if self.noises.len() < NOISE_PLAYERS {
            self.noises.push(p);
        } else if let Some(old) = self.noises.iter_mut().max_by_key(|p| p.pos) {
            *old = p;
        }
    }

    /// The repeat articulation (code 1): on, the hammer bounce takes its own
    /// data ([`BounceConfig::GUITAR_REPEAT`]); off while it was on, the
    /// all-keys release event fires and the armed entries go back to the
    /// pool. A switch takes effect for
    /// the next engine call's note-ons (within its 64-frame block).
    pub(crate) fn set_repeat(&mut self, on: bool) {
        if !on && self.bounce_repeat {
            self.apply(Event::AllNotesOff);
            self.bounces.clear();
        }
        self.bounce_repeat = on;
    }

    /// For this block's key events: a note-on
    /// arms (or re-arms) the key's entry, a note-off clears its held flag
    /// (both in [`Self::update_bounces`], after their 64-frame block's
    /// step).
    pub(crate) fn track_bounces(&mut self) {
        self.bounce_releases.clear();
        self.bounce_arms.clear();
        // A bank queued in this block applies before its notes.
        let queued = self.pending.iter().rev().find_map(|e| match e {
            Event::SetBank(b) => Some(b.clone()),
            _ => None,
        });
        let bank = queued.or_else(|| self.bank.clone());
        let preset = bank.as_ref().and_then(|b| b.bounce);
        if !self.bounce_repeat && preset.is_none() {
            self.bounces.clear();
            return;
        }
        // A key the instrument has no voice for bounces nothing, and draws
        // nothing (MKII Bowed: a C1 below its range left the later notes'
        // bounce times as they are).
        let sounds = |key: u8| bank.as_ref().is_some_and(|b| b.sounds(key));
        for i in 0..self.pending.len() {
            match self.pending[i] {
                Event::NoteOn { key, velocity, offset, .. } if velocity > 0 && sounds(key) => {
                    // The entry copies the note-on's event (0x100591bd4),
                    // its velocity the event's value, velocity / 128.
                    if self.bounce_arms.len() < self.bounce_arms.capacity() {
                        self.bounce_arms.push((key, velocity as f32 / 128.0, offset));
                    }
                    self.bounce_releases.retain(|r| r.0 != key);
                }
                Event::NoteOn { key, offset, .. } | Event::NoteOff { key, offset, .. }
                    if self.bounce_releases.len() < self.bounce_releases.capacity() =>
                {
                    self.bounce_releases.push((key, offset));
                }
                _ => {}
            }
        }
    }

    /// Over a block of `n` frames: the hold update, then
    /// [`BounceEntry::step`] for each entry; a strike is an
    /// [`Event::Bounce`] at its offset, its strike point scaled as the voice
    /// takes it. The hold is the sostenuto's, not the sustain's: the trial's
    /// bounce list (0x1004e61b4, called from 0x100255960) takes the pedal
    /// state's +0xd8 > 0.5 or +0xdc > 0.5 (hooked on U4 Bowed: +0xd8 follows
    /// CC 66, the sostenuto, the sustain is +0xe0 and leaves it; +0xdc, the
    /// field beside it, taken here as the super sostenuto). When the hold
    /// lifts, each caught entry's key damper is also released; here the
    /// pedal's own release covers it.
    pub(crate) fn update_bounces(&mut self, n: usize) {
        let queued = self.pending.iter().rev().find_map(|e| match e {
            Event::SetBank(b) => Some(b.bounce),
            _ => None,
        });
        let preset = queued.unwrap_or_else(|| self.bank.as_ref().and_then(|b| b.bounce));
        let Some(c) = (if self.bounce_repeat { Some(BounceConfig::GUITAR_REPEAT) } else { preset }) else { return };
        let rate = self.config.sample_rate as f32;
        let n = n as u32;
        // The list steps once per 64-frame block, so entries due in different blocks of this call draw in time
        // order (U4 Bowed A2 E3 A3: two bounces 3 blocks apart in one of
        // our calls swapped their draws stepped per call).
        // On the absolute grid: a host block starting inside a grid block
        // first steps the rest of it.
        let block = nfx::BLOCK as u32;
        let (mut sostenuto, mut super_sostenuto) = (self.pedals.sostenuto, self.pedals.super_sostenuto);
        let mut base = 0;
        while base < n {
            let m = (block - grid_phase(self.origin + base as u64)).min(n - base);
            // The block's pedal events come before its step (U4 Bowed: the
            // sostenuto let go in the block a caught entry was due in, and
            // the trial's entry ended there; ours bounced once more).
            for e in &self.pending {
                if let Event::Pedal { input, value, .. } = *e
                    && (base..base + m).contains(&e.start(self.origin))
                {
                    match self.pedal_for(input) {
                        Some(Pedal::Sostenuto) => sostenuto = value,
                        Some(Pedal::SuperSostenuto) => super_sostenuto = value,
                        _ => {}
                    }
                }
            }
            let sustain = 0.5 < sostenuto || 0.5 < super_sostenuto;
            let pedal = match (sustain, self.bounce_sustain) {
                (true, false) => Catch::Pressed,
                (true, true) => Catch::Down,
                (false, _) => Catch::Up,
            };
            self.bounce_sustain = sustain;
            let mut i = 0;
            while i < self.bounces.len() {
                let mut e = self.bounces[i];
                e.sustain(pedal);
                let stop = match e.step(&c, &mut self.bounce_rng, m, rate) {
                    BounceStep::Wait => false,
                    BounceStep::Stop => true,
                    BounceStep::Strike { value, at, point } => {
                        // The strike's value is the note-on event's value
                        // as it is (0x1004e61b4 posts it to 0x10000774c at
                        // +0x10), in MIDI's units 128 times it, with no
                        // floor at velocity 1: a C2 at velocity 2 on the
                        // Ruckers L8' Bowed bounces at 0.4. Concert Harp
                        // Bowed's first bounce, hooked: 0.659378 where the
                        // value taken as 127ths gave 0.659741.
                        let velocity = value * 128.0;
                        voice_trace::bounce(e.key, value, velocity);
                        // A bounce strikes at the start of the 64-frame
                        // block the countdown runs out in (Xylophone Bowed:
                        // every strike on the block grid, each our exact time
                        // floored) and starts the voice's generator the
                        // remainder later (57, 22, 29, … samples).
                        if self.pending.len() < self.pending.capacity() {
                            self.pending.push(Event::Bounce { key: e.key, velocity, offset: base, point, delay: at });
                        }
                        false
                    }
                };
                if stop {
                    self.bounces.remove(i);
                } else {
                    self.bounces[i] = e;
                    i += 1;
                }
            }
            // The block's key events come after its step (U4 Bowed's
            // five-note chord: key 45 bounces once more in the block its
            // note-off falls in). A note-on arms its entry there too, the
            // first bounce counted from the block's end (U4 Bowed C5:
            // every bounce 64 frames later), so an entry due in the block
            // its key is struck again in still bounces before it is
            // re-armed (hooked on Concert Harp Bowed, 0x1004e61b4 then
            // 0x100591bd4: key 36 due at frame 34, struck at frame 22, drew
            // its three values and took the new countdown, 22 + 2880).
            for &(key, value, at) in &self.bounce_arms {
                if (base..base + m).contains(&at) {
                    arm_bounce(&mut self.bounces, &c, key, value, at + block - (base + m), rate);
                }
            }
            for &(key, at) in &self.bounce_releases {
                if (base..base + m).contains(&at)
                    && let Some(b) = self.bounces.iter_mut().find(|b| b.key == key)
                {
                    b.held = false;
                }
            }
            base += m;
        }
    }

    /// The harp stage's two pedal wooshes, per 64-frame block: the press
    /// direction follows the
    /// sustain pedal, the release direction one minus it. A woosh started
    /// here sounds from the start of this block (Hand Pan, release 128
    /// samples into a 256-frame call: 135 samples after it, ).
    pub(crate) fn update_woosh(&mut self, pedal: f32, frames: usize) {
        let Some(c) = self.bank.as_ref().and_then(|b| b.noises.as_ref()).and_then(|n| n.woosh) else { return };
        let sample_rate = self.config.sample_rate as f32;
        for (d, source) in [NoiseSource::PedalDown, NoiseSource::PedalUp].into_iter().enumerate() {
            let p = if d == 0 { pedal } else { 1. - pedal };
            if let Some(g) = self.woosh[d].advance(&c, c.gain[d], p, self.pedals.celeste, frames as u32, sample_rate) {
                self.start_noise(source, SOURCES - 1, g);
            }
            // The sample's decay: 1, or 90 dB over the release time once the
            // input is back under 5/127.
            let decay = if p < WOOSH_START { woosh_decay(sample_rate, c.release_time) } else { 1. };
            for v in self.noises.iter_mut().filter(|v| v.source == source) {
                v.decay = decay;
            }
        }
    }

    /// Adds the playing noise samples to their buses (or the mono mix).
    pub(crate) fn render_noises(&mut self, start: usize, end: usize) {
        let Some(n) = self.bank.as_ref().and_then(|b| b.noises.clone()) else {
            self.noises.clear();
            return;
        };
        let mut delays = self.output.as_mut().and_then(|o| o.delays.as_mut());
        let (mix, pedal_mix, mut pedal_channels) = (&mut self.mix, &mut self.pedal_mix, self.pedal_channels);
        // A player is kept while it has samples left.
        self.noises.retain_mut(|p| {
            let Some(xs) = noise_samples(&n, p.source) else { return false };
            let len = xs.first().map_or(0, Vec::len);
            let take = len.saturating_sub(p.pos).min(end - start);
            let pedal = matches!(p.source, NoiseSource::PedalDown | NoiseSource::PedalUp);
            if pedal {
                pedal_channels = xs.len().clamp(1, PEDAL_CHANNELS);
            }
            let gain0 = p.gain;
            // A two-channel pedal sample fades a step every two frames: the
            // trial's player (0x100415f80), stereo into stereo, gives frames
            // 4i…4i+3 the gains g·s^2i·(1, s, 1, s) (U4 Small: its release
            // fade falls 45 dB/s where the factor gives 97).
            let paired = pedal && xs.len() == 2;
            for (ch, x) in xs.iter().enumerate().take(if pedal { PEDAL_CHANNELS } else { 1 }) {
                let src = &x[p.pos..p.pos + take];
                let dst = match (delays.as_mut(), pedal) {
                    (_, true) => &mut pedal_mix[ch][start..start + take],
                    (Some(d), false) if p.bus < SOURCES - 1 => &mut d.bus(p.bus, 0)[start..start + take],
                    _ => &mut mix[start..start + take],
                };
                // Every channel replays the same gain ramp.
                let mut g = gain0;
                if p.decay == 1. {
                    for (o, v) in dst.iter_mut().zip(src) {
                        *o += v * g;
                    }
                } else if paired {
                    for (k, (o, v)) in dst.iter_mut().zip(src).enumerate() {
                        let lane = if k % 2 == 1 { g * p.decay } else { g };
                        *o += v * lane;
                        if k % 4 == 3 {
                            g *= p.decay * p.decay;
                        }
                    }
                } else {
                    for (o, v) in dst.iter_mut().zip(src) {
                        *o += v * g;
                        g *= p.decay;
                    }
                }
                p.gain = g;
            }
            p.pos += take;
            p.pos < len
        });
        self.pedal_channels = pedal_channels;
    }
}
