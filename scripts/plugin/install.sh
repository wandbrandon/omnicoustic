#!/bin/sh
# Builds the plugin and installs it for this user as CLAP, VST3 and Audio
# Unit v2 (macOS). One binary serves all three: it exports the CLAP entry
# and clap-wrapper's VST3 and AUv2 entries. The bundles follow the layout of
# clap-wrapper-rs's bundler, signed ad hoc. Each carries the instrument library
# (the repository's library/, or $OMNICOUSTIC_LIBRARY), so that a bundle
# copied on its own still plays.
#
#   scripts/plugin/install.sh [--validate] [--build-only]
#
# --validate runs Apple's auval on the installed Audio Unit.
# --build-only leaves the bundles in target/plugin, installing nothing.
set -e
cd "$(dirname "$0")/../.."
VALIDATE= INSTALL=1
for ARG in "$@"; do
	case $ARG in
		--validate) VALIDATE=1 ;;
		--build-only) INSTALL= ;;
		*) echo "unknown option $ARG" >&2; exit 1 ;;
	esac
done
NAME=Omnicoustic
ID=audio.omnicoustic.omnicoustic
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/plugin/Cargo.toml | head -1)
# The Audio Unit's type, subtype and manufacturer codes.
AU_TYPE=aumu AU_SUBTYPE=Omnc AU_MANUFACTURER=Omni

cargo build --release -p omnicoustic-plugin
LIB=target/release/libomnicoustic_plugin.dylib
OUT=target/plugin
LIBRARY=${OMNICOUSTIC_LIBRARY:-$PWD/library}
rm -rf "$OUT"
mkdir -p "$OUT"

# Info.plist for a bundle; the Audio Unit's also lists its component.
plist() {
	cat <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key><string>$NAME</string>
	<key>CFBundleIdentifier</key><string>$ID.$1</string>
	<key>CFBundleName</key><string>$NAME</string>
	<key>CFBundleDisplayName</key><string>$NAME</string>
	<key>CFBundlePackageType</key><string>BNDL</string>
	<key>CFBundleSignature</key><string>????</string>
	<key>CFBundleShortVersionString</key><string>$VERSION</string>
	<key>CFBundleVersion</key><string>$VERSION</string>
	<key>CFBundleSupportedPlatforms</key><array><string>MacOSX</string></array>
	<key>NSHighResolutionCapable</key><true/>
EOF
	if [ "$1" = component ]; then
		# The component version is major << 16 | minor << 8 | patch.
		AU_VERSION=$(echo "$VERSION" | awk -F. '{ print $1 * 65536 + $2 * 256 + $3 }')
		cat <<EOF
	<key>AudioComponents</key>
	<array>
		<dict>
			<key>name</key><string>$NAME: $NAME</string>
			<key>description</key><string>Physically modelled pianos and instruments</string>
			<key>factoryFunction</key><string>GetPluginFactoryAUV2_0</string>
			<key>type</key><string>$AU_TYPE</string>
			<key>subtype</key><string>$AU_SUBTYPE</string>
			<key>manufacturer</key><string>$AU_MANUFACTURER</string>
			<key>version</key><integer>$AU_VERSION</integer>
			<key>sandboxSafe</key><true/>
		</dict>
	</array>
EOF
	fi
	echo '</dict>'
	echo '</plist>'
}

TAG=1
for FORMAT in clap vst3 component; do
	BUNDLE="$OUT/$NAME.$FORMAT"
	mkdir -p "$BUNDLE/Contents/MacOS"
	cp "$LIB" "$BUNDLE/Contents/MacOS/$NAME"
	# Hosts can load several formats together, and clap-wrapper names its Audio
	# Unit view classes once per build: each copy gets its own, same length.
	perl -0777 -pi -e "s/(wrapAsAUV2_cocoaUI(?:_nsview)?_\\d+?)\\d{3}(?=\\0)/\${1}$(printf '%03d' $TAG)/g" "$BUNDLE/Contents/MacOS/$NAME"
	TAG=$((TAG + 1))
	printf 'BNDL????' > "$BUNDLE/Contents/PkgInfo"
	plist "$FORMAT" > "$BUNDLE/Contents/Info.plist"
	# Extended attributes would fail the signature.
	[ ! -d "$LIBRARY" ] || ditto --norsrc --noextattr "$LIBRARY" "$BUNDLE/Contents/Resources/Library"
	codesign --force --sign - "$BUNDLE"
	[ -n "$INSTALL" ] || continue
	case $FORMAT in
		clap) DEST=~/Library/Audio/Plug-Ins/CLAP ;;
		vst3) DEST=~/Library/Audio/Plug-Ins/VST3 ;;
		component) DEST=~/Library/Audio/Plug-Ins/Components ;;
	esac
	mkdir -p "$DEST"
	rm -rf "$DEST/$NAME.$FORMAT"
	cp -R "$BUNDLE" "$DEST/"
	echo "installed $DEST/$NAME.$FORMAT"
done

# Hosts see a new Audio Unit only once the component registry forgets the old one.
[ -z "$INSTALL" ] || killall -9 AudioComponentRegistrar 2>/dev/null || true

if [ -n "$VALIDATE" ]; then
	auval -v $AU_TYPE $AU_SUBTYPE $AU_MANUFACTURER
fi
