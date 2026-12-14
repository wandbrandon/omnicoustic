#!/usr/bin/env python3
"""Checks the audibility score against changes of known size.

    validate_metric.py REF.wav [REF.wav ...]

Each reference (a trial render of fixtures/midi/full.mid) is perturbed by
`perturb` (tools/compare/examples) over a ladder of sizes and scored by
`compare` against the unchanged file. Pitch uses a held-chord render
instead (resampling a long file moves its later notes too). For each change
it prints the scores and the size where the score crosses 1, next to the
listening-test threshold it should land near (within about a factor of 2):

    gain        ~0.5–1 dB      level JND, broadband
    band        ~1 dB          level JND in one band (1 kHz, one octave)
    balance     ~0.5–1 dB      interaural level difference JND
    itd         ~10–20 us      interaural time difference JND
    pitch       ~3–10 cents    pitch JND, complex tones
    shift       a few ms       onset timing
    noise       masked: SNR where it crosses depends on the music
    decay       (no single value) a decay-rate change, heard in tails

It also checks that the score is 0 for an identical file and below 1 for a
16-bit re-encode of the reference.
"""
import json
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
BIN = os.path.join(ROOT, "target", "release", "examples")
COMPARE = os.path.join(ROOT, "target", "release", "compare")
MIDI = os.path.join(ROOT, "fixtures", "midi", "full.mid")
CHORD_MIDI = os.path.join(ROOT, "fixtures", "midi", "held_chord.mid")

LADDERS = {
    "gain": ([0.1, 0.25, 0.5, 1, 2, 4], "0.5–1 dB"),
    "band": ([0.25, 0.5, 1, 2, 4], "~1 dB"),
    "balance": ([0.25, 0.5, 1, 2], "0.5–1 dB"),
    "itd": ([5, 10, 20, 50, 100], "10–20 us"),
    "shift": ([0.1, 0.5, 1, 5, 20], "a few ms"),
    "noise": ([80, 70, 60, 50, 40, 30], "masked"),
    "decay": ([0.1, 0.25, 0.5, 1, 2], "—"),
    "pitch": ([0.5, 1, 3, 5, 10, 20], "3–10 cents"),
}


def score(ours, reference, midi):
    r = subprocess.run([COMPARE, ours, reference, "--midi", midi], capture_output=True, text=True)
    a = json.loads(r.stdout.strip().splitlines()[-1])["audible"]
    return a


def crossing(sizes, scores):
    """The size where the score first reaches 1, by log interpolation."""
    import math
    for (s0, v0), (s1, v1) in zip(zip(sizes, scores), zip(sizes[1:], scores[1:])):
        if v0 < 1 <= v1:
            f = (math.log(1) - math.log(max(v0, 1e-6))) / (math.log(v1) - math.log(max(v0, 1e-6)))
            return s0 * (s1 / s0) ** f
    return None if scores[0] < 1 else f"<{sizes[0]}"


def main(refs):
    subprocess.run(["cargo", "build", "-q", "--release", "-p", "compare", "--example", "perturb"], cwd=ROOT, check=True)
    work = tempfile.mkdtemp(prefix="validate-")
    results = {}
    for ref in refs:
        name = os.path.basename(ref)
        print(f"== {name}")
        null = score(ref, ref, MIDI)["score"]
        sixteen = os.path.join(work, "s16.wav")
        subprocess.run([os.path.join(BIN, "perturb"), ref, sixteen, "bits", "16"], check=True)
        dither = score(sixteen, ref, MIDI)["score"] if os.path.exists(sixteen) else None
        print(f"  identical: {null:.2f}   16-bit re-encode: {dither if dither is None else round(dither, 2)}")
        for kind, (sizes, expect) in LADDERS.items():
            base, midi = ref, MIDI
            if kind == "pitch":
                base = ref.replace(".full.wav", ".chord.wav")
                midi = CHORD_MIDI
                if not os.path.exists(base):
                    continue
            scores, terms = [], []
            for size in sizes:
                out = os.path.join(work, f"{kind}.wav")
                subprocess.run([os.path.join(BIN, "perturb"), base, out, kind, str(size)], check=True)
                a = score(out, base, midi)
                scores.append(a["score"])
                terms.append(max(("loudness", "level", "onset", "stereo", "tuning", "pitch"), key=lambda t: a.get(t) or 0))
            monotonic = all(b >= a - 0.05 for a, b in zip(scores, scores[1:]))
            cross = crossing(sizes, scores)
            results.setdefault(kind, []).append((name, cross))
            print(f"  {kind:8s} " + " ".join(f"{s}:{v:.2f}" for s, v in zip(sizes, scores))
                  + f"   crosses 1 at {cross if not isinstance(cross, float) else round(cross, 2)} (expected {expect})"
                  + ("" if monotonic else "   NOT MONOTONIC") + f"   [{','.join(sorted(set(terms)))}]")


if __name__ == "__main__":
    if not sys.argv[1:]:
        sys.exit(__doc__)
    main(sys.argv[1:])
