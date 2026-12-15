#!/usr/bin/env bash
# Builds Anvil and installs it on the iPhone or iPad plugged into this Mac,
# signed with the Apple ID you added to Xcode. Run it from Terminal:
#
#   ios/install-on-iphone.sh
#
# ANVIL_TEAM=<team ID> picks the team when you have several, ANVIL_DEVICE=<UDID
# or name> the device when several are plugged in. The first run builds
# llama.cpp, which takes a few minutes; later runs only what changed.
set -euo pipefail

cd "$(dirname "$0")/.."
say() { printf '\n==> %s\n' "$*"; }
stop() { printf '\nStopped: %s\n' "$*" >&2; exit 1; }

say "Checking this Mac"
[ "$(uname)" = Darwin ] || stop "This needs a Mac."
xcodebuild -version >/dev/null 2>&1 || stop "Install Xcode from the App Store and open it once. If you have
  it already: sudo xcode-select --switch /Applications/Xcode.app"
xcodebuild -version | head -1
command -v rustup >/dev/null || stop "Install Rust from https://rustup.rs, then open a new Terminal window.
  (Homebrew's Rust can't build for iPhone: it has no rustup.)"
if ! command -v xcodegen >/dev/null; then
    command -v brew >/dev/null || stop "Install Homebrew (https://brew.sh), or XcodeGen yourself."
    brew install xcodegen
fi

say "Finding your Apple team"
# The teams of the Apple IDs in Xcode > Settings > Accounts.
teams() {
    for key in IDEProvisioningTeamByIdentifier IDEProvisioningTeams; do
        # Missing until you add an account.
        { defaults read com.apple.dt.Xcode "$key" 2>/dev/null || true; } |
            sed -n 's/.*teamID = "*\([A-Z0-9]\{10\}\)"*;.*/\1/p'
    done | awk '!seen[$0]++'
}
team=${ANVIL_TEAM:-$(teams | sed -n 1p)}
[ -n "$team" ] || stop "Add your Apple ID in Xcode > Settings > Accounts (a free one will do), then run
  this again. Or set ANVIL_TEAM to your team ID."
others=$(teams | grep -vx "$team" | tr '\n' ' ' || true)
echo "Team $team${others:+ (also: $others- set ANVIL_TEAM to use another)}"
# Unique to your team: another team may have registered dev.anvil.Anvil.
bundle="dev.anvil.Anvil.$team"

say "Finding your iPhone or iPad"
devices=$(mktemp)
trap 'rm -f "$devices"' EXIT
xcrun devicectl list devices --json-output "$devices" >/dev/null 2>&1 ||
    stop "Xcode couldn't list devices. Open Xcode once so it can finish installing its parts."
device=$(/usr/bin/python3 - "$devices" "${ANVIL_DEVICE:-}" <<'PY'
import json, sys
found = json.load(open(sys.argv[1])).get("result", {}).get("devices", [])
wanted = sys.argv[2]
for d in found:
    hardware = d.get("hardwareProperties", {})
    props = d.get("deviceProperties", {})
    connection = d.get("connectionProperties", {})
    if hardware.get("platform") != "iOS" or hardware.get("reality") == "virtual":
        continue
    names = {hardware.get("udid"), props.get("name"), d.get("identifier")}
    if wanted and wanted not in names:
        continue
    print("|".join([
        hardware.get("udid") or "",
        props.get("name") or "",
        hardware.get("marketingName") or hardware.get("deviceType") or "",
        connection.get("pairingState") or "",
        props.get("developerModeStatus") or "",
    ]))
    break
PY
)
[ -n "$device" ] || stop "No iPhone or iPad found. Plug it in with a cable, unlock it, and tap
  Trust if it asks. Then run this again."
IFS='|' read -r udid name model pairing developer <<< "$device"
echo "$name ($model), $udid"
if [ -n "$pairing" ] && [ "$pairing" != paired ]; then
    stop "The $model isn't paired with this Mac yet: unlock it, tap Trust, and run this again."
fi
[ "$developer" != disabled ] || stop "Turn on Developer Mode on the $model: Settings > Privacy & Security
  > Developer Mode (at the bottom). It restarts; then run this again."

say "Building the Rust library for iPhone (a few minutes the first time)"
IOS_TARGETS=aarch64-apple-ios ios/build-rust.sh

say "Making the Xcode project"
(cd ios && xcodegen generate --quiet)

build() {
    xcodebuild build -project ios/Anvil.xcodeproj -scheme Anvil -configuration Release \
        -destination "platform=iOS,id=$udid" -derivedDataPath ios/build \
        -allowProvisioningUpdates -allowProvisioningDeviceRegistration \
        DEVELOPMENT_TEAM="$team" PRODUCT_BUNDLE_IDENTIFIER="$bundle" "$@" \
        > ios/build/xcodebuild.log 2>&1
}
say "Building and signing the app"
mkdir -p ios/build
if ! build; then
    # A free Apple ID may not have the Increased Memory Limit capability.
    if grep -qi "memory limit\|increased-memory\|entitlement" ios/build/xcodebuild.log; then
        echo "Your team can't use the larger memory limit: building without it."
        echo "Anvil will then pick smaller models."
        build CODE_SIGN_ENTITLEMENTS= ||
            { tail -30 ios/build/xcodebuild.log; stop "The build failed: all of it is in ios/build/xcodebuild.log"; }
    else
        grep -E "error:|warning: .*(sign|provision)" ios/build/xcodebuild.log | head -20 || true
        tail -15 ios/build/xcodebuild.log
        stop "The build failed: all of it is in ios/build/xcodebuild.log"
    fi
fi
app=ios/build/Build/Products/Release-iphoneos/Anvil.app
[ -d "$app" ] || stop "The build made no app: see ios/build/xcodebuild.log"

say "Installing it on $name"
xcrun devicectl device install app --device "$udid" "$app"

say "Opening it"
if ! xcrun devicectl device process launch --device "$udid" "$bundle"; then
    cat <<EOF

Anvil is on your $model, but iOS won't open it until you trust its developer
(you): Settings > General > VPN & Device Management > your Apple ID > Trust.
Then tap Anvil on the home screen.
EOF
fi
say "Done. With a free Apple ID it opens for 7 days: run this again to renew it."
