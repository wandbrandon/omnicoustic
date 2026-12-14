# The piano trial's settings against Omnicoustic

Every control in the piano trial's (9.2.5) interface, panel by panel, in the order of its own window. The list comes from the trial's `ui/interface.build.xml` and its manual. I could not capture the running trial's window in this environment, so nothing here was checked by clicking through the trial itself.

The window is one node graph (MIDI, Bounce, Note effects, the instrument with its tabs, Microphones, the effects, Reverb, Output), each control on its node. **App** is whether the Omnicoustic window has a control for it. **Engine** is whether our sound engine uses it:

| Mark | Meaning |
|---|---|
| ✅ | In the app, and it changes the sound. |
| 🟡 | The engine uses it, but the app has no control. It works today only if a preset already sets it. |
| 🖼 | The app shows a control, but it does nothing or is only a picture. |
| ❌ | Missing from both the engine and the app. |
| n/a | The trial's own licensing or demo machinery, not needed. |

**How the engine column was checked:** "heard" means I rendered a short passage with the setting changed and compared it with the original, on some of NY Steinway D, MKII, Concert Harp, Vibraphone, Ruckers, Clavinet, Syngular and the guitar (2026-11-02). "Read" means the code reads the value from the preset, and the trial comparison covers presets that use it, but I did not A/B that one setting by itself. A setting only counts as heard on the instruments where it applies: Pickup Symmetry does nothing on a Steinway, in the trial too.

## Top toolbar

| Control | App | Engine | Notes |
|---|---|---|---|
| Note Edit (per-note values) | 🟡 | Read | The engine reads per-note curves. Nothing edits them. |
| Layers | 🟡 | Read | Layered presets play. Nothing builds or edits them. |
| Morphing | ❌ | ❌ | Not built. The Morphing parameter does nothing. |
| Options | ❌ | | See [Options](#options). |
| Help | 🖼 | | A list of keys and gestures. No manual. |
| Favourite | ❌ | | |
| Preset name and menu | ✅ | | The name opens the library: the instruments, and beside them the current instrument's factory presets and the ones you saved. |
| Previous and next preset | 🖼 | | They step through instruments, not presets. |
| Preset manager (search, sort, banks, metadata) | ❌ | | |
| Save | ✅ | | Always writes a new numbered file. No Save As or naming. |
| Copy, Paste | ❌ | | |
| Freeze | ❌ | | |
| Randomize | ❌ | | |
| Undo, Redo | ❌ | | |
| A/B switch, A/B copy | ❌ | | |

## Main panel

| Control | App | Engine | Notes |
|---|---|---|---|
| Volume | ✅ | Heard | |
| Dynamics | ✅ | Heard | |
| Limiter switch | ✅ | Heard | On the Output node, with Sharpness, Threshold and Gain. |
| Level meter and clip light | ✅ | | The Output node's meter. No clip light. |
| Mics & Mix | ✅ | | The Microphones node. |
| Diapason shortcut | ✅ | Heard | A knob limited to 415–466 Hz, not the trial's menu. |
| Condition (Mint to Worn) | ✅ | Heard | Not all of the trial's Condition terms are ported yet. |
| Condition seed | ✅ | Heard | The Variation knob under Condition. Only audible with Condition above 0. |
| Panic | ✅ | | |
| Graphical keyboard on/off | n/a | | The instrument node shows the keys. |
| Chord recognizer | ✅ | | Always on. |
| Harpsichord registers | 🖼 | Read | The buttons switch only themselves. The engine has the register event. |
| MIDI mappings shortcut | ❌ | | |
| Store pedal positions in preset | ❌ | | Pedal Recall does nothing in the engine. |

### Velocity panel

| Control | App | Engine | Notes |
|---|---|---|---|
| Velocity curve | 🖼 | Read | The graph is a drawn formula, not the preset's curve, and can't be edited. |
| Note-off, Pedal curves | 🟡 | Read | |
| Aftertouch curve and modes | ❌ | ❌ | No aftertouch input reaches the engine. |
| Velocity Offset | ✅ | Heard | The Velocity knob on the MIDI node. |
| Damper Velocity Threshold | ✅ | Read | The Damper knob on the MIDI node. Needs the pedal down, so my A/B passage did not reach it. |
| Reversed Sustain | 🟡 | Heard | |
| Keyboard calibration | ❌ | ❌ | |
| Reset curve | ❌ | | |
| Global curves (G) | ❌ | ❌ | |

### Pedals

| Pedal | App | Engine | Notes |
|---|---|---|---|
| Sustain | ✅ | Heard | Half-pedalling works from a MIDI keyboard or file. The app's button is on or off. |
| Soft | ✅ | Heard | |
| Sostenuto | ✅ | Read | |
| Harmonic | 🟡 | Read | MIDI CC 69 plays it. No button in the window. |
| Super Sostenuto, Rattle, Buff Stop, Celeste, Pinch Harmonic, Glissando, Mozart Rail, Thunder | 🟡 | Read | Used when a preset assigns them to a pedal. Felt Thickness is the celeste's amount. |
| Harp pedals | 🖼 | Read | Drawn on the harp but not clickable. |

## Tuning panel

| Control | App | Engine | Notes |
|---|---|---|---|
| Diapason | ✅ | Heard | |
| Temperament menu | 🟡 | Read | The engine plays the preset's scale. No menu, and no list of temperaments in the app. |
| Advanced tuning (Scala files, keyboard mapping, retuning technique, Harmonic stretching) | ❌ | Partly read | Stored scales and maps play. No import or editing. |
| Unison width | ✅ | Heard | |
| Unison balance | ✅ | Heard | Only where a note has three strings. |
| Octave stretching | ✅ | Heard | |
| Stretch tuning roughness | ✅ | Heard | |
| Direct sound duration | ✅ | Heard | Silent on some instruments, such as MKII. |
| Smear (Syngular) | ✅ | Heard | |
| Coupling graph | ❌ | | A display only. |

## Voicing panel

| Control | App | Engine | Notes |
|---|---|---|---|
| Hammer hardness | ✅ | Heard | |
| Piano, Mezzo, Forte hardness | ✅ | Heard | |
| Spectrum profile (8 bars) | 🟡 | Read | |
| Hammer noise | ✅ | Heard | |
| Hammer tone | ✅ | Heard | |
| Soft pedal level | ✅ | Heard | |
| Pickup symmetry, Pickup distance | 🟡 | Heard | MKII. |
| Vibrato and tremolo on the main panel (Syngular) | 🟡 | Heard | |
| Clavinet pickups (AB, CD) | 🟡 | Heard | |
| Clavinet Brilliant, Treble, Medium, Soft | ❌ | Silent | In the trial they load an equalizer curve, and the curve editor doesn't exist here. |

## Design panel

| Control | App | Engine | Notes |
|---|---|---|---|
| Impedance, Cutoff, Slope | ✅ | Heard | Three knobs instead of the trial's XY pad. |
| String length | ✅ | Heard | |
| Strike point | ✅ | Heard | |
| Strike point humanize | 🟡 | Read | |
| Sympathetic resonance | ✅ | Heard | |
| Duplex scale | ✅ | Heard | Silent on instruments without one. |
| Quadratic effect | ✅ | Heard | |
| Blooming energy, inertia | 🟡 | Heard | |
| Tine noise (hammer) | 🟡 | Heard | MKII. |
| Tine noise (damper) | ✅ | Heard | The Dampers knob under Action. |
| Syngular Attack | 🟡 | Heard | Decay, Release, Cutoff, Slope and Harmonicity are the same parameters as Impedance, Damping Duration and String Length, without Syngular's own names in the app. |
| External audio input | ❌ | ❌ | |

## Action panel

| Control | App | Engine | Notes |
|---|---|---|---|
| Action noises switch | ✅ | Heard | |
| Damper noise | ✅ | Heard | |
| Damper position | ✅ | Heard | |
| Damping duration | ✅ | Heard | |
| Last damper | ✅ | Heard | |
| Mute | 🟡 | Heard | |
| Key release noise | ✅ | Heard | |
| Pedal noise | 🟡 | Heard | |

## Mallet bounce

| Control | App | Engine | Notes |
|---|---|---|---|
| Switch, Delay, Velocity sensitivity, Delay loss, Velocity loss, Humanization | ✅ | Heard | The Bounce node; adding or removing it is the switch. |
| Attack envelope (Bounce Envelope) | 🟡 | Heard | |
| Tempo sync | 🟡 | Heard | Assumes 120 BPM: nothing feeds it a tempo. |

## Equalizer

| Control | App | Engine | Notes |
|---|---|---|---|
| Switch | ✅ | Heard | Only where the preset's curve isn't flat. |
| Res Dur | ✅ | Read | The Resonance knob under Tone. |
| Curve editor, Res Eq | 🟡 | Read | |

## Note effects

| Control | App | Engine | Notes |
|---|---|---|---|
| Rate, Onset, Vibrato depth, Tremolo depth | ✅ | Heard | The Note effects node. |
| Shape, Phase lock, Vibrato offset | 🟡 | Heard | |
| Attack envelope | ✅ | Heard | |
| Modulation phase, Tremolo relative phase | 🟡 | Read | No difference in my passage. They may need Phase Lock on, which I did not test. |
| Mono | 🟡 | Heard | |
| Legato, Portamento | 🟡 | Read | My passage has no overlapping notes, so it couldn't show them. |

## Effects panel

| Control | App | Engine | Notes |
|---|---|---|---|
| Three effect slots and their switches | ✅ | Read | A node per effect, with its switch. Wiring one into another changes their order. |
| Tremolo, Wah, Chorus, Flanger, Phaser, Fuzz, Delay, Amp, Compressor, Compressor 2, EQ | ✅ | Read | Knobs on each effect's node; add one from + or a right-click. Which ones the check hears is in its report. |
| Noise and Air effects | ❌ | ❌ | In the trial's interface file, with no effect type in our engine. |
| Tempo sync | 🟡 | Read | Assumes 120 BPM. |
| Post effect gain | 🟡 | Heard | |
| Effect presets, FX rack presets, swap | ❌ | | |

## Reverb

| Control | App | Engine | Notes |
|---|---|---|---|
| Switch, Mix, Duration, Room size, Pre-delay | ✅ | Heard | |
| Room menu | 🟡 | Read | The preset's room plays. No menu. |
| Tone, Early reflections, Low cut | ✅ | Heard | |
| Impulse envelope, Resampling | ❌ | Silent | They belong to rooms the engine doesn't translate. |
| Load WAV impulse | ❌ | ❌ | |

## Mics & Mix panel

The Microphones node. Everything marked ✅ edits the preset's own microphones.

| Control | App | Engine | Notes |
|---|---|---|---|
| Instrument view with draggable mics | ✅ | Heard | The trial's manual shows top and front views. Ours is one tilted view. |
| Move a mic | ✅ | Heard | Drag it, with Option to raise it. Also three knobs in the inspector. |
| Turn a mic | ✅ | Heard | Drag its dot, or use Azimuth and Elevation. |
| Mic model (21 models, plus Line-out where the instrument has it) | ✅ | Heard | |
| Virtual head (binaural), head size and angle | ✅ | Heard (head mode) | Through the Binaural mic preset. Head size and angle not A/B'd by themselves. |
| Microphone enabled | ✅ | Heard | |
| Proximity compensation | ✅ | Heard | |
| Link mics | ❌ | | |
| Mic Presets | ✅ | | A–B, X–Y, ORTF and M–S from the manual, plus Binaural and the preset's own. The trial's own list isn't copied, and you can't save your own yet. |
| Mute, Solo | ✅ | Heard | |
| Volume, Pan | ✅ | Heard | |
| Left and right delay | ✅ | Heard | |
| Left and right polarity | ✅ | Read | Heard only when the mic reaches that channel. |
| Mic level meters | 🖼 | | Each strip's meter is the output's level through its fader, not the mic's own. |
| Mixed output volume, pan | ✅ | Heard | |
| More outputs (Add new output) | ❌ | Read | The engine routes to several buses. The app shows one. |
| Stereo width | ✅ | Heard | |
| Sound speed | ✅ | Heard | |
| Level and delay compensation | ✅ | Heard | |
| Lid position | ✅ | Heard | The Lid knob under Body, with the lid moving on screen. The trial also lets you drag the lid. |
| Zoom buttons | ❌ | | |

## Instrument-specific

| Control | App | Engine | Notes |
|---|---|---|---|
| Harp chromatic or diatonic | 🟡 | Heard | |
| Keyboard range extension | 🟡 | Heard | |
| Guitar body, legato, easy fingering | 🟡 | Heard | |

## MIDI player

The trial's standalone bar. None of it is in the window. `omnicoustic::Score` reads (`from_midi`), renders and writes (`to_midi`) MIDI files, which the command line uses.

| Control | App | Notes |
|---|---|---|
| Play, Stop, Backward, Forward, Auto-repeat, playback speed | ❌ | |
| Record | 🖼 | The MIDI recorder switch on the open MIDI node records nothing. |
| Metronome | ❌ | |
| Sequence view, piano roll | ❌ | |
| Load MIDI file, playlist | ❌ | |
| Audio export (WAV, FLAC, MP3) | ❌ | The command line writes WAV. |
| Recently played archive | ❌ | |

## Options

| Section | Control | App | Engine | Notes |
|---|---|---|---|---|
| Devices | Audio device, sample rate, buffer | ❌ | | Always the default output. |
| Devices | MIDI keyboard input | ✅ | Heard | Every device connects by itself, also when plugged in later, on any channel. The open MIDI node lists them with an on/off switch. The choice isn't remembered between runs. |
| MIDI | Mappings, dialect, channel filter, MIDI tuning | ❌ | | Notes and CC 64, 66, 67, 69, 120 and 123 are fixed. Aftertouch and pitch bend are ignored. |
| MIDI | Transpose | 🖼 | | Z and X shift the computer keyboard by octaves. |
| Perf | Multicore | ❌ | Read | `Player::set_threads`. |
| Perf | Internal sample rate | ❌ | Read | |
| Perf | Max polyphony | ❌ | Read | `Player::set_polyphony`. |
| Perf | Keep CPU hot, overload detection, load meters | ❌ | | |
| Interface | Size, language, tooltips, focus highlight, coloured keys, touch mode, keyboard shortcuts | ❌ | | Pressed keys are always coloured. |
| Folders | Presets, MIDI files | ❌ | | |
| About, Add-ons, Activation | | n/a | | |

## Parameters that have no audible effect anywhere

These are in the preset format, but no test changed the sound: Lid switch, Wall distance, Wall reflection, Pedal Recall, Virtuosity, External Audio Mix and Tone, Aftertouch Sensitivity, Felt Thickness, Reverb Envelope, Reverb Resampling, Morphing. Some may only act under conditions I did not test.

## Knobs that do nothing on some instruments

`scripts/ui/check.sh` turns every knob on every instrument and lists the ones
the sound ignores, even with what they depend on switched on. On 2026-11-03,
against the trial's defaults for the 52 instruments:

- **The trial ignores them too (78 cases):** Tone's On where the preset's
  equalizer is flat; Release and Dampers where there is no key or damper to make
  the noise; Reflections and Speed on line-out electric pianos; four Bounce
  settings on the Steingraeber.
- **The trial won't let them be changed, so this is not compared (117 cases):**
  Balance, Last damper, Duplex, Direct sound, Position, String length, Lid,
  Quadratic, Soft level, Damping, Unison, and Forte, Hammer noise and Hammer tone
  on the Sawtooth. Each is a part the instrument may not have.
- **Not in the trial's remote control, so not compared (27 cases):** Roughness,
  and Damper on instruments without dampers.


# The organ trial's settings against Omnicoustic's organ

The list is the organ trial's (2.1.2) own: the 559 parameters its remote control reports for Baroque Cathedral I (2026-11-27), by group, with its three MIDI mappings. I did not capture its window, so its panels' layout is not compared, only what can be set. Marks as above. "Heard" is `every_setting_of_an_organ_is_heard` in `crates/omnicoustic/tests/organ.rs`: each parameter moved, the preset prepared again, a held note compared with the original.

| Organ trial | App | Engine | Where in the window |
|---|---|---|---|
| Volume | ✅ | Heard | Output node. It glides while notes sound. |
| Noise Volume | ✅ | Heard | The organ's node, and its Action section. |
| Diapason | ✅ | Heard | The organ's node, and its Tuning section. |
| Temperament (14) | ✅ | Heard | Tuning section, a knob over the fourteen. Not in the remote control's list; the preset stores it. |
| Stop switches (50) | ✅ | Heard | Each keyboard's section. |
| Stop Volume, Detune, Chiff, Brightness, Air Noise, Wind Jitter, Tremulant | ✅ | Heard | Beside the keyboard's stops, for the stop touched last (the right button shows a stop's without switching it). |
| Stop Reverb Mix | 🟡 | Heard | A parameter (`stop_K_S_reverb_mix`), no knob. |
| Per-key curves of the stop settings | 🟡 | Read | The preset's curves play. Nothing edits them. |
| Division Gain, Box Presence (4 each) | ✅ | Heard | Beside each keyboard's stops. |
| Division equalizer (3 bands each) | 🟡 | Read | |
| Coupler, solo coupler and tremulant switches, Tutti | ✅ | Heard | Console section. |
| Tremulant Rate, Amplitude, Shape, Skew (4 each) | ✅ | Heard | Console section, for the tremulant touched last. |
| Expression pedals (3), Crescendo pedal | ✅ | Heard | Console section; MIDI controllers 11 (first box) and 1. |
| Expression box gains and shelf (6 values each) | 🟡 | Read | |
| Combinations | 🟡 | Read | A program change recalls one under "Four keyboards". No buttons, and nothing stores one. |
| Crescendo stages | 🟡 | Read | The preset's stages play. Nothing edits them. |
| Reverb switch, Mix, Duration, Room, Pre-delay, Early reflections, Tone | ✅ | Heard | Reverb node. |
| Reverb Envelope, Resampling | 🟡 | Read | |
| Limiter | ✅ | Heard | Output node. |
| Microphones and output routing | 🟡 | Read | The organ's stage places and hears its pipes; the Microphones node is not shown for it. |
| MIDI mappings: One keyboard simple, One keyboard split, Four keyboards | ✅ | | MIDI node, opened. The session starts an organ on the first, as the trial does. |
| MIDI learn, saved mappings | ❌ | ❌ | |

Left out on purpose, as the trial's own limits and not the instrument's: its silenced keys (ours sound; `Instrument::set_trial_mute` keeps them silent only for comparisons), and the settings its demo locks.

Ours and not the trial's: controller 64 holds the keys down and 66 holds those down when it is pressed, and the window has a Sustain button. The trial's mappings leave both unmapped.

# The reference violin's settings against Omnicoustic's violin

The list is the reference violin's (3.12.4) own: the 140 parameters its plug-in reports to a host (2026-12-01), by group. I did not capture its window, so its panels' layout is not compared, only what can be set. Marks as above. "Heard" is the violin's test file (`fixtures/midi/violin.mid`, 169 parts with their settings in `violin.settings.tsv`): each part plays under the setting and is scored against the reference's render of it by audibility. A violin preset holds the engine's settings as they are, so every one of them is a parameter of the preset (`crates/violin/src/preset.rs`) that a host or a saved preset can set; **App** says whether the window has a control for it.

| Reference violin | App | Engine | Where in the window |
|---|---|---|---|
| Expression, Vibrato Depth | ✅ | Heard | The violin's Player section and its node; they play at once, without preparing again. MIDI controllers 11 (or 2) and 1. |
| Vibrato Rate, Random Rate, Fade In | ✅ | Heard | Left hand section. Controller 19 plays the rate. |
| Bow Pressure, Bow/Pizz Position, Pressure Accent, Attack Ramp Speed | ✅ | Heard | Bow section; the first two also on the node. |
| Rosin, Bow Noise, Random Bow Amount, Dynamic Transitions | ✅ | Heard | Bow section. |
| Interactive Bow Compensation, Bowing Sensitivity, Bow Lift, Bow Start, Keep Bow Direction, Attack Control, Staccato Interval Time | 🟡 | Heard | Parameters (`bow_compensation`, `bowing_sensitivity`, `bow_lift`, `bow_start`, `keep_bow_direction`, `attack_control`, `staccato_time`), no knob. |
| Play Mode (Bow, Pizzicato, Col Legno), Bow Polyphony, Harmonics, Tremolo, Sordino, Strings Model, Alternate Fingering, Gesture Mode | ✅ | Heard | Playing section, each choice a chip that steps through its values (the right button steps back). |
| Double/Hold String Selection, Harmonics 4 Control, Tremolo Mode, Tremolo Min Speed, Auto Poly Detection Time | 🟡 | Heard | Parameters (`string_pair`, `harmonics_control`, `tremolo_pace`, `tremolo_speed`, `chord_window`), no knob. |
| Advanced Legato, Portamento Max Time, Portam/Split Ratio, Random Finger | ✅ | Heard | Left hand section. |
| Portamento Control, Portamento Time | 🟡 | Heard | Parameters (`glide_control`, `glide_time`), no knob. |
| String Resonance, Open Strings, Mono Cross-String Muting | ✅ | Heard | Strings section. |
| Pizz/C.Legno Tone, Pizzicato Fingerboard Interference | ✅ | Heard | Strings section. |
| Pizz/C.Legno Poly, Pizz/C.Legno Control | 🟡 | Heard | Parameters (`pluck_crossing`, `pluck_strength`), no knob. |
| Instrument Body (13 bodies) | ✅ | Ours | Player section, a switch per body. The bodies are our own (Classic, Bright, Dark, Plain), not the reference's: Classic is fitted to the third-octave band levels of the reference's default body (within 1 dB from 200 Hz to 10 kHz on the test file, and 13.4 JND from it by audibility where the plain bodies are 9.8 apart), the others are voiced by hand, Plain is the reference's DRY body as measured. |
| EQ (switch, Low, Mid, Mid Frequency, High), Timbral Correction (switch, two harmonics' gains) | ✅ | Heard | Tone section. |
| Timbral Correction's harmonic numbers | 🟡 | Heard | Parameters (`timbre_a`, `timbre_b`), no knob. |
| Master Tune, Transpose, Temperament, Pitch Bend Up and Down, String Tuning | ✅ | Heard | Tuning section. |
| Strings' intervals (three), Micro Tuning (twelve switches and values, Root, Maqam) | 🟡 | Heard | Parameters (`string_interval_1` to `_3`, `micro_c` …, `micro_root`), no knob. Maqam holds the root at C, which is `micro_root` at C. |
| Main Volume, Pan Pot | ✅ | Heard | Output node (Volume); the pan is a parameter (`pan`) and controller 10. |
| Early Reflection Gain, Reverb Mix | ✅ | Heard | Strings section (Reflections, Ambience): the instrument's own small ambience. Our factory presets leave it off and play in a library room instead. |
| Reverb Time | 🟡 | Heard | Parameter (`ambience_time`), no knob. |
| Room simulator (Absorption, Room Size, Mic Position, Source Distance and Angle, Delay Mode, Modulation, Mics Spread, Ambience Amount, its switch), Pan Pot Type, Main Volume Processing | ❌ | ❌ | Not built. The violin plays in the library's rooms, the piano's: the Reverb node with its switch, Mix, Duration, Room, Pre-delay, Reflections, Tone and Low cut. |
| MIDI Channel, MIDI Profile (MPE), Sustain pedal's role, Breath Controller mode and Attack Sensitivity | 🟡 | Heard | Parameters (`midi_channel`, `midi_profile`, `pedal`, `breath_switch`, `breath_sensitivity`), no control; the factory presets Violin Breath and Violin MPE set them. Under MPE the newest key's channel bows: its pressure is the expression, its controller 74 the bow's pressure, its bend the finger. the reference's own MPE handling was not measured beyond its smoothing. |
| Key switches (octave, channel, velocity remap, page, bow key, micro-tuning keys and their reset) | 🟡 | Heard | Parameters (`key_switches`, `key_switch_…`), no control. Not ported: the guard against a key-switch octave that overlaps the played range, and the page setting's return to the first page when the page key is released. |
| Breath Ctrl Hi-Res Threshold, Wind Controller Release Mode, Note Off Velocity, Expression String Release Muting, Cavit Scale | n/a | | Each left the reference's own render unchanged in the test. |
| Sustain, Panic, Velocity, Pitch Bend, Manual Bowing, Sustain Ramp (as host parameters) | 🟡 | | Played from MIDI (controller 64, all-notes-off, the keys, the wheel, the key switches); not parameters. |
| Programs (factory presets) | ✅ | Ours | Twelve of our own in the library, in the window's preset list. |
| Debug sliders, Bypass | n/a | | |

Ours and not the reference's: the library's rooms after the instrument, and the body chosen while a note sounds.
