#!/usr/bin/env python3
"""Where a part of the test differs most, over every preset it makes audible.

    locate.py PART [--midi full] [--min 1] [--jobs N]

Crops the part out of both renders of each preset scoring at least --min in
it (target/measure/scores.<midi>.json), scores the crop with `compare` and
prints how the worst moments fall: by time into the part (0.1 s bins), by
term and by band, and by instrument. The crops' scores are written to
target/measure/locate.<part>.json.
"""
import collections
import concurrent.futures as cf
import json
import os
import struct
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
from trial import REFERENCES  # noqa: E402
ROOT = os.path.dirname(os.path.dirname(HERE))
TRIAL = os.path.join(REFERENCES, "trial")
OURS = os.path.join(ROOT, "target", "measure", "ours")
COMPARE = os.path.join(ROOT, "target", "release", "compare")
TERMS = ("loudness", "level", "onset", "balance", "itd", "tuning")


def crop(src, dst, t0, t1):
    """The 32-bit float stereo WAV `src` between `t0` and `t1` seconds."""
    d = open(src, "rb").read()
    i = 12
    while i < len(d):
        cid, n = d[i:i + 4], struct.unpack("<I", d[i + 4:i + 8])[0]
        if cid == b"data":
            data = d[i + 8:i + 8 + n]
            break
        i += 8 + n
    data = data[int(t0 * 48000) * 8:int(t1 * 48000) * 8]
    header = (b"RIFF" + struct.pack("<I", 36 + len(data)) + b"WAVEfmt "
              + struct.pack("<IHHIIHH", 16, 3, 2, 48000, 48000 * 8, 8, 32) + b"data" + struct.pack("<I", len(data)))
    open(dst, "wb").write(header + data)


def main(args):
    part = args[0]
    opt = lambda flag, default: args[args.index(flag) + 1] if flag in args else default
    midi, least, jobs = opt("--midi", "full"), float(opt("--min", "1")), int(opt("--jobs", "10"))
    sections = [l.split("\t") for l in open(os.path.join(ROOT, "fixtures", "midi", f"{midi}.sections.tsv")).read().splitlines()]
    starts = {name: float(t) for t, name in sections}
    names = [name for _, name in sections]
    t0 = starts[part]
    t1 = starts[names[names.index(part) + 1]] if names.index(part) + 1 < len(names) else t0 + 4
    scores = json.load(open(os.path.join(ROOT, "target", "measure", f"scores.{midi}.json")))
    keys = [k for k, v in scores.items() if v.get("sections", {}).get(part, 0) >= least]
    work = tempfile.mkdtemp(prefix="locate-")

    def one(k):
        o, t = os.path.join(work, k.replace("/", "_") + ".o.wav"), os.path.join(work, k.replace("/", "_") + ".t.wav")
        crop(os.path.join(OURS, k), o, t0, t1)
        crop(os.path.join(TRIAL, k), t, t0, t1)
        r = subprocess.run([COMPARE, o, t], capture_output=True, text=True)
        os.remove(o)
        os.remove(t)
        return k, json.loads(r.stdout.strip().splitlines()[-1])["audible"]

    with cf.ThreadPoolExecutor(jobs) as pool:
        res = dict(pool.map(one, keys))
    json.dump(res, open(os.path.join(ROOT, "target", "measure", f"locate.{part.replace(' ', '_')}.json"), "w"), indent=1)
    print(f"{part} ({t0}-{t1} s): {len(res)} presets at {least} or more")
    by_time = collections.Counter(round(a["at"], 1) for a in res.values())
    print("  worst moment, s into the part:", " ".join(f"{t}:{n}" for t, n in sorted(by_time.items()) if n > 2))
    print("  term:", collections.Counter(max(TERMS, key=lambda x: a[x]) for a in res.values()).most_common())
    bands = (44, 110, 250, 500, 1000, 2000, 4000, 8000, 16000)
    print("  band:", sorted(collections.Counter(min(bands, key=lambda f: abs(f - a["hz"])) for a in res.values()).items()))
    by_ins = collections.defaultdict(list)
    for k, a in res.items():
        by_ins[k.split("/")[0]].append(a["score"])
    print("  instruments:", ", ".join(f"{i} {len(s)} (median {sorted(s)[len(s) // 2]:.1f})"
                                     for i, s in sorted(by_ins.items(), key=lambda kv: -len(kv[1]))[:20]))


if __name__ == "__main__":
    if not sys.argv[1:]:
        sys.exit(__doc__)
    main(sys.argv[1:])
