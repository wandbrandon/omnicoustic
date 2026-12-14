#!/bin/sh
# The app's self-check: builds omnicoustic-app with the check feature, drives
# the real window offscreen and muted, and writes report.md and a picture
# gallery, index.html.
#
#   scripts/ui/check.sh [--smoke | --quick] [OUTDIR]    (default target/ui-check)
#
# --smoke  about a minute: the window opens, the engine plays, keys, pedals,
#          MIDI, the add menu, the organ's console and the violin's sections
#          work, three instruments keep the layout rules. The gate for a
#          change that should not touch the window (a dependency update).
# --quick  every step on eleven instruments at two sizes, about a quarter hour.
# (none)   every step on every instrument at three sizes.
#
# Exits 1 when anything failed; the report lists what and where.
set -e
cd "$(dirname "$0")/../.."
QUICK=
case "$1" in --quick | --smoke) QUICK=$1; shift ;; esac
OUT="${1:-target/ui-check}"
rm -rf "$OUT"
mkdir -p "$OUT"
cargo build --release -p omnicoustic-app --features check
status=0
# Presets the check saves go to its own folder, not the user's.
OMNICOUSTIC_PRESETS="$OUT/presets" target/release/omnicoustic-app --check "$OUT" $QUICK || status=$?
echo "report:  $OUT/report.md"
echo "gallery: $OUT/index.html"
exit $status
