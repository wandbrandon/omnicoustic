//! Starting a voice: loading its template, aligning its planes and setting
//! its pitch.
use super::*;
use dsp::math::db_to_gain;

impl Voice {
    pub(crate) fn new(max_modes: usize, sample_rate: u32) -> Self {
        // Room for the planes' padding ([`Voice::align_planes`]).
        let n = max_modes + PLANE_ALIGN * MAX_PLANES;
        Self {
            key: 0,
            life: Lifecycle::default(),
            modes: 0,
            driven: false,
            layout_shift: 0,
            base_feedback: Vec::with_capacity(n * 2),
            glide: Glide::Off,
            tuning: Vec::with_capacity(n),
            drive_cos: Vec::with_capacity(n),
            initial: Vec::with_capacity(n),
            tuned_factor: 1.,
            pitch_factor: 1.,
            tuning_scale: 1.,
            angle_per_hz: (1. / sample_rate as f32) * std::f32::consts::TAU,
            per_sample: (1. / sample_rate as f64) as f32,
            onset: None,
            plane_modes: [0; MAX_PLANES],
            plane_count: 1,
            plane_groups: [0, 1, 2],
            pickup: None,
            quadratic: (0., 0.),
            send_weights: (1., 1.),
            release_offset: 0.,
            release_sensitivity: 1.,
            celeste: None,
            celeste_planes: effects::eq::ParametricEq::new(sample_rate as f32, 0),
            spectrum_eq: None,
            rattle: None,
            rattle_pedal: 0.,
            celeste_second: effects::eq::ParametricEq::new(sample_rate as f32, 0),
            celeste_noise: effects::eq::ParametricEq::new(sample_rate as f32, 0),
            string_gain: (1., 1.),
            string_eq: None,
            nfx: None,
            pitch: None,
            pitch_target: 0.,
            bend_shelf: nfx::BendShelf::default(),
            detune: 0.,
            wheel: 0.,
            attack: None,
            spatap: None,
            release: kr::Player::with_capacity(8),
            onset_player: kr::Onset::with_capacity(8),
            string_event: None,
            lead_damper: VoiceDamper::AT_NOTE_ON,
            lead_ramp: 0.,
            lead_before: 0.,
            percussion: Vec::with_capacity(MAX_SECOND),
            percussion_gain: 1.,
            second_silence: SilenceDetector::new(lc::SILENCE_DB, sample_rate as f32).expect("negative threshold"),
            second_retired: false,
            second_pan: 0.,
            second_channels: 0,
            feedback: Vec::with_capacity(n * 2),
            excitation: Vec::with_capacity(n * 2),
            old: Vec::with_capacity(n),
            current: Vec::with_capacity(n),
            gain: 1.,
            damping_ramp: 0.,
            ramp_time: 0.,
            jack_wait: 0,
            bounce: false,
            ramp_step: 0.,
            damped: 0.,
            noise_gain: 1.,
            order: 0,
            string: None,
            register: 0,
            samples: 0,
            max_age: u64::MAX,
            marks: Marks::default(),
            start: Start::after(0),
            glide_origin: 0,
            process_lead: 0,
            bands: physics::note_on::BandFactors::default(),
            plane_transfer: None,
            plane_delay: Vec::new(),
            second_fade: SecondFade::new(0.0),
            drive: None,
            drive_buf: Vec::with_capacity(4096),
            bank_lanes: Vec::with_capacity(4096),
            vibrato_target: 0.,
            vibrato_lag: std::collections::VecDeque::with_capacity((VOICE_LAG / lc::GLIDE_BLOCK as u64) as usize + 1),
            porta: None,
            damper: VoiceDamper::AT_NOTE_ON,
            governor: DamperGovernor {
                base_time: 1.,
                lift_poly: [0.; 4],
                attenuation_db: 0.,
                extra_gain: 0.,
                extra_coupling: 0.,
                lift_coupling: 0.,
            },
            applied_rate: 0.,
            band: None,
            band_weight: 1.,
            mode_hz: Vec::with_capacity(n),
            profile: Vec::with_capacity(n),
            buffed_profile: Vec::with_capacity(n),
            buffed: false,
            mode_energy: Vec::with_capacity(n),
            damping_lanes: Vec::with_capacity(n),
            applied_coupling: 0.,
            silence: SilenceDetector::new(lc::SILENCE_DB, sample_rate as f32).expect("negative threshold"),
            fade: None,
            fade_setup: (1.0, 1.0),
            damper_noise: None,
            damper_drop: DamperDrop::Spent,
            bloom: None,
            bloom_profile: Vec::with_capacity(n),
            floor: 0.,
            plane_start: [0; MAX_PLANES],
            stored_energy: None,
            block_input: false,
            last_input: 0.,
            bloom_value: 0.,
            bloom_delta: 0.,
            strike: 0.,
            restrike: RestrikeRamp::Idle,
            super_hold: false,
            replay: ReplayFade::Idle,
            harp: false,
            held_lift: false,
            record: 0,
            muted: false,
            bend: 0.,
            applied_bend: 0.,
            channel: 0,
            level: 1.,
            level_energy: 0.,
        }
    }

    /// Copies without growing beyond preallocated capacity; sets up the
    /// governor and the retirement state.
    #[expect(
        clippy::too_many_arguments,
        reason = "the routine's inputs, passed one by one as the trial's routine takes them"
    )]
    pub(crate) fn load(
        &mut self,
        key: u8,
        t: &VoiceTemplate,
        params: &KeyParams,
        scale: f32,
        gain: f32,
        order: u64,
        sample_rate: u32,
        nfx_phase: f32,
        drive: Option<(&Arc<[f32]>, f32)>,
        transition: Transition,
    ) -> bool {
        if t.modes() > self.old.capacity()
            || t.feedback.len() > self.feedback.capacity()
            || t.excitation.len() > self.excitation.capacity()
        {
            return false;
        }
        self.key = key;
        self.record = params.record;
        self.strike();
        self.modes = t.modes();
        self.driven = t.driven;
        // The driven excitation's gain is (1 − damper)·g, the damper factor
        // applied per block in the render.
        self.drive = if t.driven { drive.map(|(w, g)| Drive { waveform: w.clone(), gain: g }) } else { None };
        self.layout_shift = t.layout_shift;
        self.load_resonators(t, scale);
        self.gain = gain;
        self.damping_ramp = 0.;
        self.ramp_time = 0.;
        self.ramp_step = 0.;
        self.damped = 0.;
        self.noise_gain = t.voice_gain * scale;
        self.order = order;
        self.samples = 0;
        self.max_age = lc::max_age(params.max_seconds, sample_rate as f32);
        self.marks = Marks::default();
        self.start = Start::after(0);
        self.glide_origin = 0;
        self.process_lead = 0;
        self.bands = t.bands;
        self.second_fade = SecondFade::new(params.second_fade);
        self.plane_transfer = if t.modes() > 0 && 1 < t.planes.len() {
            PlaneTransfer::new(params.plane_transfer, sample_rate)
        } else {
            None
        };
        self.plane_delay = t.plane_delay.map_or_else(Vec::new, |s| {
            (0..t.planes.len().clamp(1, 3)).map(|_| physics::plane_delay::Line::new(s)).collect()
        });
        self.load_damper_governor(t, params, sample_rate);
        self.load_mode_frequencies(t, params, sample_rate);
        self.load_damper_profile(t, params);
        self.silence.run = 0;
        self.fade = None;
        // The level times the strike's variation.
        let dn_gain = db_to_gain(t.damper_noise_db);
        self.damper_noise = params
            .damper_noise
            .as_ref()
            .and_then(|c| DamperNoise::new(&DamperNoiseConfig { level: c.level * dn_gain, ..*c }, sample_rate as f32));
        self.damper_drop = DamperDrop::at_note_on(t.damper_drop.as_ref(), params.damper.has_damper);
        self.string_event = t.string_event.clone().map(string_event::Event::new);
        (self.lead_damper, self.lead_ramp, self.lead_before) = (VoiceDamper::AT_NOTE_ON, 0., 0.);
        self.load_bloom(t);
        self.strike = t.strike;
        self.restrike = RestrikeRamp::Idle;
        self.super_hold = false;
        self.replay = ReplayFade::Idle;
        self.harp = params.restrike_fade.is_some();
        self.held_lift = params.held_lift;
        self.level = 1.;
        self.level_energy = 0.;
        self.onset.clone_from(&t.onset);
        self.pickup = t.pickup;
        self.quadratic = t.quadratic;
        self.send_weights = t.send_weights;
        // The legato attack replaces the record's when set.
        self.arm_attack(if transition.attack != 0.0 {
            (transition.attack * sample_rate as f32) as u32
        } else {
            t.attack_samples
        });
        self.load_plane_layout(t);
        self.floor = t.floor;
        self.stored_energy = None;
        // No prune has run for this note yet: its first refold takes the
        // energies from the state, not the previous note's.
        self.mode_energy.clear();
        self.block_input = false;
        self.last_input = 0.;
        if let Some(s) = self.spatap.as_mut() {
            s.load(t.spatap.as_ref(), sample_rate as f32);
        }
        // At note-on: the level times 10^(d/40) for a drawn offset d ≠ 0,
        // within [0, 100].
        let (db, offset) = t.release_offsets;
        self.release.arm([
            if db != 0.0 {
                (params.release_level * db_to_gain(db * 0.5)).clamp(0.0, 100.0)
            } else {
                params.release_level
            },
            0.0,
        ]);
        self.release_offset = offset;
        self.release_sensitivity = params.release_sensitivity;
        // At note-on: the onset player at the voice's gain.
        self.onset_player.arm(t.onset_player.as_deref(), self.noise_gain * self.gain);
        self.load_pitch(params, transition, sample_rate, nfx_phase);
        self.load_equalizers(t, sample_rate);
        self.load_percussion(t);
        self.load_glide(t, scale);
        self.align_planes();
        true
    }

    /// Arms the attack envelope over `n` samples ([`Attack::over`]).
    pub(crate) fn arm_attack(&mut self, n: u32) {
        self.attack = Attack::over(n);
    }

    /// The resonators' coefficients and their initial state, scaled.
    fn load_resonators(&mut self, t: &VoiceTemplate, scale: f32) {
        self.base_feedback.clear();
        self.base_feedback.extend_from_slice(&t.feedback);
        self.feedback.clear();
        self.feedback.extend_from_slice(&t.feedback);
        self.excitation.clear();
        self.excitation.extend_from_slice(&t.excitation);
        self.old.clear();
        self.old.extend(t.old.iter().map(|v| v * scale));
        self.current.clear();
        self.current.extend(t.current.iter().map(|v| v * scale));
    }

    /// The voice's damper and its governor at note-on.
    fn load_damper_governor(&mut self, t: &VoiceTemplate, params: &KeyParams, sample_rate: u32) {
        self.damper = VoiceDamper::AT_NOTE_ON;
        let base_time = lc::voice_damping_time(t.damping_time.unwrap_or(params.damping_time));
        // The fade a note's own end gives (the cap's, the sustain's at the
        // maximum age) takes the reference row's slowest damping off its
        // 90 dB (0x1004f48dc sets voice +0xc84 from 0x100552ae8, the
        // smallest damping of that row, at least 1; hooked on Steel Drum
        // Bowed, C4's fade at 2.38874 where ours took 1, so its voices
        // given up to the cap ended 2300 samples early).
        self.fade_setup = (t.reference_damping.unwrap_or(1.0), t.damping_time.unwrap_or(params.damping_time).min(1.0));
        self.governor = DamperGovernor {
            base_time,
            lift_poly: params.lift_poly,
            attenuation_db: lc::attenuation_db(base_time, t.reference_damping.or_else(|| t.min_damping(sample_rate))),
            extra_gain: params.rattle.damping,
            extra_coupling: params.rattle.coupling,
            lift_coupling: params.damper_coupling.map_or(0., |c| c.lift_coupling),
        };
        self.applied_rate = 0.;
        self.applied_coupling = 0.;
        self.band_weight = 1.;
        self.band = params.damper_band.map(|b| {
            let v2 = t.strike * t.strike;
            StrikeBand {
                band: lc::DamperBand { lo: b.lo, hi: b.hi, weight: b.weight },
                threshold: b.threshold / if 1e-4 <= v2 { v2 } else { 1e-4 },
            }
        });
    }

    /// Each mode's frequency, when the damper's band or coupling needs it:
    /// the template's, or from its feedback pair [−r², 2·r·cos θ].
    fn load_mode_frequencies(&mut self, t: &VoiceTemplate, params: &KeyParams, sample_rate: u32) {
        self.mode_hz.clear();
        if t.mode_hz.len() == self.modes {
            self.mode_hz.extend_from_slice(&t.mode_hz);
        } else if self.band.is_some() || params.damper_coupling.is_some() {
            let width = 2usize.pow(self.layout_shift);
            let to_hz = sample_rate as f32 / std::f32::consts::TAU;
            for m in 0..self.modes {
                let first = (m / width) * 2 * width + (m % width);
                let r = (-self.base_feedback[first]).max(1e-30).sqrt();
                let c = (self.base_feedback[first + width] / (2.0 * r)).clamp(-1.0, 1.0);
                self.mode_hz.push(c.acos() * to_hz);
            }
        }
    }

    /// Each mode's share of the damper's lift coupling, with the damper at
    /// its position and at the string's end (under the buff stop).
    fn load_damper_profile(&mut self, t: &VoiceTemplate, params: &KeyParams) {
        self.buffed = false;
        self.profile.clear();
        self.buffed_profile.clear();
        if let Some(cfg) =
            params.damper_coupling.filter(|c| c.lift_coupling != 0.0 && (c.fundamental > 0.0 || t.reference_hz > 0.0))
        {
            // Only modes indexed below the primary row count.
            let f0 = if t.reference_hz > 0.0 { t.reference_hz } else { cfg.fundamental };
            let profile = |position: f32, hz: f32, coupled: bool| {
                let low = position * -8.0 + 1.0;
                let mut p = if coupled { damper_profile(hz, position, f0, cfg.rolloff) } else { 0. };
                if 0.0 < low {
                    p += library::interpolate(
                        &cfg.curve_knots[..cfg.curve_len],
                        &cfg.curve_values[..cfg.curve_len],
                        hz,
                        library::Boundary::Clamp,
                    ) * low;
                }
                p
            };
            for m in 0..self.modes {
                let coupled = t.mode_index.get(m).is_some_and(|&i| i < t.base_rows);
                self.profile.push(profile(cfg.position, self.mode_hz[m], coupled));
                self.buffed_profile.push(profile(0.0, self.mode_hz[m], coupled));
            }
        }
    }

    /// The buff stop takes hold of the voice: the damper touches the string
    /// at its end from now on, the blooming stops, and a voice struck under
    /// it sounds no damper noise.
    pub(crate) fn take_buff(&mut self) {
        if self.buffed {
            return;
        }
        self.buffed = true;
        std::mem::swap(&mut self.profile, &mut self.buffed_profile);
        // Buffed before it sounds it has no damper noise, unless it waited
        // for its register's jack (hooked on Ruckers L8' + U8': the U8'
        // voice, 132 samples behind L8' by its jack, takes the buff stop
        // after the wait and keeps it; U8' alone loses it).
        if self.samples == 0 && self.jack_wait == 0 {
            self.damper_noise = None;
        }
    }

    /// The blooming's envelope and per-mode profile.
    fn load_bloom(&mut self, t: &VoiceTemplate) {
        self.bloom_profile.clear();
        self.bloom = match &t.blooming {
            Some((e, p)) if p.len() == self.modes => {
                self.bloom_profile.extend_from_slice(p);
                Some(e.clone())
            }
            _ => None,
        };
        self.bloom_value = 0.;
        self.bloom_delta = self.bloom.as_ref().map_or(0., physics::blooming::Envelope::initial_delta);
    }

    /// The planes' mode counts, starts and string groups: the template's when
    /// they add up to its modes, else one plane of them all.
    fn load_plane_layout(&mut self, t: &VoiceTemplate) {
        self.plane_modes = [0; MAX_PLANES];
        self.plane_count = 1;
        self.plane_groups = [0, 1, 2];
        for (g, &t_g) in self.plane_groups.iter_mut().zip(&t.plane_groups) {
            *g = t_g;
        }
        if (1..=MAX_PLANES).contains(&t.planes.len()) && t.planes.iter().sum::<usize>() == t.modes() {
            self.plane_modes[..t.planes.len()].copy_from_slice(&t.planes);
            self.plane_count = t.planes.len();
        } else {
            self.plane_modes[0] = self.modes;
        }
        let mut at = 0;
        for (s, &n) in self.plane_start.iter_mut().zip(&self.plane_modes) {
            *s = at;
            at += n;
        }
    }

    /// The pitch sum's parts at note-on: the NFX (phase-locked voices start
    /// at the engine's LFO phase), its vibrato, and the portamento.
    fn load_pitch(&mut self, params: &KeyParams, transition: Transition, sample_rate: u32, nfx_phase: f32) {
        self.nfx = params.nfx.as_ref().and_then(|p| nfx::Nfx::new(p, sample_rate as f32, nfx_phase));
        self.pitch =
            params.nfx.as_ref().filter(|p| p.vibrato != 0.0).map(|_| nfx::PitchSmoother::new(sample_rate as f32));
        self.pitch_target = 0.;
        self.bend_shelf = nfx::BendShelf::default();
        self.vibrato_target = 0.;
        self.vibrato_lag.clear();
        self.detune = 0.;
        self.wheel = 0.;
        // The portamento ramp starts at 1 and falls to 0 over the portamento
        // time (times |offset|/1200 with Constant Rate), counted in 64-frame
        // blocks; without a time it is 0 at once.
        self.porta = None;
        if transition.time != 0.0 && transition.cents != 0.0 {
            let time = if transition.constant {
                transition.time * transition.cents.abs() * 0.000_833_333_35
            } else {
                transition.time
            };
            let blocks = time * sample_rate as f32 / lc::GLIDE_BLOCK as f32;
            self.porta = Some(Portamento {
                cents: transition.cents,
                t: 1.0,
                step: if blocks > 0.0 { 1.0 / blocks } else { 1.0 },
            });
            if self.pitch.is_none() {
                self.pitch = Some(nfx::PitchSmoother::new(sample_rate as f32));
            }
        }
    }

    /// The string, celeste and voice equalizers, one channel per plane and per
    /// percussion channel, from cleared histories.
    fn load_equalizers(&mut self, t: &VoiceTemplate, sample_rate: u32) {
        self.string_gain = t.string_gain;
        self.string_eq = t.string_eq.as_ref().map(|e| {
            let mut planes = effects::eq::ParametricEq::new(sample_rate as f32, 0);
            planes.configure(sample_rate as f32, 1, e, effects::eq::Ramp::Jump);
            planes.reset();
            let mut second = effects::eq::ParametricEq::new(sample_rate as f32, 0);
            second.configure(sample_rate as f32, t.percussion.len(), e, effects::eq::Ramp::Jump);
            second.reset();
            (planes, second)
        });
        self.celeste = t.celeste_eq.as_ref().map(|e| {
            self.celeste_planes.configure(sample_rate as f32, 1, &e.spec, effects::eq::Ramp::Jump);
            self.celeste_planes.reset();
            self.celeste_second.configure(sample_rate as f32, t.percussion.len(), &e.spec, effects::eq::Ramp::Jump);
            self.celeste_second.reset();
            self.celeste_noise.configure(sample_rate as f32, 1, &e.spec, effects::eq::Ramp::Jump);
            self.celeste_noise.reset();
            CelesteGains { planes: e.plane_gain, second: e.second_gain, noise: e.noise_gain }
        });
        // The record's equalizer, one channel, cleared.
        self.spectrum_eq = t.spectrum_eq.as_ref().map(|e| {
            let mut eq = effects::eq::ParametricEq::new(sample_rate as f32, 1);
            eq.configure(sample_rate as f32, 1, e, effects::eq::Ramp::Jump);
            eq.reset();
            eq
        });
    }

    /// The percussion players start at the note-on's offset in its 64-sample
    /// block rounded down to 4; this voice starts at the note-on itself, so
    /// they start with it (up to 3 samples late).
    fn load_percussion(&mut self, t: &VoiceTemplate) {
        self.percussion.clear();
        self.percussion_gain = t.percussion_gain;
        self.second_silence.run = 0;
        self.second_retired = false;
        for c in t.percussion.iter().take(self.percussion.capacity()) {
            let mut c = c.clone();
            c.start = 0;
            self.percussion.push(c);
        }
        self.second_pan = t.second_pan;
        self.second_channels = 0;
    }

    /// The pitch glide's law and the per-mode data it retunes from; the
    /// free bank's amplitudes at the voice's `scale`, as its state.
    fn load_glide(&mut self, t: &VoiceTemplate, scale: f32) {
        self.glide = Glide::Off;
        self.tuning.clear();
        self.drive_cos.clear();
        self.initial.clear();
        if let Some(g) = &t.glide
            && g.modes.len() == t.modes()
            && t.modes() <= self.tuning.capacity()
        {
            self.glide = Glide::Running { law: g.law, released: (!g.law.exponential).then_some(g.law.released) };
            self.tuning.extend_from_slice(&g.modes);
            if g.drive.len() == g.modes.len() {
                self.drive_cos.extend_from_slice(&g.drive);
            }
            if g.initial.len() == g.modes.len() {
                self.initial.extend(g.initial.iter().map(|&[a, phase]| [a * scale, phase]));
            }
            (self.tuned_factor, self.tuning_scale) = (g.factor, g.scale);
        }
        self.pitch_factor = self.tuned_factor;
    }

    /// Spreads every per-mode array from the template's packed planes to
    /// the generator's layout: plane p starts after the planes before it,
    /// each taking its count rounded up to [`PLANE_ALIGN`]; the slots in
    /// between are zero (their lanes are outside every plane's range). The
    /// lanes then hold the same modes, so the bank's sums round alike.
    pub(crate) fn align_planes(&mut self) {
        if self.layout_shift != 0 {
            return;
        }
        let np = self.plane_count.max(1);
        let mut moves = [(0usize, 0usize, 0usize); MAX_PLANES];
        let (mut from, mut to) = (0, 0);
        for (p, mv) in moves.iter_mut().enumerate().take(np) {
            let n = self.plane_modes[p];
            *mv = (from, to, n);
            from += n;
            to += n.div_ceil(PLANE_ALIGN) * PLANE_ALIGN;
        }
        let packed = self.modes;
        if from != packed || to == packed {
            return;
        }
        fn spread<T: Copy + Default>(
            v: &mut Vec<T>,
            per: usize,
            packed: usize,
            total: usize,
            moves: &[(usize, usize, usize)],
        ) {
            if v.len() != packed * per {
                return;
            }
            v.resize(total * per, T::default());
            // No plane moves towards the front: copy the last plane first,
            // each from its end.
            for &(from, to, n) in moves.iter().rev() {
                for k in (0..n * per).rev() {
                    v[to * per + k] = v[from * per + k];
                }
            }
            let mut at = 0;
            for &(_, to, n) in moves {
                v[at * per..to * per].fill(T::default());
                at = to + n;
            }
            v[at * per..].fill(T::default());
        }
        let mv = &moves[..np];
        spread(&mut self.base_feedback, 2, packed, to, mv);
        spread(&mut self.feedback, 2, packed, to, mv);
        spread(&mut self.excitation, 2, packed, to, mv);
        spread(&mut self.old, 1, packed, to, mv);
        spread(&mut self.current, 1, packed, to, mv);
        spread(&mut self.mode_hz, 1, packed, to, mv);
        spread(&mut self.profile, 1, packed, to, mv);
        spread(&mut self.buffed_profile, 1, packed, to, mv);
        spread(&mut self.bloom_profile, 1, packed, to, mv);
        spread(&mut self.tuning, 1, packed, to, mv);
        spread(&mut self.drive_cos, 1, packed, to, mv);
        spread(&mut self.initial, 1, packed, to, mv);
        for (p, &(_, to, _)) in mv.iter().enumerate() {
            self.plane_start[p] = to;
        }
        self.modes = to;
    }

    /// The governor's pitch step at the start of each 64-sample block (and
    /// the retune when the factor changed): the glide
    /// term and the vibrato's pitch (`nfx::PitchSmoother`) give the factor
    /// k = 2^(cents/1200)·(1 + g); the modes are retuned to it, and the
    /// block's damping update builds their coefficients
    /// ([`Voice::update_damping`]). Returns whether they were retuned. When
    /// the glide runs out the factor is the vibrato's alone, but the modes
    /// keep the last one until a block whose damping update changes
    /// anything retunes them to it (0x100297764 writes the factor every
    /// block and asks for the retune only then: hooked on MKII Paddy, D4
    /// v45 blooms, so its governor asks every block until age 4928 and the
    /// modes take factor 1 at the run-out, 4352; C4 v45 does not bloom and
    /// keeps 1.0000101); when the damper ends it, the factor becomes the
    /// vibrato's times the released factor.
    pub(crate) fn step_pitch(&mut self, age: u64, sample_rate: u32) -> bool {
        // On a non-exponential model the glide ends for good once the damper
        // is engaged, unless the model holds the key's lift and the key is
        // down or the buff stop has the voice (0x100297764: the key's flag
        // or a buff mark of 0.05 or more), whether or not its term has run
        // out. The factor then is the vibrato's times the released factor
        // (Concert Harp C4 under the pedal: 1.00122 → 1; Clavinet C4 on
        // release: 1.00007 → 0.92024, but not under the buff). With the key
        // down or the buff on, the engaged damper holds the glide instead:
        // the factor is the vibrato's alone while it does (0x100297764
        // leaves +0xf0 at the vibrato's; hooked on Clavinet D6 Stage, a C4
        // struck under the buff sounds at 261.48 Hz from its first block,
        // where unbuffed it glides from 263.33).
        let key_down = self.held_lift && (self.damper.key_held || self.buffed);
        let ended = self.glide.released().filter(|_| self.damper.engaged && !key_down);
        let held = self.glide.released().is_some() && self.damper.engaged && key_down;
        let law = match self.glide {
            Glide::Running { law, .. } => Some(law),
            _ => None,
        };
        let glide = law
            .filter(|_| ended.is_none() && !held)
            .and_then(|law| law.factor(age.min(u32::MAX as u64) as u32, self.per_sample));
        // A new bend is taken up and the factor is
        // 2^((smoothed pitch + bend)/1200).
        let bent = self.bend != self.applied_bend;
        self.applied_bend = self.bend;
        let (moved, vibrato) = match self.pitch.as_mut() {
            Some(p) => (p.step(self.pitch_target), p.factor(self.bend)),
            None => (false, nfx::PitchSmoother::bend_factor(self.bend)),
        };
        // The first sounding run takes the smoothed pitch into the modes,
        // which the template holds unbent, also when the smoother started
        // while the voice waited ([`Voice::govern_waiting`]).
        let first = self.samples == 0 && age == self.glide_origin && self.pitch.is_some();
        let moved = moved || bent || first;
        // Once ended, the factor keeps the released factor under the vibrato,
        // damper engaged or not, until the key is down again on a model
        // holding its lift: then the glide's term is gone and the factor is
        // the vibrato's (Clavinet C4 let go and struck again 5 ms later:
        // the old voice 1.00022 → 0.92024 at the release, then 1.0 from the
        // re-strike, hooked at 0x1005ca92c, +0x780).
        let lowered = matches!(self.glide, Glide::Released(_)) && key_down;
        self.glide = match (ended, glide, self.glide) {
            (Some(released), _, _) => Glide::Released(released),
            (None, _, Glide::Released(released)) if key_down => Glide::Expired { released },
            (None, _, state) if held => state,
            (None, None, Glide::Running { released, .. }) => {
                released.map_or(Glide::Off, |released| Glide::Expired { released })
            }
            (None, _, state) => state,
        };
        let base = match self.glide {
            Glide::Released(released) => Some(released),
            _ => glide,
        };
        self.pitch_factor = vibrato * base.unwrap_or(1.0);
        ((glide.is_some() && age > 0) || moved || ended.is_some() || lowered)
            && self.rebuild_pitch(self.pitch_factor, sample_rate)
    }

    /// Retunes the modes to a new frequency factor, when it moved:
    /// `coefficients::retune` (the older state rewritten,
    /// the decays for damping × scale·max(1, k)), then each mode's
    /// `[-r², 2·cos·r]`.
    pub(crate) fn rebuild_pitch(&mut self, factor: f32, sample_rate: u32) -> bool {
        if self.tuning.len() < self.modes || factor == self.tuned_factor {
            return false;
        }
        self.tuned_factor = factor;
        let n = self.modes;
        let dt = 1. / sample_rate as f32;
        // The decays carry the damper's rate and the coupling, so the state
        // is rewritten at the decay the resonator runs at, not the undamped
        // one.
        let width = 2usize.pow(self.layout_shift);
        for m in 0..n {
            let first = (m / width) * 2 * width + (m % width);
            let r2 = -self.feedback[first];
            if 0.0 < r2 {
                self.tuning[m].decay = r2.sqrt();
            }
        }
        let step = self.angle_per_hz * factor;
        // Plane by plane, over its modes (the decays pair four-mode groups
        // within a plane); padding and vacated slots stay as they are.
        for p in 0..self.plane_count.max(1) {
            let r = self.plane_start[p].min(n)..(self.plane_start[p] + self.plane_modes[p]).min(n);
            physics::coefficients::retune(
                &mut self.tuning[r.clone()],
                &mut self.old[r.clone()],
                &self.current[r],
                step,
                self.tuning_scale * factor.max(1.0),
                -dt,
            );
        }
        for m in 0..n {
            let first = (m / width) * 2 * width + (m % width);
            [self.base_feedback[first], self.base_feedback[first + width]] = self.tuning[m].feedback();
            if let Some(&a_cos) = self.drive_cos.get(m) {
                self.excitation[first + width] =
                    physics::coefficients::drive_weight(&self.tuning[m], a_cos, self.excitation[first], step);
            }
        }
        true
    }
}
