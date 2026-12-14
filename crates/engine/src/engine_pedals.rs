//! Pedals and dampers: sustain, sostenuto and super sostenuto, the harp
//! pedals and glissando, and each block's damper update.
use super::*;

/// Pitch classes of the black keys (C♯, D♯, F♯, G♯, A♯) as a bit set.
const BLACK_KEY_CLASSES: u32 = 0b101_0100_1010;

impl AudioEngine {
    /// Whether the sustain pedal holds released keys (for [`VoicePhase`]).
    pub(crate) fn sustained(&self) -> bool {
        let kind = self.bank.as_ref().map_or(physics::lifecycle::SustainKind::Continuous, |b| b.sustain_kind);
        self.pedals.damper_sustain(kind) >= 0.5
    }

    /// Records the pedals for every grid block of the host block
    /// ([`GridBlocks`]) that ends at or before `offset` and has none yet.
    pub(crate) fn mark_block_pedals(&mut self, offset: usize) {
        let blocks = GridBlocks::at(self.origin);
        while blocks.start(self.block_pedals.len() + 1) <= offset
            && self.block_pedals.len() < self.block_pedals.capacity()
        {
            self.block_pedals.push(self.pedals);
        }
    }

    /// The sostenuto pedal. Pressed past 0.5, every key whose first voice is
    /// not yet damped (damped level ≤ 0.5) latches its dampers up. Let go,
    /// each latched key drops the event's holder from its dampers; one left
    /// with no holder and already falling takes its fall speed again
    /// (forced release, release value 1), and the latch clears. The key
    /// walk skips keys 42, 44 and 46. With "sostenuto ignores sustain" a key
    /// also needs its own dampers above half lift. Another flag of the pedal
    /// object is taken as clear in [`PedalState::damper_sustain`].
    pub(crate) fn sostenuto(&mut self, value: f32) {
        self.pedals.apply(Pedal::Sostenuto, value, value);
        let Some(bank) = self.bank.as_deref() else { return };
        for key in 0..self.keys.len() {
            if matches!(key, 42 | 44 | 46) {
                continue;
            }
            let first = self.voices.iter().filter(|v| v.is_live() && v.key as usize == key).max_by_key(|v| v.order);
            let state = &mut self.keys[key];
            if !(value > 0.5) {
                if state.sostenuto {
                    let level = first.map(|v| v.strike);
                    if let Some(d) = state.damper.as_mut() {
                        lc::release(
                            &bank.key_params(key as u8).damper,
                            d,
                            1 << KEY_HOLDER,
                            1.0,
                            lc::Fall::Retime,
                            level,
                        );
                    }
                    state.sostenuto = false;
                }
            } else {
                let lift = bank.sostenuto_ignores_sustain.then_some(state.limits.lift);
                state.sostenuto = lc::sostenuto_latch(value, state.sostenuto, first.map(|v| v.damped), lift);
            }
        }
        self.release_unsustained();
    }

    /// The super sostenuto. Pressed past 0.5, every key whose lift (the
    /// larger of the network floor max(sustain, harmonic) and its dampers'
    /// largest position) is above 0.5 latches; let go, each latched key
    /// drops the event's holder from its dampers as the sostenuto does, and
    /// the latch clears. Either way every sounding voice is super-held
    /// above 0.5, else let go. The key walk skips keys 42, 44 and 46; with
    /// "sostenuto ignores sustain" the lift is the dampers' alone.
    pub(crate) fn super_sostenuto(&mut self, value: f32) {
        self.pedals.apply(Pedal::SuperSostenuto, value, value);
        let Some(bank) = self.bank.as_deref() else { return };
        let floor = if bank.sostenuto_ignores_sustain { 0.0 } else { self.pedals.resonance_sustain() };
        let hold = !(value <= 0.5);
        for key in 0..self.keys.len() {
            if matches!(key, 42 | 44 | 46) {
                continue;
            }
            if value <= 0.5 {
                if self.keys[key].super_sostenuto {
                    let level = self
                        .voices
                        .iter()
                        .filter(|v| v.is_live() && v.key as usize == key)
                        .max_by_key(|v| v.order)
                        .map(|v| v.strike);
                    let state = &mut self.keys[key];
                    if let Some(d) = state.damper.as_mut() {
                        lc::release(
                            &bank.key_params(key as u8).damper,
                            d,
                            1 << KEY_HOLDER,
                            1.0,
                            lc::Fall::Retime,
                            level,
                        );
                    }
                    state.super_sostenuto = false;
                }
            } else {
                let lift = self.keys[key].limits.lift;
                if 0.5 < if floor <= lift { lift } else { floor } {
                    self.keys[key].super_sostenuto = true;
                }
            }
            for v in self.voices.iter_mut().filter(|v| v.is_live() && v.key as usize == key) {
                v.super_hold = hold;
            }
        }
    }

    /// Whether `key` is held up by the sostenuto.
    pub(crate) fn sostenuto_holds(&self, key: u8) -> bool {
        self.keys.get(key as usize).is_some_and(|k| k.sostenuto)
    }

    /// Voices the sustain held drop their dampers once it no longer does
    /// (those of keys the sostenuto holds stay).
    pub(crate) fn release_unsustained(&mut self) {
        if !self.sustained() {
            let rate = self.config.sample_rate;
            let held: [bool; 128] = std::array::from_fn(|k| self.sostenuto_holds(k as u8));
            for v in
                self.voices.iter_mut().filter(|v| v.phase() == VoicePhase::Sustained && !held[v.key as usize & 127])
            {
                v.release_key(rate);
            }
        }
    }

    /// Hold a retired bank until the control side drains its queue. The
    /// list is preallocated; only if it is also full (the control side
    /// has ignored many swaps) is the bank dropped on this thread.
    pub(crate) fn defer_retire(&mut self, old: Arc<VoiceBank>) {
        if self.deferred.len() < self.deferred.capacity() {
            self.deferred.push(old);
        }
    }

    pub(crate) fn flush_deferred(&mut self) {
        while let Some(old) = self.deferred.pop() {
            if let Err(old) = self.retired.push(old) {
                self.deferred.push(old);
                break;
            }
        }
    }

    /// At a played note-on on a harp whose black keys are pedal
    /// switches: a black key sounds nothing; F#, G#, A# of the octave from
    /// key 30 + 12·o set pedal (D, C, B, E, F, G, A)[o] flat, natural,
    /// sharp, and a change retunes the sounding strings.
    /// Returns true when the key is a switch.
    pub(crate) fn harp_pedal(&mut self, key: u8) -> bool {
        if !self.bank.as_ref().is_some_and(|b| b.harp_pedals) {
            return false;
        }
        let pc = key % 12;
        if (1u32 << pc) & BLACK_KEY_CLASSES == 0 {
            return false;
        }
        // The octave from key 30 + 12·o switches pedal (D, C, B, E, F, G, A)[o].
        const OCTAVE_PEDAL: [usize; 8] = [1, 0, 6, 2, 3, 4, 5, 0];
        let pedal = match key.checked_sub(30) {
            Some(d) if d < 84 => OCTAVE_PEDAL[((d as u32 * 171) >> 11) as usize & 7],
            _ => return true,
        };
        let position = match pc {
            6 => PedalPosition::Flat,
            8 => PedalPosition::Natural,
            10 => PedalPosition::Sharp,
            _ => return true,
        };
        if self.harp_pedals.0[pedal] != position {
            self.harp_pedals.0[pedal] = position;
            self.retune_harp();
        }
        true
    }

    /// Every sounding voice takes its harp pedal's bend (black keys none).
    pub(crate) fn retune_harp(&mut self) {
        let pedals = self.harp_pedals;
        let on = self.bank.as_ref().is_some_and(|b| b.harp_pedals);
        for v in self.voices.iter_mut().filter(|v| v.is_live()) {
            v.bend = if on { pedals.cents(v.key) } else { 0.0 };
        }
        if let Some(h) = self.harp.as_mut() {
            h.diatonic = on.then_some(pedals);
        }
    }

    /// At a played note-on (not one the glissando plays): with
    /// the glissando pedal down on a preset whose glissando
    /// is on, and notes held, the note is taken and played as a stroke
    /// from them; unless a stroke is queued, a held note
    /// struck less than 40 ms ago leaves the note alone (a chord). Returns
    /// true when the note is taken.
    pub(crate) fn glissando_note_on(&mut self, key: u8, velocity: u8) -> bool {
        let Some(g) = self.bank.as_ref().and_then(|b| b.glissando) else { return false };
        if self.pedals.glissando == 0.0 {
            return false;
        }
        let now = self.block_time();
        // The held notes by key, twelve at most, then by time.
        let mut held = [(0u8, 0f64); GLISS_HELD];
        let mut n = 0;
        for (k, h) in self.held_at.iter().enumerate() {
            if let Some(h) = *h
                && n < GLISS_HELD
            {
                held[n] = (k as u8, h.time());
                n += 1;
            }
        }
        if n == 0 {
            return false;
        }
        for i in 1..n {
            let mut j = i;
            while j > 0 && held[j].1 < held[j - 1].1 {
                held.swap(j, j - 1);
                j -= 1;
            }
        }
        let held = &held[..n];
        let mut latest = 0.0f64;
        if self.glissando.stroke == Stroke::Idle {
            let mut chord = false;
            for &(_, t) in held {
                latest = if t <= latest { latest } else { t };
                chord |= now - t < 0.04;
            }
            if chord {
                return false;
            }
        }
        let value = velocity as f32 / 128.0;
        let rate = g.rate[0] + (g.rate[1] - g.rate[0]) * value;
        let mut gap = 1.0 / rate as f64;
        if g.fast {
            gap += 1.4_f32 as f64 * gap;
        } else if g.harp {
            gap += 0.6_f32 as f64 * gap;
        }
        let start = if latest + gap <= now { now } else { latest + gap };
        self.glissando_stroke(&g, key, value, start, rate, held);
        true
    }

    /// The stroke from the held notes to `key`: the interval
    /// from the highest held key (the lowest once a stroke ended below it),
    /// in semitones, or in keys of the start's colour when every note is
    /// white or every note black (and the setup is not chromatic); each
    /// held note runs that far, and the chord is kept.
    pub(crate) fn glissando_stroke(
        &mut self,
        g: &GlissandoSetup,
        key: u8,
        value: f32,
        start: f64,
        rate: f32,
        held: &[(u8, f64)],
    ) {
        let black = |k: u8| (1u32 << (k % 12)) & BLACK_KEY_CLASSES != 0;
        let chromatic = g.chromatic
            || !(held.iter().all(|h| !black(h.0)) && !black(key) || held.iter().all(|h| black(h.0)) && black(key));
        let hi = held.iter().map(|h| h.0).max().unwrap_or(key);
        let lo = held.iter().map(|h| h.0).min().unwrap_or(key);
        let gl = &mut self.glissando;
        if gl.side == StrokeSide::ByKey {
            gl.side = if key <= hi { StrokeSide::Lowest } else { StrokeSide::Highest };
        }
        let reference = if gl.side == StrokeSide::Lowest { lo } else { hi };
        // Keys of one colour up to `k`.
        let index = |k: u8| (0..k).filter(|&j| black(j) == black(k)).count() as i32;
        let steps = if chromatic { key as i32 - reference as i32 } else { index(key) - index(held[0].0) };
        for (i, &(from, _)) in held.iter().enumerate() {
            self.glissando_run(g, from, value, steps, start, rate, i == 0, chromatic);
        }
        let gl = &mut self.glissando;
        // A stroke that queued nothing leaves the glissando idle.
        if !gl.queue.is_empty() {
            let mut chord = [None; GLISS_HELD];
            for (c, h) in chord.iter_mut().zip(held) {
                *c = Some(h.0);
            }
            gl.stroke = Stroke::Playing { played: 0, target: key, target_value: value, chord };
        }
    }

    /// One held note's run of `steps` keys, queued from
    /// `start` plus one step; the first run of a stroke first ends a queued
    /// one (glissando release). Every note releases the one before; the last
    /// stays.
    #[expect(
        clippy::too_many_arguments,
        reason = "the routine's inputs, passed one by one as the trial's routine takes them"
    )]
    pub(crate) fn glissando_run(
        &mut self,
        g: &GlissandoSetup,
        from: u8,
        value: f32,
        steps: i32,
        start: f64,
        rate: f32,
        first: bool,
        chromatic: bool,
    ) {
        if first && self.glissando.stroke != Stroke::Idle {
            self.glissando_release();
            let gl = &mut self.glissando;
            gl.queue.clear();
            gl.stroke = Stroke::Idle;
        }
        let now = self.block_time();
        let gl = &mut self.glissando;
        let mut t = start + (1.0f32 / rate) as f64;
        if t <= now {
            t = now;
        }
        let black = |k: i32| (1u32 << (k.rem_euclid(12))) & BLACK_KEY_CLASSES != 0;
        let sign = if 0 < steps { 1 } else { -1 };
        let base = gl.queue.len();
        if steps != 0 {
            let (mut k, mut count) = (from as i32 + sign, 0);
            while (1..=127).contains(&k) && gl.queue.len() < GLISS_QUEUE - 1 {
                if chromatic || black(k) == black(from as i32) {
                    gl.queue.push(GlissEntry {
                        action: GlissAction::On { value, last: false },
                        key: k as u8,
                        time: 0.0,
                        dt: 0.0,
                    });
                    count += 1;
                }
                if steps.abs() <= count {
                    break;
                }
                k += sign;
            }
        }
        let accel = g.fast || g.harp;
        if accel
            && 1 < gl.queue.len()
            && let Some(GlissEntry { action: GlissAction::On { last, .. }, .. }) = gl.queue.last_mut()
        {
            *last = true;
        }
        let added = gl.queue.len() - base;
        if added > 0 {
            let d = 1.0 / rate as f64;
            let c = match (g.fast, 0 < steps) {
                (true, true) => 1.4_f32,
                (true, false) => 0.7_f32,
                (false, true) => 0.6_f32,
                (false, false) => 0.3_f32,
            } as f64;
            let (mut v, mut cur) = (value, t);
            for (j, e) in gl.queue[base..].iter_mut().enumerate() {
                e.time = cur;
                if let GlissAction::On { value, .. } = &mut e.action {
                    *value = v;
                }
                e.dt = if accel {
                    if 0.05 < v {
                        v *= 0.9;
                    }
                    d + (-(j as f64)).exp() * c * d
                } else {
                    d
                };
                cur += e.dt;
            }
            gl.queue.push(GlissEntry { action: GlissAction::Off, key: from, time: t, dt: 0.0 });
            for j in 0..added {
                if gl.queue.len() >= GLISS_QUEUE {
                    break;
                }
                let e = gl.queue[base + j];
                let time = e.time + e.dt + if j + 1 == added { 100000.0 } else { 0.0 };
                gl.queue.push(GlissEntry { action: GlissAction::Off, time, ..e });
            }
        }
        // Stable by time (an insertion sort).
        for i in 1..gl.queue.len() {
            let mut j = i;
            while j > 0 && gl.queue[j - 1].time > gl.queue[j].time {
                gl.queue.swap(j, j - 1);
                j -= 1;
            }
        }
    }

    /// At a played note-off: while a stroke is unplayed, the
    /// note it ends on lets go of everything (glissando release) and the
    /// queue clears (the note-off is taken); a key of the chord it left is
    /// crossed out.
    pub(crate) fn glissando_note_off(&mut self, key: u8) -> bool {
        let gl = &mut self.glissando;
        let Stroke::Playing { target, chord, .. } = &mut gl.stroke else { return false };
        if key != *target {
            for c in chord.iter_mut().filter(|c| **c == Some(key)) {
                *c = None;
            }
            return false;
        }
        gl.queue.clear();
        gl.stroke = Stroke::Idle;
        gl.side = StrokeSide::ByKey;
        self.glissando_release();
        true
    }

    /// The glissando release ("glss", holder 3): every key lets go
    /// of the glissando's holder, every voice's key-release player stops,
    /// and the notes it played are no longer held.
    pub(crate) fn glissando_release(&mut self) {
        for v in self.voices.iter_mut().filter(|v| v.is_live()) {
            v.release.stop();
        }
        for key in 0..128u8 {
            if matches!(self.held_at[key as usize], Some(Held::Glissando(_))) {
                self.held_at[key as usize] = None;
            }
            // Keys the glissando does not hold keep their dampers and
            // voices (damper release with its holder bit only).
            if self.keys[key as usize].damper.is_some_and(|d| d.held_by(GLISS_HOLDER)) {
                self.note_off(key, 1 << GLISS_HOLDER, 0);
            }
        }
    }

    /// At each 64-frame block: the queued events due before
    /// the block's start, in order (a note-on at its level; the stroke's
    /// last at the played note's while a chord key is held).
    pub(crate) fn play_glissando(&mut self) {
        let now = self.block_time();
        loop {
            let gl = &mut self.glissando;
            let Stroke::Playing { played, target_value, chord, .. } = &mut gl.stroke else { return };
            let e = gl.queue[*played];
            if !(e.time < now) {
                return;
            }
            let on = match e.action {
                GlissAction::On { value, last } => {
                    Some(if last && chord.iter().any(std::option::Option::is_some) { *target_value } else { value })
                }
                GlissAction::Off => None,
            };
            *played += 1;
            if *played == gl.queue.len() {
                gl.stroke = Stroke::PlayedOut;
            }
            match on {
                Some(value) => {
                    self.held_at[e.key as usize] = Some(Held::Glissando(now));
                    self.strike_at(e.key, value * 128.0, None, GLISS_HOLDER);
                }
                None => {
                    self.held_at[e.key as usize] = None;
                    // A queued note-off goes out twice, as the glissando's
                    // (holder 3) and then as the key's own (holder 0), so
                    // the held note a stroke leaves lets go of its key too
                    // (0x100870968; Triple Harp a la piano: a G3 struck with
                    // the pedal down damps as the stroke from it starts, not
                    // at its note-off).
                    for holder in [GLISS_HOLDER, KEY_HOLDER] {
                        if self.keys[e.key as usize].damper.is_some_and(|d| d.held_by(holder)) {
                            self.note_off(e.key, 1 << holder, 0);
                        }
                    }
                }
            }
        }
    }

    /// One 64-frame block of every key's dampers, struck or not
    /// (0x100904138): a key with no dampers yet is lifted only by the super
    /// sostenuto or an on/off sustain.
    pub(crate) fn advance_key_dampers(&mut self) {
        let Some(bank) = self.bank.as_ref() else { return };
        let sustain_kind = bank.sustain_kind;
        let pedals = DamperPedals {
            sustain: self.pedals.damper_sustain(sustain_kind),
            on_off: sustain_kind == physics::lifecycle::SustainKind::OnOff,
            buff_stop: self.pedals.buff_stop,
            mute: bank.mute,
            mute_reduction: bank.mute_reduction,
        };
        let dt = lc::GLIDE_BLOCK as f32 / self.config.sample_rate as f32;
        for (key, state) in self.keys.iter_mut().enumerate() {
            let config = bank.key_params(key as u8).damper;
            let dampers = state.damper.as_mut().map_or(&mut [][..], std::slice::from_mut);
            state.limits = lc::advance_key(&config, dampers, dt, &pedals, state.sostenuto, state.super_sostenuto);
        }
    }

    /// The key dampers for every key with a damper, then each voice takes
    /// its pending damper state and the governor rate.
    #[expect(
        clippy::absurd_extreme_comparisons,
        reason = "VOICE_LAG is 0 while voices render in step with the manager; the comparisons stay for a lag above 0"
    )]
    pub(crate) fn update_dampers(&mut self, block_start: bool) {
        let Some(bank) = self.bank.as_ref() else { return };
        let sample_rate = self.config.sample_rate;
        let sustain_kind = bank.sustain_kind;
        let sustain = self.pedals.damper_sustain(sustain_kind);
        // The key dampers advance once per 64-frame block, at its start,
        // after the block's events and before any voice renders it
        // (0x10027fad0 dispatches them, then 0x100904138): a key released
        // mid-block moves by the whole block, and a voice whose governor
        // block starts there sees a damper a re-strike lifted in it.
        let block = lc::GLIDE_BLOCK as u64;
        if block_start {
            self.advance_key_dampers();
        }
        let Some(bank) = self.bank.as_ref() else { return };
        // Each voice renders VOICE_LAG frames ahead of the
        // manager (the note-off at 0.400 s reaches the dispatcher after the
        // voice's 122nd governor block, 8 blocks past it), so a voice sees
        // the key dampers as they were VOICE_LAG frames earlier.
        let now = self.frames_done;
        let mut copy = self.damper_spare.pop().unwrap_or_default();
        copy.clear();
        copy.extend_from_slice(&self.keys);
        self.damper_history.push_back((now, sustain, copy));
        while self.damper_history.len() > 1 && self.damper_history[1].0 + VOICE_LAG <= now {
            if let Some((_, _, old)) = self.damper_history.pop_front() {
                self.damper_spare.push(old);
            }
        }
        let (stamp, sustain, keys) = match self.damper_history.front() {
            Some((t, s, k)) => (*t, *s, k),
            None => return,
        };
        let lagged = stamp + VOICE_LAG <= now;
        let now_sustain = self.pedals.damper_sustain(sustain_kind);
        for i in 0..self.voices.len() {
            let v = &self.voices[i];
            if !v.is_live() {
                continue;
            }
            let (key, order, register) = (v.key, v.order, v.register);
            // A voice younger than the lag keeps its note-on state: it
            // cannot see the key from before it existed. Nor does it before
            // its jack delay and a quarter more have passed, counted down by
            // its 64-frame blocks (0x1001de258: +0x2f94 = +0x134 + +0x134/4,
            // set at the strike, 0x10011a078): hooked on Blüthner Felt I, a
            // C2 at velocity 1 (flight 5645) reads lift 1 through its wait
            // while the key's damper climbs from 0; a bounce (no jack)
            // follows its key at once.
            let countdown = v.jack_wait as u64 + (v.jack_wait >> 2) as u64;
            let jacked = (v.process_age() / block + 1) * block >= countdown;
            let damper = if lagged && v.samples >= VOICE_LAG && jacked { keys[key as usize].damper } else { None };
            // The newer voice on the damper, as the damper's voice list held
            // it VOICE_LAG frames ago: a strike joins the list and lifts the
            // damper in one call, so a voice struck since then is not yet on
            // it.
            let newer_loudness = self
                .voices
                .iter()
                .filter(|w| w.is_live() && w.key == key && w.register == register && w.order > order)
                .filter(|w| w.process_age() >= VOICE_LAG)
                .min_by_key(|w| w.order)
                .map(|w| w.damper_loudness());
            let follows_buff = bank.buff_registers.is_on(register as usize);
            let buff_stop = self.pedals.buff_stop;
            let v = &mut self.voices[i];
            if follows_buff && damper.is_none() && lc::buffs(buff_stop, 1.0) {
                v.take_buff();
            }
            if let Some(damper) = damper {
                let inputs = VoiceDamperInputs {
                    detached: v.marks.detached,
                    left_behind: v.marks.left_behind,
                    hold: v.super_hold,
                    loudness: v.damper_loudness(),
                    newer_loudness,
                    buff_stop,
                    follows_buff,
                };
                match lc::voice_damper(&damper, &keys[key as usize].limits, sustain, &inputs) {
                    VoiceDamperUpdate::Pending(p) => {
                        if p.buffed {
                            v.take_buff();
                        }
                        if v.damper.apply(&p) {
                            // A voice the pedal holds drops when its damper
                            // comes down, which need not be the pedal's
                            // release: under a pedal that lifts the dampers
                            // only part of the way (Electra Spacy's reaches
                            // 0.82) it is the key-off, and the pedal's
                            // release then drops nothing more.
                            if v.phase() == VoicePhase::Sustained && v.damper.engaged && !v.damper.key_held {
                                v.damper_drop.fall(v.samples as f32, sample_rate as f32, v.muted);
                            }
                            // An armed string event caps the
                            // damper and engages it, at its envelope when
                            // the post reached the voice.
                            if let Some(c) = v.string_event.as_ref().and_then(|e| e.damper_cap(VOICE_LAG as u32)) {
                                v.damper.value = if v.damper.value <= c { v.damper.value } else { c };
                                v.damper.engaged = true;
                            }
                        }
                    }
                    VoiceDamperUpdate::Kill => v.start_fade(false),
                }
            }
            if v.samples > v.max_age {
                v.start_fade(false);
            }
            // The unlagged voice side for the string event and the damper
            // noise: the current key's damper (capped at the string event's
            // current envelope), and the ramp at its time.
            if (v.string_event.is_some() || v.damper_noise.is_some()) && self.frames_done.is_multiple_of(block) {
                if let Some(damper) = self.keys[key as usize].damper.filter(|_| jacked) {
                    let inputs = VoiceDamperInputs {
                        detached: v.marks.detached,
                        left_behind: v.marks.left_behind,
                        hold: v.super_hold,
                        loudness: v.damper_loudness(),
                        newer_loudness: None,
                        buff_stop: self.pedals.buff_stop,
                        follows_buff: bank.buff_registers.is_on(v.register as usize),
                    };
                    if let VoiceDamperUpdate::Pending(p) =
                        lc::voice_damper(&damper, &self.keys[key as usize].limits, now_sustain, &inputs)
                        && v.lead_damper.apply(&p)
                        && let Some(c) = v.string_event.as_ref().and_then(|e| e.damper_cap(0))
                    {
                        v.lead_damper.value = if v.lead_damper.value <= c { v.lead_damper.value } else { c };
                        v.lead_damper.engaged = true;
                    }
                }
                let time = lc::damper_rate(&v.governor, v.lead_damper.value, v.lead_damper.engaged, v.rattle_pedal)
                    .map_or(0.0, |d| d.time);
                v.lead_before = v.lead_ramp;
                if time != 0.0 {
                    let t = if time <= v.governor.base_time * 5.0 { time } else { v.governor.base_time * 5.0 };
                    v.lead_ramp = if v.lead_ramp < 1.0 {
                        ((1.0 / sample_rate as f32) * block as f32 / t + v.lead_ramp).min(1.0)
                    } else {
                        1.0
                    };
                }
            }
        }
    }
}
