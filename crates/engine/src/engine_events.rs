//! Applying events: notes, strikes, mono and register handling.
use super::*;

impl AudioEngine {
    pub(crate) fn apply(&mut self, event: Event) {
        // Every event keeps the engine awake for a while from its 64-frame
        // block ([`awake_frames`]).
        let at = self.origin + event.start(self.origin) as u64;
        let block = lc::GLIDE_BLOCK as u64;
        self.awake_until = at - at % block + awake_frames(self.config.sample_rate);
        match event {
            Event::NoteOn { key, velocity, channel, .. } => {
                self.key_channel[key as usize & 127] = channel & 15;
                self.dispatch_note_on(key, velocity);
            }
            Event::NoteOff { key, velocity, .. } => self.dispatch_note_off(key, velocity),
            Event::Pedal { input, value, .. } => self.pedal_input(input, value),
            Event::PitchBend { channel, value, .. } => {
                let channel = channel & 15;
                self.pitch_bend.values[channel as usize] = value;
                let (cents, sample_rate) = (self.pitch_bend.cents(channel), self.config.sample_rate);
                for v in self.voices.iter_mut().filter(|v| v.is_live() && v.channel == channel) {
                    v.set_wheel(cents, sample_rate);
                }
            }
            Event::Stop => self.stop_playback(),
            Event::AllNotesOff => self.all_notes_off(),
            Event::SetBank(bank) => self.install_bank(bank),
            Event::MasterGain(g) => self.master_gain = g,
            Event::Register { register, offset } => {
                if self.register_toggle_count < REGISTER_TOGGLES {
                    self.register_toggles[self.register_toggle_count] =
                        (self.frames_done + offset as u64 + REGISTER_SWITCH_LATENCY, register);
                    self.register_toggle_count += 1;
                }
            }
            Event::Bounce { key, velocity, point, delay, .. } => {
                // A bounce strikes its held key anew for the glissando's
                // chord rule: the trial's bounce is a note-on of its own
                // (0x1004e61b4 posts it to 0x10000774c), so a note played
                // within 40 ms of a held note's last bounce is left alone
                // (Concert Harp Bowed under the glissando: the trial strikes
                // the played keys, no stroke between them).
                let now = self.block_time();
                if let Some(Held::Key(at)) = self.held_at[key as usize & 127].as_mut() {
                    *at = now;
                }
                self.strike_at(key, velocity, Some((point, delay)), KEY_HOLDER);
            }
            Event::Wake { .. } => {}
        }
    }

    /// A note-on on its way to a strike: the guitar's key switches, the harp
    /// pedals, the soft damping and the glissando may take it first.
    fn dispatch_note_on(&mut self, key: u8, velocity: u8) {
        let time = self.block_time();
        let switch =
            self.harp.as_mut().and_then(|h| h.guitar.as_mut()).map(|g| g.key_switch(key, velocity > 0, velocity, time));
        match switch {
            Some(KeySwitch::Pedal(pedal, value)) => {
                self.pedals.apply(pedal, value, value);
            }
            Some(KeySwitch::Release) => self.all_notes_off(),
            Some(KeySwitch::Repeat(on)) => self.set_repeat(on),
            _ => {}
        }
        let taken = matches!(
            switch,
            Some(KeySwitch::Swallow | KeySwitch::Pedal(..) | KeySwitch::Release | KeySwitch::Repeat(_))
        ) || (velocity > 0
            && (self.harp_pedal(key) || self.damps_softly(key, velocity) || self.glissando_note_on(key, velocity)));
        if taken {
            // The dispatcher draws the velocity dither before anything takes
            // the note, for keys the model has a record for (Gentle's 88
            // records: key 24 draws; the plain guitar's 45: keys 24 and 95 do
            // not).
            if let Some(b) = self.bank.as_ref().filter(|b| b.strike.0[key as usize & 127].is_some()) {
                self.strike_rng.note_on_value(velocity as f32, b.velocity_dither);
            }
            return;
        }
        if velocity > 0 {
            self.held_at[key as usize & 127] = Some(Held::Key(self.block_time()));
        }
        if velocity > 0 && self.bank.as_ref().is_some_and(|b| b.mono.is_some()) {
            self.mono_note_on(key, velocity);
        }
        self.note_on(key, velocity);
    }

    /// A note-off on its way to the key's dampers: the guitar's key switches
    /// and the glissando may take it first.
    fn dispatch_note_off(&mut self, key: u8, velocity: u8) {
        let time = self.block_time();
        if let Some(g) = self.harp.as_mut().and_then(|h| h.guitar.as_mut()) {
            match g.key_switch(key, false, 0, time) {
                KeySwitch::Play => {}
                KeySwitch::Swallow => return,
                KeySwitch::Pedal(pedal, value) => {
                    self.pedals.apply(pedal, value, value);
                    return;
                }
                KeySwitch::Release => {
                    self.all_notes_off();
                    return;
                }
                KeySwitch::Repeat(on) => {
                    self.set_repeat(on);
                    return;
                }
            }
        }
        if self.glissando_note_off(key) {
            return;
        }
        self.held_at[key as usize & 127] = None;
        if self.bank.as_ref().is_some_and(|b| b.mono.is_some()) {
            self.mono_note_off(key);
        }
        self.note_off(key, 1 << KEY_HOLDER, velocity);
    }

    /// The player stops: the sustain returns to its resting response (0 on
    /// the pianos and harps hooked), the other pedals to 0, the harp's pedals
    /// to natural (voices retuned). The sostenuto and the super sostenuto
    /// go up as pedals do, so no key stays latched on a pedal at rest. Not
    /// ported: the pedal object's own reset and a countdown.
    fn stop_playback(&mut self) {
        if !self.harp_pedals.all_natural() {
            self.harp_pedals = HarpPedals::default();
            self.retune_harp();
        }
        self.sostenuto(0.0);
        self.super_sostenuto(0.0);
        let table = self.bank.as_ref().map_or(&SUSTAIN_RESPONSE, |b| &b.sustain_response);
        let rest = lc::response(table, 0.0, ResponseKind::Sustain);
        self.pedals = PedalState { sustain: rest, sustain_previous: rest, ..PedalState::default() };
        self.release_unsustained();
        if let Some(h) = self.harp.as_mut() {
            h.stop();
        }
    }

    /// Every key's damper falls and every voice's key-release player stops;
    /// none starts. No note stays held for the glissando.
    fn all_notes_off(&mut self) {
        self.held_at = [None; 128];
        for v in self.voices.iter_mut().filter(|v| v.is_live()) {
            v.release.stop();
        }
        for key in 0..128u8 {
            self.note_off(key, !0, 0);
        }
        // The voices the sustain held are released without their damper
        // drop.
        for v in &mut self.voices {
            v.release_undropped();
        }
    }

    /// A new bank takes over.
    fn install_bank(&mut self, bank: Arc<VoiceBank>) {
        // The reset re-seeds the strike generator.
        self.strike_rng = StrikeRng::seeded(bank.rng_seed_offset);
        self.registers_on = bank.registers_on;
        self.harp_pedals = HarpPedals::default();
        self.register_toggle_count = 0;
        // The sustain the dampers see is the response of the raw
        // pedal value: with Reversed Sustain (glockenspiel, marimba,
        // xylophone) a released pedal maps to 1, so the bars ring
        // until the pedal is pressed.
        let raw = self.pedals.sustain_raw;
        let mapped = lc::response(&bank.sustain_response, raw, ResponseKind::Sustain);
        self.pedals.apply(Pedal::Sustain, raw, mapped);
        // The wooshes start at rest at what they will read (see
        // `update_woosh`'s input).
        let rest = mapped.max(self.pedals.harmonic);
        self.woosh = [WooshState::at_rest(rest), WooshState::at_rest(1. - rest)];
        // Retire the old bank to the control side; if its queue is
        // full the Arc is kept rather than freed here.
        if let Some(old) = self.bank.replace(bank)
            && let Err(old) = self.retired.push(old)
        {
            self.defer_retire(old);
        }
        // The network's diatonic driver follows the new bank.
        self.retune_harp();
    }

    /// The pedal a preset (or, without a bank, a piano) assigns to `input`.
    pub(crate) fn pedal_for(&self, input: PedalInput) -> Option<Pedal> {
        self.bank.as_ref().map_or(DEFAULT_PEDAL_EVENTS, |b| b.pedal_events)[input as usize]
    }

    /// The pedal `input` moved to `value`: it plays what the preset
    /// assigned to it.
    pub(crate) fn pedal_input(&mut self, input: PedalInput, value: f32) {
        let Some(pedal) = self.pedal_for(input) else { return };
        match pedal {
            Pedal::Sustain => {
                // The pedal's knock at the end of its travel plays with the
                // synthesised woosh. The dispatcher (0x10000774c) hands the
                // travel the event's own time; the thump player
                // (0x1000f4600) starts it with the event's 64-frame block,
                // not with our host block (K2 Basic, a re-press 0.15 s
                // after a pedal-up: ours played 192 samples early).
                let frame = self.origin + self.event_offset as u64;
                let time = frame as f64 / self.config.sample_rate as f64;
                let delay = (self.event_offset as usize).saturating_sub(grid_phase(frame) as usize);
                if let Some(t) = self.pedal_travel.move_to(time, value)
                    && let Some(w) = self.harp.as_mut().and_then(|h| h.woosh.as_mut())
                {
                    w.thump(t.press, t.level, delay);
                }
                let table = self.bank.as_ref().map_or(&SUSTAIN_RESPONSE, |b| &b.sustain_response);
                let mapped = lc::response(table, value, ResponseKind::Sustain);
                self.pedals.apply(Pedal::Sustain, value, mapped);
                self.release_unsustained();
            }
            Pedal::Sostenuto => self.sostenuto(value),
            Pedal::SuperSostenuto => self.super_sostenuto(value),
            // The glissando is a switch, down from controller value 64
            // (hooked: the trial's dispatcher 0x10000774c receives 0 for 63
            // and 1 for 64 on the Triple Harp, while its pinch harmonic and
            // buff stop take the continuous values).
            Pedal::Glissando => {
                let on = if value >= 0.5 { 1.0 } else { 0.0 };
                self.pedals.apply(Pedal::Glissando, on, on);
            }
            pedal => self.pedals.apply(pedal, value, value),
        }
    }

    /// Monophonic note-on: the note joins the held list
    /// (dropping the oldest when full) and every other key lets go.
    pub(crate) fn mono_note_on(&mut self, key: u8, velocity: u8) {
        self.transition = self.mono_held.last().and_then(|&(prev, _)| self.mono_transition(prev, key));
        if self.mono_held.len() == MONO_HELD {
            self.mono_held.remove(0);
        }
        self.mono_held.push((key, velocity));
        self.mono_release_others(key);
    }

    /// Monophonic note-off: the note leaves the held list; if
    /// it was the newest of several, every key but the previous one lets
    /// go and the previous note is struck again (the "monosyn" note-on,
    /// at its own velocity).
    pub(crate) fn mono_note_off(&mut self, key: u8) {
        let Some(i) = self.mono_held.iter().position(|(k, _)| *k == key) else { return };
        let top = self.mono_held.len() - 1;
        if i == 0 || i != top {
            self.mono_held.remove(i);
            return;
        }
        self.mono_held.pop();
        let (prev, velocity) = self.mono_held[self.mono_held.len() - 1];
        self.transition = self.mono_transition(key, prev);
        self.mono_release_others(prev);
        self.strike(prev, velocity, None);
    }

    /// Legato from note `from` to note `to`: the attack (0.1 s) and,
    /// with the portamento on, the offset (record pitch of
    /// `from` − that of `to`)·100 plus the pitch sum of `from`'s newest
    /// voice (cents), its time and Constant Rate. None off monophonic mode.
    pub(crate) fn mono_transition(&self, from: u8, to: u8) -> Option<Transition> {
        let bank = self.bank.as_ref()?;
        let mono = bank.mono?;
        let mut t = Transition { attack: if mono.legato { 0.1 } else { 0.0 }, ..Transition::default() };
        if 0.005 < mono.portamento {
            let sum = self
                .voices
                .iter()
                .filter(|v| v.key == from && v.is_live())
                .max_by_key(|v| v.order)
                .map_or(0.0, |v| v.pitch_target);
            t.cents = (bank.key_params(from).pitch - bank.key_params(to).pitch) * 100.0 + sum;
            t.time = mono.portamento;
            t.constant = mono.constant_rate;
        }
        Some(t)
    }

    /// Every key but `keep`: its dampers drop all holders and fall (when
    /// any is not falling yet), and its voices are released from the
    /// sustain pedal.
    pub(crate) fn mono_release_others(&mut self, keep: u8) {
        let Some(bank) = self.bank.as_deref() else { return };
        let rate = self.config.sample_rate;
        for k in 0..self.keys.len().min(128) {
            if k == keep as usize {
                continue;
            }
            let newest = self
                .voices
                .iter()
                .filter(|v| v.key as usize == k && v.is_live())
                .max_by_key(|v| v.order)
                .map(|v| v.strike);
            if let Some(d) = self.keys[k].damper.as_mut()
                && d.lifting()
            {
                lc::release(&bank.key_params(k as u8).damper, d, 0xff, 0., lc::Fall::Start, newest);
            }
            for v in self.voices.iter_mut().filter(|v| v.key as usize == k && v.is_live()) {
                v.marks.detached = true;
                v.release_key(rate);
            }
        }
    }

    /// The Damper Velocity Threshold: a played note softer than the
    /// preset's threshold, with the sustain pedal fully down (exactly 1)
    /// while the key's newest voice is still ringing (damped below 0.4),
    /// damps the key instead of striking it. The key's voices leave the
    /// pedal, its damper is let go by every holder at the fastest release,
    /// and the string network's floor is held at most at
    /// [`RETAKE_FLOOR`] for [`RETAKE_SECONDS`]. Returns whether the note
    /// was taken this way. The engine's own re-strikes (bounces) never
    /// come here.
    pub(crate) fn damps_softly(&mut self, key: u8, velocity: u8) -> bool {
        let Some(bank) = self.bank.as_deref() else { return false };
        if bank.damper_velocity_threshold.is_none_or(|t| !(velocity as f32 / 128.0 < t)) {
            return false;
        }
        let newest = self.voices.iter().filter(|v| v.key == key && v.is_live()).max_by_key(|v| v.order);
        let Some(level) = newest.filter(|v| v.damped < 0.4 && self.pedals.sustain == 1.0).map(|v| v.strike) else {
            return false;
        };
        let rate = self.config.sample_rate;
        for v in self.voices.iter_mut().filter(|v| v.key == key && v.is_live()) {
            v.marks.detached = true;
            v.marks.retaken = true;
            v.release_key(rate);
        }
        if let Some(d) = self.keys[key as usize].damper.as_mut() {
            lc::release(&bank.key_params(key).damper, d, 0xff, 1.0, lc::Fall::Start, Some(level));
        }
        if let Some(h) = self.harp.as_mut() {
            h.retake_left = h.retake_length;
        }
        true
    }

    /// The key's damper starts falling once its last holder
    /// lets go. `velocity` is the release velocity; 0 (none given, or a
    /// note-on of velocity 0) releases as 64 does. The release value is the
    /// preset's Note-Off Velocity curve at it (Electra Spacy's gives 0.62
    /// for 64, a slower fall than the flat curve's 127/128).
    pub(crate) fn note_off(&mut self, key: u8, mask: u32, velocity: u8) {
        let velocity = if velocity == 0 { DEFAULT_RELEASE_VELOCITY } else { velocity.min(127) };
        let table = self.bank.as_ref().map_or(&NOTE_OFF_RESPONSE, |b| &b.note_off_response);
        let release_value = lc::response(table, velocity as f32 / 127.0, ResponseKind::NoteOff);
        // The note-off walks the key's voices from the newest: the first
        // whose age has reached its register's jack delay starts its
        // key-release player (at the release value, without random
        // variation, the offset the voice's arming drew); every other
        // voice's player stops. Of three 50 ms re-strikes only the last
        // one's release sounds (G. Giusti, registers off). The jack's delay
        // alone (0x10000774c reads voice +0x134, the strike's jack delay,
        // its register's jack plus the hammer's flight; a bounce's
        // remainder goes to the generator's +0x30ac): a bounce struck in
        // the note-off's block starts the release (W2 Bowed, hooked: 0 on
        // every bounce, 135 on the Ruckers' U8').
        let rate = self.config.sample_rate as f32;
        let newest = self
            .voices
            .iter()
            .enumerate()
            .filter(|(_, v)| v.key == key && v.phase() == VoicePhase::Sounding)
            .max_by_key(|(_, v)| v.order)
            .map(|(i, _)| i);
        let starter = self
            .voices
            .iter()
            .enumerate()
            .filter(|(_, v)| v.key == key && v.is_live() && v.process_age() >= v.jack_wait as u64)
            .max_by_key(|(_, v)| v.order)
            .map(|(i, _)| i);
        for (i, v) in self.voices.iter_mut().enumerate() {
            if v.key == key && v.is_live() && Some(i) != starter {
                v.release.stop();
            }
        }
        let release = starter.and_then(|i| self.bank.as_ref()?.key_release(self.voices[i].register));
        if let (Some(i), Some(k)) = (starter, release) {
            let v = &mut self.voices[i];
            if v.release.gains[0] > 0.0 && v.release.can_start() {
                // The time since the strike is the voice process's age, from
                // the block the note-on started in to the note-off's block
                // (J. Salodiensis Virginal: 5760 and 5696 samples for 0.12 s
                // notes struck 32 and 0 samples into their blocks).
                let age = v.process_age();
                let x = kr::blend_position(release_value, v.release_sensitivity, age as f32 / rate, v.release_offset);
                kr::build(&k.slices, x, rate, k.samples.len(), &mut v.release.slices);
                v.release.start();
            }
        }
        if let Some(h) = self.harp.as_mut() {
            let on_string = h.strings.get(key as usize).is_some_and(std::option::Option::is_some);
            if let Some(g) = h.guitar.as_mut() {
                for f in g.fretted.iter_mut().filter(|f| **f == Some(key)) {
                    *f = None;
                }
                if on_string {
                    g.lift();
                }
            }
        }
        // A re-taken voice's note-off ends the floor's hold once more than
        // [`RETAKE_CLEAR_SECONDS`] of it has run. The hold lasts only
        // [`RETAKE_SECONDS`], less than that, so this never ends it.
        if let Some(h) = self.harp.as_mut() {
            let elapsed = h.retake_length.saturating_sub(h.retake_left) as f32 / rate;
            if h.retake_left != 0
                && RETAKE_CLEAR_SECONDS < elapsed
                && self.voices.iter().any(|v| v.key == key && v.marks.retaken && v.is_live())
            {
                h.retake_left = 0;
            }
        }
        let Some(bank) = self.bank.as_ref() else { return };
        let config = bank.key_params(key).damper;
        // The fall time's level term reads the newest voice's strike value,
        // its velocity term the release value.
        let level = newest.map(|i| self.voices[i].strike);
        if let Some(d) = self.keys[key as usize].damper.as_mut() {
            lc::release(&config, d, mask, release_value, lc::Fall::Start, level);
        }
        let pedal_holds = self.sustained() || self.sostenuto_holds(key);
        let rate = self.config.sample_rate;
        for v in self.voices.iter_mut().filter(|v| v.key == key && v.phase() == VoicePhase::Sounding) {
            if pedal_holds {
                v.hold_on_pedal();
            } else {
                v.release_key(rate);
            }
        }
    }

    /// Every strike starts a new voice; older voices on the
    /// key are released (the sustain pedal keeps holding them). The hammer
    /// damping of a quieter old voice and the per-string cap are not
    /// recovered and not applied.
    pub(crate) fn note_on(&mut self, key: u8, velocity: u8) {
        self.strike(key, velocity, None);
    }

    /// A strike; `bounce` for a hammer-bounce re-strike, whose attack
    /// envelope is the Bounce Envelope.
    pub(crate) fn strike(&mut self, key: u8, velocity: u8, bounce: Option<(f32, u32)>) {
        self.strike_at(key, velocity as f32, bounce, KEY_HOLDER);
    }

    /// The event being applied: where it lies in its 64-frame grid block,
    /// and how much of that block came before this host block (when the
    /// host block starts inside it, the event applies at the host block's
    /// start, that much late).
    fn event_phase(&self) -> (u32, u32) {
        let phase = grid_phase(self.origin + self.event_offset as u64);
        (phase, phase.saturating_sub(self.event_offset))
    }

    /// [`strike`](Self::strike) with a fractional velocity (a bounce's).
    /// `bounce`: a hammer bounce's strike-point factor and generator delay.
    /// `holder`: the damper holder the strike presses the key for (the
    /// key's, or the glissando's for its notes).
    pub(crate) fn strike_at(&mut self, key: u8, velocity_value: f32, bounce: Option<(f32, u32)>, holder: u32) {
        if velocity_value <= 0.0 {
            return self.note_off(key, 1 << KEY_HOLDER, 0);
        }
        // A bounce below velocity 1 still strikes (the velocity layer is
        // then the lowest one's).
        let velocity = velocity_value.round().clamp(1.0, 127.0) as u8;
        let (bounce_point, delay) = (bounce.map(|b| b.0), bounce.map_or(0, |b| b.1));
        let bounce = bounce.is_some();
        let Some(bank) = self.bank.clone() else { return };
        let rate = self.config.sample_rate as f32;
        // The guitar driver places the note before the voice is set up.
        let time = self.block_time();
        let placed = match self.harp.as_mut().and_then(|h| {
            h.guitar.as_mut().map(|g| (g, h.strings.get(key as usize).is_some_and(std::option::Option::is_some)))
        }) {
            Some((g, true)) => {
                let keys = &self.keys;
                let (s, d) = g.choose(key, &self.voices, rate, |k| {
                    keys[k as usize].damper.is_some_and(|d| d.held_by(KEY_HOLDER))
                });
                let (legato, point) = g.legato(key, s, d);
                // The string equalizer amount, from the default string (the open
                // strings without the capo) and the chosen one.
                let eq = g.setup.string_table[g.string_in(g.setup.open, key, 0) + 6 * s];
                let detune = g.pluck(key, s, d, time, velocity_value / 128.0);
                let open = key == g.setup.open[s];
                Some((GuitarNote { string: s as u8, legato, eq, detune, open }, point, d != 0.0))
            }
            _ => None,
        };
        // The velocity dither is drawn once per note-on; the strike routine
        // then runs for each active register in order, each taking its own
        // strike-point and seed draws.
        let input = bank.strike.0[key as usize & 127]
            .as_ref()
            .map(|_| self.strike_rng.note_on_value(velocity_value, bank.velocity_dither));
        let point = match placed.map(|p| p.1) {
            Some(PointInput::Scaled(f)) => PointInput::Scaled(bounce_point.unwrap_or(1.0) * f),
            Some(fixed) => fixed,
            None => PointInput::Scaled(bounce_point.unwrap_or(1.0)),
        };
        let note = placed.map(|p| (p.0, p.2));
        // Register switches due by this note-on take effect first.
        let now = self.frames_done + self.event_offset as u64;
        let mut j = 0;
        while j < self.register_toggle_count {
            let (at, r) = self.register_toggles[j];
            if at <= now {
                self.registers_on.toggle(r.into());
                self.register_toggle_count -= 1;
                self.register_toggles.copy_within(j + 1..=self.register_toggle_count, j);
            } else {
                j += 1;
            }
        }
        let on = self.registers_on;
        let banks = || std::iter::once(&bank).chain(bank.registers.iter());
        let min = banks()
            .filter_map(|b| b.register.filter(|r| on.is_on(r.index)))
            .map(|r| r.offset)
            .fold(f32::INFINITY, f32::min);
        // With every register off the table still holds model 0:
        // register 0 strikes, muted ([`Voice::muted`]).
        let none = bank.register_switches > 0 && on.none_on(bank.register_switches);
        for (r, b) in banks().enumerate() {
            let off = b.register.is_some_and(|g| !on.is_on(g.index));
            if off && !(none && r == 0) {
                continue;
            }
            let jack = b.register.map(|g| g.delay(if none { g.offset } else { min }));
            self.strike_register(
                b,
                &RegisterStrike {
                    key,
                    velocity,
                    input,
                    point,
                    bounce,
                    delay,
                    note,
                    register: r as u8,
                    jack,
                    muted: none,
                    holder,
                },
            );
        }
    }

    /// The strike routine for one register of a note-on: the voice to start
    /// (per-strike, or the nearest velocity layer), the key's damper, the
    /// older voices on the string, the new voice, soft polyphony and the
    /// percussion noise.
    fn strike_register(&mut self, bank: &Arc<VoiceBank>, s: &RegisterStrike) {
        let strike_voice = self.prepare_strike_voice(bank, s);
        let (template, scale) = match &strike_voice {
            Some(t) => (t, 1.0),
            None => match bank.select(s.key, s.velocity) {
                Some(layer) => layer,
                None => return,
            },
        };
        let params = bank.key_params(s.key);
        // The key's damper, held by this source and lifting. A
        // hammer bounce is no key press: after the note-off its voice sounds
        // under the key's damper as it is (Xylophone Bowed: the bounces of
        // released keys fall silent once the reversed pedal goes down).
        let state = &mut self.keys[s.key as usize];
        if !s.bounce {
            // On a model holding the key's lift (the Clavinet's tangent), a
            // press after every holder let the damper go leaves the key's
            // voices on that damper, down; the press lifts one for the new
            // voice. Elsewhere the voices follow the key's damper back up
            // (W1 and the pianos' re-strikes).
            let let_go = state.damper.as_ref().is_some_and(|d| !d.is_held());
            match state.damper.as_mut() {
                Some(d) => d.press(s.holder, template.lift),
                None => state.damper = Some(Damper::new(&params.damper, template.lift, s.holder)),
            }
            if let_go {
                for v in self.voices.iter_mut().filter(|v| v.key == s.key && v.is_live() && v.held_lift) {
                    v.marks.left_behind = true;
                }
            }
        }
        self.release_older_voices(s, template.strike, params);
        self.claim_string(s);
        self.start_voice(bank, template, scale, s);
        self.soft_polyphony();
        if let Some(n) = bank.noises.as_ref() {
            let nearest = n
                .percussion
                .iter()
                .enumerate()
                .min_by_key(|(_, (k, _))| (*k as i16 - s.key as i16).abs())
                .map(|(i, _)| i);
            if let Some(i) = nearest {
                self.start_noise(NoiseSource::Percussion(i), s.key as usize, template.voice_gain * scale);
            }
        }
    }

    /// A per-strike voice (allocated here, on the audio thread) when the key
    /// has one; `None` leaves the strike to the nearest velocity layer.
    /// Takes the strike's random draws: its point, then its seed.
    fn prepare_strike_voice(&mut self, bank: &Arc<VoiceBank>, s: &RegisterStrike) -> Option<VoiceTemplate> {
        let RegisterStrike { key, input, register, jack, delay, note, .. } = *s;
        let rate = self.config.sample_rate as f32;
        // The key's latest voice, when struck less than the
        // window ago and not damped (damped level below 0.99, or the
        // sustain pedal down), carries over into the new strike.
        let window = bank.key_params(key).restrike_window;
        // The strike value under the pinch,
        // glissando, Mozart-rail and thunder pedals, and the strike point
        // times a key factor while the pinch pedal is down.
        let kp = bank.key_params(key);
        let pedals = physics::note_on::StrikePedals {
            soft: self.pedals.soft,
            celeste: self.pedals.celeste,
            strike_gain: lc::voice_gain_with(
                1.0,
                &self.pedals,
                self.pedals.glissando,
                kp.pedal_gains[0],
                kp.pedal_gains[1],
                bank.reversed_thunder,
            ),
            pinch: self.pedals.pinch_harmonic,
            glissando: self.pedals.glissando,
        };
        let point = match s.point {
            p if self.pedals.pinch_harmonic == 0.0 => p,
            PointInput::Scaled(f) => PointInput::Scaled(f * kp.pinch_point),
            PointInput::Fixed(x) => PointInput::Fixed(x * kp.pinch_point),
        };
        let pedal = self.sustained();
        let carry_from = self
            .voices
            .iter()
            .filter(|v| v.key == key && v.register == register && v.is_live())
            .max_by_key(|v| v.order)
            .map(|v| (v, v.process_age()))
            .filter(|&(v, age)| age > 0 && (age as f32) < window * rate && (pedal || v.damped < 0.99))
            .map(|(v, age)| (age as f32 / rate, v.strike, v.damped, v.bands));
        let strike_voice = bank.strike.0[key as usize & 127].as_ref().zip(input).and_then(|(f, input)| {
            let rng = &mut self.strike_rng;
            let point = f.strike_point(&mut || rng.draw(), point);
            let seed = rng.draw();
            // The strike's offset in its block plus a
            // bounce's remainder past its block start, both unrounded
            // (reference offsets 10, 58, 12, 54 and 57, 1, 21), which the
            // coherence ring times the strike by.
            let offset = self.event_phase().0 + delay;
            // The carry weighs the old voice's strike value
            // against the new one's, not its input (U4 Bowed's two-note
            // bounces).
            let strike = f.strike_value(input, pedals).unwrap_or(input);
            let carry = carry_from.map_or(physics::note_on::Carry::default(), |(elapsed, old, damped, bands)| {
                physics::note_on::Carry::Continued {
                    amount: lc::restrike_carry(window, elapsed, old, strike, damped),
                    age: elapsed,
                    bands,
                }
            });
            voice_trace::strike(key, input, seed, carry, point);
            let timing = physics::coherence::Timing { ring: &mut self.coherence, offset, register: jack };
            f.voice_on_string(input, seed, point, Some(timing), carry, note.map(|n| n.0), pedals)
        });
        if strike_voice.is_none() && input.is_some() && bank.strike.0[key as usize & 127].is_some() {
            self.strike_fallbacks += 1;
        }
        strike_voice
    }

    /// Every older voice on the string is released, its release noise
    /// stopped, and hammer-damped by (1 - max(0, v_old - v_new))², and once
    /// the string holds `string_cap` voices the quietest stealable one fades
    /// out. The voices are taken newest first, as the trial walks its key's
    /// list (0x100189474 from the new voice's +0x30e8): past the cap with
    /// only fading or young voices behind it, the newest stealable one is
    /// given up (hooked on Vibraphone V-M Bowed, six 0.12 s C4 notes: the
    /// fifth note's bounce faded the fourth's, where ours, oldest first,
    /// stopped on an already fading voice and faded nothing new).
    fn release_older_voices(&mut self, s: &RegisterStrike, new_strike: f32, params: &KeyParams) {
        let sample_rate = self.config.sample_rate;
        let ramp_samples = ((sample_rate as f32 * 0.05).round() as u32).max(1);
        let mut count = 0u32;
        let mut quietest: Option<usize> = None;
        let mut newer = u64::MAX;
        while let Some(i) = self
            .voices
            .iter()
            .enumerate()
            .filter(|(_, v)| v.key == s.key && v.register == s.register && v.is_live())
            .filter(|(_, v)| v.order < newer)
            .max_by_key(|(_, v)| v.order)
            .map(|(i, _)| i)
        {
            newer = self.voices[i].order;
            let v = &mut self.voices[i];
            let strength = lc::restrike_strength(v.strike, new_strike);
            // A voice the super sostenuto holds (super hold ≥ 0.5) is not damped.
            if 0.0 < strength && !v.super_hold {
                // The older voice is re-struck; on a harp its re-strike fade
                // starts too.
                v.marks.restruck = true;
                v.restrike.arm(params.restrike_db, ramp_samples, strength);
                if let Some(t) = params.restrike_fade {
                    v.replay.start(t, sample_rate as f32);
                }
            }
            // Its key-release player stops: a release whose slices have not
            // begun is not heard.
            v.release.stop();
            v.release_undropped();
            let on_key = |k: u8| self.voices.iter().filter(|w| w.is_live() && w.key == k).count() as u32;
            let summary = |j: usize| self.voices[j].summary(on_key(self.voices[j].key));
            let summaries = [summary(i), quietest.map_or(summary(i), summary)];
            quietest = match quietest {
                None => lc::quieter(None, 0, &summaries[..1], sample_rate as f32).map(|_| i),
                Some(q) => lc::quieter(Some(1), 0, &summaries, sample_rate as f32).map(|w| if w == 1 { q } else { i }),
            };
            // With none stealable yet and the cap's count of older voices
            // already passed, this voice is the one to give up, young or
            // fading (0x100189474), so fast re-strikes past the cap lose one.
            if quietest.is_none() && params.string_cap.is_some_and(|cap| cap <= count) {
                quietest = Some(i);
            }
            count += 1;
        }
        if let Some(q) = quietest
            && params.string_cap.is_some_and(|cap| cap <= count)
        {
            self.voices[q].start_fade(false);
        }
    }

    /// The guitar driver's note takes its string. With the driver's flag set,
    /// or on a legato note, every other key's voice on the string is faded
    /// out (a held 67 under a new 76 on the top string falls 18 dB within
    /// 0.1 s, as with this fade).
    fn claim_string(&mut self, s: &RegisterStrike) {
        let string = s.note.map(|n| n.0.string as usize);
        if let (Some(string), Some(g)) = (string, self.harp.as_mut().and_then(|h| h.guitar.as_mut())) {
            g.fretted[string] = Some(s.key);
            let mute = g.setup.mute || s.note.is_some_and(|n| n.1);
            for v in self
                .voices
                .iter_mut()
                .filter(|v| mute && v.is_live() && v.key != s.key && v.string == Some(string as u8))
            {
                v.start_fade(false);
            }
        }
    }

    /// The new voice, in a free slot; with none the oldest voice is freed at
    /// once.
    fn start_voice(&mut self, bank: &Arc<VoiceBank>, template: &VoiceTemplate, scale: f32, s: &RegisterStrike) {
        let RegisterStrike { key, register, jack, muted, bounce, delay, note, .. } = *s;
        self.clock += 1;
        let order = self.clock;
        let index = self
            .voices
            .iter()
            .position(|v| !v.is_live())
            .or_else(|| self.voices.iter().enumerate().min_by_key(|(_, v)| v.order).map(|(i, _)| i));
        let Some(i) = index else { return };
        let sample_rate = self.config.sample_rate;
        let params = bank.key_params(key);
        let transition = self.transition.take().unwrap_or_default();
        let (phase, past) = self.event_phase();
        let voice = &mut self.voices[i];
        voice.string = note.map(|n| n.0.string);
        voice.register = register;
        voice.muted = muted;
        // The harp pedal's bend; the wheel joins the pitch sum below.
        let channel = self.key_channel[key as usize & 127];
        voice.channel = channel;
        voice.bend = if bank.harp_pedals { self.harp_pedals.cents(key) } else { 0.0 };
        voice.applied_bend = 0.0;
        // The sampled excitation at its gain under the glissando pedal.
        let drive_gain = params.excitation_gain * (params.glissando_level - 1.0).mul_add(self.pedals.glissando, 1.0);
        let drive = bank.excitation_waveform.as_ref().map(|w| (w, drive_gain));
        if !voice.load(key, template, params, scale, bank.gain, order, sample_rate, self.nfx_phase, drive, transition) {
            voice.free();
        } else {
            // With the rattle pedal at the strike.
            let r = params.rattle;
            voice.rattle_pedal = self.pedals.rattle;
            voice.rattle = bank.rattle_table.as_ref().map(|t| {
                rattle::Rattle::new(t.clone(), sample_rate as f32, r.fundamental, r.gain_db, r.step, self.pedals.rattle)
            });
            // The voice sounds from its note-on's offset plus the
            // register delay, the flight time and the start delay,
            // rounded down to 4. The note-on
            // takes effect at the start of its 64-frame block
            // ([`Event::start`]), so the wait adds the offset within the
            // block before rounding: staccato C7 v120 and C4 v35..v120
            // null at -75...-90 dB at every offset mod 4.
            let register = jack.map_or(0, |r| r.samples(template.strike, sample_rate));
            voice.jack_wait = register + template.flight;
            voice.bounce = bounce;

            let held = register + template.flight + template.start_delay + delay;
            // A host block that starts inside the grid block leaves the
            // part of the wait already past.
            voice.start = Start::after(((held + phase) & !3).saturating_sub(past));
        }
        if let Some((n, _)) = note {
            voice.set_detune(n.detune, sample_rate);
        }
        voice.set_wheel(self.pitch_bend.cents(channel), sample_rate);
        if bounce && voice.is_live() {
            voice.arm_attack(template.bounce_attack_samples);
            // A bounce's voice has no onset sound: that belongs to the
            // key's own strike (Concert Harp Bowed: the pluck's onset
            // sounds once, not every 60 ms).
            voice.onset_player.arm(None, 0.0);
        }
        // The voice process runs from the start of the block the
        // voice starts in: the silent samples before its note-on advance
        // the voice process and the spatial crossfade clock too.
        let ahead = (self.frames_done % nfx::BLOCK as u64) as usize;
        let block = lc::GLIDE_BLOCK as u64;
        voice.process_lead = ahead as u64;
        voice.glide_origin = (ahead as u64 + voice.start.left() as u64) / block * block;
        voice.skip_silent(ahead);
        if let Some(s) = voice.spatap.as_mut() {
            s.fade.skip(ahead);
        }
    }

    /// Soft polyphony (from the strike, when the active count exceeds the
    /// polyphony limit): `lc::soft_steal`'s choice over the voices key by
    /// key, newest first within a key, as the key lists are walked (strict
    /// `<`, first wins).
    fn soft_polyphony(&mut self) {
        let sample_rate = self.config.sample_rate;
        let active = self.voices.iter().filter(|v| v.is_live()).count();
        if self.config.polyphony < active {
            let mut on_key = [0u32; 256];
            for v in self.voices.iter().filter(|v| v.is_live()) {
                on_key[v.key as usize] += 1;
            }
            let mut best: Option<usize> = None;
            for k in 0..=u8::MAX {
                let mut newer = u64::MAX;
                while let Some(i) = (0..self.voices.len())
                    .filter(|&i| self.voices[i].is_live() && self.voices[i].key == k && self.voices[i].order < newer)
                    .max_by_key(|&i| self.voices[i].order)
                {
                    newer = self.voices[i].order;
                    let cand = self.voices[i].summary(on_key[k as usize]);
                    best = match best {
                        None => lc::soft_steal(&[cand], sample_rate as f32).map(|_| i),
                        Some(b) => match lc::soft_steal(
                            &[self.voices[b].summary(on_key[self.voices[b].key as usize]), cand],
                            sample_rate as f32,
                        ) {
                            Some(1) => Some(i),
                            _ => Some(b),
                        },
                    };
                }
            }
            if let Some(b) = best {
                self.voices[b].start_fade(true);
            }
        }
    }
}

/// One register's strike of a note-on.
#[derive(Clone, Copy)]
struct RegisterStrike {
    key: u8,
    velocity: u8,
    /// The note's dithered strike input, when the key has per-strike voices.
    input: Option<f32>,
    /// How the strike point is taken.
    point: PointInput,
    /// A hammer bounce, not a key press.
    bounce: bool,
    /// Samples the generator starts late (a bounce's remainder past its block
    /// start).
    delay: u32,
    /// The guitar driver's placement and whether it is a legato note.
    note: Option<(GuitarNote, bool)>,
    register: u8,
    /// The register's jack delay.
    jack: Option<RegisterDelay>,
    /// Every register is off.
    muted: bool,
    /// The damper holder it presses the key for.
    holder: u32,
}
