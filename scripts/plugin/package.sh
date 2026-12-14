#!/bin/sh
# Makes target/Omnicoustic-Mac.zip, to install the plugin on another Mac: the
# plugin as VST3, Audio Unit and CLAP, each with the instrument library
# inside (the repository's library/, or $OMNICOUSTIC_LIBRARY), this Mac's
# saved presets, and an install script. Any one bundle copied to the
# plug-ins folder works alone. Keep it to your own machines: the library is
# converted from the trial's data.
#
#   scripts/plugin/package.sh
set -e
cd "$(dirname "$0")/../.."
DATA="$HOME/Library/Application Support/Omnicoustic"
LIBRARY=${OMNICOUSTIC_LIBRARY:-$PWD/library}
if [ ! -f "$LIBRARY/index.ron" ]; then
	echo "no instrument library at $LIBRARY" >&2
	exit 1
fi
scripts/plugin/install.sh --build-only
OUT=target/package/Omnicoustic
rm -rf target/package target/Omnicoustic-Mac.zip
mkdir -p "$OUT"
for FORMAT in vst3 component clap; do
	ditto "target/plugin/Omnicoustic.$FORMAT" "$OUT/Omnicoustic.$FORMAT"
done
[ ! -d "$DATA/Presets" ] || ditto "$DATA/Presets" "$OUT/Presets"
cat > "$OUT/install.sh" <<'INSTALL'
#!/bin/sh
# Installs Omnicoustic for this user. Close your DAW first, then run:
#   sh install.sh
set -e
cd "$(dirname "$0")"
if [ "$(uname -m)" != arm64 ]; then
	echo "This build needs a Mac with Apple Silicon." >&2
	exit 1
fi
if pgrep -f "MacOS/(Live|Logic Pro|Bitwig Studio|REAPER)$" >/dev/null; then
	echo "Close your DAW first, then run this again." >&2
	exit 1
fi
PLUGINS="$HOME/Library/Audio/Plug-Ins"
DATA="$HOME/Library/Application Support/Omnicoustic"
install_bundle() {
	mkdir -p "$PLUGINS/$2"
	rm -rf "$PLUGINS/$2/Omnicoustic.$1"
	ditto "Omnicoustic.$1" "$PLUGINS/$2/Omnicoustic.$1"
	# Copied from a download or AirDrop, macOS would refuse to load it.
	xattr -dr com.apple.quarantine "$PLUGINS/$2/Omnicoustic.$1" 2>/dev/null || true
	echo "installed $PLUGINS/$2/Omnicoustic.$1"
}
install_bundle vst3 VST3
install_bundle component Components
install_bundle clap CLAP
if [ -d Presets ]; then
	# Presets already on this Mac are kept; ones of the same name are replaced.
	mkdir -p "$DATA"
	ditto Presets "$DATA/Presets"
	echo "installed the saved presets in $DATA/Presets"
fi
# Hosts see a new Audio Unit only once the registry forgets the old one.
killall -9 AudioComponentRegistrar 2>/dev/null || true
echo "Done. Open your DAW and rescan plugins if Omnicoustic isn't listed."
INSTALL
# One bundle alone, copied out of the repository (whose library/ a build
# inside it reads), with no library elsewhere, must play and stay signed.
EMPTY=$(mktemp -d)
trap 'rm -rf "$EMPTY"' EXIT
ditto "$OUT/Omnicoustic.vst3" "$EMPTY/Omnicoustic.vst3"
env -u OMNICOUSTIC_LIBRARY HOME="$EMPTY" CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" \
	OMNICOUSTIC_BUNDLE_BINARY="$EMPTY/Omnicoustic.vst3/Contents/MacOS/Omnicoustic" \
	cargo test --release -p omnicoustic-plugin --test host a_bundle_copied_alone_plays -- --ignored
codesign --verify --strict "$OUT/Omnicoustic.vst3"
ditto -c -k --keepParent "$OUT" target/Omnicoustic-Mac.zip
echo "made target/Omnicoustic-Mac.zip ($(du -h target/Omnicoustic-Mac.zip | cut -f1))"
