//! Rendering one voice for a block: its strike, resonator bank, dampers,
//! percussion and outputs.
use super::*;

impl Voice {
    /// One block of the voice. Each generator plane renders into
    /// `planes[p][..out.len()]` (mode ranges from the template's plane
    /// counts) and takes the voice's shaping; the second source and the noise
    /// buffer join; the attack envelope and any fade apply to all of them.
    /// `out` is left with the sum of the planes, `send` with the bus output.
    /// Returns how the block left the voice ([`Rendered`]); whether it has
    /// finished is [`Voice::finish`]'s, once its diffusion has run.
    #[expect(
        clippy::too_many_arguments,
        reason = "the routine's inputs, passed one by one as the trial's routine takes them"
    )]
    pub(crate) fn render(
        &mut self,
        out: &mut [f32],
        send: &mut [f32],
        planes: &mut [Vec<f32>],
        second: &mut [Vec<f32>],
        lanes: &mut Vec<percussion::Lanes>,
        silence: &[f32],
        scratch: &mut [f32],
        release: &[f32],
        sample_rate: u32,
        grid: usize,
    ) -> Rendered {
        let len = out.len();
        let np = self.plane_count.min(planes.len()).max(1);
        let planes = &mut planes[..np];
        self.update_vibrato_target(grid);
        if !self.render_generator(planes, len, silence, sample_rate) {
            return Rendered::Failed;
        }
        self.trace_planes("entry", planes, len);
        self.shape_planes(planes, len, scratch, grid);
        let ns = self.render_percussion(second, lanes, len);
        let ns = self.add_string_event(second, ns, len);
        self.render_noise_buffer(out, send, release, len);
        let ns = self.join_noise_buffer(out, planes, second, ns, len);
        self.second_channels = ns;
        self.trace_second(&second[..ns], len);
        let second = &mut second[..ns];
        // A fading voice's planes and second source, ahead of the attack
        // envelope and the level.
        if let Some(f) = self.fade.as_mut() {
            let age = self.samples + self.start.waited() as u64;
            f.apply(planes, second, len, age, sample_rate as f32);
        }
        self.apply_attack_envelope(planes, second, len);
        self.measure_level(planes, second, len);
        // A muted voice lives on its strings, which nobody hears, and does
        // not drive the string network either (G. Giusti, both registers
        // off: a held C4 is silent, −300 dB, with its own key's strings
        // free to ring).
        let muted_silent = self.muted.then(|| {
            sum_planes(out, planes);
            let silent = self.planes_silent(planes, len);
            for p in planes.iter_mut() {
                p[..len].fill(0.0);
            }
            silent
        });
        self.trace_planes("fold", planes, len);
        self.fold_to_send(send, planes, second, len);
        let planes_silent = self.planes_silent(planes, len);
        sum_planes(out, planes);
        self.samples += len as u64;
        // A sounding key-release player keeps the voice too (H. Ruckers II
        // L8': the chord's release noise runs on past its strings' silence),
        // and so does one still waiting for its note-off, and a damper drop
        // not yet spent.
        // The silence is that of the planes and the second source together
        // (the K2's recorded knock rings on after a damped treble key's
        // strings are quiet). A voice with percussion players ends on it only
        // once its second source is retired.
        // A muted voice's key release counts too: with every register off
        // the releases are all the H. Ruckers II L8' sounds, and the trial
        // plays each to its end (hooked at 0x1002d1fe8: a C2's release at
        // 41 000 of its 44 608 samples while three newer ones play), where
        // ours ended the voice, killed by the 1.5× rule, on its strings'
        // silence and cut its release.
        let second_silent = second.iter().all(|ch| self.silence.block_silent(&ch[..len]));
        match muted_silent {
            Some(silent) => Rendered::Muted { silent: silent && second_silent },
            None => Rendered::Sounding { silent: planes_silent && second_silent },
        }
    }

    /// Whether every plane is silent over the block, each on its own: the
    /// trial's voice process (0x10050b094) tests each plane's bus against
    /// the threshold (0x100014994 over its channels), not their sum, so
    /// strings in opposite phase keep the voice (hooked on B. VC Bass &
    /// Piano split A6, three planes 6.5e-6 at 3.5 s, where their sum fell
    /// under 3.16e-6 at 3.4 s and ours ended the note 0.6 s early).
    fn planes_silent(&self, planes: &[Vec<f32>], len: usize) -> bool {
        planes.iter().all(|p| self.silence.block_silent(&p[..len]))
    }

    /// Whether the voice goes on after a block of `len` samples that was
    /// `silent`: the silence is that of what the voice sends out, after its
    /// diffusion when it has one (0x10050b094 tests the buffers after the
    /// spatap 0x100465c0c, whose lattice rings on past a fade). Every voice
    /// ends only once silent for the window, a fading or re-struck one then
    /// whatever else it waits for: a stolen voice still counts on its key
    /// past its fade, which the next steal divides by.
    pub(crate) fn finish(&mut self, silent: bool, len: usize) -> bool {
        let alive = !self.silence.count(silent, len as u32);
        // A key's strike waits on its players and on a release still
        // waiting for the note-off. A bounce, which no key press waits on,
        // only on players it plays at some level: hooked on U4 Bowed, a
        // bounce the velocity curve maps to 0 ended in its wait, where a
        // key's strike at 0 on the SK-EX Bass & Piano split lives on.
        let played = !self.bounce || self.noise_gain * self.gain > 0.0;
        let held = played && !self.percussion.is_empty() && !self.second_retired;
        let releases = self.release.active() || (self.release.waiting() && !self.bounce);
        let waits = held || releases || self.damper_drop.holds_voice();
        alive || (waits && self.fade.is_none() && !self.marks.restruck)
    }

    /// The vibrato becomes the generator's pitch target at the start of each
    /// voice block.
    #[inline]
    fn update_vibrato_target(&mut self, grid: usize) {
        if let (Some(n), Some(_)) = (self.nfx.as_ref(), self.pitch.as_ref())
            && (grid == 0 || self.samples == 0)
        {
            // Syngular Keys Flash of Wisdom C4: the vibrato's first move
            // reaches the generator at age 576, not 64.
            self.vibrato_lag.push_back(n.vibrato_cents);
            let lagged = if self.vibrato_lag.len() > (VOICE_LAG / lc::GLIDE_BLOCK as u64) as usize {
                self.vibrato_lag.pop_front().unwrap_or(0.0)
            } else {
                0.0
            };
            self.vibrato_target = lagged + self.detune + self.wheel;
            self.pitch_target = self.vibrato_target;
        }
    }

    /// The generator: the mode bank's planes under the damper governor and
    /// the onset window. While the glide or a vibrato runs, the bank renders
    /// in governor blocks aligned to the voice's age; block 0's glide factor
    /// is already in the template. The governor reads the generator's count
    /// at each block: [`Voice::glide_origin`] plus the age (Concert Harp C4
    /// v100, wait 416: blocks at 384, 448, …). Returns false if a plane fails.
    #[inline]
    fn render_generator(&mut self, planes: &mut [Vec<f32>], len: usize, silence: &[f32], sample_rate: u32) -> bool {
        let np = planes.len();
        let mut start = 0;
        while start < len {
            let age = self.samples + start as u64;
            let count = age + self.glide_origin;
            let block = lc::GLIDE_BLOCK as u64;
            let pitched = self.pitched();
            let end = len.min(start + (block - count % block) as usize);
            let governed = count.is_multiple_of(block) || age == 0;
            let retuned = pitched && governed && {
                self.step_portamento();
                self.step_pitch(count - count % block, sample_rate)
            };
            // The damper's rate, coupling and ramp come from the same
            // governor run as the pitch, at the generator's block, not the
            // engine's (a guitar C6 sounding 32 samples into its block: its
            // release damps 32 samples after the engine block's start).
            if governed {
                self.update_damping(sample_rate, (block - count % block) as usize, age, retuned);
            }
            for p in 0..np {
                let first = self.plane_start[p].min(self.modes);
                let last = if p + 1 == np && np < self.plane_count {
                    self.modes
                } else {
                    (first + self.plane_modes[p]).min(self.modes)
                };
                if !self.render_plane(first..last, &mut planes[p], start..end, silence) {
                    return false;
                }
            }
            // Pruning after each generator block.
            if (count + (end - start) as u64).is_multiple_of(block) {
                self.prune();
            }
            self.apply_onset_window(planes, start, end);
            start = end;
        }
        // The governor's filter runs once the generator has rendered the
        // voice's block, at the smoothed pitch of the governor run inside it
        // (0x1005ca8e8 → 0x10014e8ac, per 64-frame engine block): a note
        // struck 32 samples into its block retunes 32 samples into each
        // engine block, and its shelf takes the new pitch from the block's
        // start (hooked on MKII Spark D4: the trial's shelf moves 32
        // samples ahead of the bank's retune).
        if let Some(p) = self.pitch.as_ref() {
            self.bend_shelf.follow(p.cents());
        }
        self.bend_shelf.apply(planes, 0..len, sample_rate as f32);
        true
    }

    /// The portamento's share of the pitch sum: target = vibrato +
    /// smoothstep(t)·offset, with t falling by its step each governor block.
    #[inline]
    fn step_portamento(&mut self) {
        if let Some(p) = self.porta {
            let t = p.t;
            let s = if t <= 0.0 {
                0.0
            } else if t >= 1.0 {
                1.0
            } else {
                t * t * (3.0 - (t + t))
            };
            self.pitch_target = self.vibrato_target + s * p.cents;
            let t = t - p.step;
            self.porta = (t > 0.0).then_some(Portamento { t, ..p });
            if self.porta.is_none() {
                self.pitch_target = self.vibrato_target;
            }
        }
    }

    /// One plane's modes over `span` of `plane`: silence without modes, the
    /// free decay, or the bank driven by the excitation waveform. Returns
    /// false if the bank refuses.
    #[inline]
    fn render_plane(
        &mut self,
        modes: std::ops::Range<usize>,
        plane: &mut [f32],
        span: std::ops::Range<usize>,
        silence: &[f32],
    ) -> bool {
        let age = self.samples + span.start as u64;
        let mut bank = ModeBank {
            feedback: &self.feedback,
            excitation: &self.excitation,
            old: &mut self.old[..self.modes],
            current: &mut self.current[..self.modes],
            layout_shift: self.layout_shift,
        };
        if modes.is_empty() {
            plane[span].fill(0.);
            return true;
        }
        if !self.driven {
            return bank.render_free(modes, &mut plane[span]).is_ok();
        }
        match &self.drive {
            // Input n of the voice is gain·w[n], the first replaced by
            // exactly 1. The previous block's last input is scaled by this
            // block's damped level.
            Some(Drive { waveform: w, gain }) => {
                let g = (1.0 - self.damped) * gain;
                let at = |n: u64| if n == 0 { 1.0 } else { w.get(n as usize).map_or(0.0, |v| g * v) };
                let n = span.len();
                self.drive_buf.clear();
                self.drive_buf.extend((0..n as u64).map(|i| at(age + i)));
                let prev = if age == 0 { 0.0 } else { at(age - 1) };
                self.block_input |= self.drive_buf[..n].iter().any(|x| 1e-20 < x.abs());
                self.last_input = self.drive_buf[n - 1];
                bank.render_driven_with(modes, &self.drive_buf[..n], prev, &mut plane[span], &mut self.bank_lanes)
                    .is_ok()
            }
            None => bank
                .render_driven_with(modes, &silence[span.clone()], 0., &mut plane[span], &mut self.bank_lanes)
                .is_ok(),
        }
    }

    /// Every plane times the onset window. It starts with the bank's first
    /// sound: a driven bank's state starts at zero, so its output (the sum of
    /// the old states) is silent for [`DRIVEN_LATENCY`] samples and the
    /// window waits for them (U4 C6: the window starts two samples later than
    /// an undriven bank's).
    #[inline]
    fn apply_onset_window(&mut self, planes: &mut [Vec<f32>], start: usize, end: usize) {
        if let Some(env) = self.onset.as_mut() {
            let lag = if self.driven { DRIVEN_LATENCY.saturating_sub(self.samples) as usize } else { 0 };
            for i in (start + lag).min(end)..end {
                let w = env.next();
                for plane in planes.iter_mut() {
                    plane[i] *= w;
                }
            }
            if env.finished() {
                self.onset = None;
            }
        }
    }

    /// The planes from the generator to the fold, in signal order: gain,
    /// plane transfer, plane delays, re-strike fade, damper noise, re-strike
    /// ramp, celeste, string equalizer and gain, tremolo, pickup, voice
    /// equalizer, rattle. Most of it treats only the first plane.
    #[inline]
    fn shape_planes(&mut self, planes: &mut [Vec<f32>], len: usize, scratch: &mut [f32], grid: usize) {
        let np = planes.len();
        let lead = (self.samples == 0).then(|| self.onset_lead(grid));
        for plane in planes.iter_mut() {
            scale(&mut plane[..len], self.gain);
        }
        if self
            .plane_transfer
            .as_mut()
            .is_some_and(|x| !(lead.is_none_or(|n| x.skip(n)) && x.run(planes, np, len, grid == 0)))
        {
            self.plane_transfer = None;
        }
        // The plane delay lines, line p on plane p.
        for (line, plane) in self.plane_delay.iter_mut().zip(planes.iter_mut()) {
            line.process(&mut plane[..len]);
        }
        // A re-struck harp voice's fade.
        self.replay.run(planes, len, grid);
        // The damper noise on the first plane, before the re-strike ramp and
        // the celeste equalizer.
        let lift = self.damper_noise_lift();
        if let Some(dn) = self.damper_noise.as_mut() {
            dn.render(&mut planes[0][..len], lift, self.gain * self.noise_gain, scratch);
        }
        // The re-strike ramp on the planes.
        self.restrike.run(planes, len, grid);
        // The celeste equalizer on the first plane (the other planes pass
        // untouched).
        if let Some(CelesteGains { planes: g, .. }) = self.celeste {
            let x = &mut planes[0][..len];
            if g != 1.0 {
                scale(x, g);
            }
            self.celeste_planes.process_channel(0, x);
        }
        // The first plane's equalizer, then its gain.
        if let Some((eq, _)) = self.string_eq.as_mut() {
            eq.process_channel(0, &mut planes[0][..len]);
        }
        if self.string_gain.0 != 1.0 {
            scale(&mut planes[0][..len], self.string_gain.0);
        }
        self.apply_tremolo(planes, len, grid);
        // The pickup chain on the first plane.
        if let Some(t) = self.pickup.as_mut() {
            let key = self.key;
            t.process_with(&mut planes[0][..len], |stage, b| voice_trace::plane(stage, key, b));
        }
        voice_trace::plane("pickup", self.key, &planes[0][..len]);
        // After the preamp: the voice equalizer on the first plane.
        if let Some(eq) = self.spectrum_eq.as_mut() {
            eq.process_channel(0, &mut planes[0][..len]);
        }
        // The rattle's grains on the first plane.
        if let Some(r) = self.rattle.as_mut() {
            if let Some(n) = lead {
                r.lead(n);
            }
            r.process(&mut planes[0][..len]);
        }
    }

    /// At the voice's first sounding block, which starts `grid` into its
    /// 64-frame block: the samples since the start of the note-on's 64-frame
    /// block, the wait and the part of that block before the note-on.
    #[inline]
    fn onset_lead(&self, grid: usize) -> usize {
        let (waited, at) = (self.start.waited() as usize, grid % nfx::BLOCK);
        waited + (at + nfx::BLOCK - waited % nfx::BLOCK) % nfx::BLOCK
    }

    /// The lift the damper noise sees: the key's current lead damper value,
    /// not the lagged one the governor reads (NY Steinway D C4: the noise
    /// starts in the key-off block); 1 (0 on a harp) once the voice is
    /// re-struck; 1 while the key is held on a held-lift model.
    #[inline]
    fn damper_noise_lift(&self) -> f32 {
        let lift = if self.marks.restruck { if self.harp { 0.0 } else { 1.0 } } else { self.lead_damper.value };
        if self.lead_damper.key_held && self.held_lift { 1.0 } else { lift }
    }

    /// The NFX tremolo on every plane.
    #[inline]
    fn apply_tremolo(&mut self, planes: &mut [Vec<f32>], len: usize, grid: usize) {
        if let Some(n) = self.nfx.as_mut() {
            let mut g = [0f32; nfx::BLOCK];
            let g = &mut g[..len.min(nfx::BLOCK - grid % nfx::BLOCK)];
            if n.tremolo(grid % nfx::BLOCK, g) {
                for plane in planes.iter_mut() {
                    for (s, k) in plane[..g.len()].iter_mut().zip(g.iter()) {
                        *s *= k;
                    }
                }
            }
        }
    }

    /// The second source's players, one channel per mic: the percussion
    /// samples times the percussion gain, then their fade, celeste equalizer,
    /// equalizer and gain. Returns the channels written.
    #[inline]
    fn render_percussion(&mut self, second: &mut [Vec<f32>], lanes: &mut Vec<percussion::Lanes>, len: usize) -> usize {
        let ns = self.percussion.len().min(second.len());
        if self.second_retired {
            for buf in &mut second[..ns] {
                buf[..len].fill(0.);
            }
            return ns;
        }
        let second_gain = if self.muted { 0.0 } else { self.noise_gain * self.gain * self.percussion_gain };
        percussion::render(&mut self.percussion[..ns], self.samples as u32, &mut second[..ns], len, lanes);
        self.retire_second(&mut second[..ns], len);
        if self.second_retired {
            return ns;
        }
        for buf in &mut second[..ns] {
            scale(&mut buf[..len], second_gain);
        }
        self.second_fade.apply(&mut second[..ns], len);
        // The celeste equalizer on the percussion channels, before the noise
        // buffer joins them.
        if let Some(CelesteGains { second: g, .. }) = self.celeste {
            for (c, buf) in second[..ns].iter_mut().enumerate() {
                let x = &mut buf[..len];
                if g != 1.0 {
                    scale(x, g);
                }
                self.celeste_second.process_channel(c, x);
            }
        }
        // The percussion channels' equalizer, then their gain.
        if let Some((_, eq)) = self.string_eq.as_mut() {
            for (c, buf) in second[..ns].iter_mut().enumerate() {
                eq.process_channel(c, &mut buf[..len]);
            }
        }
        if self.string_gain.1 != 1.0 {
            for buf in &mut second[..ns] {
                scale(&mut buf[..len], self.string_gain.1);
            }
        }
        ns
    }

    /// The second source retires, for good, once the players' own output
    /// (before any gain) has been silent for the silence window with the
    /// first player a third into its sample, or once its damper fade is
    /// 90 dB down (which also silences this block). Until then a voice with
    /// players does not end on its silence (0x10050b094: +0x2ea0 counts the
    /// players' silent samples against +0x2e9c, and +0x2ec4 retires; hooked
    /// on Concert Harp a la piano A3, the planes silent from age 32 256 and
    /// the players from 40 640, the second source retired and the voice
    /// ended 960 samples later).
    fn retire_second(&mut self, second: &mut [Vec<f32>], len: usize) {
        let silent = second.iter().all(|ch| self.second_silence.block_silent(&ch[..len]));
        let quiet = self.second_silence.count(silent, len as u32);
        if quiet && self.percussion.first().is_some_and(|ch| ch.past_third) {
            self.second_retired = true;
        } else if self.second_fade.spent() {
            self.second_retired = true;
            for buf in second.iter_mut() {
                buf[..len].fill(0.);
            }
        }
    }

    /// The guitar's string event adds into every channel of the second source
    /// (all mics' channels when there are no players). Returns the channels.
    #[inline]
    fn add_string_event(&mut self, second: &mut [Vec<f32>], mut ns: usize, len: usize) -> usize {
        if ns == 0 && self.string_event.as_ref().is_some_and(|e| e.sounds(len)) {
            ns = self.mic_channels(second.len());
            for buf in &mut second[..ns] {
                buf[..len].fill(0.);
            }
        }
        if let Some(e) = self.string_event.as_mut() {
            e.process(self.lead_before, len, Some(&mut second[..ns]));
        }
        ns
    }

    /// The noise buffer, in order: the key-release player, the damper drop,
    /// the celeste equalizer, the onset player (which writes its send into
    /// `send`, overwritten later).
    #[inline]
    fn render_noise_buffer(&mut self, noise: &mut [f32], send: &mut [f32], release: &[f32], len: usize) {
        noise.fill(0.);
        if self.release.active() {
            self.release.render(release, &[], noise);
        }
        // The damper drop adds into the noise buffer.
        self.damper_drop.render_add(noise);
        // With the celeste on, while the key-release player or the damper
        // drop is active, the buffer is scaled by the celeste noise gain and
        // equalized.
        if let Some(CelesteGains { noise: g, .. }) = self.celeste
            && (self.release.active() || self.damper_drop.is_running())
        {
            if g != 1.0 {
                scale(noise, g);
            }
            self.celeste_noise.process_channel(0, noise);
        }
        self.onset_player.render(&mut send[..len], noise);
    }

    /// The noise buffer joins every channel of the second source unscaled.
    /// Without players a sounding buffer is the second source, one channel,
    /// as the trial's voice process takes it (0x10054d650 sizes it to one
    /// channel, 0x1000aefa0 adds the buffer to each; the diffusion copies a
    /// mono second source to every mic); a silent one adds to the first
    /// plane. Returns the channels.
    #[inline]
    fn join_noise_buffer(
        &self,
        noise: &[f32],
        planes: &mut [Vec<f32>],
        second: &mut [Vec<f32>],
        mut ns: usize,
        len: usize,
    ) -> usize {
        if ns == 0 && noise.iter().any(|v| *v != 0.0) {
            ns = 1;
            second[0][..len].fill(0.);
        }
        if ns == 0 {
            for (p, n) in planes[0][..len].iter_mut().zip(noise.iter()) {
                *p += n;
            }
        } else {
            for buf in &mut second[..ns] {
                for (v, n) in buf[..len].iter_mut().zip(noise.iter()) {
                    *v += n;
                }
            }
        }
        ns
    }

    /// The attack envelope on the planes and the second source,
    /// (1 - d) / 0.63 with d multiplied by r every sample from 1, until the
    /// N-th sample. It counts from the start of the voice's first 64-sample
    /// block ([`Voice::skip_silent`]).
    #[inline]
    fn apply_attack_envelope(&mut self, planes: &mut [Vec<f32>], second: &mut [Vec<f32>], len: usize) {
        let Some(a) = self.attack.as_mut() else { return };
        for i in 0..len {
            let Some(g) = a.next_gain() else { break };
            for plane in planes.iter_mut().chain(second.iter_mut()) {
                plane[i] *= g;
            }
        }
        if a.done() {
            self.attack = None;
        }
    }

    /// The level, the RMS over the refresh blocks (every 17th 64-frame block
    /// of the voice process's age, on the engine's block grid).
    #[inline]
    fn measure_level(&mut self, planes: &[Vec<f32>], second: &[Vec<f32>], len: usize) {
        let mut i = 0;
        let base = self.process_age();
        while i < len {
            let age = base + i as u64;
            let end = len.min(i + (LEVEL_BLOCK - age % LEVEL_BLOCK) as usize);
            if (age / LEVEL_BLOCK).is_multiple_of(LEVEL_REFRESH) {
                for plane in planes.iter().chain(second.iter()) {
                    self.level_energy += plane[i..end].iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>();
                }
                if (base + end as u64).is_multiple_of(LEVEL_BLOCK) {
                    self.level = (self.level_energy / LEVEL_BLOCK as f64).sqrt() as f32;
                    self.level_energy = 0.;
                }
            }
            i = end;
        }
    }

    /// Before the diffusion: the bus output (the harp send) is the folded
    /// plane and second-source channel 0 at the send weights, plus k2 times
    /// its square; then the folded plane gains k1 times its own square (on
    /// plane 0 here, the planes being kept apart).
    #[inline]
    fn fold_to_send(&self, send: &mut [f32], planes: &mut [Vec<f32>], second: &[Vec<f32>], len: usize) {
        let (k1, k2) = self.quadratic;
        let (wp, ws) = self.send_weights;
        for i in 0..len {
            let s: f32 = planes.iter().map(|p| p[i]).sum();
            let m = if !second.is_empty() { s * wp + second[0][i] * ws } else { s * wp };
            send[i] = m + m * m * k2;
            if k1 != 0. {
                planes[0][i] += s * s * k1;
            }
        }
    }

    /// The second source's channels when no players set them: one per mic.
    #[inline]
    fn mic_channels(&self, available: usize) -> usize {
        self.spatap.as_ref().map_or(1, |s| s.mics).clamp(1, available)
    }

    /// Plane dumps at `point`: plane i > 0 to `point.i`.
    #[inline]
    fn trace_planes(&self, point: &str, planes: &[Vec<f32>], len: usize) {
        if voice_trace::planes_wanted(self.key) {
            for (i, plane) in planes.iter().enumerate() {
                voice_trace::plane(
                    &if i == 0 { point.to_string() } else { format!("{point}.{i}") },
                    self.key,
                    &plane[..len],
                );
            }
        }
    }

    /// Second-source dumps, one per channel.
    #[inline]
    fn trace_second(&self, second: &[Vec<f32>], len: usize) {
        if voice_trace::planes_wanted(self.key) {
            for (m, buf) in second.iter().enumerate() {
                voice_trace::plane(&format!("second.{m}"), self.key, &buf[..len]);
            }
        }
    }

    /// The string's detune, `cents`, in the pitch sum from the voice's
    /// first block on.
    pub(crate) fn set_detune(&mut self, cents: f32, sample_rate: u32) {
        let moved = cents - self.detune;
        self.detune = cents;
        self.move_pitch_sum(moved, sample_rate);
    }

    /// The channel's pitch wheel, `cents`, in the pitch sum. The trial
    /// takes the wheel into the generator's smoothed pitch, not its
    /// instant bend (0x100297764: smoother target +0x834 at 100 cents, its
    /// output 14.5, 39.2, 56.8 cents after the next blocks on MKII C4), so a
    /// held note glides to a new bend over a few milliseconds while a new
    /// note starts at it.
    pub(crate) fn set_wheel(&mut self, cents: f32, sample_rate: u32) {
        let moved = cents - self.wheel;
        self.wheel = cents;
        self.move_pitch_sum(moved, sample_rate);
    }

    /// The governor's runs while the voice waits out its start: the
    /// generator counts from its engine block's start, waiting blocks
    /// included, and the portamento and the pitch smoother step at its
    /// first block and at each 64-sample block after, up to
    /// [`Voice::glide_origin`], where the sounding generator takes over
    /// ([`Voice::render_generator`]). The first run comes after its engine
    /// block's events, so the smoother starts at the target they leave and
    /// a move in a later block glides (0x100297764: a Concert Harp Bowed
    /// bounce set up under a −200 cent bend released in the next block reads
    /// −198, −180, −164, … over its waiting blocks; an MKII Bowed bounce
    /// whose block holds a +100 cent bend starts at +100). The strike
    /// glide's term is a function of the count, and its release reads the
    /// damper, which the voice runs once it sounds; so the glide and the
    /// retune are left to that first sounding run. The damper's rate and
    /// ramp step at each run too, over the samples to the next block, from
    /// the damper the voice has taken (none before its jack countdown;
    /// hooked on Concert Harp Bowed: a bounce waiting 496 samples, its key
    /// let go during the wait, reads lift 0.8685, 0.7371, 0.6056 and its
    /// ramp 0.00024, 0.00048, 0.00072 over its last waiting blocks; ours
    /// started the ramp once it sounded, and the bounce rang on
    /// under-damped).
    pub(crate) fn govern_waiting(&mut self, sample_rate: u32) {
        let waited = self.start.waited() as u64;
        let count = self.process_lead + waited;
        let block = lc::GLIDE_BLOCK as u64;
        if (waited == 0 || count.is_multiple_of(block)) && count < self.glide_origin {
            self.step_portamento();
            if let Some(p) = self.pitch.as_mut() {
                p.step(self.pitch_target);
            }
            self.step_damper(sample_rate, (block - count % block) as usize);
        }
    }

    /// Moves the pitch sum's target by `cents`. The trial's generator
    /// smooths its pitch from the voice's first governor run on; ours starts
    /// the smoother with the first move: before that first run it starts at
    /// the new target there, after it settled where the pitch was (else a
    /// held note's first bend would jump).
    fn move_pitch_sum(&mut self, cents: f32, sample_rate: u32) {
        if cents != 0.0 {
            let before = self.pitch_target;
            self.vibrato_target += cents;
            self.pitch_target += cents;
            if self.pitch.is_none() {
                let mut smoother = nfx::PitchSmoother::new(sample_rate as f32);
                if self.process_age() > 0 {
                    smoother.step(before);
                }
                self.pitch = Some(smoother);
            }
        }
    }

    /// The voice process over `n` silent samples. It runs from the start of
    /// the 64-sample block a voice starts in (its planes silent before the
    /// note's offset in it) and through the generator's start delay (the
    /// envelope is armed with start index 0), so the attack envelope has
    /// moved on by the time the planes sound, and the plane delay lines have
    /// counted the silence.
    pub(crate) fn skip_silent(&mut self, n: usize) {
        // PROVISIONAL: the string event's samples here are dropped, not added
        // to the block.
        if let Some(e) = self.string_event.as_mut() {
            e.process(self.lead_before, n, None);
        }
        if let Some(a) = self.attack.as_mut() {
            for _ in 0..n {
                if a.next_gain().is_none() {
                    break;
                }
            }
            if a.done() {
                self.attack = None;
            }
        }
        if !self.plane_delay.is_empty() {
            // Silence through each line, a block at a time (nothing is
            // allocated on the audio thread).
            let mut zeros = [0f32; CONVOLVER_BLOCK];
            for line in &mut self.plane_delay {
                let mut left = n;
                while left > 0 {
                    let len = left.min(CONVOLVER_BLOCK);
                    zeros[..len].fill(0.0);
                    line.process(&mut zeros[..len]);
                    left -= len;
                }
            }
        }
    }

    pub(crate) fn pitched(&self) -> bool {
        // A released glide on a model holding the key's lift moves again
        // when the key is down ([`Voice::step_pitch`]).
        let lowered = self.held_lift && matches!(self.glide, Glide::Released(_));
        self.glide.moves() || lowered || self.pitch.is_some() || self.bend != 0.0 || self.applied_bend != 0.0
    }

    /// Generator planes this voice renders.
    pub(crate) fn planes(&self) -> usize {
        self.plane_count.max(1)
    }

    /// The damper noise through a block of the start delay: the voice
    /// process runs while the generator waits, so its lift heads for the
    /// damper's and its oscillator turns, the silent plane giving it nothing
    /// to sound. A bounce whose key is let go while it waits (Concert Harp
    /// Bowed) meets the falling damper with its noise already there.
    /// `silent` and `scratch` are scratch buffers of the block's length.
    pub(crate) fn wait_damper_noise(&mut self, silent: &mut [f32], scratch: &mut [f32]) {
        let lift = self.damper_noise_lift();
        if let Some(dn) = self.damper_noise.as_mut() {
            silent.fill(0.);
            dn.render(silent, lift, self.gain * self.noise_gain, scratch);
        }
    }

    /// A block inside the start delay ([`VoiceTemplate::start_delay`]): the
    /// voice process runs while only the generator and the percussion
    /// players wait, so the onset player sounds. Here the planes stay silent
    /// and the onset player's noise buffer joins the second source and the
    /// bus output as in [`Voice::render`]; besides the attack envelope
    /// ([`Voice::skip_silent`], run by the caller for every waiting piece)
    /// nothing else advances. `noise` is scratch.
    pub(crate) fn render_waiting(
        &mut self,
        out: &mut [f32],
        send: &mut [f32],
        planes: &mut [Vec<f32>],
        second: &mut [Vec<f32>],
        noise: &mut [f32],
    ) -> bool {
        let len = out.len();
        let np = self.planes();
        for p in &mut planes[..np] {
            p[..len].fill(0.);
        }
        out.fill(0.);
        noise[..len].fill(0.);
        self.onset_player.render(&mut send[..len], &mut noise[..len]);
        let ns = self.percussion.len().clamp(1, second.len());
        for buf in &mut second[..ns] {
            buf[..len].copy_from_slice(&noise[..len]);
        }
        self.trace_second(&second[..ns], len);
        self.second_channels = ns;
        let (_, k2) = self.quadratic;
        let (_, ws) = self.send_weights;
        for (o, n) in send[..len].iter_mut().zip(&noise[..len]) {
            let m = n * ws;
            *o = m + m * m * k2;
        }
        true
    }
}

/// Multiplies a block by a gain.
#[inline(always)]
fn scale(samples: &mut [f32], gain: f32) {
    for s in samples.iter_mut() {
        *s *= gain;
    }
}

/// The planes' sum, sample by sample.
#[inline]
fn sum_planes(out: &mut [f32], planes: &[Vec<f32>]) {
    for (i, o) in out.iter_mut().enumerate() {
        *o = planes.iter().map(|p| p[i]).sum();
    }
}
