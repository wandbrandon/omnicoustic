#!/usr/bin/env python3
"""Renders every factory preset with the test MIDI files, in the trial and
in ours. `trial.py`, a local file that is not in the repository, names the
installed trials and <references>, the folder their renders are kept in.

    render.py trial [--jobs N] [--preset NAME ...] [--midi NAME ...]
    render.py ours  [--jobs N] [--preset NAME ...] [--midi NAME ...]
    render.py organ-trial | organ-ours [--jobs N] [--preset NAME ...] [--midi NAME ...]

--midi keeps the run to those test MIDI files (full, channels; organ,
organ_channels); without it every one is rendered.

trial -> <references>/trial/<instrument>/<preset>.<midi>.wav, plus
         manifest.json (trial version, its settings, the MIDI hashes, each
         render's hash). Existing renders are kept unless the MIDI changed.
ours  -> target/measure/ours/<instrument>/<preset>.<midi>.wav, always
         re-rendered.
organ-trial, organ-ours: the same for the organ trial's presets and our
         organ, with fixtures/midi/organ.mid and organ_channels.mid under the "Four keyboards"
         mapping: <references>/organ-trial and target/measure/organ-ours.
         The trial runs on a private prefs file with multicore 0 (its own
         prefs are left alone).

Both engines are deterministic here (checked: repeated renders are byte
identical), provided the trial runs on one core: its multicore voices read
each other mid-render. The trial's settings are checked before rendering,
and ours renders at the trial's polyphony.
"""
import concurrent.futures as cf
import hashlib
import json
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.dirname(HERE))
from trial import ORGAN_PREFS_PREFIX, ORGAN_TRIAL, PREFS, REFERENCES, TRIAL, TrialServer, rpc  # noqa: E402

MIDIS = {name: os.path.join(ROOT, "fixtures", "midi", f"{name}.mid") for name in ("full", "channels")}
TRIAL_OUT = os.path.join(REFERENCES, "trial")
OURS_OUT = os.path.join(ROOT, "target", "measure", "ours")
RENDERER = os.path.join(ROOT, "target", "release", "examples", "fur_elise")
ORGAN_MIDIS = {name: os.path.join(ROOT, "fixtures", "midi", f"{name}.mid") for name in ("organ", "organ_channels")}
ORGAN_TRIAL_OUT = os.path.join(REFERENCES, "organ-trial")
ORGAN_OURS_OUT = os.path.join(ROOT, "target", "measure", "organ-ours")
ORGAN_RENDERER = os.path.join(ROOT, "target", "release", "omnicoustic")
ONE_CORE_PREFS = '<?xml version="1.0" encoding="UTF-8"?>\n\n<PROPERTIES>\n  <VALUE name="multicore" val="0"/>\n</PROPERTIES>\n'


def private_prefs():
    """A fresh prefs file for one organ trial run: one core, defaults otherwise."""
    import tempfile
    fd, path = tempfile.mkstemp(suffix=".prefs", prefix=ORGAN_PREFS_PREFIX)
    with os.fdopen(fd, "w") as f:
        f.write(ONE_CORE_PREFS)
    return path


def organ_presets():
    prefs = private_prefs()
    try:
        with TrialServer(ORGAN_TRIAL, ["--prefs", prefs]):
            listed = rpc("getListOfPresets")
            info = rpc("getInfo")[0]
    finally:
        os.remove(prefs)
    return [(x["instr"], x["name"]) for x in listed if x.get("file") == "(builtin)"], info["version"]


def render_organ_trial(job):
    instrument, preset, midi = job
    out = os.path.join(ORGAN_TRIAL_OUT, safe(instrument), f"{safe(preset)}.{midi}.wav")
    os.makedirs(os.path.dirname(out), exist_ok=True)
    prefs = private_prefs()
    try:
        subprocess.run([ORGAN_TRIAL, "--headless", "--quiet", "--prefs", prefs, "--preset", preset,
                        "--midimapping", "Four keyboards", "--midi", ORGAN_MIDIS[midi], "--wav", out,
                        "--rate", "48000", "--bit-depth", "32"], capture_output=True)
    finally:
        os.remove(prefs)
    return job, out if os.path.exists(out) else None


def render_organ_ours(job):
    instrument, preset, midi = job
    out = os.path.join(ORGAN_OURS_OUT, safe(instrument), f"{safe(preset)}.{midi}.wav")
    os.makedirs(os.path.dirname(out), exist_ok=True)
    if os.path.exists(out):
        os.remove(out)
    r = subprocess.run([ORGAN_RENDERER, "--library", os.path.join(ROOT, "library"), "--preset", preset,
                        "--midi", ORGAN_MIDIS[midi], "--wav", out, "--rate", "48000", "--tail", "0"],
                       capture_output=True, text=True)
    ok = r.returncode == 0 and os.path.exists(out)
    return job, out if ok else (r.stderr.strip().splitlines() or ["failed"])[-1]


def safe(name):
    return re.sub(r"[^A-Za-z0-9.+-]+", "_", name)


def sha(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def prefs():
    """The trial's render-relevant settings: one core, its polyphony."""
    text = open(PREFS).read()
    value = lambda key: re.search(rf'name="{key}" val="([^"]*)"', text).group(1)
    return {"multicore": value("multicore"), "voices": value("voices"), "engine_rate": value("engine_rate")}


def presets():
    """(instrument, preset) for every factory preset, from the trial."""
    with TrialServer():
        listed = rpc("getListOfPresets")
        info = rpc("getInfo")[0]
    return [(x["instr"], x["name"]) for x in listed if x.get("file") == "(builtin)"], info["version"]


def render_trial(job):
    instrument, preset, midi = job
    out = os.path.join(TRIAL_OUT, safe(instrument), f"{safe(preset)}.{midi}.wav")
    os.makedirs(os.path.dirname(out), exist_ok=True)
    subprocess.run([TRIAL, "--headless", "--preset", preset, "--midi", MIDIS[midi], "--wav", out,
                    "--rate", "48000", "--bit-depth", "32"], capture_output=True)
    return job, out if os.path.exists(out) else None


def render_ours(job, polyphony):
    instrument, preset, midi = job
    out = os.path.join(OURS_OUT, safe(instrument), f"{safe(preset)}.{midi}.wav")
    os.makedirs(os.path.dirname(out), exist_ok=True)
    # A failed render must not leave the last one behind to be scored.
    if os.path.exists(out):
        os.remove(out)
    r = subprocess.run([RENDERER, "--library", os.path.join(ROOT, "library"), "--preset", preset,
                        "--polyphony", polyphony, "--midi", MIDIS[midi], "--wav", out, "--no-play"],
                       capture_output=True, text=True)
    ok = r.returncode == 0 and os.path.exists(out)
    return job, out if ok else (r.stderr.strip().splitlines() or ["failed"])[-1]


def main(args):
    which = args[0]
    jobs = int(args[args.index("--jobs") + 1]) if "--jobs" in args else max(1, os.cpu_count() - 2)
    only = {args[i + 1] for i, a in enumerate(args) if a == "--preset"}
    midis = {args[i + 1] for i, a in enumerate(args) if a == "--midi"}
    if which.startswith("organ"):
        return organ(which, jobs, only, midis)
    settings = prefs()
    if settings["multicore"] != "0":
        sys.exit("the trial's multicore setting is on: its renders would not repeat (set multicore=0 in its prefs)")
    listed, version = presets()
    todo = [(i, p, m) for i, p in listed if not only or p in only for m in MIDIS if not midis or m in midis]
    if which == "trial":
        manifest_path = os.path.join(TRIAL_OUT, "manifest.json")
        manifest = json.load(open(manifest_path)) if os.path.exists(manifest_path) else {"renders": {}}
        midi_hashes = {m: sha(p) for m, p in MIDIS.items()}
        stale = {m for m in MIDIS if manifest.get("midi", {}).get(m) != midi_hashes[m]}
        todo = [j for j in todo if j[2] in stale or f"{j[0]}/{j[1]}.{j[2]}" not in manifest["renders"]]
        manifest.update({"trial_version": version, "settings": settings, "midi": midi_hashes,
                         "command": "--headless --preset NAME --midi MIDI --wav OUT --rate 48000 --bit-depth 32"})
        with cf.ThreadPoolExecutor(jobs) as pool:
            for n, (job, out) in enumerate(pool.map(render_trial, todo), 1):
                key = f"{job[0]}/{job[1]}.{job[2]}"
                manifest["renders"][key] = {"file": os.path.relpath(out, TRIAL_OUT), "sha256": sha(out)} if out else None
                if n % 100 == 0 or n == len(todo):
                    print(f"trial {n}/{len(todo)}", flush=True)
                    json.dump(manifest, open(manifest_path, "w"), indent=1, sort_keys=True)
        failed = [k for k, v in manifest["renders"].items() if v is None]
        print(f"trial: {len(manifest['renders'])} renders, {len(failed)} failed {failed[:5]}")
    else:
        subprocess.run(["cargo", "build", "-q", "--release", "-p", "omnicoustic", "--example", "fur_elise"], cwd=ROOT, check=True)
        failed = []
        with cf.ThreadPoolExecutor(jobs) as pool:
            for n, (job, out) in enumerate(pool.map(lambda j: render_ours(j, settings["voices"]), todo), 1):
                if not str(out).startswith(OURS_OUT):
                    failed.append((job, out))
                if n % 100 == 0 or n == len(todo):
                    print(f"ours {n}/{len(todo)}", flush=True)
        print(f"ours: {len(todo) - len(failed)} renders, {len(failed)} failed {failed[:5]}")


def organ(which, jobs, only, midis):
    listed, version = organ_presets()
    todo = [(i, p, m) for i, p in listed if not only or p in only for m in ORGAN_MIDIS if not midis or m in midis]
    if which == "organ-trial":
        manifest_path = os.path.join(ORGAN_TRIAL_OUT, "manifest.json")
        manifest = json.load(open(manifest_path)) if os.path.exists(manifest_path) else {"renders": {}}
        midi_hashes = {m: sha(p) for m, p in ORGAN_MIDIS.items()}
        stale = {m for m in ORGAN_MIDIS if manifest.get("midi", {}).get(m) != midi_hashes[m]}
        todo = [j for j in todo if j[2] in stale or f"{j[0]}/{j[1]}.{j[2]}" not in manifest["renders"]]
        manifest.update({"trial_version": version, "settings": {"multicore": "0"}, "midi": midi_hashes,
                         "command": "--headless --quiet --prefs PRIVATE --preset NAME --midimapping 'Four keyboards' "
                                    "--midi MIDI --wav OUT --rate 48000 --bit-depth 32"})
        render = render_organ_trial
    else:
        subprocess.run(["cargo", "build", "-q", "--release", "-p", "omnicoustic", "--bin", "omnicoustic"],
                       cwd=ROOT, check=True)
        render = render_organ_ours
    failed = []
    with cf.ThreadPoolExecutor(jobs) as pool:
        for job, out in pool.map(render, todo):
            if which == "organ-trial":
                manifest["renders"][f"{job[0]}/{job[1]}.{job[2]}"] = (
                    {"file": os.path.relpath(out, ORGAN_TRIAL_OUT), "sha256": sha(out)} if out else None)
            if not out or not str(out).startswith((ORGAN_TRIAL_OUT, ORGAN_OURS_OUT)):
                failed.append((job, out))
    if which == "organ-trial":
        json.dump(manifest, open(manifest_path, "w"), indent=1, sort_keys=True)
    print(f"{which}: {len(todo) - len(failed)} renders, {len(failed)} failed {failed[:5]}")


if __name__ == "__main__":
    if not sys.argv[1:] or sys.argv[1] not in ("trial", "ours", "organ-trial", "organ-ours"):
        sys.exit(__doc__)
    main(sys.argv[1:])
