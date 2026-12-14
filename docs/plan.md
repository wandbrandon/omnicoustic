# Plan

Started 2026-11-15, replacing every earlier plan. The old research notes,
plans and oracle tests are gone; what the code still says about the trial
is a guess until a render shows it.

## The goal

The simplest code that sounds like the trial: plain, readable equations,
fast on every platform, and no closer to the trial's bits than hearing
needs.

- **Judged by ear.** A change is good when `scripts/measure/score.py`
  says it sounds no worse against the trial (`docs/audibility-metric.md`).
  Bit identity, word layouts and the trial's order of operations are not
  goals.
- **Equations, not machinery.** Write the formula; let std and the maths
  crates (`fearless_simd`, `realfft`/`rustfft`, `num-complex`, `nalgebra`
  or `faer`) do the arithmetic. Use `f64` where it makes a formula plain or
  stable, `f32` in per-sample loops where speed counts.
- **No hard-coded maths unless needed.** A number is either data (an
  instrument's or a preset's, in `library/`), a physical or perceptual
  constant with a name, or the result of an equation written out. A
  constant that is only "what the trial had" needs a reason to stay.
- **Fast everywhere.** Pure Rust, SIMD through `fearless_simd`, threads
  through rayon; nothing macOS- or arm64-specific. It builds and runs on
  x86-64 and arm64, macOS, Linux and Windows.
- **The trial only for what is clearly audible.** Look into its code only
  when a part scores clearly audible (≥ 5) and the cause isn't plain from
  the renders, and only as far as it explains that difference.
- **UI later.** `crates/editor`, `crates/app` and the plugin's window are
  left as they are for now.

## How every change is checked

1. `cargo test --release --workspace` passes.
2. `python3 scripts/measure/render.py ours` and `score.py --midi full`
   (and `--midi extras` when controllers are touched). Against the
   baseline (`target/measure/baseline.full.json`, the scores when the step
   began): no preset's part goes from below 1 to 1 or more, and no part
   already at 1 or more rises by more than 0.2. A part that falls is
   progress; say which.
3. Render time doesn't get worse (`render.py ours` prints it per preset;
   see step 1 below).
4. Commit with the score summary in the message.

## Steps

### 1. Baseline and guardrails
- Commit the measurement and the wipe.
- Save the current scores as the baseline; `score.py --baseline` compares
  against it and fails a preset part that crosses the rule above.
- Time our renders per preset (real-time factor) in `render.py ours`, on
  one thread and on all, so speed is measured like sound.
- Build and test on Linux x86-64 too (a CI job or a local container), so
  nothing platform-specific creeps in.

### 2. Simplify, crate by crate
In order of size and how much trial machinery each holds: `physics`
(10.8k lines), `prepare` (8.1k), `engine` (11.6k), `effects` (10.3k),
`dsp` (2.6k), `params` (2.7k), then `organ` (18.8k), once it can be
measured against the organ trial (step 5). For each module:

- Restate what it computes as an equation in its doc comment, then make the
  code read as that equation. Remove structure that only mirrored the
  trial: word layouts, four-sample stepping, staged copies, branches for
  states the library never holds.
- Move numbers that describe an instrument into its data; name and derive
  the rest.
- Delete what nothing calls (dead fields such as `key_physics::Prepared`'s
  `shift` and `cents`, the organ modules made public only for the removed
  oracle tests).
- Keep the unit tests that state behaviour (a mode decays at its rate, a
  filter's response); write new ones the same way, not against captured
  trial values.

### 3. Speed
- Profile a dense preset and a light one; put the hot loops (mode banks,
  convolution, effects) on `fearless_simd` and the per-key set-up on rayon
  where it isn't already.
- Keep the per-sample loops in `f32` and the set-up in whichever precision
  reads best.

### 4. The audible differences
Ranked by the 2026-11-15 scores (`docs/audibility-metric.md`), each fixed
from the renders first and the trial's code only if needed:

1. More notes than the polyphony limit. On 2026-11-16 a hook showed the
   trial steals the same voices as ours, except where a stolen voice still
   counted on its key: the trial ends every voice only once it has been
   silent for the silence window (0x10050b094), a faded one included, so a
   voice stolen 40 ms earlier still divides its key's next voice's level
   (U4 Small: the second key-45 voice at 0.03709 / 2 against key 35's
   0.01879). Ours freed a voice the moment its fade ended. With the trial's
   rule the part's median fell from 1.25 to 0.64 (434 presets below 1,
   from 379), and MKI Warm Lead 1's re-strikes from 10.6 to 0.4 (the
   bursts of older voices dropped mid-fade). On 2026-11-17 the rest: the
   trial tests that silence on the voice's buffers after its spatap
   (0x100465c0c, the per-plane diffusion lattice, runs in the voice process
   before the test), whose tail rings on past a fade. Hooked on U4 Small:
   the stolen key-45 voice's level is 2.7e-10 at 41.576 s, but its silence
   count only starts at 41.595 s. Ours tested before the diffusion (and cut
   the tail when it freed the voice). With the test after it, over
   polyphony went from 434 presets below 1 to 675 (median 0.64 to 0.08);
   543 parts better, 18 worse.
   Before that (median 2.9, 319 presets ≥ 5):
   mostly a flaw of the metric's tuning term (fixed 2026-11-15: now median
   1.5, 105 ≥ 5). What is left is near-ties in which voice is stolen (the
   quietest), which flip with small level differences; not chased.
   On 2026-11-17 the Vintage Reeds that overload (W2 BritRock Dyna,
   AmericanPop Soft, ReedTines, AmericanRock Backing: 15–18) got the
   manager's overload guard (0x10027fad0, hooked): after the peak limiter,
   a 64-frame block peaking above 4, or the limiter's meter (its least
   gain over 100 ms) below 0.25, drops the gain to min(gain, 1/(2·peak))
   and ramps it back to 1 over 60 000 samples, the output clamped to ±0.1
   while it is below 1. The limiter now runs per 64-frame block, as the
   trial's, so its meter is read on that grid. BritRock Dyna 17.2 to 0.36,
   AmericanPop Soft to 1.6, ReedTines to 5.0. Left: AmericanRock Backing
   triggers once more than the trial (its meter 0.233 where the trial's is
   0.255, the limiter's input a little hotter), so the clamp outlasts the
   trial's by 0.6 s into the staccato part (8.5 to 18.9 there, its total
   17.7 to 18.9).
   On 2026-11-18 the guard's window: the peak and the meter it tests are
   the loudest sample and the limiter's least meter since the host block
   began, not the 64-frame block's. The manager keeps both (+0x114 the
   peak from 0x1001d55c4, +0x184 the meter's minimum after the effects)
   until the host call's status report takes and clears them
   (0x1005f0bf4, once per host block, 256 frames offline); hooked on W2
   JazzRock General's over-polyphony part, the trial's meter held 0.2318
   two blocks past our limiter's window reset, so ours let the clamp go
   one block early (sample 129 792 where the trial's is 129 856). That
   part alone 6.59 to 0.01; W2 ReedTines 4.88 to 0.08, MKI Roomy 4.68 to
   0.12. And the noise buffer alone makes a mono second source: the
   trial sizes the second source to one channel before every voice
   process (0x10054d650) and adds the buffer to each of its channels
   (0x1000aefa0); the diffusion copies a mono one to every mic
   (0x100465c0c). Ours made one channel per mic, so a released voice's
   level (the steal's measure, the RMS of planes and second source over
   every 17th block, 0x10050bf30) read √2 high once its planes were quiet.
   On 2026-11-19 a free bank's first state: the trial's coefficient
   builder (0x10041905c, the generator's note-on flag set) sets each
   mode's state from its amplitude a and phase φ at the note's first
   build, old = a·sin φ and current = a·sin(φ + ω), the energies a²,
   and after the decays current ·= r, at the r and ω of that build; ours
   took the template's state, its r before the damper's rate and the
   blooming (6·10⁻⁴ off). And the prune forms each mode's energy with the
   decay just built (generator +0x160, the builder's decays), where ours
   took the tuning's undamped one, so the blooming's δ wobbled ±0.05
   around the trial's smooth curve and its release came a block early.
   Hooked on Steel Drum Spacious: key 30 (below its range, extrapolated)
   rang freely from that state in the trial's first block, each mode
   0.5 % off in ours; with both, lone keys null at −63 to −77 dB (−53 to
   −69 before) and a pedalled seven-note cluster at −65 dB (−38), and
   the over-polyphony clip scores 0.30 (3.86). Steel Drum Spacious 4.21
   to 0.35, Cinematic 3.33 to 0.36, MKII Tremolo EP 4.67 to 2.38, C.
   Bechstein DG Felt II 2.67 to 0.52. Four presets got worse, each by a
   steal that flips on a near-tie: Bösendorfer VC Felt II (0.49 to 3.87;
   its third steal, key 45's two voices at 0.022587 against key 43's
   0.011296, the trial's key 45 at 0.022614, ours 0.12 % low where the
   old build was 0.09 % high), Ruckers II Recording (0.21 to 2.12; 0.011266
   against 0.011250), Concert Harp Lyrical (0.33 to 0.82), MKII Sweet n
   Dyna (0.49 to 0.56). On a lone W2 E♭2 the modes now drift less than
   0.01 dB from the trial's by 0.27 s, so W2 JazzRock General's 22nd
   steal (0.2 % apart) is at the level of rounding.
   SK-EX with Strings Pad (17.1 to 0.52): the trial runs its string
   network only when a key sends into it (0x100055428 sets harp +0x10c
   for a nonzero sympathetic, second sympathetic or duplex send;
   0x100120244 runs the network, the damper woosh and the pedal thumps
   on it, the HarpReverb on its own flag +0x10d). The pad layer, at
   Sympathetic and Duplex Resonance 0, has no sends, and the trial's
   layer stays silent under its pedals (it idles 0.5 s after each pedal
   event, hooked at 0x10027fdac); ours played its woosh at −3 dB, which
   kept the layer awake and its phaser's and chorus's LFOs running, so
   every later note's modulation was out of phase (the harmonic pedal
   part alone took the mod-wheel part's null from −58 to −24 dB). The
   woosh is now built only when a key sends.
   The Clavinet D6's re-strikes (12 presets, re-strikes 1.3 to 2.0): a key
   let go and struck again soon after. Hooked on Clavinet D6 Basic, C4
   let go and struck again 5 ms later (0x100297764 and 0x1005ca92c per
   generator): the old voice's damper falls 0.87, 0.73, 0.60, 0.47 and
   then reads 0 from the re-strike (damping 7.2 then 136 /s), though the
   press lifts the key's damper back to 1 for the new voice; and its
   pitch factor goes 1.00022 → 0.92024 at the release and back to exactly
   1.0 at the re-strike (the key down again on a model holding its lift,
   the glide's term gone). Ours put the old voice back on the lifted
   damper and kept it at 0.92 (240 Hz against 260.7). Both hold only on
   the model holding the key's lift (the Clavinet with its pickup mode):
   on W1, the pianos and the other electric pianos the old voice follows
   the key's damper back up (tried on every model first: 652 presets
   worse, the re-strikes, velocity and sustain parts). Clavinet D6 Basic's
   re-strike part alone 1.77 to 0.15, a C4 let go and struck again 50 ms
   later nulls at −80 dB (−23); measured on the full test 628 of 725
   presets below 1 (622), the ten Clavinets better (Roomy 1.71 to 0.78,
   Growl 1.63 to 0.81, Basic 1.37 to 0.90), none worse.
   Pedal sweep (23 presets above 1, the most of any part): every one
   passes the part alone, so it carries something from earlier parts. On
   Steinway B Felt II it is the run before the sweep: B3 (59) let go at
   45.57 s, its damper down, the pedal down 0.5 s later, B3 struck again
   in the sweep's chord 0.05 s after (a two-note clip of just that scored
   11.4). Both voices' dampers are the trial's block for block; the
   difference is the carry: the trial's is exactly 0, ours 8·10⁻⁶, which
   still takes the continued strike's timbre. The carry's damped level is
   the voice's damping ramp (generator +0x948, copied to voice +0x2f24 by
   the voice process 0x10050b094, read by 0x100189474 with L = 0 at
   exactly 1): the ramp climbs after each bank render while the damper's
   time (+0x944) is set (0x1005ca8e8), and the governor's damper update,
   which clears the time once the damper no longer damps, runs only while
   the generator has modes (0x100297764). The B3 its damper had silenced
   (every mode pruned) kept its time under the pedal and climbed on,
   0.947 → 1 by the re-strike; ours cleared it, at 0.95. On Steinway B
   Player the voice still rings, the time is cleared, the ramp stays at
   0.934 and the re-strike carries 9.7·10⁻⁶, as ours did. (Climbing on in
   every case took W1, MKI and U4's re-strikes to 1.6–1.9 and 28
   Steinway B, D and YC5 presets' sweeps worse.) The clip 11.4 to 0.01,
   Steinway B Felt II 4.41 to 0.19, Felt I 2.69 to 0.12, NY Steinway
   Model D 1.93 to 0.09.
   The Ruckers' buff stop (L8' + U8' + 4' 6.92, U8' 4.17, U8' + 4' 4.06,
   all in the pedal sweep): the harmonic pedal's input is the buff stop
   there, and only U8' follows it. A note under the buff alone null at
   −22 dB on every preset with U8' and another register, but at −59 dB on
   U8' alone. Hooked (0x100297764 per generator) on L8' + U8': the U8'
   voice, 132 samples behind L8' by its jack, reads lift 1 for its first
   two blocks and the buff's 0.95 after; it keeps its damper noise, where
   U8' alone, buffed at the strike, loses it. Ours dropped the noise of
   every voice buffed before it rendered; now only of one its register's
   jack did not delay. The sweep part alone on L8' + U8' + 4' 2.67 to
   0.14; measured on the full test 634 of 725 presets below 1 (633),
   L8' + U8' + 4' 6.92 to 1.54, U8' + 4' 4.06 to 0.50, U8' 4.17 to 1.34,
   none worse.
   The harps' and Frenzel's re-strikes (Concert Harp a la piano 3.87,
   Dreamy 3.27, Frenzel Close Mic 1.94): a voice ended too early, so a
   later strike had no voice to carry from. The voice process
   (0x10050b094) ends a voice that is not fading only once its second
   source is retired (+0x2ec4): the players' own output, before any gain,
   silent at −110 dB for the window (+0x2ea0 against +0x2e9c, 960
   samples) with the first player a third into its sample (+0x1c5), or
   the second source's damper fade (+0xc9c) 90 dB down (its gain +0xca8
   under +0xcb0). Hooked on Concert Harp a la piano A3: the planes silent
   from age 32 256, the players from 40 640, the source retired and the
   voice ended 960 samples later; ours, judging the players after their
   gain and ending at the planes' silence once the first player was past
   its third, ended it at 0.54 s. Once retired the source stays silent.
   (Keeping voices while their bank had modes, read off the same routine,
   put the Electras 9 to 11 worse: that test applies only with the drop
   switch +0x173a set, and goes with the drop's own.) Measured on the full
   test 642 of 725 presets below 1 (634), a la piano 3.87 to 0.31, Dreamy
   3.27 to 0.27, Bösendorfer VC Mono 2.79 to 0.16, Frenzel Close Mic 1.94
   to 0.27, none worse.
   The bowed presets' re-strikes (Vibraphone V-M Bowed 1.42, U4 Bowed
   3.36): six 0.12 s C4 notes on V-M Bowed nulled at −75 dB until the
   fifth note's bounce, then the bounce of the fourth rang on in ours and
   faded in the trial (per-voice levels, hooked at 0x10050bf30). The per-
   key cap (6 on the vibraphone) gives up a voice at each strike past it,
   and the trial walks the key's voices from the newest (0x100189474,
   the list from the new voice's +0x30e8): past the cap with only fading
   or young voices behind it, it gives up the newest stealable one. Ours
   walked oldest first and stopped on an already fading voice, so nothing
   new faded. The clip 1.41 to 0.00 (V-B Bowed 0.91 to 0.00); measured on
   the full test 644 of 725 presets below 1 (642), U4 Bowed 3.36 to 2.00,
   Steel Drum dampers 1.54 to 0.33, V-M Bowed 1.42 to 0.57, none worse.
   The MKII's long holds (Paddy 3.14, Tremolo EP 2.38, Dogs EP 2.07, New
   Age Dreams 2.00, Stage EP 1.54): a soft D4 or E4 alone (v45) drifts
   from the trial within 2 s, its two lowest modes (292.1 and 294.3 Hz on
   D4) beating 2 Hz apart. The bank was the trial's bit for bit, but one
   mode's cosine took one more ulp step in the trial at block 68, where
   the strike glide runs out. The governor (0x100297764) writes the
   factor (+0x780) every block, the vibrato's alone once the glide's
   term is below 1e-5, and asks for a retune only on a block whose
   damping update changed something: D4 blooms, so it asks every block
   until age 4928 and its modes take factor 1 at the run-out; C4 does not
   bloom and keeps 1.0000101 (hooked: the governor's return per block).
   Ours kept the glide's last factor in both. Now the block's factor is
   kept and a changing damping update retunes to it. The part alone
   MKII Paddy 2.67 to 0.03; measured on the full test 649 of 725 presets
   below 1 (645), Paddy 3.14 to 0.91, New Age Dreams 2.00 to 0.15, Stage
   EP 1.54 to 0.09, Dogs EP 2.07 to 0.64, W1 You're my best friend 1.40
   to 0.27. MKII Jazzrocker 0.35 to 2.49: a steal in the over-polyphony
   part flips on a 0.01 % tie (key 35 at 0.0043460 against key 45 at
   0.0043465; the trial's key 35 is at 0.0042759), and there the old
   low voices' levels are already off by percents (key 24 0.00125
   against 0.00079), which is the part's own open problem.
   The Clavinet D6's soft-pedal part (Stage 2.90, BD 1.59, Dirty 1.58):
   the D6 maps that pedal to its buff stop (the mute). A C4 struck under
   the buff nulled at −10 dB, levels equal, phases growing with the
   harmonic. The trial's bank had no strike glide (261.48 Hz from the
   first block), ours glided from 263.33 as without the buff. On the model
   holding the key's lift, with the key down or the buff on and the
   damper engaged, the governor (0x100297764) leaves the factor at the
   vibrato's and the glide paused; ours ran the glide on. The part alone
   Stage 2.74 to 0.15, BD 1.52 to 0.02; measured on the full test 652 of
   725 presets below 1 (649), eleven Clavinets better (Stage 2.90 to 1.24,
   BD 1.59 to 0.27, Dirty 1.58 to 0.28), none worse.
   Steel Drum Bowed's long holds (4.55): every key of the five-note chord
   alone matched, the chord did not. Its bounces fill the polyphony, the
   steals were the trial's one for one up to 1.59 s, where the trial
   stole three times more: it still had voices ours had ended. The
   chord's first voices, given up to the per-key cap at the same ages as
   the trial's, ended 2000 to 2300 samples early. The fade a note gives
   itself takes the reference row's slowest damping off its 90 dB (x =
   90 − 8.6858892·t·a): the note-on stage (0x1004f48dc) sets a, voice
   +0xc84, from 0x100552ae8, the smallest damping among that row's
   components, at least 1 (hooked on the chord: C4 2.38874, G3 2.19428,
   E1 1.03635; t is at most 1 s). Ours took a = 1. The chord 6.11 to 0.05;
   measured on the full test 658 of 725 presets below 1 (652), Steel Drum
   Bowed 4.55 to 0.56, Spacedrum dampers hand played 2.13 to 0.21, dreamy
   hand played 1.42 to 0.17, Marimba Original 1.22 to 0.03, none worse.
   The Tank Drum's sostenuto part (thin metal 1.39, dreamy II 1.10): the
   Tank Drum maps CC66 to the buff stop, and only its blooming presets
   failed. The governor (0x100297764) writes the blooming B = envelope·
   (1 − x), x the voice's buff mark (+0x8d8, from +0x2ed4); the note-on
   build comes before its first step and carries the envelope's start
   (hooked at the coefficient builder 0x10041905c: a C5 struck under the
   buff builds with B = 1, δ = 0, then B = 0). Ours took B = 0 from the
   build. A C5 under the buff 1.52 to 0.01; measured on the full test 661
   of 725 presets below 1 (658), thin metal dampers 1.39 to 0.03, dreamy
   II 1.10 to 0.05, the Spacedrum and Hand Pan mallet presets 0.3–0.6 to
   under 0.13, none worse.
   The Wah presets (W1 Wah 1.71, Clavinet D6 Auto-Wah 1.81, W2 Wah 1.25):
   a lone note nulled at −20 to −30 dB on all three, whatever its start
   time. The effect is the trial's (0x10019b9d8, glide counts through
   fcvtpu as ours), but its LFO rate ramp starts at 1 Hz and glides to the
   preset's rate over 10 blocks (+0x13c reads 1.0, 1.1, … 2.0); ours
   started at 0, 0.007 of a cycle behind. The lone notes −78 to −82 dB;
   measured on the full test 667 of 725 presets below 1 (661), W1 Wah
   1.71 to 0.09, W2 Wah 1.25 to 0.05, Auto-Wah 1.81 to 0.26, none worse.
   Concert Harp Bowed's pitch-bend part (3.93): a bounce set up under a
   −200 cent bend that was let go in the next block. The trial's
   generator counts from its engine block's start and its governor
   (0x100297764) runs through the start delay: hooked, the bounce's
   factor reads 0.8956, 0.9048, 0.9268, … 0.9831 over its 448 waiting
   samples and 0.98876 at the first sounding one, the smoother starting
   where its first run (after that block's events) leaves it; an MKII
   Bowed bounce whose own block holds a +100 cent bend starts at +100.
   Ours stepped the smoother only once the voice sounded, so the bounce
   took the new target at once. Now the portamento and the smoother step
   at each waiting block (the strike glide and the retune stay with the
   first sounding run, whose damper the glide's release reads); the
   bounce's factors are the trial's to 10⁻⁶. The part 3.93 to 1.69;
   measured on the full test 667 of 725 presets below 1, Concert Harp
   Bowed 4.27 to 2.61, none worse.
   A voice's damper through its start, 2026-11-20 (Concert Harp Bowed's
   keyboard part, 0.60 alone: keys 21 and 24 together diverged at key
   24's note-off, each alone matched). Its last bounce waits 496 samples
   to sound and the key is let go in the wait. Hooked at the governor
   (0x100297764), the trial runs the voice's damper from count 0: lift
   0.8685, 0.7371, 0.6056, rate and time from it, and the ramp 0.00024,
   0.00048, 0.00072 by the time it sounds. The voice process runs too, so
   its damper noise heads for the falling lift and its oscillator turns
   while the generator is silent. Ours did both only once the voice
   sounded. Now the waiting governor runs step the damper's rate and ramp,
   the manager reads the damped level as it climbs, and the damper noise
   runs on a silent plane. A struck voice takes its key's damper only once
   its jack delay and a quarter more have passed (0x1001de258: countdown
   +0x2f94 = +0x134 + +0x134/4, set at the strike, 0x10011a078), and
   +0x134 is the register's jack plus the hammer's flight: a Blüthner
   Felt I C2 at velocity 1 (flight 5645) reads lift 1 through its wait
   while the key's damper climbs from 0, where the first version ramped
   it up (velocity part 0.01 to 2.12); a bounce has no jack and follows
   its key at once. The note-off's release starter reads the same field.
   Bounces also take the note-on event's value as it is: the entry copies
   the event (0x100591bd4), velocity / 128, and the strike posts its value
   back unfloored (a Ruckers L8' Bowed C2 at velocity 2 bounced at 0.4,
   which ours floored to 1: 2.79 to 0.00; strike values now the trial's to
   seven digits). Measured on the full test, 675 of 725 presets below 1
   (673), Concert Harp Bowed 2.61 to 1.05, Ruckers L8' + U8' + 4' 1.54 to
   0.42, U8' 1.35 to 0.64, U4 Bowed 2.00 to 1.75, none worse.
   Two more strike rules, 2026-11-20, both found where a part matched
   alone but not after the keyboard part. The Velocity Offset bends the
   response's output, not its input: the note-on posts the response
   (0x1004256b8) and the strike routine (0x10066697c) adds 0.3·offset·
   sin(π·v) to it. Hooked on K2 Sweet, a C6 at velocity 1 whose dithered
   input 0.01514 lies in the K2 model curve's dead zone (0 up to 0.02)
   strikes at 0, where ours, offset first, moved it to 0.0157, past table
   point 2, struck at 6.7e-5, and the next note carried from that. And a
   voice's silence counts through its start delay, the voice process
   running: a voice nothing holds ends in the wait. Hooked on U4 Bowed, a
   bounce the curve maps to 0 ended within 1088 samples of its strike,
   inside its 2912-sample wait, while ours lived on its players and its
   armed release, and the next strike carried from it. A bounce, which no
   key press waits on, is held neither by a release waiting for the
   note-off nor by players it plays at no level; a key's strike at 0 is
   held by both (the SK-EX Bass & Piano split's C2 at velocity 1 lives on;
   ending it broke the next strike's carry). Measured on the full test,
   676 of 725 presets below 1 (675), U4 Bowed 1.75 to 1.10, K2 Sweet 1.01
   to 0.44, K2 a la Flanagan 0.56 to 0.25, none worse; no part worse.
   Muted voices, 2026-11-20 (H. Ruckers II L8': its velocity part 1.51 in
   the full test, each part alone 0.00): the keyboard part leaves every
   register off, so the ladder sounds only its key releases. They start as
   the trial's (hooked at the blend 0x1003a5ee0: value 0.99219, offset 0,
   sensitivity 1, count 9600, one slice of 44 608 samples from 1286), and
   the trial plays every one to its end (0x1002d1fe8: a C2's release 41 000
   samples in while three newer ones play). Ours killed the older voice at
   each note-off by the damper's 1.5× rule, faded its release with it, and
   once it was fading ended it on its strings' silence. A muted voice
   plays nothing, so the rule weighs it at 0 and kills none, and its
   silence counts its second source, the release among it. (Fading the
   noise buffer apart, which fixed this too, broke 99 presets: the
   trial's fader before the noise joins, +0xc9c, is the damper-time second
   fade; the kill fade, +0xc80, takes the noise.) Measured on the full
   test, 678 of 725 presets below 1 (676), Ruckers L8' Bowed 3.27 to 0.32,
   Player 0.99 to 0.19, L8' 1.51 to 0.97, none worse; 21 parts better,
   none worse. Left on L8' Bowed (0.19 joined): the string cap fades a muted
   voice at a later strike.
   The bend wheel, 2026-11-20 (the MPE part of Celesta Mute 2, both G.
   Giusti, J. Dohnal Binaural and SK-EX New Age, 1.1–1.2): the trial
   settled a bend 0.01–0.05 cents past ours (25.02 for 1024, −24.97 for
   −1024), drifting a held bend's phase about 1° a second. The value comes
   through the MIDI mapping (0x1002771f0): x = v/16383, x within 10⁻⁴ of ½
   taken as ½, onto the bend parameter's u = ½ + (R/P)(x − ½), the
   parameter spanning P = ±4800 cents and the mapping R = ±200. The setter
   (0x100131234 → 0x1007985f0, step δ = (R/P)·2/16383) takes the cents of
   δ·(⌊u/δ⌉ − ½) and a step above, and 0x100118f40 settles on the simplest
   decimal between them (to 10⁻⁶ cents, the low end closed, the coarsest of
   10ᵏ, 10ᵏ/2, 10ᵏ/10, … with a multiple inside). Hooked over all 16384
   values at the dispatcher, the port gives every one. Measured on the full
   test, 685 of 725 presets below 1 (678), Xylophone Bowed 1.65 to 0.06, I.
   Besendorfer Close Mic 1.50 to 0.26, SK-EX New Age 1.24 to 0.06, G.
   Giusti Binaural 1.14 to 0.11, Equal temp 1.13 to 0.15, J. Dohnal
   Binaural 1.13 to 0.24; 341 presets better, none worse; 2133 parts
   better, two worse and below 1 (Triple Harp Binaural's pitch bend 0.42
   to 0.56, Pianet N Metalizer's tail 0.62 to 0.67).
   The harp reverb's pedal measure, 2026-11-20 (S. Erard 440 and
   Recording's pedal sweep, 1.3 and 1.2): a C3 let go under the harmonic
   pedal at half rang out with its 129 Hz drifting. Taken apart (ours with
   the network and the harp reverb each switched off), the residual
   followed our harp reverb (correlation 0.88–0.97), the trial's decaying
   slower: its feedback gain held 0.2766 under the pedal where ours held
   0.2557. The measure (0x100757b24) averages max(floor, value) over the
   network's damper records, one per playable key: 88 on the S. Erard,
   the eight demo-muted keys among them, which have no strings and so no
   modes (25/88 = 0.28409 before the pedal, 57/88 under it, the trial's
   gains exactly); ours averaged the 80 strings. The measure now runs over
   the playable keys (`HarpReverbSetup::measured_keys`), a key without
   strings taking its damper's value, or under the diatonic driver the
   driver's value over the records (`diatonic_value`: the muted keys are
   black keys, which the Diatonic harps' driver damps and flags). The
   Erard's half harmonic pedal, full pedal and half sustain clips go to
   −70 dB. Measured on the full test, 687 of 725 presets below 1 (685),
   S. Erard 440 1.30 to 0.03, Recording 1.22 to 0.05, S. Erard 0.86 to
   0.02; 134 presets better, one worse and below 1 (MKII Piano Bass Gritty
   0.30 to 0.42); 1113 parts better, three worse and below 0.5.
   The idle's awake time on the 64-frame grid, 2026-11-20 (Pianet N
   Metalizer 2.00, Basic 1.41, every part after the pause before the
   sostenuto): hooked at the manager (0x10027fad0, once per 64-frame
   block), the dispatcher sets +0xf14 to 0.5 s in the event's block, the
   manager takes 64/rate off it at each later block and idles from the
   first block it finds it spent: a pedal in the block at 1552256, idle
   from 1576320, 1 + ⌈0.5·rate/64⌉ = 376 blocks on. Ours set its 0.5 s at
   the host block (256 frames) holding the event and counted it down per
   host block, so it idled 128 frames early and the flanger's and
   chorus's LFOs stopped and resumed at another phase. The engine now
   keeps the first frame it may idle at (`awake_frames`) and starts the
   idle on that block inside a host block. Measured on the full test, 689
   of 725 presets below 1 (687), Pianet N Metalizer 2.00 to 0.01, Basic
   1.41 to 0.02, Pianet T Bamboo 0.91 to 0.01; 16 presets better, none
   worse; 223 parts better, none worse.
   A voice's silence plane by plane, 2026-11-21 (B. VC Bass & Piano
   split's pedal sweep 1.14): after the sweep the trial held an undamped
   A6 (key 93, above the last damper) at −100 dB until 48.65 s, where ours
   ended it at 48.1 s with five modes still in its bank. Hooked in the
   voice process (0x10050b094, at its tests 0x10050c184 and 0x10050c19c):
   it tests each plane's bus on its own against the threshold
   (0x100014994 over its channels), and a lone A6's three planes stayed at
   6.5e-6 at 3.5 s where their sum, which ours tested, fell under 3.16e-6
   at 3.4 s (the strings partly cancel). Ours now tests every plane
   (`Voice::planes_silent`); the lone A6 goes from 1.85 to 0.00. Measured
   on the full test, 692 of 725 presets below 1 (689), C. Bechstein
   Neidhardt III 2.50 to 0.15 and B. VC Player 1.43 to 0.04 (both counted
   as steal ties before: a voice the trial kept changed the steals), VC
   Bass & Piano split 1.14 to 0.09; 19 presets better, one worse and below
   1 (YC5 Felt I 0.06 to 0.28, its re-strikes); 29 parts better, one worse.
   The plane transfer through the hammer's flight, 2026-11-22 (Grotrian
   Felt II's velocity part 1.57): soft notes on every model with a plane
   transfer (the Grotrian, Steingraeber, Model B, Steinway Square and the
   historical pianos) nulled at −22 to −35 dB, the error at the
   fundamental and of about the same size at every velocity. Hooked in the
   voice process before and after the transfer (0x10050b6ac, 0x10050b840)
   on a C6 at velocity 4: the trial's planes 1 and 2 kept 22 % at the
   first sounding sample, a gain of 0.785, which is the transfer's fall
   over 4204 samples, 65 blocks of the hammer's flight and 44 samples into
   the next (struck 50 samples into its block: 4206 and 50). Its voice
   process runs the transfer through the wait on planes still silent, from
   the note-on's 64-sample block; ours started the gain at 1 on the first
   sounding sample. Ours now catches the transfer up there
   (`PlaneTransfer::skip`, by the same count the rattle's lead takes); the
   C6 at velocity 4 goes from 0.91 to 0.01 on the Grotrian and from
   0.67–0.85 to 0.00 on the others. Measured on the full test, 693 of 725
   presets below 1 (692), Grotrian Felt II 1.57 to 0.03, J. Weimes Felt
   0.95 to 0.05, Ph. Schmidt Square Felt 0.60 to 0.01; 51 presets better,
   none worse.
   The upright's ray centre, 2026-11-22 (U4 Club's right ear, sustain
   part 1.19): taken stage by stage on a lone C4 (the FinalMixer input
   0x10056a2a0, the effect chain 0x100280250, the soundboard convolver's
   input 0x1002bfc2c and the McMixer writes 0x100297f0c), mic 1 was off
   from the convolver's input on, in string group 0 by one whole sample:
   that group takes the harp output, which the trial routes to both mics
   with delay 0 and ours rounded up from 4.5e-6 samples to 1. Hooked at the
   rays' base delay (0x100591320), the trial's geometry has the plate
   height with the wall offset (0.1 + the 1 mm minimum) but the centre
   with the wall distance alone (0.85), where ours raised both by the
   offset; from 0.85 the two mics, level with the centre and either side
   of it, get the same base delay to the bit. Ours now raises the centre
   (and the mean mic distance's) by the wall distance. U4 Club's C4 goes
   from −49.7 to −74.1 dB in the right ear. Measured on the full test, 694
   of 725 presets below 1 (693), U4 Club 1.27 to 0.01, U4 à la Monk 0.60
   to 0.01; 2 presets better, none worse.
   The pedal woosh at rest, 2026-11-22: a harp's sustain response maps the
   pedal at rest to 1, so ours, starting the press direction from 0, fired
   a press woosh in the second block (about −110 dB in the Triple Harp's
   mics before its first note, where the trial's are exactly 0). Both
   directions now start at rest at the input they will read when the bank
   is installed (`WooshState::at_rest`); no score moves.
   Open, checked 2026-11-19 and 2026-11-20 and not yet found:
   - Triple Harp Binaural (keyboard 3.0): the right ear off by small
     per-partial phases; its soundboard impulses (−92/−98 dB), diffusion
     lattices and seeds, and harp routes are the trial's. Narrowed
     2026-11-20 on a lone C4 and C5: the part is the harp output's direct
     share (the network through the ultra lattice, −4 to −14 dB of each
     ear). In the left ear it is exact; in the right it matches the
     trial's residual best moved 1.7–2 samples earlier (correlation
     0.9995, the ear −30 to −42 dB). The right ear's harp delay is 0
     already, and taking each ear's own mic gain for the lattice's length
     (1.36 and 1.93, where both take the smaller) would break the Celtic
     Harp Binaural, which matches with the smaller. Hooked 2026-11-20 at
     the design call (0x100056394, after it 0x100056398): the trial gives
     both ears the same scale (0.029367 s, gain 1.3621; the Celtic Harp
     0.023506 s, gain 1.7017) and the very pairs and latencies ours builds
     (908 and 1322 samples). So the lattice is the trial's. Fitted against
     our direct share, the trial's right ear is not a delay: the transfer
     moves from band to band (+7° at 300–600 Hz, −5° at 1.2–2.5 kHz, +62°
     at 5–10 kHz), and the best advance, 1.6 samples, only takes the ear
     from −34 to −43 dB. What follows the lattice in the right ear is
     still to find. Taken stage by stage 2026-11-22 on a lone C4 (as for U4
     Club): the soundboard convolver's input is the trial's in both ears
     (−62 dB; the second convolver call each block is the room's), and the
     mic buffer the soundboard adds into (hooked around 0x1002bfc2c) is the
     trial's in the left ear (−75 dB) and −24 dB off in the right. Of its two
     parts, the harp reverb through the harp mixer and the diffused direct
     share, the direct share fits best one sample earlier (−39 dB) and the
     rest moves by band. Our right-ear lattice (latency 1323, its first pair
     (0, 1323)) reproduces itself exactly in a float simulation, and no
     other ring size or read point fits the trial better.
   - C. Bechstein (long holds 1.47): a lone E1 at velocity 110 (1.25)
     has partial 22, 935.2 Hz, about 3 mHz off the trial's, its phase
     drifting 1° a second, while its other partials match; one string,
     so no coupled-string tie; the Werckmeister III preset's E1 matches.
     Checked 2026-11-20 (stage-4 hook, 0x10041905c / 0x100348980, against
     our voice for the same seed and input): the note-on table is the
     trial's (mode 21 at 935.248 Hz, its damping) and so is the built
     feedback pair, to the bit. One unit in the last place of that mode's
     2·r·cos ω is 3.7 mHz, so the drift is a last-bit difference that
     builds up later in the note; left as rounding.
   - The over-polyphony steals hang on 0.01–0.02 % level ties; leaving
     those was decided (bit-identical coupling loops not pursued).
     Rechecked 2026-11-21 with the part cut out alone (and no all notes
     off at its end): B. VC Felt II, W2 JazzRock General, MKII Jazzrocker,
     Ruckers II Recording, C. Bechstein Close Mic, MKII Tremolo EP and
     Electra Overdrive Lead 2 match alone (0.01–0.04), so their steals
     flip on state from earlier parts. MKII FM alike does not (4.59
     alone): its first ten steals are the trial's (steal hook,
     0x1001d5f58 / 0x1001d60c8), the eleventh takes key 58 where the
     trial takes key 33, whose level ours reads 0.00135 and the trial
     0.000892. The level is one 64-sample block's RMS every 17 blocks
     (0x10050bf30), the same blocks in both and the second source's share
     exact; key 33's diffused signal is about −45 dB off throughout and
     the level falls at a beat minimum, where that becomes +50 %. Hooked
     2026-11-22 on a lone A1 at velocity 80 (0x10050b6ac): the raw bank
     output is the trial's to −61 to −83 dB in the first blocks and drifts
     after (−33 dB at 0.17 s, −8 dB at a beat minimum at 0.34 s), all of it
     on the fundamental near 55 Hz, a few mHz off; at 55 Hz one unit in the
     last place of a mode's 2·r·cos ω is about 60 mHz, so this is the
     Bechstein E1's last-bit class (left for the user's word on bit-level
     work). The second source reaches its bus at 0.990 of ours, a plain gain
     (−46.5 dB after it). W2
     RockPop Wet's staccato part (3.16) is that tie ringing on: the part
     alone nulls at −83 dB (0.00).
   - Ant. Petrof Intimate's and Celesta Mute 2's staccato parts (1.33,
     1.38) are an over-polyphony steal at 41.6 s going another way, heard
     through the part's lead-in; the part itself nulls at −74 to −84 dB.
   - Carried in from earlier parts, 2026-11-20: each of these parts alone
     is below 1 (B. VC Bass & Piano split pedal sweep 0.05, Ant. Petrof
     Intimate and Celesta Mute 2 staccato 0.01, U4 Bowed bend range 0.33, I.
     Besendorfer Close Mic bend range 0.39, Concert Harp Bowed mod wheel
     0.40), and starting the clip up to 15 parts earlier does not bring the
     full test's score back (block grid and random draws differ from the
     full run). The bowed models amplify small differences through the
     bow's friction. Cutting a clip with a chord's note-ons and the all
     notes off (CC 123) at the same instant shows that the trial silences
     the chord where ours lets it ring (U4 Club 34 on such a clip); the
     test never does this.
   The C. Bechstein 1899's velocity part (six presets 1.1 to 2.4) and the
   K2 and HB Steinway D keyboard part (HB Cinematic 1.28, K2 Player Clean
   1.07, eight K2 presets 0.6–0.9) were one tie. A lone C2 at v127 (Under
   Lid 2.37) and K2 Player Clean's lone key 33 (2.73, K2 Basic 0.01) each
   had one line off (3.29 and 3.215 kHz, about −3 dB and out of phase),
   not the network's: a row of the strike's table whose two strings have
   equal damping, which the coupled-string solver orders by damping and
   frequency·10⁻¹⁶, so by the last bits the root finder leaves. Ours found
   the roots by the Aberth–Ehrlich iteration (6a2057c), the trial as the
   companion matrix's eigenvalues by GMM++'s implicit QR; faer's
   eigenvalues order them wrongly too. The trial's QR is back in
   `dsp::numeric::polynomial`, written with plain complex products and
   |z| (that much suffices): the lone C2 and key 33 0.01; measured on the
   full test 673 of 725 presets below 1 (667), Bechstein Under Lid 2.39 to
   0.20, Recording 1.37 to 0.35, Binaural 1.32 to 0.34, K2 Mono Compatible
   0.90 to 0.13, HB Cinematic 1.28 to 0.53, K2 Player Clean 1.07 to 0.47,
   20 better, none worse.
   W2 Bowed (12.9, the last preset at 5 or more): its 516 bounces were
   the trial's, but at the key-pressure note's release (61.055 s) and
   60 ms after it the trial had a click ours lacked. A bounce of that key
   struck in the note-off's block, before it, in both (hooked,
   0x100189474 then 0x100007c54). The note-off (0x10000774c) walks the
   key's voices from the newest and starts the release of the first whose
   age (+0x6c) has reached +0x134, which is the strike's jack delay (0 on
   every bounce, 135 on the Ruckers' U8'); the bounce's remainder goes to
   the generator's delay (+0x30ac) instead. Ours compared the age with
   the whole start delay, the bounce's 40 samples included, skipped the
   new voice and found the older ones' players stopped by its strike.
   Measured on the full test 645 of 725 presets below 1 (644), W2 Bowed
   12.88 to 0.85, none worse; none left at 5 or more.
2. Sustain pedal (median 1.3, 134 ≥ 5): the dampers on pedal-up, the half
   pedal, catching a tail on re-pedal. Partly done on 2026-11-15: the
   pedal's thump at the end of its travel (`physics::lifecycle::PedalTravel`,
   played by the damper woosh) took the presets at 5 or more from 134 to 70.
   Left: thump levels within about ±3 dB (the strings' response to it), and
   the Steinway B and Felt presets, slightly worse with it. The half pedal:
   the trial reads CC 64 as exactly 0.5 (hooked at its response lookup
   0x1004256b8: damper 0.4077 = table[64] on SK-EX Player, ours 0.4129 at
   64/127), and other values as v/127 rounded to 0.005 (1 → 0.01, 63 →
   0.495, 65 → 0.51, 126 → 0.99); where it converts them is not found yet.
   On 2026-11-17 ours takes the trial's values: hooked on all 128 bytes at
   its event handler (0x10000774c), every pedal controller (CC 64, 66, 67,
   69) arrives on the same 0.005 grid, 64 exactly half, no rounding of
   v/127 alone matching it, so the 128 values are data
   (`engine::PEDAL_VALUES`). The sustain-pedal part went from 293 presets
   below 1 to 583 (median 1.11 to 0.50). Later on 2026-11-17 two more,
   which took it to 718 below 1 (median 0.17), no part of any preset
   rising. The synthesised woosh's level follows the count of damped keys,
   and the trial counts the keys the preset plays (the Keyboard Range
   switch included), where ours counted the model grid: a pedal alone was
   1.38 dB too loud on K2 Basic (71 keys up to its last damper, ours 83:
   20·log10(83/71) = 1.36), −0.38 on Grotrian Prelude (68 against 71) and
   −0.14 on Steinway B. And the pedal's thump: the dispatcher (0x10000774c)
   hands the travel the event's own time, and the thump player
   (0x1000f4600, hooked: it starts every request one manager block on)
   plays it from the event's 64-frame block, where ours started it at the
   host block, up to three blocks early (K2 Basic's re-press 0.15 s after
   a pedal-up: 192 samples early). Pedal-only renders now match the trial
   to −38 dB. Then the sampled woosh (hooked on U4 Small, a stepped
   sustain): it reads the sustain after its response lookup (0x1004256b8,
   the value the dispatcher stores, so on the U4 0.5 reaches it as 0.557
   and 0.125 as 0), where ours read the raw pedal, which started its fade
   one step late; and a two-channel sample into stereo fades a step every
   two frames (the player 0x100415f80 gives frames 4i…4i+3 the gains
   g·s^2i·(1, s, 1, s)), half the factor's rate, where ours stepped every
   frame. The U4 presets' pedal sweep went from 1.1–2.6 to about 0.1, and
   J. Dohnal's sustain part from 3.3 to 0.2 (its re-pedal tail was the
   same fade).
   The half pedal on the Vintage Reeds, 2026-11-18: a dozen of their
   presets failed the sustain part (1.4–4.2), the five looked at around
   31 s, at a C3 struck and released under CC 64 = 64. Alone it reproduces
   on W2 Rock wet
   (3.68): its fundamental 4 dB lower in ours 0.7 s after the release,
   while with the pedal up or fully down it matches. Hooked: the voice's
   bank is the trial's through the note (governor 0x100297764: rate
   3.2005, coupling 1.3286, the blooming value and its δ to four digits,
   the energy within 1.4 %), and so is its first plane at the string
   equalizer (0x1008aa4f0); the string network's input matches too
   (0x100120244, correlation 0.99998), its floor (0.9214 at lift 0.557)
   and the key's damper values, but its output is up to 1.6 dB low at
   130.8 Hz, which the voice's own sound nearly cancels there (without
   the network ours moves 6 dB). The coefficient update (0x10024aadc) has
   126 of its 1,868 modes at another rate under that floor: the two
   strings of keys 21–29, whose damped rate was up to 1.62 times the
   trial's (key 21, a semitone's ratio less per key up to key 30, where
   they meet). The network's damped rate is 90 dB over the key's damping
   time, and the trial takes the record's (+0xfac: at least two periods
   of the fundamental, 0x10080672c), which on the reeds' short dampers
   (0.045 s) is the floor below F♯1; ours gave the network the time
   before its floor. Their partials (C1's fourth, F1's third) ring under
   the C3 only while the pedal holds the floor up. A preset's Damping
   Duration shortens the time further (0.03 on W2 JazzRock General: 5 ms,
   so every key below G4 is at the floor). The Pianets (15 and 30 ms) and
   the MKI's four lowest keys are under it too. With the record's time
   (one value now for the voices, the damper drop and the network) the
   note matches (3.68 to 0.23). Measured on the full test: 576 of 725
   presets below 1 (570 before), 26 better and one worse; W2 JazzRock
   General 4.40 to 0.39, Rock wet 3.20 to 0.45, JazzRock Warm 2.55 to
   0.38, AmericanRock Trem 2.35 to 0.32, 60s Pop Soft 1.93 to 0.48. The
   one worse is Pianet N Basic (0.48 to 1.41, every part from the
   sostenuto on): its tail before that part now sits within 0.1 dB of the
   trial's where it falls through the idle threshold (1e-6, peaks
   wavering around it), and ours takes the last block above it 512
   samples after the trial's, so its effects resume at another phase.
   Pianet N Mono, the same knife edge, went the other way (1.05 to 0.18).
   On 2026-11-16 the Clavinet D6's sustain became a switch, as in the
   trial: its damper update (0x1001b2c50) reads the sustain on/off when the
   pedal settings' byte +0x18 is set (copied from the model in 0x100055428;
   read at run time on all 52 instruments, set on the Clavinet alone), and
   then returns lift 1 for every key, struck or not (0x100904138 runs it on
   all keys and hands the lifts to the string network). The Clavinet's
   sustain pedal went from 20–27 to 0.1–1.2 on all 13 presets
   (`dampers.on_off_sustain` in the library). The same day the Shigeru Kawai
   SK-EX and the YC5 got their pedal thumps. Their models give no thump
   recipes, but their sample tables record the thumps as chunk types 15 and
   16, which the importer used to drop (hooked: the thump player 0x1000f462c
   plays them). They are now the library's `PressThump` / `ReleaseThump`
   samples, and the woosh plays a recording where the recipes are empty.
   The pedal sweep, 2026-11-17: the glissando pedal is a switch, down from
   controller value 64 (hooked on the Triple Harp: the dispatcher receives
   0 for 63 and 1 for 64, while the pinch harmonic and buff stop come
   through continuous); ours took it as half a glissando at 64 (Triple Harp
   Steel 8.5 to 0.55, Celtic Harp Sweet 6.2 to 0.96, 25 of 28 harp presets
   below 1). The bowed presets, 2026-11-18: past its free strikes a bounce
   goes on only while its key is held or caught, and the catch is the
   sostenuto's, not the sustain's (the bounce list 0x1004e61b4 takes the
   pedal state's +0xd8 or +0xdc above 0.5; hooked on U4 Bowed, +0xd8 is
   CC 66 and the sustain, +0xe0, leaves it). Ours caught on the sustain,
   so a chord under the sostenuto stopped bouncing, and the bounce draws
   drifted from there on. A/B on the 10 bowed presets: Xylophone Bowed
   50.1 to 1.6, NY Steinway D 16.3 to 0.7, Vibraphone V-B 15.2 to 1.6, V-M
   16.0 to 1.4, MKII 13.0 to 2.2, Steel Drum 17.1 to 4.6, Ruckers L8' 12.6
   to 3.3, U4 18.2 to 11.3, W2 16.6 to 12.7; Concert Harp Bowed 10.8 to
   16.1 (it parts from the trial from the velocity part on, before any
   pedal: at 8.5 s, the C2 ladder's loudest notes; the ladder alone, or
   two loud C2 strikes, match to 0.1–0.3, and the velocity part without
   the keyboard part before it scores 1.5, its C6 ladder; the harp's
   re-pluck of a ringing string under the bounces, not the draws, which
   match the trial's on U4). Left on U4 and W2: with the draws equal to the trial's through
   the sostenuto lift (hooked, every state), the caught chord decays 6–8
   dB faster after it in ours. The trial's bounce strikes hold their
   voices' dampers by their own bit (2) in the key's damper list, which
   only the bounce list clears (0x1000a3844 at velocity 1 when the catch
   ends); ours lifts them by the key's holder. Logged on the trial: a
   bounce-struck voice carries holders 1 and 2 while its key is down; the
   key-off drops 1 (at its release velocity) and, unless the entry is
   caught, 2 (0x100424ad8); a caught entry's 2 drops when the sostenuto
   lifts.
   Found 2026-11-18, on U4 Bowed's sostenuto part alone (2.95): the
   strikes (hooked at 0x1004f48dc, 70 of them) match the trial's one for
   one, keys, carries and order, but a bounce falls due in the block the
   sostenuto lets go in, and the trial's bounce list (0x1004e61b4) steps
   after the block's events, so the entry ends; ours stepped each grid
   block with the pedal as it was before the host block and bounced once
   more. And the soft polyphony (0x1001d5f58, hooked) took another voice
   from the fifth steal on: the trial still counted a stolen key-40 voice
   1.6 s into its fade (level 6.3e-7) that ours had freed. The voice
   process (0x10050b094) tests its silence on the planes right after the
   diffusion (0x100465c0c), before the mics' delays and the soundboard's
   gains; ours tested the delayed and weighted mic buffers, which fell
   below −110 dB earlier. With both the seven steals are the trial's
   (72, 76, 47, 52, 40, 79, 84) and the part scores 0.59; measured on the
   full test U4 Bowed 11.3 to 3.4, U4 Vintage 2.9 to 0.1, Petrof Mistral
   Warm 2.3 to 0.6, Grotrian Felt II 2.8 to 1.6.
   Left, the over-polyphony near-ties of the presets without a diffusion
   (W2 Bowed, the Vintage Reeds): on W2 Bright the steals part at the
   third, keys 39 and 33 within 4 % of each other in level (the trial's
   64-sample RMS, every 17 blocks), and our levels sit within ±0.4 dB of
   the trial's on the low keys, 0.01 dB on the high ones. A single W2 E♭2
   drifts to −40 dB from the trial's by 1 s, all of it at 466 Hz; the
   trial's plane put in ours matches it to −80 dB, and its bank (hooked at
   0x100348680, every coefficient) is ours but for one or two units in the
   last place in some modes' 2·r·cos ω during the reed's pitch glide and
   the blooming's refold: 0.0075 Hz on the 466 Hz mode. The glide factor
   (+0x780) is the trial's to every bit, and so are the angle step and
   the sine-cosine polynomial, so what is left is the order of the
   refold's sums (the blooming's δ over the modes) and products: matching
   those means the trial's arithmetic bit for bit.
   Not the arithmetic but the equations, as it turned out: the trial's
   coefficient builder (0x10041905c) forms each mode's decay from its
   whole damping, r = e^(−dt·(rate + base·scale + δ + c·P + b·B)) by its
   own exponential, where ours took the undamped decay of the template
   and multiplied it by e^(−(rate + …)/fs), a second exponential (std's);
   and its δ comes from the energies of the last prune, e^(τ·d) by that
   same exponential over the planes' four-mode groups, summed
   (l₀ + l₂) + (l₁ + l₃), with τ = −2·dt·64 and δ = −ln(e₀/e₁)/(2·dt·64),
   where ours recomputed the energies another way, summed them mode by
   mode and divided by 128/fs. Ported as the builder has it
   (`Voice::refold_damping`): on the W2 E♭2 the bank's r² equal the
   trial's on 377–384 of 384 modes (228–288 before) and 2·r·cos ω on
   331–359 (194–233), the rest vacated slots and a block's lag of δ on
   five modes; the note matches to −60…−80 dB through 2 s (−40 dB
   before), and W2 Bright's over-polyphony part goes from 6.93 to 0.02.
   A voice also clears its prune energies at its start: the first refold
   of a note read the energies the slot's previous note had left, which
   set a wrong δ for that block and, through the blooming's envelope,
   for the rest of the note (Steel Drum natural 0.5 to 34 and back, MKI
   Bamboo 0.15 to 26 and back). Measured on the full test: 613 of 725
   presets below 1 (605 before), 4 at 5 or more (7), 65 better and 12
   worse; W2 AmericanRock Backing 18.9 to 0.2, W2 You're my best friend
   5.1 to 0.1, Spacedrum sustain mallets 4.8 to 0.6, W2 BritPop Power 3.5
   to 0.3, W2 Bright 3.1 to 0.1. Worse: Steel Drum Spacious 0.5 to 4.2,
   Cinematic 0.5 to 3.3, Dampers 1.5 to 2.6, MKII Tremolo EP 2.4 to 4.7
   (its over-polyphony part, which alone matches at 0.02 with all 24
   steals the trial's, so earlier parts set it), W2 JazzRock General 0.4
   to 2.6, MKI Wailing Overdrive 0.9 to 2.3. Not yet looked into.
   Two more bounce rules, 2026-11-18, both from Concert Harp Bowed. A
   note-on arms its entry after the list's step of its 64-frame block
   (0x1004e61b4, then 0x100591bd4), so an entry due in the block its key
   is struck again in still bounces before it is re-armed; ours armed
   first and lost that bounce and its three draws. And a bounce is a
   note-on of its own for the glissando's chord rule (a note within 40 ms
   of a held note's last strike is left alone), so under the glissando
   pedal the trial strikes the played keys and plays no stroke between
   them; ours timed the rule from the key press only. Concert Harp Bowed
   16.1 to 4.3, the other bowed presets unchanged.
   The glissando's held note, 2026-11-18 (Triple Harp a la piano's soft
   pedal part, 8.1, which plays its glissando): the strikes are the
   trial's one for one (hooked, 9 of them), but the G3 struck with the
   pedal rang 10 dB too long after its note-off; in the trial it damps as
   the stroke from it starts. The glissando player (0x100870968) sends a
   queued note-off twice, as the glissando's ("glss", holder 3) and then
   as the key's own (holder 0), so the held note a stroke leaves lets go
   of its key; ours sent the first only, and the G3, held by its key,
   kept its damper up until its own note-off. A/B over the 27 presets with
   a glissando pedal: Triple Harp a la piano 8.05 to 0.30, the others
   unchanged; measured on the full test the same, no part higher.
   Before that, left in the sweep: the bowed presets (10–18 on nearly every
   part from an early one on, the bounces' draws; Xylophone Bowed's reversed
   sustain latches its re-struck note in ours, which counts the bounce
   sustained from 0.5 of the mapped sustain, and fell to 1.6 with any
   nonzero sustain, but `sustained()` also sets voice phases, so not
   changed without the trial's rule). The Clavinet D6's buff stop (its
   soft pedal and half buff), fixed 2026-11-17 in two parts. The buffed
   damping follows the model's coupling curve over Hz, which on the
   Clavinet has 14 knots (…4500: 3, 5000: 8, 5500: 1, 6500: 8, 7000: 0,
   8000: 9, 10000: 10); ours kept 8, so above 4.5 kHz a buffed string
   damped flat where the trial's jags from 241 to 1118 dB/s (soft pedal
   2.0–5.2 to 0.7–2.9, Stage the 2.9). And under the buff a released note keeps its pitch: the
   governor (0x100297764) ends the glide on its released factor (0.92 on
   the Clavinet, the string off its tangent) once the damper engages,
   unless the model holds the key's lift and the key is down or the buff
   mark (+0x8dc) is 0.05 or more; ours checked the key alone, so every
   buffed release dropped 8 % in pitch (hooked on C4 at half buff: the
   trial's modes stay at 261.5 Hz through the release, ours went to 240.6).
   Measured over both parts: the pedal sweep went from 3.2–6.4 to
   0.4–1.5 on all 13 presets, their totals from 3.2–6.4 to 1.3–2.9. The Steingraeber's "harmonic pedal"
   part plays its celeste (CC 69 on 17 presets): with it down a C4 lacks
   6–11 dB above 3.5 kHz from its attack on, while the same note without
   it, or under the sustain, matches exactly; its celeste data (model and
   preset) equals the Blüthner's, whose celeste presets pass, and the
   celeste block's keyed curves (+816, not imported) are the same in both.
   Hooked further on the celeste: the percussion's strike values (level
   gain, hardness, slope, p4, p7) match the trial's to every digit
   (0x1003b2b50), yet under the celeste the knock's components lose 15–35
   dB in ours where the trial's lose 8–18; the string partials match.
   Hooked again 2026-11-17 (Intimate, C4, CC 69 at 127, c = 0.5): the
   knock's filters (two lowpasses), its three channels' samples and blend
   weights, the celeste EQ's bands (+12 dB low shelf at 360 Hz, +25 dB
   high shelf at 3 kHz, scaled by c(8 − 4c)/3 = 1) and gains (−6, −6, −4
   dB), and the first plane and knock channels right after the celeste
   (0x1008aa4f0's inputs) all match ours, band for band. What differs is
   a tilt on the whole note, attack, sustain and release noise alike: the
   celeste lifts the trial 6.5 dB more at 3.5–7 kHz and 11.5 dB more at
   7–14 kHz (the bands below 1.8 kHz match). The voice's own highs sit
   ~110 dB under its fundamental there, so the band is carried by the
   string network and the noises. Equalizing the network's output with
   the celeste closes 3.5–7 kHz (and lifts 110 Hz 3–5 dB too much); a
   plain gain on it does not, nor does equalizing the voice's send. Not
   yet found: what in the trial carries those highs under the celeste.
   Found 2026-11-18: the damper woosh synth. Scaling the voice's send by
   0 or 4 moves nothing above 220 Hz, so the band comes from the stage's
   other source, and the synth's celeste equalizer follows the celeste
   factor at the pedal's position (0x1005f5dd0 redesigns it whenever the
   factor moves: bands times x(8 − 4x)/3, master 10^(2x·G/20), G = −12
   dB, so +13 dB above 3 kHz and nothing below at x = 0.5). Ours built
   it once for the pedal-up factor, which is 0 unless the preset reverses
   its celeste. With it following the pedal the C4 matches in every band
   (6.63 to 0.00); A/B over the 190 presets with a celeste pedal: 32
   better, none worse, every failing Steingraeber preset below 1
   (Intimate 5.5 to 0.2, Cinematic 4.6 to 0.4).
   The celeste block's keyed curves were not the same thing left out
   harmlessly: they are the celeste's dB per partial (model +0x45c0, a
   keyed table like the bloom's). The trial evaluates it at the note's
   pitch into the note record (+0xcc8, 0x1002ad6c4) and its timbre
   generator (0x10035a6b8) adds it to each row's dB times twice the
   voice's celeste factor. Every piano model (45 of the 58 instruments)
   stores the same table: zero up to key 96, +3 dB on the second partial
   at key 108; the four hand pans put the 3 dB on the third, the electric
   pianos, Clavinet and Syngular store zeros. Ours parsed the
   block and dropped it, so with the felt in the top octave's second
   partial was up to 2C·3 dB low (4.2 dB at felt thickness 0.7), which
   was the Felt presets' keyboard-part miss. Hooked on Ph. Schmidt Square
   Felt, C8 alone, at the generator (0x100348680): the eight modes'
   frequencies and decays match ours, the first and third partials' levels
   too, the second partial's are 4.1 and 2.9 dB above ours on the two
   strings. With the table (`library::instrument::Celeste::row_db`,
   `physics::note_on::Record::celeste_row_db`) the note matches (3.94 to
   0.01); A/B over the 190 celeste presets: 28 better, none worse, the
   keyboard part at 0.01–0.26 on every Felt preset (Ph. Schmidt Square
   Felt 3.67 to 0.60, J. Dohnal Felt 2.84 to 0.26, K2 Felt II 2.44 to
   0.48).
   Measured on the full test: 570 of 725 presets below 1 (554 before),
   27 better, none worse; 34 of the 39 Felt presets below 1 (18 before).
   Open, 2026-11-18, the pedal sweep on Steinway B Felt I / II (2.8, 4.4)
   and Bösendorfer VC Mono (2.8), all at 47.03 s: the part alone passes
   (0.04–0.07); with the staccato run before it, it fails. The chord the
   pedal sweep strikes carries from the run's voices on its keys: hooked
   (0x1004f48dc), the trial's B3 has carry 0, ours 8·10⁻⁶ from the run's
   B3, which the trial no longer has. Both banks empty at the same age
   (about 24 000 samples after the strike: the trial's generator,
   0x1005ca8e8, stops being run there), but ours lives on through its
   second source, the knock and key noises at −55…−65 dB, where the trial
   finishes the voice: its voice process (0x10050b094) marks the second
   source silent (+0x2ec4, which also zeroes it) once its own silence run
   is complete and its first player is flagged (+0x1c5), or once the
   fade's gain (+0xca8) is below +0xcb0, and a voice with that mark, its
   key released (+0xdc8) and its resonator idle finishes. Not yet ported.
   K2 Sweet's soft pedal (5.8), found 2026-11-19: with the soft pedal
   down every key from E4 (64) up was off. The bank was the trial's at the
   strike, mode for mode, but by 0.27 s every mode above 3 kHz rang 4 dB
   longer, the fundamental not: the trial's high modes took 2.7/s more
   damping around block 50, which is (δ + b·B) with the blooming's profile
   B, and then the same again. The blooming held in ours: its envelope
   falls once (high − low)·q < high + δ, δ the block before's, and ours
   read a δ of −2.70 where the trial's is 0. Under the soft pedal the
   pitch glide retunes the bank every block, and ours built the
   coefficients at the retune and again at the damping update, so the
   blooming's step read the δ of a build in its own block; the trial's
   governor (glide, damper, blooming's step) runs first and its builder
   once after (0x10041905c, hooked: δ 0 after the first block, then ours
   one block late). The retune now leaves the build to the block's
   damping update. The first build of a note keeps the energies of the
   bank's state (δ 0.667 on a W2 reed set ringing at its strike, 0 on a
   K2 key its hammer has not yet driven), as before. K2 Sweet 5.85 to
   1.01 (soft pedal 5.85 to 0.03, harmonic pedal 4.89 to 0.06).
3. Sostenuto (140 ≥ 5) and the harmonic pedal (123 ≥ 5). The harmonic
   pedal now lifts the dampers' woosh like the sustain (2026-11-15: 116 ≥ 5
   to 71). Sostenuto is fine on the pianos; what fails is CC 66 playing
   other pedals: the buff stop (mallets, drums, harps: ours only limits
   dampers, the trial also changes the timbre of undamped instruments), the
   rattle pedal (harpsichords), and Syngular. On 2026-11-17, two
   harpsichord misses. The buff stop (CC 69, the lute) reaches a register's
   voices by the preset's switch for it (0x1000b21e8 reads preset +0x1578;
   hooked: Giusti both registers, Ruckers L8' + U8' only U8'); ours had
   none follow it on a registered harpsichord. The harmonic-pedal part
   went from 5.5–7.2 to 0.0 on Giusti and Ruckers (`registers.buff` in the
   library, kept only where a register does not follow). And every voice
   takes the rattle pedal before each block (0x10045f6a0 copies the
   engine's +0xe4 to voice +0x2f38): a chord struck before CC 66 goes down
   rattles too (Giusti Mesotonic's sostenuto 4.6 to 0.8). Left: the
   Ruckers' and the virginal's grains on notes struck with the rattle down
   (1–3.5 kHz, ±5 dB, Ruckers U8' 10.9). Narrowed 2026-11-17 on U8': the
   rattle's setup (hooked at 0x100292f80: 2 slots, grain gain 3.35, step
   0.3, period 97.25, decay 0.9314, a 1216-sample table) and its loop
   match ours, and the part alone, or `full.mid` replayed from 13.8 s or
   27.94 s, matches the trial to 0.1 dB. Only with the velocity part
   (6.55–13.8 s) before it does the trial's tail carry 5–9 dB more at
   1.8–3.5 kHz (C6's second partial, 1967 Hz, with ±20 Hz sidebands), and
   the failures after it (soft pedal 5.5, pedal sweep 4.2, pitch bend
   3.3) may share the cause. Ruled out: the C6 ladder alone or all three
   ladders before the part (both match), voice stealing (256 voices: no
   change), the strike seeds (all 422 equal the trial's generator,
   0x100007830, draw for draw).
   Fixed 2026-11-18: the rattle's one-period windows count from the
   start of the note-on's 64-frame block, the voice's start wait
   included (hooked at 0x100292f80 on a C5 starting 32 frames into its
   block: the count stands at 64 after the first call, where ours stood
   at 32). Ours counted from the voice's first sample, so the grains of a
   note struck inside a block, and of a register with a start delay, fell
   elsewhere; what looked like history was the note's place in its block,
   and key 21, a register switch, which turns the second register on for
   the rest of `full.mid`. The virginal's eight presets went from 2.1–5.3
   to 0.2–1.1, Ruckers 4' 4.6 to 0.7, Dynamic 4.6 to 0.3, U8' 10.9 to
   4.2; over all 800, 24 presets better, none worse. Left on U8': with
   the second register switched on, the buff stop's tail is 2 dB low at
   110–220 Hz (harmonic pedal 2.3, pedal sweep 4.2); every register
   following the buff is worse (7.6), so the flags are right.
4. Re-strikes of a ringing key (median 1.05). Fixed 2026-11-16: the key
   dampers advanced in the piece that closes each 64-frame block, the trial
   at its start, after the block's events and before any voice renders it
   (0x10027fad0 dispatches them, then 0x100904138). Hooked on U4 Small C4
   at 50 ms re-strikes: a strike lands inside an older voice's governor
   block (the new voice's start delay splits it), and the trial's old voice
   already sees its damper lifted there; ours damped one more block, so
   every older voice carried a larger damping ramp (0.00208 against 0.0015)
   and the 1.5× rule killed the wrong one. Re-strikes went from median 1.02
   to 0.07 (presets below 1 from 398 to 667), long holds and the harmonic
   pedal fell too: 970 parts better, 47 worse (31 of those Syngular and the
   guitar). Left: a few re-strikes on fortepianos, a bowed vibraphone and
   MKI Organish 2 (up 0.3–0.8), and U4 Bowed's mod-wheel part in
   `extras.mid` (0.02 to 4.6), whose repeated bow strikes take the same
   damper timing.
   Fixed 2026-11-18, about 40 presets that failed on this part alone
   (SK-EX 1.4–2.5, Hamburg D 1.0–2.5): a strike takes its carry from how
   damped the old voice is, through exp(−90 dB · damped), and ours read
   the manager's copy of that level, taken before the voices' last
   render since the dampers moved to the block's start, where the trial
   copies it after each render. Hooked on SK-EX Mix (0x1004f48dc, voice
   +0x2ff8): the trial's level one block's climb (0.0019) above ours and
   every carry 2 % under; copied after the render, all twelve carries
   equal the trial's and the re-strike run goes from 1.43 to 0.00. 25
   Hamburg D and SK-EX presets went from 1.0–2.5 to 0.1–0.55; over all
   800, 61 presets better, none worse. The Clavinet's re-strikes
   (1.3–2.0 on 13 presets) are another matter, unchanged by it.
   The same day, from a review of the whole pipeline against the trial:
   the string network's own-damper flag is clear for every string but the
   guitar's and diatonic harp's (0x100904138 clears it; ours set it for a
   held key), a strike above 1 drives the second sympathetic send up to
   3× (0x1004f48dc, voice +0xf4), and a per-string cap reached with no
   stealable voice takes the current one (0x100189474). None moves the test
   MIDI (strikes stay at or below 1, caps of 6–12 are not reached).
5. Pitch bend (789 ≥ 5) and the other controllers in `extras.mid`. Done
   2026-11-15: pitch bend per MIDI channel over ±2 semitones (the trial
   ignores RPN 0), so MPE notes bend apart; extras ≥ 20 went from 767 to 5.
   On 2026-11-16 the wheel moved into the voice's smoothed pitch, as in
   the trial (hooked: the governor 0x100297764 takes it as its smoother's
   target +0x834, and a held note glides 14.5, 39.2, 56.8 … cents into a
   100-cent bend; the instant bend +0x8bc carries only the harp pedals).
   A held note used to jump and click: pitch bend ≥ 5 went from 64 to 13
   presets, bend range from 115 to 57 (W2 AmericanPop Soft 8.6 to 0.8,
   MKII Flower Power 12.6 to 5.0). Left: the sympathetic strings around
   110 Hz under a bend, and Syngular.
   Since 2026-11-17 these parts are in `full.mid` (there is no
   `extras.mid`). The largest failure left on it (pitch bend and bend
   range at 1 or more on about 600 presets, median 1.7) was the bend's
   high shelf, ported 2026-11-17: under an upward bend the trial's string
   voices were 1–3.5 dB quieter from 2 to 10 kHz. The bank is not the
   cause (hooked on C. Bechstein DG C4, 200 cents mid-note: its states
   match ours mode for mode through the glide, one constant offset, and
   its render 0x1004b1860 → 0x100494a40 is the plain sum). Right after the
   generator's render, 0x1005ca8e8 runs the governor's filter (generator
   +0x840, 0x10014e8ac): while the smoothed pitch +0x82c is above 0, every
   plane goes through a high shelf (0x1001e9250: 3000 + 2000·c/1200 Hz,
   at most min(fs/2.5, 9000), gain −20·c/1200 dB, Q 1/√2, the constants
   2000 and 20 written by 0x100357ed0 for every voice), mixed in by a ramp
   over 128 samples (back to 0 when the pitch returns to 0). The trial's
   plane is its bank's render delayed 32 samples, then this shelf: fitted
   on the hooked planes, the shelf's biquad comes out as the cookbook's to
   six digits, −125 dB residual. `nfx::BendShelf`; C. Bechstein DG Prelude
   2.09 → 0.46, NY Steinway D Prelude's bend parts 1.9–2.1 → below 0.5.
   Over all 800: pitch bend below 1 on 201 → 683 presets (median 1.70 →
   0.16), bend range 239 → 679 (1.71 → 0.11), MPE median 0.38 → 0.17;
   no other part moved. Left: eight MKII presets rose by 0.1–1.1 (Paddy
   3.2 → 4.3), already failing their bend parts before; on MKII Spark's
   pitch bend ours is now 0.8 dB under the trial from 3 to 12 kHz, where
   it was within 0.1–0.7 dB, so the trial shelves the tines less (or part
   of their upper band does not pass through the planes). Then Syngular,
   the bowed mallets and the Classical Guitar. Hooked further on MKII
   Spark C4 (bent to 100 and 200 cents): the trial's shelf runs on it as on
   ours (mix 1, the same cents), and its planes after the shelf match ours
   through the bend to a constant offset, so the tines' gap (ours 1–6 dB
   under at 4.2–5.3 kHz while the pitch is up, none bent down) is in the
   pickup chain after the planes. Not the contact's derivative scale or the
   saturation following the pitch (tried: no gain), nor the spectrum
   equalizer following it (tried on the nine presets with a profile:
   worse, so the trial keeps its bands). Hooked at the contact
   (0x100741c98) and preamp (0x1002d8364) inputs: ours matches the trial
   sample for sample except at 9–14 kHz under the bend, already 5–8 dB
   short at 11–14 kHz in the planes (about −96 dB there, where the faint
   modes are pruned), which the contact's nonlinearity then carries up.
   Hooked again 2026-11-17 on Spark D4 (bends 0 → 100 → 200 → 0 cents):
   what fails is the click at each bend step, a burst at 3.5–7 kHz that
   decays over 0.3 s, 3–7 dB weaker in ours. The tine bank (14 modes)
   prunes as the trial's does, its states match the trial's mode for mode
   through the glide (one constant ratio, 2.536), the shelf takes the same
   cents (to 0.003) and shelves the one plane, and the trial's ramp flag is
   0 (a jump, as ours). Yet at the pickup chain's entry (0x100446064) the
   first plane's residual rises from −96 to −75 dB in the block the shelf
   engages, its 3.5–7 kHz part as large as the trial's content there (the
   click's shape differs), and stays near −80 dB through the glide. Not
   the shelf's mix ramp (no ramp: no better). Not yet found: which step of
   the generator's output (the sum of the modes, then the shelf) makes
   the trial's click.
   Narrowed 2026-11-18: the first glide block's residual is the same
   whatever the shelf's form (the trial's equalizer form, jumped or
   ramped, fits worse than ours: −62…−66 dB), so the click is the bank's.
   At full precision the states agree to 1 part in 100 000 and some
   retuned coefficients differ by one unit in the last place
   (1.99847746 against 1.99847734, 0.07 cent on a 294 Hz mode for that
   block); the click itself sits 99 dB under the fundamental, at that
   same level, and the tine's contact then lifts it some 40 dB. The
   wheel's scale is not it: the trial's half bend is 100.02 cents and its
   full bend 200.00 (its targets sit on a 0.01-cent grid, wheel over
   16383), ours 100.00 and 199.98, and taking the trial's changes
   nothing in the click. Matching it means the retune's arithmetic
   rounding as the trial's, bit for bit.
   Not so, found 2026-11-18: the click is the shelf's timing. Replacing
   our first plane before the pickup chain with the trial's (dumped at
   0x100446064, 32 samples ahead in its buffer, which starts at the note's
   engine block) takes Spark D4 from 5.53 to 0.00, so all of it is in the
   plane. Dumped again at the shelf's entry (0x10014e8ac), the trial's
   plane before its shelf is ours times 2.536 (the gain ours carries in
   the bank state), its 3.5–7 kHz burst at each bend step identical to
   ours (correlation 1.00); after the shelf the trial's burst is 2–15 dB
   stronger and correlates 0.04–0.6 with ours. The trial runs the shelf
   once per 64-frame engine block, after the generator has rendered the
   block (0x1005ca8e8 → 0x10014e8ac), at the smoothed pitch of the
   governor run inside it; the governor runs on the note's own 64-sample
   grid, here 32 samples into each engine block (the D4 struck at frame
   12000, phase 32). So the shelf takes the new pitch 32 samples before
   the bank retunes to it, where ours redesigned it with the retune, per
   generator block. With the shelf per engine block the D4 scores 0.03;
   A/B over the 37 MKII presets: 35 better, none worse, pitch bend at
   0.01–0.35 on all of them (Flower Power 7.0 to 1.5, Vibrant 5.5 to 0.2,
   Spark 4.0 to 0.1).
   Measured on the full test: 601 of 725 presets below 1 (576 before),
   40 better, none worse, no part higher; pitch bend below 1 on 743 of
   800 presets (715), bend range on 719 (688).

6. Effects after a silence (found 2026-11-16 in the Pianets and Electras,
   whose parts from the sostenuto on failed only in presets with a chorus,
   tremolo or delay). The trial's manager (0x10027fad0) counts the frames
   its output stays below 1e-6 with no voice sounding (+0xf10, 1,000,000 at
   load), and once that passes half a second and half a second has passed
   since its last event (+0xf14, set to 0.5 for every event its dispatcher
   0x100899d2c takes, pressure and unmapped controllers included), it idles:
   zeros out, nothing run, the effects included. Their LFOs and delay lines
   then resume where they stopped at the next event, while ours ran on and
   came back at another phase. Ours idles the same way
   (`AudioEngine::idle`; the MIDI messages no instrument plays reach it as
   `Event::Wake`): the zeros start on the trial's sample, and a note after
   a pause matches to −60 dB, where it was uncorrelated before (Pianet T
   Bamboo 19.5 to 1.1). Two more things decide when it idles. A voice
   whose damper drop has not run yet stays allocated, however quiet: the
   voice process (0x10050b094) ends a voice with its drop switch +0x173a set
   only once the drop has run (+0x1739). On a key with no damper the drop
   never runs, so the voice stays until its maximum age (hooked on W1
   Roomy: A6–C8 from the keyboard part, silent and allocated 27 s after
   their strikes, kept the trial awake through every later pause; ours
   freed them and idled). And the manager's clocks run on while it idles
   (it advances them before its idle test): the keys' dampers
   (0x100904138), the coherence ring (+0xe40) and the engine's LFO phase
   (+0xe20), so a vibraphone's motor keeps turning through a pause. Ours
   does both (`DamperDrop::Undamped`, `AudioEngine::idle`). With all three,
   against the 2026-11-16 baseline: 241 parts better, 32 worse, 21 of those
   on Syngular and the Classical Guitar. Left: Pianet N Mono (harmonic
   pedal 1.4 to 2.9 and others), whose tail after the sustain part is
   1–1.8 dB louder in every band, so ours idles 96 ms after the trial; and
   Pianet N Comp's sostenuto and two Electras, up by 0.4–1.1.
7. The instruments set aside: Classical Guitar (keys it plays that we
   don't) and Syngular.

### 5. Later
- The organ is measured against the organ trial (`render.py organ-trial` /
  `organ-ours`, `score.py --midi organ`, `fixtures/midi/organ.mid` under
  the "Four keyboards" mapping): all 56 presets score below 1 since
  2026-11-15. The test MIDI avoids the demo's silent keys, which the
  trial moves with a historical organ's transposition (its diapason's
  distance from 440 Hz, −2 to +1 semitones). Simplifying `organ` can
  start.
- The violin plays in the app since 2026-12-01: its engine is scored against
  the reference violin with the plain body and no room
  (`fixtures/midi/violin.mid`: mean 9.9 against the
  9.4 of our own seeds among themselves), its bodies are our own and its
  room the library's. Open: the nine parts more than 3 above their floor
  (tails and onsets under −65 dB), the key-switch octave's overlap guard
  and the page key's return, the reference's room simulator (not built; the library
  rooms stand in), the bodies judged by ear, and a bow drawn in the
  window. `crates/editor/SETTINGS.md` has the settings one by one.
- A short blind ABX on pairs scoring about 0.5, 1, 2 and 5, to tie the
  score to our own ears.
- The UI.
