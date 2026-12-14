#!/usr/bin/env python3
"""Writes the test MIDI files every preset is rendered with.

    make_midi.py            -> fixtures/midi/full.mid, channels.mid, organ.mid,
                               organ_channels.mid, held_chord.mid, violin.mid

full.mid exercises every control both engines take, one part each: notes
over the whole keyboard and velocity range, release velocities, held notes
and decays, re-strikes and trills, chords, the four pedals (sustain fully,
half down and stepped through, sostenuto, soft, harmonic), more voices than
the polyphony limit, fast runs, pitch bend and its range (RPN 0), the mod
wheel, volume and expression, channel and key pressure, MPE, and silence at
the end for the tails.

channels.mid plays what full.mid leaves to channel 1: a note on each of the
sixteen channels, bends and pedals sent on other channels than the notes',
an MPE zone with all fifteen members, both zones at once and the manager
channel's bend. organ_channels.mid sends the organ what its four keyboards'
channels don't cover: notes on channels 5-16, pedals and controllers from
other channels, the bend wheel, pressure and all-notes-off.

Next to each it writes NAME.sections.tsv, the start (s) and name of each
part of the test, for `compare --sections`.

The trial's demo silences some keys; each is replaced by the key above.
"""
import os
import struct

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))

# Keys the trial's demo plays silent (9.2.5, measured 2026-11-15 by playing
# each key alone): 42, 44, 46, 85, 87, 90, 92, 94 on every instrument, and
# on the guitar, which sounds an octave down, 73, 75, 78, 80, 82.
DEMO_SILENT = {42, 44, 46, 73, 75, 78, 80, 82, 85, 87, 90, 92, 94}
SUSTAIN, SOSTENUTO, SOFT, HARMONIC = 64, 66, 67, 69


def write_midi(path, events):
    """A one-track standard MIDI file at 120 bpm (960 ticks per second) from
    (seconds, message) pairs; at one instant note-ons come after the rest."""
    events = sorted(events, key=lambda e: (e[0], e[1][0] & 0xF0 == 0x90))
    track, last = bytearray(b"\x00\xff\x51\x03" + (500000).to_bytes(3, "big")), 0
    for seconds, message in events:
        tick = round(seconds * 960)
        delta, last = tick - last, tick
        varlen = [delta & 0x7F]
        while delta > 0x7F:
            delta >>= 7
            varlen.append((delta & 0x7F) | 0x80)
        track += bytes(reversed(varlen)) + message
    track += b"\x00\xff\x2f\x00"
    header = b"MThd" + struct.pack(">IHHH", 6, 0, 1, 480)
    with open(path, "wb") as f:
        f.write(header + b"MTrk" + struct.pack(">I", len(track)) + track)


class Score:
    def __init__(self):
        self.events = []  # (seconds, bytes)
        self.sections = []  # (seconds, name): where each part of the test starts

    def section(self, t, name):
        self.sections.append((round(t, 3), name))

    def note(self, t, key, velocity, duration, release=0):
        if key in DEMO_SILENT:
            key += 1
        self.events.append((t, bytes([0x90, key, velocity])))
        self.events.append((t + duration, bytes([0x80, key, release])))

    def cc(self, t, number, value):
        self.events.append((t, bytes([0xB0, number, value])))

    def raw(self, t, *message):
        self.events.append((t, bytes(message)))


def full():
    s = Score()
    t = 0.05  # clear of the render's first block
    # 1. The keyboard: every third key from A0 to C8, short and loud.
    s.section(t, "keyboard")
    for key in range(21, 109, 3):
        s.note(t, key, 90, 0.18)
        t += 0.2
    # 2. Velocity ladders at C2, C4 and C6.
    t += 0.5
    s.section(t, "velocity")
    for key in (36, 60, 84):
        for velocity in (1, 16, 32, 48, 64, 80, 96, 112, 127):
            s.note(t, key, velocity, 0.2)
            t += 0.25
    # 3. Release velocities on held notes.
    t += 0.5
    s.section(t, "release velocity")
    for release in (1, 64, 127):
        for key in (48, 72):
            s.note(t, key, 80, 0.5, release)
            t += 0.7
    # 4. Long holds: a soft chord and a loud low note decaying, then released.
    t += 0.3
    s.section(t, "long holds")
    for key in (48, 55, 60, 64):
        s.note(t, key, 45, 3.0)
    s.note(t, 28, 110, 3.5)
    t += 4.0
    # 5. Re-strikes of a ringing key (fast and slower) and a trill.
    s.section(t, "re-strikes")
    for gap in (0.05, 0.12, 0.3):
        for i in range(6):
            s.note(t + i * gap, 60, 70 + 5 * i, gap * 0.9)
        t += 6 * gap + 0.4
    for i in range(16):
        s.note(t + i * 0.07, 72 + (i % 2) * 2, 80, 0.065)
    t += 16 * 0.07 + 0.5
    # 6. Sustain pedal: down, arpeggio, half pedal, re-pedal, up.
    s.section(t, "sustain pedal")
    s.cc(t, SUSTAIN, 127)
    for i, key in enumerate((36, 43, 52, 60, 67, 76, 84)):
        s.note(t + 0.1 + 0.15 * i, key, 100, 0.12)
    t += 2.2
    s.cc(t, SUSTAIN, 64)  # half pedal
    s.note(t + 0.1, 48, 90, 0.2)
    t += 1.2
    s.cc(t, SUSTAIN, 0)
    s.cc(t + 0.15, SUSTAIN, 127)  # catch the tail again
    t += 1.0
    s.cc(t, SUSTAIN, 0)
    t += 1.0
    # 7. Sostenuto: hold a chord, latch it, let go, play over it, release.
    s.section(t, "sostenuto")
    for key in (40, 47, 52):
        s.note(t, key, 85, 0.6)
    s.cc(t + 0.3, SOSTENUTO, 127)
    for i, key in enumerate((72, 76, 79, 84)):
        s.note(t + 0.8 + 0.2 * i, key, 90, 0.1)
    s.cc(t + 2.2, SOSTENUTO, 0)
    t += 3.0
    # 8. Soft pedal, then the harmonic pedal.
    s.section(t, "soft pedal")
    s.cc(t, SOFT, 127)
    for i, key in enumerate((55, 60, 64, 67)):
        s.note(t + 0.15 * i, key, 90, 0.5)
    s.cc(t + 1.2, SOFT, 0)
    t += 1.6
    s.cc(t, HARMONIC, 127)
    s.section(t, "harmonic pedal")
    for i, key in enumerate((36, 48, 60, 72)):
        s.note(t + 0.1 * i, key, 100, 0.15)
    s.cc(t + 2.0, HARMONIC, 0)
    t += 2.6
    # 9. More voices than the polyphony limit: a pedalled cluster sweep.
    s.section(t, "over polyphony")
    s.cc(t, SUSTAIN, 127)
    for i in range(72):
        s.note(t + 0.02 * i, 24 + i, 95, 0.05)
    s.cc(t + 2.5, SUSTAIN, 0)
    t += 3.2
    # 10. Fast treble staccato and a white-key run down.
    s.section(t, "staccato and run")
    for i, key in enumerate((84, 88, 91, 96, 91, 88, 84, 79)):
        s.note(t + 0.08 * i, key, 120, 0.04)
    t += 1.0
    white = [k for k in range(96, 47, -1) if k % 12 in (0, 2, 4, 5, 7, 9, 11)]
    for i, key in enumerate(white):
        s.note(t + 0.035 * i, key, 75, 0.06)
    t += len(white) * 0.035 + 0.3
    # 11. Silence for the tails, then all notes off (it ends the render).
    t = pedal_sweep(s, t)
    t = controllers(s, t)
    s.section(t, "tail")
    s.cc(t + 3.0, 123, 0)
    return s


def pedal_sweep(s, t):
    """The pedals between up and down: the sustain stepped through the
    values a continuous pedal sends over a released chord and a re-struck
    note, then the soft and harmonic pedals held at half."""
    s.section(t, "pedal sweep")
    s.cc(t, SUSTAIN, 127)
    for key in (43, 50, 59, 67):
        s.note(t + 0.05, key, 85, 0.3)
    for i, value in enumerate((112, 96, 80, 72, 64, 56, 48, 40, 32, 16, 1, 0)):
        s.cc(t + 0.6 + 0.15 * i, SUSTAIN, value)
    s.note(t + 1.0, 55, 70, 0.4)
    t += 2.8
    s.cc(t, SOFT, 64)
    s.note(t + 0.05, 60, 80, 0.5)
    s.cc(t + 0.7, SOFT, 0)
    s.cc(t + 0.8, HARMONIC, 64)
    s.note(t + 0.85, 48, 90, 0.3)
    s.cc(t + 1.6, HARMONIC, 0)
    return t + 2.2


def controllers(s, t):
    """Every other control a player sends: pitch bend, the mod wheel,
    volume and expression, both pressures, the bend range (RPN 0) and MPE."""
    s.section(t, "pitch bend")
    # Pitch bend up, down and centre on a held note (14-bit, centre 8192).
    s.note(t, 60, 90, 2.0)
    for i, value in enumerate((8192, 12288, 16383, 8192, 4096, 0, 8192)):
        s.raw(t + 0.25 * i, 0xE0, value & 0x7F, value >> 7)
    t += 2.4
    # Mod wheel, volume, expression.
    s.section(t, "mod wheel, volume, expression")
    for number in (1, 7, 11):
        s.note(t, 64, 90, 1.2)
        for i, value in enumerate((0, 64, 127, 100)):
            s.cc(t + 0.25 * i, number, value)
        t += 1.6
    # Channel pressure and key pressure on held notes.
    s.section(t, "channel pressure")
    s.note(t, 67, 90, 1.2)
    for i, value in enumerate((0, 64, 127, 0)):
        s.raw(t + 0.25 * i, 0xD0, value)
    t += 1.6
    s.section(t, "key pressure")
    s.note(t, 69, 90, 1.2)
    for i, value in enumerate((0, 64, 127, 0)):
        s.raw(t + 0.25 * i, 0xA0, 69, value)
    t += 1.6
    # Pitch bend range: RPN 0 (bend sensitivity) to 12 semitones, then a
    # full bend up and back on a held note; the range goes back to 2.
    s.section(t, "bend range")
    rpn = lambda at, semitones: [s.cc(at, 101, 0), s.cc(at, 100, 0), s.cc(at, 6, semitones), s.cc(at, 38, 0),
                                 s.cc(at, 101, 127), s.cc(at, 100, 127)]
    rpn(t, 12)
    s.note(t + 0.05, 62, 90, 1.5)
    for i, value in enumerate((8192, 12288, 16383, 8192)):
        s.raw(t + 0.3 + 0.25 * i, 0xE0, value & 0x7F, value >> 7)
    rpn(t + 1.7, 2)
    t += 2.0
    # MPE: the MPE configuration message (RPN 6 on the manager channel 1:
    # channels 2-16 are the lower zone's members), then a chord with one
    # note per member channel, each bent, pressed and slid (CC 74) on its
    # own; the zone is closed again at the end.
    s.section(t, "mpe")
    mcm = lambda at, members: [s.cc(at, 101, 0), s.cc(at, 100, 6), s.cc(at, 6, members),
                               s.cc(at, 101, 127), s.cc(at, 100, 127)]
    mcm(t, 15)
    for i, (key, bend) in enumerate(((60, 8192 + 2048), (64, 8192), (67, 8192 - 2048))):
        ch = 1 + i
        s.raw(t + 0.1, 0xE0 | ch, 0x00, 0x40)
        s.raw(t + 0.1, 0xB0 | ch, 74, 64)
        s.raw(t + 0.1, 0xD0 | ch, 0)
        s.raw(t + 0.15, 0x90 | ch, key, 90)
        for j in range(1, 5):
            at = t + 0.15 + 0.25 * j
            v = 8192 + (bend - 8192) * j // 4
            s.raw(at, 0xE0 | ch, v & 0x7F, v >> 7)
            s.raw(at, 0xD0 | ch, min(127, 30 * j))
            s.raw(at, 0xB0 | ch, 74, min(127, 64 + 15 * j * (1 if i % 2 == 0 else -1)))
        s.raw(t + 1.6, 0x80 | ch, key, 0)
    mcm(t + 1.8, 0)
    return t + 2.0


def organ():
    """The organ's test, under the trial's "Four keyboards" mapping (MIDI
    channel 1 the pedal, 2-4 the manuals): each keyboard's compass, a full
    chord over a pedal note (the wind under load), all four keyboards at
    once with staggered releases, fast repeats and a trill, staccato and an
    overlapping legato line, then the tail."""
    s = Score()
    # The demo's silent keys, wherever a preset's tuning moves them: the
    # trial plays a historical organ transposed by its diapason's distance
    # from 440 Hz in semitones (392-396 Hz: 2 down, 415-421 Hz: 1 down,
    # 454-470 Hz: 1 up) and silences the keys after the transposition.
    organ_silent = {42, 44, 46, 85, 87, 90, 92, 94}
    silent = {k + shift for k in organ_silent for shift in (-1, 0, 1, 2)}

    def note(t, channel, key, duration, velocity=100):
        while key in silent:
            key -= 1
        s.events.append((t, bytes([0x90 | channel, key, velocity])))
        s.events.append((t + duration, bytes([0x80 | channel, key, 0])))

    t = 0.2
    s.section(t, "compass")
    for channel, keys in ((2, (36, 48, 60, 72, 84, 96)), (1, (36, 55, 72, 91)), (3, (36, 55, 72, 91)), (0, (36, 43, 55, 67))):
        for i, key in enumerate(keys):
            note(t, channel, key, 0.9, 64 + 21 * (i % 3))
            t += 1.15
    t += 0.3
    s.section(t, "full chord")
    note(t, 0, 36, 2.5)
    for key in (36, 43, 48, 52, 55, 60, 64, 67, 72, 76, 79, 84):
        note(t + 0.02, 2, key, 2.5, 110)
    t += 3.4
    s.section(t, "four keyboards")
    for channel, keys, duration in ((0, (43,), 2.4), (1, (60, 64, 67), 2.0), (2, (48, 55), 2.2), (3, (72, 76, 79), 1.6)):
        for key in keys:
            note(t, channel, key, duration)
    t += 3.2
    s.section(t, "repeats and trill")
    for i in range(10):
        note(t + 0.1 * i, 2, 67, 0.06, 90)
    for i in range(12):
        note(t + 1.2 + 0.08 * i, 2, 74 if i % 2 == 0 else 76, 0.07, 90)
    t += 2.5
    s.section(t, "staccato and legato")
    for i, key in enumerate((48, 60, 72, 84)):
        note(t + 0.25 * i, 2, key, 0.04, 120)
    for i, key in enumerate((60, 62, 64, 65, 67, 69, 71, 72)):
        note(t + 1.2 + 0.25 * i, 1, key, 0.28, 80)
    t += 3.4
    s.section(t, "tail")
    s.cc(t + 3.0, 123, 0)
    return s


def playable(key):
    """`key`, or the key above when the trial's demo silences it."""
    return key + 1 if key in DEMO_SILENT else key


# The fifteen member channels' keys in channels.mid.
MPE_KEYS = (36, 38, 40, 48, 50, 52, 54, 56, 58, 60, 62, 64, 66, 68, 70)


def channels():
    """The sixteen channels and MPE's zones (channel numbers from 0)."""
    s = Score()
    on = lambda at, ch, key, velocity=90: s.raw(at, 0x90 | ch, playable(key), velocity)
    off = lambda at, ch, key: s.raw(at, 0x80 | ch, playable(key), 0)
    bend = lambda at, ch, value: s.raw(at, 0xE0 | ch, value & 0x7F, value >> 7)
    # RPN 6, the MPE configuration message: `members` channels beside the
    # manager `ch` (0: the lower zone, 15: the upper); 0 closes the zone.
    mcm = lambda at, ch, members: [s.raw(at, 0xB0 | ch, 101, 0), s.raw(at, 0xB0 | ch, 100, 6),
                                   s.raw(at, 0xB0 | ch, 6, members), s.raw(at, 0xB0 | ch, 101, 127),
                                   s.raw(at, 0xB0 | ch, 100, 127)]
    t = 0.05
    s.section(t, "each channel")
    # One note per channel, two octaves of a whole-tone ladder from C2.
    for ch in range(16):
        on(t, ch, 36 + 3 * ch)
        off(t + 0.3, ch, 36 + 3 * ch)
        t += 0.35
    t += 0.6
    s.section(t, "bends per channel")
    # Four notes held on four channels; each channel's wheel moves in turn.
    held = ((0, 48), (5, 55), (10, 60), (15, 64))
    for ch, key in held:
        on(t, ch, key)
    for i, (ch, _) in enumerate(held):
        at = t + 0.3 + 0.6 * i
        for j, value in enumerate((12288, 16383, 8192)):
            bend(at + 0.15 * j, ch, value)
    for ch, key in held:
        off(t + 2.8, ch, key)
    t += 3.6
    s.section(t, "pedals from other channels")
    # The sustain from channel 10 and the sostenuto from channel 16 over
    # notes of channels 3 and 7.
    s.raw(t, 0xB0 | 9, SUSTAIN, 127)
    for i, (ch, key) in enumerate(((2, 52), (6, 59), (2, 64))):
        on(t + 0.1 + 0.2 * i, ch, key)
        off(t + 0.25 + 0.2 * i, ch, key)
    s.raw(t + 1.4, 0xB0 | 9, SUSTAIN, 0)
    on(t + 1.8, 6, 48)
    s.raw(t + 1.95, 0xB0 | 15, SOSTENUTO, 127)
    off(t + 2.1, 6, 48)
    on(t + 2.2, 2, 67)
    off(t + 2.35, 2, 67)
    s.raw(t + 3.0, 0xB0 | 15, SOSTENUTO, 0)
    t += 3.6
    s.section(t, "mpe fifteen members")
    # The lower zone with every member: one note per channel 2-16, each
    # bent, pressed and slid (CC 74) on its own. No key here is next to one
    # the demo silences: a note struck while its channel is bent more than
    # half a semitone towards such a key sounds unlike itself in the trial
    # (9.2.5, measured 2026-11-24: key 43 struck under a bend of -75 cents
    # scores 12 against ours, key 48 under the same bend 0.0), and a preset
    # with hammer bounce strikes all through its bends.
    mcm(t, 0, 15)
    assert not any(k + d in DEMO_SILENT for k in MPE_KEYS for d in (-1, 0, 1))
    for i in range(15):
        ch, key, at = 1 + i, MPE_KEYS[i], t + 0.1 + 0.03 * i
        bend(at - 0.02, ch, 8192)
        s.raw(at - 0.02, 0xB0 | ch, 74, 64)
        on(at, ch, key, 80)
        target = 8192 + (i - 7) * 512
        for j in range(1, 5):
            step = at + 0.3 * j
            bend(step, ch, 8192 + (target - 8192) * j // 4)
            s.raw(step, 0xD0 | ch, min(127, 8 * i + 6 * j))
            s.raw(step, 0xB0 | ch, 74, max(0, min(127, 64 + (i - 7) * 2 * j)))
        off(t + 2.0, ch, key)
    mcm(t + 2.4, 0, 0)
    t += 3.0
    s.section(t, "mpe two zones")
    # Lower zone channels 2-8 under channel 1, upper zone 9-15 under 16;
    # each manager's wheel then bends its whole zone.
    mcm(t, 0, 7)
    mcm(t, 15, 7)
    zones = ((1, 48), (4, 52), (7, 55), (8, 72), (11, 76), (14, 79))
    for i, (ch, key) in enumerate(zones):
        bend(t + 0.08, ch, 8192)
        on(t + 0.1, ch, key, 85)
        bend(t + 0.5, ch, 8192 + (1024 if i % 2 == 0 else -1024))
    for j, value in enumerate((10240, 12288, 8192)):
        bend(t + 0.9 + 0.2 * j, 0, value)
    for j, value in enumerate((6144, 4096, 8192)):
        bend(t + 1.6 + 0.2 * j, 15, value)
    for ch, key in zones:
        off(t + 2.4, ch, key)
    mcm(t + 2.7, 0, 0)
    mcm(t + 2.7, 15, 0)
    t += 3.2
    s.section(t, "after mpe")
    # With the zones closed the channels play as before.
    for i, ch in enumerate((0, 8, 15)):
        on(t + 0.3 * i, ch, 60 + 4 * i)
        off(t + 0.25 + 0.3 * i, ch, 60 + 4 * i)
    t += 1.2
    s.section(t, "tail")
    s.cc(t + 3.0, 123, 0)
    return s


def organ_channels():
    """What an organ is sent beside its four keyboards' notes ("Four
    keyboards": channels 1-4, here 0-3)."""
    s = Score()
    organ_silent = {42, 44, 46, 85, 87, 90, 92, 94}
    silent = {k + shift for k in organ_silent for shift in (-1, 0, 1, 2)}

    def note(t, channel, key, duration, velocity=100):
        while key in silent:
            key -= 1
        s.events.append((t, bytes([0x90 | channel, key, velocity])))
        s.events.append((t + duration, bytes([0x80 | channel, key, 0])))

    t = 0.2
    s.section(t, "channels 5 to 16")
    for channel in range(4, 16):
        note(t, channel, 48 + 2 * (channel - 4), 0.35)
        t += 0.4
    note(t, 1, 60, 0.6)
    t += 1.6
    s.section(t, "pedals from other channels")
    # The sustain from channel 9 and the sostenuto from channel 16 over a
    # chord of the first manual.
    s.raw(t, 0xB0 | 8, SUSTAIN, 127)
    for key in (60, 64, 67):
        note(t + 0.1, 1, key, 0.3)
    s.raw(t + 1.2, 0xB0 | 8, SUSTAIN, 0)
    note(t + 1.8, 1, 55, 0.4)
    s.raw(t + 1.95, 0xB0 | 15, SOSTENUTO, 127)
    note(t + 2.4, 1, 72, 0.2)
    s.raw(t + 3.2, 0xB0 | 15, SOSTENUTO, 0)
    t += 4.2
    s.section(t, "controllers")
    # The mod wheel, volume and expression on a held chord, each back
    # where it started.
    for number, back in ((1, 0), (7, 100), (11, 127)):
        for key in (55, 60, 64):
            note(t, 1, key, 1.3)
        for i, value in enumerate((0, 64, 127, back)):
            s.raw(t + 0.1 + 0.3 * i, 0xB0 | 1, number, value)
        t += 1.9
    s.section(t, "bend and pressure")
    for key in (55, 60, 64):
        note(t, 1, key, 2.2)
    for i, value in enumerate((12288, 16383, 8192)):
        s.raw(t + 0.2 + 0.2 * i, 0xE0 | 1, value & 0x7F, value >> 7)
    for i, value in enumerate((64, 127, 0)):
        s.raw(t + 1.0 + 0.2 * i, 0xD0 | 1, value)
        s.raw(t + 1.6 + 0.2 * i, 0xA0 | 1, 60, value)
    t += 3.2
    s.section(t, "all notes off")
    # A chord cut by the message, sent on another channel than its keys'.
    for channel, key in ((0, 36), (1, 60), (2, 67), (3, 76)):
        s.events.append((t, bytes([0x90 | channel, key, 100])))
    s.raw(t + 1.0, 0xB0 | 2, 123, 0)
    for channel, key in ((0, 36), (1, 60), (2, 67), (3, 76)):
        s.events.append((t + 1.6, bytes([0x80 | channel, key, 0])))
    note(t + 2.0, 1, 62, 0.5)
    t += 3.4
    s.section(t, "tail")
    s.cc(t + 3.0, 123, 0)
    return s


def held_chord():
    """C3 E3 G3 C4 held 4 s: the metric's pitch check (validate_metric.py)."""
    s = Score()
    for key in (48, 52, 55, 60):
        s.note(0.05, key, 80, 4.0)
    s.cc(6.0, 123, 0)
    return s


BLOCK = 256 / 44100  # violin sections start on a host block of the reference render


def violin():
    """The violin's test: what MIDI alone reaches at the default settings
    (range, dynamics, slurs, glides, vibrato, the wheel, the note stack, the
    mapped controllers), then one part per setting of every option of the
    reference instrument, each a short phrase that suits the option. The
    options are set from outside the MIDI: `violin.settings.tsv` lists, at
    each part's start, the settings that differ from the defaults there
    (the reference's parameter names; a part without a line plays the
    defaults). Parts start on a 256-frame block at 44.1 kHz and end in
    silence, so a renderer may change settings between them."""
    s = Score()
    s.settings = []  # (seconds, {name: value})
    state = {"t": 64 * BLOCK}

    def ramp(t0, t1, v0, v1, number=11):
        steps = max(1, round((t1 - t0) / 0.006))
        for k in range(steps + 1):
            s.cc(t0 + (t1 - t0) * k / steps, number, max(0, min(127, round(v0 + (v1 - v0) * k / steps))))

    def part(name, phrase, settings=None, tail=0.9, rest=0.0):
        """One part: `phrase(t)` writes it and returns its length. `rest`
        is silence before the phrase."""
        t = state["t"]
        s.section(t, name)
        s.settings.append((t, settings or {}))
        # The phrase starts a little inside its part: the reference drops
        # a note on the first frame after its settings change.
        end = t + 0.05 + rest + phrase(t + 0.05 + rest) + tail
        state["t"] = BLOCK * -(-end // BLOCK)

    def line(t):
        """Two detached notes, then four slurred across the strings under a swell."""
        ramp(t, t + 0.12, 0, 85)
        s.note(t, 69, 80, 0.45)
        s.note(t + 0.6, 74, 100, 0.25)
        for i, key in enumerate((64, 67, 71, 76)):
            s.note(t + 1.0 + 0.35 * i, key, 70, 0.40 if i < 3 else 0.45)
        ramp(t + 1.0, t + 1.7, 85, 115)
        ramp(t + 1.7, t + 2.4, 115, 60)
        ramp(t + 2.5, t + 2.6, 60, 0)
        return 2.6

    def chords(t):
        """Two notes together, a note joined by a second, three together, a melody over a held note."""
        ramp(t, t + 0.1, 0, 90)
        for key in (62, 69):
            s.note(t, key, 80, 0.6)
        s.note(t + 0.8, 55, 80, 0.7)
        s.note(t + 0.95, 62, 80, 0.55)
        for i, key in enumerate((55, 62, 71)):
            s.note(t + 1.7 + 0.002 * i, key, 90, 0.6)
        s.note(t + 2.5, 69, 80, 1.2)
        for i, key in enumerate((76, 78, 76)):
            s.note(t + 2.75 + 0.3 * i, key, 75, 0.25)
        ramp(t + 3.7, t + 3.8, 90, 0)
        return 3.8

    def gesture(t):
        """A held note under an input that rises, falls through the middle and comes back."""
        s.cc(t, 11, 64)
        s.note(t + 0.05, 69, 80, 2.5)
        for t0, t1, v0, v1 in ((0.1, 0.5, 64, 112), (0.7, 1.3, 112, 18), (1.5, 1.9, 18, 64), (1.9, 2.2, 64, 100), (2.2, 2.5, 100, 64)):
            ramp(t + t0, t + t1, v0, v1)
        ramp(t + 2.6, t + 2.7, 64, 0)
        return 2.7

    def plucks(t):
        """Single notes at four strengths, then two chords."""
        s.cc(t, 11, 90)
        for i, (key, velocity) in enumerate(((55, 60), (62, 90), (69, 120), (76, 40), (88, 100))):
            s.note(t + 0.02 + 0.3 * i, key, velocity, 0.2)
        for i, key in enumerate((55, 62, 71)):
            s.note(t + 1.7 + 0.03 * i, key, 100, 0.5)
        for key in (64, 72):
            s.note(t + 2.4, key, 80, 0.4)
        s.cc(t + 3.6, 11, 0)
        return 3.6

    def held(t):
        """One note held under a swell, then a slurred neighbour."""
        ramp(t, t + 0.15, 0, 70)
        s.note(t, 69, 80, 1.6)
        ramp(t + 0.6, t + 1.2, 70, 115)
        s.note(t + 1.5, 72, 70, 0.8)
        ramp(t + 1.6, t + 2.2, 115, 50)
        ramp(t + 2.3, t + 2.4, 50, 0)
        return 2.4

    def glides(t):
        """Soft slurs that glide: a step, a wide leap, and one across the strings."""
        ramp(t, t + 0.1, 0, 80)
        s.note(t, 69, 80, 0.55)
        s.note(t + 0.5, 71, 20, 0.55)
        s.note(t + 1.0, 80, 25, 0.6)
        s.note(t + 1.5, 62, 15, 0.7)
        ramp(t + 2.2, t + 2.3, 80, 0)
        return 2.3

    def vibrato(t):
        """A stopped note whose vibrato comes in and goes, then an open string under the same wheel."""
        ramp(t, t + 0.1, 0, 85)
        s.note(t, 71, 80, 1.9)
        ramp(t + 0.3, t + 0.9, 0, 110, number=1)
        ramp(t + 1.3, t + 1.8, 110, 30, number=1)
        s.note(t + 2.1, 69, 80, 0.7)
        ramp(t + 2.8, t + 2.9, 85, 0)
        s.cc(t + 2.9, 1, 0)
        return 2.9

    def wheel(t, low=-8192, high=8191):
        ramp(t, t + 0.1, 0, 85)
        s.note(t, 69, 80, 2.2)
        def bend(at, value):
            value = int(max(-8192, min(8191, value))) + 8192
            s.raw(at, 0xE0, value & 0x7F, value >> 7)
        for k in range(31):
            bend(t + 0.3 + 0.4 * k / 30, high * k / 30)
        for k in range(61):
            bend(t + 0.8 + 0.8 * k / 60, high + (low - high) * k / 60)
        for k in range(31):
            bend(t + 1.7 + 0.4 * k / 30, low * (1 - k / 30))
        bend(t + 2.15, 0)
        ramp(t + 2.2, t + 2.3, 85, 0)
        return 2.3

    def scale(t):
        """Every string's open note and a stopped one, up to the top of the range, detached."""
        s.cc(t, 11, 85)
        keys = (55, 58, 62, 66, 69, 73, 76, 81, 86, 91, 96, 101)
        for i, key in enumerate(keys):
            s.note(t + 0.02 + 0.32 * i, key, 85, 0.24)
        s.cc(t + 0.32 * len(keys) + 0.05, 11, 0)
        return 0.32 * len(keys) + 0.05

    def dynamics(t):
        """One note at five velocities under three levels of expression."""
        at = t
        for level in (30, 75, 120):
            s.cc(at, 11, level)
            for velocity in (10, 40, 70, 100, 127):
                s.note(at + 0.02, 64, velocity, 0.22)
                at += 0.3
        s.cc(at, 11, 0)
        return at - t

    def stack(t):
        """A held note, a second over it released first (the first returns), then keys 10 and 40 ms after a release."""
        ramp(t, t + 0.1, 0, 85)
        s.note(t, 69, 80, 1.2)
        s.note(t + 0.4, 72, 80, 0.4, release=30)
        s.note(t + 1.5, 67, 80, 0.3)
        s.note(t + 1.81, 71, 80, 0.3)
        s.note(t + 2.15, 74, 80, 0.3)
        for i in range(8):
            s.note(t + 2.7 + 0.07 * i, 69 if i % 2 == 0 else 71, 85, 0.05)
        ramp(t + 3.3, t + 3.4, 85, 0)
        return 3.4

    def pedal(t):
        """Notes under the sustain pedal, pressed and released twice."""
        ramp(t, t + 0.1, 0, 85)
        s.cc(t + 0.2, 64, 127)
        for i, key in enumerate((62, 69, 76)):
            s.note(t + 0.02 + 0.5 * i, key, 80, 0.3)
        s.cc(t + 1.6, 64, 0)
        s.note(t + 1.8, 67, 80, 0.3)
        s.cc(t + 1.9, 64, 127)
        s.cc(t + 2.6, 64, 0)
        ramp(t + 2.7, t + 2.8, 85, 0)
        return 2.8

    def mixer(t):
        """A held note while the volume (CC7), the pan (CC10), the reverb (CC90) and the vibrato rate (CC19) move."""
        ramp(t, t + 0.1, 0, 85)
        s.cc(t, 1, 60)
        s.note(t, 71, 80, 3.4)
        ramp(t + 0.3, t + 0.7, 100, 40, number=7)
        ramp(t + 0.7, t + 1.0, 40, 100, number=7)
        ramp(t + 1.1, t + 1.5, 64, 0, number=10)
        ramp(t + 1.5, t + 2.0, 0, 127, number=10)
        ramp(t + 2.0, t + 2.2, 127, 64, number=10)
        ramp(t + 2.3, t + 2.7, 64, 127, number=90)
        ramp(t + 2.8, t + 3.3, 20, 110, number=19)
        ramp(t + 3.4, t + 3.5, 85, 0)
        s.cc(t + 3.6, 121, 0)
        return 3.7

    def harmonic_line(t):
        """Detached notes on each string, then a slur."""
        ramp(t, t + 0.1, 0, 90)
        for i, key in enumerate((55, 62, 69, 76, 81)):
            s.note(t + 0.4 * i, key, 80, 0.3)
        s.note(t + 2.0, 67, 80, 0.4)
        s.note(t + 2.35, 72, 70, 0.5)
        ramp(t + 2.9, t + 3.0, 90, 0)
        return 3.0

    for name, phrase in (("range", scale), ("dynamics", dynamics), ("line", line), ("held", held), ("glides", glides),
                         ("vibrato", vibrato), ("wheel", wheel), ("note stack", stack), ("sustain pedal", pedal),
                         ("chords", chords)):
        part(name, phrase)

    def each(option, values, phrases, base=None, rest=0.0):
        for value in values:
            for label, phrase in phrases:
                part(f"{option} {value}: {label}", phrase, {**(base or {}), option: value}, rest=rest)

    L, H, C, G, P = ("line", line), ("held", held), ("chords", chords), ("gesture", gesture), ("plucks", plucks)
    # The bow.
    # Under the Bowing gesture the expression's first step is itself a
    # stroke, and what it does depends on whether the reference has gone
    # idle since the last sound (five seconds times its peak level
    # after it): two seconds of rest keep these parts clear of that edge.
    each("gesture_mode", ("Bipolar",), (G, L))
    each("gesture_mode", ("Bowing",), (G, L), rest=2.0)
    each("bowing_sensitivity", (0.0, 1.0), (G,), {"gesture_mode": "Bowing"}, rest=2.0)
    each("bow_lift", ("On String",), (L, C))
    each("bow_start", ("Up Bow",), (L,))
    each("keep_bow_direction", ("ON",), (L,))
    each("attack_control", ("Vel. Hard", "Expression", "Mix Vel. Expr."), (("dynamics", dynamics),))
    for option, values in (("bow_pressure", (0.0, 1.0)), ("bow_pressure_accent", (0.0, 1.0)), ("attack_ramp_speed", (4.0, 10.0)),
                           ("bow_pizz_position", (0.04, 0.16)), ("rosin", (0.0, 1.0)), ("bow_noise", (0.0, 1.0)),
                           ("dynamic_transitions", (0.0, 1.0)), ("interactive_bow_compensation", (0.0, 1.0)),
                           ("random_bow_amount", (0.0, 1.0)), ("string_resonance", (0.0, 1.0)), ("open_strings", (0.0, 1.0))):
        each(option, values, (L,))
    # The left hand.
    each("bow_polyphony", ("Mono Poly Release", "Double", "Double/Hold", "Auto"), (C, L))
    each("double_hold_string_selection", ("Strings 4-3", "Strings 2-1"), (C,), {"bow_polyphony": "Double/Hold"})
    each("auto_poly_detection_time", (10.0, 31.0), (C,), {"bow_polyphony": "Auto"})
    each("mono_crossstring_muting", ("1 sem", "Exclude Harm", "All"), (L,))
    each("alternate_fingering", ("Near the Bridge", "Near the Nut + Open"), (("range", scale), L))
    each("strings_model", ("Virtual Adaptive Resizing (Mono)",), (("range", scale), L, ("glides", glides)))
    # The single string plucked and struck (the string model first: the
    # reference's stopped notes depend on the order), and asked for a
    # string of its own, which silences its high notes.
    for mode in ("Pizzicato", "Col Legno"):
        each("play_mode", (mode,), (("single string plucks", plucks),), {"strings_model": "Virtual Adaptive Resizing (Mono)"})
    each("bow_polyphony", ("Double/Hold",), (("single string range", scale),), {"strings_model": "Virtual Adaptive Resizing (Mono)"})
    each("advanced_legato", ("OFF", "From 5th"), (L, ("glides", glides)))
    each("staccato_interval_time", (31.0,), (("note stack", stack),))
    each("note_off_velocity_if_supported", ("OFF",), (("note stack", stack),))
    each("expression_string_release_muting", ("OFF",), (L,))
    each("wind_controller_release_mode", ("ON",), (H,))
    each("breath_ctrl_mode", ("ON",), (L,))
    each("random_finger", (0.0, 1.0), (H,))
    each("portamento_max_time", ("OFF", 4.0), (("glides", glides),))
    each("portamsplit_ratio", (5.0, 95.0), (("glides", glides),))
    each("portamento_time", (0.2, 1.0), (("glides", glides),), {"portamento_control": "CC"})
    for option, values in (("vibrato_rate_hz", (3.0, 9.0)), ("vibr_rand_rate", (0.0, 20.0)), ("vibrato_fade_in_ms", (100.0, 1000.0))):
        each(option, values, (("vibrato", vibrato),))
    # Harmonics, tremolo, the mute, plucked and struck strings.
    each("harmonics", ("2", "3", "4 Control"), (("harmonics", harmonic_line),))
    each("harmonics_4_control", (1.0, 5.0), (("harmonics", harmonic_line),), {"harmonics": "4 Control"})
    # Sync/Acc comes before Sync: the reference writes its accent only
    # while the tremolo keeps the beat, so a tremolo in Hz after Sync/Acc
    # is still accented, and so is every part after it, until Sync is chosen.
    for mode in ("Hz", "Sync/Acc", "Sync"):
        each("tremolo", ("Slow", "Fast"), ((f"{mode} held", held),), {"tremolo_mode": mode})
    each("tremolo_min_speed", (5.0, 11.0), (H,), {"tremolo": "Fast", "tremolo_mode": "Hz"})
    each("sordino", ("ON",), (L,))
    for mode in ("Pizzicato", "Col Legno"):
        each("play_mode", (mode,), (P, L))
        base, plucks_in_mode = {"play_mode": mode}, ((f"{mode} plucks", plucks),)
        each("pizz_c_legno_poly", ("Mono String Crossing",), plucks_in_mode, base)
        each("pizz_c_legno_control", ("Expression",), plucks_in_mode, base)
        each("pizz_c_legno_tone", (0.0, 1.0), plucks_in_mode, base)
    each("bow_pizz_position", (0.04, 0.16), (P,), {"play_mode": "Pizzicato"})
    each("pizzicato_fingerboard_interference", (-1.0, 1.0), (P,), {"play_mode": "Pizzicato"})
    # Tuning.
    each("master_tune", (415.0, 466.0), (H,))
    each("transpose", (-12.0, 12.0), (L,))
    part("pitch bend range 12 up 7 down: wheel", wheel, {"pitch_bend_up": 12.0, "pitch_bend_down": 7.0})
    each("temperament", (-100.0, 100.0), (("range", scale),))
    part("micro tuning C# -50 F +40: range", scale,
         {"micro_tuning_c_sharp": "ON", "micro_tuning_c_sharp_value": -50.0, "micro_tuning_f": "ON", "micro_tuning_f_value": 40.0})
    micro = {"micro_tuning_c": "ON", "micro_tuning_c_value": 50.0, "micro_tuning_g": "ON", "micro_tuning_g_value": -30.0}
    part("micro tuning from the root D: range", scale, {"root": "D", **micro})
    # Under the maqam switch the root is left out, so the slots D and A
    # tune the keys D and A. The part takes other slots than its
    # neighbours: the reference writes a slot's cents where the root and
    # the maqam switch put it when the slot is written, not when they
    # change, and slots left as they were would stay where they were.
    under_maqam = {"micro_tuning_d": "ON", "micro_tuning_d_value": 50.0, "micro_tuning_a": "ON", "micro_tuning_a_value": -30.0}
    part("micro tuning under the maqam switch: range", scale, {"maqam": "ON", "root": "D", **under_maqam})
    part("micro tuning transposed: range", scale, {"transpose": 2.0, **micro})
    each("string_tuning", ("D#2", "B2"), (("range", scale),))
    for option in ("strings_3_4_interval", "strings_2_3_interval", "strings_1_2_interval"):
        each(option, ("4th",), (("range", scale),))
    # The tone and the output.
    each("timbral_correction", ("ON",), (L,))
    part("harmonic gains A 2 +8 dB, B 3 -8 dB: line", line,
         {"timbral_correction": "ON", "harmonic_a_gain_db": 8.0, "harmonic_b_gain_db": -8.0})
    part("equaliser low +6 mid -6 at 2 kHz high +6: line", line,
         {"eq_enabled": "ON", "eq_low_gain_db": 6.0, "eq_mid_gain_db": -6.0, "eq_mid_freq_hz": 2000.0, "eq_high_gain_db": 6.0})
    for option, values in (("early_reflection_gain", (0.0, 1.0)), ("reverb_mix", (0.0, 36.0)), ("reverb_time_s", (0.3, 0.7))):
        each(option, values, (L,), None if option != "reverb_time_s" else {"reverb_mix": 36.0})
    each("main_volume_processing", ("Post Room",), (L,))
    each("pan_pot", (-99.0, 99.0), (L,))
    each("pan_pot_type", ("Dyn 1", "Dyn 2", "Balance"), (L,), {"pan_pot": 60.0})
    part("harmonic gains A 1 +8 dB, B 5 +8 dB: line", line,
         {"timbral_correction": "ON", "harm_a": 1.0, "harm_b": 5.0, "harmonic_a_gain_db": 8.0, "harmonic_b_gain_db": 8.0})
    each("breath_ctrl_attack_sens", (4.0,), (L,), {"breath_ctrl_mode": "ON"})

    def channels(t):
        """Detached notes on channels 1 to 4 in turn."""
        s.cc(t, 11, 85)
        for i, key in enumerate((62, 64, 66, 67, 69, 71, 73, 74)):
            at = t + 0.02 + 0.32 * i
            s.raw(at, 0x90 | i % 4, key, 85)
            s.raw(at + 0.24, 0x80 | i % 4, key, 0)
        s.cc(t + 2.6, 11, 0)
        return 2.6

    each("midi_channel", ("3",), (("channels", channels),))
    each("midi_channel", ("3",), (("channels", channels),), {"midi_profile": "MPE"})
    each("midi_profile", ("MPE",), (L, ("wheel", wheel)))

    # The key switches: twelve keys from C1 (36), each a setting. A phrase
    # leaves every setting its keys change as it found it.
    KEY = 36

    def switch(t, place, velocity, held=0.1):
        s.raw(t, 0x90, KEY + place, velocity)
        s.raw(t + held, 0x80, KEY + place, 0)

    def three(t):
        for i, key in enumerate((62, 69, 76)):
            s.note(t + 0.5 * i, key, 80, 0.4)

    def switched(t):
        """Plucked, struck, bowed again; muted and not; up bow and down; the Bowing gesture and back; near the bridge and back."""
        s.cc(t, 11, 90)
        presses = ((0, 100), (0, 127), (0, 20), (10, 100), (10, 20), (5, 100), (5, 20), (2, 127), (2, 20), (3, 100), (3, 20))
        for i, (place, velocity) in enumerate(presses):
            switch(t + 1.8 * i, place, velocity)
            three(t + 1.8 * i + 0.2)
        s.cc(t + 1.8 * len(presses), 11, 0)
        return 1.8 * len(presses)

    def held_switches(t):
        """Slurred notes under a held key: the bow on the string, harmonics 2 and 3, the bow's direction kept, the tremolo slow and fast."""
        s.cc(t, 11, 90)
        for i, (place, velocity) in enumerate(((4, 100), (6, 60), (6, 100), (7, 100), (8, 40), (8, 100))):
            at = t + 2.2 * i
            switch(at, place, velocity, held=1.5)
            s.note(at + 0.1, 62, 80, 0.35)
            s.note(at + 0.42, 69, 80, 0.4)
            s.note(at + 0.9, 71, 80, 0.4)
            s.note(at + 1.65, 69, 80, 0.3)
        s.cc(t + 13.2, 11, 0)
        return 13.2

    def second_page(t):
        """Two notes together and one joined by a second, under each polyphony and pair of strings of the second page."""
        s.cc(t, 11, 90)
        places = (2, 3, 6, 10, 8, 4, 1, 0)
        for i, place in enumerate(places):
            at = t + 2.3 * i
            switch(at, 11, 100, held=0.3)
            switch(at + 0.1, place, 100)
            for key in (62, 69):
                s.note(at + 0.5, key, 80, 0.6)
            s.note(at + 1.3, 55, 80, 0.7)
            s.note(at + 1.45, 62, 80, 0.5)
        s.cc(t + 2.3 * len(places), 11, 0)
        return 2.3 * len(places)

    def bow_key(t):
        """A held note; the bow key held, tapped softly and held hard."""
        ramp(t, t + 0.1, 0, 90)
        s.note(t + 0.1, 69, 80, 3.4)
        switch(t + 0.8, 1, 100, held=0.3)
        switch(t + 1.6, 1, 30)
        switch(t + 2.3, 1, 127, held=0.5)
        ramp(t + 3.6, t + 3.7, 90, 0)
        return 3.7

    def pedalled(t):
        """Detached notes under the sustain pedal."""
        ramp(t, t + 0.1, 0, 90)
        s.cc(t + 0.15, 64, 127)
        for i in range(6):
            s.note(t + 0.4 + 0.5 * i, 69 if i % 2 == 0 else 71, 80, 0.25)
        s.cc(t + 3.5, 64, 0)
        ramp(t + 3.6, t + 3.7, 90, 0)
        return 3.7

    def remapped(t):
        """The play-mode key at velocity 60, then at 20 to bow again."""
        s.cc(t, 11, 90)
        switch(t, 0, 60)
        three(t + 0.2)
        switch(t + 1.8, 0, 20)
        three(t + 2.0)
        s.cc(t + 3.6, 11, 0)
        return 3.6

    keys = {"ks_octave": "C 1"}
    part("key switches: the next note's settings", switched, keys)
    part("key switches: held keys", held_switches, keys)
    part("key switches: the second page", second_page, keys)
    part("key switches: the bow key turns the bow", bow_key, keys)
    part("key switches: the bow key changes the bow", bow_key, {**keys, "manual_bowing_keyswitch": "Bow Change"})
    each("ks_velocity_remap", (0.0, 1.0), (("play mode at velocity 60", remapped),), keys)
    each("manual_bowing_sustain_note", ("Tremolo",), (("pedalled notes", pedalled),))
    # Last, since these controllers stay where they are left.
    part("mapped controllers", mixer)

    s.section(state["t"], "tail")
    s.settings.append((state["t"], {}))
    s.cc(state["t"] + 2.0, 123, 0)
    return s


if __name__ == "__main__":
    scores = (("full", full()), ("channels", channels()), ("held_chord", held_chord()), ("organ", organ()),
              ("organ_channels", organ_channels()), ("violin", violin()))
    for name, score in scores:
        path = os.path.join(ROOT, "fixtures", "midi", f"{name}.mid")
        write_midi(path, score.events)
        with open(path.replace(".mid", ".sections.tsv"), "w") as f:
            f.writelines(f"{t}\t{name}\n" for t, name in score.sections)
        if hasattr(score, "settings"):
            with open(path.replace(".mid", ".settings.tsv"), "w") as f:
                for t, settings in score.settings:
                    f.write("\t".join([repr(t)] + [f"{k}={v}" for k, v in settings.items()]) + "\n")
        print(f"{path}: {len(score.events)} events, {max(t for t, _ in score.events):.1f} s, {len(score.sections)} sections")
