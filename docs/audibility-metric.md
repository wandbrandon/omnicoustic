# Measuring ours against the trial

How a render of ours is compared with the trial's render of
the same preset and MIDI, and the evidence that the score means what it
says. Written 2026-11-15.

## The renders

| Step | Command | Output |
|---|---|---|
| Test MIDI | `python3 scripts/measure/make_midi.py` | `fixtures/midi/full.mid` and `.sections.tsv` |
| Trial, all 800 built-in presets | `python3 scripts/measure/render.py trial` | `<references>/trial/<instrument>/<preset>.<midi>.wav`, `manifest.json` (19 GB, not in git) |
| Ours, same MIDI | `python3 scripts/measure/render.py ours` | `target/measure/ours/...` (18 GB) |
| Scores | `python3 scripts/measure/score.py --midi full` | `target/measure/scores.<midi>.json` |
| Second test MIDI | written by `make_midi.py` too | `fixtures/midi/channels.mid`, `organ_channels.mid` and their `.sections.tsv` |
| One MIDI only | `render.py ours --midi channels`, `score.py --midi channels` (or `organ_channels`) | `scores.channels.json`, `scores.organ_channels.json` |
| Organ | `render.py organ-trial`, `render.py organ-ours`, `score.py --midi organ` | `<references>/organ-trial/`, `target/measure/organ-ours/`, `scores.organ.json` |
| Where a part fails | `python3 scripts/measure/locate.py PART` | worst moments by time, term, band, instrument |
| Metric check | `python3 scripts/measure/validate_metric.py REF.wav ...` | printed ladders |

Both engines render 48 kHz, 32-bit float, 48 voices. The trial runs with
its prefs `multicore` 0 (render.py refuses otherwise) and is never started
with `--no-prefs`. The manifest records the trial version, those settings,
the MIDI files' SHA-256 and every render's SHA-256. The trial is re-rendered
only when a MIDI file changes.

**1:1.** Rendering the same preset twice gives byte-identical files in both
engines: checked on NY Steinway D Prelude, Syngular Pad Inner Beat,
Classical Guitar a la piano, MKII Spark, H. Ruckers II Harpsichord Player
and W2 BritRock Dyna. A preset's random variations (hammer and string
spread) come from fixed seeds in both. Humanisation is part of the preset,
so it plays the same way in both.

**What the MIDI plays.** Since 2026-11-17 one file, `full.mid` (68.5 s),
tests every control both engines take, in nineteen parts: every third key
A0–C8, velocity ladders 1–127 at C2/C4/C6, release velocities 1/64/127,
long holds, re-strikes (50/120/300 ms) and a trill, sustain pedal (full,
half at 64, re-pedal), sostenuto, soft pedal, harmonic pedal, a pedalled
72-note sweep past the 48-voice limit, fast staccato and a run, a pedal
sweep (the sustain stepped from 127 to 0 over a released chord and a
re-struck note, the soft and harmonic pedals held at half), pitch bend,
CC 1/7/11, channel and key pressure, the bend range (RPN 0), MPE (a chord
with one note per member channel, each bent, pressed and slid on its own),
and 3 s of tail. The trial's demo mutes keys 42, 44, 46, 85, 87, 90, 92 and
94 (on the guitar 73, 75, 78, 80 and 82), so the MIDI plays the key above
instead.

## The score

`tools/compare/src/hearing.rs` is a small hearing model. The score is in
just-noticeable differences (JND): 1 means a careful listener can just pick
the difference out, well below 1 can't be heard.

- Each ear is split into bands one ERB wide (Glasberg and Moore), 30 Hz–16 kHz,
  from 40 ms Hann frames hopped every 10 ms. Full scale plays at 100 dB SPL.
- Masking: each band's excitation spreads into the bands above (12 dB per
  ERB) and below (25 dB per ERB), with forward masking (200 dB/s) and
  backward masking (1000 dB/s). Bands below the threshold of hearing in
  quiet don't count.
- Each term is a difference over its JND; the score is the largest term:
  - **loudness**: per band, dB over the band's masking floor, averaged with
    its sign over 0.3 s, JND 1 dB;
  - **level**: the same for the whole spectrum at once (median over 0.3 s);
  - **onset**: the first 30 ms of each attack, JND 2 dB, 90th percentile
    over the attacks;
  - **balance**: the left–right level difference, JND 1 dB;
  - **itd**: the left–right phase difference below 1 kHz, JND 4°
    (about 11 µs at 1 kHz);
  - **tuning**: each band's frequency between the renders, measured from
    how fast its phase turns and averaged as one rotation over 0.3 s
    (a beat averages out, a detuned note keeps its offset), JND 5 cents,
    wherever the band stands out of its masking;
  - the tuning and itd terms only use bands that resolve one tone: at
    least 4 bins wide (from about 640 Hz), with the same magnitude
    spectrum in both renders, and for tuning each render's bins turning
    alike. In a narrower band two partials share a bin, and their level
    balance moves the band's frequency and phase: a dense cluster with one
    voice stolen differently read as 15 (75 cents) before this rule, though
    nothing was out of tune;
  - the balance, itd and tuning terms only count where a band is at least
    30 dB above the threshold of hearing and within 6 dB of its excitation,
    in both ears of both renders.
- The renders are aligned to the nearest 1 ms first (a constant offset isn't
  heard). With `--sections`, each part of the MIDI is also scored on its own,
  after a 0.5 s lead-in of what precedes it that the score hears but does
  not count: a part scored from its first sample has no masking or hold
  behind its first frames, and an event on its edge read as a difference
  (K2 Basic's pedal sweep, which opens on a pedal press: 3.2, 0.47 with the
  lead-in).

The research behind this choice: PEAQ and ViSQOL are built to grade codecs
and stop telling differences apart near "transparent", which is where our
renders are. A model built from the JNDs measured in listening tests (level,
masking, ILD, ITD, pitch) can be checked term by term against those tests.

## Evidence that it works

**1. Known changes cross 1 where listeners do.** Two trial renders
(NY Steinway D Prelude, MKII Spark), each changed by `perturb` by a known
amount and scored against the original:

| Change | Score crosses 1 at | Listening tests | Monotonic |
|---|---|---|---|
| identical file | 0.00 | 0 | — |
| 16-bit re-encode, TPDF dither | 0.29 / 0.32 | inaudible | — |
| broadband gain | 1.0 dB | 0.5–1 dB | yes |
| one band (1 kHz, one octave) | 1.01 dB | ~1 dB | yes |
| left–right balance | 1.0 dB | 0.5–1 dB | yes |
| right channel delayed (ITD) | 11.9 µs | 10–20 µs | yes |
| white noise added | 72 dB SNR | depends on masking | yes |
| pitch, synthetic beating chord | ~2 cents | 3–10 cents | yes |
| whole file shifted 1–20 ms | 0 | not heard | — |

The score is linear in each change: 2 dB scores 2, 50 µs scores 4.2, and
so on. Pitch is a little strict, which errs towards flagging a difference.

**2. It points at features, not at noise.** On `full.mid`, the number of
the 800 presets each part makes audible:

| Part | < 1 | 1–2 | 2–5 | ≥ 5 | median |
|---|---|---|---|---|---|
| keyboard | 724 | 27 | 22 | 27 | 0.04 |
| velocity | 725 | 32 | 16 | 27 | 0.12 |
| release velocity | 747 | 13 | 13 | 27 | 0.03 |
| long holds | 696 | 31 | 22 | 51 | 0.15 |
| re-strikes | 385 | 222 | 133 | 60 | 1.05 |
| sustain pedal | 216 | 333 | 117 | 134 | 1.30 |
| sostenuto | 573 | 23 | 64 | 140 | 0.08 |
| soft pedal | 663 | 12 | 30 | 95 | 0.03 |
| harmonic pedal | 516 | 67 | 94 | 123 | 0.29 |
| over polyphony | 321 | 42 | 118 | 319 | 2.93 |
| staccato and run | 614 | 47 | 49 | 90 | 0.12 |
| tail | 663 | 41 | 44 | 52 | 0.11 |

On `extras.mid`, pitch bend (not modelled yet) scored ≥ 5 on 789 of 800
presets, median 39, while channel and key pressure, which the presets
mostly ignore, scored < 1 on about 700. The score is low where the engines
are known to agree and high exactly where a feature is missing; with pitch
bend in, its median fell to 2.0.

**3. A flagged difference is real when you look at it.** Blüthner Intimate,
sustain pedal part, score 13: when the pedal comes up at 31.34 s and goes
back down 0.15 s later, the trial's tail stays 12.5 dB louder than ours
(−44 against −57 dBFS) and is 3–7 dB louder for the next second. The
trial's dampers let more of the sound through before the re-pedal catches
it. During the half pedal just before, ours is up to 1.2 dB louder. Every
0.25 s window before that agrees to 0.0 dB.

**What isn't checked yet.** Nobody has listened. A short ABX on a few
pairs scoring about 0.5, 1, 2 and 5 would tie the scale to our own ears.
Below 1 ms the alignment is coarse (a 0.5 ms shift scores 0.65–0.8), and
the test MIDI is all the score can see.

## Results on 2026-11-15

`full.mid`, after the pedal thump fix and the tuning-term fix (the
baseline now, `target/measure/baseline.full.json`): 61 same (< 1),
191 borderline (1–2), 284 audible (2–5), 194 clearly (5–20), 70 very
(≥ 20). Before both: 41, 121, 234, 315, 89. Most of the score comes from the
re-strikes, the sustain pedal, the sostenuto, the harmonic pedal and going
past the polyphony limit (voice stealing). Every instrument is in the
breakdown, the Classical Guitar (keys the trial plays and we don't: level
term about 97) and Syngular among them. `target/measure/scores.full.json`
has every preset's terms and parts.

On 2026-11-16, after the pitch wheel moved into the smoothed pitch
(`target/measure/baseline.extras.json`), `extras.mid`: 187 same, 263
borderline, 291 audible, 54 clearly, 5 very. Pitch bend ≥ 5 on 13 presets
(median 1.6), bend range on 57, MPE on 50; the mod wheel, volume,
expression and both pressures are < 1 everywhere but Syngular, the
Classical Guitar and two MKII basses. The organ (`organ.mid`, 56 presets
against the organ trial): all below 1, worst 0.21.

Later on 2026-11-16, after the Clavinet's on/off sustain
(`target/measure/baseline.full.json`), `full.mid`: 103 same, 242
borderline, 297 audible, 113 clearly, 45 very. The Clavinet D6's sustain
pedal part fell from 20–27 to 0.1–1.2 on all 13 presets; no part rose.

After the SK-EX and YC5 pedal thumps and the engine's idle (with the
trial's voice lifetime and its clocks running through an idle),
`full.mid`: 102 same, 258 borderline, 314 audible, 82 clearly, 44 very.
Outside Syngular and the Classical Guitar the parts fell by 899 in all and
rose by 10.

On 2026-11-17, after the key dampers at the block start, the voice end
after its silence window measured past its spatap, the harpsichords'
per-register buff stop and the rattle following its pedal, `full.mid`:
221 same, 363 borderline, 134 audible, 39 clearly, 43 very. Re-strikes
(median 0.07) and over polyphony (median 0.08) are below 1 on 692 and 675
presets; the sustain pedal (median 1.11) is the part left most often
audible.

Later on 2026-11-17, after the pedal controllers' values and the bend's
high shelf on the planes (`nfx::BendShelf`), `full.mid`: 300 same, 196
borderline, 192 audible, 67 clearly, 45 very (before the shelf: 102, 229,
358, 66, 45). Pitch bend is below 1 on 683 presets (median 0.16), bend
range on 679 (median 0.11).

Then the woosh's key count, the thump's block and the glissando switch:
outside Syngular and the Classical Guitar, 409 of 725 presets same, 141
borderline, 140 audible, 35 at 5 or more (before them 299, 195, 188, 43).
The sustain pedal is below 1 on 718 of 800 presets (median 0.17), the
pedal sweep on 638; one part rose (Grotrian Felt I's pedal sweep, 0.60 to
0.75).

Then the overload guard, the sampled woosh's mapped sustain and paired
fade, and the Clavinet's buff stop (its 14-knot coupling curve, and no
release glide under the buff), `full.mid` at 4fe96de: outside Syngular and
the Classical Guitar, 444 of 725 presets same, 138 borderline, 118
audible, 25 at 5 or more (all 800: 445, 139, 122, 49, 45). The sustain
pedal is below 1 on 737 of 800 presets (median 0.12), the pedal sweep on
685 (0.11), pitch bend on 703, bend range on 681. The 13 Clavinet presets
went from 3.2–6.4 to 1.3–2.9. Eight parts rose by more than 0.1: W2
AmericanRock Backing's staccato part (8.5 to 18.9, the guard firing once
more than the trial's), AmericanPop Soft's (0.88 to 1.04), and six MKII
sustain and harmonic pedal parts that stay below 0.25.
Over the whole day (from before the bend shelf): 102 of 725 presets same
to 444, 42 at 5 or more to 25; 499 presets better, 8 worse (AmericanRock
Backing 17.7 to 18.9 and seven MKII presets, Paddy 3.2 to 4.3, after the
bend shelf).

Then the bounce's catch on the sostenuto (2026-11-18, `full.mid` at
6c17392): outside Syngular and the Classical Guitar, 445 of 725 presets
same, 141 borderline, 121 audible, 18 at 5 or more (all 800: 446, 142,
125, 46, 41). Nine bowed presets better (Xylophone Bowed 50.1 to 1.6, NY
Steinway D Bowed 16.3 to 0.7), Concert Harp Bowed worse (10.8 to 16.1),
nothing else moved.

Then, the same day, the damped level copied after the render (the
re-strike carry), the rattle's windows from the note-on's block, the
bounce's arming after its block's step and its strikes in the
glissando's chord rule, and the woosh synth's celeste equalizer following
the pedal (`full.mid` at 904acbd): outside Syngular and the Classical
Guitar, 508 of 725 presets same, 109 borderline, 96 audible, 12 at 5 or
more (all 800: 509, 110, 100, 39, 42); 111 presets better than at 6c17392,
none worse. Measured one at a time: the carry 61 better (474 same), the
rattle 24 (491), the bounce rules 1 (Concert Harp Bowed 16.1 to 4.3), the
celeste 32 (508). Re-strikes are below 1 on 725 of 800 presets (from 689),
the sostenuto on 739 (713), the harmonic pedal on 741 (723), the pedal
sweep on 716 (696).

## The pitch term, corrected 2026-11-18

With `--midi` the score is also at least the `pitch` term: over the
partials of the notes held a second or more on their own, the median
frequency difference over 4 cents, or the worst partial's over 17. Since
the controller parts joined `full.mid`, every such note is one a
controller acts on, and the term set the score of 69 presets at 2.0–2.35,
which is 40 cents (the search window's edge) over 17. Two faults in the
measurement, not in the renders:

- A note the pitch wheel moves (keys 60 and 62 of the bend parts) has no
  one frequency per partial: its average spectrum is smeared the same way
  in both renders, and the peaks picked in each are chance. Such notes are
  no longer measured.
- A partial was matched to the strongest peak within 40 cents in ours.
  Where two modes share that window (a bar's neighbouring modes, a string
  pair), a small level difference picked the other mode. It is now the
  peak nearest the trial's, among those within 12 dB of the strongest
  there.

The validation's ladders are unchanged (its chord's notes overlap, so the
term does not enter there). Rescored on the renders of 904acbd: outside
Syngular and the Classical Guitar, 554 of 725 presets same, 93
borderline, 66 audible, 12 at 5 or more (before the correction 508, 109,
96, 12; all 800 now 555, 94, 70, 39, 42); 61 presets lower, one higher
(Glockenspiel Original 0.14 to 0.44). The term still exceeds 1 on 13
presets: on the Vibraphone V-B and the Celesta ours has a component
28–29 dB stronger than the trial's at the partial (a level difference),
and Xylophone Bright has one fast-decaying mode 33 cents apart.

Then the celeste's dB per partial (`full.mid`, measured 2026-11-18 on the
build with `library::instrument::Celeste::row_db`): outside Syngular and
the Classical Guitar, 570 of 725 presets same, 85 borderline, 58 audible,
12 at 5 or more (all 800: 571, 86, 62, 39, 42); 27 presets better, none
worse, and no part higher by 0.1. The keyboard part is below 1 on 753 of
800 presets (from 736), and at 0.5 or less on all 39 Felt presets (their
worst was 3.67); 34 of them score below 1 in all (from 18).

Then the string network's damped rate from the record's damping time (at
least two periods of the key's fundamental; `full.mid`, measured
2026-11-18): outside Syngular and the Classical Guitar, 576 of 725
presets same, 83 borderline, 54 audible, 12 at 5 or more (all 800: 577,
84, 58, 39, 42); 26 presets better and one worse (Pianet N Basic 0.48 to
1.41, an idle that starts 512 samples after the trial's on a tail within
0.1 dB of it), 288 parts better and 14 worse (13 of them that preset's).
Below 1: the sustain pedal on 750 of 800 presets (from 738), over
polyphony on 701 (690), the pedal sweep on 720 (716), staccato on 708
(702).

Then the bend shelf once per 64-frame engine block, after the generator
(`full.mid`, measured 2026-11-18): outside Syngular and the Classical
Guitar, 601 of 725 presets same, 77 borderline, 38 audible, 9 at 5 or more
(all 800: 602, 78, 42, 36, 42); 40 presets better (35 of them MKII),
none worse, 104 parts better and none worse. Below 1: pitch bend on 743
of 800 presets (from 715), bend range on 719 (688).

Then the bounce list stepping after its block's pedal events and the
voice's silence tested on its diffused planes before the mics' delays and
gains (`full.mid`, measured 2026-11-18): outside Syngular and the Classical
Guitar, 604 of 725 presets same, 77 borderline, 36 audible, 8 at 5 or
more (all 800: 605, 78, 40, 35, 42); 8 presets better (U4 Bowed 11.3 to
3.4, U4 Vintage 2.9 to 0.1, Petrof Mistral Warm 2.3 to 0.6, Grotrian Felt
II 2.8 to 1.6) and 2 worse (Concert Harp Daily 0.76 to 1.18 on its pitch
bend and mod wheel parts, W2 Bowed 12.7 to 12.9); 37 parts better and 5
worse. Over polyphony is below 1 on 708 of 800 presets (from 701).

Then a queued glissando note-off for the key's own holder too (`full.mid`,
measured 2026-11-18): outside Syngular and the Classical Guitar, 605 of
725 presets same, 77 borderline, 36 audible, 7 at 5 or more (all 800: 606,
78, 40, 34, 42); one preset better (Triple Harp a la piano 8.05 to 0.30),
none worse, no part higher.

Then the coefficient builder's damping equations (each mode's decay from
its whole damping, the blooming's δ from the prune's energies by the
builder's exponential and lane sums) and the prune energies cleared at a
voice's start (`full.mid`, measured 2026-11-18): outside Syngular and the
Classical Guitar, 613 of 725 presets same, 74 borderline, 34 audible, 4 at
5 or more (all 800: 615, 75, 37, 31, 42); 65 presets better and 12 worse,
350 parts better and 39 worse. The four at 5 or more: SK-EX with Strings
Pad 17.1, W2 Bowed 12.9, Ruckers L8'+U8'+4' 6.9, K2 Sweet 5.8.

Then the overload guard's window (the loudest sample and the limiter's
least meter since the host block began) and the noise buffer's mono
second source (`full.mid`, measured 2026-11-18): outside Syngular and the
Classical Guitar, 615 of 725 presets same, 74 borderline, 32 audible, 4 at
5 or more (all 800: 617, 75, 35, 31, 42); two presets better (W2 ReedTines
4.88 to 0.08, MKI Roomy 4.68 to 0.12), none worse.

Then one coefficient build a block, after the blooming's step (the retune
no longer builds its own; `full.mid`, measured 2026-11-19): outside
Syngular and the Classical Guitar, 616 of 725 presets same, 74 borderline,
32 audible, 3 at 5 or more (all 800: 618, 75, 35, 30, 42); two presets
better (K2 Sweet 5.85 to 1.01, W1 Where it's at 1.80 to 0.13), none worse;
12 parts better, none worse. The three at 5 or more: SK-EX with Strings
Pad 17.1, W2 Bowed 12.9, Ruckers L8'+U8'+4' 6.9.

Then a free bank's first state from the note's first build (current at
that build's r and ω) and the prune's energies at the decays just built,
and the damper woosh built only when a key sends into the string network
(`full.mid`, measured 2026-11-19): outside Syngular and the Classical
Guitar, 622 of 725 presets same, 72 borderline, 29 audible, 2 at 5 or more
(all 800: 624, 73, 32, 29, 42); 17 presets better (SK-EX with Strings Pad
17.1 to 0.52, Steel Drum Spacious 4.21 to 0.35, Cinematic 3.33 to 0.36,
MKII Tremolo EP 4.67 to 2.38, C. Bechstein DG Felt II 2.67 to 0.52) and 4
worse on steals that flip on near-ties (Bösendorfer VC Felt II 0.49 to
3.87, Ruckers II Recording 0.21 to 2.12, Concert Harp Lyrical 0.33 to
0.82, MKII Sweet n Dyna 0.49 to 0.56); 236 parts better, 39 worse. The two
at 5 or more: W2 Bowed 12.9, Ruckers L8'+U8'+4' 6.9.

Then the Clavinet's re-strikes: on the model holding the key's lift, a
voice whose key is pressed again after it was let go stays on the fallen
damper, and its released pitch factor gives way to the vibrato's once the
key is down (`full.mid`, measured 2026-11-19): outside Syngular and the
Classical Guitar, 628 of 725 presets same, 66 borderline, 29 audible, 2 at
5 or more (all 800: 630, 67, 32, 29, 42); the ten Clavinet D6 presets
better (Roomy 1.71 to 0.78, Growl 1.63 to 0.81, Basic 1.37 to 0.90), none
worse; 21 parts better, none worse.

Then the damping ramp's time kept while the voice has no modes left (the
ramp climbs on under a pedal that lifts the damper of a voice its damper
silenced; `full.mid`, measured 2026-11-19): outside Syngular and the
Classical Guitar, 633 of 725 presets same, 63 borderline, 27 audible, 2 at
5 or more (all 800: 635, 64, 30, 29, 42); five presets better (Steinway B
Felt II 4.41 to 0.19, Felt I 2.69 to 0.12, NY Steinway Model D 1.93 to
0.09, NY Steinway D Binaural 1.48 to 0.11, K2 a la Flanagan 1.01 to 0.56),
none worse; 5 parts better, none worse.

Then a voice buffed before it sounds keeps its damper noise when its
register's jack delayed its start (`full.mid`, measured 2026-11-19):
outside Syngular and the Classical Guitar, 634 of 725 presets same, 65
borderline, 25 audible, 1 at 5 or more (all 800: 636, 66, 28, 28, 42);
three presets better (Ruckers L8' + U8' + 4' 6.92 to 1.54, U8' + 4' 4.06
to 0.50, U8' 4.17 to 1.34), none worse; 11 parts better, none worse. The
one at 5 or more: W2 Bowed 12.9.

Then a voice with percussion players ends on its silence only once its
second source is retired, as the trial's (`full.mid`, measured
2026-11-19): outside Syngular and the Classical Guitar, 642 of 725 presets
same, 61 borderline, 21 audible, 1 at 5 or more (all 800: 644, 62, 24, 28,
42); eleven presets better (Concert Harp a la piano 3.87 to 0.31, Dreamy
3.27 to 0.27, Bösendorfer VC Mono 2.79 to 0.16, J. Frenzel Close Mic 1.94
to 0.27), none worse; 30 parts better, 5 worse (by 0.16 at most). The one
at 5 or more: W2 Bowed 12.9.

Then the per-key cap walks the key's voices newest first, as the trial's
(`full.mid`, measured 2026-11-19): outside Syngular and the Classical
Guitar, 644 of 725 presets same, 59 borderline, 21 audible, 1 at 5 or more
(all 800: 646, 60, 24, 29, 41); five presets better (U4 Bowed 3.36 to
2.00, Steel Drum dampers 1.54 to 0.33, Vibraphone V-M Bowed 1.42 to 0.57,
Kalimba Spacey 0.88 to 0.48), none worse; 9 parts better, none worse.

Then a note-off starts the release of the newest voice whose age has
reached its jack delay, a bounce's remainder not counted (`full.mid`,
measured 2026-11-19): outside Syngular and the Classical Guitar, 645 of
725 presets same, 59 borderline, 21 audible, none at 5 or more (all 800:
647, 60, 24, 28, 41); W2 Bowed 12.88 to 0.85, none worse; 4 parts better,
none worse.

Then a voice retunes to the governor's factor of the block whenever its
damping update changes something, the glide's run-out included
(`full.mid`, measured 2026-11-19): outside Syngular and the Classical
Guitar, 649 of 725 presets same, 58 borderline, 18 audible, none at 5 or
more; 34 presets better (MKII Paddy 3.14 to 0.91, New Age Dreams 2.00 to
0.15, Stage EP 1.54 to 0.09, Dogs EP 2.07 to 0.64), 2 worse (MKII
Jazzrocker 0.35 to 2.49, a steal's 0.01 % tie in the over-polyphony part;
YC5 Focus 0.24 to 0.30).

Then the Clavinet's engaged damper holds its strike glide at the
vibrato's factor while the key is down or the buff on (`full.mid`,
measured 2026-11-19): outside Syngular and the Classical Guitar, 652 of
725 presets same, 56 borderline, 17 audible, none at 5 or more (all 800:
654, 57, 20, 28, 41); eleven presets better (Clavinet D6 Stage 2.90 to
1.24, BD 1.59 to 0.27, Dirty 1.58 to 0.28), none worse; 39 parts
better, one worse (Clavinet D6 Warm Amp's pedal sweep 0.79 to 1.07).

Then a note's own fade takes the reference row's slowest damping off its
90 dB (`full.mid`, measured 2026-11-19): outside Syngular and the
Classical Guitar, 658 of 725 presets same, 52 borderline, 15 audible,
none at 5 or more (all 800: 660, 53, 18, 28, 41); 30 presets better
(Steel Drum Bowed 4.55 to 0.56, Spacedrum dampers hand played 2.13 to
0.21, dreamy hand played 1.42 to 0.17, Marimba Original 1.22 to 0.03),
none worse; 128 parts better, none worse.

Then a voice struck under the buff stop keeps its blooming for the note-on
build (`full.mid`, measured 2026-11-19): outside Syngular and the
Classical Guitar, 661 of 725 presets same, 49 borderline, 15 audible, none
at 5 or more (all 800: 663, 50, 18, 28, 41); 22 presets better (Tank Drum
thin metal dampers 1.39 to 0.03, dreamy II 1.10 to 0.05, thin metal 1.39
to 0.94), none worse; 32 parts better, none worse.

Then the wah's LFO rate ramp starts at 1 Hz (`full.mid`, measured
2026-11-19): outside Syngular and the Classical Guitar, 667 of 725
presets same, 43 borderline, 15 audible, none at 5 or more (all 800: 669,
44, 18, 28, 41); eight presets better (W1 Wah 1.71 to 0.09, W2 Wah 1.25
to 0.05, Clavinet D6 Auto-Wah 1.81 to 0.26), none worse; 149 parts
better, none worse.

Then the pitch smoother steps through a voice's start delay (`full.mid`,
measured 2026-11-19): outside Syngular and the Classical Guitar, 667 of
725 presets same, 43 borderline, 15 audible, none at 5 or more (all 800:
669, 44, 18, 28, 41); Concert Harp Bowed better (4.27 to 2.61, its
pitch-bend part 3.93 to 1.69), none worse; 2 parts better, none worse.

Then the coupled modes' roots come from the trial's companion-matrix QR
(`full.mid`, measured 2026-11-19): outside Syngular and the Classical
Guitar, 673 of 725 presets same, 38 borderline, 14 audible, none at 5 or
more (all 800: 675, 39, 17, 28, 41); 20 presets better (C. Bechstein Under
Lid 2.39 to 0.20, HB Steinway D Cinematic 1.28 to 0.53, K2 Player Clean
1.07 to 0.47), none worse; 84 parts better, none worse.

Then a voice's damper runs through its start delay once its jack
countdown has passed, with its damper noise, and bounces take the note-on
event's value (`full.mid`, measured 2026-11-20): outside Syngular and the
Classical Guitar, 675 of 725 presets same, 38 borderline, 12 audible, none
at 5 or more (all 800: 677, 39, 17, 27, 40); four presets better (Concert Harp Bowed 2.61 to 1.05, Ruckers
L8' + U8' + 4' 1.54 to 0.42, U8' 1.35 to 0.64, U4 Bowed 2.00 to 1.75),
none worse; 18 parts better, one worse (Concert Harp Bowed's tail 0.12 to
0.17).

Then the Velocity Offset bends the response's output, and a voice's
silence counts through its start delay, a bounce held by neither its
waiting release nor its unplayed players (`full.mid`, measured
2026-11-20): outside Syngular and the Classical Guitar, 676 of 725 presets
same, 37 borderline, 12 audible, none at 5 or more (all 800: 678, 38, 17,
27, 40); three presets better (U4 Bowed 1.75 to 1.10, K2 Sweet 1.01 to
0.44, K2 a la Flanagan 0.56 to 0.25), none worse; three parts better, none
worse.

Then a muted voice weighs nothing in the damper's 1.5× rule and its silence
counts its second source (`full.mid`, measured 2026-11-20): outside
Syngular and the Classical Guitar, 678 of 725 presets same, 36
borderline, 11 audible, none at 5 or more (all 800: 680, 37, 16, 27, 40);
three presets better (Ruckers L8' Bowed 3.27 to 0.32, Player 0.99 to
0.19, L8' 1.51 to 0.97), none worse; 21 parts better, none worse.

Then the bend wheel lands on the simplest decimal of its MIDI step, as the
trial's bend parameter does (`full.mid`, measured 2026-11-20): outside
Syngular and the Classical Guitar, 685 of 725 presets same, 29
borderline, 11 audible, none at 5 or more (all 800: 687, 30, 16, 27,
40); 341 presets better (Xylophone Bowed 1.65 to
0.06, I. Besendorfer Close Mic 1.50 to 0.26, SK-EX New Age 1.24 to 0.06),
none worse; 2133 parts better, two worse and below 1.

Then the harp reverb's pedal measure averages every playable key, the
demo-muted ones too, as the trial's network records (`full.mid`, measured
2026-11-20): outside Syngular and the Classical Guitar, 687 of 725
presets same, 28 borderline, 10 audible, none at 5 or more (all 800: 689,
28, 16, 27, 40); 134 presets better (S. Erard 440 1.30 to 0.03, Recording
1.22 to 0.05), one worse and below 1 (MKII Piano Bass Gritty 0.30 to
0.42); 1113 parts better, three worse and below 0.5.

Then the idle's awake time runs on the 64-frame grid (`full.mid`, measured
2026-11-20): outside Syngular and the Classical Guitar, 689 of 725
presets same, 26 borderline, 10 audible, none at 5 or more (all 800: 691,
27, 15, 27, 40); 16 presets better (Pianet N Metalizer 2.00 to 0.01, Basic
1.41 to 0.02), none worse; 223 parts better, none worse.

Then a voice is silent only when each of its planes is (`full.mid`,
measured 2026-11-21): outside Syngular and the Classical Guitar, 692 of
725 presets same, 24 borderline, 9 audible, none at 5 or more (all 800:
694, 25, 14, 27, 40); 19 presets better (C. Bechstein Neidhardt III 2.50
to 0.15, B. VC Player 1.43 to 0.04), one worse and below 1 (YC5 Felt I
0.06 to 0.28); 29 parts better, one worse.

## The sixteen channels and MPE's zones, 2026-11-24

`full.mid` plays channels 1 to 4 only, so two more files play what it
leaves out. `channels.mid` (23.8 s, keyed instruments): a note on each of
the sixteen channels, the bend wheel of four channels in turn under four
held notes, the sustain sent on channel 10 and the sostenuto on 16 over
notes of other channels, an MPE lower zone with all fifteen members (each
bent, pressed and slid on its own), both zones at once with each manager's
bend, and plain playing once the zones are closed. `organ_channels.mid`
(26.1 s): notes on channels 5 to 16, pedals from other channels, the mod
wheel, volume and expression, the bend wheel and both pressures, and
all-notes-off sent on another channel than the keys'.

What they found, each measured on the trial and then matched:

- The trial plays nothing a file sends on channel 10, notes or pedals
  (`--midi-channel all` and `--midi-channel 10` alike). Ours played it:
  `channels.mid` scored 20 or more on 776 of 800 presets. With the channel
  left out (`Score::from_file`): 710 same, 18 borderline, 14 audible, 37
  clearly, 21 very; with the MPE keys moved (below): 716, 23, 17, 24, 20.
- The organ trial's "Four keyboards" maps three controllers beside the notes and
  the program change (`organ::engine::midi`): 1 is the crescendo pedal and
  11 the first expression box's pedal, on any channel, and 123 lets go of
  its own channel's keyboard. Ours mapped none.
- Moving the crescendo pedal under a running tremulant that has no
  crescendo stages restarted the tremulant's shape (Baroque Church - Solo:
  10 to 29 on six probes, 0.0 after).

`organ_channels.mid`, 56 presets: 41 same before the crescendo and
expression fixes, 52 after; French Puget I (10.0), A Clockwork Organ
(4.2), Is That A Synth ?! (3.2) and Neo-Classical Church (2.5) remain, all
in the all-notes-off part. `organ.mid`: all 56 below 1, no part changed.
`full.mid`: 696 same, 23 borderline, 14 audible, 27 clearly, 40 very.

Left open on `channels.mid`, outside Syngular (36 presets at 1 or more)
and the Classical Guitar (19):

- 22 of the 28 harp presets score 1 to 4.3, mostly on the per-channel
  bends and the pedals from other channels;
- four Glockenspiel presets score 1 to 2.8 on the MPE and pedal parts;
- U4 Bowed (4.5), Xylophone Bowed (3.7) and W2 Bowed (2.7) (see below);
- The organ trial's controller 120 (any channel) gives digital silence until the
  next note; ours has no such reset and does not map it.

**The Bowed presets and the demo's silent keys.** The Bowed preset of ten
instruments first scored 4 to 10 on the two MPE parts. Not MPE: without the
pressure, the slide and the zone messages the score stays, and single notes
and pairs under any bend match (0.0 to 0.04). A note struck while its
channel is bent more than half a semitone towards key 42, 44 or 46, which
the demo silences, sounds unlike itself in the trial: on NY Steinway D
Classical key 43 struck at -75 cents scores 12 and key 48 at the same bend
0.0 (at -37 cents key 43 scores 0.0, and key 86 between the silent 85 and
87 scores 0.01 both ways). A Bowed preset is made of hammer bounce, which
strikes all through a bend, so it shows most there. The trial's side of
this is the demo's stripped key rows, not something to port; where it reads
them is not traced. `channels.mid`'s fifteen MPE keys now stand clear of
the silent keys' neighbours (`MPE_KEYS` in `make_midi.py`). After that five
of the ten are below 1; NY Steinway D Bowed (1.5), Steel Drum Bowed (1.6)
and the three listed above remain.
