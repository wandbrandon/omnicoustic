#!/bin/sh
# The app's self-check: builds omnicoustic-app with the check feature, drives
# the real window offscreen (every control, playing, every instrument, angle
# and window size) and writes report.md and a picture gallery, index.html.
#
#   scripts/ui/check.sh [--quick] [OUTDIR]    (default target/ui-check)
#
# Exits 1 when anything failed; the report lists what and where.
set -e
cd "$(dirname "$0")/../.."
QUICK=
if [ "$1" = "--quick" ]; then QUICK=--quick; shift; fi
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
