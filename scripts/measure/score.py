#!/usr/bin/env python3
"""Scores every preset: our render against the trial's, per test MIDI.

    score.py [--jobs N] [--midi full|channels|organ|organ_channels] [--against BASELINE.json]

Reads <references>/trial and target/measure/ours (see render.py),
runs `compare` on each pair (with the MIDI's sections) and writes target/measure/scores.json, then
prints the distribution of the audibility score (1 = just noticeable) and
the worst presets with the term that dominates.

With --against (a scores file saved earlier, such as
target/measure/baseline.full.json) it also compares every preset's parts with
it: a part that goes from below 1 to 1 or more, or rises by more than 0.2
while at 1 or more, is a regression; the count of parts that fell is shown
too. It exits 1 when there is a regression.
"""
import concurrent.futures as cf
import glob
import json
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
from trial import REFERENCES  # noqa: E402
ROOT = os.path.dirname(os.path.dirname(HERE))
TRIAL = os.path.join(REFERENCES, "trial")
OURS = os.path.join(ROOT, "target", "measure", "ours")
ORGAN_TRIAL = os.path.join(REFERENCES, "organ-trial")
ORGAN_OURS = os.path.join(ROOT, "target", "measure", "organ-ours")
COMPARE = os.path.join(ROOT, "target", "release", "compare")
TERMS = ("loudness", "level", "onset", "balance", "itd", "tuning")


def one(pair):
    trial, ours, midi = pair
    if not os.path.exists(ours):
        return pair, {"error": "no render of ours"}
    r = subprocess.run([COMPARE, ours, trial, "--midi", midi, "--sections", midi.replace(".mid", ".sections.tsv")],
                       capture_output=True, text=True)
    try:
        return pair, json.loads(r.stdout.strip().splitlines()[-1])["audible"]
    except (IndexError, ValueError, KeyError):
        return pair, {"error": (r.stderr.strip().splitlines() or ["compare failed"])[-1]}


def main(args):
    jobs = int(args[args.index("--jobs") + 1]) if "--jobs" in args else max(1, os.cpu_count() - 2)
    which = args[args.index("--midi") + 1] if "--midi" in args else "full"
    subprocess.run(["cargo", "build", "-q", "--release", "-p", "compare"], cwd=ROOT, check=True)
    midi = os.path.join(ROOT, "fixtures", "midi", f"{which}.mid")
    trial_dir, ours_dir = (ORGAN_TRIAL, ORGAN_OURS) if which.startswith("organ") else (TRIAL, OURS)
    pairs = [(t, t.replace(trial_dir, ours_dir), midi)
             for t in sorted(glob.glob(os.path.join(trial_dir, "*", f"*.{which}.wav")))]
    scores = {}
    with cf.ThreadPoolExecutor(jobs) as pool:
        for (trial, _, _), audible in pool.map(one, pairs):
            scores[os.path.relpath(trial, trial_dir)] = audible
    out = os.path.join(ROOT, "target", "measure", f"scores.{which}.json")
    json.dump(scores, open(out, "w"), indent=1, sort_keys=True)
    ok = {k: v for k, v in scores.items() if "score" in v}
    errors = {k: v["error"] for k, v in scores.items() if "error" in v}
    bands = [("same (< 1)", 0, 1), ("borderline (1–2)", 1, 2), ("audible (2–5)", 2, 5), ("clearly (5–20)", 5, 20), ("very (≥ 20)", 20, 1e9)]
    print(f"{which}: {len(ok)} scored, {len(errors)} errors {list(errors.items())[:3]}")
    for name, lo, hi in bands:
        print(f"  {name:18s} {sum(lo <= v['score'] < hi for v in ok.values())}")
    print("  worst:")
    worst = sorted(ok.items(), key=lambda kv: -kv[1]["score"])[:25]
    for k, v in worst:
        term = max(TERMS, key=lambda t: v.get(t) or 0)
        print(f"    {v['score']:7.2f}  {term:8s} at {v['at']:.1f} s {v['hz']:.0f} Hz  {k}")
    # Per part of the test: how many presets it makes audible, and how much.
    parts = {}
    for v in ok.values():
        for name, s in v.get("sections", {}).items():
            parts.setdefault(name, []).append(s)
    if parts:
        print("  per part (presets scoring < 1 / 1–2 / 2–5 / ≥ 5, median):")
        for name, s in parts.items():
            s.sort()
            counts = [sum(lo <= x < hi for x in s) for lo, hi in ((0, 1), (1, 2), (2, 5), (5, 1e9))]
            print(f"    {name:30s} {' / '.join(f'{c:3d}' for c in counts)}   {s[len(s) // 2]:.2f}")
    if "--against" in args and against(scores, args[args.index("--against") + 1]):
        sys.exit(1)


def against(scores, path):
    """Prints the regressions and improvements against the scores in `path`;
    returns the number of regressions."""
    base = json.load(open(path))
    worse, better = [], 0
    for key, now in scores.items():
        was = base.get(key)
        if not was or "sections" not in now or "sections" not in was:
            continue
        for part, x in now["sections"].items():
            b = was["sections"].get(part)
            if b is None:
                continue
            if (b < 1 <= x) or (b >= 1 and x > b + 0.2):
                worse.append((x - b, key, part, b, x))
            elif x < b - 0.2:
                better += 1
    worse.sort(reverse=True)
    print(f"against {os.path.relpath(path, ROOT)}: {len(worse)} parts worse, {better} better")
    for d, key, part, b, x in worse[:25]:
        print(f"    {b:6.2f} -> {x:6.2f}  {part:20s} {key}")
    return len(worse)


if __name__ == "__main__":
    main(sys.argv[1:])
