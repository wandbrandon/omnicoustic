//! A voice's damping and pruning: damper state, fades, mode energies and
//! the refold of the damping into the bank.
use super::*;

impl Voice {
    /// The damper state as the manager reads it now: the damping ramp the voice
    /// has rendered so far, carried on VOICE_LAG frames at its current climb
    /// (voices run that far ahead of the manager).
    /// What the damper's 1.5× rule weighs the voice by: its strike value
    /// times its damped level, none for a muted voice, which plays nothing
    /// (hooked on H. Ruckers II L8' with every register off: the trial
    /// kills none of the key's muted voices, whose releases sound out
    /// whole; ours killed the older one at each note-off and cut its
    /// release).
    pub(crate) fn damper_loudness(&self) -> f32 {
        if self.muted { 0.0 } else { self.strike * self.damped }
    }

    pub(crate) fn damped_now(&self) -> f32 {
        (self.damping_ramp + self.ramp_step * VOICE_LAG as f32).min(1.0)
    }

    /// The voice process's age: samples since the start of the
    /// block its note-on fell in, the start delay included, so it runs on
    /// the engine's 64-frame grid even for a strike inside a block.
    pub(crate) fn process_age(&self) -> u64 {
        self.samples + self.start.waited() as u64
    }

    /// `on_key`: the voices on this voice's key (counted up at each strike
    /// and down as voices are freed; fading ones count).
    pub(crate) fn summary(&self, on_key: u32) -> lc::VoiceSummary {
        lc::VoiceSummary {
            age: self.process_age().min(u32::MAX as u64) as u32,
            fading: self.fade.is_some(),
            level: self.level,
            key_divisor: on_key,
        }
    }

    /// Starts the fade-out. A soft-polyphony steal first sets it to target
    /// 0 over [`lc::STEAL_FADE_SECONDS`]; every
    /// other fade (the damper's kill, the max age, the per-string cap, the
    /// guitar's string mute) only raises the flag and takes what the note-on
    /// stage set ([`Voice::fade_setup`]). A started fade keeps its settings.
    pub(crate) fn start_fade(&mut self, steal: bool) {
        if self.fade.is_none() {
            let (target, seconds) = if steal { (0.0, lc::STEAL_FADE_SECONDS) } else { self.fade_setup };
            self.fade = Some(VoiceFade::new(target, seconds));
        }
    }

    /// The damper's part of a governor run over `frames` samples: the
    /// rate, time and coupling from the voice's lift, and the ramp's climb.
    /// It runs while the voice waits out its start too
    /// ([`Voice::govern_waiting`]).
    pub(crate) fn step_damper(&mut self, sample_rate: u32, frames: usize) -> Option<lc::DamperRate> {
        let dr = lc::damper_rate(&self.governor, self.damper.value, self.damper.engaged, self.rattle_pedal);
        // After the bank render the ramp climbs by the block's seconds over
        // min(5·base time, T), to 1, while the damper's time T is set
        // (0x1005ca8e8: generator +0x944, the ramp +0x948). The damper's
        // update sets T while it damps and clears it when it no longer
        // does, but that update runs only while the voice has modes
        // (0x100297764): a voice its damper silenced keeps T and climbs on
        // under a pedal that lifts its damper again (hooked on Steinway B
        // Felt II: a B3 let go, caught by the pedal 0.5 s later at 0.947,
        // reaches 1 by the re-strike 0.05 s after, which then carries
        // nothing; on Steinway B Player the voice still rings, T is
        // cleared, the ramp stays at 0.934 and the re-strike carries some).
        self.ramp_step = 0.0;
        match dr.map(|d| d.time) {
            Some(time) => {
                self.second_fade.update(time, sample_rate);
                self.ramp_time = time;
            }
            None if self.plane_modes.iter().any(|&n| n != 0) => self.ramp_time = 0.0,
            None => {}
        }
        if self.ramp_time != 0.0 {
            let time = self.ramp_time;
            let t = if time <= self.governor.base_time * 5.0 { time } else { self.governor.base_time * 5.0 };
            self.ramp_step = (1.0 / sample_rate as f32) / t;
            self.damping_ramp = if self.damping_ramp < 1.0 {
                ((1.0 / sample_rate as f32) * frames as f32 / t + self.damping_ramp).min(1.0)
            } else {
                1.0
            };
        }
        dr
    }

    /// The governor rate is added to every mode's damping, `r' = r·exp(-rate/sr)`, i.e. feedback
    /// `[-(r k)², 2 c r k]` for the standard layout.
    ///
    /// The coefficients are built once a block, after the blooming's step
    /// (which reads the δ of the block before) and with the block's retune
    /// (`retuned`), as the trial's governor runs before its one builder
    /// call (0x10041905c, hooked on K2 Sweet E4 under the soft pedal: a
    /// build of its own at the retune gave the step that block's δ, and
    /// the blooming held 9 000 samples where the trial's falls at once).
    pub(crate) fn update_damping(&mut self, sample_rate: u32, frames: usize, age: u64, retuned: bool) {
        let dr = self.step_damper(sample_rate, frames);
        // physics::blooming: B for this block, from the samples rendered so
        // far and the last block's δ, times (1 − the buff mark): the
        // governor (0x100297764) writes B = envelope·(1 − x) with x the
        // voice's buff mark (+0x8d8), but the note-on build comes before
        // its first step and carries the envelope's start (hooked on Tank
        // Drum - thin metal, which maps CC66 to the buff stop: a note struck
        // under the buff builds with B = 1, δ = 0, then B = 0 from the next
        // block; ours had 0 from the build).
        let mark = if self.buffed && age > 0 { 1.0 } else { 0.0 };
        let bloom = match self.bloom.as_mut() {
            Some(e) => e.step(age, frames as u32, sample_rate as f32, self.bloom_delta),
            None => 0.,
        } * (1.0 - mark);
        let (rate, coupling) =
            dr.map_or((0., 0.), |dr| (dr.rate, if self.profile.is_empty() { 0. } else { dr.coupling }));
        // The band weight, gated on the string's energy at amplitude 1 (our
        // state carries the voice gain).
        let weight = match self.band {
            Some(StrikeBand { band: b, threshold })
                if self.damper.engaged
                    && self.noise_gain > 0.0
                    && self.stored_energy.unwrap_or_else(|| self.energy()) / (self.noise_gain * self.noise_gain)
                        < threshold =>
            {
                b.weight
            }
            _ => 1.,
        };
        // With the coupling on, δ follows the mode energies: refold every
        // block.
        if !retuned
            && self.initial.is_empty()
            && rate == self.applied_rate
            && weight == self.band_weight
            && coupling == 0.0
            && self.applied_coupling == 0.0
            && bloom == 0.0
            && self.bloom_value == 0.0
        {
            return;
        }
        // A change here retunes the modes to the block's factor if they
        // still run at another (the glide ran out since).
        if self.pitch_factor != self.tuned_factor {
            self.rebuild_pitch(self.pitch_factor, sample_rate);
        }
        self.band_weight = weight;
        self.applied_coupling = coupling;
        self.bloom_value = bloom;
        self.refold_damping(rate, sample_rate);
    }

    /// Mode m's decay r, cos ω and 1/sin ω: the tuning's (r as last built)
    /// when the voice glides, else from the undamped feedback pair
    /// [−r·r, 2c·r].
    pub(crate) fn mode_phasor(&self, m: usize) -> (f32, f32, f32) {
        if let Some(t) = self.tuning.get(m) {
            return (t.decay, t.cos, t.inv_sin);
        }
        let width = 2usize.pow(self.layout_shift);
        let first = (m / width) * 2 * width + (m % width);
        let r = (-self.base_feedback[first]).max(0.0).sqrt();
        let c = if r > 0.0 { self.base_feedback[first + width] / (r + r) } else { 0.0 };
        (r, c, 1.0 / (1.0 - c * c).max(1e-12).sqrt())
    }

    /// After a generator block (see the floor below).
    /// Every mode's energy (q = (1/sin)·(old·r − cur·cos), E = cur² + q²);
    /// when the smallest is below floor²:
    /// a driven bank with input this block (or a last input) zeroes the
    /// mode's state; otherwise the mode leaves its plane, the plane's last
    /// mode taking its slot (every per-mode array, its energy moved, the
    /// vacated slot's state and drive zeroed) and the count shrinking, and
    /// the slot is checked again. Then the energies are summed by
    /// lanes over each plane's four-mode groups, (l0 + l2) + (l1 + l3); the
    /// sum is the string's energy.
    pub(crate) fn prune(&mut self) {
        let width = 2usize.pow(self.layout_shift);
        let lanes = self.modes.div_ceil(4) * 4;
        self.mode_energy.clear();
        let np = self.plane_count.max(1);
        let inside =
            |v: &Self, m: usize| (0..np).any(|p| v.plane_start[p] <= m && m < v.plane_start[p] + v.plane_modes[p]);
        for m in 0..lanes {
            // Padding and vacated slots hold no mode (zero energy).
            let e = if m < self.modes && inside(self, m) {
                let (r, c, inv_sin) = self.mode_phasor(m);
                let (cur, old) = (self.current[m], self.old[m]);
                let q = inv_sin * (-cur).mul_add(c, old * r);
                cur.mul_add(cur, q * q)
            } else {
                0.0
            };
            self.mode_energy.push(e);
        }
        // The bank carries the voice gain in its state, so energies scale
        // with gain² and the floor scales with it.
        let floor = self.floor * self.noise_gain;
        let floor2 = floor * floor;
        let range = |v: &Self, p: usize| {
            let s = v.plane_start[p].min(v.modes);
            s..(s + v.plane_modes[p]).min(v.modes)
        };
        // The state the prune sees (`bank_old` / `bank_cur`, every mode
        // slot).
        if voice_trace::planes_wanted(self.key) {
            voice_trace::plane("bank_old", self.key, &self.old[..self.modes]);
            voice_trace::plane("bank_cur", self.key, &self.current[..self.modes]);
            voice_trace::plane("bank_feedback", self.key, &self.feedback[..2 * self.modes]);
        }
        let min = (0..np).flat_map(|p| range(self, p)).map(|m| self.mode_energy[m]).fold(f32::INFINITY, f32::min);
        if !(floor2 <= min) {
            let zero_only = self.driven && (self.block_input || 1e-20 < self.last_input.abs());
            for p in 0..np {
                let start = self.plane_start[p].min(self.modes);
                let mut m = start;
                while m < (start + self.plane_modes[p]).min(self.modes) {
                    if !(self.mode_energy[m] < floor2) {
                        m += 1;
                        continue;
                    }
                    if zero_only {
                        self.current[m] = 0.0;
                        self.old[m] = 0.0;
                        m += 1;
                        continue;
                    }
                    let last = (start + self.plane_modes[p]).min(self.modes) - 1;
                    self.plane_modes[p] -= 1;
                    let slot = |k: usize| {
                        ((k / width) * 2 * width + (k % width), (k / width) * 2 * width + (k % width) + width)
                    };
                    let ((lf, ls), (mf, ms)) = (slot(last), slot(m));
                    if m != last {
                        self.mode_energy[m] = self.mode_energy[last];
                        self.mode_energy[last] = 0.0;
                        for v in [
                            &mut self.mode_hz,
                            &mut self.profile,
                            &mut self.buffed_profile,
                            &mut self.bloom_profile,
                            &mut self.drive_cos,
                        ] {
                            if last < v.len() {
                                v.swap(m, last);
                            }
                        }
                        if last < self.tuning.len() {
                            self.tuning.swap(m, last);
                        }
                        if last < self.initial.len() {
                            self.initial.swap(m, last);
                        }
                        for v in [&mut self.base_feedback, &mut self.feedback, &mut self.excitation] {
                            v[mf] = v[lf];
                            v[ms] = v[ls];
                        }
                        self.old[m] = self.old[last];
                        self.current[m] = self.current[last];
                    } else {
                        m += 1;
                    }
                    self.excitation[lf] = 0.0;
                    self.excitation[ls] = 0.0;
                    self.old[last] = 0.0;
                    self.current[last] = 0.0;
                }
            }
        }
        let mut acc = [0f32; 4];
        for p in 0..np {
            let r = range(self, p);
            for g in r.start / 4..r.end.div_ceil(4) {
                for (l, a) in acc.iter_mut().enumerate() {
                    *a += self.mode_energy[4 * g + l];
                }
            }
        }
        self.stored_energy = Some((acc[0] + acc[2]) + (acc[1] + acc[3]));
        self.block_input = false;
    }

    pub(crate) fn energy(&self) -> f32 {
        (0..self.modes).map(|m| self.mode_energy_of(m)).sum()
    }

    pub(crate) fn mode_energy_of(&self, m: usize) -> f32 {
        let width = 2usize.pow(self.layout_shift);
        {
            let first = (m / width) * 2 * width + (m % width);
            let second = first + width;
            let r2 = -self.feedback[first];
            if r2 <= 0.0 {
                return 0.;
            }
            let r = r2.sqrt();
            let c = self.feedback[second] / (2.0 * r);
            let s = (1.0 - c * c).max(1e-12).sqrt();
            let y = self.current[m];
            let q = (y * c - r * self.old[m]) / s;
            y * y + q * q
        }
    }

    /// The modes' decays for the damper's `rate`, as the coefficient builder
    /// forms them (0x10041905c, run whenever the factor, the rate, the band
    /// weight, the coupling or the blooming moves):
    ///
    /// * each mode's damping d = rate + base·scale ([`lc::mode_damping`],
    ///   the band law below the band's top while its weight is not 1), with
    ///   scale = the damping scale · max(1, frequency factor);
    /// * with the coupling c or the blooming b on, over the planes'
    ///   four-mode groups, e₀ = Σ E·e^(τ·d) and e₁ = Σ E·e^(τ·(d + c·P + b·B))
    ///   at τ = −2·dt·64 (one block's energy loss, E the energies of the
    ///   last prune, P the coupling profile, B the blooming's), summed by
    ///   lanes (l₀ + l₂) + (l₁ + l₃), and δ = −ln(e₀/e₁)/(2·dt·64) when
    ///   e₀ > 10⁻²⁰, the extra loss that keeps the total; each mode then
    ///   takes d + (δ + c·P + b·B);
    /// * r = e^(−d·dt) by pairs of four-mode groups ([`set_decays`]'s
    ///   exponential), and the feedback [−r², 2·cos ω·r].
    ///
    /// A free bank's first build (the note-on's, 0x10041905c with the
    /// generator's note-on flag) also sets its state from each mode's
    /// amplitude a and phase φ: the energies a², then old = a·sin φ and
    /// current = r·a·sin(φ + ω) at the r and ω just built. Hooked on Steel
    /// Drum Spacious key 30: the trial's first block rings freely from that
    /// state; ours took r from the template, before the damper's rate and
    /// the blooming, 6·10⁻⁴ off, which moved each mode's level by up to
    /// 0.5 % with its phase.
    ///
    /// [`set_decays`]: physics::coefficients::set_decays
    pub(crate) fn refold_damping(&mut self, rate: f32, sample_rate: u32) {
        self.applied_rate = rate;
        if self.tuning.len() < self.modes {
            return self.refold_feedback(rate, sample_rate);
        }
        let dt = 1.0 / sample_rate as f32;
        let scale = self.tuning_scale * self.tuned_factor.max(1.0);
        let band = self
            .band
            .filter(|_| self.band_weight != 1.0)
            .map(|b| lc::DamperBand { weight: self.band_weight, ..b.band });
        let np = self.plane_count.max(1);
        let n = self.modes;
        // Each plane's four-mode groups (the lanes past its modes included).
        let groups = |v: &Self, p: usize| {
            let start = v.plane_start[p].min(n);
            start / 4..(start + v.plane_modes[p]).div_ceil(4)
        };
        // The modes' damping; a plane's padding lanes keep rate + base·scale.
        self.damping_lanes.clear();
        self.damping_lanes.resize(n.div_ceil(4) * 4, 0.0);
        for p in 0..np {
            let start = self.plane_start[p].min(n);
            let end = (start + self.plane_modes[p]).min(n);
            for m in groups(self, p).flat_map(|g| 4 * g..4 * g + 4).filter(|&m| m < n) {
                let t = &self.tuning[m];
                let band = band.as_ref().filter(|_| (start..end).contains(&m));
                self.damping_lanes[m] =
                    lc::mode_damping(t.damping, self.mode_hz.get(m).copied().unwrap_or(0.0), scale, rate, band);
            }
        }
        let c = self.applied_coupling;
        let b = self.bloom_value;
        let coupling = |v: &Self, m: usize| v.profile.get(m).copied().unwrap_or(0.0);
        let blooming = |v: &Self, m: usize| v.bloom_profile.get(m).copied().unwrap_or(0.0);
        let mut delta = 0f32;
        if c != 0.0 || b != 0.0 {
            let block = lc::GLIDE_BLOCK as f32;
            let tau = (dt * -2.0) * block;
            let (mut e0, mut e1) = ([0f32; 4], [0f32; 4]);
            for p in 0..np {
                for g in groups(self, p) {
                    let mut x = [0f32; 8];
                    let mut energy = [0f32; 4];
                    for l in 0..4 {
                        let m = 4 * g + l;
                        let d = self.damping_lanes.get(m).copied().unwrap_or(0.0);
                        let mut folded = coupling(self, m).mul_add(c, d);
                        if b != 0.0 {
                            folded = blooming(self, m).mul_add(b, folded);
                        }
                        (x[l], x[4 + l]) = (d, folded);
                        energy[l] = self.energy_for_refold(m);
                    }
                    let e = physics::coefficients::decay_group(tau, &x);
                    for l in 0..4 {
                        e0[l] = e[l].mul_add(energy[l], e0[l]);
                        e1[l] = e[4 + l].mul_add(energy[l], e1[l]);
                    }
                }
            }
            let (s0, s1) = ((e0[0] + e0[2]) + (e0[1] + e0[3]), (e1[0] + e1[2]) + (e1[1] + e1[3]));
            if 1e-20 < s0 as f64 {
                delta = -(s0 / s1).ln() / ((dt + dt) * block);
            }
            for p in 0..np {
                for m in groups(self, p).flat_map(|g| 4 * g..4 * g + 4).filter(|&m| m < n) {
                    let mut extra = coupling(self, m).mul_add(c, delta);
                    if b != 0.0 {
                        extra = blooming(self, m).mul_add(b, extra);
                    }
                    self.damping_lanes[m] += extra;
                }
            }
        }
        self.bloom_delta = delta;
        // The decays by pairs of four-mode groups, plane by plane.
        let width = 2usize.pow(self.layout_shift);
        for p in 0..np {
            let lanes = groups(self, p);
            for g in lanes.clone().step_by(2) {
                let pair = (lanes.end - g).min(2);
                let first = 4 * g;
                let len = (4 * pair).min(n.saturating_sub(first));
                let mut d = [0f32; 8];
                d[..len].copy_from_slice(&self.damping_lanes[first..first + len]);
                let r = if pair == 2 {
                    physics::coefficients::decay_group(-dt, &d)
                } else {
                    d.map(|d| dsp::math::exp_fitted(-dt * d))
                };
                for (m, &r) in (first..first + len).zip(&r) {
                    // The mode runs at the decay just built, and the prune
                    // forms its energy with it (the builder leaves the
                    // decays at generator +0x160, the prune's first factor
                    // array).
                    self.tuning[m].decay = r;
                    let t = self.tuning[m];
                    let slot = (m / width) * 2 * width + (m % width);
                    [self.feedback[slot], self.feedback[slot + width]] = t.feedback();
                    if let Some(&[a, phase]) = self.initial.get(m) {
                        let step = self.angle_per_hz * self.tuned_factor;
                        let s = physics::excitation::free_initial_state(a, t.frequency * step, phase);
                        self.old[m] = s.old;
                        self.current[m] = s.current * r;
                    }
                }
            }
        }
        self.initial.clear();
    }

    /// A mode's energy as the last prune left it ([`Self::prune`]); at a
    /// free bank's first build a², the energy of the state it sets; else as
    /// the prune forms it from the state (hooked at 0x10041905c: a note's
    /// first build has the energies of the bank's state, δ 0.667 on a W2
    /// reed set ringing at its strike, 0 on a K2 key its hammer has not yet
    /// driven).
    fn energy_for_refold(&self, m: usize) -> f32 {
        if let Some(&e) = self.mode_energy.get(m) {
            return e;
        }
        if let Some(&[a, _]) = self.initial.get(m) {
            return a * a;
        }
        if m >= self.modes {
            return 0.0;
        }
        let (r, c, inv_sin) = self.mode_phasor(m);
        let (cur, old) = (self.current[m], self.old[m]);
        let q = inv_sin * (-cur).mul_add(c, old * r);
        cur.mul_add(cur, q * q)
    }

    /// [`Self::refold_damping`] for a voice without its modes' tunings: each
    /// mode's damping becomes `base + w·rate` on the template's feedback (w
    /// = 1, or the band law of [`lc::mode_damping`] while the band weight is
    /// on), the coupling and blooming as above.
    fn refold_feedback(&mut self, rate: f32, sample_rate: u32) {
        let k = (-rate / sample_rate as f32).exp();
        let width = 2usize.pow(self.layout_shift);
        let band = self
            .band
            .filter(|_| self.band_weight != 1.0 && rate != 0.0)
            .map(|b| lc::DamperBand { weight: self.band_weight, ..b.band });
        let added = |m: usize| match &band {
            Some(b) if self.mode_hz[m] < b.hi => lc::mode_damping(0.0, self.mode_hz[m], 1.0, rate, Some(b)),
            _ => rate,
        };
        let c = self.applied_coupling;
        let b = self.bloom_value;
        let sr = sample_rate as f32;
        // The coupling and blooming terms of mode m.
        let terms = |m: usize| {
            let coupling = if c != 0.0 { c * self.profile[m] } else { 0. };
            let bloom = if b != 0.0 && !self.bloom_profile.is_empty() { b * self.bloom_profile[m] } else { 0. };
            coupling + bloom
        };
        let folded = c != 0.0 || b != 0.0;
        let mut delta = 0f32;
        if folded {
            // δ from the energies over one 64-frame block.
            let tau2 = -2.0 * lc::GLIDE_BLOCK as f32 / sr;
            let (mut e0, mut e1) = (0f32, 0f32);
            self.mode_energy.clear();
            for m in 0..self.modes {
                let e = self.mode_energy_of(m);
                self.mode_energy.push(e);
            }
            for m in 0..self.modes {
                let first = (m / width) * 2 * width + (m % width);
                let base = -0.5 * (-self.base_feedback[first]).max(1e-30).ln() * sr;
                let d = base + added(m);
                e0 += self.mode_energy[m] * (tau2 * d).exp();
                e1 += self.mode_energy[m] * (tau2 * (d + terms(m))).exp();
            }
            if 1e-20 < e0 && 0.0 < e1 {
                delta = -(e0 / e1).ln() / (-tau2);
            }
        }
        self.bloom_delta = delta;
        for m in 0..self.modes {
            let first = (m / width) * 2 * width + (m % width);
            let second = first + width;
            let k = if band.is_some() || folded {
                let extra = if folded { terms(m) + delta } else { 0. };
                (-(added(m) + extra) / sr).exp()
            } else {
                k
            };
            self.feedback[first] = self.base_feedback[first] * k * k;
            self.feedback[second] = self.base_feedback[second] * k;
        }
    }
}
