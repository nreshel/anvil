#!/bin/bash
# Build a native Anvil.app and drag-to-install disk image for this Mac.
set -euo pipefail

if [[ "$(uname -s)" != Darwin ]]; then
    echo "Run this script on the Mac where you want to build Anvil." >&2
    exit 1
fi
if ! xcrun --find clang >/dev/null 2>&1; then
    echo "Install Apple's command line tools with xcode-select --install." >&2
    exit 1
fi
if ! command -v cargo >/dev/null; then
    echo "Install stable Rust from https://rustup.rs and reopen Terminal." >&2
    exit 1
fi

cd "$(dirname "$0")/.."
# Override the Windows target directory in .cargo/config.toml.
target="$PWD/target/macos"
cargo build --locked --release --target-dir "$target" -p anvil-gui
binary="$target/release/anvil-gui"
version=$("$binary" --version | awk '{print $NF}')
arch=$(uname -m)
mkdir -p dist
# Staged outside the repository: a folder that iCloud syncs (Documents, Desktop)
# gives files Finder information, which codesign refuses to sign.
work=$(mktemp -d "${TMPDIR:-/tmp}/anvil-build.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
stage="$work/image"
app="$stage/Anvil.app"
contents="$app/Contents"
resources="$contents/Resources"
icons="$work/Anvil.iconset"
mkdir -p "$contents/MacOS" "$resources" "$icons"
install -m 755 "$binary" "$contents/MacOS/Anvil"
cp crates/anvil-gui/fonts/*.txt "$resources/"
ln -s /Applications "$stage/Applications"

# Mac icons have a margin: the shape fills 824 of 1024 pixels.
picture="$work/Anvil.png"
sips -z 824 824 scripts/packaging/Anvil.png --out "$picture" >/dev/null
sips --padToHeightWidth 1024 1024 "$picture" >/dev/null
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$picture" \
        --out "$icons/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z "$double" "$double" "$picture" \
        --out "$icons/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$resources/Anvil.icns"

cat > "$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>Anvil</string>
    <key>CFBundleName</key><string>Anvil</string>
    <key>CFBundleDisplayName</key><string>Anvil</string>
    <key>CFBundleIdentifier</key><string>com.github.nreshel.anvil</string>
    <key>CFBundleIconFile</key><string>Anvil.icns</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSMicrophoneUsageDescription</key>
    <string>Anvil writes down what you say, on this Mac. Your voice never leaves it.</string>
    <!-- For a tool server Anvil starts: macOS asks in Anvil's name, and refuses without these.
         The first of each pair is for macOS 14 and later. -->
    <key>NSCalendarsFullAccessUsageDescription</key>
    <string>A calendar tool you added to Anvil reads and changes your events when you ask.</string>
    <key>NSCalendarsUsageDescription</key>
    <string>A calendar tool you added to Anvil reads and changes your events when you ask.</string>
    <key>NSRemindersFullAccessUsageDescription</key>
    <string>A reminders tool you added to Anvil reads and changes your reminders when you ask.</string>
    <key>NSRemindersUsageDescription</key>
    <string>A reminders tool you added to Anvil reads and changes your reminders when you ask.</string>
</dict>
</plist>
PLIST
plutil -lint "$contents/Info.plist"
# The same for attributes the source files brought with them.
xattr -cr "$app"
codesign --force --sign - "$app"
codesign --verify --strict --verbose "$app"
"$contents/MacOS/Anvil" --version

image="$PWD/dist/Anvil-$arch.dmg"
hdiutil create -volname Anvil -srcfolder "$stage" -format UDZO "$work/Anvil.dmg"
hdiutil verify "$work/Anvil.dmg"
mv -f "$work/Anvil.dmg" "$image"
echo "Open $image and drag Anvil to Applications."
